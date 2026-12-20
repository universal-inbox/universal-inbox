#!/bin/sh
set -eu

worktree_path=$(jq -r .worktree_path)
wt -C "$CLAUDE_PROJECT_DIR" remove "$worktree_path" --foreground --yes >&2
