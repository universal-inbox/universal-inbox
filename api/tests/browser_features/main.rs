#![recursion_limit = "256"]
#[path = "../common/mod.rs"]
#[expect(
    dead_code,
    reason = "shared with plain and api_features, which use helpers this binary doesn't"
)]
mod common;
#[path = "../browser/helpers.rs"]
mod helpers;
mod steps;
mod world;

fn main() {
    common::scenarios::main::<world::BrowserWorld>(|path| path.starts_with("browser"));
}
