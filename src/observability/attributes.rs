//! Names of the span attributes this crate records. The API re-exports them from its own
//! registry, `api/src/observability/attributes.rs`, which holds every other key.

pub const ERROR_TYPE: &str = "error.type";
pub const HTTP_REQUEST_METHOD: &str = "http.request.method";
pub const HTTP_RESPONSE_STATUS_CODE: &str = "http.response.status_code";
/// Special field interpreted by `tracing-opentelemetry` as the span status
pub const OTEL_STATUS_CODE: &str = "otel.status_code";
/// Special field interpreted by `tracing-opentelemetry` as the span name
pub const OTEL_NAME: &str = "otel.name";
/// Special field interpreted by `tracing-opentelemetry` as the span kind
pub const OTEL_KIND: &str = "otel.kind";
pub const SERVER_ADDRESS: &str = "server.address";
pub const URL_TEMPLATE: &str = "url.template";
