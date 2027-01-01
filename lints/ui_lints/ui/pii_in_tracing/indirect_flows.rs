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
    cell::RefCell,
    collections::{HashMap, HashSet, hash_map::Entry},
    hash::{DefaultHasher, Hash},
    mem,
    sync::Mutex,
};

use pii::Pii;

struct Holder<'a> {
    id: u64,
    alias: &'a mut String,
}

fn closure_parameter(name: &Pii<String>) {
    name.expose().chars().for_each(|c| info!("{}", c));
}

fn closure_parameter_without_pii(name: &Pii<String>, ids: Vec<u64>) {
    ids.iter().for_each(|id| info!("{}", id));
}

fn closure_parameter_holding_a_check(name: &Pii<String>) {
    name.expose()
        .chars()
        .map(|c| c.is_alphabetic())
        .for_each(|alphabetic| info!("{}", alphabetic));
}

fn closure_parameter_beside_pii(name: &Pii<String>, ids: Vec<u64>) {
    ids.iter().for_each(|id| {
        let address = name.expose();
        info!("{}", id);
    });
}

fn index_write(email: &Pii<String>) {
    let mut names = vec![String::new()];
    names[0] = email.expose().clone();
    info!("{:?}", names);
}

fn index_write_without_pii(email: &Pii<String>) {
    let mut names = vec![String::new()];
    names[0] = String::from("user");
    info!("{:?}", names);
}

fn map_entry(email: &Pii<String>) {
    let mut names: HashMap<u64, String> = HashMap::new();
    names.entry(1).or_default().push_str(email.expose());
    info!("{:?}", names);
}

fn last_element(email: &Pii<String>) {
    let mut names = vec![String::new()];
    let last = names.last_mut().unwrap();
    last.push_str(email.expose());
    info!("{:?}", names);
}

fn last_element_assigned(email: &Pii<String>) {
    let mut names = vec![String::new()];
    *names.last_mut().unwrap() = email.expose().clone();
    info!("{:?}", names);
}

fn ref_cell(email: &Pii<String>) {
    let name = RefCell::new(String::new());
    name.borrow_mut().push_str(email.expose());
    info!("{:?}", name);
}

fn mutex(email: &Pii<String>) {
    let name = Mutex::new(String::new());
    name.lock().unwrap().push_str(email.expose());
    info!("{:?}", name);
}

fn write_to_a_clone(email: &Pii<String>) {
    let names = vec![String::new()];
    names.clone().push(email.expose().clone());
    info!("{:?}", names);
}

fn write_to_a_copied_element(email: &Pii<String>) {
    let names = vec![String::from("user")];
    let mut last = names.last().unwrap().clone();
    last.push_str(email.expose());
    info!("{:?}", names);
}

fn write_beside_a_read_cell(email: &Pii<String>) {
    let name = RefCell::new(String::from("user"));
    let mut copy = name.borrow().clone();
    copy.push_str(email.expose());
    info!("{:?}", name);
}

fn mem_replace(email: &Pii<String>) {
    let mut name = String::new();
    let _ = mem::replace(&mut name, email.expose().clone());
    info!("{}", name);
}

fn mem_swap(email: &Pii<String>) {
    let mut name = String::new();
    let mut address = email.expose().clone();
    mem::swap(&mut name, &mut address);
    info!("{}", name);
}

fn clone_into(email: &Pii<String>) {
    let mut address = String::new();
    email.expose().clone_into(&mut address);
    info!("{}", address);
}

fn mem_replace_without_pii(email: &Pii<String>) {
    let mut name = String::new();
    let _ = mem::replace(&mut name, String::from("user"));
    info!("{}", name);
}

fn find_user(connection: &mut String, email: &str) -> usize {
    email.len()
}

fn project_function_with_a_mutable_argument(email: &Pii<String>, mut connection: String) {
    find_user(&mut connection, email.expose());
    info!("{}", connection);
}

fn iter_mut_closure(email: &Pii<String>) {
    let mut names = vec![String::new()];
    names
        .iter_mut()
        .for_each(|name| name.push_str(email.expose()));
    info!("{:?}", names);
}

fn iter_mut_loop(email: &Pii<String>) {
    let mut names = vec![String::new()];
    for name in names.iter_mut() {
        name.push_str(email.expose());
    }
    info!("{:?}", names);
}

fn iter_mut_loop_without_pii(email: &Pii<String>) {
    let mut names = vec![String::new()];
    for name in names.iter_mut() {
        name.push_str("user");
    }
    info!("{:?}", names);
}

