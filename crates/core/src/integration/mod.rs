//! What an integration is for the host application: its [`Capabilities`], behind object-safe
//! traits that hide the type of the items it owns.
//!
//! Integrations implement the typed traits of [`source`]; [`Erased`] turns them into the traits
//! below.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};

use universal_inbox::{
    integration_connection::provider::IntegrationProviderKind,
    notification::{Notification, NotificationSourceKind},
    task::{
        CreateOrUpdateTaskRequest, ProjectSummary, TaskCreation, TaskCreationConfig,
        service::TaskPatch,
    },
    third_party::item::{ThirdPartyItem, ThirdPartyItemData, ThirdPartyItemKind},
    user::UserId,
};

use crate::{
    error::IntegrationError,
    oauth2::{AccessToken, provider::OAuth2Provider},
};

mod erased;
pub mod source;

pub use erased::Erased;

/// An integration, as the host application registers it.
///
/// No method has a default: an integration states everything it does and does not do.
pub trait Integration: Send + Sync + 'static {
    /// The provider it connects to.
    fn kind(&self) -> IntegrationProviderKind;
    /// Its key in the settings: `[integrations.<key>]`.
    fn settings_key(&self) -> &'static str;
    /// What it can do.
    fn capabilities(&self) -> Capabilities;
}

/// What an integration can do.
///
/// It has no `Default`, so that a new capability has to be answered by every integration.
pub struct Capabilities {
    /// Connects users with OAuth2.
    pub oauth2: Option<Arc<dyn OAuth2Provider>>,
    /// Fetches the items that become notifications.
    pub notification_sync: Option<Arc<dyn ItemSync>>,
    /// Fetches the items that become tasks.
    pub task_sync: Option<Arc<dyn ItemSync>>,
    /// The kinds of items it owns.
    pub items: Vec<ItemHandlers>,
    /// Creates tasks at the provider.
    pub task_creator: Option<Arc<dyn TaskCreator>>,
    /// Handles the events the provider sends.
    pub webhook: Option<Arc<dyn WebhookHandler>>,
}

/// What an integration does with one kind of item.
pub struct ItemHandlers {
    /// The kind of item.
    pub kind: ThirdPartyItemKind,
    /// Turns the item into a notification.
    pub notification: Option<Arc<dyn NotificationItemHandler>>,
    /// Turns the item into a task.
    pub task: Option<Arc<dyn TaskItemHandler>>,
}

/// Fetches items from the provider.
#[async_trait]
pub trait ItemSync: Send + Sync {
    /// The kind of the fetched items.
    fn item_kind(&self) -> ThirdPartyItemKind;

    /// Whether [`Self::fetch_items`] leaves out the items that did not change.
    fn is_incremental(&self) -> bool;

    /// The items of the user, only those changed since `last_sync_completed_at` when the
    /// synchronization is incremental.
    async fn fetch_items(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        last_sync_completed_at: Option<DateTime<Utc>>,
    ) -> Result<Vec<ThirdPartyItem>, IntegrationError>;
}

/// Turns items into notifications, and applies changes to them at the provider.
#[async_trait]
pub trait NotificationItemHandler: Send + Sync {
    /// The source of the notifications.
    fn source_kind(&self) -> NotificationSourceKind;

    /// Whether the provider can snooze a notification.
    fn supports_snooze(&self) -> bool;

    /// The notification of an item.
    async fn build_notification(
        &self,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<Box<Notification>, IntegrationError>;

    /// Deletes the notification at the provider.
    async fn delete(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), IntegrationError>;

    /// Stops the notifications about this item at the provider.
    async fn unsubscribe(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), IntegrationError>;

    /// Snoozes the notification at the provider.
    async fn snooze(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        snoozed_until_at: DateTime<Utc>,
        user_id: UserId,
    ) -> Result<(), IntegrationError>;
}

/// Turns items into tasks, and applies changes to them at the provider.
#[async_trait]
pub trait TaskItemHandler: Send + Sync {
    /// The task of an item.
    async fn build_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        task_creation_config: Option<TaskCreationConfig>,
        user_id: UserId,
    ) -> Result<Box<CreateOrUpdateTaskRequest>, IntegrationError>;

    /// Deletes the task at the provider.
    async fn delete(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), IntegrationError>;

    /// Completes the task at the provider.
    async fn complete(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), IntegrationError>;

    /// Reopens the task at the provider.
    async fn uncomplete(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), IntegrationError>;

    /// Applies `patch` to the task at the provider.
    async fn update(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        patch: &TaskPatch,
        user_id: UserId,
    ) -> Result<(), IntegrationError>;
}

/// Creates tasks at the provider.
#[async_trait]
pub trait TaskCreator: Send + Sync {
    /// Creates a task and returns it as the provider stored it.
    async fn create_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task: &TaskCreation,
        user_id: UserId,
    ) -> Result<ThirdPartyItemData, IntegrationError>;

    /// The projects whose name matches `matches`.
    async fn search_projects(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        matches: &str,
        user_id: UserId,
    ) -> Result<Vec<ProjectSummary>, IntegrationError>;

    /// The project named `project_name`, created when it does not exist.
    async fn get_or_create_project(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        project_name: &str,
        user_id: UserId,
        access_token: Option<&AccessToken>,
    ) -> Result<ProjectSummary, IntegrationError>;
}

/// Handles the events the provider sends.
#[async_trait]
pub trait WebhookHandler: Send + Sync {
    /// Handles one event, whose signature the host application has verified.
    async fn handle_event(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        event: &serde_json::Value,
    ) -> Result<(), IntegrationError>;
}
