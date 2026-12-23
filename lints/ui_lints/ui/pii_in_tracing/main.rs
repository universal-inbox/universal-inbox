// compile-flags: -Zcrate-attr=feature(register_tool) -Zcrate-attr=register_tool(ui_lints) -D ui_lints::pii_in_tracing
#![allow(dead_code, unused_variables)]

mod pii {
    pub struct Pii<T>(T);

    impl<T> Pii<T> {
        pub fn new(value: T) -> Self {
            Self(value)
        }

        pub fn expose(&self) -> &T {
            &self.0
        }

        pub fn into_inner(self) -> T {
            self.0
        }
    }
}

mod tracing {
    pub struct Span;

    impl Span {
        pub fn record<V>(&self, _field: &str, _value: V) {}

        pub fn set_attribute<V>(&self, _key: &str, _value: V) {}
    }

    #[macro_export]
    macro_rules! event {
        ($($arg:tt)*) => {{
            let _ = format_args!($($arg)*);
        }};
    }

    #[macro_export]
    macro_rules! info {
        ($($arg:tt)*) => {
            $crate::event!($($arg)*)
        };
    }
}

use pii::Pii;
use tracing::Span;

struct Wrapper(String);

impl Wrapper {
    fn into_inner(self) -> String {
        self.0
    }
}

fn direct(email: &Pii<String>) {
    info!("{}", email.expose());
}

fn via_variable(email: &Pii<String>) {
    let address = email.expose();
    info!("{}", address);
}

fn via_chain(email: Pii<String>) {
    let address = email.into_inner();
    let lowered = address.to_lowercase();
    let message = format!("user {lowered}");
    info!("{}", message);
}

fn via_match(email: Option<Pii<String>>) {
    if let Some(address) = email.map(|email| email.into_inner()) {
        info!("{}", address);
    }
}

fn via_assignment(email: &Pii<String>) {
    let mut address = String::new();
    address = email.expose().clone();
    info!("{}", address);
}

fn qualified_call(email: &Pii<String>) {
    info!("{}", Pii::expose(email));
}

fn span_record(span: &Span, email: &Pii<String>) {
    let address = email.expose();
    span.record("user.email", address);
}

fn not_logged(email: &Pii<String>) -> usize {
    let address = email.expose();
    address.len()
}

fn other_into_inner(wrapper: Wrapper) {
    info!("{}", wrapper.into_inner());
}

fn plain_value(id: u64) {
    let message = format!("user {id}");
    info!("{}", message);
    Span.record("user.id", id);
}

fn send(address: &str) -> usize {
    address.len()
}

fn logged_beside(id: u64, email: &Pii<String>) {
    let address = email.expose();
    let sent = send(address);
    info!("sent {} bytes to user {}", sent, id);
}

fn shadowed(email: &Pii<String>) {
    let address = email.expose();
    let address = "redacted";
    info!("{}", address);
}

fn via_match_arm(email: Option<Pii<String>>) {
    match email.map(|email| email.into_inner()) {
        Some(address) => info!("{}", address),
        None => {}
    }
}

fn via_mutation(email: &Pii<String>) {
    let mut message = String::from("user ");
    message.push_str(email.expose());
    info!("{}", message);
}

fn qualified_span_record(span: &Span, email: &Pii<String>) {
    Span::record(span, "user.email", email.expose());
}

fn span_set_attribute(span: &Span, email: &Pii<String>) {
    span.set_attribute("user.email", email.expose().clone());
}

fn length_logged(email: &Pii<String>) {
    info!("{}", email.expose().len());
}

fn read_without_mutation(email: &Pii<String>) {
    let message = String::from("user");
    let found = message.contains(email.expose().as_str());
    info!("{} {}", message, found);
}

fn main() {
    let email = Pii::new(String::from("someone@example.com"));
    direct(&email);
}
