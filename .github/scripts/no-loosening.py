#!/usr/bin/env python3
"""Fails when a change loosens the project's gates: the six rules of lints/README.md, "Protected paths".

Usage: no-loosening.py [--repo DIR] BASE [HEAD]

Compares HEAD (default HEAD) with its merge base with BASE, in the git repository DIR (default
the current directory). Both trees are exported with `git archive` and only read: nothing from
them runs, and symlinks that leave a tree are dropped before any read, so CI can point it at an
untrusted pull request.
"""

import argparse
import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile
import tomllib
from collections import Counter
from pathlib import Path

GUARD = Path(__file__).resolve().parents[2] / ".claude" / "hooks" / "bash-guard.py"
ENABLED_LINE = re.compile(r"^-D ui_lints::[a-z0-9_]+$")
LINT_LEVELS = {"allow": 0, "warn": 1, "deny": 2, "forbid": 3}
RULE_CODE_PREFIXES = ("lints/ast-grep/", "lints/ui_lints/", "scripts/check-")
DYLINT_LIB = "lints/ui_lints/src/lib.rs"
# The lines of a dylint crate's lib.rs that declare or register a lint, and nothing else.
DYLINT_REGISTRATION = re.compile(
    r"^\s*(?:(?:pub\s+)?mod\s+\w+;"
    r"|\w+::register_lints\(\s*sess\s*,\s*lint_store\s*\);"
    r"|lint_store\.register_(?:lints|late_pass|early_pass)\(.*\);)\s*$"
)
AST_GREP_RULE = re.compile(r"^lints/ast-grep/rules/.+\.ya?ml$")


def load_protected_paths():
    spec = importlib.util.spec_from_file_location("bash_guard", GUARD)
    guard = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(guard)
    return guard.PROTECTED_PATHS


def git(repo, *args):
    return subprocess.run(
        ["git", "-C", str(repo), *args], check=True, capture_output=True, text=True
    ).stdout


def export_tree(repo, revision, destination):
    archive = subprocess.run(
        ["git", "-C", str(repo), "archive", "--format=tar", revision],
        check=True,
        capture_output=True,
    ).stdout
    subprocess.run(["tar", "-x", "-C", str(destination)], input=archive, check=True)


def drop_escaping_symlinks(tree):
    root = tree.resolve()
    for directory, subdirectories, files in os.walk(tree):
        for name in subdirectories + files:
            path = Path(directory) / name
            if path.is_symlink() and not path.resolve().is_relative_to(root):
                path.unlink()
                yield path.relative_to(tree).as_posix()


def is_protected(path, protected_paths):
    for protected in protected_paths:
        root = protected.removesuffix("/**")
        if path == root or (protected.endswith("/**") and path.startswith(root + "/")):
            return True
    return False


def read_lines(tree, path):
    file = tree / path
    return file.read_text().splitlines() if file.is_file() else []


def workspace_lints(tree):
    lints = tomllib.loads((tree / "Cargo.toml").read_text()).get("workspace", {}).get("lints", {})
    levels = {}
    for tool, entries in lints.items():
        for name, value in entries.items():
            level = value["level"] if isinstance(value, dict) else value
            levels[f"{tool}::{name}"] = level
    return levels


def workspace_members(tree):
    manifest = tomllib.loads((tree / "Cargo.toml").read_text())
    workspace = manifest.get("workspace", {})
    root = tree.resolve()
    excluded = {(tree / path).resolve() for path in workspace.get("exclude", [])}
    members = [tree] if "package" in manifest else []
    for pattern in workspace.get("members", []):
        members += [path for path in sorted(tree.glob(pattern)) if (path / "Cargo.toml").is_file()]
    return [
        member.resolve().relative_to(root).as_posix()
        for member in members
        if member.resolve().is_relative_to(root) and member.resolve() not in excluded
    ]


def check_recipes(tree):
    dump = json.loads(
        subprocess.run(
            ["just", "--justfile", str(tree / ".justfile"), "--dump", "--dump-format", "json"],
            cwd=tree,
            check=True,
            capture_output=True,
            text=True,
        ).stdout
    )
    recipes = {}
    modules = [dump]
    while modules:
        module = modules.pop()
        modules += module.get("modules", {}).values()
        for recipe in module["recipes"].values():
            if recipe["name"].startswith("check"):
                recipes[recipe["namepath"]] = recipe
    return recipes


def rule_file(tree, path):
    file = tree / path
    if not file.is_file():
        return None
    return json.loads(
        subprocess.run(
            ["yq", "-o", "json", ".", str(file)], check=True, capture_output=True, text=True
        ).stdout
    )


