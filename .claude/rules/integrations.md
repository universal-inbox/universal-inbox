---
paths:
  - "api/src/integrations/**"
  - "api/src/jobs/**"
  - "crates/core/**"
  - "src/third_party/**"
  - "web/src/components/integrations/**"
---

# Integrations

How third-party sources (GitHub, Linear, TickTick, Notion, Slack, Todoist, Google Mail/Calendar/Drive)
plug into Universal Inbox. `crates/core/src/oauth2/` holds the generic OAuth2 provider and
`api/src/integrations/google_oauth.rs` serves the three Google services.

## The source traits

Every integration implements one or both of these, defined in `crates/core/src/integration/source.rs`
and re-exported by `api/src/integrations/mod.rs`. They let a generic sync pipeline pull items without
knowing the provider:

- `ThirdPartyItemSourceService<T>`: `fetch_items(executor, user_id, last_sync_completed_at)`
  returns `ThirdPartyItem`s (Todoist, TickTick, Linear issues).
- `ThirdPartyNotificationSourceService<T>` (extends `NotificationSource`): turns third-party
  items into notifications via `third_party_item_into_notification` (GitHub, Slack, Google, Linear, Notion).
- `ThirdPartyTaskService<T>` / `ThirdPartyTaskSourceService<T>` cover task actions and task sources.

Methods are async and take `&mut Transaction<'_, Postgres>`. Mapping into the domain
`Notification` / `Task` happens in `NotificationService` / `TaskService`, which own the upsert
(`UpsertStatus<T>`); the client returns raw third-party shapes. Decide the final status before
upserting, or a re-sync can flip it (see the Linear auto-deleted fix).

## The `Integration` trait

`crates/core/src/integration/mod.rs` describes an integration to the host application: `Integration`
gives its `Capabilities`, whose handlers (`ItemSync`, `NotificationItemHandler`, `TaskItemHandler`,
`TaskCreator`, `WebhookHandler`) are object-safe. Integrations keep implementing the typed traits
above: `Erased<Service, Item>` turns them into handlers. The registry that will use them is not there
yet (`universal-inbox-rvao.33`).

`Integration` has no default method and `Capabilities` no `Default` (ast-grep rule
`arch-09-integration-states-everything`): a new capability must be answered by every integration.

## Ports to the API

A migrated integration reaches the API through two traits of `crates/core/src/ports.rs`, never
through a service. The API implements them in `api/src/universal_inbox/ports.rs`.

- `ConnectionStore`: access tokens, connection lookups and the sync context, over
  `IntegrationConnectionService`. An integration may hold it: that service is built before the
  integrations and holds none of them.
- `InboxStore`: third-party items, notifications and realtime events. Take it as a `&dyn` argument of
  the call and never store it: that is what removes the `Weak` pointers. Build a `ServicesInboxStore`
  for the call. The handlers of `Integration` don't receive one yet. It saves an item as given: with
  one-way sync, the Slack caller keeps an unsubscribed thread unsubscribed before it saves.

The integrations of `api/src/integrations/` still call the services: they move to the ports as
they migrate.

## Errors

`crates/core` must not depend on the API crate (`scripts/check-crate-graph`), so its code returns
`IntegrationError`. `From` converts both ways with `UniversalInboxError`, to the matching variant. An
API error without one crosses core in `IntegrationError::Host` and comes back unchanged. An
`OAuth2Provider` never uses `Host`: a dead refresh token must stay `OAuth2InvalidGrant`, or the
connection is not marked `Failing`.

## Adding a new integration

1. Service: create a module in `api/src/integrations/` (a directory for bigger ones) with the
   HTTP/GraphQL client and types.
2. Trait impl: implement `ThirdPartyItemSourceService` or `ThirdPartyNotificationSourceService` on it.
3. Repository methods: add any new queries in `api/src/repository/`.
4. Routes: add HTTP handlers in `api/src/routes/` (webhook endpoint in `api/src/routes/webhook.rs`,
   OAuth callbacks in `api/src/routes/oauth.rs` / `api/src/routes/oauth2.rs`); keep business logic
   out of handlers.
5. Wire it in: register the service on `NotificationService` and/or `TaskService`
   (held as `Arc<Service>`; `Weak<RwLock<...>>` for circular refs).
6. Migration: add `api/migrations/YYYYMMDDHHMMSS_description.{up,down}.sql` (`just api migrate-db`).
7. Web: add a module in `web/src/components/integrations/`, then the arms the compiler asks for in its
   `registry.rs` (icon, settings panel, list item, preview, planning default). Dispatch on an
   integration enum belongs in that file.
8. Tests: add scenarios in `api/tests/features/` with a mock server (below).

A new source must be wired into both the service registration (step 5) and a job handler
(`api/src/jobs/`): implementing the trait alone won't make sync happen.

## Matching on integration enums

A new variant of an enum marked `IntegrationEnum` (`src/lib.rs`) should fail to compile in every
`match` that does not handle it. Two dylint lints refuse the usual ways around that, in tests too;
their doc comments list what they don't see:

- `integration_enum_wildcard`: no `_`, catch-all name or `matches!` in a `match` that names a
  variant. List the remaining variants, or use `let ... else` to extract a single one.
- `integration_enum_eq`: no `==` or `!=` with a named variant. Use a `match`, or a helper such as
  `is_task_service()`. Comparing two values (`a.kind == b.kind`) is fine.

Don't turn such a `match` into `if let ... else` to get past the lint: it hides a new variant too.

## OAuth2

Each integration's oauth file wires its client id/secret, scopes and token endpoint. Tokens are
stored per user via `integration_connection`. Callbacks land in the two OAuth route modules above.

- Google scopes come in pairs: the Calendar callback reads the account email via `calendars.get`
  on `/calendars/primary`, which needs `calendar.calendars.readonly` beside `calendar.events`;
  narrowing one without the other gives 403 on connect.
- Never put `provider_user_id` in span fields: for Google it is the account email.
- After connect/disconnect call `invalidate_cached_provider_lookups`, or cached webhook lookups go stale.

## Background sync: Apalis jobs (`api/src/jobs/`)

Syncing runs as Apalis (Redis-backed) jobs, never inline on a request. Handlers call the source
service, then the notification/task service to upsert. Workers must be running: `just run-detached`
starts only PostgreSQL and Redis, so also run `just start ui-workers`. Webhook routes (Slack, Notion)
verify the signature, then enqueue a job (e.g. `NotionWebhookEventJob`) that runs under
`AuditActor::Webhook`. A Slack API error mapped to a normal outcome (`bot_not_found`,
`user_not_found`) must not mark the span failed.

```bash
cd api && just clear-cache   # flush Redis (cache + queue) if jobs get stuck
```

## Mocking in tests

- `TestedApp` (`api/tests/common/helpers/mod.rs`) holds one wiremock `MockServer` per integration
  (`github_mock_server`, `notion_mock_server`, ...), so no real API is hit.
- Mock helpers live in `api/tests/common/helpers/` (e.g. `api/tests/common/helpers/notification/github.rs`);
  JSON fixtures in `api/tests/api/fixtures/`. Running tests: [testing patterns](testing.md).
- `mock_slack_fetch_thread` indexes `messages[0]`, so it cannot serve a Slack error body; mock
  `/conversations.replies` directly for error cases.
