use std::{fmt, str::FromStr};

use anyhow::anyhow;
use chrono::{DateTime, Utc};
use clap::ValueEnum;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use strum::{Display, EnumIter, EnumString, IntoStaticStr};
use url::Url;
use uuid::Uuid;

use crate::{
    HasHtmlUrl,
    integration_connection::provider::{IntegrationProviderKind, IntegrationProviderSource},
    task::{Task, TaskId, TaskSummaryWithStatus},
    third_party::item::{ThirdPartyItem, ThirdPartyItemSourceKind},
    user::UserId,
};

pub mod service;

#[serde_as]
#[derive(Debug, Serialize, Deserialize, Clone, JsonSchema)]
pub struct Notification {
    pub id: NotificationId,
    pub title: String,
    pub status: NotificationStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_read_at: Option<DateTime<Utc>>,
    pub snoozed_until: Option<DateTime<Utc>>,
    pub user_id: UserId,
    pub task_id: Option<TaskId>,
    pub kind: NotificationSourceKind,
    pub source_item: ThirdPartyItem,
}

impl PartialEq for Notification {
    fn eq(&self, other: &Self) -> bool {
        self.title == other.title
            && self.status == other.status
            && self.last_read_at == other.last_read_at
            && self.user_id == other.user_id
            && self.task_id == other.task_id
            && self.kind == other.kind
            && self.source_item.id == other.source_item.id
    }
}

impl HasHtmlUrl for Notification {
    fn get_html_url(&self) -> Url {
        self.source_item.get_html_url()
    }
}

#[serde_as]
#[derive(Debug, Serialize, Deserialize, Clone, JsonSchema)]
pub struct NotificationWithTask {
    pub id: NotificationId,
    pub title: String,
    pub status: NotificationStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_read_at: Option<DateTime<Utc>>,
    pub snoozed_until: Option<DateTime<Utc>>,
    pub user_id: UserId,
    pub task: Option<Task>,
    pub kind: NotificationSourceKind,
    pub source_item: ThirdPartyItem,
}

impl PartialEq for NotificationWithTask {
    fn eq(&self, other: &Self) -> bool {
        self.title == other.title
            && self.status == other.status
            && self.last_read_at == other.last_read_at
            && self.user_id == other.user_id
            && self.task.as_ref().map(|t| t.id) == other.task.as_ref().map(|t| t.id)
            && self.kind == other.kind
            && self.source_item.id == other.source_item.id
    }
}

impl HasHtmlUrl for NotificationWithTask {
    fn get_html_url(&self) -> Url {
        match &self {
            NotificationWithTask {
                kind: NotificationSourceKind::Todoist,
                task: Some(task),
                ..
            } => task.get_html_url(),
            _ => Notification::from(self.clone()).get_html_url(),
        }
    }
}

#[serde_as]
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, JsonSchema)]
pub struct NotificationWithTaskSummary {
    pub id: NotificationId,
    pub title: String,
    pub status: NotificationStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_read_at: Option<DateTime<Utc>>,
    pub snoozed_until: Option<DateTime<Utc>>,
    pub user_id: UserId,
    pub task: Option<TaskSummaryWithStatus>,
    pub kind: NotificationSourceKind,
}

impl From<NotificationWithTask> for NotificationWithTaskSummary {
    fn from(n: NotificationWithTask) -> Self {
        Self {
            id: n.id,
            title: n.title,
            status: n.status,
            created_at: n.created_at,
            updated_at: n.updated_at,
            last_read_at: n.last_read_at,
            snoozed_until: n.snoozed_until,
            user_id: n.user_id,
            task: n.task.map(TaskSummaryWithStatus::from),
            kind: n.kind,
        }
    }
}

impl From<Notification> for NotificationWithTaskSummary {
    fn from(n: Notification) -> Self {
        Self {
            id: n.id,
            title: n.title,
            status: n.status,
            created_at: n.created_at,
            updated_at: n.updated_at,
            last_read_at: n.last_read_at,
            snoozed_until: n.snoozed_until,
            user_id: n.user_id,
            task: None,
            kind: n.kind,
        }
    }
}

impl From<NotificationWithTask> for Notification {
    fn from(notification: NotificationWithTask) -> Self {
        notification.into_notification()
    }
}

impl NotificationWithTask {
    pub fn build(notification: &Notification, task: Option<Task>) -> Self {
        NotificationWithTask {
            id: notification.id,
            title: notification.title.clone(),
            status: notification.status,
            created_at: notification.created_at,
            updated_at: notification.updated_at,
            last_read_at: notification.last_read_at,
            snoozed_until: notification.snoozed_until,
            user_id: notification.user_id,
            source_item: notification.source_item.clone(),
            kind: notification.kind,
            task,
        }
    }

