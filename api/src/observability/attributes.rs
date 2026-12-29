//! Span and event attribute names, the single registry of every key the API
//! records in its traces.
//!
//! Convention (see `.claude/rules/observability.md`):
//! - OpenTelemetry semantic conventions where they exist (`user.id`,
//!   `error.type`, `http.*`, `url.*`, ...).
//! - Domain attributes are dotted lower-case `<entity>.<attr>`, without any
//!   `app.` prefix (`integration_connection.id`, `third_party_item.source_id`).
//! - Vendor-specific attributes live under the vendor name (`slack.*`,
//!   `stripe.*`, `linear.*`).
//!
//! Always reference these constants, never a string literal:
//! `fields({ attr::USER_ID } = %user_id)` in `#[tracing::instrument]` and
//! tracing event macros, `span.set_attribute(attr::SLACK_TEAM_ID, ...)` and
//! `span.record(attr::SYNC_ITEMS_COUNT, ...)` elsewhere.

/// Defined in the domain crate, which records them too
pub use universal_inbox::observability::attributes::{
    ERROR_TYPE, HTTP_REQUEST_METHOD, HTTP_RESPONSE_STATUS_CODE, OTEL_KIND, OTEL_NAME,
    OTEL_STATUS_CODE, SERVER_ADDRESS, URL_TEMPLATE,
};

// OpenTelemetry semantic conventions
pub const USER_ID: &str = "user.id";
/// Field that `sentry-tracing` and `tracing-opentelemetry` read as the error of an event
pub const ERROR: &str = "error";
pub const ERROR_MESSAGE: &str = "error.message";
/// Message and causes of an error logged as an `error` value: the JSON logs and
/// the OTLP log bridge only print the `error` value's own message.
pub const ERROR_CHAIN: &str = "error.chain";
// Trace id handed to clients on server errors to match a report with logs
pub const CORRELATION_ID: &str = "correlation.id";
pub const HTTP_REQUEST_HEADER_ORIGIN: &str = "http.request.header.origin";
pub const URL_PATH: &str = "url.path";
pub const CLIENT_ADDRESS: &str = "client.address";
pub const NETWORK_PEER_ADDRESS: &str = "network.peer.address";
/// Declared by the `tracing-actix-web` root span
pub const HTTP_STATUS_CODE: &str = "http.status_code";
pub const MESSAGING_SYSTEM: &str = "messaging.system";
pub const MESSAGING_DESTINATION_NAME: &str = "messaging.destination.name";
pub const MESSAGING_OPERATION_TYPE: &str = "messaging.operation.type";
pub const MESSAGING_MESSAGE_ID: &str = "messaging.message.id";
pub const DB_SYSTEM_NAME: &str = "db.system.name";
pub const DB_OPERATION_NAME: &str = "db.operation.name";
pub const DB_NAMESPACE: &str = "db.namespace";

// HTTP request forwarding and rate limiting
pub const HTTP_REQUEST_HAS_AUTHORIZATION: &str = "http.request.has_authorization";
pub const HTTP_X_FORWARDED_FOR_MASKED: &str = "http.x_forwarded_for.masked";
pub const HTTP_X_FORWARDED_FOR_ENTRIES: &str = "http.x_forwarded_for.entries";
pub const RATE_LIMIT_TRUSTED_PROXY_HOPS: &str = "rate_limit.trusted_proxy_hops";
pub const RATE_LIMIT_RETRY_AFTER_SECONDS: &str = "rate_limit.retry_after_seconds";
pub const LOGIN_THROTTLE_SCOPE: &str = "login_throttle.scope";

pub const PANIC_LOCATION: &str = "panic.location";

// User and authentication
pub const USER_AUTH_KIND: &str = "user.auth.kind";
pub const USER_USERNAME: &str = "user.username";
pub const USER_EMAIL_VALIDATED_AT: &str = "user.email_validated_at";
pub const USER_EMAIL_VALIDATION_SENT_AT: &str = "user.email_validation_sent_at";
pub const USER_PASSWORD_RESET_SENT_AT: &str = "user.password_reset_sent_at";
pub const USER_FOR_UPDATE: &str = "user.for_update";
/// Cut-off instant: sessions issued before it are revoked
pub const USER_SESSIONS_REVOKED_BEFORE: &str = "user.sessions_revoked_before";
/// Subject of the user at the authentication provider (OIDC `sub`)
pub const AUTH_PROVIDER_USER_ID: &str = "auth.provider_user_id";
pub const AUTH_JWT_EXPIRES_AT: &str = "auth.jwt.exp";
pub const AUTH_JWT_ISSUED_AT: &str = "auth.jwt.iat";
pub const AUTH_JWT_AUDIENCE: &str = "auth.jwt.aud";
pub const AUTH_JWT_EXPECTED_AUDIENCE: &str = "auth.jwt.expected_aud";
pub const AUTH_TOKEN_ID: &str = "auth_token.id";
pub const AUTH_TOKEN_IS_SESSION: &str = "auth_token.is_session";
pub const AUTH_TOKEN_EXCLUDE_SESSION: &str = "auth_token.exclude_session";

