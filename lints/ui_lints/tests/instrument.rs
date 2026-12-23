#[test]
fn pii_in_tracing_with_real_tracing() {
    dylint_testing::ui::Test::example(env!("CARGO_PKG_NAME"), "pii_in_tracing_instrument").run();
}
