// compile-flags: -Zcrate-attr=feature(register_tool) -Zcrate-attr=register_tool(ui_lints) -D ui_lints::pii_in_tracing
#![allow(dead_code)]

mod pii {
    pub struct Pii<T>(T);

    impl<T> Pii<T> {
        pub fn expose(&self) -> &T {
            &self.0
        }
    }
}

use pii::Pii;
use tracing::{Level, debug, event, info, info_span, instrument, span};

#[derive(Debug)]
struct User {
    id: u64,
    email: String,
}

struct Account {
    owner: User,
}

fn variable(email: &Pii<String>) {
    let address = email.expose().as_str();
    info!(address);
    info!(?address);
    info!(%address);
    info!(a = 1, address, "x");
}

fn spans_and_other_macros(email: &Pii<String>) {
    let address = email.expose().as_str();
    info_span!("s", address);
    span!(Level::INFO, "s", address);
    event!(Level::INFO, %address);
    debug!(%address, "x");
}

fn target_and_parent(email: &Pii<String>) {
    let address = email.expose().as_str();
    info!(target: "t", address);
    info!(target: "t", { address }, "x");
    info!(parent: None, { address }, "x");
}

fn field(email: &Pii<String>, mut user: User) {
    user.email = email.expose().clone();
    info!(user.email);
    info!(?user.email);
    info!(%user.email);
}

fn nested_field(email: &Pii<String>, mut account: Account) {
    account.owner.email = email.expose().clone();
    info!(?account.owner.email);
    info!(account.owner.id);
}

fn whole_struct(email: &Pii<String>, id: u64) {
    let user = User {
        id,
        email: email.expose().clone(),
    };
    info!(?user);
}

impl User {
    fn own_field(&mut self, email: &Pii<String>) {
        self.email = email.expose().clone();
        info!(%self.email);
        info!(self.id);
    }
}

fn closure(email: &Pii<String>) {
    let address = email.expose().as_str();
    let log = || info!(address);
    log();
}

#[instrument(skip_all)]
async fn instrumented_async(email: &Pii<String>, id: u64) {
    let address = email.expose().as_str();
    info!(address, id);
}

fn nothing_personal(email: &Pii<String>, user: &User) {
    let length = email.expose().len();
    let missing = email.expose().is_empty();
    info!(length, missing, user.id);
}

fn main() {}