// OAuth: Universal Inbox as an authorization server (MCP clients) and as a
// client of the integration providers
pub const OAUTH_CLIENT_ID: &str = "oauth.client.id";
pub const OAUTH_CLIENT_ID_URL: &str = "oauth.client.id_url";
pub const OAUTH_SCOPE_GRANTED: &str = "oauth.scope.granted";
pub const OAUTH_SCOPE_REQUIRED: &str = "oauth.scope.required";
pub const OAUTH_MINUTES_BEFORE_EXPIRY: &str = "oauth.minutes_before_expiry";
pub const OAUTH_REVOKED_AT: &str = "oauth.revoked_at";
pub const OAUTH_REVOKED_TOKENS_COUNT: &str = "oauth.revoked_tokens.count";
pub const OAUTH_PROVIDER_ERROR: &str = "oauth.provider_error";
pub const OAUTH_GRANT_REVOCATION_ID: &str = "oauth_grant_revocation.id";
pub const OAUTH_GRANT_REVOCATION_CANCELLED: &str = "oauth_grant_revocation.cancelled";
pub const OAUTH_GRANT_REVOCATION_MAX_COUNT: &str = "oauth_grant_revocation.max_count";

// Integration connections
pub const INTEGRATION_CONNECTION_ID: &str = "integration_connection.id";
pub const INTEGRATION_CONNECTION_STATUS: &str = "integration_connection.status";
pub const INTEGRATION_CONNECTION_PAUSED_REASON: &str = "integration_connection.paused_reason";
pub const INTEGRATION_CONNECTION_INACTIVE_BEFORE: &str = "integration_connection.inactive_before";
pub const INTEGRATION_CONNECTION_FAILING_BEFORE: &str = "integration_connection.failing_before";
pub const INTEGRATION_CONNECTION_SYNCED_BEFORE: &str = "integration_connection.synced_before";
pub const INTEGRATION_CONNECTION_LOCK_ROWS: &str = "integration_connection.lock_rows";
pub const INTEGRATION_CONNECTION_WARNED_BEFORE: &str = "integration_connection.warned_before";
pub const INTEGRATION_CONNECTION_PAUSE_ON: &str = "integration_connection.pause_on";
pub const INTEGRATION_CONNECTION_INACTIVITY_THRESHOLD_DAYS: &str =
    "integration_connection.inactivity_threshold_days";
pub const INTEGRATION_CONNECTION_INACTIVITY_WARNING_DAYS: &str =
    "integration_connection.inactivity_warning_days";
pub const INTEGRATION_CONNECTION_FAILING_THRESHOLD_DAYS: &str =
    "integration_connection.failing_threshold_days";
pub const INTEGRATION_PROVIDER_KIND: &str = "integration.provider_kind";
pub const INTEGRATION_PROVIDER_KINDS: &str = "integration.provider_kinds";
pub const INTEGRATION_PROVIDER_USER_IDS: &str = "integration.provider_user_ids";

// Synchronization
pub const SYNC_SOURCE_KIND: &str = "sync.source_kind";
pub const SYNC_TYPE: &str = "sync.type";
pub const SYNC_FORCE: &str = "sync.force";
pub const SYNC_INCREMENTAL: &str = "sync.incremental";
pub const SYNC_ALL_SOURCES: &str = "sync.all_sources";
pub const SYNC_ALL_USERS: &str = "sync.all_users";
pub const SYNC_MIN_INTERVAL_MINUTES: &str = "sync.min_interval_minutes";
pub const SYNC_ITEMS_COUNT: &str = "sync.items.count";
pub const SYNC_DELETED_ITEMS_COUNT: &str = "sync.items.deleted_count";

// Third party items
pub const THIRD_PARTY_ITEM_ID: &str = "third_party_item.id";
pub const THIRD_PARTY_ITEM_SOURCE_ID: &str = "third_party_item.source_id";
pub const THIRD_PARTY_ITEM_KIND: &str = "third_party_item.kind";

