// compile-flags: --edition 2024 -Zcrate-attr=feature(register_tool) -Zcrate-attr=register_tool(ui_lints) -D ui_lints::pii_in_tracing
#![allow(dead_code, unused_assignments, unused_variables)]

mod pii {
    pub struct Pii<T>(T);

    impl<T> Pii<T> {
        pub fn expose(&self) -> &T {
            &self.0
        }
    }
}

mod tracing {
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

mod lock {
    use std::{
        cell::{RefCell, RefMut},
        ops::{Deref, DerefMut},
    };

    #[derive(Debug)]
    pub struct AsyncMutex<T>(RefCell<T>);

    pub struct Guard<'a, T>(RefMut<'a, T>);

    impl<T> AsyncMutex<T> {
        pub async fn lock(&self) -> Guard<'_, T> {
            Guard(self.0.borrow_mut())
        }
    }

    impl<T> Deref for Guard<'_, T> {
        type Target = T;

        fn deref(&self) -> &T {
            &self.0
        }
    }

    impl<T> DerefMut for Guard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            &mut self.0
        }
    }
}

use std::{
    cell::{Cell, OnceCell},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use lock::AsyncMutex;
use pii::Pii;

#[derive(Clone, Debug, Default)]
struct Name {
    first: String,
    language: String,
}

#[derive(Clone, Debug, Default)]
struct User {
    id: u64,
    known: bool,
    email: String,
    name: Name,
}

impl User {
    fn summary(&self) -> String {
        self.id.to_string()
    }
}

fn known_user_id(user: Option<&User>) -> Option<u64> {
    user.map(|user| user.id)
}

fn user_id(user: &User) -> u64 {
    user.id
}

fn accessor_by_name(email: Option<&Pii<String>>) {
    if let Some(address) = email.map(Pii::expose) {
        info!("{}", address);
    }
}

fn accessor_by_name_in_macro(email: Option<&Pii<String>>) {
    info!("{:?}", email.map(Pii::expose));
}

fn accessor_in_variable(email: &Pii<String>) {
    let read = Pii::expose;
    info!("{}", read(email));
}

fn accessor_by_name_checked(email: Option<&Pii<String>>) {
    let known = email.map(Pii::expose).is_some();
    info!("{} {}", known, email.map(Pii::expose).is_some());
}

fn cell_set(phone: &Pii<u64>) {
    let cell = Cell::new(0);
    cell.set(*phone.expose());
    info!("{:?}", cell);
}

fn cell_set_in_function_form(phone: &Pii<u64>) {
    let cell = Cell::new(0);
    Cell::set(&cell, *phone.expose());
    info!("{:?}", cell);
}

fn cell_set_through_alias(phone: &Pii<u64>) {
    let cell = Cell::new(0);
    let alias = &cell;
    alias.set(*phone.expose());
    info!("{:?}", cell);
}

fn once_cell_set(email: &Pii<String>) {
    let cell = OnceCell::new();
    cell.set(email.expose().clone()).unwrap();
    info!("{:?}", cell);
}

fn atomic_store(phone: &Pii<u64>) {
    let number = AtomicU64::new(0);
    number.store(*phone.expose(), Ordering::Relaxed);
    info!("{:?}", number);
}

fn cell_set_without_pii(phone: &Pii<u64>) {
    let cell = Cell::new(0);
    cell.set(1);
    info!("{:?}", cell);
}

fn cell_read_through_clone(phone: &Pii<u64>) {
    let cell = Rc::new(Cell::new(0));
    let handle = Rc::clone(&cell);
    cell.set(*phone.expose());
    info!("{:?}", handle);
}

fn cell_set_through_clone(phone: &Pii<u64>) {
    let cell = Rc::new(Cell::new(0));
    let handle = Rc::clone(&cell);
    handle.set(*phone.expose());
    info!("{:?}", handle);
    // Out of reach: nothing links the original handle to its clone.
    info!("{:?}", cell);
}

fn cell_compared(phone: &Pii<u64>) {
    let cell = Cell::new(0);
    let same = cell.eq(&Cell::new(*phone.expose()));
    info!("{} {:?}", same, cell);
}

fn shared_method_that_stores_nothing(email: &Pii<String>) {
    let status = String::from("active");
    let replaced = status.replace("active", email.expose());
    info!("{}", status);
    info!("{}", replaced);
}

fn stored_closure(name: &Pii<String>) {
    let log = |c: char| info!("{}", c);
    name.expose().chars().for_each(log);
}

fn stored_closure_by_reference(name: &Pii<String>) {
    let mut log = |c: char| info!("{}", c);
    name.expose().chars().for_each(&mut log);
}

fn stored_closure_called(name: &Pii<String>) {
    let log = |id: u64, name: &String| info!("{} {}", id, name);
    log(42, name.expose());
}

fn stored_closure_that_writes(email: &Pii<String>) {
    let mut address = String::new();
    let mut add = |part: &str| address.push_str(part);
    add(email.expose());
    info!("{}", address);
}

fn stored_closure_without_pii(name: &Pii<String>, ids: Vec<u64>) {
    let log = |id: &u64| info!("{}", id);
    ids.iter().for_each(log);
}

fn iterator_in_function_form(email: &Pii<String>) {
    Iterator::for_each(email.expose().chars(), |c| info!("{}", c));
}

fn iterator_in_function_form_without_pii(email: &Pii<String>, ids: Vec<u64>) {
    Iterator::for_each(ids.iter(), |id| info!("{}", id));
}

fn field_assigned(mut user: User, email: &Pii<String>) {
    user.email = email.expose().clone();
    info!("{}", user.email);
    info!("{}", user.id);
}

fn field_written(mut user: User, email: &Pii<String>) {
    user.email.push_str(email.expose());
    info!("{}", user.email);
    info!("{}", user.id);
}

fn field_assigned_then_struct_logged(mut user: User, email: &Pii<String>) {
    user.email = email.expose().clone();
    info!("{:?}", user);
    info!("{}", user.email.len());
}

fn field_assigned_without_pii(mut user: User, email: &Pii<String>) {
    user.email = String::from("user");
    info!("{:?}", user);
}

fn check_in_field(mut user: User, email: &Pii<String>) {
    user.known = email.expose() == "user";
    info!("{:?}", user);
}

fn nested_field(mut user: User, name: &Pii<String>) {
    user.name.first = name.expose().clone();
    info!("{}", user.name.first);
    info!("{:?}", user.name);
    info!("{} {}", user.name.language, user.email);
}

fn field_through_alias(mut user: User, email: &Pii<String>) {
    let alias = &mut user;
    alias.email = email.expose().clone();
    info!("{}", alias.id);
    info!("{}", user.email);
    info!("{}", user.id);
}

fn alias_of_field(mut user: User, email: &Pii<String>) {
    let alias = &mut user.email;
    alias.push_str(email.expose());
    info!("{}", user.email);
    info!("{}", user.id);
}

fn field_of_clone(mut user: User, email: &Pii<String>) {
    user.email = email.expose().clone();
    let copy = user.clone();
    info!("{}", copy.email);
    info!("{}", copy.id);
}

fn field_of_changed_clone(user: User, email: &Pii<String>) {
    let mut copy = user.clone();
    copy.email = email.expose().clone();
    info!("{}", user.email);
}

fn field_of_list_element(mut users: Vec<User>, email: &Pii<String>) {
    users[0].email = email.expose().clone();
    info!("{}", users[0].email);
    info!("{}", users[0].id);
    info!("{:?}", users);
}

fn field_behind_option(mut user: Option<User>, email: &Pii<String>) {
    if let Some(user) = &mut user {
        user.email = email.expose().clone();
    }
    if let Some(user) = &user {
        info!("{}", user.email);
        info!("{}", user.id);
    }
    match user {
        Some(user) => info!("{} {}", user.id, user.email),
        None => {}
    }
}

// Known false alarm: what an iterator yields is personal as a whole.
fn other_field_of_listed_structs(mut users: Vec<User>, email: &Pii<String>) {
    users[0].email = email.expose().clone();
    for user in &users {
        info!("{}", user.id);
    }
}

fn field_of_tuple(email: &Pii<String>) {
    let mut pair = (42_u64, String::new());
    pair.1 = email.expose().clone();
    info!("{}", pair.0);
    info!("{}", pair.1);
}

fn struct_handed_to_project_code(mut user: User, email: &Pii<String>) {
    user.email = email.expose().clone();
    info!("{} {}", user.summary(), user_id(&user));
    info!("{:?}", known_user_id(Some(&user)));
    info!("{:?}", Some(&user));
}

struct Node {
    email: String,
    next: Option<Box<Node>>,
}

fn field_of_linked_nodes(mut node: &mut Node, email: &Pii<String>) {
    while node.next.is_some() {
        node.email = email.expose().clone();
        node = node.next.as_mut().unwrap();
    }
    info!("{}", node.email);
}

struct Chain {
    email: String,
    next: &'static mut Chain,
}

fn field_of_chained_nodes(mut chain: &mut Chain, email: &Pii<String>) {
    for _ in 0..3 {
        chain = &mut chain.next;
        chain.email = email.expose().clone();
    }
    info!("{}", chain.email);
}

async fn awaited_guard(name: AsyncMutex<String>, email: &Pii<String>) {
    name.lock().await.push_str(email.expose());
    info!("{:?}", name);
}

async fn awaited_guard_in_variable(name: AsyncMutex<String>, email: &Pii<String>) {
    let mut guard = name.lock().await;
    guard.push_str(email.expose());
    drop(guard);
    info!("{:?}", name);
}

async fn write_to_a_copy_of_an_awaited_guard(name: AsyncMutex<String>, email: &Pii<String>) {
    name.lock().await.clone().push_str(email.expose());
    info!("{:?}", name);
}

fn alias_from_loop(email: &Pii<String>) {
    let mut address = String::new();
    let alias = loop {
        break &mut address;
    };
    alias.push_str(email.expose());
    info!("{}", address);
}

fn alias_from_nested_loop(email: &Pii<String>) {
    let mut address = String::new();
    let mut status = String::new();
    let alias = 'outer: loop {
        let other = loop {
            break &mut status;
        };
        other.push_str("active");
        break 'outer &mut address;
    };
    alias.push_str(email.expose());
    info!("{}", address);
    info!("{}", status);
}