    pub fn is_built_from_task(&self) -> bool {
        matches!(
            self.kind,
            NotificationSourceKind::Todoist | NotificationSourceKind::TickTick
        )
    }

    pub fn into_notification(self) -> Notification {
        Notification {
            id: self.id,
            title: self.title.clone(),
            status: self.status,
            created_at: self.created_at,
            updated_at: self.updated_at,
            last_read_at: self.last_read_at,
            snoozed_until: self.snoozed_until,
            user_id: self.user_id,
            task_id: self.task.as_ref().map(|task| task.id),
            kind: self.kind,
            source_item: self.source_item,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Copy, Clone, Eq, Hash, JsonSchema)]
#[serde(transparent)]
pub struct NotificationId(pub Uuid);

impl fmt::Display for NotificationId {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<Uuid> for NotificationId {
    fn from(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

impl From<NotificationId> for Uuid {
    fn from(id: NotificationId) -> Self {
        id.0
    }
}

impl FromStr for NotificationId {
    type Err = uuid::Error;

    fn from_str(uuid: &str) -> Result<Self, Self::Err> {
        Ok(Self(Uuid::parse_str(uuid)?))
    }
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
    JsonSchema,
)]
pub enum NotificationStatus {
    Unread,
    Read,
    Deleted,
    Unsubscribed,
}

// tag: New notification integration
// Synchronization sources for notifications
#[derive(
    Serialize,
    Deserialize,
    Copy,
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    ValueEnum,
    Debug,
    EnumString,
    Display,
    EnumIter,
    IntoStaticStr,
    JsonSchema,
)]
pub enum NotificationSyncSourceKind {
    Github,
    Linear,
    GoogleMail,
    GoogleDrive,
    Notion,
    Slack,
    Todoist,
    TickTick,
}

// tag: New notification integration
// notification sources, either direct or from tasks
#[derive(
    Serialize,
    Deserialize,
    Copy,
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    ValueEnum,
    Debug,
    EnumString,
    Display,
    EnumIter,
    IntoStaticStr,
    JsonSchema,
)]
pub enum NotificationSourceKind {
    Github,
    Todoist,
    TickTick,
    Linear,
    GoogleMail,
    GoogleCalendar,
    GoogleDrive,
    Notion,
    Slack,
    API,
}

impl TryFrom<ThirdPartyItemSourceKind> for NotificationSourceKind {
    type Error = anyhow::Error;

    fn try_from(source_kind: ThirdPartyItemSourceKind) -> Result<Self, Self::Error> {
        match source_kind {
            ThirdPartyItemSourceKind::Todoist => Ok(Self::Todoist),
            ThirdPartyItemSourceKind::TickTick => Ok(Self::TickTick),
            ThirdPartyItemSourceKind::GithubNotification => Ok(Self::Github),
            ThirdPartyItemSourceKind::LinearNotification => Ok(Self::Linear),
            ThirdPartyItemSourceKind::GoogleMailThread => Ok(Self::GoogleMail),
            ThirdPartyItemSourceKind::GoogleDriveComment => Ok(Self::GoogleDrive),
            ThirdPartyItemSourceKind::NotionComment | ThirdPartyItemSourceKind::NotionBlock => {
                Ok(Self::Notion)
            }
            ThirdPartyItemSourceKind::SlackReaction | ThirdPartyItemSourceKind::SlackThread => {
                Ok(Self::Slack)
            }
            ThirdPartyItemSourceKind::WebPage => Ok(Self::API),
            _ => Err(anyhow!(
                "ThirdPartyItemSourceKind {source_kind} is not a valid NotificationSourceKind"
            )),
        }
    }
}

impl TryFrom<IntegrationProviderKind> for NotificationSyncSourceKind {
    type Error = anyhow::Error;

    // tag: New notification integration
    fn try_from(provider_kind: IntegrationProviderKind) -> Result<Self, Self::Error> {
        match provider_kind {
            IntegrationProviderKind::Github => Ok(Self::Github),
            IntegrationProviderKind::Linear => Ok(Self::Linear),
            IntegrationProviderKind::GoogleMail => Ok(Self::GoogleMail),
            IntegrationProviderKind::GoogleDrive => Ok(Self::GoogleDrive),
            IntegrationProviderKind::Notion => Ok(Self::Notion),
            IntegrationProviderKind::Slack => Ok(Self::Slack),
            IntegrationProviderKind::Todoist => Ok(Self::Todoist),
            IntegrationProviderKind::TickTick => Ok(Self::TickTick),
            _ => Err(anyhow!(
                "IntegrationProviderKind {provider_kind} is not a valid NotificationSyncSourceKind"
            )),
        }
    }
}

