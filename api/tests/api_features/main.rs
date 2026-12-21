#![recursion_limit = "256"]
#[path = "../common/mod.rs"]
#[expect(
    dead_code,
    reason = "shared with plain, which uses helpers this binary doesn't"
)]
mod common;
#[path = "../common/helpers/mod.rs"]
#[expect(
    dead_code,
    reason = "shared with plain, which uses helpers this binary doesn't"
)]
mod helpers;
mod state;
mod steps;
mod world;

fn main() {
    common::scenarios::main::<world::ApiWorld>(|path| !path.starts_with("browser"));
}
