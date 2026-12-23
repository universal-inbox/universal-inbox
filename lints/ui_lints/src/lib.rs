#![feature(rustc_private)]

extern crate rustc_lint;
extern crate rustc_session;

dylint_linting::dylint_library!();

#[unsafe(no_mangle)]
pub fn register_lints(sess: &rustc_session::Session, lint_store: &mut rustc_lint::LintStore) {
    dylint_linting::init_config(sess);
    lint_store.register_lints(&[]);
}

#[test]
fn ui() {
    dylint_testing::ui_test(env!("CARGO_CRATE_NAME"), "ui");
}
