#!/bin/sh
set -eu

name=$(jq -r .name)
case "$name" in
  -* | '') echo "invalid worktree name: $name" >&2; exit 1 ;;
esac
cd "$CLAUDE_PROJECT_DIR"
result=$(wt switch --create "$name" --yes --no-cd --format json)
printf '%s\n' "$result" | jq -r .path
