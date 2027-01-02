//! The traits an integration implements, one implementation per type `T` of item it owns.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};

use universal_inbox::{
    notification::{Notification, NotificationSource},
    task::{
        CreateOrUpdateTaskRequest, ProjectSummary, TaskCreation, TaskCreationConfig,
        service::TaskPatch,
    },
    third_party::item::{ThirdPartyItem, ThirdPartyItemKind},
    user::UserId,
};

use crate::{error::IntegrationError, oauth2::AccessToken};

/// Fetches the items of type `T` from the provider.
#[async_trait]
pub trait ThirdPartyItemSourceService<T> {
    /// The error of the host application or of the integration.
    type Error: Into<IntegrationError>;

    /// The items of the user, only those changed since `last_sync_completed_at` when the
    /// synchronization is incremental.
    async fn fetch_items(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        last_sync_completed_at: Option<DateTime<Utc>>,
    ) -> Result<Vec<ThirdPartyItem>, Self::Error>;

    /// Whether [`Self::fetch_items`] leaves out the items that did not change.
    fn is_sync_incremental(&self) -> bool;

    /// The kind of the fetched items.
    fn get_third_party_item_source_kind(&self) -> ThirdPartyItemKind;
}

/// Turns items of type `T` into notifications, and applies changes to them at the provider.
#[async_trait]
pub trait ThirdPartyNotificationSourceService<T>: NotificationSource {
    /// The error of the host application or of the integration.
    type Error: Into<IntegrationError>;

    /// The notification of an item, `source` being its typed data.
    async fn third_party_item_into_notification(
        &self,
        source: &T,
        source_third_party_item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<Box<Notification>, Self::Error>;

    /// Deletes the notification at the provider.
    async fn delete_notification_from_source(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        source_item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), Self::Error>;

    /// Stops the notifications about this item at the provider.
    async fn unsubscribe_notification_from_source(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        source_item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), Self::Error>;

    /// Snoozes the notification at the provider.
    async fn snooze_notification_from_source(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        source_item: &ThirdPartyItem,
        snoozed_until_at: DateTime<Utc>,
        user_id: UserId,
    ) -> Result<(), Self::Error>;
}

/// Turns items of type `T` into tasks, and applies changes to them at the provider.
#[async_trait]
pub trait ThirdPartyTaskService<T> {
    /// The error of the host application or of the integration.
    type Error: Into<IntegrationError>;

    /// The task of an item, `source` being its typed data.
    async fn third_party_item_into_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        source: &T,
        source_third_party_item: &ThirdPartyItem,
        task_creation_config: Option<TaskCreationConfig>,
        user_id: UserId,
    ) -> Result<Box<CreateOrUpdateTaskRequest>, Self::Error>;

    /// Deletes the task at the provider.
    async fn delete_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), Self::Error>;

    /// Completes the task at the provider.
    async fn complete_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), Self::Error>;

    /// Reopens the task at the provider.
    async fn uncomplete_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), Self::Error>;

    /// Applies `patch` to the task at the provider.
    async fn update_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: &ThirdPartyItem,
        patch: &TaskPatch,
        user_id: UserId,
    ) -> Result<(), Self::Error>;
}

/// Creates tasks at the provider, as items of type `T`.
#[async_trait]
pub trait ThirdPartyTaskSourceService<T> {
    /// The error of the host application or of the integration.
    type Error: Into<IntegrationError>;

    /// Creates a task and returns it as the provider stored it.
    async fn create_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task: &TaskCreation,
        user_id: UserId,
    ) -> Result<T, Self::Error>;

    /// The projects whose name matches `matches`.
    async fn search_projects(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        matches: &str,
        user_id: UserId,
    ) -> Result<Vec<ProjectSummary>, Self::Error>;

    /// The project named `project_name`, created when it does not exist.
    async fn get_or_create_project(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        project_name: &str,
        user_id: UserId,
        access_token: Option<&AccessToken>,
    ) -> Result<ProjectSummary, Self::Error>;
}
