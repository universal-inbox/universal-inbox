use std::{collections::HashMap, env, fmt, path::PathBuf, time::Duration};

use sqlx::ConnectOptions;

use anyhow::{Context, anyhow};
use config::{Config, ConfigError, Environment, File};
use hex;
use openidconnect::{ClientId, ClientSecret as OidcClientSecret, IntrospectionUrl, IssuerUrl};
use ring::hmac;
use secrecy::{CloneableSecret, ExposeSecret, SecretBox, SecretString, zeroize::Zeroize};
use serde::{
    Deserialize, Deserializer,
    de::{self, SeqAccess, Visitor},
};
use serde_with::{DisplayFromStr, serde_as};
use url::Url;

use universal_inbox::{
    billing::StripePriceId, integration_connection::provider::IntegrationProviderKind,
    user::UserAuthKind,
};

use crate::{
    ExecutionContext,
    integrations::oauth2::ClientSecret,
    universal_inbox::UniversalInboxError,
    utils::crypto::{DataKeyring, KeyId, LEGACY_KEY_ID},
};

#[derive(Deserialize, Clone, Debug)]
pub struct Settings {
    pub application: ApplicationSettings,
    pub database: DatabaseSettings,
    pub redis: RedisSettings,
    pub integrations: HashMap<String, IntegrationSettings>,
    pub oauth2: Oauth2Settings,
    #[serde(default)]
    pub data_encryption: DataEncryptionSettings,
}

#[derive(Deserialize, Clone, Debug)]
pub struct ApplicationSettings {
    pub environment: String,
    pub listen_address: String,
    pub listen_port: u16,
    /// Port for the worker's health-check (`/ping`) HTTP server.
    /// Falls back to `listen_port` when unset. Set distinctly in local dev so the
    /// worker process does not collide with the API on the same host.
    pub worker_listen_port: Option<u16>,
    /// Number of HTTP worker threads of the API server. Falls back to Actix's default (one
    /// per CPU) when unset. Tests set a low value: each test starts its own server, and the
    /// first request waits for every worker to build the application.
    pub http_workers: Option<usize>,
    pub front_base_url: Url,
    pub api_path: String,
    pub static_path: Option<String>,
    pub static_dir: Option<String>,
    pub http_session: HttpSessionSettings,
    pub min_sync_notifications_interval_in_minutes: i64,
    pub min_sync_tasks_interval_in_minutes: i64,
    pub sync_backoff_base_delay_in_seconds: u64,
    pub sync_backoff_max_delay_in_seconds: u64,
    pub sync_failure_window_in_hours: i64,
    pub observability: ObservabilitySettings,
    pub security: SecuritySettings,
    pub support_href: Option<String>,
    /// Link to the instance's privacy policy. `None` by default: a self-hosted
    /// instance must not advertise universal-inbox.com's policy as its own.
    /// When set, the link is shown on the login and signup pages and in the
    /// authenticated app (Google OAuth verification requires the privacy policy
    /// to be reachable from the app interface).
    pub privacy_policy_href: Option<String>,
    /// Link to the instance's terms of service, shown next to the privacy
    /// policy. `None` by default, for the same reason.
    pub terms_href: Option<String>,
    /// Optional SMTP configuration. When absent, emails are disabled: the
    /// notification emails are skipped and the flows that cannot work without
    /// email degrade (see `mailer::DisabledMailer`).
    #[serde(default)]
    pub email: Option<EmailSettings>,
    pub show_changelog: bool,
    pub version: Option<String>,
    pub dry_run: bool,
    pub chat_support: Option<ChatSupportSettings>,
    pub mcp_session_store: McpSessionStoreSettings,
    /// Cron jobs run by the asynchronous workers. Every field has a
    /// `serde(default)` so the section can be omitted entirely from config files.
    #[serde(default)]
    pub cron: CronSettings,
    /// Audit log of notification and task changes.
    #[serde(default)]
    pub audit_log: AuditLogSettings,
    /// Realtime events pushed to the web app.
    #[serde(default)]
    pub realtime: RealtimeSettings,
    /// Optional Stripe billing configuration. When absent, no billing code runs,
    /// no billing UI is rendered, and every user has unlimited access (default for
    /// self-hosted instances). When present, billing enforcement is active.
    #[serde(default)]
    pub billing: Option<BillingSettings>,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct CronSettings {
    #[serde(default)]
    pub refresh_oauth_tokens: RefreshOAuthTokensCronSettings,
    #[serde(default)]
    pub vacuum_jobs: VacuumJobsCronSettings,
    #[serde(default)]
    pub retry_oauth_grant_revocations: RetryOAuthGrantRevocationsCronSettings,
    #[serde(default)]
    pub pause_integration_connections: PauseIntegrationConnectionsCronSettings,
    #[serde(default)]
    pub purge_audit_events: PurgeAuditEventsCronSettings,
}

#[derive(Deserialize, Clone, Debug)]
pub struct AuditLogSettings {
    /// Audit events older than this are deleted by the `purge-audit-events` cron
    #[serde(default = "default_audit_log_retention_days")]
    pub retention_days: u32,
    /// Reject notification and task writes made without an audit actor instead of recording
    /// them with an `Unknown` actor. Enabled in tests so a write path missing its actor fails.
    #[serde(default)]
    pub strict_actor: bool,
}

impl Default for AuditLogSettings {
    fn default() -> Self {
        Self {
            retention_days: default_audit_log_retention_days(),
            strict_actor: false,
        }
    }
}

fn default_audit_log_retention_days() -> u32 {
    7
}

#[derive(Deserialize, Clone, Debug)]
pub struct RealtimeSettings {
    /// When disabled (the default), no realtime event is published, the event stream answers
    /// 404 and the web app keeps polling. Enable it once the proxies in front of the API keep
    /// an idle stream open and do not buffer it.
    #[serde(default)]
    pub enabled: bool,
    /// Redis pub/sub channel the events are published on.
    #[serde(default = "default_realtime_channel")]
    pub channel: String,
    /// Interval of the heartbeats of an event stream, which also re-check its session.
    #[serde(default = "default_realtime_heartbeat_interval_in_seconds")]
    pub heartbeat_interval_in_seconds: u64,
    /// Interval at which each API pod schedules the due syncs of the users with an event
    /// stream open on it, as the web application no longer does it by polling. `0` disables
    /// it: syncs are then only scheduled by the lists polling and the MCP tools.
    #[serde(default = "default_realtime_sync_scheduling_interval_in_seconds")]
    pub sync_scheduling_interval_in_seconds: u64,
}

impl Default for RealtimeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            channel: default_realtime_channel(),
            heartbeat_interval_in_seconds: default_realtime_heartbeat_interval_in_seconds(),
            sync_scheduling_interval_in_seconds:
                default_realtime_sync_scheduling_interval_in_seconds(),
        }
    }
}

fn default_realtime_channel() -> String {
    "universal-inbox:events".to_string()
}

fn default_realtime_heartbeat_interval_in_seconds() -> u64 {
    20
}

fn default_realtime_sync_scheduling_interval_in_seconds() -> u64 {
    60
}

/// Configuration for the `purge-audit-events` cron, deleting the audit events older than
/// `application.audit_log.retention_days`. Enabled by default: the audit log would otherwise
/// grow without bound.
#[derive(Deserialize, Clone, Debug)]
pub struct PurgeAuditEventsCronSettings {
    #[serde(default = "yes")]
    pub is_enabled: bool,
    /// Cron expression with a seconds field, e.g. `0 17 * * * *`
    #[serde(default = "default_purge_audit_events_schedule")]
    pub schedule: String,
    /// TTL of the per-tick deduplication lock key in Redis
    #[serde(default = "default_purge_audit_events_lock_ttl_seconds")]
    pub lock_ttl_seconds: u64,
}

impl Default for PurgeAuditEventsCronSettings {
    fn default() -> Self {
        Self {
            is_enabled: yes(),
            schedule: default_purge_audit_events_schedule(),
            lock_ttl_seconds: default_purge_audit_events_lock_ttl_seconds(),
        }
    }
}

fn default_purge_audit_events_schedule() -> String {
    "0 17 * * * *".to_string()
}
fn default_purge_audit_events_lock_ttl_seconds() -> u64 {
    300
}

/// Configuration for the `retry-oauth-grant-revocations` cron, retrying the
/// OAuth grant revocations that failed on disconnect or account deletion.
/// Enabled by default: without it, a grant whose revocation failed once stays
/// valid at its provider forever.
#[derive(Deserialize, Clone, Debug)]
pub struct RetryOAuthGrantRevocationsCronSettings {
    #[serde(default = "yes")]
    pub is_enabled: bool,
    /// Cron expression with a seconds field, e.g. `0 */5 * * * *`
    #[serde(default = "default_retry_oauth_grant_revocations_schedule")]
    pub schedule: String,
    /// Maximum number of revocations retried per tick
    #[serde(default = "default_retry_oauth_grant_revocations_batch_size")]
    pub batch_size: usize,
    /// Delay before the second retry, doubled after each failed attempt
    #[serde(default = "default_retry_oauth_grant_revocations_base_delay_in_seconds")]
    pub base_delay_in_seconds: u64,
    #[serde(default = "default_retry_oauth_grant_revocations_max_delay_in_seconds")]
    pub max_delay_in_seconds: u64,
    /// Abandon a revocation after this many failed attempts
    #[serde(default = "default_retry_oauth_grant_revocations_max_attempts")]
    pub max_attempts: u32,
    /// TTL of the per-tick deduplication lock key in Redis
    #[serde(default = "default_retry_oauth_grant_revocations_lock_ttl_seconds")]
    pub lock_ttl_seconds: u64,
}

impl Default for RetryOAuthGrantRevocationsCronSettings {
    fn default() -> Self {
        Self {
            is_enabled: yes(),
            schedule: default_retry_oauth_grant_revocations_schedule(),
            batch_size: default_retry_oauth_grant_revocations_batch_size(),
            base_delay_in_seconds: default_retry_oauth_grant_revocations_base_delay_in_seconds(),
            max_delay_in_seconds: default_retry_oauth_grant_revocations_max_delay_in_seconds(),
            max_attempts: default_retry_oauth_grant_revocations_max_attempts(),
            lock_ttl_seconds: default_retry_oauth_grant_revocations_lock_ttl_seconds(),
        }
    }
}

fn default_retry_oauth_grant_revocations_schedule() -> String {
    "0 */5 * * * *".to_string()
}
fn default_retry_oauth_grant_revocations_batch_size() -> usize {
    100
}
fn default_retry_oauth_grant_revocations_base_delay_in_seconds() -> u64 {
    300
}
fn default_retry_oauth_grant_revocations_max_delay_in_seconds() -> u64 {
    86_400
}
fn default_retry_oauth_grant_revocations_max_attempts() -> u32 {
    20
}
fn default_retry_oauth_grant_revocations_lock_ttl_seconds() -> u64 {
    60
}

#[derive(Deserialize, Clone, Debug)]
pub struct RefreshOAuthTokensCronSettings {
    #[serde(default = "yes")]
    pub is_enabled: bool,
    /// Cron expression with a seconds field, e.g. `0 */5 * * * *`
    #[serde(default = "default_refresh_oauth_tokens_schedule")]
    pub schedule: String,
    /// Refresh OAuth tokens expiring within the next N minutes
    #[serde(default = "default_refresh_oauth_tokens_minutes_before_expiry")]
    pub minutes_before_expiry: i64,
    /// TTL of the per-tick deduplication lock key in Redis
    #[serde(default = "default_refresh_oauth_tokens_lock_ttl_seconds")]
    pub lock_ttl_seconds: u64,
}

