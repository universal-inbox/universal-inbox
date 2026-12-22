#!/usr/bin/env bash
# Runs a check hook of this directory in the worktree's devenv env, hook input on stdin.
# The check prints its report on stdout and exits 2 to block: the report then goes to stderr,
# where Claude Code shows it to the agent. devenv's own logs are shown only if devenv fails.
set -uo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
check="$root/.claude/hooks/$1"
cd "$root"

if [[ "${DEVENV_ROOT:-}" == "$root" ]]; then
    report=$("$check")
    status=$?
else
    devenv_log=$(mktemp)
    trap 'rm -f "$devenv_log"' EXIT
    report=$(devenv --quiet shell --no-tui -- "$check" 2>"$devenv_log")
    status=$?
    [[ $status -eq 0 || $status -eq 2 ]] || cat "$devenv_log" >&2
fi

if [[ $status -eq 2 ]]; then
    printf '%s\n' "$report" >&2
else
    printf '%s' "$report"
fi
exit "$status"
