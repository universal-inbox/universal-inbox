// compile-flags: -Zcrate-attr=feature(register_tool) -Zcrate-attr=register_tool(ui_lints) -D ui_lints::pii_in_tracing
#![allow(dead_code)]

mod pii {
    pub struct Pii<T>(T);

    impl<T> Pii<T> {
        pub fn new(value: T) -> Self {
            Self(value)
        }

        pub fn expose(&self) -> &T {
            &self.0
        }
    }
}

use pii::Pii;
use tracing::{Span, info, instrument};

#[instrument(skip_all, fields(email = %email.expose()))]
fn field_named_like_its_parameter(email: &Pii<String>) {}

#[instrument(skip_all, fields(user.email = email.expose().as_str()))]
fn field_named_otherwise(email: &Pii<String>) {}

#[instrument(skip_all, fields(email_length = email.expose().len()))]
fn field_holding_a_length(email: &Pii<String>) {}

#[instrument(skip_all, fields(user_id = id))]
fn field_holding_an_id(id: u64, email: &Pii<String>) {}

#[instrument(skip_all)]
fn instrumented_body_without_logging(email: &Pii<String>) -> usize {
    let address = email.expose();
    address.len()
}

#[instrument(skip_all)]
fn instrumented_body_logging(email: &Pii<String>) {
    info!("{}", email.expose());
}

#[instrument(skip_all, fields(email = %email.expose()))]
async fn async_field(email: &Pii<String>) {}

#[instrument(skip_all, fields(email_length = email.expose().len()))]
async fn async_field_holding_a_length(email: &Pii<String>) {}

struct User {
    email: Pii<String>,
}

impl User {
    #[instrument(skip_all, fields(email = %self.email.expose()))]
    async fn method_field(&self) {}

    #[instrument(skip_all, fields(email = %email.expose()))]
    fn method_field_from_parameter(&self, email: &Pii<String>) {}
}

fn event_field(email: &Pii<String>) {
    info!(email = %email.expose(), "sent");
}

fn span_record(email: &Pii<String>) {
    Span::current().record("email", email.expose().as_str());
}

fn main() {
    let email = Pii::new(String::from("someone@example.com"));
    field_named_like_its_parameter(&email);
}