impl Default for RefreshOAuthTokensCronSettings {
    fn default() -> Self {
        Self {
            is_enabled: yes(),
            schedule: default_refresh_oauth_tokens_schedule(),
            minutes_before_expiry: default_refresh_oauth_tokens_minutes_before_expiry(),
            lock_ttl_seconds: default_refresh_oauth_tokens_lock_ttl_seconds(),
        }
    }
}

fn default_refresh_oauth_tokens_schedule() -> String {
    "0 */5 * * * *".to_string()
}
fn default_refresh_oauth_tokens_minutes_before_expiry() -> i64 {
    10
}
fn default_refresh_oauth_tokens_lock_ttl_seconds() -> u64 {
    60
}

/// Configuration for the `pause-integration-connections` cron.
///
/// A provider keeps a grant valid as long as its token is (Slack keeps sending
/// events for it), and the refresh-oauth-tokens cron keeps rotated tokens
/// valid forever. This cron revokes the grant, and pauses the connection, of
/// every OAuth provider connection of users inactive for longer than
/// `inactivity_threshold_days`, and of those `Failing` for longer than
/// `failing_threshold_days`. Inactive users are warned by email
/// `inactivity_warning_days` beforehand, and users are emailed once their
/// connections are paused: one email per user, listing all their connections.
/// Disabled by default: it revokes grants at the providers. On an instance
/// with existing users, run `integration-connection pause-without-email`
/// before enabling it, so that their connections are paused without email.
#[derive(Deserialize, Clone, Debug)]
pub struct PauseIntegrationConnectionsCronSettings {
    #[serde(default)]
    pub is_enabled: bool,
    /// Cron expression with a seconds field, e.g. `0 0 3 * * *`
    #[serde(default = "default_pause_integration_connections_schedule")]
    pub schedule: String,
    /// Pause the OAuth connections of users inactive for longer than this
    #[serde(default = "default_pause_integration_connections_inactivity_threshold_days")]
    pub inactivity_threshold_days: i64,
    /// Warn inactive users by email this many days before pausing their OAuth
    /// connections. A connection is never paused for inactivity less than this
    /// many days after its warning. 0 disables the warning.
    #[serde(default = "default_pause_integration_connections_inactivity_warning_days")]
    pub inactivity_warning_days: i64,
    /// Pause the OAuth connections `Failing` for longer than this
    #[serde(default = "default_pause_integration_connections_failing_threshold_days")]
    pub failing_threshold_days: i64,
    /// TTL of the per-tick deduplication lock key in Redis
    #[serde(default = "default_pause_integration_connections_lock_ttl_seconds")]
    pub lock_ttl_seconds: u64,
}

impl Default for PauseIntegrationConnectionsCronSettings {
    fn default() -> Self {
        Self {
            is_enabled: false,
            schedule: default_pause_integration_connections_schedule(),
            inactivity_threshold_days:
                default_pause_integration_connections_inactivity_threshold_days(),
            inactivity_warning_days: default_pause_integration_connections_inactivity_warning_days(
            ),
            failing_threshold_days: default_pause_integration_connections_failing_threshold_days(),
            lock_ttl_seconds: default_pause_integration_connections_lock_ttl_seconds(),
        }
    }
}

fn default_pause_integration_connections_schedule() -> String {
    "0 0 3 * * *".to_string()
}
fn default_pause_integration_connections_inactivity_threshold_days() -> i64 {
    90
}
pub(crate) fn default_pause_integration_connections_inactivity_warning_days() -> i64 {
    7
}
fn default_pause_integration_connections_failing_threshold_days() -> i64 {
    30
}
fn default_pause_integration_connections_lock_ttl_seconds() -> u64 {
    300
}

/// Configuration for the `vacuum-jobs` cron, purging completed jobs from the
/// Redis job queue.
///
/// apalis-redis never frees the `data` hash entry of a completed job, so the
/// queue grows without bound until Redis hits its `maxmemory` cap. Unlike the
/// other crons, this one is enabled by default: it is storage maintenance that
/// every deployment needs, and relying on an explicit opt-in is what caused the
/// 2026-08-12 outage.
#[derive(Deserialize, Clone, Debug)]
pub struct VacuumJobsCronSettings {
    #[serde(default = "yes")]
    pub is_enabled: bool,
    /// Cron expression with a seconds field, e.g. `0 */10 * * * *`
    #[serde(default = "default_vacuum_jobs_schedule")]
    pub schedule: String,
    /// Keep completed jobs younger than this; purge the rest
    #[serde(default = "default_vacuum_jobs_retention_hours")]
    pub retention_hours: i64,
    /// Maximum number of jobs purged per Redis round trip
    #[serde(default = "default_vacuum_jobs_batch_size")]
    pub batch_size: usize,
    /// Maximum number of batches per tick, so a tick cannot run unbounded
    #[serde(default = "default_vacuum_jobs_max_batches_per_tick")]
    pub max_batches_per_tick: usize,
    /// TTL of the per-tick deduplication lock key in Redis
    #[serde(default = "default_vacuum_jobs_lock_ttl_seconds")]
    pub lock_ttl_seconds: u64,
}

impl Default for VacuumJobsCronSettings {
    fn default() -> Self {
        Self {
            is_enabled: yes(),
            schedule: default_vacuum_jobs_schedule(),
            retention_hours: default_vacuum_jobs_retention_hours(),
            batch_size: default_vacuum_jobs_batch_size(),
            max_batches_per_tick: default_vacuum_jobs_max_batches_per_tick(),
            lock_ttl_seconds: default_vacuum_jobs_lock_ttl_seconds(),
        }
    }
}

fn default_vacuum_jobs_schedule() -> String {
    "0 */10 * * * *".to_string()
}
fn default_vacuum_jobs_retention_hours() -> i64 {
    6
}
fn default_vacuum_jobs_batch_size() -> usize {
    1000
}
fn default_vacuum_jobs_max_batches_per_tick() -> usize {
    200
}
fn default_vacuum_jobs_lock_ttl_seconds() -> u64 {
    300
}

/// Configuration for the Redis-backed MCP session store.
///
/// The store persists each session's `initialize` parameters so that any pod
/// behind the load balancer can transparently restore a session that was
/// initialised on a different pod. It is always wired up — only the TTL is
/// configurable.
#[derive(Deserialize, Clone, Debug)]
pub struct McpSessionStoreSettings {
    /// TTL applied to persisted session state. Should comfortably exceed
    /// expected client idle time.
    pub ttl_seconds: u64,
}

/// Deserialize a list of strings from either a TOML array (`["a", "b"]`)
/// or a comma-separated environment variable (`"a,b"`).
///
/// Required because env vars are loaded without `try_parsing`, so the config
/// crate's built-in `list_separator` no longer applies. `try_parsing` was
/// dropped because it eagerly parses every env value as f64/i64/bool, which
/// destroys precision for numeric-looking strings (e.g. OAuth client IDs).
fn deserialize_string_list<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    struct StringListVisitor;

    impl<'de> Visitor<'de> for StringListVisitor {
        type Value = Vec<String>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a sequence of strings or a comma-separated string")
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(v.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect())
        }

        fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
            self.visit_str(&v)
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(item) = seq.next_element::<String>()? {
                out.push(item);
            }
            Ok(out)
        }
    }

    deserializer.deserialize_any(StringListVisitor)
}

#[derive(Deserialize, Clone, Debug)]
pub struct SecuritySettings {
    #[serde(deserialize_with = "deserialize_string_list")]
    pub csp_extra_connect_src: Vec<String>,
    /// Extra origins allowed to access the MCP endpoint (e.g. MCP inspector URL).
    /// The server's own origin is always allowed.
    #[serde(default)]
    pub mcp_extra_allowed_origins: Vec<String>,
    /// Extra `Host` header values accepted by the MCP endpoint (e.g. an alias
    /// domain). The host of `front_base_url` and loopback hosts are always
    /// allowed; any other host is rejected with 403 (DNS-rebinding protection).
    #[serde(default)]
    pub mcp_extra_allowed_hosts: Vec<String>,
    pub authentication: Vec<AuthenticationSettings>,
    /// Map of email domains to rejection messages.
    /// If a user tries to register/authenticate with an email from a blacklisted domain,
    /// access will be rejected with the corresponding message.
    #[serde(default)]
    pub email_domain_blacklist: HashMap<String, String>,
    /// How long an email-verification link stays valid after it was sent.
    /// Older links are rejected and the user must request a new email.
    #[serde(default = "default_email_verification_token_validity_in_hours")]
    pub email_verification_token_validity_in_hours: u32,
    /// Number of reverse proxies in front of the API that append the client
    /// address to `X-Forwarded-For`. Rate limits are keyed on the client IP
    /// taken that many entries from the right of that header (entries further
    /// left are client-supplied and ignored); `0` ignores forwarding headers
    /// and keys on the TCP peer address. The `Forwarded` header is never
    /// trusted.
    #[serde(default = "default_trusted_proxy_hops")]
    pub trusted_proxy_hops: usize,
    /// How long after logging in (or re-authenticating) a session may run
    /// sensitive account operations: email change, adding or removing a
    /// login method, creating an API token. Past it, the user must confirm
    /// their identity again (ASVS 3.7.1).
    #[serde(default = "default_reauthentication_window_in_seconds")]
    pub reauthentication_window_in_seconds: u32,
}

fn default_email_verification_token_validity_in_hours() -> u32 {
    24
}

fn default_reauthentication_window_in_seconds() -> u32 {
    15 * 60
}

pub const DEFAULT_TRUSTED_PROXY_HOPS: usize = 1;

fn default_trusted_proxy_hops() -> usize {
    DEFAULT_TRUSTED_PROXY_HOPS
}

#[derive(Deserialize, Clone, Debug)]
pub struct ObservabilitySettings {
    pub tracing: Option<TracingSettings>,
    pub logging: LoggingSettings,
    /// Sentry error reporting, disabled (no client, no network) when absent.
    pub sentry: Option<SentrySettings>,
}

fn yes() -> bool {
    true
}

/// Sentry error reporting: `ERROR` events and panics are reported, `WARN`
/// events become breadcrumbs. No performance traces: they would duplicate the
/// OTLP ones and ship span attributes to a second vendor.
#[derive(Deserialize, Clone, Debug)]
pub struct SentrySettings {
    /// Never committed: set it in `api/config/local.toml` or through
    /// `UNIVERSAL_INBOX__APPLICATION__OBSERVABILITY__SENTRY__DSN`.
    pub dsn: SecretString,
    /// Defaults to `application.environment`.
    pub environment: Option<String>,
    /// Share of error events sent, from `0.0` to `1.0`. The Sentry SDK panics
    /// at startup on a value outside that range.
    #[serde(default = "default_sentry_sample_rate")]
    pub sample_rate: f32,
    /// Let the Sentry SDK attach personal data (eg. the client IP) to events.
    #[serde(default)]
    pub send_default_pii: bool,
}

fn default_sentry_sample_rate() -> f32 {
    1.0
}