// Notifications
pub const NOTIFICATION_ID: &str = "notification.id";
pub const NOTIFICATION_IDS: &str = "notification.ids";
pub const NOTIFICATION_KIND: &str = "notification.kind";
pub const NOTIFICATION_STATUS: &str = "notification.status";
pub const NOTIFICATION_COUNT: &str = "notification.count";
pub const REALTIME_EVENTS_COUNT: &str = "realtime.events.count";
pub const REALTIME_EVENT_KIND: &str = "realtime.event.kind";
pub const REALTIME_RESYNC_REASON: &str = "realtime.resync.reason";
pub const REALTIME_STREAMS_COUNT: &str = "realtime.streams.count";
pub const REALTIME_CONNECTED_USERS_COUNT: &str = "realtime.connected_users.count";
pub const REALTIME_STREAM_DURATION_MS: &str = "realtime.stream.duration_ms";
pub const REALTIME_STREAM_CLOSE_REASON: &str = "realtime.stream.close_reason";
pub const REALTIME_STREAM_DELIVERED_EVENTS: &str = "realtime.stream.delivered_events";
pub const REALTIME_STREAM_RESYNCS: &str = "realtime.stream.resyncs";
pub const REALTIME_STREAM_LAGGED_EVENTS: &str = "realtime.stream.lagged_events";
pub const NOTIFICATION_LIST_SOURCES: &str = "notification.list.sources";
pub const NOTIFICATION_LIST_ORDER_BY: &str = "notification.list.order_by";
pub const NOTIFICATION_LIST_INCLUDE_SNOOZED: &str = "notification.list.include_snoozed";
pub const NOTIFICATION_UPDATE_SNOOZED_UNTIL: &str = "notification.update_snoozed_until";
pub const NOTIFICATION_APPLY_SIDE_EFFECTS: &str = "notification.apply_side_effects";
pub const NOTIFICATION_APPLY_TASK_SIDE_EFFECTS: &str = "notification.apply_task_side_effects";

// Tasks
pub const TASK_ID: &str = "task.id";
pub const TASK_IDS: &str = "task.ids";
pub const TASK_KIND: &str = "task.kind";
pub const TASK_STATUS: &str = "task.status";
pub const TASK_LIST_ONLY_SYNCED: &str = "task.list.only_synced";
pub const TASK_OVERWRITE_EXISTING_SINK_ITEM: &str = "task.overwrite_existing_sink_item";

// CLI commands
/// Whether a CLI command runs in dry-run mode (no write)
pub const COMMAND_DRY_RUN: &str = "command.dry_run";
/// Whether the generated screenshots user is kept after the run
pub const SCREENSHOTS_KEEP_USER: &str = "screenshots.keep_user";
/// Screenshot scenarios selected with `--only`
pub const SCREENSHOTS_ONLY: &str = "screenshots.only";

// Background jobs
pub const JOB_ID: &str = "job.id";
pub const JOB_NAME: &str = "job.name";
pub const JOB_ATTEMPT: &str = "job.attempt";
/// How a job execution ended: `success` or `failure`
pub const JOB_OUTCOME: &str = "job.outcome";
/// Same name as in the job success log of `apalis`
pub const JOB_DONE_IN: &str = "done_in";
/// State of the jobs counted in the queue length: `pending`, `running`, `failed` or `dead`
pub const JOB_QUEUE_STATE: &str = "job.queue.state";
/// Dead jobs selected (listed, or to requeue or delete) by a `dead-jobs` command
pub const JOB_DEAD_COUNT: &str = "job.dead.count";
/// Dead jobs a `dead-jobs` command requeued or deleted
pub const JOB_DEAD_PROCESSED_COUNT: &str = "job.dead.processed_count";
pub const CRON_TICK: &str = "cron.tick";

// Audit log
/// Kind of actor the audit log records for the changes made in the span (`User`, `Mcp`, ...)
pub const AUDIT_ACTOR_KIND: &str = "audit.actor.kind";
/// Job of a `System` audit actor, eg. `SyncNotifications`
pub const AUDIT_ACTOR_JOB: &str = "audit.actor.job";

// Emails
pub const EMAIL_SUBJECT: &str = "email.subject";

// MCP server
pub const MCP_TOOL_NAME: &str = "mcp.tool.name";
pub const MCP_PROTOCOL_VERSION: &str = "mcp.protocol.version";
pub const MCP_ALLOWED_ORIGINS: &str = "mcp.allowed_origins";
pub const MCP_SUPPORTED_PROTOCOL_VERSIONS: &str = "mcp.supported_protocol_versions";

// Slack bridge
pub const SLACK_BRIDGE_ACTION_ID: &str = "slack_bridge.action.id";
pub const SLACK_BRIDGE_ACTION_TYPE: &str = "slack_bridge.action.type";

