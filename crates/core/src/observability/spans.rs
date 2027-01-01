//! Client spans: one INFO span for each call to an external system.

use std::future::Future;

use tracing::{Instrument, Span, field::Empty};

use crate::observability::attr;

/// `error.type` value when the error has no better class (OTel semconv).
pub const OTHER_ERROR_TYPE: &str = "_OTHER";

/// An INFO client span for an outbound HTTP call not covered by the reqwest
/// tracing middleware. Named `<METHOD> <route>` like the reqwest client spans.
pub fn http_client_span(method: &'static str, server_address: &'static str, route: &str) -> Span {
    tracing::info_span!(
        "http client",
        { attr::OTEL_NAME } = %format!("{method} {route}"),
        { attr::OTEL_KIND } = "client",
        { attr::OTEL_STATUS_CODE } = Empty,
        { attr::HTTP_REQUEST_METHOD } = method,
        { attr::SERVER_ADDRESS } = server_address,
        { attr::URL_TEMPLATE } = route,
        { attr::ERROR_TYPE } = Empty,
    )
}

/// An INFO client span for a Redis command.
pub fn redis_client_span(operation: &'static str, namespace: &str) -> Span {
    tracing::info_span!(
        "redis client",
        { attr::OTEL_NAME } = %format!("{operation} {namespace}"),
        { attr::OTEL_KIND } = "client",
        { attr::OTEL_STATUS_CODE } = Empty,
        { attr::DB_SYSTEM_NAME } = "redis",
        { attr::DB_OPERATION_NAME } = operation,
        { attr::DB_NAMESPACE } = namespace,
        { attr::ERROR_TYPE } = Empty,
    )
}

/// Run `call` inside the client `span` and record a failure on it: status Error
/// plus `error.type` from `error_type`. No log event is emitted: the boundary
/// span owning the call logs the failure if it propagates.
pub async fn instrument_client_call<T, E, F>(
    span: Span,
    call: F,
    error_type: impl FnOnce(&E) -> String,
) -> Result<T, E>
where
    F: Future<Output = Result<T, E>>,
{
    instrument_client_call_expecting(span, call, error_type, |_| false).await
}

/// Same as [`instrument_client_call`], but errors matching `is_expected` leave
/// the span OK. An API answer the caller maps to a regular outcome (eg. Slack
/// `bot_not_found` meaning "no such bot") is not a failed call.
pub async fn instrument_client_call_expecting<T, E, F>(
    span: Span,
    call: F,
    error_type: impl FnOnce(&E) -> String,
    is_expected: impl FnOnce(&E) -> bool,
) -> Result<T, E>
where
    F: Future<Output = Result<T, E>>,
{
    let result = call.instrument(span.clone()).await;
    if let Err(err) = &result
        && !is_expected(err)
    {
        span.record(attr::ERROR_TYPE, error_type(err));
        span.record(attr::OTEL_STATUS_CODE, "ERROR");
    }
    result
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use pretty_assertions::assert_eq;
    use tracing::{Level, Subscriber, field::Visit, span};
    use tracing_subscriber::{Layer, Registry, layer::SubscriberExt, registry::LookupSpan};

    use super::*;

    #[derive(Clone, Default)]
    struct Recorded {
        events: Arc<Mutex<Vec<Level>>>,
        fields: Arc<Mutex<Vec<(String, String)>>>,
    }

    struct FieldVisitor<'a>(&'a mut Vec<(String, String)>);

    impl Visit for FieldVisitor<'_> {
        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            self.0.push((field.name().to_string(), value.to_string()));
        }

        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.0
                .push((field.name().to_string(), format!("{value:?}")));
        }
    }

    impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for Recorded {
        fn on_record(
            &self,
            _id: &span::Id,
            values: &span::Record<'_>,
            _ctx: tracing_subscriber::layer::Context<'_, S>,
        ) {
            values.record(&mut FieldVisitor(&mut self.fields.lock().unwrap()));
        }

        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _ctx: tracing_subscriber::layer::Context<'_, S>,
        ) {
            self.events.lock().unwrap().push(*event.metadata().level());
        }
    }

    #[tokio::test]
    async fn failed_client_call_sets_error_status_without_logging() {
        let recorded = Recorded::default();
        let subscriber = Registry::default().with(recorded.clone());
        let _default = tracing::subscriber::set_default(subscriber);

        let result = instrument_client_call(
            http_client_span("POST", "slack.com", "/api/chat.getPermalink"),
            async { Err::<(), &str>("channel_not_found") },
            |err| err.to_string(),
        )
        .await;

        assert!(result.is_err());
        assert!(recorded.events.lock().unwrap().is_empty());
        assert_eq!(
            recorded.fields.lock().unwrap().clone(),
            vec![
                ("error.type".to_string(), "channel_not_found".to_string()),
                ("otel.status_code".to_string(), "ERROR".to_string()),
            ]
        );
    }

    #[tokio::test]
    async fn expected_client_call_error_keeps_span_ok() {
        let recorded = Recorded::default();
        let subscriber = Registry::default().with(recorded.clone());
        let _default = tracing::subscriber::set_default(subscriber);

        let result = instrument_client_call_expecting(
            http_client_span("POST", "slack.com", "/api/bots.info"),
            async { Err::<(), &str>("bot_not_found") },
            |err| err.to_string(),
            |err| *err == "bot_not_found",
        )
        .await;

        assert!(result.is_err());
        assert!(recorded.events.lock().unwrap().is_empty());
        assert!(recorded.fields.lock().unwrap().is_empty());
    }
}
