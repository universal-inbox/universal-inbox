#!/usr/bin/env python3
"""Fails when a change loosens the project's gates: the six rules of lints/README.md, "Protected paths".

Usage: no-loosening.py [--repo DIR] BASE [HEAD]

Compares HEAD (default HEAD) with its merge base with BASE, in the git repository DIR (default
the current directory). Both trees are exported from git objects and only read: nothing from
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
    """Writes every blob and symlink of `revision` under `destination`. Unlike `git archive`, no
    `.gitattributes` of the tree applies, so `export-ignore` cannot hide a file."""
    entries = []
    for entry in git(repo, "ls-tree", "-r", "-z", "--full-tree", revision).split("\0")[:-1]:
        info, path = entry.split("\t", 1)
        mode, kind, sha = info.split()
        if kind == "blob":
            entries.append((mode, sha, path))
    # Git never writes a tree with an entry under a symlink, but a hand-made one would make the
    # writes below follow that symlink out of `destination`.
    counts = Counter(Path(path) for _, _, path in entries)
    for path, count in counts.items():
        if count > 1 or not counts.keys().isdisjoint(path.parents):
            raise ValueError(f"malformed tree, two entries overlap: {path.as_posix()!r}")
    batch = subprocess.run(
        ["git", "-C", str(repo), "cat-file", "--batch"],
        input="".join(f"{sha}\n" for _, sha, _ in entries).encode(),
        check=True,
        capture_output=True,
    ).stdout
    offset = 0
    for mode, sha, path in entries:
        header_end = batch.index(b"\n", offset)
        size = int(batch[offset:header_end].split()[2])
        content = batch[header_end + 1 : header_end + 1 + size]
        offset = header_end + 1 + size + 1
        target = destination / path
        if ".." in Path(path).parts or Path(path).is_absolute():
            raise ValueError(f"tree path leaves the repository: {path}")
        target.parent.mkdir(parents=True, exist_ok=True)
        if mode == "120000":
            target.symlink_to(content.decode())
        else:
            target.write_bytes(content)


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
    excluded = [(tree / path).resolve() for path in workspace.get("exclude", [])]
    inherited = {
        name: (root / dependency["path"]).resolve()
        for name, dependency in workspace.get("dependencies", {}).items()
        if isinstance(dependency, dict) and "path" in dependency
    }
    members = [tree] if "package" in manifest else []
    for pattern in workspace.get("members", []):
        members += [path for path in sorted(tree.glob(pattern)) if (path / "Cargo.toml").is_file()]
    found, pending = set(), [(member.resolve(), True) for member in members]
    while pending:
        member, listed = pending.pop()
        if member in found or not member.is_relative_to(root):
            continue
        # `exclude` drops path dependencies only: Cargo keeps a crate listed in `members`.
        if not listed and any(member.is_relative_to(path) for path in excluded):
            continue
        found.add(member)
        # Cargo also makes every in-tree path dependency of a member a member.
        pending += [
            (path, False)
            for path in path_dependencies(member, inherited)
            if (path / "Cargo.toml").is_file()
        ]
    return sorted(member.relative_to(root).as_posix() for member in found)


def path_dependencies(member, inherited):
    manifest = tomllib.loads((member / "Cargo.toml").read_text())
    for table in [manifest, *manifest.get("target", {}).values()]:
        for section in ("dependencies", "dev-dependencies", "build-dependencies"):
            for name, dependency in table.get(section, {}).items():
                if not isinstance(dependency, dict):
                    continue
                if "path" in dependency:
                    yield (member / dependency["path"]).resolve()
                elif dependency.get("workspace") is True and name in inherited:
                    yield inherited[name]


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
    recipes, settings = {}, {}
    modules = [("", dump)]
    while modules:
        path, module = modules.pop()
        modules += [(f"{path}::{name}", child) for name, child in module.get("modules", {}).items()]
        # A module's settings and variables change how its check recipes run (`set shell`).
        settings[path or "root"] = {
            "settings": module.get("settings"),
            "assignments": module.get("assignments"),
        }
        for recipe in module["recipes"].values():
            if recipe["name"].startswith("check"):
                recipes[recipe["namepath"]] = recipe
    return recipes, settings


def rule_documents(tree, path):
    """The rules of an ast-grep rule file: one per `---` YAML document."""
    file = tree / path
    if not file.is_file():
        return []
    output = subprocess.run(
        ["yq", "eval-all", "-o", "json", "-I", "0", "[.]", str(file)],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    return [document or {} for document in json.loads(output)]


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
            rules_before, rules_after = rule_documents(before, path), rule_documents(after, path)
            ignores_before = {rule.get("id"): rule.get("ignores") or [] for rule in rules_before}
            for rule in rules_after:
                for entry in rule.get("ignores") or []:
                    if entry not in ignores_before.get(rule.get("id"), []):
                        yield f"rule 5: {path}: ignores: entry added: {entry}"
                if rule.get("id") not in ignores_before and rule.get("severity") != "error":
                    yield f"rule 5: {path}: new rule severity is {rule.get('severity')}, not error"

        (recipes_before, settings_before), (recipes_after, settings_after) = (
            check_recipes(before),
            check_recipes(after),
        )
        for name, recipe in recipes_before.items():
            if name not in recipes_after:
                yield f"rule 6: justfile: check recipe `{name}` removed"
            elif recipes_after[name] != recipe:
                yield f"rule 6: justfile: check recipe `{name}` changed"
        for module, module_settings in settings_before.items():
            if settings_after.get(module, module_settings) != module_settings:
                yield f"rule 6: justfile: settings or variables of module `{module}` changed"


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