fn fold_over_borrowed_items(email: &Pii<String>, mut names: Vec<String>) {
    let mut out = String::new();
    names.iter_mut().fold(&mut out, |all, name| {
        all.push_str(email.expose());
        all
    });
    info!("{}", out);
    info!("{:?}", names);
}

fn fold_that_writes_to_its_items(email: &Pii<String>, mut names: Vec<String>) {
    let mut out = String::new();
    names.iter_mut().fold(&mut out, |all, name| {
        name.push_str(email.expose());
        all
    });
    info!("{:?}", names);
}

fn pointer_reassigned(email: &Pii<String>) {
    let mut status = String::from("active");
    let mut pointer = &raw mut status;
    pointer = Box::into_raw(Box::new(email.expose().clone()));
    info!("{}", status);
    info!("{}", unsafe { &*pointer });
}

fn write_through_pointer(email: &Pii<String>) {
    let mut status = String::from("active");
    let pointer = &raw mut status;
    unsafe { *pointer = email.expose().clone() };
    info!("{}", status);
}

fn slot_of_borrows(email: &Pii<String>) {
    let mut address = String::new();
    let mut status = String::from("active");
    let slots = [&mut address, &mut status];
    slots[0].push_str(email.expose());
    info!("{}", slots[0]);
    // Known false alarm: an array that borrows a personal local is personal as a whole.
    info!("{}", slots[1]);
    info!("{}", address);
    info!("{}", status);
}

