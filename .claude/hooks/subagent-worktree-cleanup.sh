#!/bin/sh
set -eu

agent_id=$(jq -r '.agent_id | strings')
case "$agent_id" in
  '' | *[!A-Za-z0-9_-]*) echo "invalid agent id: $agent_id" >&2; exit 1 ;;
esac
branch="agent-$agent_id"
cd "$CLAUDE_PROJECT_DIR"
worktree=$(git worktree list --porcelain | awk -v ref="branch refs/heads/$branch" '
  /^worktree / { path = substr($0, 10) }
  $0 == ref { print path }
')
[ -n "$worktree" ] || exit 0
if [ -n "$(git -C "$worktree" status --porcelain --untracked-files=all)" ]; then
  echo "kept $worktree: it has uncommitted changes" >&2
  exit 0
fi
if [ -n "$(git rev-list "$branch" --not --exclude="$branch" --branches)" ]; then
  echo "kept $worktree: $branch has commits no other branch has" >&2
  exit 0
fi
wt remove "$branch" --foreground --yes --force-delete >&2 || exit 1
