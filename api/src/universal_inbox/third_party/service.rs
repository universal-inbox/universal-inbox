use std::{
    fmt::Debug,
    sync::{Arc, Weak},
};

use anyhow::{Context, anyhow};
use chrono::{DateTime, Utc};
use log::debug;
use sqlx::{PgConnection, Postgres, Transaction, pool::PoolConnection};
use tokio::sync::RwLock;

use universal_inbox::{
    integration_connection::{
        IntegrationConnectionId,
        provider::{IntegrationProviderKind, IntegrationProviderSource},
    },
    task::{Task, TaskCreation, service::TaskPatch},
    third_party::{
        integrations::slack::SlackReaction,
        item::{
            ThirdPartyItem, ThirdPartyItemCreationResult, ThirdPartyItemData,
            ThirdPartyItemFromSource, ThirdPartyItemKind,
        },
    },
    user::UserId,
};

use crate::observability::attr;
use crate::{
    integrations::{
        api::APIService, linear::LinearService, slack::SlackService,
        task::ThirdPartyTaskSourceService, third_party::ThirdPartyItemSourceService,
        ticktick::TickTickService, todoist::TodoistService,
    },
    repository::{Repository, third_party::ThirdPartyItemRepository, user::UserRepository},
    universal_inbox::{
        UniversalInboxError, UpsertStatus,
        integration_connection::service::IntegrationConnectionService,
        notification::service::NotificationService, task::service::TaskService,
    },
};

pub struct ThirdPartyItemService {
    repository: Arc<Repository>,
    task_service: Weak<RwLock<TaskService>>,
    notification_service: Weak<RwLock<NotificationService>>,
    integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
    todoist_service: Arc<TodoistService>,
    ticktick_service: Arc<TickTickService>,
    slack_service: Arc<SlackService>,
    linear_service: Arc<LinearService>,
    api_service: Arc<APIService>,
}

