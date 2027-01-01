# Quick Start

> Reference, read on demand: the everyday commands are in `CLAUDE.md`. Build/test/service
> commands, per-worktree ports, browser tests.

## Build & Test (run from the relevant project dir)

```bash
just test                  # all tests (root crate)
just test "pattern"        # filter by name
just test "pattern" debug  # filter + debug logs (best for debugging)
just check                 # lint + compile checks
just build                 # build
just format                # format
cd api && just test        # API tests   |   cd web && just test   # web tests
just check-all | just test-all   # whole workspace
```

mbx builds workspace crates without Cargo incremental state: put `MBX_INCREMENTAL=1`
in `.env` (main checkout, copied into new worktrees) to rebuild the api test
binaries in ~15s instead of ~45s after an edit.

macOS: random API test failures with `Can't assign requested address` (os error 49) mean the
ephemeral ports ran out. Each API test leaves ~5 sockets in TIME_WAIT (2 Postgres, 3 Redis), plus one
per wiremock server it uses and one per HTTP connection (`api/scripts/count-time-wait.sh` counts
them); macOS has 16k ephemeral ports (49152–65535) and keeps
TIME_WAIT 2 × `net.inet.tcp.msl` = 30 s, so suites run back to back can exhaust them. Shorten
TIME_WAIT to 2 s with `sudo sysctl -w net.inet.tcp.msl=1000`: it resets on reboot, add
`net.inet.tcp.msl=1000` to `/etc/sysctl.conf` to keep it.

## Database

```bash
just api ensure-db    # create DB if missing + run SQLx migrations
just api migrate-db   # run migrations
just api clear-cache  # flush Redis
just connect-to-db    # psql into the DB
cd api && just check-db
```

## Dev Servers (devenv processes)

`just run` / `just run-detached` start the `processes` declared in `devenv.nix` (devenv native
process manager). `postgres` + `redis` (devenv services, data in the worktree's
`.devenv/state`) start automatically; app processes `ui-api` `ui-workers` `ui-web`
`build-tailwind` `bundle-js` `caddy` `stripe-listen` have `start.enable = false` — start them
explicitly. `stripe-listen` (`just api stripe-listen`) forwards Stripe webhooks to the local
API; it is only useful with `[application.billing]` configured.

```bash
just run               # start pg+redis then open the processes TUI (needs a TTY: people only)
just run-detached      # AGENTS: start pg+redis headless (no TUI) and wait until ready; idempotent
just down              # stop the stack started by run or run-detached
just start ui-api      # start one process: ui-api | ui-workers | ui-web | postgres | redis
just stop <proc>       # stop one process
just status            # process states (devenv processes list)
just logs <proc>       # last 100 lines of a process
just print-env-info    # URLs/ports for web, API, Postgres, Redis
```

Always run service/test commands through `devenv shell --` (or inside a shell auto-activated by
`devenv hook`) so the worktree's ports load — see **Worktree** below. `just run-detached` is the headless
equivalent of `just run`.

## Browser tests (`api/tests/browser_features/`, features in `api/tests/features/browser/`)

Need **only postgresql + redis** up (`just run-detached`) — the `browser_tested_app` fixture
spawns its own API in-process and serves the prebuilt WASM frontend from `web/public/`.

```bash
just run-detached                              # pg + redis (once)
just api test-browser                          # builds web/public/ then runs ALL browser tests
just api test-browser test_user_can_register   # ...filter to one test (substring)
```

`just api test-browser` rebuilds the frontend (`just web build-ci`) before running — required
because the test reads `web/public/` (gitignored), not your `.rs` source. Don't call
`cargo nextest` directly: from the workspace root it only runs the domain and core crates (0 browser
tests), and you'd skip the frontend rebuild.

## Committing — pre-commit hook needs Postgres + Redis

The pre-commit hook (`.pre-commit-config.yaml`) runs `just format`, `just check` and `just test`
when `.rs` files are staged, then the root `test-browser` hook (`just api test-browser`, which
rebuilds the frontend first) when `api/` `.rs` files are staged. Both include integration tests,
so **Postgres and Redis must be running or the commit fails**.

