---
paths:
  - "api/src/**/*.rs"
---

# Observability: spans and attributes

The API traces with `tracing` + OpenTelemetry. The source of truth is the module docs of
[`spans.rs`](../../api/src/observability/spans.rs) (span boundaries) and
[`attributes.rs`](../../api/src/observability/attributes.rs) (attribute names).

## Attribute names

- Every key lives in `attributes.rs` as an `attr::` constant. Never write a string literal:
  `fields({ attr::USER_ID } = %user_id)` in `#[tracing::instrument]` and event macros,
  `span.record(attr::SYNC_ITEMS_COUNT, ...)` elsewhere.
- OpenTelemetry semantic conventions where they exist: `user.id`, `error.type`, `http.*`, `url.*`.
- Domain attributes: dotted lower-case `<entity>.<attr>`, no `app.` prefix
  (`integration_connection.id`, `third_party_item.source_id`).
- Vendor attributes under the vendor name: `slack.*`, `stripe.*`, `linear.*`.
- New key: add a constant to `attributes.rs` first. A key the domain crate records too is defined
  in [`src/observability/attributes.rs`](../../src/observability/attributes.rs) and re-exported.
- Two rules check the keys. The ast-grep rule `trace-04-span-keys-from-attr` wants each
  `#[instrument]` field written `{ attr::NAME }`. The dylint lint `ui_lints::span_key_not_attr`
  wants the first argument of `Span::record` and `set_attribute` to be a constant defined in an
  `attributes` module, not a local variable holding one. Keys inside `info_span!` and the event
  macros are checked in review only.
- Never put PII in span fields (e.g. `provider_user_id`, the email for Google).
  The dylint lint `ui_lints::pii_in_tracing` (`just check-dylint`) fails when a value read out of a
  `Pii` reaches a tracing macro, an `#[instrument]` field, `Span::record` or `set_attribute`, even
  through a local variable. The ast-grep rule `log-01-no-pii-in-tracing` flags the direct case as
  you edit.

## Span levels

- INFO spans only at boundaries: HTTP root, job consumer, cron tick, CLI command, service
  entry points doing I/O, external calls (client spans).
- DEBUG spans for internals, never with `err`: the boundary records the failure once. The ast-grep
  rule `trace-02-no-err-in-instrument` rejects `err` in `#[instrument]`, boundaries included; it does
  not see macro bodies or a renamed import.
- No span on per-item lookups, pure helpers and conversions.

Every `pub async fn` of an `impl` under `api/src/universal_inbox/` has `#[tracing::instrument]`
or a `// no-span: <reason>` line among the attributes and comments just above it (ast-grep rule
`trace-03-service-entry-span`). A doc comment does not count:

```rust
// no-span: per-item lookup
pub async fn get_user(&self, ...) -> Result<Option<User>, UniversalInboxError> { ... }
```

## Boundary spans and errors

A boundary span declares `error.type` empty and ends with `record_span_error()` instead of
`#[instrument(err)]`:

```rust
#[tracing::instrument(
    level = "info",
    skip_all,
    fields({ attr::USER_ID } = %user_id, { attr::ERROR_TYPE } = tracing::field::Empty)
)]
pub async fn create_checkout_session(&self, ...) -> Result<Url, UniversalInboxError> {
    let result = async move { ... }.await;
    result.record_span_error()
}
```

`record_span_error()` sets `error.type` from `UniversalInboxError::error_type()` (or `_OTHER`)
and emits one event with `error` and `error.chain`: `warn` for a client error (4xx, span status
stays Unset), `error` otherwise (span status Error, and a Sentry event when Sentry is enabled).

## Client spans

Outbound HTTP calls go through the reqwest tracing middleware. For a call it does not cover, wrap
it in `http_client_span(method, server_address, route)`; for Redis, `redis_client_span(...)`.
