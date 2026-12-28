// compile-flags: -Zcrate-attr=feature(register_tool) -Zcrate-attr=register_tool(ui_lints) -D ui_lints::span_key_not_attr
#![allow(dead_code)]

mod shared {
    pub mod attributes {
        pub const ERROR_TYPE: &str = "error.type";
    }
}

mod observability {
    pub mod attributes {
        pub use crate::shared::attributes::ERROR_TYPE;

        pub const USER_ID: &str = "user.id";
    }

    pub use self::attributes as attr;
}

mod tracing {
    pub struct Span;

    impl Span {
        pub fn current() -> Self {
            Self
        }

        pub fn record<V>(&self, _field: &str, _value: V) -> &Self {
            self
        }
    }

    pub trait OpenTelemetrySpanExt {
        fn set_attribute<V>(&self, key: impl Into<String>, value: V);
    }

    impl OpenTelemetrySpanExt for Span {
        fn set_attribute<V>(&self, _key: impl Into<String>, _value: V) {}
    }
}

use observability::{attr, attributes::USER_ID as RENAMED};
use tracing::{OpenTelemetrySpanExt, Span};

const LOCAL_KEY: &str = "user.id";

mod layout {
    pub struct Span;

    impl Span {
        pub fn record(&self, _source: &str, _value: usize) {}
    }
}

struct Histogram;

impl Histogram {
    fn record(&self, _value: &str, _attributes: &[&str]) {}
}

struct Element;

impl Element {
    fn set_attribute(&self, _name: &str, _value: &str) {}
}

fn literal_record(span: &Span) {
    span.record("user.id", 1);
}

fn literal_set_attribute(span: &Span) {
    span.set_attribute("user.id", 1);
}

fn literal_on_current_span() {
    Span::current().record("user.id", 1);
}

fn literal_qualified_call(span: &Span) {
    Span::record(span, "user.id", 1);
}

fn literal_after_a_constant(span: &Span) {
    span.record(attr::USER_ID, 1).record("error.type", "_OTHER");
}

fn constant_outside_the_registry(span: &Span) {
    span.record(LOCAL_KEY, 1);
}

fn constant_through_a_local(span: &Span) {
    let key = attr::USER_ID;
    span.set_attribute(key, 1);
}

fn built_key(span: &Span, name: &str) {
    span.set_attribute(format!("user.{name}"), 1);
}

fn literal_on_a_wrapped_span(span: &std::sync::Arc<Span>) {
    span.record("user.id", 1);
    span.set_attribute("user.id", 1);
}

fn registry_constant_on_a_wrapped_span(span: &std::sync::Arc<Span>) {
    span.record(attr::USER_ID, 1);
}

fn registry_constant(span: &Span) {
    span.record(attr::USER_ID, 1);
    span.set_attribute(attr::USER_ID, 1);
    Span::record(span, attr::USER_ID, 1);
}

fn re_exported_constant(span: &Span) {
    span.record(attr::ERROR_TYPE, "_OTHER");
}

fn renamed_constant(span: &Span) {
    span.record(RENAMED, 1);
}

fn not_a_span(histogram: &Histogram, element: &Element, span: &layout::Span) {
    span.record("source", 1);
    histogram.record("1", &["user.id"]);
    element.set_attribute("href", "/");
}

fn main() {}
