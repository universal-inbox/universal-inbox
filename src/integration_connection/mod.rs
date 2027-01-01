use std::{fmt, str::FromStr};

use chrono::{DateTime, TimeDelta, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use strum::{Display, EnumIter, EnumString, IntoStaticStr};
use uuid::Uuid;

use crate::{
    integration_connection::{
        config::IntegrationConnectionConfig,
        provider::{IntegrationProvider, IntegrationProviderKind},
    },
    user::UserId,
};

pub mod config;
pub mod integrations;
pub mod provider;

#[serde_as]
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq)]
pub struct IntegrationConnection {
    pub id: IntegrationConnectionId,
    pub user_id: UserId,
    pub provider_user_id: Option<String>,
    pub status: IntegrationConnectionStatus,
    pub failure_message: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_notifications_sync_scheduled_at: Option<DateTime<Utc>>,
    pub last_notifications_sync_started_at: Option<DateTime<Utc>>,
    pub last_notifications_sync_completed_at: Option<DateTime<Utc>>,
    pub last_notifications_sync_failed_at: Option<DateTime<Utc>>,
    pub last_notifications_sync_failure_message: Option<String>,
    pub notifications_sync_failures: u32,
    pub last_tasks_sync_scheduled_at: Option<DateTime<Utc>>,
    pub last_tasks_sync_started_at: Option<DateTime<Utc>>,
    pub last_tasks_sync_completed_at: Option<DateTime<Utc>>,
    pub last_tasks_sync_failed_at: Option<DateTime<Utc>>,
    pub last_tasks_sync_failure_message: Option<String>,
    pub tasks_sync_failures: u32,
    pub first_notifications_sync_failed_at: Option<DateTime<Utc>>,
    pub first_tasks_sync_failed_at: Option<DateTime<Utc>>,
    pub provider: IntegrationProvider,
    pub registered_oauth_scopes: Vec<String>,
    /// Timestamp set when the billing subsystem auto-paused this connection
    /// because a Paid → Free downgrade put the user over the integration cap.
    /// Distinguishes plan-paused from user-paused connections.
    #[serde(default)]
    pub auto_paused_by_plan_at: Option<DateTime<Utc>>,
    /// The connection's config captured the instant it was plan-paused, so an
    /// upgrade can restore the user's exact pre-pause sync toggles instead of
    /// blanket-enabling everything. Non-`None` exactly when
    /// `auto_paused_by_plan_at` is non-`None` (set and cleared together).
    #[serde(default)]
    pub auto_paused_config_snapshot: Option<IntegrationConnectionConfig>,
    /// Timestamp set when Universal Inbox moved this connection to `Paused`
    /// (its grant revoked at the provider and its credential deleted).
    /// Non-`None` exactly when `status` is `Paused`.
    #[serde(default)]
    pub paused_at: Option<DateTime<Utc>>,
    /// Why Universal Inbox paused this connection. Set and cleared together
    /// with `paused_at`.
    #[serde(default)]
    pub paused_reason: Option<IntegrationConnectionPausedReason>,
}

