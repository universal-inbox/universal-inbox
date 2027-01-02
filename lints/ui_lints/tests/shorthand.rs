#[test]
fn pii_in_tracing_shorthand_fields() {
    dylint_testing::ui::Test::example(env!("CARGO_PKG_NAME"), "pii_in_tracing_shorthand").run();
}