fn alias_from_block(email: &Pii<String>) {
    let mut address = String::new();
    let alias = { &mut address };
    alias.push_str(email.expose());
    info!("{}", address);
}

fn alias_from_if(email: &Pii<String>, first: bool) {
    let mut address = String::new();
    let mut other = String::new();
    let alias = if first { &mut address } else { &mut other };
    alias.push_str(email.expose());
    info!("{}", address);
    info!("{}", other);
}

fn alias_from_match(email: &Pii<String>, first: bool) {
    let mut address = String::new();
    let mut other = String::new();
    let alias = match first {
        true => &mut address,
        false => &mut other,
    };
    alias.push_str(email.expose());
    info!("{}", address);
    info!("{}", other);
}

fn alias_from_if_without_pii(email: &Pii<String>, first: bool) {
    let mut message = String::new();
    let mut other = String::new();
    let alias = if first { &mut message } else { &mut other };
    alias.push_str("user");
    info!("{}", message);
}

fn alias_beside_written_local(email: &Pii<String>, first: bool) {
    let mut address = email.expose().clone();
    let mut message = String::new();
    let alias = if first { &mut address } else { &mut message };
    alias.push_str("user");
    info!("{}", message);
}

fn alias_from_tuple_pattern(email: &Pii<String>) {
    let mut address = String::new();
    let mut message = String::new();
    let (alias, other) = (&mut address, &mut message);
    alias.push_str(email.expose());
    other.push_str("user");
    info!("{}", address);
    info!("{}", message);
}

fn alias_in_tuple_field(email: &Pii<String>) {
    let mut address = String::new();
    let mut message = String::new();
    let pair = (&mut address, &mut message);
    pair.0.push_str(email.expose());
    info!("{}", address);
    info!("{}", message);
}

fn alias_in_struct_field(email: &Pii<String>) {
    let mut address = String::new();
    let holder = Holder {
        id: 1,
        alias: &mut address,
    };
    holder.alias.push_str(email.expose());
    info!("{}", address);
}

fn alias_from_ref_mut(email: &Pii<String>) {
    let mut address = String::new();
    let ref mut alias = address;
    alias.push_str(email.expose());
    info!("{}", address);
}

fn alias_from_if_let(email: &Pii<String>) {
    let mut name = Some(String::new());
    if let Some(alias) = &mut name {
        alias.push_str(email.expose());
    }
    info!("{:?}", name);
}

fn copy_from_if_let(email: &Pii<String>) {
    let name = Some(String::from("user"));
    if let Some(mut copy) = name.clone() {
        copy.push_str(email.expose());
    }
    info!("{:?}", name);
}

fn tuple_beside_pii(email: &Pii<String>) {
    let (id, address) = (42_u64, email.expose());
    info!("{}", id);
    info!("{}", address);
}

fn tuple_with_rest(email: &Pii<String>) {
    let (id, .., address) = (42_u64, "user", email.expose());
    info!("{}", id);
    info!("{}", address);
}

fn nested_tuple(email: &Pii<String>) {
    let (id, (kind, address)) = (42_u64, ("user", email.expose()));
    info!("{} {}", id, kind);
    info!("{}", address);
}

fn matched_tuple(email: &Pii<String>) {
    match (42_u64, email.expose()) {
        (id, address) => {
            info!("{}", id);
            info!("{}", address);
        }
    }
}

fn opaque_tuple(email: &Pii<String>) {
    let pair = (42_u64, email.expose());
    let (id, address) = pair;
    info!("{}", address);
}

fn map_entry_insert(email: &Pii<String>, mut names: HashMap<u64, String>) {
    names.entry(1).or_insert(email.expose().clone());
    info!("{:?}", names);
}

fn map_entry_insert_with(email: &Pii<String>, mut names: HashMap<u64, String>) {
    names.entry(1).or_insert_with(|| email.expose().clone());
    info!("{:?}", names);
}

fn vacant_entry_insert(email: &Pii<String>, mut names: HashMap<u64, String>) {
    if let Entry::Vacant(slot) = names.entry(1) {
        slot.insert(email.expose().clone());
    }
    info!("{:?}", names);
}

fn map_entry_insert_without_pii(email: &Pii<String>, mut names: HashMap<u64, String>) {
    names.entry(1).or_insert(String::from("user"));
    info!("{:?}", names);
}

fn fold_seed(email: &Pii<String>, ids: Vec<u64>) {
    ids.iter().fold(email.expose().clone(), |acc, id| {
        info!("{}", acc);
        info!("{}", id);
        acc
    });
}

