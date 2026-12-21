#!/usr/bin/env python3
"""PreToolUse guard for Bash: refuses commands that skip the gates or break the worktree env.

Reads the hook input (JSON) on stdin. Exits 2 with the fix on stderr to refuse, 0 to let the
command through. It reads the argv of each invocation, so text that only mentions a flag (a
commit message, a PR body) passes. Shell indirection (bash -c, eval, $(...)) is not followed.
"""

import json
import os
import re
import shlex
import sys
from pathlib import Path

PROJECT_DIR = Path(__file__).resolve().parents[2]
PUNCTUATION = ";&|()\n"
ASSIGNMENT = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*=")
TRANSPARENT_COMMANDS = {"command", "exec", "time", "nohup", "rtk"}
ENV_OPTIONS_WITH_ARG = {"-u", "--unset", "-C", "--chdir", "-S", "--split-string"}
GIT_OPTIONS_WITH_ARG = {"-C", "-c", "--git-dir", "--work-tree", "--namespace", "--config-env"}
COMMIT_SHORT_WITH_SEPARATE_ARG = set("mFCct")
COMMIT_SHORT_WITH_ATTACHED_ARG = set("uS")
COMMIT_LONG_WITH_ARG = {
    "--message",
    "--file",
    "--author",
    "--date",
    "--reuse-message",
    "--reedit-message",
    "--fixup",
    "--squash",
    "--template",
    "--cleanup",
    "--trailer",
    "--pathspec-from-file",
}
JUST_OPTIONS_WITH_ARG = {
    "--set",
    "--shell",
    "--shell-arg",
    "--color",
    "--dotenv-filename",
    "--dotenv-path",
    "--command",
    "-c",
    "--list-heading",
    "--list-prefix",
}
JUST_OPTIONS_CHANGING_JUSTFILE = {"-f", "--justfile", "-d", "--working-directory"}
JUST_OPTIONS_NOT_RUNNING = {
    "-s",
    "--show",
    "-l",
    "--list",
    "--summary",
    "--dump",
    "--evaluate",
    "--edit",
    "-n",
    "--dry-run",
    "--usage",
    "--groups",
    "--variables",
}
JUSTFILE_NAMES = {"justfile", ".justfile"}

NO_VERIFY_FIX = (
    "Blocked: the pre-commit hook is a required gate, so `git commit --no-verify` / `-n` is refused. "
    "Start Postgres and Redis with `just run-detached`, then commit with `devenv shell -- git commit`."
)
SKIP_FIX = (
    "Blocked: SKIP= turns prek hooks off. Fix the failing hook instead; "
    "`just check-commit` runs them all."
)
JUST_RUN_FIX = (
    "Blocked: `just run` opens the processes TUI and needs a TTY. "
    "Use `just run-detached` (Postgres + Redis, headless), then `just start <process>`."
)
MBX_CLEAN_FIX = (
    "Blocked: `mbx clean` deletes the target directory shared by every worktree. "
    "If a build sees another branch's code, `rm target` (the symlink only) and rebuild."
)


def tokenize(command):
    # shlex drops the newline that ends a comment: doubling it keeps the command boundary.
    command = command.replace("\\\n", "").replace("\n", "\n\n")
    lexer = shlex.shlex(command, posix=True, punctuation_chars=PUNCTUATION)
    lexer.whitespace = " \t\r"
    lexer.whitespace_split = True
    try:
        return list(lexer)
    except ValueError:
        return command.replace("\n", " \n ").split(" ")


def is_separator(token):
    return bool(token) and all(char in PUNCTUATION for char in token)


def segments(command):
    segment = []
    for token in tokenize(command):
        if is_separator(token):
            if segment:
                yield segment
            segment = []
        elif token:
            segment.append(token)
    if segment:
        yield segment


def unwrap(argv):
    env = {}
    i = 0
    while i < len(argv):
        token = argv[i]
        if ASSIGNMENT.match(token):
            name, value = token.split("=", 1)
            env[name] = value
            i += 1
        elif token == "env":
            i += 1
            while i < len(argv) and argv[i].startswith("-"):
                i += 2 if argv[i] in ENV_OPTIONS_WITH_ARG else 1
        elif token in TRANSPARENT_COMMANDS:
            i += 1
        elif token == "devenv" and argv[i + 1 : i + 3] == ["shell", "--"]:
            i += 3
        elif token == "direnv" and argv[i + 1 : i + 2] == ["exec"]:
            i += 3
        else:
            break
    return env, argv[i:]


