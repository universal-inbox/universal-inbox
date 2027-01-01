---
paths:
  - "api/src/repository/**"
  - "api/migrations/**"
  - "api/.sqlx/**"
---

# Database patterns

SQLx 0.9 and PostgreSQL.

## Repository traits

Each domain has an `#[async_trait]` repository trait. Methods take a borrowed transaction as the
executor; they never own a pool or open their own transaction:

```rust
#[async_trait]
pub trait NotificationRepository {
    async fn get_one_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: NotificationId,
    ) -> Result<Option<Notification>, UniversalInboxError>;

    async fn create_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification: Box<Notification>,
    ) -> Result<Box<Notification>, UniversalInboxError>;
}
```

The borrowed executor lets a service compose several repository calls into one atomic unit, and
lets tests roll everything back.

## Transaction lifecycle

Services expose `begin()`; the caller opens, does the work, then commits, with `.context(...)` on
every step:

```rust
let mut transaction = service
    .begin()
    .await
    .context("Failed to create transaction")?;

let result = service
    .list_tasks(&mut transaction, ...)
    .await
    .context("Failed to list tasks")?;

transaction
    .commit()
    .await
    .context("Failed to commit transaction")?;
```

Dropping the transaction without `commit()` rolls back, which is what any early `?` return does:
writes that "succeed" in a handler that never commits vanish.

`Repository::begin` (the services' `begin()` delegates to it) also sets `app.audit_actor` on the
transaction so the audit triggers can record who changed a notification or task. Pool exhaustion
surfaces as `DatabaseUnavailable` (503), not `DatabaseError`.

## Status types

Mutations return an explicit status so callers know what changed:

```rust
pub struct UpdateStatus<T> {
    pub updated: bool,
    pub result: Option<T>,
}

pub enum UpsertStatus<T: Clone> {
    Created(T),
    Updated { old: T, new: T },
    Untouched(T),
}
```

`UpdateStatus` drives 200-vs-not-modified responses; `UpsertStatus` lets sync jobs detect real
changes (e.g. only re-notify on `Created` / `Updated`).

## Sensitive data at rest

Emails, task bodies, third-party payloads and secrets are encrypted at rest (user names are not). `api/src/repository/data_encryption.rs`
lists every encrypted column in `ENCRYPTED_COLUMNS` (`*_enc` columns, sealed with AAD tied to the
row id; OAuth tokens too). Lookups by email use blind indexes. Add a new sensitive column there so
the `data-encryption` CLI (encrypt-plaintext, key rotation, status) covers it. In the domain crate
wrap such values in `Pii<T>` (`Pii<String>` for third-party payloads); never log or span-record
them. The dylint lint `ui_lints::pii_in_tracing` (`just check-dylint`) rejects a value read out
of a `Pii` that reaches tracing, even through a local variable. The legacy plaintext columns
were dropped by migration `20261015090000_drop_plaintext_columns`, which refuses to run while any
is non-NULL, so run `data-encryption encrypt-plaintext` first.

## Cached values

`TracedRedisCache` (`crates/core/src/utils/cache.rs`) stores values as JSON, not the `cached` crate's
default msgpack, which mis-decodes tagged serde enums (e.g. Slack blocks). Keep new cached types
JSON-safe.

## Migrations

Migrations live in `api/migrations/`, named `YYYYMMDDHHMMSS_description.{up,down}.sql`: always
write both the `.up.sql` and the matching `.down.sql`.

```bash
just api migrate-db     # apply pending migrations
just api ensure-db      # create the universal-inbox DB if missing, then migrate
cd api && just check-db # cargo sqlx prepare for the API bin, then cargo check --tests
```

"relation does not exist" on a fresh worktree DB means the migrations never ran: `just api ensure-db`.

## SQLX_OFFLINE and the query cache

CI and wasm/release builds run with `SQLX_OFFLINE="true"`, so `sqlx::query!` resolves against
cached metadata in `api/.sqlx/` instead of Postgres. After changing any `query!` / `query_as!` SQL
or the schema, refresh it with `cd api && just check-db` and commit the updated `api/.sqlx/` files with
the migration and the code. Otherwise offline builds fail with "no cached data for this query".

`cd api && just check-db` runs with `MBX_DISABLE=1`, since mbx can delete `.sqlx` files. A newer local
`sqlx-cli` adds `origin` fields to every `.sqlx` file: revert unrelated diffs and strip `origin`
from new files.