fn fold_into_seed(email: &Pii<String>, ids: Vec<u64>) {
    let mut address = String::new();
    ids.iter().fold(&mut address, |acc, id| {
        acc.push_str(email.expose());
        acc
    });
    info!("{}", address);
}

fn fold_seed_without_pii(email: &Pii<String>, ids: Vec<u64>) {
    ids.iter().fold(String::new(), |acc, id| {
        info!("{}", acc);
        acc
    });
}

fn searched_by_equality(email: &Pii<String>, mut ids: Vec<String>) {
    let known = ids.iter_mut().any(|id| *id == *email.expose());
    ids.iter_mut().find(|id| **id == *email.expose());
    info!("{:?} {}", ids, known);
}

fn checked_through_option(email: &Pii<String>, mut ids: Vec<String>) {
    let known = ids.last_mut().is_some_and(|id| *id == *email.expose());
    info!("{:?} {}", ids, known);
}

fn qualified_remove(email: &Pii<String>, mut ids: HashSet<String>) {
    HashSet::remove(&mut ids, email.expose());
    info!("{:?}", ids);
}

fn hashed(email: &Pii<String>) {
    let mut hasher = DefaultHasher::new();
    email.expose().hash(&mut hasher);
    info!("{:?}", hasher);
}

fn iterator_moved_by_pii(age: &Pii<usize>) {
    let mut years = 0..150;
    years.nth(*age.expose());
    info!("{:?}", years);
}

fn compared_through_mutable_borrow(email: &Pii<String>) {
    let mut status = String::from("active");
    let same = email.expose().eq(&mut status);
    info!("{} {}", status, same);
}

// `FromUtf8Error` holds the bytes it was made from.
fn error_of_decoded_pii(email: &Pii<String>) {
    let _ = String::from_utf8(email.expose().clone().into_bytes()).map_err(|err| {
        info!("{:?}", err);
        err
    });
}

fn pointer_write(email: &Pii<String>) {
    let mut name = String::new();
    unsafe { std::ptr::write(&mut name, email.expose().clone()) };
    info!("{}", name);
}

fn closure_called_in_place(email: &Pii<String>) {
    (|id: u64, address: &String| info!("{} {}", id, address))(42, email.expose());
}

fn field_of_tuple_literal(email: &Pii<String>) {
    let mut address = String::new();
    let mut message = String::new();
    (&mut address, &mut message).0.push_str(email.expose());
    info!("{}", address);
    info!("{}", message);
}

fn tuple_assignment(email: &Pii<String>) {
    let (mut id, mut address) = (0, String::new());
    (id, address) = (42, email.expose().clone());
    info!("{}", address);
    info!("{}", id);
}

// The total can be made of the items: skipping it would miss a joined list of addresses.
fn fold_over_pii(email: &Pii<String>) {
    email
        .expose()
        .chars()
        .fold(String::new(), |mut all, initial| {
            all.push(initial);
            info!("{}", all);
            all
        });
}

fn raw_borrow_write(email: &Pii<String>) {
    let mut name = String::new();
    let mut alias = String::new();
    unsafe { std::ptr::write(&raw mut name, email.expose().clone()) };
    unsafe { std::ptr::write(std::ptr::addr_of_mut!(alias), email.expose().clone()) };
    info!("{}", name);
    info!("{}", alias);
}

fn raw_pointer_read_back(email: &Pii<String>, name: *mut String) {
    unsafe { std::ptr::write(name, email.expose().clone()) };
    info!("{}", unsafe { &*name });
}

#[derive(Debug)]
struct Years(u64);

impl Iterator for Years {
    type Item = u64;

    fn next(&mut self) -> Option<u64> {
        self.0 += 1;
        Some(self.0)
    }

    fn nth(&mut self, count: usize) -> Option<u64> {
        self.0 += count as u64;
        self.next()
    }
}

fn own_iterator_moved_by_pii(birth_year: &Pii<usize>) {
    let mut years = Years(0);
    years.nth(*birth_year.expose());
    info!("{:?}", years);
}

fn array_of_borrows(email: &Pii<String>) {
    let mut address = String::new();
    let slots = [&mut address];
    slots[0].push_str(email.expose());
    info!("{}", address);
}

fn array_of_copies(email: &Pii<String>) {
    let status = String::from("active");
    let mut values = [status.clone()];
    values[0].push_str(email.expose());
    info!("{}", status);
}

fn raw_alias_write(email: &Pii<String>) {
    let mut name = String::new();
    let alias = &raw mut name;
    unsafe { std::ptr::write(alias, email.expose().clone()) };
    info!("{}", name);
}

fn main() {}