impl IntegrationConnection {
    pub fn new(
        user_id: UserId,
        config: IntegrationConnectionConfig,
        status: IntegrationConnectionStatus,
    ) -> Self {
        Self {
            id: Uuid::new_v4().into(),
            user_id,
            provider_user_id: None,
            status,
            failure_message: None,
            created_at: Utc::now().with_nanosecond(0).unwrap(),
            updated_at: Utc::now().with_nanosecond(0).unwrap(),
            last_notifications_sync_scheduled_at: None,
            last_notifications_sync_started_at: None,
            last_notifications_sync_completed_at: None,
            last_notifications_sync_failed_at: None,
            last_notifications_sync_failure_message: None,
            notifications_sync_failures: 0,
            last_tasks_sync_scheduled_at: None,
            last_tasks_sync_started_at: None,
            last_tasks_sync_completed_at: None,
            last_tasks_sync_failed_at: None,
            last_tasks_sync_failure_message: None,
            tasks_sync_failures: 0,
            first_notifications_sync_failed_at: None,
            first_tasks_sync_failed_at: None,
            // Using unwrap as None cannot mismatch with the provided config
            provider: IntegrationProvider::new(config, None).unwrap(),
            registered_oauth_scopes: Vec::new(),
            auto_paused_by_plan_at: None,
            auto_paused_config_snapshot: None,
            paused_at: None,
            paused_reason: None,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.status == IntegrationConnectionStatus::Validated
    }

    pub fn is_failing(&self) -> bool {
        self.status == IntegrationConnectionStatus::Failing
    }

    pub fn is_paused(&self) -> bool {
        self.status == IntegrationConnectionStatus::Paused
    }

    /// Whether this integration has stopped feeding the inbox because of
    /// something the user did, in which case its notifications are set aside
    /// until it feeds again.
    ///
    /// Keying off `Created` rather than `!is_connected()` is deliberate: the API
    /// moves connections to `Failing` on its own when a refresh token expires,
    /// so treating `Failing` as set aside would empty a provider's inbox
    /// overnight with no user action. `Created` is only reachable by the user
    /// disconnecting, or by a connection that was never authorized and has no
    /// notifications to begin with. A connection `Paused` for inactivity is a
    /// disconnect Universal Inbox made on behalf of a user who is gone: it is
    /// handled the same way, and reconnecting brings the notifications back.
    /// One paused because it kept failing is not: like `Failing`, nothing the
    /// user did put it there.
    ///
    /// A provider no synchronization could ever restore is left alone: hiding
    /// its notifications would hide them for good.
    pub fn should_set_aside_notifications(&self) -> bool {
        self.provider.can_restore_set_aside_notifications()
            && (self.status == IntegrationConnectionStatus::Created
                || (self.status == IntegrationConnectionStatus::Paused
                    && self.paused_reason == Some(IntegrationConnectionPausedReason::Inactivity))
                || self.provider.are_notifications_muted())
    }

    pub fn is_connected_task_service(&self) -> bool {
        self.is_connected() && self.provider.is_task_service()
    }

    pub fn has_oauth_scopes(&self, scopes: &[String]) -> bool {
        match self.provider.kind() {
            // Todoist's token response does not include a `scope` field, so
            // `registered_oauth_scopes` is always empty; treat the connection as
            // satisfying whatever scopes are requested.
            IntegrationProviderKind::Todoist => true,
            IntegrationProviderKind::Github
            | IntegrationProviderKind::Linear
            | IntegrationProviderKind::GoogleCalendar
            | IntegrationProviderKind::GoogleDrive
            | IntegrationProviderKind::GoogleMail
            | IntegrationProviderKind::Notion
            | IntegrationProviderKind::Slack
            | IntegrationProviderKind::TickTick
            | IntegrationProviderKind::API => scopes
                .iter()
                .all(|scope| self.registered_oauth_scopes.contains(scope)),
        }
    }

    pub fn sync_backoff_delay(
        failures: u32,
        base_delay_seconds: u64,
        max_delay_seconds: u64,
    ) -> TimeDelta {
        if failures == 0 {
            return TimeDelta::zero();
        }
        let exponent = failures.saturating_sub(1);
        let delay_secs = base_delay_seconds
            .saturating_mul(1u64.checked_shl(exponent).unwrap_or(u64::MAX))
            .min(max_delay_seconds);
        TimeDelta::seconds(delay_secs as i64)
    }

    pub fn is_notifications_sync_in_backoff(
        &self,
        base_delay_seconds: u64,
        max_delay_seconds: u64,
    ) -> bool {
        self.is_sync_in_backoff(
            self.notifications_sync_failures,
            self.last_notifications_sync_failed_at,
            base_delay_seconds,
            max_delay_seconds,
        )
    }

    pub fn is_tasks_sync_in_backoff(
        &self,
        base_delay_seconds: u64,
        max_delay_seconds: u64,
    ) -> bool {
        self.is_sync_in_backoff(
            self.tasks_sync_failures,
            self.last_tasks_sync_failed_at,
            base_delay_seconds,
            max_delay_seconds,
        )
    }

    fn is_sync_in_backoff(
        &self,
        failures: u32,
        last_failed_at: Option<DateTime<Utc>>,
        base_delay_seconds: u64,
        max_delay_seconds: u64,
    ) -> bool {
        if failures == 0 {
            return false;
        }
        let Some(failed_at) = last_failed_at else {
            return false;
        };
        let backoff = Self::sync_backoff_delay(failures, base_delay_seconds, max_delay_seconds);
        Utc::now() < failed_at + backoff
    }

    pub fn has_exceeded_failure_window(
        first_failed_at: Option<DateTime<Utc>>,
        window_hours: i64,
    ) -> bool {
        let Some(first_failed) = first_failed_at else {
            return false;
        };
        Utc::now() - first_failed > TimeDelta::hours(window_hours)
    }

    pub fn is_notifications_sync_degraded(&self) -> bool {
        self.status == IntegrationConnectionStatus::Validated
            && self.notifications_sync_failures > 0
    }

    pub fn is_tasks_sync_degraded(&self) -> bool {
        self.status == IntegrationConnectionStatus::Validated && self.tasks_sync_failures > 0
    }

    pub fn is_sync_degraded(&self) -> bool {
        self.is_notifications_sync_degraded() || self.is_tasks_sync_degraded()
    }

    pub fn is_syncing_notifications(&self) -> bool {
        if !self.is_connected() {
            return false;
        }
        let Some(scheduled_at) = self.last_notifications_sync_scheduled_at else {
            return false;
        };
        let Some(completed_at) = self.last_notifications_sync_completed_at else {
            return true;
        };
        scheduled_at > completed_at
    }

    pub fn is_syncing_tasks(&self) -> bool {
        if !self.is_connected() {
            return false;
        }
        let Some(scheduled_at) = self.last_tasks_sync_scheduled_at else {
            return false;
        };
        let Some(completed_at) = self.last_tasks_sync_completed_at else {
            return true;
        };
        scheduled_at > completed_at
    }

    pub fn is_syncing(&self) -> bool {
        self.is_syncing_notifications() || self.is_syncing_tasks()
    }
}

#[serde_as]
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq)]
pub struct IntegrationConnectionCreation {
    pub provider_kind: IntegrationProviderKind,
}