impl From<NotificationSyncSourceKind> for IntegrationProviderKind {
    // tag: New notification integration
    fn from(sync_source_kind: NotificationSyncSourceKind) -> Self {
        match sync_source_kind {
            NotificationSyncSourceKind::Github => IntegrationProviderKind::Github,
            NotificationSyncSourceKind::Linear => IntegrationProviderKind::Linear,
            NotificationSyncSourceKind::GoogleMail => IntegrationProviderKind::GoogleMail,
            NotificationSyncSourceKind::GoogleDrive => IntegrationProviderKind::GoogleDrive,
            NotificationSyncSourceKind::Notion => IntegrationProviderKind::Notion,
            NotificationSyncSourceKind::Slack => IntegrationProviderKind::Slack,
            NotificationSyncSourceKind::Todoist => IntegrationProviderKind::Todoist,
            NotificationSyncSourceKind::TickTick => IntegrationProviderKind::TickTick,
        }
    }
}

impl TryFrom<NotificationSyncSourceKind> for crate::task::TaskSyncSourceKind {
    type Error = anyhow::Error;

    fn try_from(source: NotificationSyncSourceKind) -> Result<Self, Self::Error> {
        match source {
            NotificationSyncSourceKind::Todoist => Ok(crate::task::TaskSyncSourceKind::Todoist),
            NotificationSyncSourceKind::TickTick => Ok(crate::task::TaskSyncSourceKind::TickTick),
            other => Err(anyhow!(
                "NotificationSyncSourceKind {other} does not have a matching TaskSyncSourceKind"
            )),
        }
    }
}

impl TryFrom<IntegrationProviderKind> for NotificationSourceKind {
    type Error = ();

    // tag: New notification integration
    fn try_from(provider_kind: IntegrationProviderKind) -> Result<Self, Self::Error> {
        match provider_kind {
            IntegrationProviderKind::Github => Ok(Self::Github),
            IntegrationProviderKind::Linear => Ok(Self::Linear),
            IntegrationProviderKind::GoogleMail => Ok(Self::GoogleMail),
            IntegrationProviderKind::GoogleCalendar => Ok(Self::GoogleCalendar),
            IntegrationProviderKind::GoogleDrive => Ok(Self::GoogleDrive),
            IntegrationProviderKind::Notion => Ok(Self::Notion),
            IntegrationProviderKind::Todoist => Ok(Self::Todoist),
            IntegrationProviderKind::TickTick => Ok(Self::TickTick),
            IntegrationProviderKind::Slack => Ok(Self::Slack),
            _ => Err(()),
        }
    }
}

impl From<NotificationSourceKind> for IntegrationProviderKind {
    // tag: New notification integration
    fn from(kind: NotificationSourceKind) -> Self {
        match kind {
            NotificationSourceKind::Github => Self::Github,
            NotificationSourceKind::Linear => Self::Linear,
            NotificationSourceKind::GoogleMail => Self::GoogleMail,
            NotificationSourceKind::GoogleCalendar => Self::GoogleCalendar,
            NotificationSourceKind::GoogleDrive => Self::GoogleDrive,
            NotificationSourceKind::Notion => Self::Notion,
            NotificationSourceKind::Todoist => Self::Todoist,
            NotificationSourceKind::TickTick => Self::TickTick,
            NotificationSourceKind::Slack => Self::Slack,
            NotificationSourceKind::API => Self::API,
        }
    }
}

pub trait NotificationSource: IntegrationProviderSource {
    fn get_notification_source_kind(&self) -> NotificationSourceKind;
    fn is_supporting_snoozed_notifications(&self) -> bool;
}

#[derive(
    Copy, Clone, PartialEq, Default, Debug, Display, EnumString, Serialize, Deserialize, JsonSchema,
)]
pub enum NotificationListOrder {
    #[default]
    UpdatedAtAsc,
    UpdatedAtDesc,
}

#[cfg(test)]
mod enum_string_forms_tests {
    use super::*;
    use crate::utils::enum_string_forms::assert_enum_string_forms;

    #[test]
    fn notification_status_keeps_its_string_forms() {
        assert_enum_string_forms::<NotificationStatus>(&[
            "Unread",
            "Read",
            "Deleted",
            "Unsubscribed",
        ]);
    }

    #[test]
    fn notification_sync_source_kind_keeps_its_string_forms() {
        assert_enum_string_forms::<NotificationSyncSourceKind>(&[
            "Github",
            "Linear",
            "GoogleMail",
            "GoogleDrive",
            "Notion",
            "Slack",
            "Todoist",
            "TickTick",
        ]);
    }

    #[test]
    fn notification_source_kind_keeps_its_string_forms() {
        assert_enum_string_forms::<NotificationSourceKind>(&[
            "Github",
            "Todoist",
            "TickTick",
            "Linear",
            "GoogleMail",
            "GoogleCalendar",
            "GoogleDrive",
            "Notion",
            "Slack",
            "API",
        ]);
    }
}
