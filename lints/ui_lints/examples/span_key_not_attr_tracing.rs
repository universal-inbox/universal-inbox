// compile-flags: -Zcrate-attr=feature(register_tool) -Zcrate-attr=register_tool(ui_lints) -D ui_lints::span_key_not_attr
#![allow(dead_code)]

mod attributes {
    pub const USER_ID: &str = "user.id";
}

use tracing::{Span, span::EnteredSpan};

fn literal_key() {
    Span::current().record("user.id", 1);
}

fn literal_key_on_an_entered_span(span: &EnteredSpan) {
    span.record("user.id", 1);
}

fn registry_constant(span: &EnteredSpan) {
    Span::current().record(attributes::USER_ID, 1);
    span.record(attributes::USER_ID, 1);
}

fn main() {}