def added_lines_only_register_lints(repo, merge_base, head):
    diff = git(repo, "diff", "-U0", merge_base, head, "--", DYLINT_LIB).splitlines()
    for line in diff:
        if line.startswith(("+++", "---", "@@", "diff ", "index ")):
            continue
        if not line.startswith("+") or not DYLINT_REGISTRATION.match(line[1:]):
            return False
    return True


def findings(repo, base, head):
    protected_paths = load_protected_paths()
    merge_base = git(repo, "merge-base", base, head).strip()
    fields = git(repo, "diff", "--name-status", "--no-renames", "-z", merge_base, head).split("\0")
    changes = list(zip(fields[:-1:2], fields[1::2]))
    with tempfile.TemporaryDirectory() as base_dir, tempfile.TemporaryDirectory() as head_dir:
        before, after = Path(base_dir), Path(head_dir)
        export_tree(repo, merge_base, before)
        export_tree(repo, head, after)
        for tree in (before, after):
            for path in drop_escaping_symlinks(tree):
                yield f"symlink: {path}: points outside the repository, not followed"

        for status, path in changes:
            if is_protected(path, protected_paths):
                yield f"rule 1: {path}: protected path changed"
            registers_lints = (
                path == DYLINT_LIB
                and status == "M"
                and added_lines_only_register_lints(repo, merge_base, head)
            )
            if status != "A" and path.startswith(RULE_CODE_PREFIXES) and not registers_lints:
                yield f"rule 4: {path}: existing rule code or check script changed or deleted"

        enabled_before = Counter(read_lines(before, "lints/enabled.txt"))
        enabled_after = Counter(read_lines(after, "lints/enabled.txt"))
        for line in (enabled_before - enabled_after).elements():
            yield f"rule 2: lints/enabled.txt: line removed: {line}"
        for line in (enabled_after - enabled_before).elements():
            if not ENABLED_LINE.match(line):
                yield f"rule 2: lints/enabled.txt: added line is not `-D ui_lints::<name>`: {line}"

        levels_before, levels_after = workspace_lints(before), workspace_lints(after)
        for lint, level in levels_before.items():
            if lint not in levels_after:
                yield f"rule 3: Cargo.toml: [workspace.lints] {lint} removed"
            elif LINT_LEVELS.get(levels_after[lint], -1) < LINT_LEVELS.get(level, -1):
                yield f"rule 3: Cargo.toml: [workspace.lints] {lint} lowered from {level} to {levels_after[lint]}"
        for lint, level in levels_after.items():
            if lint not in levels_before and LINT_LEVELS.get(level, -1) < LINT_LEVELS["deny"]:
                yield f"rule 3: Cargo.toml: new [workspace.lints] {lint} is {level}, below deny"
        members_before, members_after = workspace_members(before), workspace_members(after)
        for member in members_before:
            if member not in members_after:
                yield f"rule 3: Cargo.toml: workspace member `{member}` removed"
        for member in members_after:
            manifest = tomllib.loads((after / member / "Cargo.toml").read_text())
            if manifest.get("lints", {}).get("workspace") is not True:
                path = (Path(member) / "Cargo.toml").as_posix()
                yield f"rule 3: {path}: workspace member lacks `[lints] workspace = true`"

        for status, path in changes:
            if status == "D" or not AST_GREP_RULE.match(path):
                continue
            rule_before, rule_after = rule_file(before, path) or {}, rule_file(after, path) or {}
            ignores_before = rule_before.get("ignores") or []
            for entry in rule_after.get("ignores") or []:
                if entry not in ignores_before:
                    yield f"rule 5: {path}: ignores: entry added: {entry}"
            if status == "A" and rule_after.get("severity") != "error":
                yield f"rule 5: {path}: new rule severity is {rule_after.get('severity')}, not error"

        recipes_before, recipes_after = check_recipes(before), check_recipes(after)
        for name, recipe in recipes_before.items():
            if name not in recipes_after:
                yield f"rule 6: justfile: check recipe `{name}` removed"
            elif recipes_after[name] != recipe:
                yield f"rule 6: justfile: check recipe `{name}` changed"


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--repo", type=Path, default=Path.cwd())
    parser.add_argument("base")
    parser.add_argument("head", nargs="?", default="HEAD")
    args = parser.parse_args()
    found = list(findings(args.repo, args.base, args.head))
    for finding in found:
        print(f"no-loosening {finding}", file=sys.stderr)
    if found:
        print(
            "no-loosening: this change loosens the gates. Only the maintainer does that, and merges "
            "past this check as repo admin: see lints/README.md.",
            file=sys.stderr,
        )
        return 1
    print("no-loosening: nothing loosened")
    return 0


if __name__ == "__main__":
    sys.exit(main())