```bash
devenv shell -- just run-detached         # pg + redis (idempotent)
devenv shell -- git commit -m "..."       # hook uses this worktree's ports
```

## Test Data

```bash
just api generate-user   # seeds test+{uuid}@test.com / test-password-123456 with sample data
```

## Worktree (worktrunk) — per-worktree ports

```bash
wt switch --create my-feature --yes   # isolated ports, written into devenv.local.nix
devenv shell -- <command>            # run with the worktree env loaded
```

Each worktree gets its own ports, not 5432/6379. On create, worktrunk
(`.config/wt.toml` pre-start hook) writes `devenv.local.nix` with branch-hashed ports:
`services.postgres.port`, `services.redis.port` and `processes.<name>.ports.http.allocate` for
`ui-api` `ui-workers` `ui-web` `caddy`. devenv merges `devenv.local.nix` into `devenv.nix` (whose
ports are `lib.mkDefault`), so these replace the 5432/6379/8000/8001/8080/8800 defaults. Every
port env var (`PGPORT`, `REDIS_PORT`, `API_PORT`, `DX_SERVE_PORT`, `CADDY_HTTP_PORT`,
`UNIVERSAL_INBOX__{DATABASE,REDIS}__PORT`, `UNIVERSAL_INBOX__APPLICATION__*LISTEN_PORT`) is
derived from the port devenv allocated, which moves up when the base port is busy;
`just status` lists them. The hook also runs `devenv allow` for the new worktree.

- **`devenv.local.nix` is the source of truth for this worktree's ports** — read it (or
  `just print-env-info`) to learn where pg/redis/API/web live.
- **Always prefix with `devenv shell --`.** A bare command outside a devenv shell does not
  load `devenv.local.nix`, so it silently falls back to ports 5432/6379 — wrong DB, and it
  collides with any local Docker postgres on 5432.
- **Claude Code Bash calls load the worktree env automatically** (`SessionStart` hook
  `.claude/hooks/devenv-session-start.sh`). `devenv shell --` stays required for git hooks,
  other agents and plain terminals without `devenv hook`.
- **Stop the branch's processes before `wt remove` or `wt merge`.** Run from the worktree:
  `devenv shell -- just down` (stops pg, redis and app processes of this worktree), then
  `devenv shell -- just status` to confirm nothing runs. The `.config/wt.toml` pre-remove hook
  is only a best-effort fallback (`|| true`); don't rely on it. Leftover processes keep ports
  busy. The pre-remove hook also ends the devenv shells still running in the worktree.
- **Subagent worktrees (`agent-<id>`) are removed when the subagent stops** (`SubagentStop`
  hook `.claude/hooks/subagent-worktree-cleanup.sh`), unless they have uncommitted changes or
  commits no other branch has: those stay for you to merge or `wt remove`.

## Required Env

```bash
RUST_MIN_STACK=104857600   # tests (large nested structs); default set by .cargo/config.toml [env]
SQLX_OFFLINE=true          # use cached query metadata
# DATABASE_URL: 5432 default in devenv.nix, OVERRIDDEN per worktree by devenv.local.nix (PGPORT).
# Don't hardcode 5432 — read $DATABASE_URL / $PGPORT from devenv.
DATABASE_URL=postgres://postgres:password@127.0.0.1:${PGPORT:-5432}/universal-inbox
```

Billing is optional and off unless configured. With no `[application.billing]` block every
`/api/billing/*` route 404s and the Free-plan caps are not enforced — that is the self-hosting
default. To work on billing, set `stripe_secret_key`, `stripe_publishable_key`,
`stripe_webhook_signing_secret` and `stripe_price_id` (plus the `[application.billing.free_plan]`
limits) in `api/config/local.toml`; see `api/config/default.toml` for the shape.

_Last updated: 2026-05-31_
