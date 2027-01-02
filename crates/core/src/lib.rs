//! What every integration needs and that does not depend on the API: the error type, the HTTP
//! client, the OAuth2 flow, the Redis cache, token encryption and the client spans.
//!
//! `scripts/check-crate-graph` keeps the API crate and Actix out of its dependencies.
#![deny(missing_docs, unreachable_pub)]

pub mod configuration;
pub mod error;
pub mod integration;
pub mod mock;
pub mod oauth2;
pub mod observability;
pub mod utils;