def git_subcommand(argv):
    i = 1
    while i < len(argv) and argv[i].startswith("-"):
        i += 2 if argv[i] in GIT_OPTIONS_WITH_ARG else 1
    if i < len(argv):
        return argv[i], argv[i + 1 :]
    return None, []


def skips_commit_hooks(args):
    i = 0
    while i < len(args):
        arg = args[i]
        i += 1
        if arg == "--":
            return False
        if arg.startswith("--"):
            name = arg.split("=", 1)[0]
            if len(name) >= len("--no-v") and "--no-verify".startswith(name):
                return True
            if name in COMMIT_LONG_WITH_ARG and "=" not in arg:
                i += 1
        elif arg.startswith("-") and len(arg) > 1:
            for position, flag in enumerate(arg[1:], start=1):
                if flag == "n":
                    return True
                if flag in COMMIT_SHORT_WITH_ATTACHED_ARG:
                    break
                if flag in COMMIT_SHORT_WITH_SEPARATE_ARG:
                    if position == len(arg) - 1:
                        i += 1
                    break
    return False


def first_positional(args, options_with_arg):
    i = 0
    while i < len(args):
        arg = args[i]
        if arg == "--":
            return args[i + 1] if i + 1 < len(args) else None
        if not arg.startswith("-"):
            return arg
        i += 2 if arg in options_with_arg else 1
    return None


def nearest_justfile_dir(cwd):
    for directory in [cwd, *cwd.parents]:
        if directory.is_dir() and any(
            entry.name.lower() in JUSTFILE_NAMES for entry in directory.iterdir()
        ):
            return directory
    return None


def runs_root_just_run(args, cwd):
    options = {arg.split("=", 1)[0] for arg in args}
    if options & (JUST_OPTIONS_CHANGING_JUSTFILE | JUST_OPTIONS_NOT_RUNNING):
        return False
    if first_positional(args, JUST_OPTIONS_WITH_ARG) != "run":
        return False
    return nearest_justfile_dir(cwd) == PROJECT_DIR


def change_directory(cwd, previous, args):
    targets = [arg for arg in args if not arg.startswith("-") or arg == "-"]
    if not targets:
        return Path.home().resolve(), cwd
    if targets[-1] == "-":
        return previous, cwd
    target = Path(os.path.expanduser(targets[-1]))
    if target.is_absolute():
        return target.resolve(), cwd
    if cwd is None:
        return None, cwd
    return (cwd / target).resolve(), cwd


def violation(argv, cwd):
    if argv and argv[0] == "export":
        if any(arg.startswith("SKIP=") and arg != "SKIP=" for arg in argv[1:]):
            return SKIP_FIX
        return None
    env, argv = unwrap(argv)
    if not argv:
        return None
    program, args = Path(argv[0]).name, argv[1:]
    skip_set = bool(env.get("SKIP"))
    if program == "git":
        subcommand, commit_args = git_subcommand(argv)
        if subcommand == "commit":
            if skips_commit_hooks(commit_args):
                return NO_VERIFY_FIX
            if skip_set:
                return SKIP_FIX
    elif program == "prek" and skip_set:
        return SKIP_FIX
    elif program == "just" and cwd is not None and runs_root_just_run(args, cwd):
        return JUST_RUN_FIX
    elif program == "mbx" and first_positional(args, set()) == "clean":
        return MBX_CLEAN_FIX
    return None


def main():
    payload = json.load(sys.stdin)
    command = payload.get("tool_input", {}).get("command", "")
    cwd = Path(payload.get("cwd") or os.getcwd()).resolve()
    previous = None
    for argv in segments(command):
        if argv[0] == "cd":
            cwd, previous = change_directory(cwd, previous, argv[1:])
            continue
        message = violation(argv, cwd)
        if message:
            print(message, file=sys.stderr)
            return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
