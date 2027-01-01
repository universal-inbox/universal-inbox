//! Settings of the building blocks of this crate.

use serde::Deserialize;

/// How to reach the Redis server.
#[derive(Deserialize, Clone, Debug)]
pub struct RedisSettings {
    /// Port of the server.
    pub port: u16,
    /// Host name of the server.
    pub host: String,
    /// User name, sent only with a password.
    pub user: Option<String>,
    /// Password, none for a server without authentication.
    pub password: Option<String>,
    /// Whether to connect with TLS.
    pub use_tls: bool,
    /// Per-command response timeout for the shared Redis connection manager.
    /// `None` keeps the redis-rs default (500ms). Tests raise it: hundreds of
    /// test processes share one local Redis and a single command can stall
    /// past 500ms under full-suite load.
    #[serde(default)]
    pub response_timeout_in_milliseconds: Option<u64>,
}

impl RedisSettings {
    /// Connection URL, password included.
    pub fn connection_string(&self) -> String {
        let scheme = if self.use_tls { "rediss" } else { "redis" };
        if let Some(password) = &self.password {
            format!(
                "{scheme}://{}:{password}@{}:{}",
                self.user.clone().unwrap_or_default(),
                self.host,
                self.port
            )
        } else {
            format!("{scheme}://{}:{}", self.host, self.port)
        }
    }

    /// Connection URL with the password masked, for logs.
    pub fn safe_connection_string(&self) -> String {
        if let Some(password) = &self.password {
            self.connection_string().replace(password, "********")
        } else {
            self.connection_string()
        }
    }
}
