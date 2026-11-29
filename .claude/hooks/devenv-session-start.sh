#!/bin/sh
[ -n "$CLAUDE_ENV_FILE" ] && [ -n "$CLAUDE_PROJECT_DIR" ] || exit 0
command -v devenv >/dev/null 2>&1 || exit 0

cd "$CLAUDE_PROJECT_DIR" || exit 0
devenv shell --no-tui -- bash -c 'export -p' 2>/dev/null \
  | grep -Ev '^declare -x (PWD|OLDPWD|SHLVL|_)=' >>"$CLAUDE_ENV_FILE"
