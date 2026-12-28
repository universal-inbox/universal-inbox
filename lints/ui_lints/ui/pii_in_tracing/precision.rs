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

use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};

use pii::Pii;

fn via_mutable_alias(email: &Pii<String>) {
    let mut address = String::new();
    let alias = &mut address;
    alias.push_str(email.expose());
    info!("{}", address);
}

fn via_alias_assignment(email: &Pii<String>) {
    let mut address = String::new();
    let alias = &mut address;
    *alias = email.expose().clone();
    info!("{}", address);
}

fn via_reborrowed_alias(email: &Pii<String>) {
    let mut address = String::new();
    let alias = &mut address;
    let reborrow = &mut *alias;
    reborrow.push_str(email.expose());
    info!("{}", address);
}

fn via_borrowed_receiver(email: &Pii<String>) {
    let mut address = String::new();
    (&mut address).push_str(email.expose());
    info!("{}", address);
}

fn via_write_macro(email: &Pii<String>) {
    let mut message = String::new();
    write!(message, "{}", email.expose()).unwrap();
    info!("{}", message);
}

fn via_append(email: &Pii<String>) {
    let mut addresses: Vec<String> = Vec::new();
    addresses.append(&mut vec![email.expose().clone()]);
    info!("{:?}", addresses);
}

fn removed_from_set(email: &Pii<String>, mut ids: HashSet<String>) {
    ids.remove(email.expose());
    info!("{:?}", ids);
}

fn removed_through_alias(email: &Pii<String>, mut ids: HashSet<String>) {
    let alias = &mut ids;
    alias.remove(email.expose());
    info!("{:?}", ids);
}

fn retained_by_equality(email: &Pii<String>, mut ids: Vec<String>) {
    ids.retain(|id| id == email.expose());
    info!("{:?}", ids);
}

fn retained_by_difference(email: &Pii<String>, mut ids: Vec<String>) {
    ids.retain(|id| id != email.expose());
    info!("{:?}", ids);
}

fn formatted_length(email: &Pii<String>) {
    let message = email.expose().len().to_string();
    info!("{}", message);
}

fn length_in_message(email: &Pii<String>) {
    let message = format!("{} bytes", email.expose().len());
    info!("{}", message);
}

fn length_beside_address(email: &Pii<String>) {
    let message = format!("{} {}", email.expose().len(), email.expose());
    info!("{}", message);
}

fn wrapped_number_direct(phone: &Pii<u64>) {
    info!("{}", *phone.expose());
}

fn wrapped_number_as_text(phone: &Pii<u64>) {
    let message = phone.expose().clone().to_string();
    info!("{}", message);
}

struct Registry(Vec<String>);

impl Registry {
    fn remove(&mut self, value: &str) {
        self.0.push(value.to_string());
    }
}

fn project_method_named_remove(email: &Pii<String>, mut registry: Registry) {
    registry.remove(email.expose());
    info!("{:?}", registry.0);
}

fn found_by_equality(email: &Pii<String>, ids: Vec<String>) {
    let found = ids.iter().find(|id| *id == email.expose());
    info!("{:?}", found);
}

fn filtered_by_equality(email: &Pii<String>, ids: Vec<String>) {
    let same: Vec<String> = ids.into_iter().filter(|id| id == email.expose()).collect();
    info!("{:?}", same);
}

fn parsed_to_number(phone: &Pii<String>) {
    let message = phone.expose().parse::<u64>().unwrap().to_string();
    info!("{}", message);
}

fn copied_in_block(email: &Pii<String>) {
    let copy = {
        let mut buffer = String::new();
        email.expose().chars().for_each(|c| buffer.push(c));
        buffer
    };
    info!("{}", copy);
}

fn retained_map_values(email: &Pii<String>, mut names: HashMap<u64, String>) {
    names.retain(|_, name| {
        name.push_str(email.expose());
        true
    });
    info!("{:?}", names);
}

fn emptiness_in_message(email: &Pii<String>) {
    let message = format!("empty: {}", email.expose().trim().is_empty());
    info!("{}", message);
}

struct Phone(u64);

impl Phone {
    fn len(&self) -> u64 {
        self.0
    }
}

fn project_method_named_len(phone: &Pii<Phone>) {
    let message = phone.expose().len().to_string();
    info!("{}", message);
}

fn main() {}
