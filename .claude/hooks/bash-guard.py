#!/usr/bin/env python3
"""PreToolUse guard for Bash: refuses commands that skip the gates, write to the gate wiring or
break the worktree env.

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
APPLY_READING_OPTIONS = {"--check", "--stat", "--numstat", "--summary"}
APPLY_READING_MODIFIERS = re.compile(
    r"-|-[Rv3]|-p\d+|--(?:index|cached|3way|reverse|verbose|directory=.+)"
)
# Without quotes, redirects, escapes, comments or expansions, tokenize() sees what bash runs.
PLAIN_COMMAND = re.compile(r"[\w./:@%+=,;&| \t\n-]+")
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
# lints/README.md, "Protected paths": a trailing "/**" protects the directory and everything in it.
PROTECTED_PATHS = (
    "lints/ui_lints/dylint.toml",
    "lints/README.md",
    "sgconfig.yml",
    "clippy.toml",
    "deny.toml",
    ".pre-commit-config.yaml",
    ".claude/settings.json",
    ".claude/hooks/**",
    ".github/**",
)
REDIRECT = re.compile(r"^[^\s<>]*?\d*>>?(?P<target>[^\s<>]*)$")
REMOVING_COMMANDS = {"rm", "rmdir", "unlink", "shred"}
WRITING_COMMANDS = {"tee", "truncate", "touch"}
COPYING_COMMANDS = {"cp", "install", "ln", "rsync"}
TAR_DIRECTORY_OPTIONS = {"-C", "--directory"}
# A source name the shell still expands (glob, brace, variable): its copy's final name is unknown.
UNRESOLVED_NAME = re.compile(r"[*?\[\]{}$`~]")
IN_PLACE_EDITORS = {"sed", "perl"}
GIT_REMOVING_SUBCOMMANDS = {"rm", "mv"}
PATCH_NAMES = re.compile(r"^(?:\+\+\+|---|diff --git) \s*(?P<names>\S.*)")
PATCH_RENAME = re.compile(r"^(?:rename|copy) (?:from|to|old|new) \s*(?P<names>\S.*)")
QUOTED_NAME = re.compile(r'"(?:[^"\\]|\\(?:[abfnrtv"\\]|[0-3][0-7]{2}))*"')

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
PROTECTED_FIX = (
    "Blocked: {path} is gate wiring, a protected path that only the maintainer changes. "
    "Post the diff you need in the Inbox, or file an exception request: see lints/README.md."
)
ADMIN_MERGE_FIX = (
    "Blocked: `gh pr merge --admin` merges past the required checks. "
    "Only the maintainer merges, by hand."
)


def tokenize(command):
    # shlex drops the newline that ends a comment: doubling it keeps the command boundary.
    command = command.replace("\\\n", "").replace("\n", "\n\n")
    # `>|` (clobber) is a redirect, not a pipe: keep its target in the same segment.
    command = command.replace(">|", ">")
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


def repo_relative(path, cwd):
    target = Path(os.path.expanduser(path))
    if not target.is_absolute():
        target = (cwd or PROJECT_DIR) / target
    try:
        return Path(os.path.normpath(target)).relative_to(PROJECT_DIR).as_posix()
    except ValueError:
        return None


def is_protected(path, cwd, including_parents=False):
    relative = repo_relative(path, cwd)
    if relative is None:
        return False
    for protected in PROTECTED_PATHS:
        root = protected.removesuffix("/**")
        if relative == root or (protected.endswith("/**") and relative.startswith(root + "/")):
            return True
        if including_parents and (relative == "." or root.startswith(relative + "/")):
            return True
    return False


def option_values(args, names):
    """Values of the options in `names` (`--name=value`, `--name value`, `-xvalue`, `-x value`,
    and abbreviated long names such as `--sour`), and the indexes of the separate values, which
    are not positionals."""
    values, value_indexes = [], set()
    for i, arg in enumerate(args):
        if arg == "--":
            break
        for name in names:
            if name.startswith("--"):
                option, equals, value = arg.partition("=")
                if len(option) < 3 or not name.startswith(option):
                    continue
                if equals:
                    values.append(value)
                elif i + 1 < len(args):
                    values.append(args[i + 1])
                    value_indexes.add(i + 1)
                continue
            bundle = re.match(rf"^-[a-zA-Z]*?{name[1]}(.*)$", arg)
            if not bundle or arg.startswith("--"):
                continue
            if bundle.group(1):
                values.append(bundle.group(1))
            elif i + 1 < len(args):
                values.append(args[i + 1])
                value_indexes.add(i + 1)
    return values, value_indexes


def positionals_without(args, value_indexes):
    return positionals([arg for i, arg in enumerate(args) if i not in value_indexes])


def positionals(args):
    result = []
    options_done = False
    for arg in args:
        if not options_done and arg == "--":
            options_done = True
        elif options_done or not arg.startswith("-") or arg == "-":
            result.append(arg)
    return result


def redirect_targets(argv):
    for i, token in enumerate(argv):
        match = REDIRECT.match(token)
        if match:
            target = match["target"] or (argv[i + 1] if i + 1 < len(argv) else "")
            if target and not target.startswith("&"):
                yield target


def patched_paths(patch_files, cwd, strip):
    for patch_file in patch_files:
        try:
            lines = (Path(cwd or PROJECT_DIR) / patch_file).read_bytes().decode().split("\n")
        except (OSError, UnicodeDecodeError):
            continue
        for line in lines:
            match = PATCH_NAMES.match(line)
            if match:
                for path in patch_names(match["names"]):
                    yield from stripped(path, strip)
            match = PATCH_RENAME.match(line)
            if match:
                # git strips one component less here: these names have no `a/` or `b/` prefix.
                for path in patch_names(match["names"]):
                    yield from stripped(path, max(strip - 1, 0))


def patch_names(text):
    """Every name `git apply` may read in the text after a patch line's keyword: quoted names
    unquoted, and for a bare name, which may hold spaces, the text up to each blank."""
    for quoted in QUOTED_NAME.findall(text):
        yield quoted[1:-1].encode().decode("unicode_escape")
    for blank in re.finditer(r"\s|$", text):
        yield text[: blank.start()]


def stripped(path, strip):
    """The path `git apply -p<strip>` writes, and the path as written, for a patch without the
    `a/` and `b/` prefixes."""
    yield "/".join(path.split("/")[strip:]) or "."
    yield path


def copy_destinations(destination, sources, recursive, into_destination):
    if into_destination:
        return [(destination, True)]
    copied = [(destination, False)]
    for source in sources:
        name = os.path.basename(source)
        if name in {"", ".", ".."} or UNRESOLVED_NAME.search(name):
            copied.append((destination, True))
        else:
            copied.append((os.path.join(destination, name), recursive))
    return copied


def tar_extracts(args):
    bundled = [arg for arg in args[:1] if not arg.startswith("-")]
    short = [arg for arg in args if arg.startswith("-") and not arg.startswith("--")]
    return "--extract" in args or any("x" in arg.lstrip("-") for arg in bundled + short)


def restored_paths(subcommand, args):
    """Paths that `git checkout`/`git restore` overwrite. Restoring from a revision rewrites whole
    directories (`git checkout HEAD~3 -- .claude`), so its pathspecs also match parents of a
    protected path; restoring from the index only discards local edits."""
    if subcommand == "restore":
        sources, value_indexes = option_values(args, {"-s", "--source"})
        from_revision = bool(sources)
        restored = [(path, from_revision) for path in positionals_without(args, value_indexes)]
    elif "--" in args:
        separator = args.index("--")
        from_revision = bool(positionals(args[:separator]))
        restored = [(path, from_revision) for path in args[separator + 1 :]]
    else:
        from_revision = bool(positionals(args))
        restored = [(path, True) for path in positionals(args)[1:]]
    if from_revision and any(arg.startswith("--pathspec-from-file") for arg in args):
        restored.append((".", True))
    return restored


def applied_paths(args, cwd):
    """Paths that `git apply` writes. A patch read from stdin is not seen, so it counts as
    writing the whole current directory."""
    directories, directory_indexes = option_values(args, {"--directory"})
    strips, strip_indexes = option_values(args, {"-p"})
    patches = positionals_without(args, directory_indexes | strip_indexes)
    if not patches or "-" in patches or not all(strip.isdigit() for strip in strips):
        return [(".", True)]
    strip = int(strips[-1]) if strips else 1
    return [
        (os.path.join(directory, path), False)
        for path in patched_paths(patches, cwd, strip)
        for directory in directories or [""]
    ]


def only_reads_patch(argv, command):
    """Whether this is `git apply --check`, `--stat`, `--numstat` or `--summary`. Git still writes
    with `--apply`, its abbreviations, `--no-check` or `--exclude --check`, so an argument that is
    not known to be harmless counts as a write. So does a variable (`GIT_TRACE` names a file to
    write) or `env` (`-S` runs another command)."""
    variables, git = unwrap(argv)
    if variables or "env" in argv or not PLAIN_COMMAND.fullmatch(command):
        return False
    if not git or Path(git[0]).name != "git":
        return False
    subcommand, args = git_subcommand(git)
    options = {arg for arg in args if arg.startswith("-")}
    return (
        subcommand == "apply"
        and bool(options & APPLY_READING_OPTIONS)
        and all(APPLY_READING_MODIFIERS.fullmatch(arg) for arg in options - APPLY_READING_OPTIONS)
    )


def git_directory(args):
    """The directory that `git -C <dir> ...` runs in, relative to the shell's."""
    directory, i = "", 0
    while i < len(args) and args[i].startswith("-"):
        if args[i] == "-C" and i + 1 < len(args):
            directory = os.path.join(directory, args[i + 1])
        i += 2 if args[i] in GIT_OPTIONS_WITH_ARG else 1
    return directory


