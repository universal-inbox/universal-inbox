#[test]
fn span_key_not_attr_with_real_tracing() {
    dylint_testing::ui::Test::example(env!("CARGO_PKG_NAME"), "span_key_not_attr_tracing").run();
}