#[derive(Deserialize, Clone, Debug)]
pub struct TracingSettings {
    pub otlp_exporter_protocol: OtlpExporterProtocol,
    pub otlp_exporter_endpoint: Url,
    pub otlp_exporter_headers: HashMap<String, String>,
    #[serde(default = "yes")]
    pub is_stdout_logging_enabled: bool,
    /// `EnvFilter` directive for spans and span events exported over OTLP.
    /// Independent from `logging.log_directive`, which only drives stdout.
    #[serde(default = "default_otel_trace_directive")]
    pub otel_trace_directive: String,
    /// `EnvFilter` directive for events exported as OTLP logs. Kept above the
    /// trace directive: an event that passes both is exported twice.
    #[serde(default = "default_otel_log_directive")]
    pub otel_log_directive: String,
    /// Export metrics over OTLP. Disable it for backends without an OTLP
    /// metrics intake (eg. Sentry), whose endpoint would reject every export.
    #[serde(default = "yes")]
    pub is_metrics_export_enabled: bool,
}

fn default_otel_trace_directive() -> String {
    "info".to_string()
}

fn default_otel_log_directive() -> String {
    "warn".to_string()
}

#[derive(Deserialize, Clone, Debug, PartialEq, Copy)]
pub enum OtlpExporterProtocol {
    Http,
    Grpc,
}

#[derive(Deserialize, Clone, Debug)]
pub struct LoggingSettings {
    pub log_directive: String,
    pub dependencies_log_level: String,
    #[serde(default)]
    pub format: LogFormat,
}

/// Format of the logs written to stdout.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub enum LogFormat {
    /// Multi-line, colored output for humans.
    #[default]
    Pretty,
    /// One JSON object per line, without ANSI colors, for log collectors.
    Json,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(tag = "type")]
pub enum AuthenticationSettings {
    OpenIDConnect(Box<OpenIDConnectSettings>),
    Local(LocalAuthenticationSettings),
    Passkey,
}

#[derive(Deserialize, Clone, Debug)]
pub struct OpenIDConnectSettings {
    pub oidc_issuer_url: IssuerUrl,
    pub oidc_api_client_id: ClientId,
    pub oidc_api_client_secret: OidcClientSecret,
    pub user_profile_url: Url,
    pub oidc_flow_settings: OIDCFlowSettings,
}

#[serde_as]
#[derive(Deserialize, Clone, Debug)]
pub struct LocalAuthenticationSettings {
    #[serde_as(as = "DisplayFromStr")]
    pub argon2_algorithm: argon2::Algorithm,
    #[serde(deserialize_with = "from_u32")]
    pub argon2_version: argon2::Version,
    pub argon2_memory_size: u32,
    pub argon2_iterations: u32,
    pub argon2_parallelism: u32,
    /// Number of consecutive failed password attempts (per account / email)
    /// tolerated before the account is temporarily locked. Defaults are used
    /// when omitted from config so existing deployments keep working.
    pub max_login_attempts: u32,
    /// Sliding window, in seconds, over which failed attempts are counted. The
    /// Redis counter key expires after this window (or the active lockout,
    /// whichever is longer), so attempts naturally decay.
    pub login_attempt_window_seconds: u64,
    /// Base lockout duration, in seconds, applied the first time the attempt
    /// threshold is crossed. Each additional failure doubles it (exponential
    /// backoff) up to `login_lockout_max_seconds`.
    pub login_lockout_base_seconds: u64,
    /// Cap, in seconds, on the exponential-backoff lockout duration.
    pub login_lockout_max_seconds: u64,
    /// Number of login requests (successful or not) accepted per account
    /// (email) within `login_request_window_seconds`, whatever the client IP.
    #[serde(default = "default_max_login_requests_per_account")]
    pub max_login_requests_per_account: u32,
    /// Fixed window, in seconds, over which login requests are counted.
    #[serde(default = "default_login_request_window_seconds")]
    pub login_request_window_seconds: u64,
    /// Number of registration and password-reset requests (each may send an
    /// email) accepted per email address within `account_email_window_seconds`,
    /// whatever the client IP, so rotating IPs cannot email-bomb one victim.
    #[serde(default = "default_max_account_emails_per_address")]
    pub max_account_emails_per_address: u32,
    /// Fixed window, in seconds, over which those requests are counted.
    #[serde(default = "default_account_email_window_seconds")]
    pub account_email_window_seconds: u64,
}

fn default_max_login_requests_per_account() -> u32 {
    20
}

fn default_login_request_window_seconds() -> u64 {
    60
}

fn default_max_account_emails_per_address() -> u32 {
    5
}

fn default_account_email_window_seconds() -> u64 {
    3600
}

fn from_u32<'de, D>(deserializer: D) -> Result<argon2::Version, D::Error>
where
    D: Deserializer<'de>,
{
    let value: u32 = Deserialize::deserialize(deserializer)?;
    value.try_into().map_err(serde::de::Error::custom)
}

#[derive(Deserialize, Clone, Debug)]
#[serde(tag = "type")]
pub enum OIDCFlowSettings {
    AuthorizationCodePKCEFlow(OIDCAuthorizationCodePKCEFlowSettings),
    GoogleAuthorizationCodeFlow,
}

#[derive(Deserialize, Clone, Debug)]
pub struct OIDCAuthorizationCodePKCEFlowSettings {
    // Introspection URL is only required for the Authorization code PKCE flow as
    // the API server must validate (ie. has not be revoked) the access token sent by the front.
    pub introspection_url: IntrospectionUrl,
    pub front_client_id: ClientId,
}

#[derive(Deserialize, Clone, Debug)]
pub struct HttpSessionSettings {
    pub secret_key: String,
    pub jwt_secret_key: String,
    pub jwt_public_key: String,
    pub jwt_token_expiration_in_days: i64,
    pub max_age_days: i64,
}

/// Signing keys committed to this repository (`api/config/dev.toml`,
/// `api/config/test.toml`, and the historical `docker/universal-inbox.env`
/// defaults). Anyone can read them, so they are only acceptable in the `dev`
/// and `test` environments.
const COMMITTED_SIGNING_KEYS: &[&str] = &[
    // cookie signing key: dev.toml / test.toml
    "1234567890ABCDEF1234567890ABCDEF1234567890ABCDEF1234567890ABCDEF",
    // cookie signing key: docker/universal-inbox.env (until this change)
    "nu8d0s1AH1Sf06KkIrDVuQR4VFKvhNsPugfK/2xPKZ2CdFPFeaeu3ZE7zSAAmLwJi34ObKQhBpOh21QSX2rgmg==",
    // JWT private key: dev.toml and docker/universal-inbox.env
    "MFECAQEwBQYDK2VwBCIEIEjXs1FUT0f7vB/A0R4Sq8iK/PUv3qlVtbgTkOrCyzL7gSEASdnznKQYGbMZytQAlOQ0WEYvk8AWsb0KzEbYQp99nhA=",
    // JWT private key: test.toml
    "MFECAQEwBQYDK2VwBCIEIJre1+y6O3ENLgP53GgxG5OYptX2FsnxnKTfepdW2U9JgSEAX3oq4VhLrIerpUyWqHG8GjBqUTB5RC07Pf0XaacoEAA=",
];

/// Environments allowed to run with the committed development keys.
const ENVIRONMENTS_ALLOWING_COMMITTED_KEYS: &[&str] = &["dev", "test"];

impl HttpSessionSettings {
    /// Refuse signing keys that are empty or were committed to the
    /// repository, outside the `dev` / `test` environments. A server signing
    /// session cookies or JWTs with a public key lets anyone forge a session
    /// for any user.
    pub fn check_signing_keys(&self, environment: &str) -> Result<(), String> {
        for (name, value) in [
            ("application.http_session.secret_key", &self.secret_key),
            (
                "application.http_session.jwt_secret_key",
                &self.jwt_secret_key,
            ),
        ] {
            if value.trim().is_empty() {
                return Err(format!(
                    "`{name}` is empty. Generate one (see docker/universal-inbox.env for the \
                     commands) before booting."
                ));
            }
            if COMMITTED_SIGNING_KEYS.contains(&value.as_str())
                && !ENVIRONMENTS_ALLOWING_COMMITTED_KEYS.contains(&environment)
            {
                return Err(format!(
                    "`{name}` is a development key committed to the Universal Inbox repository \
                     and cannot be used in the `{environment}` environment. Generate your own \
                     (`openssl rand -base64 64` for secret_key, `universal-inbox-api \
                     generate-jwt-key-pair` for the JWT keys)."
                ));
            }
        }
        Ok(())
    }
}

/// Encryption and blind index keys committed to this repository
/// (`api/config/test.toml`, `api/config/dev.toml`). Tokens encrypted with them can be decrypted by
/// anyone, so they are only acceptable in the `dev` and `test` environments.
const COMMITTED_TOKEN_ENCRYPTION_KEYS: &[&str] = &[
    "7c996b56d9fef258ada8da44ad983733dbb0ac8edb4e3bb58b2f2290ff675a9b",
    "3f1c2a9e8b7d6c5f4e3d2c1b0a99887766554433221100ffeeddccbbaa998877",
    "9a8b7c6d5e4f30211203f4e5d6c7b8a99a8b7c6d5e4f30211203f4e5d6c7b8a9",
];

/// Placeholder passwords shipped in `api/config/default.toml` for the database
/// and SMTP server. Only acceptable in the `dev` and `test` environments.
const DEFAULT_PASSWORDS: &[&str] = &["password"];

/// Refuse a secret `value` found in `committed` outside the `dev` / `test`
/// environments. The error names the setting but never echoes the value.
fn refuse_committed_value(
    name: &str,
    value: &str,
    committed: &[&str],
    environment: &str,
    remedy: &str,
) -> Result<(), String> {
    if committed.contains(&value) && !ENVIRONMENTS_ALLOWING_COMMITTED_KEYS.contains(&environment) {
        return Err(format!(
            "`{name}` is a value committed to the Universal Inbox repository and cannot be \
             used in the `{environment}` environment. {remedy}"
        ));
    }
    Ok(())
}

fn default_lock_timeout_in_milliseconds() -> u64 {
    3_000
}

fn default_statement_timeout_in_milliseconds() -> u64 {
    60_000
}

fn default_acquire_timeout_in_seconds() -> u64 {
    5
}

/// TLS mode enforced on database connections when `use_tls` is true.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum DatabaseTlsMode {
    /// Encrypt the connection, fail if the server refuses TLS. The certificate is not verified.
    Require,
    /// Like `Require`, and verify the server certificate chain against the trusted root(s).
    VerifyCa,
    /// Like `VerifyCa`, and verify the server certificate matches the `host`.
    VerifyFull,
}

