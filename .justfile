import ".common-rust.justfile"

import? '.justfile.local'

mod web
mod api
mod docker
mod doc

[private]
default:
    @just --choose

## Environment info
print-env-info:
    #!/usr/bin/env bash
    echo "╭──────────────────────────────────────────────────────────────╮"
    echo "│              Universal Inbox Environment Info                │"
    echo "╰──────────────────────────────────────────────────────────────╯"
    echo ""
    echo "🌐 Web UI:           http://localhost:${DX_SERVE_PORT:-8080}"
    echo "🔌 API:              http://localhost:${API_PORT:-8000}"
    echo "🐘 PostgreSQL:       postgres://postgres:password@127.0.0.1:${PGPORT:-5432}/universal-inbox"
    echo "📮 Redis:            redis://127.0.0.1:${REDIS_PORT:-6379}"

## Build recipes
build-release-all: build-release
    just web build-release
    just api build-release

## Dev recipes
check-all: check check-pii-logging
    just web check
    just api check

# Fails when a `Pii` value is exposed inside a tracing macro or a
# `#[tracing::instrument]` attribute: that sends personal data to telemetry.
# Text-based, so a value exposed into a variable first and logged later slips
# through (the exporter-side redaction stays the safety net).
check-pii-logging:
    #!/usr/bin/env bash
    set -euo pipefail
    macro='\b(?:trace|debug|info|warn|error|event|span|(?:trace|debug|info|warn|error)_span)!\([^;]*?\.(?:expose|into_inner)\(\)'
    attribute='#\[(?:tracing::)?instrument\([^\]]*?\.(?:expose|into_inner)\(\)'
    if rg --multiline --line-number --glob '*.rs' "$macro|$attribute" src api web; then
        echo "error: Pii::expose()/into_inner() inside tracing leaks personal data to telemetry" >&2
        exit 1
    fi

# Checks the tools agents need beyond the devenv shell (the run-universal-inbox skill
# drives the web app with agent-browser).
ai-doctor:
    #!/usr/bin/env bash
    set -euo pipefail
    if ! command -v agent-browser >/dev/null; then
        echo "error: agent-browser not found: npm i -g agent-browser && agent-browser install" >&2
        exit 1
    fi
    agent-browser --version
    agent-browser doctor --offline

# The rg line backs HYG-02: a trailing `// ast-grep-ignore` silences every rule on
# its own line, HYG-02 included, and ast-grep has no flag to turn suppressions off.
check-sg:
    #!/usr/bin/env bash
    set -uo pipefail
    status=0
    ast-grep test || status=1
    ast-grep scan || status=1
    rg -n 'ast-grep-ignore' -g '*.rs' .
    case $? in
        0) echo "error[hyg-02-no-inline-exception]: ast-grep-ignore silences project rules" >&2; status=1 ;;
        1) ;;
        *) status=1 ;;
    esac
    if [ "$status" -ne 0 ]; then
        echo "Project rules cannot be silenced in source. If a rule is wrong for this case, file an exception request: see lints/README.md." >&2
    fi
    exit "$status"

[positional-arguments]
check-docs *files:
    scripts/check-docs "$@"

check-claude-hooks:
    scripts/check-claude-hooks
    scripts/check-subagent-worktree-cleanup

# Fails when <head> loosens a gate since its merge base with <base> (lints/README.md, "Protected
# paths"). CI runs it from the base branch's checkout on the pull request's repository.
[positional-arguments]
check-no-loosening base head="HEAD" repo=".":
    python3 -I .github/scripts/no-loosening.py --repo "$3" "$1" "$2"

# Runs every scripts/check-*, so a new check script needs no wiring change.
check-scripts:
    #!/usr/bin/env bash
    set -uo pipefail
    status=0
    for script in scripts/check-*; do
        "$script" || { echo "error: $script failed" >&2; status=1; }
    done
    exit "$status"

# What the agent Stop hook runs: the fast checks, then clippy on the named crates (domain, api, web).
[positional-arguments]
check-agent *crates: check-sg check-docs
    #!/usr/bin/env bash
    set -euo pipefail
    for crate in "$@"; do
        case "$crate" in
            domain) cargo clippy --quiet --tests --all-features -- -D warnings ;;
            api) (cd api && cargo clippy --quiet --tests --all-features -- -D warnings) ;;
            web) (cd web && cargo clippy --quiet --tests -- -D warnings) ;;
            *) echo "check-agent: unknown crate $crate (domain, api or web)" >&2; exit 1 ;;
        esac
    done

format-all:
    cargo fmt --all

check-format:
    cargo fmt --all --check

lint-dockerfile:
    hadolint Dockerfile

check-deny:
    cargo deny --workspace check advisories sources bans licenses

check-vet:
    cargo vet --locked

@check-commit:
    env SKIP= prek run -a

## Test recipes
test-all: test
    just web test
    just api test

## Run recipes
@create-docker-network:
    #!/usr/bin/env bash
    docker network ls | awk '{print $2}' | grep -q '^universal-inbox$' \
        || docker network create universal-inbox;

run:
    exec devenv up

# Start the stack detached + headless (no TUI) — for agents / CI / non-interactive shells.
# Brings up postgres + redis; app services (ui-*) stay stopped, start them with `just start`.
# Idempotent: a no-op if the stack is already running. Tear down with `just down`.
run-detached:
    devenv up -d --no-tui
    devenv processes wait

# Stop the stack started by `run` or `run-detached`.
@down:
    devenv processes down

@start service:
    devenv processes start {{ service }}

@stop service:
    devenv processes stop {{ service }}

@logs service:
    devenv processes logs {{ service }}

status:
    devenv processes list

open:
    open "http://localhost:${DX_SERVE_PORT:-8000}"