def written_paths(program, args, cwd):
    files = positionals(args)
    if program in REMOVING_COMMANDS:
        return [(path, True) for path in files]
    if program in WRITING_COMMANDS:
        return [(path, False) for path in files]
    if program == "mv" or program in COPYING_COMMANDS:
        targets, value_indexes = option_values(args, {"-t", "--target-directory"})
        files = positionals_without(args, value_indexes)
    if program == "mv":
        return [(path, True) for path in files + targets]
    if program in COPYING_COMMANDS:
        sources = files if targets else files[:-1]
        recursive = program == "rsync" or any(
            arg in {"--recursive", "--archive"} or re.match(r"^-[a-zA-Z]*[rRa]", arg) for arg in args
        )
        into_destination = any(
            arg == "--no-target-directory" or re.match(r"^-[a-zA-Z]*T", arg) for arg in args
        )
        return [
            copied
            for destination in targets or files[-1:]
            for copied in copy_destinations(destination, sources, recursive, into_destination)
        ]
    if program == "tar" and tar_extracts(args):
        directories, _ = option_values(args, TAR_DIRECTORY_OPTIONS)
        return [(path, True) for path in directories or ["."]]
    if program == "dd":
        return [(arg[3:], False) for arg in args if arg.startswith("of=")]
    if program in IN_PLACE_EDITORS and any(
        arg.startswith("--in-place") or re.match(r"^-[a-zA-Z]*i", arg) for arg in args
    ):
        return [(path, False) for path in files]
    if program == "git":
        subcommand, rest = git_subcommand(["git", *args])
        directory = git_directory(args)
        if subcommand in {"checkout", "restore"}:
            written = restored_paths(subcommand, rest)
        elif subcommand in GIT_REMOVING_SUBCOMMANDS:
            from_file = [(".", True)] if any(arg.startswith("--pathspec-from-file") for arg in rest) else []
            written = [(path, True) for path in positionals(rest)] + from_file
        elif subcommand == "apply":
            written = applied_paths(rest, os.path.join(cwd or PROJECT_DIR, directory))
            return [(os.path.join(directory, path), parents) for path, parents in written] + written
        else:
            return []
        return [(os.path.join(directory, path), parents) for path, parents in written]
    return []