impl DatabaseTlsMode {
    fn ssl_mode(self) -> sqlx::postgres::PgSslMode {
        match self {
            DatabaseTlsMode::Require => sqlx::postgres::PgSslMode::Require,
            DatabaseTlsMode::VerifyCa => sqlx::postgres::PgSslMode::VerifyCa,
            DatabaseTlsMode::VerifyFull => sqlx::postgres::PgSslMode::VerifyFull,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            DatabaseTlsMode::Require => "require",
            DatabaseTlsMode::VerifyCa => "verify-ca",
            DatabaseTlsMode::VerifyFull => "verify-full",
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct DatabaseSettings {
    pub username: String,
    pub password: String,
    pub port: u16,
    pub host: String,
    pub database_name: String,
    /// Enforce TLS on database connections: the connection fails if the server refuses TLS.
    /// When `false`, sqlx falls back to its default (`prefer`), which silently downgrades to
    /// plaintext if the server (or a man-in-the-middle) refuses TLS.
    pub use_tls: bool,
    /// TLS mode used when `use_tls` is true. Defaults to `verify-full`.
    #[serde(default)]
    pub tls_mode: Option<DatabaseTlsMode>,
    /// PEM root certificate used to verify the server with `verify-ca` / `verify-full`.
    /// Defaults to the system trust store.
    #[serde(default)]
    pub tls_root_cert_path: Option<PathBuf>,
    pub max_connections: u32,
    /// Max time to wait to acquire a row/table lock before giving up (SQLSTATE 55P03) rather
    /// than hanging. Kept short: legitimate single-row contention resolves in milliseconds.
    #[serde(default = "default_lock_timeout_in_milliseconds")]
    pub lock_timeout_in_milliseconds: u64,
    /// Max time a single statement may run before Postgres cancels it (SQLSTATE 57014).
    /// Bounds a stuck/slow query instead of letting it hold locks and a pool connection
    /// indefinitely.
    #[serde(default = "default_statement_timeout_in_milliseconds")]
    pub statement_timeout_in_milliseconds: u64,
    /// Max time to wait for a connection from the pool before failing fast instead of
    /// hanging when the pool is exhausted.
    #[serde(default = "default_acquire_timeout_in_seconds")]
    pub acquire_timeout_in_seconds: u64,
}

#[derive(Deserialize, Clone, Debug)]
pub struct RedisSettings {
    pub port: u16,
    pub host: String,
    pub user: Option<String>,
    pub password: Option<String>,
    pub use_tls: bool,
    /// Per-command response timeout for the shared Redis connection manager.
    /// `None` keeps the redis-rs default (500ms). Tests raise it: hundreds of
    /// test processes share one local Redis and a single command can stall
    /// past 500ms under full-suite load.
    #[serde(default)]
    pub response_timeout_in_milliseconds: Option<u64>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Oauth2Settings {
    /// Hex-encoded 32-byte AES-256 key for encrypting OAuth tokens at rest.
    pub token_encryption_key: String,
    /// Tunables for the Client ID Metadata Discovery (CIMD) document fetcher.
    /// Defaults match draft-ietf-oauth-client-id-metadata-document recommendations.
    #[serde(default)]
    pub cimd: CimdSettings,
}

/// Keys encrypting sensitive columns at rest (see `doc/src/config/data_encryption.md`).
#[derive(Deserialize, Clone, Default)]
pub struct DataEncryptionSettings {
    /// Id of the key encrypting new values. Defaults to 1.
    #[serde(default)]
    pub active_key_id: Option<KeyId>,
    /// Hex-encoded 32-byte AES-256 keys indexed by key id
    /// (`UNIVERSAL_INBOX__DATA_ENCRYPTION__KEYS__<id>`). When empty, key 1 is
    /// `oauth2.token_encryption_key`, the key OAuth tokens were encrypted with
    /// before the keyring existed. Empty values are ignored.
    #[serde(default)]
    pub keys: HashMap<String, String>,
    /// Hex-encoded 32-byte key of the blind indexes used to look encrypted email addresses
    /// up (`UNIVERSAL_INBOX__DATA_ENCRYPTION__BLIND_INDEX_KEY`). Required.
    #[serde(default)]
    pub blind_index_key: Option<String>,
}

impl fmt::Debug for DataEncryptionSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DataEncryptionSettings")
            .field("active_key_id", &self.active_key_id)
            .field("keys", &self.keys.keys().collect::<Vec<_>>())
            .field(
                "blind_index_key",
                &self.blind_index_key.as_ref().map(|_| "[redacted]"),
            )
            .finish()
    }
}

/// Knobs for the CIMD HTTP fetcher (timeout / body cap / cache TTL bounds).
/// Every field has a `serde(default)` so the section can be omitted entirely
/// from config files and the defaults will apply.
#[derive(Deserialize, Clone, Debug)]
pub struct CimdSettings {
    /// Total request timeout (request + body) in seconds.
    #[serde(default = "default_cimd_timeout_secs")]
    pub timeout_secs: u64,
    /// Maximum CIMD response body size; larger payloads are rejected.
    #[serde(default = "default_cimd_max_body_bytes")]
    pub max_body_bytes: usize,
    /// Lower bound on cache TTL (clamps small `max-age` directives).
    #[serde(default = "default_cimd_min_ttl_secs")]
    pub min_ttl_secs: u64,
    /// Upper bound on cache TTL.
    #[serde(default = "default_cimd_max_ttl_secs")]
    pub max_ttl_secs: u64,
    /// TTL used when the response carries no `Cache-Control: max-age`.
    #[serde(default = "default_cimd_default_ttl_secs")]
    pub default_ttl_secs: u64,
    /// Tests only, not deserialized, loopback only: fetch from it over plain HTTP, unresolved.
    #[serde(skip)]
    pub unguarded_fetch_address: Option<std::net::SocketAddr>,
}

impl CimdSettings {
    pub fn unguarded_address(&self) -> Option<std::net::SocketAddr> {
        self.unguarded_fetch_address
            .filter(|addr| addr.ip().is_loopback())
    }
}

impl Default for CimdSettings {
    fn default() -> Self {
        Self {
            timeout_secs: default_cimd_timeout_secs(),
            max_body_bytes: default_cimd_max_body_bytes(),
            min_ttl_secs: default_cimd_min_ttl_secs(),
            max_ttl_secs: default_cimd_max_ttl_secs(),
            default_ttl_secs: default_cimd_default_ttl_secs(),
            unguarded_fetch_address: None,
        }
    }
}

fn default_cimd_timeout_secs() -> u64 {
    5
}
fn default_cimd_max_body_bytes() -> usize {
    5 * 1024
}
fn default_cimd_min_ttl_secs() -> u64 {
    60
}
fn default_cimd_max_ttl_secs() -> u64 {
    86_400
}
fn default_cimd_default_ttl_secs() -> u64 {
    3_600
}

#[derive(Debug, Clone)]
pub struct WebhookSigningSecret(pub String);

impl Zeroize for WebhookSigningSecret {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl CloneableSecret for WebhookSigningSecret {}

impl<'de> serde::Deserialize<'de> for WebhookSigningSecret {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Ok(WebhookSigningSecret(s))
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct IntegrationSettings {
    pub name: String,
    pub kind: IntegrationProviderKind,
    pub required_oauth_scopes: Vec<String>,
    pub use_as_oauth_user_scopes: Option<bool>,
    pub page_size: Option<usize>,
    pub warning_message: Option<String>,
    #[serde(default = "yes")]
    pub is_enabled: bool,
    pub api_max_retry_duration_http_seconds: Option<u64>,
    pub api_max_retry_duration_worker_seconds: Option<u64>,
    pub oauth_client_id: String,
    pub oauth_client_secret: ClientSecret,
    #[serde(default)]
    pub signing_secret: Option<SecretBox<WebhookSigningSecret>>,
    /// Override of the provider's OAuth grant revocation endpoint (used on
    /// disconnect and account deletion). Leave unset to use the provider's
    /// default endpoint; tests point it at a mock server.
    #[serde(default)]
    pub oauth_revocation_url: Option<Url>,
    /// Override of the provider's OAuth token endpoint. Leave unset to use the
    /// provider's default endpoint; tests point it at a mock server.
    #[serde(default)]
    pub oauth_token_url: Option<Url>,
}

#[derive(Debug, Clone)]
pub struct SmtpPassword(pub String);

impl Zeroize for SmtpPassword {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl CloneableSecret for SmtpPassword {}

impl<'de> serde::Deserialize<'de> for SmtpPassword {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Ok(SmtpPassword(s))
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct EmailSettings {
    pub smtp_server: String,
    #[serde(default = "default_smtp_port")]
    pub smtp_port: u16,
    pub smtp_username: String,
    pub smtp_password: SecretBox<SmtpPassword>,
    pub from_header: String,
    pub reply_to_header: String,
}

#[derive(Deserialize, Clone, Debug)]
pub struct ChatSupportSettings {
    pub website_id: String,
    pub identity_verification_secret_key: String,
}

/// Stripe publishable key (e.g. `pk_live_…` / `pk_test_…`). Non-secret: it is
/// surfaced to the browser so the web UI can identify the right Stripe account.
/// A newtype (not a bare `String`) so it can't be mixed up with other config
/// strings, mirroring [`StripePriceId`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct StripePublishableKey(pub String);

/// Stripe API secret key (e.g. `sk_live_…` / `sk_test_…`). Used to authenticate
/// outbound calls to the Stripe REST API.
#[derive(Debug, Clone)]
pub struct StripeApiKey(pub String);

impl Zeroize for StripeApiKey {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl CloneableSecret for StripeApiKey {}

impl<'de> serde::Deserialize<'de> for StripeApiKey {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Ok(StripeApiKey(s))
    }
}

/// Webhook signing secret (e.g. `whsec_…`) used to verify the signature on
/// inbound Stripe webhook deliveries.
#[derive(Debug, Clone)]
pub struct StripeWebhookSecret(pub String);

impl Zeroize for StripeWebhookSecret {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl CloneableSecret for StripeWebhookSecret {}

impl<'de> serde::Deserialize<'de> for StripeWebhookSecret {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Ok(StripeWebhookSecret(s))
    }
}

/// Stripe-backed subscription billing configuration. Setting this block enables
/// the billing subsystem on a public instance. Self-hosters keep this block
/// absent to run Universal Inbox without ever touching Stripe.
#[derive(Deserialize, Clone, Debug)]
pub struct BillingSettings {
    /// Stripe secret API key (`sk_live_…` or `sk_test_…`).
    pub stripe_secret_key: SecretBox<StripeApiKey>,
    /// Stripe publishable key (`pk_live_…` / `pk_test_…`). Surfaced to the
    /// browser so the web UI can identify the right Stripe account.
    pub stripe_publishable_key: StripePublishableKey,
    /// Signing secret used to verify inbound Stripe webhooks
    /// (`whsec_…`). Retrieved from the Stripe Dashboard → Webhooks endpoint.
    pub stripe_webhook_signing_secret: SecretBox<StripeWebhookSecret>,
    /// Recurring Stripe Price ID bound to the Paid plan (`price_…`).
    pub stripe_price_id: StripePriceId,
    /// Free-plan caps + grace period.
    #[serde(default)]
    pub free_plan: FreePlanSettings,
}

/// Configurable limits applied to users on the Free plan. Values double as the
/// rollout policy for users discovered to be over the limit at billing
/// activation.
#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct FreePlanSettings {
    /// Maximum number of validated integration connections a Free user can keep.
    #[serde(default = "free_plan_default_max_integration_connections")]
    pub max_integration_connections: u32,
    /// Maximum number of active contexts Universal Inbox owns that a Free user can keep.
    /// Contexts mirrored from a task manager don't count.
    #[serde(default = "free_plan_default_max_active_contexts")]
    pub max_active_contexts: u32,
    /// Minimum interval between notification syncs for a Free user, in minutes.
    /// The effective interval is `max(application.min_sync_notifications_interval_in_minutes, this)`.
    #[serde(default = "free_plan_default_sync_interval_in_minutes")]
    pub notification_sync_interval_in_minutes: i64,
    /// Minimum interval between task syncs for a Free user, in minutes.
    /// The effective interval is `max(application.min_sync_tasks_interval_in_minutes, this)`.
    #[serde(default = "free_plan_default_sync_interval_in_minutes")]
    pub task_sync_interval_in_minutes: i64,
    /// Grace window (in days) granted to users discovered to be over
    /// `max_integration_connections` at rollout / downgrade. After this window
    /// expires, excess integration connections are auto-paused.
    #[serde(default = "free_plan_default_rollout_grace_days")]
    pub rollout_grace_days: u32,
}

impl Default for FreePlanSettings {
    fn default() -> Self {
        Self {
            max_integration_connections: free_plan_default_max_integration_connections(),
            max_active_contexts: free_plan_default_max_active_contexts(),
            notification_sync_interval_in_minutes: free_plan_default_sync_interval_in_minutes(),
            task_sync_interval_in_minutes: free_plan_default_sync_interval_in_minutes(),
            rollout_grace_days: free_plan_default_rollout_grace_days(),
        }
    }
}

fn free_plan_default_max_integration_connections() -> u32 {
    2
}

fn free_plan_default_max_active_contexts() -> u32 {
    2
}

fn free_plan_default_sync_interval_in_minutes() -> i64 {
    1440
}

fn free_plan_default_rollout_grace_days() -> u32 {
    30
}

impl ChatSupportSettings {
    pub fn sign_email(&self, email: &str) -> String {
        let key = hmac::Key::new(
            hmac::HMAC_SHA256,
            self.identity_verification_secret_key.as_bytes(),
        );
        let signature = hmac::sign(&key, email.as_bytes());
        hex::encode(signature.as_ref())
    }
}

fn default_smtp_port() -> u16 {
    465
}

impl EmailSettings {
    pub fn connection_string(&self) -> String {
        format!(
            "smtp://{}:{}@{}:{}",
            self.smtp_username,
            self.smtp_password.expose_secret().0,
            self.smtp_server,
            self.smtp_port,
        )
    }

    pub fn safe_connection_string(&self) -> String {
        self.connection_string()
            .replace(&self.smtp_password.expose_secret().0, "********")
    }
}

impl DatabaseSettings {
    /// TLS mode to enforce, `None` when `use_tls` is false (sqlx default applies).
    fn effective_tls_mode(&self) -> Option<DatabaseTlsMode> {
        self.use_tls
            .then(|| self.tls_mode.unwrap_or(DatabaseTlsMode::VerifyFull))
    }

    /// Reject TLS settings that would be silently ignored, which would downgrade the connection
    /// security the operator asked for.
    pub fn validate(&self) -> Result<(), String> {
        if !self.use_tls {
            if self.tls_mode.is_some() || self.tls_root_cert_path.is_some() {
                return Err(
                    "`database.tls_mode` and `database.tls_root_cert_path` require \
                     `database.use_tls = true`"
                        .to_string(),
                );
            }
            return Ok(());
        }
        if self.tls_root_cert_path.is_some()
            && self.effective_tls_mode() == Some(DatabaseTlsMode::Require)
        {
            return Err(
                "`database.tls_root_cert_path` is ignored with `tls_mode = \"require\"`, use \
                 `verify-ca` or `verify-full`"
                    .to_string(),
            );
        }
        Ok(())
    }

    fn connection_query_string(&self) -> String {
        let Some(mode) = self.effective_tls_mode() else {
            return String::new();
        };
        let mut query = format!("?sslmode={}", mode.as_str());
        if let Some(path) = &self.tls_root_cert_path {
            query.push_str(&format!(
                "&sslrootcert={}",
                urlencoding::encode(&path.to_string_lossy())
            ));
        }
        query
    }

    pub fn connection_string(&self) -> String {
        format!(
            "postgres://{}:{}@{}:{}/{}{}",
            self.username,
            self.password,
            self.host,
            self.port,
            self.database_name,
            self.connection_query_string()
        )
    }

    pub fn safe_connection_string(&self) -> String {
        self.connection_string().replace(&self.password, "********")
    }

    pub fn connection_string_without_db(&self) -> String {
        format!(
            "postgres://{}:{}@{}:{}{}",
            self.username,
            self.password,
            self.host,
            self.port,
            self.connection_query_string()
        )
    }

    /// Single source of truth for the connection options of the operational pool, including the
    /// TLS mode enforced by `use_tls` / `tls_mode` / `tls_root_cert_path`.
    pub fn connect_options(
        &self,
        log_statements_level: log::LevelFilter,
    ) -> sqlx::postgres::PgConnectOptions {
        let mut options = sqlx::postgres::PgConnectOptions::new()
            .username(&self.username)
            .password(&self.password)
            .host(&self.host)
            .port(self.port)
            .database(&self.database_name)
            .log_statements(log_statements_level);

        if let Some(mode) = self.effective_tls_mode() {
            options = options.ssl_mode(mode.ssl_mode());
            if let Some(path) = &self.tls_root_cert_path {
                options = options.ssl_root_cert(path);
            }
        }
        options
    }

    /// Builds the single, shared connection pool for this database, applying
    /// `max_connections`, `acquire_timeout`, and the per-connection `lock_timeout` /
    /// `statement_timeout` guards. Used by both the running server (`main.rs`) and the test
    /// harness (`api/tests/common/mod.rs`) so the timeout behavior under test matches production.
    pub async fn connect_pool(
        &self,
        log_statements_level: log::LevelFilter,
    ) -> Result<sqlx::PgPool, sqlx::Error> {
        let lock_timeout_in_milliseconds = self.lock_timeout_in_milliseconds;
        let statement_timeout_in_milliseconds = self.statement_timeout_in_milliseconds;
        self.validate()
            .map_err(|e| sqlx::Error::Configuration(e.into()))?;
        let options = self.connect_options(log_statements_level);

        sqlx::postgres::PgPoolOptions::new()
            .max_connections(self.max_connections)
            .acquire_timeout(Duration::from_secs(self.acquire_timeout_in_seconds))
            .after_connect(move |conn, _meta| {
                Box::pin(async move {
                    use sqlx::Executor;
                    conn.execute("SET default_transaction_isolation TO 'read committed'")
                        .await?;
                    conn.execute(sqlx::AssertSqlSafe(format!(
                        "SET lock_timeout TO '{lock_timeout_in_milliseconds}ms'"
                    )))
                    .await?;
                    conn.execute(sqlx::AssertSqlSafe(format!(
                        "SET statement_timeout TO '{statement_timeout_in_milliseconds}ms'"
                    )))
                    .await?;
                    Ok(())
                })
            })
            .connect_with(options)
            .await
    }
}

impl RedisSettings {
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

    pub fn safe_connection_string(&self) -> String {
        if let Some(password) = &self.password {
            self.connection_string().replace(password, "********")
        } else {
            self.connection_string()
        }
    }
}

impl Settings {
    pub fn new_from_file(file: Option<String>) -> Result<Self, ConfigError> {
        let config_path = env::var("CONFIG_PATH").unwrap_or_else(|_| "config".into());
        let mut config_builder =
            Config::builder().add_source(File::with_name(&format!("{config_path}/default")));
        println!("Loading {config_path}/default config file");
        if let Some(file) = file {
            config_builder = config_builder.add_source(File::with_name(&file).required(true));
            println!("Loading {file} config file");
        } else if let Ok(config_file) = env::var("CONFIG_FILE") {
            config_builder =
                config_builder.add_source(File::with_name(&config_file).required(true));
            println!("Loading {config_file} config file");
        } else {
            config_builder = config_builder
                .add_source(File::with_name(&format!("{config_path}/dev")).required(true));
            println!("Loading {config_path}/dev config file");
            config_builder = config_builder
                .add_source(File::with_name(&format!("{config_path}/local")).required(false));
            println!("Loading {config_path}/local config file");
        }

        let settings: Settings = serde_path_to_error::deserialize(
            config_builder
                .add_source(Environment::with_prefix("universal_inbox").separator("__"))
                .build()?,
        )
        .map_err(|e| ConfigError::Message(e.to_string()))?;
        settings.database.validate().map_err(ConfigError::Message)?;
        Ok(settings)
    }

    pub fn new() -> Result<Self, ConfigError> {
        Settings::new_from_file(None)
    }

    /// Build the keyring encrypting data at rest from `[data_encryption]`, falling back to
    /// `oauth2.token_encryption_key` as key 1 when no key is configured there.
    pub fn data_keyring(&self) -> Result<DataKeyring, UniversalInboxError> {
        let blind_index_key = self
            .data_encryption
            .blind_index_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .ok_or_else(|| {
                anyhow!(
                    "Missing `data_encryption.blind_index_key` \
                     (UNIVERSAL_INBOX__DATA_ENCRYPTION__BLIND_INDEX_KEY, generate it with \
                     `openssl rand -hex 32`, see doc/src/config/data_encryption.md)"
                )
            })?;
        self.data_keyring_without_blind_index()?
            .with_blind_index_key(blind_index_key)
    }

    fn data_keyring_without_blind_index(&self) -> Result<DataKeyring, UniversalInboxError> {
        let active_key_id = self.data_encryption.active_key_id.unwrap_or(LEGACY_KEY_ID);
        // Empty values come from unset variables of an env file template
        let configured_keys = self
            .data_encryption
            .keys
            .iter()
            .filter(|(_, key)| !key.trim().is_empty())
            .collect::<Vec<_>>();
        if configured_keys.is_empty() {
            return DataKeyring::new(
                active_key_id,
                [(LEGACY_KEY_ID, self.oauth2.token_encryption_key.as_str())],
            )
            .context(
                "Invalid `oauth2.token_encryption_key` (used as data encryption key 1, \
                 see doc/src/config/data_encryption.md)",
            )
            .map_err(UniversalInboxError::Unexpected);
        }
        let keys = configured_keys
            .into_iter()
            .map(|(key_id, key)| {
                key_id
                    .parse::<KeyId>()
                    .map(|key_id| (key_id, key.as_str()))
                    .map_err(|_| {
                        anyhow!("Invalid data encryption key id `{key_id}`: expected 0 to 255")
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        DataKeyring::new(active_key_id, keys)
    }

    /// Refuse to run with secrets committed to the repository (signing keys,
    /// token encryption key, placeholder DB/SMTP passwords) outside the `dev` /
    /// `test` environments.
    pub fn check_committed_secrets(&self) -> Result<(), String> {
        let environment = self.application.environment.as_str();
        self.application
            .http_session
            .check_signing_keys(environment)?;
        refuse_committed_value(
            "oauth2.token_encryption_key",
            &self.oauth2.token_encryption_key,
            COMMITTED_TOKEN_ENCRYPTION_KEYS,
            environment,
            "Generate your own with `openssl rand -hex 32`.",
        )?;
        if let Some(blind_index_key) = &self.data_encryption.blind_index_key {
            refuse_committed_value(
                "data_encryption.blind_index_key",
                blind_index_key,
                COMMITTED_TOKEN_ENCRYPTION_KEYS,
                environment,
                "Generate your own with `openssl rand -hex 32`.",
            )?;
        }
        for (key_id, key) in &self.data_encryption.keys {
            refuse_committed_value(
                &format!("data_encryption.keys.{key_id}"),
                key,
                COMMITTED_TOKEN_ENCRYPTION_KEYS,
                environment,
                "Generate your own with `openssl rand -hex 32`.",
            )?;
        }
        refuse_committed_value(
            "database.password",
            &self.database.password,
            DEFAULT_PASSWORDS,
            environment,
            "Set UNIVERSAL_INBOX__DATABASE__PASSWORD to the database user's password.",
        )?;
        if let Some(email) = &self.application.email {
            refuse_committed_value(
                "application.email.smtp_password",
                &email.smtp_password.expose_secret().0,
                DEFAULT_PASSWORDS,
                environment,
                "Set UNIVERSAL_INBOX__APPLICATION__EMAIL__SMTP_PASSWORD to the SMTP server's \
                 password.",
            )?;
        }
        Ok(())
    }

    pub fn required_oauth_scopes(&self) -> HashMap<IntegrationProviderKind, Vec<String>> {
        HashMap::from_iter(
            self.integrations
                .values()
                .map(|config| (config.kind, config.required_oauth_scopes.clone())),
        )
    }

    pub fn get_integration_max_retry_duration(
        &self,
        context: ExecutionContext,
        integration_name: &str,
    ) -> Duration {
        let config = self.integrations.get(integration_name);
        match context {
            ExecutionContext::Http => Duration::from_secs(
                config
                    .and_then(|config| config.api_max_retry_duration_http_seconds)
                    .unwrap_or(30), // Default to 30 seconds for HTTP
            ),
            ExecutionContext::Worker => Duration::from_secs(
                config
                    .and_then(|config| config.api_max_retry_duration_worker_seconds)
                    .unwrap_or(600), // Default to 600 seconds for workers
            ),
        }
    }
}

impl ApplicationSettings {
    /// This function is used to get the OIDC redirect URL for the front client.
    pub fn get_oidc_auth_code_pkce_flow_redirect_url(&self) -> Result<Url, UniversalInboxError> {
        Ok(self
            .front_base_url
            .join("auth-oidc-callback")
            .context("Failed to parse OIDC redirect URL")?)
    }

    /// This function is used to get the OAuth2 callback redirect URL for internal OAuth flows.
    pub fn get_oauth_redirect_url(&self) -> Result<Url, UniversalInboxError> {
        Ok(self
            .front_base_url
            .join(&self.api_path)
            .context("Failed to parse OAuth redirect URL")?
            .join("oauth/callback")
            .context("Failed to parse OAuth redirect URL")?)
    }

    /// This function is used to get the OIDC redirect URL for the API client.
    pub fn get_oidc_auth_code_flow_redirect_url(&self) -> Result<Url, UniversalInboxError> {
        Ok(self
            .front_base_url
            .join(&self.api_path)
            .context("Failed to parse OIDC redirect URL")?
            .join("auth/session/authenticated")
            .context("Failed to parse OIDC redirect URL")?)
    }
}

impl SecuritySettings {
    pub fn get_authentication_settings(
        &self,
        user_auth_kind: UserAuthKind,
    ) -> Option<AuthenticationSettings> {
        self.authentication
            .iter()
            .find(|auth_settings| match (auth_settings, user_auth_kind) {
                (AuthenticationSettings::Local(_), UserAuthKind::Local) => true,
                (AuthenticationSettings::Passkey, UserAuthKind::Passkey) => true,
                (
                    AuthenticationSettings::OpenIDConnect(oidc_settings),
                    UserAuthKind::OIDCAuthorizationCodePKCE,
                ) => {
                    matches!(
                        oidc_settings.oidc_flow_settings,
                        OIDCFlowSettings::AuthorizationCodePKCEFlow(_)
                    )
                }
                (
                    AuthenticationSettings::OpenIDConnect(oidc_settings),
                    UserAuthKind::OIDCGoogleAuthorizationCode,
                ) => {
                    matches!(
                        oidc_settings.oidc_flow_settings,
                        OIDCFlowSettings::GoogleAuthorizationCodeFlow
                    )
                }
                _ => false,
            })
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        unused_variables,
        reason = "matches!(result, Some(x)) binds x as a fresh pattern variable instead of comparing it"
    )]
    use super::*;
    use openidconnect::{IntrospectionUrl, IssuerUrl};
    use url::Url;

    #[test]
    fn test_get_authentication_settings_local() {
        let local_auth_settings = AuthenticationSettings::Local(LocalAuthenticationSettings {
            argon2_algorithm: argon2::Algorithm::Argon2id,
            argon2_version: argon2::Version::V0x13,
            argon2_memory_size: 19456,
            argon2_iterations: 2,
            argon2_parallelism: 1,
            max_login_attempts: 5,
            login_attempt_window_seconds: 900,
            login_lockout_base_seconds: 60,
            login_lockout_max_seconds: 900,
            max_login_requests_per_account: 20,
            login_request_window_seconds: 60,
            max_account_emails_per_address: 5,
            account_email_window_seconds: 3600,
        });
        let security_settings = SecuritySettings {
            csp_extra_connect_src: vec![],
            mcp_extra_allowed_origins: vec![],
            mcp_extra_allowed_hosts: vec![],
            authentication: vec![local_auth_settings],
            email_domain_blacklist: HashMap::new(),
            email_verification_token_validity_in_hours: 24,
            trusted_proxy_hops: DEFAULT_TRUSTED_PROXY_HOPS,
            reauthentication_window_in_seconds: 900,
        };

        let result = security_settings.get_authentication_settings(UserAuthKind::Local);
        assert!(matches!(result, Some(local_auth_settings)));

        // Should not match other auth kinds
        let result =
            security_settings.get_authentication_settings(UserAuthKind::OIDCAuthorizationCodePKCE);
        assert!(result.is_none());
    }

    #[test]
    fn test_get_authentication_settings_oidc_pkce() {
        let oidc_auth_settings =
            AuthenticationSettings::OpenIDConnect(Box::new(OpenIDConnectSettings {
                oidc_issuer_url: IssuerUrl::new("https://example.com".to_string()).unwrap(),
                oidc_api_client_id: ClientId::new("client_id".to_string()),
                oidc_api_client_secret: OidcClientSecret::new("secret".to_string()),
                user_profile_url: Url::parse("https://example.com/profile").unwrap(),
                oidc_flow_settings: OIDCFlowSettings::AuthorizationCodePKCEFlow(
                    OIDCAuthorizationCodePKCEFlowSettings {
                        introspection_url: IntrospectionUrl::new(
                            "https://example.com/introspect".to_string(),
                        )
                        .unwrap(),
                        front_client_id: ClientId::new("front_client_id".to_string()),
                    },
                ),
            }));
        let security_settings = SecuritySettings {
            csp_extra_connect_src: vec![],
            mcp_extra_allowed_origins: vec![],
            mcp_extra_allowed_hosts: vec![],
            authentication: vec![oidc_auth_settings],
            email_domain_blacklist: HashMap::new(),
            email_verification_token_validity_in_hours: 24,
            trusted_proxy_hops: DEFAULT_TRUSTED_PROXY_HOPS,
            reauthentication_window_in_seconds: 900,
        };

        let result =
            security_settings.get_authentication_settings(UserAuthKind::OIDCAuthorizationCodePKCE);
        assert!(matches!(result, Some(oidc_auth_settings)));

        // Should not match other auth kinds
        let result = security_settings.get_authentication_settings(UserAuthKind::Local);
        assert!(result.is_none());
    }

    #[test]
    fn test_get_authentication_settings_oidc_google() {
        let oidc_auth_settings =
            AuthenticationSettings::OpenIDConnect(Box::new(OpenIDConnectSettings {
                oidc_issuer_url: IssuerUrl::new("https://example.com".to_string()).unwrap(),
                oidc_api_client_id: ClientId::new("client_id".to_string()),
                oidc_api_client_secret: OidcClientSecret::new("secret".to_string()),
                user_profile_url: Url::parse("https://example.com/profile").unwrap(),
                oidc_flow_settings: OIDCFlowSettings::GoogleAuthorizationCodeFlow,
            }));
        let security_settings = SecuritySettings {
            csp_extra_connect_src: vec![],
            mcp_extra_allowed_origins: vec![],
            mcp_extra_allowed_hosts: vec![],
            authentication: vec![oidc_auth_settings],
            email_domain_blacklist: HashMap::new(),
            email_verification_token_validity_in_hours: 24,
            trusted_proxy_hops: DEFAULT_TRUSTED_PROXY_HOPS,
            reauthentication_window_in_seconds: 900,
        };

        let result = security_settings
            .get_authentication_settings(UserAuthKind::OIDCGoogleAuthorizationCode);
        assert!(matches!(result, Some(oidc_auth_settings)));

        // Should not match other auth kinds
        let result =
            security_settings.get_authentication_settings(UserAuthKind::OIDCAuthorizationCodePKCE);
        assert!(result.is_none());
    }

    #[test]
    fn test_get_authentication_settings_multiple_configs() {
        let local_auth_settings = AuthenticationSettings::Local(LocalAuthenticationSettings {
            argon2_algorithm: argon2::Algorithm::Argon2id,
            argon2_version: argon2::Version::V0x13,
            argon2_memory_size: 19456,
            argon2_iterations: 2,
            argon2_parallelism: 1,
            max_login_attempts: 5,
            login_attempt_window_seconds: 900,
            login_lockout_base_seconds: 60,
            login_lockout_max_seconds: 900,
            max_login_requests_per_account: 20,
            login_request_window_seconds: 60,
            max_account_emails_per_address: 5,
            account_email_window_seconds: 3600,
        });
        let oidc_auth_settings =
            AuthenticationSettings::OpenIDConnect(Box::new(OpenIDConnectSettings {
                oidc_issuer_url: IssuerUrl::new("https://example.com".to_string()).unwrap(),
                oidc_api_client_id: ClientId::new("client_id".to_string()),
                oidc_api_client_secret: OidcClientSecret::new("secret".to_string()),
                user_profile_url: Url::parse("https://example.com/profile").unwrap(),
                oidc_flow_settings: OIDCFlowSettings::AuthorizationCodePKCEFlow(
                    OIDCAuthorizationCodePKCEFlowSettings {
                        introspection_url: IntrospectionUrl::new(
                            "https://example.com/introspect".to_string(),
                        )
                        .unwrap(),
                        front_client_id: ClientId::new("front_client_id".to_string()),
                    },
                ),
            }));
        let security_settings = SecuritySettings {
            csp_extra_connect_src: vec![],
            mcp_extra_allowed_origins: vec![],
            mcp_extra_allowed_hosts: vec![],
            authentication: vec![local_auth_settings, oidc_auth_settings],
            email_domain_blacklist: HashMap::new(),
            email_verification_token_validity_in_hours: 24,
            trusted_proxy_hops: DEFAULT_TRUSTED_PROXY_HOPS,
            reauthentication_window_in_seconds: 900,
        };

        let result = security_settings.get_authentication_settings(UserAuthKind::Local);
        assert!(matches!(result, Some(local_auth_settings)));

        let result =
            security_settings.get_authentication_settings(UserAuthKind::OIDCAuthorizationCodePKCE);
        assert!(matches!(result, Some(oidc_auth_settings)));
    }

    mod env_source {
        use super::*;
        use config::Map;

        /// Numeric-looking env values must reach String fields verbatim.
        /// Regression test for `try_parsing(true)` coercing OAuth client IDs to f64.
        #[test]
        fn float_like_env_var_keeps_full_precision() {
            #[derive(Deserialize)]
            struct Holder {
                client_id: String,
            }

            let mut env = Map::new();
            env.insert(
                "TEST__CLIENT_ID".to_string(),
                "5775363312438.6774811086659".to_string(),
            );

            let cfg = Config::builder()
                .add_source(
                    Environment::with_prefix("TEST")
                        .separator("__")
                        .source(Some(env)),
                )
                .build()
                .unwrap();

            let holder: Holder = cfg.try_deserialize().unwrap();
            assert_eq!(holder.client_id, "5775363312438.6774811086659");
        }

        #[test]
        fn csp_list_parses_comma_separated_env_var() {
            #[derive(Deserialize)]
            struct Holder {
                #[serde(deserialize_with = "deserialize_string_list")]
                items: Vec<String>,
            }

            let mut env = Map::new();
            env.insert(
                "TEST__ITEMS".to_string(),
                "https://a.example, https://b.example".to_string(),
            );

            let cfg = Config::builder()
                .add_source(
                    Environment::with_prefix("TEST")
                        .separator("__")
                        .source(Some(env)),
                )
                .build()
                .unwrap();

            let holder: Holder = cfg.try_deserialize().unwrap();
            assert_eq!(
                holder.items,
                vec![
                    "https://a.example".to_string(),
                    "https://b.example".to_string()
                ]
            );
        }

        #[test]
        fn csp_list_parses_toml_array() {
            #[derive(Deserialize)]
            struct Holder {
                #[serde(deserialize_with = "deserialize_string_list")]
                items: Vec<String>,
            }

            let cfg = Config::builder()
                .add_source(config::File::from_str(
                    r#"items = ["https://a.example", "https://b.example"]"#,
                    config::FileFormat::Toml,
                ))
                .build()
                .unwrap();

            let holder: Holder = cfg.try_deserialize().unwrap();
            assert_eq!(
                holder.items,
                vec![
                    "https://a.example".to_string(),
                    "https://b.example".to_string()
                ]
            );
        }
    }

    mod sign_email {
        use super::*;

        #[test]
        fn test_sign_email() {
            let chat_support_settings = ChatSupportSettings {
                website_id: "test_website".to_string(),
                identity_verification_secret_key: "0fd72e0ff53b274293029fd1f3f40c92".to_string(),
            };

            let signature = chat_support_settings.sign_email("user@gmail.com");
            assert_eq!(
                signature,
                "cd7cc422ea97c82d844b2373fdcd6259c9ee6e135af65ab6fe6ca85e3f07abb1"
            );
        }
    }

    mod billing_settings {
        use super::*;

        #[test]
        fn free_plan_defaults_match_spec() {
            let defaults = FreePlanSettings::default();
            assert_eq!(defaults.max_integration_connections, 2);
            assert_eq!(defaults.max_active_contexts, 2);
            assert_eq!(defaults.notification_sync_interval_in_minutes, 1440);
            assert_eq!(defaults.task_sync_interval_in_minutes, 1440);
            assert_eq!(defaults.rollout_grace_days, 30);
        }

        #[test]
        fn billing_settings_deserialize_with_default_free_plan() {
            #[derive(Deserialize)]
            struct Holder {
                billing: BillingSettings,
            }

            let toml = r#"
                [billing]
                stripe_secret_key = "sk_test_123"
                stripe_publishable_key = "pk_test_123"
                stripe_webhook_signing_secret = "whsec_123"
                stripe_price_id = "price_123"
            "#;

            let cfg = Config::builder()
                .add_source(config::File::from_str(toml, config::FileFormat::Toml))
                .build()
                .unwrap();

            let holder: Holder = cfg.try_deserialize().unwrap();
            assert_eq!(
                holder.billing.stripe_secret_key.expose_secret().0,
                "sk_test_123"
            );
            assert_eq!(holder.billing.stripe_publishable_key.0, "pk_test_123");
            assert_eq!(
                holder
                    .billing
                    .stripe_webhook_signing_secret
                    .expose_secret()
                    .0,
                "whsec_123"
            );
            assert_eq!(holder.billing.stripe_price_id.as_str(), "price_123");
            assert_eq!(holder.billing.free_plan, FreePlanSettings::default());
        }

        #[test]
        fn billing_settings_deserialize_with_explicit_free_plan_overrides() {
            #[derive(Deserialize)]
            struct Holder {
                billing: BillingSettings,
            }

            let toml = r#"
                [billing]
                stripe_secret_key = "sk_test_123"
                stripe_publishable_key = "pk_test_123"
                stripe_webhook_signing_secret = "whsec_123"
                stripe_price_id = "price_123"

                [billing.free_plan]
                max_integration_connections = 3
                max_active_contexts = 5
                notification_sync_interval_in_minutes = 720
                task_sync_interval_in_minutes = 240
                rollout_grace_days = 14
            "#;

            let cfg = Config::builder()
                .add_source(config::File::from_str(toml, config::FileFormat::Toml))
                .build()
                .unwrap();

            let holder: Holder = cfg.try_deserialize().unwrap();
            assert_eq!(holder.billing.free_plan.max_integration_connections, 3);
            assert_eq!(holder.billing.free_plan.max_active_contexts, 5);
            assert_eq!(
                holder
                    .billing
                    .free_plan
                    .notification_sync_interval_in_minutes,
                720
            );
            assert_eq!(holder.billing.free_plan.task_sync_interval_in_minutes, 240);
            assert_eq!(holder.billing.free_plan.rollout_grace_days, 14);
        }

        #[test]
        fn billing_absent_when_no_billing_section() {
            #[derive(Deserialize, Default)]
            struct Holder {
                #[serde(default)]
                billing: Option<BillingSettings>,
            }

            let cfg = Config::builder()
                .add_source(config::File::from_str("", config::FileFormat::Toml))
                .build()
                .unwrap();

            let holder: Holder = cfg.try_deserialize().unwrap();
            assert!(holder.billing.is_none());
        }

        /// Stripe secrets must never reach the `Debug` output verbatim.
        /// Regression guard: confirms `SecretBox` redacts the wrapped value.
        #[test]
        fn stripe_secrets_redact_in_debug() {
            let key = SecretBox::new(Box::new(StripeApiKey("sk_test_supersecret".to_string())));
            let dbg = format!("{key:?}");
            assert!(
                !dbg.contains("sk_test_supersecret"),
                "secret leaked in {dbg}"
            );

            let webhook = SecretBox::new(Box::new(StripeWebhookSecret(
                "whsec_supersecret".to_string(),
            )));
            let dbg = format!("{webhook:?}");
            assert!(!dbg.contains("whsec_supersecret"), "secret leaked in {dbg}");
        }
    }
}

#[cfg(test)]
mod committed_secret_tests {
    use super::*;
    use rstest::*;

    fn http_session(secret_key: &str, jwt_secret_key: &str) -> HttpSessionSettings {
        HttpSessionSettings {
            secret_key: secret_key.to_string(),
            jwt_secret_key: jwt_secret_key.to_string(),
            jwt_public_key: "public".to_string(),
            jwt_token_expiration_in_days: 1,
            max_age_days: 1,
        }
    }

    #[rstest]
    #[case::own_keys_in_prod("prod", "my-own-secret", "my-own-jwt-key", true)]
    #[case::committed_keys_in_dev("dev", COMMITTED_SIGNING_KEYS[0], COMMITTED_SIGNING_KEYS[2], true)]
    #[case::committed_keys_in_test("test", COMMITTED_SIGNING_KEYS[0], COMMITTED_SIGNING_KEYS[3], true)]
    #[case::committed_cookie_key_in_prod("prod", COMMITTED_SIGNING_KEYS[1], "my-own-jwt-key", false)]
    #[case::committed_jwt_key_in_prod("prod", "my-own-secret", COMMITTED_SIGNING_KEYS[2], false)]
    #[case::committed_keys_in_default("default", COMMITTED_SIGNING_KEYS[0], "my-own-jwt-key", false)]
    #[case::empty_key_in_dev("dev", "", COMMITTED_SIGNING_KEYS[2], false)]
    fn test_check_signing_keys(
        #[case] environment: &str,
        #[case] secret_key: &str,
        #[case] jwt_secret_key: &str,
        #[case] accepted: bool,
    ) {
        assert_eq!(
            http_session(secret_key, jwt_secret_key)
                .check_signing_keys(environment)
                .is_ok(),
            accepted
        );
    }

    const TOKEN_KEY: &str = COMMITTED_TOKEN_ENCRYPTION_KEYS[0];

    #[rstest]
    #[case::token_key_in_dev("dev", TOKEN_KEY, COMMITTED_TOKEN_ENCRYPTION_KEYS, true)]
    #[case::token_key_in_test("test", TOKEN_KEY, COMMITTED_TOKEN_ENCRYPTION_KEYS, true)]
    #[case::token_key_in_prod("prod", TOKEN_KEY, COMMITTED_TOKEN_ENCRYPTION_KEYS, false)]
    #[case::token_key_in_default("default", TOKEN_KEY, COMMITTED_TOKEN_ENCRYPTION_KEYS, false)]
    #[case::own_token_key_in_prod("prod", "my-own-key", COMMITTED_TOKEN_ENCRYPTION_KEYS, true)]
    #[case::default_password_in_dev("dev", "password", DEFAULT_PASSWORDS, true)]
    #[case::default_password_in_test("test", "password", DEFAULT_PASSWORDS, true)]
    #[case::default_password_in_prod("prod", "password", DEFAULT_PASSWORDS, false)]
    #[case::default_password_in_default("default", "password", DEFAULT_PASSWORDS, false)]
    #[case::own_password_in_prod("prod", "s3cr3t", DEFAULT_PASSWORDS, true)]
    fn test_refuse_committed_value(
        #[case] environment: &str,
        #[case] value: &str,
        #[case] committed: &[&str],
        #[case] accepted: bool,
    ) {
        let result =
            refuse_committed_value("some.setting", value, committed, environment, "Fix it.");

        assert_eq!(result.is_ok(), accepted);
        if let Err(message) = result {
            assert!(message.contains("`some.setting`"));
            assert!(!message.contains(value));
        }
    }

    fn smtp_password(password: &str) -> SecretBox<SmtpPassword> {
        SecretBox::new(Box::new(SmtpPassword(password.to_string())))
    }

    #[test]
    fn test_check_committed_secrets() {
        let mut settings = Settings::new_from_file(Some("config/test".to_string()))
            .expect("Cannot load test configuration");
        // Independent from any data encryption key set in the environment
        settings.data_encryption = DataEncryptionSettings {
            blind_index_key: Some(COMMITTED_TOKEN_ENCRYPTION_KEYS[1].to_string()),
            ..Default::default()
        };
        settings.database.password = "password".to_string();
        settings
            .application
            .email
            .as_mut()
            .expect("test configuration has email settings")
            .smtp_password = smtp_password("password");
        assert!(settings.check_committed_secrets().is_ok());

        settings.application.environment = "prod".to_string();
        settings.application.http_session = http_session("my-own-secret", "my-own-jwt-key");
        let error = settings.check_committed_secrets().unwrap_err();
        assert!(error.contains("oauth2.token_encryption_key"));

        settings.oauth2.token_encryption_key = "my-own-key".to_string();
        let error = settings.check_committed_secrets().unwrap_err();
        assert!(error.contains("data_encryption.blind_index_key"));

        settings.data_encryption.blind_index_key = Some("my-own-blind-index-key".to_string());
        let error = settings.check_committed_secrets().unwrap_err();
        assert!(error.contains("database.password"));

        settings.database.password = "s3cr3t".to_string();
        let error = settings.check_committed_secrets().unwrap_err();
        assert!(error.contains("application.email.smtp_password"));

        settings.application.email.as_mut().unwrap().smtp_password = smtp_password("s3cr3t");
        assert!(settings.check_committed_secrets().is_ok());

        settings.application.email = None;
        assert!(settings.check_committed_secrets().is_ok());

        settings.data_encryption.keys.insert(
            "2".to_string(),
            COMMITTED_TOKEN_ENCRYPTION_KEYS[0].to_string(),
        );
        let error = settings.check_committed_secrets().unwrap_err();
        assert!(error.contains("data_encryption.keys.2"));
    }

    const KEY_1: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const KEY_2: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

    #[test]
    fn test_data_keyring_defaults_to_oauth2_token_encryption_key() {
        let mut settings = Settings::new_from_file(Some("config/test".to_string()))
            .expect("Cannot load test configuration");
        // Unset variables of the env file template
        settings
            .data_encryption
            .keys
            .insert("1".to_string(), String::new());

        let keyring = settings.data_keyring().unwrap();

        assert_eq!(keyring.active_key_id(), 1);
        assert_eq!(keyring.key_ids(), vec![1]);
        let legacy_keyring =
            DataKeyring::new(1, [(1, settings.oauth2.token_encryption_key.as_str())]).unwrap();
        let encrypted = legacy_keyring.encrypt(b"value", b"aad").unwrap();
        assert_eq!(keyring.decrypt(&encrypted, b"aad").unwrap(), b"value");
    }

    #[test]
    fn test_data_keyring_from_configured_keys() {
        let mut settings = Settings::new_from_file(Some("config/test".to_string()))
            .expect("Cannot load test configuration");
        settings.data_encryption = DataEncryptionSettings {
            blind_index_key: settings.data_encryption.blind_index_key.clone(),
            active_key_id: Some(2),
            keys: HashMap::from([
                ("1".to_string(), KEY_1.to_string()),
                ("2".to_string(), KEY_2.to_string()),
            ]),
        };

        let keyring = settings.data_keyring().unwrap();

        assert_eq!(keyring.active_key_id(), 2);
        assert_eq!(keyring.key_ids(), vec![1, 2]);
        assert!(!format!("{:?}", settings.data_encryption).contains(KEY_1));
    }

    #[test]
    fn test_data_keyring_requires_blind_index_key() {
        let mut settings = Settings::new_from_file(Some("config/test".to_string()))
            .expect("Cannot load test configuration");
        settings.data_encryption.blind_index_key = Some(" ".to_string());

        let error = settings.data_keyring().unwrap_err();

        assert!(format!("{error:?}").contains("BLIND_INDEX_KEY"));
    }

    #[rstest]
    #[case::missing_active_key(Some(3), "1", KEY_1)]
    #[case::invalid_key_id(None, "one", KEY_1)]
    #[case::placeholder_key(None, "1", "to be generated")]
    fn test_data_keyring_rejects_invalid_configuration(
        #[case] active_key_id: Option<KeyId>,
        #[case] key_id: &str,
        #[case] key: &str,
    ) {
        let mut settings = Settings::new_from_file(Some("config/test".to_string()))
            .expect("Cannot load test configuration");
        settings.data_encryption = DataEncryptionSettings {
            blind_index_key: settings.data_encryption.blind_index_key.clone(),
            active_key_id,
            keys: HashMap::from([(key_id.to_string(), key.to_string())]),
        };

        assert!(settings.data_keyring().is_err());
    }

    /// Deployments (prod config + env vars) must not inherit placeholder email
    /// settings: without `UNIVERSAL_INBOX__APPLICATION__EMAIL__*`, emails are
    /// disabled.
    #[rstest]
    #[case::default("config/default")]
    #[case::prod("config/prod")]
    fn test_deployed_configuration_has_no_email_settings(#[case] file: &str) {
        let application = Config::builder()
            .add_source(File::with_name(file))
            .build()
            .expect("Cannot load configuration")
            .get_table("application")
            .expect("Cannot read application settings");

        assert!(!application.contains_key("email"));
    }

    #[derive(Deserialize)]
    struct EmailHolder {
        #[serde(default)]
        email: Option<EmailSettings>,
    }

    fn deserialize_email(toml: &str) -> Result<EmailHolder, ConfigError> {
        Config::builder()
            .add_source(config::File::from_str(toml, config::FileFormat::Toml))
            .build()?
            .try_deserialize()
    }

    #[test]
    fn test_email_settings_absent() {
        let holder = deserialize_email("").expect("Cannot deserialize empty configuration");

        assert!(holder.email.is_none());
    }

    #[test]
    fn test_email_settings_default_smtp_port() {
        let holder = deserialize_email(
            r#"
            [email]
            smtp_server = "smtp.example.org"
            smtp_username = "user"
            smtp_password = "s3cr3t"
            from_header = "me <me@example.org>"
            reply_to_header = "me <me@example.org>"
            "#,
        )
        .expect("Cannot deserialize email settings");

        assert_eq!(holder.email.expect("email settings").smtp_port, 465);
    }

    #[test]
    fn test_email_settings_require_smtp_password() {
        let error = deserialize_email(
            r#"
            [email]
            smtp_server = "smtp.example.org"
            smtp_username = "user"
            from_header = "me <me@example.org>"
            reply_to_header = "me <me@example.org>"
            "#,
        )
        .err()
        .expect("smtp_password must be required");

        assert!(error.to_string().contains("smtp_password"));
    }

    fn database_settings(use_tls: bool) -> DatabaseSettings {
        DatabaseSettings {
            username: "user".to_string(),
            password: "secret".to_string(),
            port: 5432,
            host: "127.0.0.1".to_string(),
            database_name: "db".to_string(),
            use_tls,
            tls_mode: None,
            tls_root_cert_path: None,
            max_connections: 2,
            lock_timeout_in_milliseconds: 3_000,
            statement_timeout_in_milliseconds: 60_000,
            acquire_timeout_in_seconds: 2,
        }
    }

    mod database_tls {
        use super::*;
        use sqlx::postgres::PgSslMode;
        use tokio::{io::AsyncReadExt, io::AsyncWriteExt, net::TcpListener};

        #[test]
        fn test_use_tls_defaults_to_verify_full() {
            let options = database_settings(true).connect_options(log::LevelFilter::Off);
            assert!(matches!(options.get_ssl_mode(), PgSslMode::VerifyFull));
        }

        #[test]
        fn test_tls_mode_require() {
            let mut settings = database_settings(true);
            settings.tls_mode = Some(DatabaseTlsMode::Require);
            let options = settings.connect_options(log::LevelFilter::Off);
            assert!(matches!(options.get_ssl_mode(), PgSslMode::Require));
        }

        #[test]
        fn test_tls_mode_verify_full() {
            let mut settings = database_settings(true);
            settings.tls_mode = Some(DatabaseTlsMode::VerifyFull);
            let options = settings.connect_options(log::LevelFilter::Off);
            assert!(matches!(options.get_ssl_mode(), PgSslMode::VerifyFull));
        }

        #[test]
        fn test_without_tls_keeps_sqlx_default() {
            let options = database_settings(false).connect_options(log::LevelFilter::Off);
            assert!(matches!(options.get_ssl_mode(), PgSslMode::Prefer));
        }

        #[test]
        fn test_validate_rejects_tls_options_without_use_tls() {
            let mut settings = database_settings(false);
            settings.tls_mode = Some(DatabaseTlsMode::VerifyFull);
            assert!(settings.validate().is_err());

            let mut settings = database_settings(false);
            settings.tls_root_cert_path = Some(PathBuf::from("/etc/ssl/root.pem"));
            assert!(settings.validate().is_err());
        }

        #[test]
        fn test_validate_rejects_root_cert_with_require() {
            let mut settings = database_settings(true);
            settings.tls_root_cert_path = Some(PathBuf::from("/etc/ssl/root.pem"));
            // default mode (`verify-full`) uses the root cert
            assert!(settings.validate().is_ok());
            settings.tls_mode = Some(DatabaseTlsMode::Require);
            assert!(settings.validate().is_err());
            settings.tls_mode = Some(DatabaseTlsMode::VerifyCa);
            assert!(settings.validate().is_ok());
        }

        #[test]
        fn test_connection_strings_carry_the_tls_mode() {
            assert!(
                !database_settings(false)
                    .connection_string()
                    .contains("sslmode")
            );
            assert!(
                database_settings(true)
                    .connection_string()
                    .ends_with("/db?sslmode=verify-full")
            );

            let mut settings = database_settings(true);
            settings.tls_mode = Some(DatabaseTlsMode::VerifyFull);
            settings.tls_root_cert_path = Some(PathBuf::from("/etc/ssl/root.pem"));
            settings.tls_mode = Some(DatabaseTlsMode::VerifyCa);
            assert!(
                settings
                    .connection_string()
                    .ends_with("/db?sslmode=verify-ca&sslrootcert=%2Fetc%2Fssl%2Froot.pem")
            );
            settings.tls_mode = Some(DatabaseTlsMode::VerifyFull);
            assert!(
                settings
                    .connection_string()
                    .ends_with("/db?sslmode=verify-full&sslrootcert=%2Fetc%2Fssl%2Froot.pem")
            );
            assert!(
                settings
                    .connection_string_without_db()
                    .contains("5432?sslmode=verify-full")
            );
        }

        /// Starts a fake Postgres that answers `N` (no TLS) to the `SSLRequest`, then reports
        /// whether the client went on to send a plaintext packet.
        async fn refusing_peer() -> (u16, tokio::task::JoinHandle<bool>) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let handle = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut ssl_request = [0u8; 8];
                stream.read_exact(&mut ssl_request).await.unwrap();
                // SSLRequest: length 8, code 80877103
                assert_eq!(ssl_request, [0, 0, 0, 8, 4, 210, 22, 47]);
                stream.write_all(b"N").await.unwrap();
                let mut startup = [0u8; 8];
                matches!(
                    tokio::time::timeout(Duration::from_secs(2), stream.read(&mut startup)).await,
                    Ok(Ok(n)) if n > 0
                )
            });
            (port, handle)
        }

        #[tokio::test]
        async fn test_connect_pool_fails_when_peer_refuses_tls() {
            let (port, peer) = refusing_peer().await;
            let mut settings = database_settings(true);
            settings.port = port;

            let result = settings.connect_pool(log::LevelFilter::Off).await;

            assert!(result.is_err());
            assert!(
                !peer.await.unwrap(),
                "client sent plaintext after TLS refusal"
            );
        }

        #[tokio::test]
        async fn test_connect_pool_falls_back_to_plaintext_without_use_tls() {
            // Control: proves the refusing peer detects a plaintext downgrade.
            let (port, peer) = refusing_peer().await;
            let mut settings = database_settings(false);
            settings.port = port;

            let _ = settings.connect_pool(log::LevelFilter::Off).await;

            assert!(peer.await.unwrap(), "expected a plaintext startup packet");
        }
    }
}
