#![recursion_limit = "256"]
#[path = "../common/mod.rs"]
#[expect(
    dead_code,
    reason = "shared with api_features, which uses helpers this binary doesn't"
)]
mod common;
#[expect(
    dead_code,
    reason = "shared with api_features, which uses helpers this binary doesn't"
)]
#[path = "../common/helpers/mod.rs"]
mod helpers;
mod test_api_client;
mod test_cache;
mod test_cimd_settings;
mod test_connect_pool;
mod test_cron;
mod test_enum_types;
mod test_erased_integration;
mod test_fixtures;
mod test_ports;
