# Universal Inbox

Universal Inbox centralizes notifications and tasks from GitHub, Linear, Slack, Notion, Todoist,
TickTick and Google Mail/Calendar/Drive into one inbox. All-Rust cargo workspace: shared domain
crate (`src/`), core crate the integrations build on (`crates/core/`), Actix-web API (`api/`), Dioxus
WASM frontend (`web/`).

## Commands

```bash
just check-all                    # lint + compile api, web and the domain crate (`just check`: domain and core crates only)
just test "<filter>" [RUST_LOG]   # domain and core crate tests; `cd api && just test` / `cd web && just test` for the others
just api test-browser [filter]    # Playwright scenarios; rebuilds web/public first
just run-detached                 # start Postgres + Redis headless (`just run` needs a TTY)
just start <process>              # ui-api, ui-workers, ui-web, ...; also `just stop`, `just logs`, `just status`
just down                         # stop this worktree's stack
just api ensure-db                # create the DB if missing, run migrations
cd api && just check-db           # refresh api/.sqlx/ after changing a query! or the schema
just check-docs                   # links, paths and recipes in the agent docs
just check-scripts                # every scripts/check-* (docs, hooks, no-loosening); prek and CI run it
just check-agent [domain|api|web] # what the Stop hook runs: ast-grep, docs, clippy of the named crates
devenv shell -- git commit        # the pre-commit hook needs this worktree's env
```

More commands, ports and env: [`.claude/QUICK_START.md`](.claude/QUICK_START.md).

## Gotchas

- Each worktree has its own Postgres/Redis/API ports in `devenv.local.nix`. Outside the devenv
  env (`devenv shell --`), commands fall back to 5432/6379 and hit the wrong DB.
- The pre-commit hook runs `just test` when `.rs` files are staged, and `just api test-browser`
  for `api/` ones: start Postgres and Redis first.
- With `SQLX_OFFLINE=true`, a changed `query!` fails to build until `cd api && just check-db`
  refreshes `api/.sqlx/`; commit those files with the change.
- Tests overflow the stack when a `RUST_MIN_STACK` below `104857600` is exported: `unset` it
  (`.cargo/config.toml` sets the right value).
- `target` is a per-worktree symlink: if a build sees another branch's code, `rm target` (the
  link only) and rebuild.
- Stop the worktree's processes (`just down`, then `just status`) before `wt remove` or `wt merge`.
- `just web run` rewrites the backend port in `web/Dioxus.toml`: revert it before committing.
- Claude Code hooks check your work. Each Edit/Write/MultiEdit runs ast-grep on the edited file,
  plus `rustfmt --check` for `.rs` or `just check-docs` for `.md`, and reports problems at once.
  Ending a turn after such edits, with a dirty tree, runs `just check-agent` on the changed crates
  and refuses the stop on failure: fix the code, don't work around it. Past 540 s the gate gives
  up with a warning and lets the turn end; CI checks then.
- Project lint rules take no inline exception. When one is wrong for your case, file an
  exception request instead of bending the code: [`lints/README.md`](lints/README.md).
- The gate wiring (hooks, settings, CI, lint config: "Protected paths" in `lints/README.md`) is
  locked: edits and the usual Bash writes to it are refused, and the `no-loosening` CI check fails
  a PR that loosens a rule. Post the diff you need in the Inbox for the maintainer.

## Area rules

`.claude/rules/` holds the conventions of each area. Claude Code loads a rule when it reads or
edits a matching file. Other agents (Codex reads this file as `AGENTS.md`) read the rule that
matches the files they change:

- [`api.md`](.claude/rules/api.md): `api/src/routes/`, `api/src/universal_inbox/`, `api/src/mcp/`, `api/src/billing/`
- [`database.md`](.claude/rules/database.md): `api/src/repository/`, `api/migrations/`, `api/.sqlx/`
- [`frontend.md`](.claude/rules/frontend.md): `web/`
- [`integrations.md`](.claude/rules/integrations.md): `api/src/integrations/`, `api/src/jobs/`, `crates/core/`, `src/third_party/`, `web/src/components/integrations/`
- [`observability.md`](.claude/rules/observability.md): `api/src/`, `crates/core/`
- [`testing.md`](.claude/rules/testing.md): `api/tests/`

Put a new convention in the rule of its area. `.claude/sessions/` and `.claude/docs/archive/`
are past records, not guidance.

## Issue tracking and session close

Use beads for all task tracking (`bd ready`, `bd show <id>`, `bd update <id> --claim`,
`bd close <id>`), not TodoWrite or markdown TODOs. `bd remember` stores lasting knowledge;
`bd prime` prints the full workflow.

Before ending a session: file follow-up issues, run `just check-all` and the tests of what you
changed, then `bd dolt push`. Push git branches only when asked.

If `AGENTS.local.md` exists at the repository root, read it: it holds local, untracked agent
instructions.
