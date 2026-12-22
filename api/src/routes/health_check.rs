use std::{num::NonZeroU32, sync::Arc};

use actix_web::{HttpRequest, HttpResponse, body::BoxBody, web};
use anyhow::Context;
use governor::Quota;
use redis::AsyncCommands;
use serde_json::json;
use tokio::sync::RwLock;

use crate::{
    universal_inbox::{
        UniversalInboxError, integration_connection::service::IntegrationConnectionService,
    },
    utils::{cache::Cache, rate_limit::IpRateLimiter},
};

/// Per-IP request budget for `/ping`.
///
/// 60 req/min is generous enough for typical uptime monitors (Pingdom,
/// UptimeRobot, Caddy upstream health checks…) which probe every 10-30s, but
/// tight enough to defeat the unauthenticated DoS amplifier.
const PING_RATE_LIMIT_PER_MINUTE: u32 = 60;

pub type PingRateLimiter = IpRateLimiter;

pub fn build_rate_limiter() -> Arc<PingRateLimiter> {
    let quota = Quota::per_minute(
        NonZeroU32::new(PING_RATE_LIMIT_PER_MINUTE)
            .expect("PING_RATE_LIMIT_PER_MINUTE must be non-zero"),
    );
    Arc::new(PingRateLimiter::keyed(quota))
}

/// Public, unauthenticated liveness probe.
///
/// **Security note:**
///
/// - The DB probe is `SELECT 1` issued directly against the pool (no
///   `Transaction`). sqlx checks out a connection, runs the query, and
///   returns the connection immediately. The previous implementation opened
///   a real `Transaction<'_, Postgres>` for every call, which held a pool
///   connection for the full round-trip and let an unauthenticated client
///   exhaust the connection pool with concurrent `/ping`s.
/// - `IntegrationConnectionService::ping_database` hands back an owned future
///   while the `RwLock` read guard is held, and the guard is dropped before
///   the SQL roundtrip — `/ping` does not serialize against the
///   integration-connection service write lock.
/// - A per-IP governor rate limit (60 req/min) is enforced using the real
///   client IP (`ConnectionInfo::realip_remote_addr` — `Forwarded` /
///   `X-Forwarded-For`) so that the limiter works correctly behind the
///   production reverse proxy and does not bucket every client under
///   `peer_addr()` (the upstream IP).
pub async fn ping(
    req: HttpRequest,
    integration_connection_service: web::Data<Arc<RwLock<IntegrationConnectionService>>>,
    cache: web::Data<Cache>,
    rate_limiter: web::Data<Arc<PingRateLimiter>>,
) -> Result<HttpResponse, UniversalInboxError> {
    if let Err(response) = crate::utils::rate_limit::check_ip_rate_limit(&req, &rate_limiter) {
        return Ok(*response);
    }

    let cache_result: Result<String, anyhow::Error> = cache
        .connection_manager
        .clone()
        .ping()
        .await
        .context("Failed to ping Redis");

    let database_ping = integration_connection_service.read().await.ping_database();
    let db_result = database_ping.await;

    let mut response = if cache_result.is_err() || db_result.is_err() {
        HttpResponse::InternalServerError()
    } else {
        HttpResponse::Ok()
    };

    Ok(response.content_type("application/json").body(BoxBody::new(
        json!({
            "cache": cache_result.map(|_| "healthy").unwrap_or("unhealthy"),
            "database": db_result.map(|_| "healthy").unwrap_or("unhealthy"),
        })
        .to_string(),
    )))
}
