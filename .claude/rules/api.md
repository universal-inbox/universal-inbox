---
paths:
  - "api/src/routes/**"
  - "api/src/universal_inbox/**"
  - "api/src/mcp/**"
  - "api/src/billing/**"
---

# API design (Actix-web backend)

## Route handlers stay thin

No business logic in handlers (enforced in review). A handler parses input, opens/commits a
transaction, calls one service method and maps the result. Domain rules, security policy and
multi-step orchestration belong in a service, which reports outcomes as `UniversalInboxError`
variants (mapped in `api/src/routes/mod.rs`), never as an `HttpResponse`. Example: the login throttle lives
in `UserService::validate_credentials` and surfaces as `TooManyLoginAttempts` -> 429 + `Retry-After`.
MCP tools live in `api/src/mcp/` and follow the same rule.

## Services

Services live in `api/src/universal_inbox/` (`NotificationService`, `TaskService`,
`IntegrationConnectionService`, `UserService`, `AuditService`, ...). Their database operations are
`async`, take a `&mut Transaction<'_, Postgres>`, and return `Result<_, UniversalInboxError>`.

- `Arc<Service>` for shared ownership across the app.
- `Weak<RwLock<Service>>` to break circular references (`NotificationService` <-> `TaskService`):
  two `Arc`s leak (the cycle never drops) and can deadlock construction.
- `RwLock<Service>` for interior mutability when a service must be mutated after wiring.

```rust
pub struct NotificationService {
    pub(super) repository: Arc<Repository>,
    pub github_service: Arc<GithubService>,
    // ... one Arc per provider service ...
    pub(super) task_service: Weak<RwLock<TaskService>>,
    pub integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
}
```

Updates patch only the fields they intend to change. A full replace destroys data the source still
owns (e.g. wiping recurrence on a Todoist task); return `UpdateStatus`/`UpsertStatus` instead.

## Error -> HTTP status mapping

Return `UniversalInboxError` everywhere; the variant decides the HTTP code. Build error chains with
`anyhow::Context`.

| Variant | HTTP status |
|---|---|
| `InvalidInputData`, `InvalidParameters`, `UnsupportedAction`, `ItemNotFound` | 400 |
| `Unauthorized` | 401 |
| `PaymentRequired` | 402 |
| `Forbidden`, `ReauthenticationRequired` (code `reauthentication_required`) | 403 |
| `AlreadyExists`, `Conflict` | 409 |
| `TooManyLoginAttempts`, `TooManyRequests` | 429 + `Retry-After` |
| `EmailDisabled` | 501 |
| `DatabaseUnavailable`, `SessionStoreUnavailable` | 503 + `Retry-After` |
| `UpstreamServiceError { kind }` | per `UpstreamErrorKind` (400/402/429/500) |
| `DatabaseError`, `Unexpected`, `Recoverable`, `OAuth2InvalidGrant`, `InvalidEnumData`, `InvalidUrlData` | 500 |

500/503 bodies are generic and carry a correlation id (trace id); details stay in logs and traces.

```rust
self.repository
    .get_one_task(executor, id)
    .await
    .context("Failed to fetch task from repository")
```

## Tracing on public methods

Instrument every public service method so spans carry the relevant ids, with the `attr::`
constants from `api/src/observability/attributes.rs` (never string literals, never PII):

```rust
#[tracing::instrument(level = "debug", skip_all, fields({ attr::USER_ID } = user_id.to_string()))]
pub async fn update_task(...) -> Result<UpdateStatus<Task>, UniversalInboxError> { ... }
```

Span levels and boundaries: [observability](observability.md).

## Input validation (`validator` crate)

Validate request payloads at the boundary. Construct through a `try_new` that runs `validate()`:

```rust
#[derive(Deserialize, Serialize, Validate)]
pub struct RegisterUserParameters {
    pub credentials: Credentials,
}

impl RegisterUserParameters {
    pub fn try_new(credentials: Credentials) -> Result<Self, anyhow::Error> {
        let params = Self { credentials };
        params.validate()?;
        Ok(params)
    }
}
```

## Rate limits and audit actor

- Costly authenticated endpoints (sync, bulk PATCH) call `check_user_rate_limit` with
  `UserRateLimiters` (`api/src/utils/rate_limit.rs`) -> `TooManyRequests`. Register new costly
  endpoints there.
- Notification/task writes are audited by DB triggers; the actor comes from
  `audit::actor_context::with_actor(...)`. Jobs, commands and tests calling services directly must
  wrap the call in `with_actor` (tests run with `strict_actor`).

## One transaction per request

`begin()` -> one service method -> `commit()`, with `.context(...)` on each step. Best-effort work
that must not fail the request runs after the commit in its own transaction and only logs its
error (sync scheduling in `list_notifications`). Transactions and repositories:
[database patterns](database.md).
