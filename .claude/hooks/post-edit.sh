#!/usr/bin/env bash
# PostToolUse check of the one file an agent just edited: ast-grep rules, rustfmt for .rs,
# check-docs for .md. Reports only, never rewrites the file. Exit 2 blocks with the report.
# Also marks the session as an editor of this worktree, for stop-gate.sh.
set -uo pipefail

root=$(pwd -P)
input=$(cat)
file=$(jq -r '.tool_input.file_path // empty' <<< "$input")
[[ -f "$file" ]] || exit 0
file=$(realpath "$file")
[[ "$file" == "$root"/* ]] || exit 0
file=./${file#"$root"/}

session=$(jq -r '.session_id // empty' <<< "$input")
if [[ "$session" =~ ^[A-Za-z0-9-]+$ ]]; then
    markers="$(git rev-parse --git-dir)/agent-hooks"
    mkdir -p "$markers"
    touch "$markers/edited-$session"
fi

status=0
ast-grep scan --color never "$file" 2>&1 || status=2
case "$file" in
    *.rs) rustfmt --check --edition 2024 --color never "$file" 2>&1 || status=2 ;;
    *.md) scripts/check-docs "$file" 2>&1 || status=2 ;;
esac
exit "$status"