def protected_write(argv, program, args, cwd):
    candidates = [(target, False) for target in redirect_targets(argv)]
    candidates += written_paths(program, args, cwd)
    for path, including_parents in candidates:
        if is_protected(path, cwd, including_parents):
            return PROTECTED_FIX.format(path=path)
    return None


def admin_merge(program, args):
    merging = any(args[i : i + 2] == ["pr", "merge"] for i in range(len(args) - 1))
    admin = any(
        arg == "--admin" or (arg.startswith("--admin=") and arg[8:].lower() not in {"false", "0"})
        for arg in args
    )
    return program == "gh" and merging and admin


def violation(argv, cwd):
    if argv and argv[0] == "export":
        message = protected_write(argv, "export", argv[1:], cwd)
        if message:
            return message
        if any(arg.startswith("SKIP=") and arg != "SKIP=" for arg in argv[1:]):
            return SKIP_FIX
        return None
    env, argv = unwrap(argv)
    if not argv:
        return None
    program, args = Path(argv[0]).name, argv[1:]
    message = protected_write(argv, program, args, cwd)
    if message:
        return message
    if admin_merge(program, args):
        return ADMIN_MERGE_FIX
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
        if only_reads_patch(argv, command):
            continue
        message = violation(argv, cwd)
        if message:
            print(message, file=sys.stderr)
            return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
