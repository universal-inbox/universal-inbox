#!/usr/bin/env bash
# Stop gate: when this session edited files (post-edit.sh marked it) and the worktree has
# changes, runs `just check-agent` on the changed crates. Sessions that only read the
# worktree, such as a reviewer's, are not gated. Exit 2 blocks the stop with the failure.
set -uo pipefail

# 540 s: under the 600 s hook timeout, past which Claude Code lets the agent stop silently.
gate_timeout=540

input=$(cat)
session=$(jq -r '.session_id // empty' <<< "$input")
[[ "$session" =~ ^[A-Za-z0-9-]+$ ]] || exit 0
[[ -e "$(git rev-parse --git-dir)/agent-hooks/edited-$session" ]] || exit 0

stop_hook_active=$(jq -r '.stop_hook_active // false' <<< "$input")
changed=$(git status --porcelain --no-renames --untracked-files=all | cut -c4-)
[[ -n "$changed" ]] || exit 0

crates=$(while IFS= read -r path; do
    case "$path" in
        Cargo.toml | Cargo.lock | clippy.toml | .cargo/*) printf '%s\n' domain api web ;;
        src/*) echo domain ;;
        crates/*) printf '%s\n' domain api ;;
        api/*) echo api ;;
        web/*) echo web ;;
    esac
done <<< "$changed" | sort -u | paste -sd " ")
gate="just check-agent${crates:+ $crates}"

report=$(timeout "$gate_timeout" $gate 2>&1)
case $? in
    0) exit 0 ;;
    124)
        jq -n --arg message "Stop gate: $gate ran past $gate_timeout s and was stopped; CI is the check for this change." \
            '{systemMessage: $message}'
        exit 0
        ;;
esac

if [[ "$stop_hook_active" != true ]]; then
    echo "The Stop gate ($gate) failed. Fix what it reports before you stop; run the same command to check."
fi
head -n 50 <<< "$report"
exit 2
