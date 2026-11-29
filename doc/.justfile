set fallback

[private]
default:
    @just --choose

run:
    mdbook serve --open

build:
    mdbook build

test:
    mdbook test

# Regenerate every documentation screenshot by driving a headless Chromium
# against the locally running Universal Inbox. Requires the dev stack to be
# up (`just start ui-api`, `just start ui-workers`, `just start ui-web`) and
# Playwright Chromium (provided by devenv).
#
# Every worktree gets its own hashed ports so the recipe relies on the env
# vars exposed by `devenv.nix` and `devenv.local.nix` (API_PORT, DX_SERVE_PORT,
# UNIVERSAL_INBOX__*). If devenv is installed but the recipe is invoked from a
# shell where the vars aren't loaded, we auto-source them from the worktree root.
#
# Usage:
#   just doc::update-screenshots                   # regenerate everything
#   just doc::update-screenshots inbox-screen      # filter by manifest name
#   just doc::update-screenshots inbox-screen,login-page
update-screenshots only="":
    #!/usr/bin/env bash
    set -euo pipefail

    # Auto-load env vars from the worktree's devenv config if they're missing. The dev
    # stack uses hashed ports per worktree — without these we'd hit the wrong host.
    if [ -z "${API_PORT:-}" ] || [ -z "${DX_SERVE_PORT:-}" ]; then
        if command -v devenv >/dev/null 2>&1; then
            eval "$(cd "{{ justfile_directory() }}/.." && devenv shell --no-tui -- bash -c 'export -p' 2>/dev/null | grep -Ev '^declare -x (PWD|OLDPWD|SHLVL|_)=' || true)"
        fi
    fi

    if [ -z "${API_PORT:-}" ] || [ -z "${DX_SERVE_PORT:-}" ]; then
        echo "ERROR: API_PORT and/or DX_SERVE_PORT are not set."
        echo "Run from a devenv shell (auto-activated by 'devenv hook'), or through 'devenv shell --', before invoking this recipe."
        exit 1
    fi

    curl -fsS "http://localhost:${API_PORT}/ping" >/dev/null \
        || { echo "API not running on :${API_PORT}. Run: just start ui-api"; exit 1; }
    curl -fsS "http://localhost:${DX_SERVE_PORT}/" >/dev/null \
        || { echo "Web not running on :${DX_SERVE_PORT}. Run: just start ui-web"; exit 1; }

    only_flag=""
    if [ -n "{{only}}" ]; then
        only_flag="--only={{only}}"
    fi
    cd ../api
    just generate-doc-screenshots "http://localhost:${DX_SERVE_PORT}" "../doc/src" "$only_flag"
