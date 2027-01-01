//! Attribute names the integrations share. The API re-exports them from its own registry,
//! `api/src/observability/attributes.rs`, which holds the keys only it records.

/// Defined in the domain crate, which records them too
pub use universal_inbox::observability::attributes::{
    ERROR_TYPE, HTTP_REQUEST_METHOD, HTTP_RESPONSE_STATUS_CODE, OTEL_KIND, OTEL_NAME,
    OTEL_STATUS_CODE, SERVER_ADDRESS, URL_TEMPLATE,
};

/// Id of the user the work is done for
pub const USER_ID: &str = "user.id";
/// Field that `sentry-tracing` and `tracing-opentelemetry` read as the error of an event
pub const ERROR: &str = "error";
/// Message of an error
pub const ERROR_MESSAGE: &str = "error.message";
/// Message and causes of an error logged as an `error` value: the JSON logs and
/// the OTLP log bridge only print the `error` value's own message.
pub const ERROR_CHAIN: &str = "error.chain";
/// Database product, eg. `redis`
pub const DB_SYSTEM_NAME: &str = "db.system.name";
/// Database command, eg. `GET`
pub const DB_OPERATION_NAME: &str = "db.operation.name";
/// Namespace the command works in, the key prefix for Redis
pub const DB_NAMESPACE: &str = "db.namespace";
