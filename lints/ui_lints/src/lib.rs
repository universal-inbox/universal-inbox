#![feature(rustc_private)]

extern crate rustc_lint;
extern crate rustc_session;
mod integration_enum;
mod integration_enum_eq;
mod integration_enum_wildcard;
mod pii_in_tracing;
mod span_key_not_attr;

dylint_linting::dylint_library!();

#[unsafe(no_mangle)]
pub fn register_lints(sess: &rustc_session::Session, lint_store: &mut rustc_lint::LintStore) {
    dylint_linting::init_config(sess);
    lint_store.register_lints(&[]);
    integration_enum_eq::register_lints(sess, lint_store);
    integration_enum_wildcard::register_lints(sess, lint_store);
    pii_in_tracing::register_lints(sess, lint_store);
    span_key_not_attr::register_lints(sess, lint_store);
}

#[test]
fn ui() {
    dylint_testing::ui_test(env!("CARGO_CRATE_NAME"), "ui");
}
