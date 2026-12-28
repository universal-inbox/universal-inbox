use serde::{Deserialize, Serialize};

use crate::{
    IntegrationEnum,
    integration_connection::{
        integrations::{
            github::GithubConfig, google_calendar::GoogleCalendarConfig,
            google_drive::GoogleDriveConfig, google_mail::GoogleMailConfig, linear::LinearConfig,
            notion::NotionConfig, slack::SlackConfig, ticktick::TickTickConfig,
            todoist::TodoistConfig,
        },
        provider::IntegrationProviderKind,
    },
    notification::NotificationSourceKind,
};

// tag: New notification integration
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq)]
#[serde(tag = "type", content = "content")]
pub enum IntegrationConnectionConfig {
    GoogleCalendar(GoogleCalendarConfig),
    GoogleDrive(GoogleDriveConfig),
    GoogleMail(GoogleMailConfig),
    Todoist(TodoistConfig),
    Linear(LinearConfig),
    Github(GithubConfig),
    Notion(NotionConfig),
    Slack(SlackConfig),
    TickTick(TickTickConfig),
    API,
}

impl IntegrationEnum for IntegrationConnectionConfig {}

impl IntegrationConnectionConfig {
    pub fn kind(&self) -> IntegrationProviderKind {
        match self {
            Self::GoogleCalendar(_) => IntegrationProviderKind::GoogleCalendar,
            Self::GoogleDrive(_) => IntegrationProviderKind::GoogleDrive,
            Self::GoogleMail(_) => IntegrationProviderKind::GoogleMail,
            Self::Todoist(_) => IntegrationProviderKind::Todoist,
            Self::Linear(_) => IntegrationProviderKind::Linear,
            Self::Github(_) => IntegrationProviderKind::Github,
            Self::Notion(_) => IntegrationProviderKind::Notion,
            Self::Slack(_) => IntegrationProviderKind::Slack,
            Self::TickTick(_) => IntegrationProviderKind::TickTick,
            Self::API => IntegrationProviderKind::API,
        }
    }

    pub fn notification_source_kind(&self) -> Option<NotificationSourceKind> {
        match self {
            Self::GoogleCalendar(_) => Some(NotificationSourceKind::GoogleCalendar),
            Self::GoogleDrive(_) => Some(NotificationSourceKind::GoogleDrive),
            Self::GoogleMail(_) => Some(NotificationSourceKind::GoogleMail),
            Self::Todoist(_) => Some(NotificationSourceKind::Todoist),
            Self::Linear(_) => Some(NotificationSourceKind::Linear),
            Self::Github(_) => Some(NotificationSourceKind::Github),
            Self::Notion(_) => Some(NotificationSourceKind::Notion),
            Self::Slack(_) => Some(NotificationSourceKind::Slack),
            Self::TickTick(_) => Some(NotificationSourceKind::TickTick),
            Self::API => Some(NotificationSourceKind::API),
        }
    }
}
