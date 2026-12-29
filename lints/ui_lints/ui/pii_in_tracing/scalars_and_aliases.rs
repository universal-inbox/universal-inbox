// compile-flags: -Zcrate-attr=feature(register_tool) -Zcrate-attr=register_tool(ui_lints) -D ui_lints::pii_in_tracing
#![allow(dead_code, unused_assignments, unused_variables)]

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

fn parsed_in_macro(phone: &Pii<String>) {
    info!("{}", phone.expose().parse::<u64>().unwrap());
}

fn parsed_local(phone: &Pii<String>) {
    let number = phone.expose().parse::<u64>().unwrap();
    info!("{}", number);
}

fn number_local(phone: &Pii<u64>) {
    let number = phone.expose();
    info!("{}", number);
}

fn number_in_pattern(phone: Option<Pii<u64>>) {
    if let Some(number) = phone.map(|phone| *phone.expose()) {
        info!("{}", number);
    }
}

fn number_assigned(phone: &Pii<u64>) {
    let mut number = 0;
    number = *phone.expose();
    info!("{}", number);
}

fn number_through_alias(phone: &Pii<u64>) {
    let mut number = 0;
    let alias = &mut number;
    *alias += *phone.expose();
    info!("{}", number);
}

fn number_in_match(phone: Option<Pii<u64>>) {
    match phone.map(|phone| *phone.expose()) {
        Some(number) => info!("{}", number),
        None => {}
    }
}

fn number_in_let_else(phone: Option<Pii<u64>>) {
    let Some(number) = phone.map(|phone| *phone.expose()) else {
        return;
    };
    info!("{}", number);
}

fn number_recorded(span: &Span, phone: &Pii<u64>) {
    let number = *phone.expose();
    span.record("user.phone", number);
}

fn number_check_in_macro(phone: &Pii<u64>) {
    info!("{}", *phone.expose() == 0);
}

fn number_check_recorded(span: &Span, phone: &Pii<u64>) {
    span.record("user.phone_known", *phone.expose() == 0);
}

fn number_method_check_recorded(span: &Span, phone: &Pii<u64>) {
    span.record("user.phone_power_of_two", phone.expose().is_power_of_two());
}

fn letters_in_for(name: &Pii<String>) {
    for letter in name.expose().chars() {
        info!("{}", letter);
    }
}

fn letters_in_while_let(name: &Pii<String>) {
    let mut letters = name.expose().chars();
    while let Some(letter) = letters.next() {
        info!("{}", letter);
    }
}

fn first_letter(name: &Pii<String>) {
    let initial = name.expose().chars().next().unwrap();
    info!("{}", initial);
}

fn character_count(email: &Pii<String>) {
    let count = email.expose().chars().count();
    info!("{}", count);
}

struct Phone(u64);

impl Phone {
    fn len(&self) -> u64 {
        self.0
    }
}

fn project_len_in_macro(phone: &Pii<Phone>) {
    info!("{}", phone.expose().len());
}

fn via_moved_alias(email: &Pii<String>) {
    let mut address = String::new();
    let alias = &mut address;
    let moved = alias;
    moved.push_str(email.expose());
    info!("{}", address);
}

fn via_reassigned_alias(email: &Pii<String>) {
    let mut other = String::new();
    let mut address = String::new();
    let mut alias = &mut other;
    alias = &mut address;
    alias.push_str(email.expose());
    info!("{}", address);
}

fn via_alias_assigned_from_alias(email: &Pii<String>) {
    let mut other = String::new();
    let mut address = String::new();
    let first = &mut address;
    let mut alias = &mut other;
    alias = first;
    alias.push_str(email.expose());
    info!("{}", address);
}

fn length_local(email: &Pii<String>) {
    let length = email.expose().len();
    info!("{}", length);
}

fn comparison_in_macro(email: &Pii<String>, other: &String) {
    let address = email.expose();
    info!("{}", address == other);
}

fn comparison_local(email: &Pii<String>, other: &String) {
    let same = email.expose() == other;
    info!("{}", same);
}

fn comparison_recorded(span: &Span, email: &Pii<String>, other: &String) {
    span.record("user.same", email.expose() == other);
}

fn number_check_local(phone: &Pii<u64>) {
    let known = *phone.expose() == 0;
    info!("{}", known);
}

fn copied_before_write(phone: &Pii<u64>) {
    let id = 1;
    let mut number = id;
    number = *phone.expose();
    info!("{}", id);
}

fn alias_moved_without_pii(email: &Pii<String>) {
    let mut message = String::new();
    let alias = &mut message;
    let moved = alias;
    moved.push_str("user");
    info!("{}", message);
}

fn alias_reassigned_without_pii(email: &Pii<String>) {
    let mut other = String::new();
    let mut message = String::new();
    let mut alias = &mut other;
    alias = &mut message;
    alias.push_str("user");
    info!("{}", message);
}

fn main() {}
