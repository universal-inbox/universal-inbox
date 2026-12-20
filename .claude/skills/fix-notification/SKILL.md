---
name: fix-notification
description: Load a specific Universal Inbox notification into a fresh worktree for debugging — creates a worktree with isolated ports, restores the prod DB backup, gives the owning user a Local password auth, starts the API/workers/web, and leaves the user logged in at /notifications/{id}. USE WHEN debug notification, reproduce notification bug, load notification, fix notification, notification preview bug.
user-invocable: true
disable-model-invocation: true
---

# `fix-notification`

End-to-end workflow to load a specific Universal Inbox notification into a
disposable local environment for debugging. Stops once the user is logged
in and the notification preview is visible — the actual fix is your job
after that.

The canonical reference for the underlying commands is
`.claude/QUICK_START.md` (sections "Worktree (worktrunk)" and "Dev
Servers"). This skill orchestrates them in the right order plus the few
non-obvious bits (status flip, headless processes, password reset
via stdin).

## Inputs

- **`notification_id`** (required) — UUID of the notification. First arg.
  If missing, ask the user.
- **`backup_path`** (optional) — path to the `pg_dump` directory backup.
  Second arg. Default: `/tmp/prod.bak`.
- **Prod data encryption keys** (required) — third-party payloads, task
  bodies and OAuth tokens are encrypted at rest
  (`doc/src/config/data_encryption.md`): the backup is unreadable without
  the keys that encrypted it. Ask the user for them; never write them to a
  committed file.

Validate before doing anything else:
- `notification_id` matches `^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$`.
- `backup_path` exists on disk.

A useful short suffix for the worktree name: the first 8 chars of the
UUID. Example: `debug-notif-ea1b4560`.

## Step 1 — Create an isolated worktree

`wt` is normally a shell function. In non-interactive contexts call the
binary directly and pass `--yes` to skip the pre-start hook prompts.

```bash
WT_BIN="$(which -a wt | tail -1)"
"$WT_BIN" switch --create "debug-notif-<short-uuid>" --yes
```

This triggers the project's pre-start hooks: copies gitignored state,
generates `devenv.local.nix` with branch-hashed ports (the `postgres` and
`redis` service ports and the `ui-api`, `ui-workers`, `ui-web` and `caddy`
process ports, from which `API_PORT`, `DX_SERVE_PORT` and the
`UNIVERSAL_INBOX__*` port overrides derive), runs `devenv allow`, and
`npm install`.

The worktree path is `~/Dev/universal-inbox/universal-inbox.<branch>`.

## Step 2 — Bootstrap env (devenv)

Every subsequent command must be wrapped in `devenv shell --` from the
worktree directory so the per-worktree ports are in scope.

```bash
cd ~/Dev/universal-inbox/universal-inbox.debug-notif-<short-uuid>
devenv shell -- true
```

The first invocation installs the tools (cargo, playwright chromium,
etc.). Expect this to take a few minutes the first time.

Capture the ports so later steps can use them:

```bash
API_PORT=$(devenv shell -- printenv API_PORT)
DX_SERVE_PORT=$(devenv shell -- printenv DX_SERVE_PORT)
PGPORT=$(devenv shell -- printenv PGPORT)
```

## Step 3 — Start PostgreSQL + Redis headless

`just run` opens the dashboard TUI which fails in non-interactive sessions.
Use `just run-detached`: it initializes the per-worktree PostgreSQL data
directory the first time and waits until pg and redis are ready.

```bash
devenv shell -- just run-detached
```

Check that pg + redis are up (the `ui-*` services are not started by
default and must be opted into in Step 8):

```bash
devenv shell -- just status
```

## Step 4 — Restore the prod backup

`restore-db-backup` accepts a `pg_dump` directory backup.

First add the prod data encryption keys to the worktree's `.env`
(git-ignored, loaded by `devenv.nix`):

```bash
UNIVERSAL_INBOX__DATA_ENCRYPTION__ACTIVE_KEY_ID=<prod active key id>
UNIVERSAL_INBOX__DATA_ENCRYPTION__KEYS__<id>=<prod key>   # one line per key
UNIVERSAL_INBOX__DATA_ENCRYPTION__BLIND_INDEX_KEY=<prod blind index key>  # email lookups
```

```bash
devenv shell -- just restore-db-backup <backup_path>
devenv shell -- just api ensure-db
# checks the keys read every value (a backup taken before data encryption cannot be
# migrated: its plaintext columns are dropped by a migration refusing to lose values)
devenv shell -- cargo run -p universal-inbox-api -- data-encryption encrypt-plaintext
```

If `encrypt-plaintext` reports values on a key that is not configured, a
key is missing: do not continue, the app would skip those rows.

`ensure-db` creates the DB if missing and applies any newer migrations
on top of the restored snapshot. Skipping it leaves the schema at the
backup's snapshot version, which may break the app if migrations have
landed since.

## Step 5 — Resolve the user owning the notification

```bash
devenv shell -- psql -h 127.0.0.1 -U postgres -p "$PGPORT" -d universal-inbox -tA -c \
  "SELECT u.id, u.email
   FROM notification n
   JOIN \"user\" u ON u.id = n.user_id
   WHERE n.id = '<notification_id>';"
```

Output format: `<user-uuid>|<email>`. Parse both. If empty, abort with
a clear message — the notification isn't in this backup.

## Step 6 — Auto-flip status if `Deleted`

A `Deleted` notification won't appear in the inbox UI, so the
`/notifications/<id>` route will silently redirect to whatever was
previously selected. Check the status and flip if needed:

```bash
STATUS=$(devenv shell -- psql -h 127.0.0.1 -U postgres -p "$PGPORT" -d universal-inbox -tA -c \
  "SELECT status FROM notification WHERE id = '<notification_id>';")

if [ "$STATUS" = "Deleted" ]; then
  devenv shell -- psql -h 127.0.0.1 -U postgres -p "$PGPORT" -d universal-inbox -c \
    "UPDATE notification SET status = 'Unread' WHERE id = '<notification_id>';"
  STATUS_FLIPPED=true
fi
```

Surface the flip in the hand-off (Step 9) so the user can revert before
any destructive testing.

## Step 7 — Reset the user's password

Use the `reset-password` recipe (in `api/.justfile`, backed
by `cargo run -- user reset-password <email>` →
`api/src/commands/user.rs::reset_password`). It reads the new password
from stdin in non-TTY mode and either updates the existing Local auth
row or creates one if the user only had OIDC/Passkey:

```bash
echo "test-password-123456" | devenv shell -- just api reset-password "<email>"
```

Use `test-password-123456` as the password by convention — it matches the
project's seeded test users (`DEFAULT_PASSWORD` in `api/tests/browser/helpers.rs`) so it's
already in everyone's muscle memory.

The recipe does **not** touch `email_validated_at`. If the user's email
isn't already validated (rare for prod backup users, but possible),
their login attempt will be rejected. Validate it explicitly:

```bash
devenv shell -- psql -h 127.0.0.1 -U postgres -p "$PGPORT" -d universal-inbox -c \
  "UPDATE \"user\" SET email_validated_at = COALESCE(email_validated_at, now()) WHERE id = '<user-id>';"
```

## Step 8 — Start the app services and wait for readiness

```bash
devenv shell -- just start ui-api
devenv shell -- just start ui-workers
devenv shell -- just start ui-web
```

Cold compile of `ui-api` is ~90s. Wait for it before continuing:

```bash
until curl -sf "http://localhost:$API_PORT/ping" | grep -q healthy; do sleep 3; done
until curl -sf -o /dev/null -w "%{http_code}" "http://localhost:$DX_SERVE_PORT/" | grep -q "200"; do sleep 5; done
```

## Step 9 — Hand-off

Print a single concise summary block. Do **not** launch a browser — the
user does that step. The hand-off should be self-contained so the user
can act without scrolling back through tool output.

Template:

```
Ready to debug notification <notification_id>

  Worktree:        <worktree-path>
  Login URL:       http://localhost:<DX_SERVE_PORT>/login
  Notification:    http://localhost:<DX_SERVE_PORT>/notifications/<notification_id>
  Email:           <email>
  Password:        test-password-123456
  API:             http://localhost:<API_PORT>
  Processes:       devenv shell -- just status

  Status flip: <Yes — was Deleted, now Unread (revert before destructive testing)> | <No — was already <status>>
```

Then stop. Let the user open the login URL and continue the actual fix
work.

## Cleanup (not run by the skill)

The skill creates state on disk: a worktree with its own PG data dir, a
Local auth row, and possibly a notification status flip. None of this
is cleaned up automatically — that's the user's call.

Full teardown of the whole worktree (including the DB):

```bash
wt remove debug-notif-<short-uuid>
```

The `pre-remove.stop_services` hook stops the devenv processes; their
PostgreSQL/Redis data lives in the worktree's `.devenv/state`, removed
with the worktree. A plain stop/restart keeps the data.

## Troubleshooting

- **`psql … notification ea1b4560-…` returns 0 rows.** The notification
  isn't in this backup snapshot. Either the backup pre-dates it, or it
  was hard-deleted. Abort.
- **Notification page redirects to a different ID after navigation.**
  Status is probably `Deleted` and Step 6 was skipped. Re-run Step 6.
- **`just api reset-password` errors with "Unable to find user".**
  Email parsing went wrong in Step 5. Print the raw psql output and
  reparse.