#[derive(
    Debug,
    Serialize,
    Deserialize,
    PartialEq,
    Clone,
    Copy,
    Eq,
    EnumString,
    Display,
    EnumIter,
    IntoStaticStr,
    Hash,
)]
pub enum IntegrationConnectionStatus {
    Created,
    Validated,
    Failing,
    Paused,
}

#[derive(
    Debug,
    Serialize,
    Deserialize,
    PartialEq,
    Clone,
    Copy,
    Eq,
    EnumString,
    Display,
    EnumIter,
    IntoStaticStr,
    Hash,
)]
pub enum IntegrationConnectionPausedReason {
    /// The user has not used Universal Inbox for longer than the
    /// configured inactivity threshold.
    Inactivity,
    /// The connection, of any OAuth provider, has been `Failing` for
    /// longer than the configured threshold, while its grant may still
    /// have been valid at the provider.
    LongFailing,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Copy, Clone, Eq, Hash, schemars::JsonSchema)]
#[serde(transparent)]
pub struct IntegrationConnectionId(pub Uuid);

impl fmt::Display for IntegrationConnectionId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<Uuid> for IntegrationConnectionId {
    fn from(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

impl From<IntegrationConnectionId> for Uuid {
    fn from(integration_connection_id: IntegrationConnectionId) -> Self {
        integration_connection_id.0
    }
}

impl TryFrom<String> for IntegrationConnectionId {
    type Error = uuid::Error;

    fn try_from(uuid: String) -> Result<Self, Self::Error> {
        Ok(Self(Uuid::parse_str(&uuid)?))
    }
}

impl FromStr for IntegrationConnectionId {
    type Err = uuid::Error;

    fn from_str(uuid: &str) -> Result<Self, Self::Err> {
        Ok(Self(Uuid::parse_str(uuid)?))
    }
}

#[cfg(test)]
mod tests {
    use self::integrations::todoist::TodoistConfig;

    use super::*;

    use chrono::Duration;
    use pretty_assertions::assert_eq;
    use rstest::*;

    #[fixture]
    fn connection() -> IntegrationConnection {
        IntegrationConnection::new(
            Uuid::new_v4().into(),
            IntegrationConnectionConfig::Todoist(TodoistConfig::default()),
            IntegrationConnectionStatus::Created,
        )
    }

    #[rstest]
    fn test_is_syncing_notifications_not_connected(connection: IntegrationConnection) {
        assert_eq!(connection.is_syncing(), false);
    }

    #[rstest]
    fn test_is_syncing_notifications_not_scheduled(mut connection: IntegrationConnection) {
        connection.status = IntegrationConnectionStatus::Validated;
        assert_eq!(connection.is_syncing(), false);
    }

    #[rstest]
    fn test_is_syncing_notifications_not_completed(mut connection: IntegrationConnection) {
        connection.status = IntegrationConnectionStatus::Validated;
        connection.last_notifications_sync_scheduled_at = Some(Utc::now());
        assert_eq!(connection.is_syncing(), true);
    }

    #[rstest]
    fn test_is_syncing_notifications_yet_completed(mut connection: IntegrationConnection) {
        connection.status = IntegrationConnectionStatus::Validated;
        connection.last_notifications_sync_scheduled_at = Some(Utc::now());
        connection.last_notifications_sync_completed_at = Some(Utc::now() - Duration::seconds(1));
        assert_eq!(connection.is_syncing(), true);
    }

    #[rstest]
    fn test_is_syncing_notifications_completed(mut connection: IntegrationConnection) {
        connection.status = IntegrationConnectionStatus::Validated;
        connection.last_notifications_sync_scheduled_at = Some(Utc::now());
        connection.last_notifications_sync_completed_at = Some(Utc::now());
        assert_eq!(connection.is_syncing(), false);
    }

    #[rstest]
    fn test_is_syncing_tasks_not_connected(connection: IntegrationConnection) {
        assert_eq!(connection.is_syncing(), false);
    }

    #[rstest]
    fn test_is_syncing_tasks_not_scheduled(mut connection: IntegrationConnection) {
        connection.status = IntegrationConnectionStatus::Validated;
        assert_eq!(connection.is_syncing(), false);
    }

    #[rstest]
    fn test_is_syncing_tasks_not_completed(mut connection: IntegrationConnection) {
        connection.status = IntegrationConnectionStatus::Validated;
        connection.last_tasks_sync_scheduled_at = Some(Utc::now());
        assert_eq!(connection.is_syncing(), true);
    }

    #[rstest]
    fn test_is_syncing_tasks_yet_completed(mut connection: IntegrationConnection) {
        connection.status = IntegrationConnectionStatus::Validated;
        connection.last_tasks_sync_scheduled_at = Some(Utc::now());
        connection.last_tasks_sync_completed_at = Some(Utc::now() - Duration::seconds(1));
        assert_eq!(connection.is_syncing(), true);
    }

    #[rstest]
    fn test_is_syncing_tasks_completed(mut connection: IntegrationConnection) {
        connection.status = IntegrationConnectionStatus::Validated;
        connection.last_tasks_sync_scheduled_at = Some(Utc::now());
        connection.last_tasks_sync_completed_at = Some(Utc::now());
        assert_eq!(connection.is_syncing(), false);
    }

    #[rstest]
    #[case(0, 120, 3600, 0)]
    #[case(1, 120, 3600, 120)]
    #[case(2, 120, 3600, 240)]
    #[case(3, 120, 3600, 480)]
    #[case(4, 120, 3600, 960)]
    #[case(5, 120, 3600, 1920)]
    #[case(6, 120, 3600, 3600)]
    #[case(7, 120, 3600, 3600)]
    #[case(100, 120, 3600, 3600)]
    fn test_sync_backoff_delay(
        #[case] failures: u32,
        #[case] base: u64,
        #[case] max: u64,
        #[case] expected_secs: i64,
    ) {
        assert_eq!(
            IntegrationConnection::sync_backoff_delay(failures, base, max),
            TimeDelta::seconds(expected_secs)
        );
    }

    #[rstest]
    fn test_is_notifications_sync_in_backoff_within_window(mut connection: IntegrationConnection) {
        connection.notifications_sync_failures = 2;
        connection.last_notifications_sync_failed_at = Some(Utc::now() - Duration::seconds(60));
        assert!(connection.is_notifications_sync_in_backoff(120, 3600));
    }

    #[rstest]
    fn test_is_notifications_sync_in_backoff_past_window(mut connection: IntegrationConnection) {
        connection.notifications_sync_failures = 2;
        connection.last_notifications_sync_failed_at = Some(Utc::now() - Duration::seconds(300));
        assert!(!connection.is_notifications_sync_in_backoff(120, 3600));
    }

    #[rstest]
    fn test_is_notifications_sync_in_backoff_no_failures(connection: IntegrationConnection) {
        assert!(!connection.is_notifications_sync_in_backoff(120, 3600));
    }

    #[rstest]
    fn test_is_sync_degraded_validated_with_failures(mut connection: IntegrationConnection) {
        connection.status = IntegrationConnectionStatus::Validated;
        connection.notifications_sync_failures = 3;
        assert!(connection.is_sync_degraded());
    }

    #[rstest]
    fn test_is_sync_degraded_failing_status(mut connection: IntegrationConnection) {
        connection.status = IntegrationConnectionStatus::Failing;
        connection.notifications_sync_failures = 3;
        assert!(!connection.is_sync_degraded());
    }

    #[rstest]
    fn test_is_sync_degraded_no_failures(mut connection: IntegrationConnection) {
        connection.status = IntegrationConnectionStatus::Validated;
        assert!(!connection.is_sync_degraded());
    }

    #[rstest]
    fn test_has_exceeded_failure_window_exceeded() {
        let first_failed = Some(Utc::now() - Duration::hours(49));
        assert!(IntegrationConnection::has_exceeded_failure_window(
            first_failed,
            48
        ));
    }

    #[rstest]
    fn test_has_exceeded_failure_window_not_exceeded() {
        let first_failed = Some(Utc::now() - Duration::hours(47));
        assert!(!IntegrationConnection::has_exceeded_failure_window(
            first_failed,
            48
        ));
    }

    #[rstest]
    #[case::created(IntegrationConnectionStatus::Created, None, true)]
    #[case::paused_for_inactivity(
        IntegrationConnectionStatus::Paused,
        Some(IntegrationConnectionPausedReason::Inactivity),
        true
    )]
    #[case::paused_for_long_failing(
        IntegrationConnectionStatus::Paused,
        Some(IntegrationConnectionPausedReason::LongFailing),
        false
    )]
    #[case::validated(IntegrationConnectionStatus::Validated, None, false)]
    #[case::failing(IntegrationConnectionStatus::Failing, None, false)]
    fn test_should_set_aside_notifications_per_status(
        mut connection: IntegrationConnection,
        #[case] status: IntegrationConnectionStatus,
        #[case] paused_reason: Option<IntegrationConnectionPausedReason>,
        #[case] expected: bool,
    ) {
        connection.status = status;
        connection.paused_reason = paused_reason;
        assert_eq!(connection.should_set_aside_notifications(), expected);
    }

    #[rstest]
    fn test_paused_connection_is_not_connected(mut connection: IntegrationConnection) {
        connection.status = IntegrationConnectionStatus::Paused;
        assert!(connection.is_paused());
        assert!(!connection.is_connected());
        assert!(!connection.is_syncing());
    }

    #[rstest]
    fn test_has_exceeded_failure_window_none() {
        assert!(!IntegrationConnection::has_exceeded_failure_window(
            None, 48
        ));
    }
}

#[cfg(test)]
mod enum_string_forms_tests {
    use super::*;
    use crate::utils::enum_string_forms::assert_enum_string_forms;

    #[test]
    fn integration_connection_status_keeps_its_string_forms() {
        assert_enum_string_forms::<IntegrationConnectionStatus>(&[
            "Created",
            "Validated",
            "Failing",
            "Paused",
        ]);
    }

    #[test]
    fn integration_connection_paused_reason_keeps_its_string_forms() {
        assert_enum_string_forms::<IntegrationConnectionPausedReason>(&[
            "Inactivity",
            "LongFailing",
        ]);
    }
}