fn unknown_slot_of_borrows(email: &Pii<String>, index: usize) {
    let mut address = String::new();
    let mut other = String::new();
    let slots = [&mut address, &mut other];
    slots[index].push_str(email.expose());
    info!("{}", address);
    info!("{}", other);
}

fn write_to<'a>(buffer: &'a mut [u8], text: &str) -> &'a mut [u8] {
    let (written, rest) = buffer.split_at_mut(text.len());
    written.copy_from_slice(text.as_bytes());
    rest
}

fn cursor_moved_forward(email: &Pii<String>, mut buffer: [u8; 64]) {
    let mut cursor = &mut buffer[..];
    cursor = write_to(cursor, email.expose());
    info!("{:?}", buffer);
}

fn cursor_assigned_from_buffer(email: &Pii<String>, mut buffer: [u8; 64]) {
    let mut rest: &mut [u8] = &mut [];
    rest = write_to(&mut buffer, email.expose());
    info!("{:?}", buffer);
}

fn swapped_slots(email: &Pii<String>) {
    let mut address = String::new();
    let mut other = String::new();
    let mut slots = [&mut address, &mut other];
    slots.swap(0, 1);
    slots[0].push_str(email.expose());
    info!("{}", other);
}

fn slots_taken_apart(email: &Pii<String>, slots: [&mut String; 2]) {
    slots[0].push_str(email.expose());
    let [first, _] = slots;
    info!("{}", first);
}

