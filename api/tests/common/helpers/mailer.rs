#[expect(
    unused_imports,
    reason = "no test reaches the mailer stub through `helpers::mailer` yet"
)]
pub use crate::common::mailer::*;