impl ThirdPartyItemService {
    #[expect(
        clippy::too_many_arguments,
        reason = "constructor takes each repository, client and sibling service this service depends on"
    )]
    pub fn new(
        repository: Arc<Repository>,
        task_service: Weak<RwLock<TaskService>>,
        notification_service: Weak<RwLock<NotificationService>>,
        integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
        todoist_service: Arc<TodoistService>,
        ticktick_service: Arc<TickTickService>,
        slack_service: Arc<SlackService>,
        linear_service: Arc<LinearService>,
        api_service: Arc<APIService>,
    ) -> Self {
        Self {
            repository,
            task_service,
            notification_service,
            integration_connection_service,
            todoist_service,
            ticktick_service,
            slack_service,
            linear_service,
            api_service,
        }
    }

    pub fn set_task_service(&mut self, task_service: Weak<RwLock<TaskService>>) {
        self.task_service = task_service;
    }

    pub fn set_notification_service(
        &mut self,
        notification_service: Weak<RwLock<NotificationService>>,
    ) {
        self.notification_service = notification_service;
    }

    // no-span: transaction plumbing, the caller's span covers it
    pub async fn begin(&self) -> Result<Transaction<'_, Postgres>, UniversalInboxError> {
        self.repository.begin().await
    }

    // no-span: connection plumbing, the caller's span covers it
    pub async fn connect(&self) -> Result<PoolConnection<Postgres>, UniversalInboxError> {
        self.repository.connect().await
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::THIRD_PARTY_ITEM_KIND } = third_party_item_data.kind().to_string(),
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn create_task_item(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item_data: ThirdPartyItemData,
        user_id: UserId,
    ) -> Result<Option<ThirdPartyItemCreationResult>, UniversalInboxError> {
        let new_third_party_item = match third_party_item_data {
            ThirdPartyItemData::TodoistItem(item) => item.into_third_party_item(
                user_id,
                self.get_validated_connection_id(
                    executor,
                    IntegrationProviderKind::Todoist,
                    user_id,
                )
                .await?,
            ),
            ThirdPartyItemData::TickTickItem(item) => item.into_third_party_item(
                user_id,
                self.get_validated_connection_id(
                    executor,
                    IntegrationProviderKind::TickTick,
                    user_id,
                )
                .await?,
            ),
            ThirdPartyItemData::SlackReaction(item) => item.into_third_party_item(
                user_id,
                self.get_validated_connection_id(executor, IntegrationProviderKind::Slack, user_id)
                    .await?,
            ),
            ThirdPartyItemData::LinearIssue(item) => item.into_third_party_item(
                user_id,
                self.get_validated_connection_id(
                    executor,
                    IntegrationProviderKind::Linear,
                    user_id,
                )
                .await?,
            ),
            ThirdPartyItemData::SlackThread(_)
            | ThirdPartyItemData::LinearNotification(_)
            | ThirdPartyItemData::GithubNotification(_)
            | ThirdPartyItemData::GoogleMailThread(_)
            | ThirdPartyItemData::GoogleCalendarEvent(_)
            | ThirdPartyItemData::GoogleDriveComment(_)
            | ThirdPartyItemData::NotionComment(_)
            | ThirdPartyItemData::NotionBlock(_)
            | ThirdPartyItemData::WebPage(_) => {
                return Err(UniversalInboxError::UnsupportedAction(format!(
                    "Cannot create a task item from a third party item of kind {}",
                    third_party_item_data.kind()
                )));
            }
        };

        let upserted_third_party_item = self
            .create_or_update_third_party_item(executor, Box::new(new_third_party_item))
            .await?;
        let third_party_item = upserted_third_party_item.value();
        let task_creation = match third_party_item.kind() {
            ThirdPartyItemKind::TodoistItem => {
                self.task_service
                    .upgrade()
                    .context("Unable to access task_service from third_party_service")?
                    .read()
                    .await
                    .create_task_from_third_party_item(
                        executor,
                        *third_party_item.clone(),
                        self.todoist_service.clone(),
                        user_id,
                    )
                    .await?
            }
            ThirdPartyItemKind::TickTickItem => {
                self.task_service
                    .upgrade()
                    .context("Unable to access task_service from third_party_service")?
                    .read()
                    .await
                    .create_task_from_third_party_item(
                        executor,
                        *third_party_item.clone(),
                        self.ticktick_service.clone(),
                        user_id,
                    )
                    .await?
            }
            ThirdPartyItemKind::SlackReaction => {
                self.task_service
                    .upgrade()
                    .context("Unable to access task_service from third_party_service")?
                    .read()
                    .await
                    .create_task_from_third_party_item::<SlackReaction, SlackService>(
                        executor,
                        *third_party_item.clone(),
                        self.slack_service.clone(),
                        user_id,
                    )
                    .await?
            }
            ThirdPartyItemKind::LinearIssue => {
                self.task_service
                    .upgrade()
                    .context("Unable to access task_service from third_party_service")?
                    .read()
                    .await
                    .create_task_from_third_party_item(
                        executor,
                        *third_party_item.clone(),
                        self.linear_service.clone(),
                        user_id,
                    )
                    .await?
            }
            kind @ (ThirdPartyItemKind::SlackThread
            | ThirdPartyItemKind::LinearNotification
            | ThirdPartyItemKind::GithubNotification
            | ThirdPartyItemKind::GoogleMailThread
            | ThirdPartyItemKind::GoogleCalendarEvent
            | ThirdPartyItemKind::GoogleDriveComment
            | ThirdPartyItemKind::NotionComment
            | ThirdPartyItemKind::NotionBlock
            | ThirdPartyItemKind::WebPage) => {
                return Err(anyhow!(
                    "Cannot create a task item from a third party item of kind {kind}",
                )
                .into());
            }
        };

        Ok(task_creation.map(|creation| ThirdPartyItemCreationResult {
            third_party_item: *third_party_item,
            task: Some(creation.task),
            notification: creation.notifications.first().cloned(),
        }))
    }

    async fn get_validated_connection_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        provider_kind: IntegrationProviderKind,
        user_id: UserId,
    ) -> Result<IntegrationConnectionId, UniversalInboxError> {
        let Some(integration_connection) = self
            .integration_connection_service
            .read()
            .await
            .get_validated_integration_connection_per_kind(executor, provider_kind, user_id)
            .await?
        else {
            return Err(UniversalInboxError::UnsupportedAction(format!(
                "No validated {provider_kind} integration connection found for user {user_id}"
            )));
        };
        Ok(integration_connection.id)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::THIRD_PARTY_ITEM_KIND } = third_party_item_data.kind().to_string(),
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn create_notification_item(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item_data: ThirdPartyItemData,
        user_id: UserId,
    ) -> Result<Option<ThirdPartyItemCreationResult>, UniversalInboxError> {
        let integration_connection = self
            .integration_connection_service
            .read()
            .await
            .get_or_create_integration_connection(executor, IntegrationProviderKind::API, user_id)
            .await?;
        let ThirdPartyItemData::WebPage(web_page) = third_party_item_data else {
            return Err(UniversalInboxError::UnsupportedAction(format!(
                "Cannot create a notification item from a third party item of kind {}",
                third_party_item_data.kind()
            )));
        };
        web_page
            .validate()
            .map_err(|err| UniversalInboxError::InvalidInputData {
                source: None,
                user_error: err.to_string(),
            })?;
        let new_third_party_item =
            web_page.into_third_party_item(user_id, integration_connection.id);
        let upserted_third_party_item = self
            .create_or_update_third_party_item(executor, Box::new(new_third_party_item))
            .await?;
        let third_party_item = upserted_third_party_item.value();

        let ThirdPartyItemData::WebPage(_) = &third_party_item.data else {
            return Err(anyhow!(
                "Cannot create a notification item from a third party item of kind {}",
                third_party_item.kind()
            )
            .into());
        };
        let notification = self
            .notification_service
            .upgrade()
            .context("Unable to access notification_service from third_party_service")?
            .read()
            .await
            .create_notification_from_third_party_item(
                executor,
                *third_party_item.clone(),
                self.api_service.clone(),
                user_id,
                false,
            )
            .await?;

        Ok(
            notification.map(|notification| ThirdPartyItemCreationResult {
                third_party_item: *third_party_item,
                task: None,
                notification: Some(notification),
            }),
        )
    }

    /// Each synced item keeps its upsert status, so callers can tell an item the source
    /// did not change (`Untouched`) from a new or updated one.
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    pub async fn sync_items<T, U>(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_service: Arc<U>,
        user_id: UserId,
        last_sync_completed_at: Option<DateTime<Utc>>,
    ) -> Result<Vec<UpsertStatus<Box<ThirdPartyItem>>>, UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + Debug,
        U: ThirdPartyItemSourceService<T, Error = UniversalInboxError> + Send + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        // Skip syncing items from external sources for test accounts
        let user = self.repository.get_user(executor, user_id).await?;
        if let Some(user) = user
            && user.is_testing
        {
            debug!("Skipping sync for test account {user_id}");
            return Ok(vec![]);
        }

        let kind = third_party_service.get_third_party_item_source_kind();
        let items = third_party_service
            .fetch_items(executor, user_id, last_sync_completed_at)
            .await?;
        let mut upserted_third_party_items = vec![];

        debug!("Syncing {kind} third party items for user {user_id}");
        for item in items.into_iter() {
            let upsert_result = self
                .create_or_update_third_party_item(executor, Box::new(item))
                .await?;

            upserted_third_party_items.push(upsert_result);
        }
        debug!(
            "Successfully synced {} third party items for user {user_id}",
            upserted_third_party_items.len()
        );

        if !third_party_service.is_sync_incremental() {
            let active_source_third_party_item_ids = upserted_third_party_items
                .iter()
                .map(|tpi| tpi.value_ref().id)
                .collect();

            if let Ok(task_source_kind) = kind.try_into() {
                let third_party_items_to_mark_as_done = self
                    .repository
                    .get_stale_task_source_third_party_items(
                        executor,
                        active_source_third_party_item_ids,
                        task_source_kind,
                        user_id,
                    )
                    .await?;
                let third_party_items_to_mark_as_done_count =
                    third_party_items_to_mark_as_done.len();
                debug!(
                    "Marking {third_party_items_to_mark_as_done_count} stale third party items as done",
                );

                for item in third_party_items_to_mark_as_done.into_iter() {
                    let upsert_result = self
                        .create_or_update_third_party_item(
                            executor,
                            Box::new(item.marked_as_done()),
                        )
                        .await?;

                    if upsert_result.modified_value_ref().is_some() {
                        upserted_third_party_items.push(upsert_result);
                    }
                }
                debug!(
                    "Marked {third_party_items_to_mark_as_done_count} {kind} stale third party items as done"
                );
            } else if let Ok(notification_source_kind) = kind.try_into() {
                self.notification_service
                    .upgrade()
                    .context("Unable to access notification_service from third_party_service")?
                    .read()
                    .await
                    .delete_stale_notifications_status_from_source_ids(
                        executor,
                        active_source_third_party_item_ids,
                        notification_source_kind,
                        user_id,
                    )
                    .await?;
            } else {
                return Err(anyhow!(
                    "Cannot mark stale third party items as done for {kind}, neither a TaskSource nor a NotificationSource"
                )
                .into());
            };
        }

        Ok(upserted_third_party_items)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::THIRD_PARTY_ITEM_ID } = third_party_item.id.to_string(),
            { attr::THIRD_PARTY_ITEM_SOURCE_ID } = third_party_item.source_id
        )
    )]
    pub async fn create_or_update_third_party_item(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: Box<ThirdPartyItem>,
    ) -> Result<UpsertStatus<Box<ThirdPartyItem>>, UniversalInboxError> {
        if let Some(ref source_third_party_item) = third_party_item.source_item {
            let upsert_status = Box::pin(
                self.create_or_update_third_party_item(executor, source_third_party_item.clone()),
            )
            .await?;
            let source_third_party_item = upsert_status.value();
            self.repository
                .create_or_update_third_party_item(
                    executor,
                    Box::new(ThirdPartyItem {
                        source_item: Some(source_third_party_item),
                        ..*third_party_item
                    }),
                )
                .await
        } else {
            self.repository
                .create_or_update_third_party_item(executor, third_party_item)
                .await
        }
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::TASK_ID } = task.id.to_string(),
            { attr::TASK_OVERWRITE_EXISTING_SINK_ITEM } = overwrite_existing_sink_item
        )
    )]
    pub async fn create_sink_item_from_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task: &mut Task,
        overwrite_existing_sink_item: bool,
        task_provider_kind: IntegrationProviderKind,
    ) -> Result<Box<ThirdPartyItem>, UniversalInboxError> {
        match task_provider_kind {
            IntegrationProviderKind::Todoist => {
                self.create_sink_item_from_task_with_service(
                    executor,
                    task,
                    overwrite_existing_sink_item,
                    self.todoist_service.clone(),
                )
                .await
            }
            IntegrationProviderKind::TickTick => {
                self.create_sink_item_from_task_with_service(
                    executor,
                    task,
                    overwrite_existing_sink_item,
                    self.ticktick_service.clone(),
                )
                .await
            }
            IntegrationProviderKind::Github
            | IntegrationProviderKind::Linear
            | IntegrationProviderKind::GoogleCalendar
            | IntegrationProviderKind::GoogleDrive
            | IntegrationProviderKind::GoogleMail
            | IntegrationProviderKind::Notion
            | IntegrationProviderKind::Slack
            | IntegrationProviderKind::API => Err(UniversalInboxError::UnsupportedAction(format!(
                "Sink item creation is not supported for {task_provider_kind}"
            ))),
        }
    }

    async fn create_sink_item_from_task_with_service<T, U>(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task: &mut Task,
        overwrite_existing_sink_item: bool,
        third_party_task_service: Arc<U>,
    ) -> Result<Box<ThirdPartyItem>, UniversalInboxError>
    where
        T: ThirdPartyItemFromSource,
        U: ThirdPartyTaskSourceService<T, Error = UniversalInboxError>
            + IntegrationProviderSource
            + Send
            + Sync,
    {
        let user_id = task.user_id;
        let integration_provider_kind = third_party_task_service.get_integration_provider_kind();
        let (_, integration_connection) = self
            .integration_connection_service
            .read()
            .await
            .find_access_token(executor, integration_provider_kind, user_id)
            .await?
            .ok_or_else(|| anyhow!("Cannot create a sink item without an access token for {integration_provider_kind}"))?;

        let task_creation = TaskCreation {
            title: task.title.clone(),
            body: Some(task.body.clone()),
            project_name: Some(task.project.clone()),
            due_at: task.due_at.clone(),
            priority: task.priority,
            task_provider_kind: None,
            // The source task's `due_at` already carries any time-of-day; there
            // is no separate time config to apply when mirroring to a sink.
            time_config: None,
        };

        if let Some(sink_item) = &task.sink_item
            && !overwrite_existing_sink_item
        {
            debug!(
                "Task {} already has a {} sink item for {}, returning it",
                task.id,
                sink_item.kind(),
                sink_item.source_id
            );
            return Ok(Box::new(sink_item.clone()));
        };

        let third_party_task = third_party_task_service
            .create_task(executor, &task_creation, user_id)
            .await?;

        let sink_third_party_item =
            third_party_task.into_third_party_item(user_id, integration_connection.id);
        let upsert_item = self
            .create_or_update_third_party_item(executor, Box::new(sink_third_party_item))
            .await?;
        let uptodate_sink_party_item = upsert_item.value();
        debug!(
            "Created a new {integration_provider_kind} sink item {} for task {}",
            uptodate_sink_party_item.id, task.id
        );

        task.sink_item = Some(*uptodate_sink_party_item.clone());
        self.task_service
            .upgrade()
            .context("Unable to access task_service from third_party_service")?
            .read()
            .await
            .patch_task(
                executor,
                task.id,
                &TaskPatch {
                    sink_item_id: Some(uptodate_sink_party_item.id),
                    ..Default::default()
                },
                user_id,
            )
            .await?;

        Ok(Box::new(*uptodate_sink_party_item))
    }

    // no-span: per-item lookup
    pub async fn has_third_party_item_for_source_id(
        &self,
        executor: &mut PgConnection,
        kind: ThirdPartyItemKind,
        source_id: &str,
    ) -> Result<bool, UniversalInboxError> {
        self.repository
            .has_third_party_item_for_source_id(executor, kind, source_id)
            .await
    }

    // no-span: per-item lookup
    pub async fn find_third_party_items_for_source_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        kind: ThirdPartyItemKind,
        source_id: &str,
        user_id: Option<UserId>,
    ) -> Result<Vec<ThirdPartyItem>, UniversalInboxError> {
        self.repository
            .find_third_party_items_for_source_id(executor, kind, source_id, user_id)
            .await
    }
}