fn join(slots: &[&mut String; 2]) -> String {
    format!("{}{}", slots[0], slots[1])
}

fn slots_handed_to_project_code(email: &Pii<String>, slots: [&mut String; 2]) {
    slots[0].push_str(email.expose());
    info!("{}", join(&slots));
}

fn nested_slots(email: &Pii<String>, mut grid: [[&mut String; 2]; 2]) {
    for row in grid.iter_mut() {
        row[1].push_str(email.expose());
    }
    info!("{}", grid[0][1]);
}

fn fold_that_returns_its_items(email: &Pii<String>, mut names: Vec<String>, mut first: String) {
    names.iter_mut().fold(&mut first, |previous, name| {
        previous.push_str(email.expose());
        name
    });
    info!("{:?}", names);
}

fn fold_that_returns_its_items_early(
    email: &Pii<String>,
    mut names: Vec<String>,
    mut first: String,
) {
    names.iter_mut().fold(&mut first, |previous, name| {
        previous.push_str(email.expose());
        if name.is_empty() {
            return name;
        }
        previous
    });
    info!("{:?}", names);
}

fn fold_that_breaks_with_its_items(email: &Pii<String>, mut names: Vec<String>, mut first: String) {
    names.iter_mut().fold(&mut first, |previous, name| 'item: {
        previous.push_str(email.expose());
        if name.is_empty() {
            break 'item name;
        }
        previous
    });
    info!("{:?}", names);
}

fn fold_that_keeps_an_item(email: &Pii<String>, mut names: Vec<String>, mut first: String) {
    names.iter_mut().fold(&mut first, |mut previous, name| {
        previous.push_str(email.expose());
        previous = name;
        previous
    });
    info!("{:?}", names);
}

#[derive(Debug, Default)]
struct Account {
    user: User,
}

impl Account {
    fn user_mut(&mut self) -> &mut User {
        &mut self.user
    }
}

fn user_of(account: &mut Account) -> &mut User {
    &mut account.user
}

fn field_of_taken_apart_struct(email: &Pii<String>, mut account: Account) {
    let Account { user } = &mut account;
    user.email = email.expose().clone();
    info!("{}", account.user.email);
}

fn field_of_taken_apart_tuples(email: &Pii<String>, mut users: Vec<(u64, User)>) {
    for (id, user) in users.iter_mut() {
        user.email = email.expose().clone();
    }
    info!("{}", users[0].1.email);
}

fn field_through_accessor(email: &Pii<String>, mut account: Account) {
    account.user_mut().email = email.expose().clone();
    info!("{}", account.user.email);
}

fn field_through_function(email: &Pii<String>, mut account: Account) {
    user_of(&mut account).email = email.expose().clone();
    info!("{}", account.user.email);
}

fn main() {}