// Billing
pub const STRIPE_EVENT_ID: &str = "stripe.event.id";
pub const STRIPE_EVENT_TYPE: &str = "stripe.event.type";
pub const STRIPE_EVENT_RETENTION_DAYS: &str = "stripe.event.retention_days";

// Linear
pub const LINEAR_ISSUE_ID: &str = "linear.issue.id";

// Google Calendar
pub const GOOGLE_CALENDAR_RESPONSE_STATUS: &str = "google_calendar.response_status";

// Slack
pub const SLACK_API_APP_ID: &str = "slack.api_app.id";
pub const SLACK_TEAM_ID: &str = "slack.team.id";
pub const SLACK_USER_ID: &str = "slack.user.id";
pub const SLACK_CHANNEL_ID: &str = "slack.channel.id";
pub const SLACK_MESSAGE_TS: &str = "slack.message.ts";
pub const SLACK_MESSAGE_THREAD_TS: &str = "slack.message.thread_ts";
/// `message` event subtype (`message_changed`, `bot_message`, ...)
pub const SLACK_MESSAGE_SUBTYPE: &str = "slack.message.subtype";
/// `subtype` of a non-message event, eg. one slack-morphism does not model
pub const SLACK_EVENT_SUBTYPE: &str = "slack.event.subtype";
pub const SLACK_REACTION_NAME: &str = "slack.reaction.name";
pub const SLACK_MINUTE_RATE_LIMITED: &str = "slack.minute_rate_limited";
pub const SLACK_SYNC_TYPE: &str = "slack.sync_type";
pub const SLACK_MESSAGE_SYNC_ENABLED: &str = "slack.message_sync_enabled";
pub const SLACK_EVENT_ID: &str = "slack.event.id";
pub const SLACK_EVENT_TYPE: &str = "slack.event.type";
pub const SLACK_EVENT_OUTCOME: &str = "slack.event.outcome";
pub const SLACK_EVENT_DISCARD_REASON: &str = "slack.event.discard_reason";
pub const SLACK_EVENT_REJECT_REASON: &str = "slack.event.reject_reason";
pub const SLACK_EVENT_QUEUE_REASON: &str = "slack.event.queue_reason";
pub const SLACK_MESSAGE_OUTCOME: &str = "slack.message.outcome";
pub const SLACK_MESSAGE_DISCARD_REASON: &str = "slack.message.discard_reason";
pub const SLACK_REACTION_OUTCOME: &str = "slack.reaction.outcome";
pub const SLACK_REACTION_DISCARD_REASON: &str = "slack.reaction.discard_reason";
pub const SLACK_FETCH_ITEM_TYPE: &str = "slack.fetch.item_type";
pub const SLACK_FETCH_OUTCOME: &str = "slack.fetch.outcome";
pub const SLACK_FETCH_SKIP_REASON: &str = "slack.fetch.skip_reason";
pub const SLACK_KNOWN_THREAD_ITEMS_COUNT: &str = "slack.known_thread_items.count";
pub const SLACK_MATCHED_INTEGRATION_CONNECTIONS_COUNT: &str =
    "slack.matched_integration_connections.count";
pub const SLACK_REFERENCED_USERS_COUNT: &str = "slack.referenced_users.count";
pub const SLACK_REVOKED_CONNECTIONS_COUNT: &str = "slack.revoked_connections.count";

// Notion
pub const NOTION_WORKSPACE_ID: &str = "notion.workspace.id";
pub const NOTION_EVENT_ID: &str = "notion.event.id";
pub const NOTION_EVENT_TYPE: &str = "notion.event.type";
pub const NOTION_EVENT_OUTCOME: &str = "notion.event.outcome";
pub const NOTION_EVENT_DISCARD_REASON: &str = "notion.event.discard_reason";
pub const NOTION_EVENT_REJECT_REASON: &str = "notion.event.reject_reason";
pub const NOTION_VERIFICATION_TOKEN: &str = "notion.verification_token";
pub const NOTION_UPDATED_BLOCKS_COUNT: &str = "notion.updated_blocks.count";
pub const NOTION_MENTION_CANDIDATES_COUNT: &str = "notion.mention_candidates.count";
pub const NOTION_SYNC_SEARCHED_PAGES_COUNT: &str = "notion.sync.searched_pages.count";
pub const NOTION_SYNC_WALKED_BLOCKS_COUNT: &str = "notion.sync.walked_blocks.count";
pub const NOTION_SYNC_RECONCILED_DISCUSSIONS_COUNT: &str =
    "notion.sync.reconciled_discussions.count";
