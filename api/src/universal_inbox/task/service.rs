use std::{
    collections::{HashMap, HashSet},
    fmt::Debug,
    panic::AssertUnwindSafe,
    sync::{Arc, Weak},
};

use anyhow::{Context, anyhow};
use chrono::{DateTime, TimeDelta, Utc};
use futures::FutureExt;
use sqlx::{Postgres, Transaction};
use tokio::sync::RwLock;
use tracing::{debug, error, info, warn};

use universal_inbox::{
    HasHtmlUrl, Page,
    context::{
        Context as UiContext, ContextId, ContextSearchPurpose, ContextSearchResult, ContextStatus,
        ContextStatusChange, MirroredProject, RootedParent, UpstreamProvider, capabilities_of,
        resolve_mirrored_parents, summarize_contexts,
    },
    integration_connection::provider::{IntegrationProviderKind, IntegrationProviderSource},
    notification::{
        Notification, NotificationSource, NotificationStatus, service::NotificationPatch,
    },
    realtime::RealtimeEventKind,
    task::{
        CreateOrUpdateTaskRequest, DefaultProject, ProjectId, ProjectReference, ProjectSummary,
        Task, TaskCreation, TaskCreationConfig, TaskCreationResult, TaskDestination, TaskId,
        TaskProject, TaskSource, TaskSourceKind, TaskStatus, TaskSummary, TaskSyncSourceKind,
        service::TaskPatch,
    },
    third_party::{
        integrations::{slack::SlackReaction, ticktick::TickTickList},
        item::{
            ThirdPartyItem, ThirdPartyItemData, ThirdPartyItemFromSource, ThirdPartyItemKind,
            ThirdPartyItemSource, ThirdPartyItemSourceKind,
        },
    },
    user::UserId,
};

use crate::observability::RecordSpanError;
use crate::observability::attr;
use crate::universal_inbox::audit::actor_context::with_system_actor;
use crate::universal_inbox::task::destination;
use crate::{
    integrations::{
        linear::LinearService,
        notion::NotionService,
        slack::SlackService,
        task::{ContextMirrorSource, ThirdPartyTaskService, ThirdPartyTaskSourceService},
        third_party::ThirdPartyItemSourceService,
        ticktick::TickTickService,
        todoist::TodoistService,
    },
    repository::{
        Repository, context::ContextRepository, task::TaskRepository,
        third_party::ThirdPartyItemRepository,
    },
    universal_inbox::{
        UniversalInboxError, UpdateStatus, UpsertStatus,
        integration_connection::service::{
            IntegrationConnectionService, IntegrationConnectionSyncType,
        },
        notification::service::NotificationService,
        realtime::{flush_events, record_event},
        third_party::service::ThirdPartyItemService,
        user::service::UserService,
    },
    utils::panic::panic_message,
};

/// The project the new tasks of a Linear or Slack sync start in, per default project and task
/// manager: resolved once for all the items of a sync.
#[derive(Default)]
pub struct ProjectSeeds(
    HashMap<(Option<ProjectReference>, Option<IntegrationProviderKind>), TaskProject>,
);

pub struct TaskService {
    pub(super) repository: Arc<Repository>,
    pub todoist_service: Arc<TodoistService>,
    pub ticktick_service: Arc<TickTickService>,
    pub linear_service: Arc<LinearService>,
    notification_service: Weak<RwLock<NotificationService>>,
    pub slack_service: Arc<SlackService>,
    pub(super) notion_service: Arc<NotionService>,
    integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
    user_service: Arc<UserService>,
    pub(super) third_party_item_service: Weak<RwLock<ThirdPartyItemService>>,
    min_sync_tasks_interval_in_minutes: i64,
    /// Optional plan-aware sync-interval source. `None` on instances without
    /// `[billing]` configured, in which case `min_sync_tasks_interval_in_minutes`
    /// is used directly (today's behaviour preserved for self-hosters).
    pub(super) billing_service: Option<Arc<crate::billing::service::BillingService>>,
}

impl TaskService {
    #[expect(
        clippy::too_many_arguments,
        reason = "constructor takes each repository, client and sibling service this service depends on"
    )]
    pub fn new(
        repository: Arc<Repository>,
        todoist_service: Arc<TodoistService>,
        ticktick_service: Arc<TickTickService>,
        linear_service: Arc<LinearService>,
        notification_service: Weak<RwLock<NotificationService>>,
        slack_service: Arc<SlackService>,
        notion_service: Arc<NotionService>,
        integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
        user_service: Arc<UserService>,
        third_party_item_service: Weak<RwLock<ThirdPartyItemService>>,
        min_sync_tasks_interval_in_minutes: i64,
        // Plan-aware sync-interval source. `None` on instances without
        // `[billing]` configured. Required at construction so "billing is
        // wired" is a type-enforced invariant, not a post-hoc mutation.
        billing_service: Option<Arc<crate::billing::service::BillingService>>,
    ) -> TaskService {
        TaskService {
            repository,
            todoist_service,
            ticktick_service,
            linear_service,
            notification_service,
            slack_service,
            notion_service,
            integration_connection_service,
            user_service,
            third_party_item_service,
            min_sync_tasks_interval_in_minutes,
            billing_service,
        }
    }

    // no-span: transaction plumbing, the caller's span covers it
    pub async fn begin(&self) -> Result<Transaction<'_, Postgres>, UniversalInboxError> {
        self.repository.begin().await
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::THIRD_PARTY_ITEM_ID } = third_party_item.id.to_string(),
            { attr::THIRD_PARTY_ITEM_SOURCE_ID } = third_party_item.source_id,
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn apply_updated_task_side_effect<T, U>(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_task_service: Arc<U>,
        patch: &TaskPatch,
        third_party_item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), UniversalInboxError>
    where
        U: ThirdPartyTaskService<T> + Send + Sync,
    {
        match patch.status {
            Some(TaskStatus::Deleted) => {
                debug!(
                    "Deleting {} task {}",
                    third_party_item.get_third_party_item_source_kind(),
                    third_party_item.source_id
                );
                match third_party_task_service
                    .delete_task(executor, third_party_item, user_id)
                    .await
                {
                    Err(UniversalInboxError::ItemNotFound(_)) => {}
                    Err(e) => return Err(e),
                    _ => {}
                }
            }
            Some(TaskStatus::Done) => {
                debug!(
                    "Completing {} task {}",
                    third_party_item.get_third_party_item_source_kind(),
                    third_party_item.source_id
                );
                third_party_task_service
                    .complete_task(executor, third_party_item, user_id)
                    .await?;
            }
            Some(TaskStatus::Active) => {
                debug!(
                    "Uncompleting {} task {}",
                    third_party_item.get_third_party_item_source_kind(),
                    third_party_item.source_id
                );
                third_party_task_service
                    .uncomplete_task(executor, third_party_item, user_id)
                    .await?;
            }
            _ => (),
        }

        debug!(
            "Updating {} task {}",
            third_party_item.get_third_party_item_source_kind(),
            third_party_item.source_id
        );
        third_party_task_service
            .update_task(executor, third_party_item, patch, user_id)
            .await?;

        Ok(())
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::THIRD_PARTY_ITEM_ID } = synced_third_party_item.id.to_string(),
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn apply_synced_task_side_effect(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        synced_third_party_item: &ThirdPartyItem,
        upsert_task: &mut UpsertStatus<Box<Task>>,
        sink_provider_kind_hint: Option<IntegrationProviderKind>,
        default_project: Option<&ProjectReference>,
        user_id: UserId,
    ) -> Result<(), UniversalInboxError> {
        let sink_provider_kind = self
            .resolve_sink_provider_kind(executor, user_id, sink_provider_kind_hint)
            .await?;
        // The default read for the task manager the sink is created in
        let default_project =
            default_project.map(|reference| DefaultProject::new(reference, sink_provider_kind));

        match upsert_task {
            UpsertStatus::Created(task) => {
                if task.kind == TaskSourceKind::Todoist || task.kind == TaskSourceKind::TickTick {
                    debug!(
                        "No side effect to apply for newly created {} task {}",
                        task.kind, task.id
                    );
                    return Ok(());
                }

                debug!(
                    "Applying side effect for newly created {} task {} and {} third party item {}",
                    task.kind,
                    task.id,
                    synced_third_party_item.kind(),
                    synced_third_party_item.id
                );

                self.third_party_item_service
                    .upgrade()
                    .context("Unable to access third_party_item_service from task_service")?
                    .read()
                    .await
                    .create_sink_item_from_task(
                        executor,
                        task,
                        false,
                        sink_provider_kind,
                        default_project.as_ref(),
                    )
                    .await?;
            }
            UpsertStatus::Updated {
                new: new_task,
                old: old_task,
            } => {
                let task_source_item = &new_task.source_item;

                if new_task.sink_item.is_none() {
                    if new_task.kind == TaskSourceKind::Todoist
                        || new_task.kind == TaskSourceKind::TickTick
                    {
                        debug!(
                            "No side effect to apply for {} task {} with no sink item",
                            new_task.kind, new_task.id
                        );
                        return Ok(());
                    }

                    debug!(
                        "Creating new sink item for {} task {} as it's missing",
                        new_task.kind, new_task.id
                    );

                    self.third_party_item_service
                        .upgrade()
                        .context("Unable to access third_party_item_service from task_service")?
                        .read()
                        .await
                        .create_sink_item_from_task(
                            executor,
                            new_task,
                            false,
                            sink_provider_kind,
                            default_project.as_ref(),
                        )
                        .await?;

                    return Ok(());
                }

                let task_sink_item = new_task.sink_item.as_ref().ok_or_else(|| {
                    UniversalInboxError::Unexpected(anyhow!(
                        "Task {} has no sink item, cannot apply side effect",
                        new_task.id
                    ))
                })?;
                if task_source_item.id == task_sink_item.id {
                    debug!(
                        "No side effect to apply for {} task {}",
                        new_task.kind, new_task.id
                    );
                    return Ok(());
                }

                let third_party_item_to_be_updated = if task_source_item.id
                    == synced_third_party_item.id
                {
                    task_sink_item
                } else if task_sink_item.id == synced_third_party_item.id {
                    task_source_item
                } else {
                    return Err(UniversalInboxError::Unexpected(anyhow!(
                        "Task {} has no source or sink item matching the synced third party item {}",
                        new_task.id,
                        synced_third_party_item.id
                    )));
                };

                debug!(
                    "Applying side effect for updated {} task {} and {} third party item {}",
                    new_task.kind,
                    new_task.id,
                    synced_third_party_item.kind(),
                    synced_third_party_item.id
                );

                let task_patch = TaskPatch {
                    status: (new_task.status != old_task.status).then_some(new_task.status),
                    // Only the task manager moves a task: the move reaches the other item by id
                    destination: (new_task.context_id != old_task.context_id)
                        .then_some(new_task.context_id)
                        .map(TaskDestination::Context),
                    due_at: (new_task.due_at != old_task.due_at).then(|| new_task.due_at.clone()),
                    priority: (new_task.priority != old_task.priority).then_some(new_task.priority),
                    body: (new_task.body != old_task.body).then(|| new_task.body.clone()),
                    title: (new_task.title != old_task.title).then(|| new_task.title.clone()),
                    sink_item_id: None,
                };

                let side_effect_result = self
                    .apply_task_third_party_item_side_effect(
                        executor,
                        &task_patch,
                        third_party_item_to_be_updated,
                        user_id,
                    )
                    .await;

                let Err(UniversalInboxError::ItemNotFound(_)) = side_effect_result else {
                    return side_effect_result;
                };

                if new_task.kind == TaskSourceKind::Todoist
                    || new_task.kind == TaskSourceKind::TickTick
                {
                    // Return the error as there is no fallback in that case
                    return side_effect_result;
                }

                debug!(
                    "Creating new sink item from {} task {} as update failed because current {} sink item {} was not found upstream",
                    new_task.kind,
                    new_task.id,
                    task_sink_item.kind(),
                    task_sink_item.source_id
                );

                self.third_party_item_service
                    .upgrade()
                    .context("Unable to access third_party_item_service from task_service")?
                    .read()
                    .await
                    .create_sink_item_from_task(
                        executor,
                        new_task,
                        true,
                        sink_provider_kind,
                        default_project.as_ref(),
                    )
                    .await?;
            }
            _ => {}
        }

        Ok(())
    }

    /// Resolve the sink provider for a synced task:
    /// 1. Explicit hint (source integration's sync config
    ///    `task_manager_provider_kind`).
    /// 2. User preference (`UserPreferences::default_task_manager_provider_kind`).
    /// 3. Fallback: Todoist.
    async fn resolve_sink_provider_kind(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        explicit_hint: Option<IntegrationProviderKind>,
    ) -> Result<IntegrationProviderKind, UniversalInboxError> {
        if let Some(kind) = explicit_hint {
            return Ok(kind);
        }
        if let Some(prefs) = self
            .user_service
            .get_user_preferences(executor, user_id)
            .await?
            && let Some(kind) = prefs.default_task_manager_provider_kind
        {
            return Ok(kind);
        }
        Ok(IntegrationProviderKind::Todoist)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::TASK_STATUS } = status.to_string(),
            { attr::TASK_LIST_ONLY_SYNCED } = only_synced_tasks,
            { attr::USER_ID } = user_id.to_string(),
        )
    )]
    pub async fn list_tasks(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        status: TaskStatus,
        only_synced_tasks: bool,
        user_id: UserId,
    ) -> Result<Page<Task>, UniversalInboxError> {
        // Sync scheduling used to run here, on this same read transaction (see
        // `IntegrationConnectionService::schedule_due_syncs` for the replacement and why).
        // Callers that want to trigger a sync now call it themselves, after this
        // transaction has committed.
        self.repository
            .fetch_all_tasks(executor, status, only_synced_tasks, user_id)
            .await
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn search_tasks(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        matches: &str,
        provider_kind: Option<IntegrationProviderKind>,
        user_id: UserId,
    ) -> Result<Vec<TaskSummary>, UniversalInboxError> {
        self.repository
            .search_tasks(executor, matches, provider_kind, user_id)
            .await
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::TASK_ID } = task_id.to_string(),
            { attr::USER_ID } = for_user_id.to_string()
        )
    )]
    pub async fn get_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task_id: TaskId,
        for_user_id: UserId,
    ) -> Result<Option<Task>, UniversalInboxError> {
        let task = self.repository.get_one_task(executor, task_id).await?;

        if let Some(ref task) = task
            && task.user_id != for_user_id
        {
            return Err(UniversalInboxError::Forbidden(format!(
                "Only the owner of the task {task_id} can access it"
            )));
        }

        Ok(task)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::TASK_IDS } = task_ids.iter().map(|id| id.to_string()).collect::<Vec<String>>().join(", "))
    )]
    pub async fn get_tasks(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task_ids: Vec<TaskId>,
    ) -> Result<Vec<Task>, UniversalInboxError> {
        self.repository.get_tasks(executor, task_ids).await
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::TASK_ID } = task.id.to_string(),
            { attr::USER_ID } = for_user_id.to_string()
        )
    )]
    pub async fn create_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task: Box<Task>,
        for_user_id: UserId,
    ) -> Result<Box<TaskCreationResult>, UniversalInboxError> {
        if task.user_id != for_user_id {
            return Err(UniversalInboxError::Forbidden(format!(
                "A task can only be created for {for_user_id}"
            )));
        }

        let task = self.repository.create_task(executor, task).await?;
        record_tasks_changed([&*task]);
        Ok(Box::new(TaskCreationResult {
            task: *task,
            notifications: vec![], // notification.into_iter().map(|n| *n).collect(),
        }))
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::NOTIFICATION_ID } = notification.id.to_string())
    )]
    pub async fn create_task_from_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task_creation: &TaskCreation,
        notification: &Notification,
        task_provider_kind: IntegrationProviderKind,
    ) -> Result<Box<Task>, UniversalInboxError> {
        match task_provider_kind {
            IntegrationProviderKind::Todoist => {
                self.create_task_from_notification_with_service(
                    executor,
                    task_creation,
                    notification,
                    self.todoist_service.clone(),
                )
                .await
            }
            IntegrationProviderKind::TickTick => {
                self.create_task_from_notification_with_service(
                    executor,
                    task_creation,
                    notification,
                    self.ticktick_service.clone(),
                )
                .await
            }
            _ => Err(UniversalInboxError::UnsupportedAction(format!(
                "Task creation from notification is not supported for {task_provider_kind}"
            ))),
        }
    }

    async fn create_task_from_notification_with_service<T, U>(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task_creation: &TaskCreation,
        notification: &Notification,
        third_party_task_service: Arc<U>,
    ) -> Result<Box<Task>, UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + ThirdPartyItemFromSource + Debug,
        U: ThirdPartyTaskSourceService<T>
            + ThirdPartyTaskService<T>
            + NotificationSource
            + TaskSource
            + Send
            + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        let user_id = notification.user_id;
        let integration_provider_kind = third_party_task_service.get_integration_provider_kind();
        let Some(integration_connection) = self
            .integration_connection_service
            .read()
            .await
            .get_integration_connection_to_sync(
                executor,
                integration_provider_kind,
                0,
                IntegrationConnectionSyncType::Tasks,
                user_id,
            )
            .await?
        else {
            return Err(UniversalInboxError::Unexpected(anyhow!(
                "No validated {integration_provider_kind} integration found for user {user_id}, cannot create a task from the notification {}",
                notification.id
            )));
        };

        destination::inbox_context_id(
            &self.repository,
            executor,
            user_id,
            integration_provider_kind,
        )
        .await?;

        let third_party_task = third_party_task_service
            .create_task(
                executor,
                &TaskCreation {
                    body: Some(format!(
                        "- [{}]({})",
                        notification.title,
                        notification.get_html_url()
                    )),
                    ..(*task_creation).clone()
                },
                user_id,
            )
            .await?;

        let third_party_item =
            third_party_task.into_third_party_item(user_id, integration_connection.id);

        let upsert_item = self
            .third_party_item_service
            .upgrade()
            .context("Unable to access third_party_item_service from task_service")?
            .read()
            .await
            .create_or_update_third_party_item(executor, Box::new(third_party_item))
            .await?;

        let updated_third_party_item = upsert_item.value();
        let source_id = updated_third_party_item.source_id.clone();

        if let Some(TaskCreationResult { mut task, .. }) = self
            .create_task_from_third_party_item(
                executor,
                *updated_third_party_item,
                third_party_task_service,
                &mut ProjectSeeds::default(),
                user_id,
            )
            .await?
        {
            self.nest_tasks_under_upstream_parents(executor, user_id, [&mut task])
                .await?;
            Ok(Box::new(task))
        } else {
            Err(UniversalInboxError::Unexpected(anyhow!(
                "A task should have been created from the {integration_provider_kind} task {source_id}",
            )))
        }
    }

    /// Create a task from a third party item and apply side effects
    /// Then create a notification from the task if needed and return
    /// the task and the notification if any
    #[tracing::instrument(
        level = "info",
        skip_all,
        fields(
            { attr::THIRD_PARTY_ITEM_ID } = third_party_item.id.to_string(),
            { attr::THIRD_PARTY_ITEM_SOURCE_ID } = third_party_item.source_id,
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn create_task_from_third_party_item<T, U>(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: ThirdPartyItem,
        third_party_task_service: Arc<U>,
        project_seeds: &mut ProjectSeeds,
        user_id: UserId,
    ) -> Result<Option<TaskCreationResult>, UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + Debug,
        U: ThirdPartyTaskService<T> + NotificationSource + TaskSource + Send + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        let integration_provider_kind = third_party_item.get_integration_provider_kind();
        let Some(integration_connection) = self
            .integration_connection_service
            .read()
            .await
            .get_validated_integration_connection_per_kind(
                executor,
                integration_provider_kind,
                user_id,
            )
            .await?
        else {
            return Err(UniversalInboxError::Unexpected(anyhow!(
                "No validated {integration_provider_kind} integration found for user {user_id}, cannot create third party item"
            )));
        };

        let task_creation = integration_connection
            .provider
            .get_task_creation_default_values(&third_party_item);
        let task_creation = self
            .with_project_seed(
                executor,
                &third_party_item,
                task_creation,
                project_seeds,
                user_id,
            )
            .await?;

        let upsert_task = self
            .sync_third_party_item_as_task(
                executor,
                third_party_task_service.clone(),
                &third_party_item,
                task_creation,
                user_id,
            )
            .await?;

        let task_is_modified = upsert_task.is_modified();
        let task = upsert_task.value();
        if !task_is_modified {
            debug!(
                "Task {} for third party item {} is already up to date",
                task.id, third_party_item.id
            );
            return Ok(Some(TaskCreationResult {
                task: *task,
                notifications: vec![],
            }));
        };

        let upsert_notification = if integration_provider_kind == IntegrationProviderKind::Todoist {
            self.notification_service
                .upgrade()
                .context("Unable to access notification_service from task_service")?
                .read()
                .await
                .save_task_as_notification(
                    executor,
                    self.todoist_service.clone(),
                    &task,
                    &third_party_item,
                    &integration_connection.provider,
                    true, // Force incremental here to avoid deleting all other notification for this third party item kind
                    user_id,
                )
                .await?
        } else if integration_provider_kind == IntegrationProviderKind::TickTick {
            self.notification_service
                .upgrade()
                .context("Unable to access notification_service from task_service")?
                .read()
                .await
                .save_task_as_notification(
                    executor,
                    self.ticktick_service.clone(),
                    &task,
                    &third_party_item,
                    &integration_connection.provider,
                    true, // Force incremental here to avoid deleting all other notification for this third party item kind
                    user_id,
                )
                .await?
        } else {
            None
        };

        let Some(upsert_notification) = upsert_notification else {
            return Ok(Some(TaskCreationResult {
                task: *task,
                notifications: vec![],
            }));
        };

        let notification_is_modified = upsert_notification.is_modified();
        let notification = upsert_notification.value();
        if !notification_is_modified {
            debug!(
                "Notification {} for task {} is already up to date",
                notification.id, task.id
            );
        }

        Ok(Some(TaskCreationResult {
            task: *task,
            notifications: vec![*notification],
        }))
    }

    /// Synchronize a source as a system job, triggered by the current audit actor: the
    /// changes it makes are recorded as made by the "SyncTasks" job.
    async fn sync_third_party_tasks<T, U>(
        &self,
        third_party_task_service: Arc<U>,
        user_id: UserId,
        force_sync: bool,
    ) -> Result<Vec<TaskCreationResult>, UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + Debug,
        U: ThirdPartyTaskService<T>
            + ThirdPartyItemSourceService<T>
            + NotificationSource
            + TaskSource
            + Send
            + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        let integration_provider_kind = third_party_task_service.get_integration_provider_kind();
        with_system_actor("SyncTasks", Some(integration_provider_kind), async {
            self.run_sync_third_party_tasks(third_party_task_service, user_id, force_sync)
                .await
        })
        .await
    }

    async fn list_mirrored_contexts(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
    ) -> Result<Vec<UiContext>, UniversalInboxError> {
        Ok(self
            .repository
            .list_contexts_for_user(executor, user_id)
            .await?
            .into_iter()
            .filter(|context| context.mirrored_from() == Some(provider))
            .collect())
    }

    /// The task manager `provider` as a source of contexts, if its projects are mirrored
    fn context_mirror_source(
        &self,
        provider: IntegrationProviderKind,
    ) -> Option<Arc<dyn ContextMirrorSource>> {
        match provider {
            IntegrationProviderKind::Todoist => Some(self.todoist_service.clone()),
            IntegrationProviderKind::TickTick => Some(self.ticktick_service.clone()),
            _ => None,
        }
    }

    /// Fetch the projects of the task manager `provider` (Todoist projects, TickTick folders and
    /// lists), mirror them as contexts and bind the user's tasks living there to them, in one
    /// transaction. For Todoist, the stored default projects then migrate to contexts. Nothing
    /// for a task manager whose projects are not mirrored.
    ///
    /// Only the context provider mirrors its tree, the contexts released from it included: the
    /// other task manager mirrors its inbox alone, and the contexts mirrored from it are released
    /// first (see [`TaskService::apply_context_provider`]). Todoist tombstones its released
    /// contexts whose project is gone, as it does its mirrored ones. The projects are fetched
    /// before the context tree is locked: the context provider is read, and the tree written,
    /// under the lock only.
    /// Two syncs of the same task manager do not overlap, so no other sync rewrites the contexts
    /// read before the fetch. A change of provider can still stop mirroring them meanwhile: the
    /// sync then mirrors the inbox alone, and the sweep re-reads the mirrored contexts under the
    /// lock.
    #[tracing::instrument(level = "debug", skip_all, fields({ attr::USER_ID } = user_id.to_string()))]
    pub async fn sync_project_contexts(
        &self,
        user_id: UserId,
        provider: IntegrationProviderKind,
    ) -> Result<Vec<UpsertStatus<Box<UiContext>>>, UniversalInboxError> {
        let Some(source) = self.context_mirror_source(provider) else {
            return Ok(vec![]);
        };
        let mut transaction = self.begin().await.context(format!(
            "Failed to create new transaction while syncing {provider} contexts for user {user_id}"
        ))?;
        self.repository
            .lock_context_sync(&mut transaction, user_id, provider)
            .await?;
        let mirrored_before_fetch = self
            .list_mirrored_contexts(&mut transaction, user_id, provider)
            .await?;
        let fetched = source
            .list_mirrored_projects(&mut transaction, user_id, &mirrored_before_fetch)
            .await?;
        let context_provider = self
            .apply_context_provider(&mut transaction, user_id)
            .await?;
        let is_context_provider =
            context_provider.is_some_and(|context_provider| context_provider == provider);
        let listed: HashSet<ProjectId> = fetched
            .iter()
            .map(|project| project.source_id.clone())
            .collect();
        // TickTick is not swept: nothing shows that its list endpoint returns the closed lists.
        let swept = provider == IntegrationProviderKind::Todoist && !listed.is_empty();
        let projects: Vec<MirroredProject> = fetched
            .into_iter()
            .filter(|project| is_context_provider || project.is_inbox)
            .collect();
        let mut upserts = self
            .upsert_mirrored_contexts(&mut transaction, user_id, provider, projects)
            .await?;
        // Every project is fetched, whatever the context provider: a released context whose
        // project is not listed is gone upstream.
        if swept {
            let released = self
                .repository
                .list_released_contexts(&mut transaction, user_id, provider)
                .await?;
            upserts.extend(
                self.tombstone_unlisted_contexts(&mut transaction, &released, &listed)
                    .await?,
            );
        }
        if !is_context_provider {
            transaction.commit().await.context(format!(
                "Failed to commit while syncing the {provider} inbox context for user {user_id}"
            ))?;
            return Ok(upserts);
        }
        // Only the contexts mirrored before the fetch are swept: one created meanwhile is not in
        // what the fetch listed.
        if swept {
            let fetched_ids: HashSet<ContextId> = mirrored_before_fetch
                .iter()
                .map(|context| context.id)
                .collect();
            let mirrored: Vec<UiContext> = self
                .list_mirrored_contexts(&mut transaction, user_id, provider)
                .await?
                .into_iter()
                .filter(|context| fetched_ids.contains(&context.id))
                .collect();
            upserts.extend(
                self.tombstone_unlisted_contexts(&mut transaction, &mirrored, &listed)
                    .await?,
            );
        }
        // Tasks synced before their context existed (first sync, new project) are bound by id
        // now, in the same transaction as the contexts.
        let backfill = self
            .repository
            .backfill_task_context_ids(&mut transaction, user_id, provider)
            .await?;
        debug!(
            bound = backfill.bound,
            unmatched = backfill.unmatched,
            "Bound {provider} tasks to their contexts for user {user_id}"
        );
        if provider == IntegrationProviderKind::Todoist {
            // The stored default projects bind by id too, once their contexts exist
            let migrated = destination::migrate_todoist_default_projects(
                &self.repository,
                &mut transaction,
                user_id,
            )
            .await?;
            if migrated > 0 {
                debug!("Migrated {migrated} default project(s) to contexts for user {user_id}");
            }
        }
        transaction.commit().await.context(format!(
            "Failed to commit while syncing {provider} contexts for user {user_id}"
        ))?;
        Ok(upserts)
    }

    /// Move to `Tombstoned` the bound `contexts` whose project is not among the `listed` ones.
    /// Nothing is removed and the binding is kept: the project may come back.
    async fn tombstone_unlisted_contexts(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        mirrored: &[UiContext],
        listed: &HashSet<ProjectId>,
    ) -> Result<Vec<UpsertStatus<Box<UiContext>>>, UniversalInboxError> {
        let mut tombstoned = vec![];
        for context in mirrored.iter().filter(|context| {
            context.status != ContextStatus::Tombstoned
                && context
                    .binding
                    .as_ref()
                    .is_some_and(|binding| !listed.contains(&binding.source_id))
        }) {
            let new = self
                .repository
                .update_context_status(executor, context.id, ContextStatusChange::Tombstone)
                .await?;
            tombstoned.push(UpsertStatus::Updated {
                old: Box::new(context.clone()),
                new: Box::new(new),
            });
        }
        Ok(tombstoned)
    }

    /// Nest each of the user's `tasks` under the parent its upstream item names, matched on the
    /// parent's item in that task manager, whether it is the parent's source or its sink (a
    /// Linear task synced to TickTick can hold TickTick subtasks): the task manager owns the
    /// nesting. A parent that is not synced leaves the task at the top level, never drops it. The
    /// order of `tasks` does not matter, as long as every task of the batch is stored. Each task
    /// is updated in place, so what the caller returns carries the stored parent. Todoist and
    /// TickTick nest their tasks.
    #[tracing::instrument(level = "debug", skip_all, fields({ attr::USER_ID } = user_id.to_string()))]
    pub async fn nest_tasks_under_upstream_parents<'a>(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        tasks: impl IntoIterator<Item = &'a mut Task>,
    ) -> Result<(), UniversalInboxError> {
        let mut nested: Vec<(&mut Task, UpstreamNesting)> = tasks
            .into_iter()
            .filter_map(|task| UpstreamNesting::of(task).map(|nesting| (task, nesting)))
            .collect();
        let mut kinds: Vec<ThirdPartyItemKind> = vec![];
        for (_, nesting) in &nested {
            if !kinds.contains(&nesting.item_kind) {
                kinds.push(nesting.item_kind);
            }
        }
        let mut parents: Vec<(ThirdPartyItemKind, HashMap<String, TaskId>)> = vec![];
        for kind in kinds {
            let parent_source_ids: Vec<String> = nested
                .iter()
                .filter(|(_, nesting)| nesting.item_kind == kind)
                .filter_map(|(_, nesting)| nesting.parent_source_id.clone())
                .collect();
            let found = self
                .repository
                .find_task_ids_by_item_source_ids(executor, user_id, kind, &parent_source_ids)
                .await?;
            parents.push((kind, found));
        }
        for (task, nesting) in nested.iter_mut() {
            let parent_source_id = nesting.parent_source_id.take();
            let parent_id = parent_source_id
                .as_ref()
                .and_then(|source_id| {
                    parents
                        .iter()
                        .find(|(kind, _)| *kind == nesting.item_kind)
                        .and_then(|(_, found)| found.get(source_id).copied())
                })
                .filter(|parent_id| *parent_id != task.id);
            if let (Some(source_id), None) = (&parent_source_id, parent_id) {
                debug!(
                    { attr::USER_ID } = user_id.to_string(),
                    "Task {} stays at the top level: its parent {source_id} is not synced", task.id
                );
            }
            if task.parent_id != parent_id {
                self.repository
                    .set_task_parent(executor, task.id, parent_id)
                    .await?;
                task.parent_id = parent_id;
            }
        }
        Ok(())
    }

    /// Mirror each upstream project as a context bound on its `source_id`, with its parent.
    ///
    /// Two passes, so the order of `projects` does not matter: every project is upserted first
    /// (name and archive state), then the parents are resolved on `source_id` and written. A
    /// dangling parent or a parent cycle puts the project at the root. The whole tree is computed
    /// before any parent is written, so no intermediate state holds a cycle.
    #[tracing::instrument(level = "debug", skip_all, fields({ attr::USER_ID } = user_id.to_string()))]
    pub async fn upsert_mirrored_contexts(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
        projects: Vec<MirroredProject>,
    ) -> Result<Vec<UpsertStatus<Box<UiContext>>>, UniversalInboxError> {
        let (parents, rooted) = resolve_mirrored_parents(&projects);
        for (source_id, reason) in rooted {
            let reason = match reason {
                RootedParent::Dangling => "its parent is not in the upstream projects",
                RootedParent::Cycle => "it is part of a parent cycle",
            };
            warn!(
                { attr::USER_ID } = user_id.to_string(),
                "{provider} project {source_id} is mirrored at the root: {reason}"
            );
        }

        let mut upserts = Vec::with_capacity(projects.len());
        for project in &projects {
            upserts.push(
                self.repository
                    .upsert_mirrored_context(executor, user_id, provider, project)
                    .await?,
            );
        }

        // Only a context upstream owns can be an upstream parent: a context the UI owns keeps its
        // own parent, so a mirrored child under it could close a cycle
        let context_ids: HashMap<_, ContextId> = projects
            .iter()
            .zip(&upserts)
            .filter(|(_, upsert)| {
                upsert
                    .value_ref()
                    .binding
                    .as_ref()
                    .is_some_and(|binding| binding.mirrored)
            })
            .map(|(project, upsert)| (project.source_id.clone(), upsert.value_ref().id))
            .collect();
        let mut statuses = Vec::with_capacity(upserts.len());
        for (project, upsert) in projects.iter().zip(upserts) {
            let parent_source_id = parents.get(&project.source_id).cloned().flatten();
            let parent_id = parent_source_id
                .as_ref()
                .and_then(|parent| context_ids.get(parent).copied());
            if let (Some(parent), None) = (&parent_source_id, parent_id) {
                warn!(
                    { attr::USER_ID } = user_id.to_string(),
                    "{provider} project {} is mirrored at the root: its parent {parent} is not \
                     a context upstream owns",
                    project.source_id
                );
            }
            let context_id = upsert.value_ref().id;
            if !self
                .repository
                .set_mirrored_context_parent(executor, context_id, parent_id)
                .await?
            {
                statuses.push(upsert);
                continue;
            }
            let moved = Box::new(
                self.repository
                    .get_context(executor, context_id)
                    .await?
                    .ok_or_else(|| {
                        UniversalInboxError::ItemNotFound(format!("Context {context_id} not found"))
                    })?,
            );
            statuses.push(match upsert {
                UpsertStatus::Created(_) => UpsertStatus::Created(moved),
                UpsertStatus::Updated { old, .. } | UpsertStatus::Untouched(old) => {
                    UpsertStatus::Updated { old, new: moved }
                }
            });
        }
        Ok(statuses)
    }

    /// The task creation results. Nothing is synced when there is no validated and enabled
    /// integration, or when another sync is in flight.
    ///
    /// Once the sync is claimed, a task manager whose projects are mirrored has them mirrored as
    /// contexts before its tasks are fetched: a task is bound to its context as it is synced, and
    /// the inbox is told by its context, so the tasks of a first sync are bound and their inbox
    /// notifications created in that very sync. Best effort: a failure is logged and the tasks
    /// are still synced, the next sync retries the contexts.
    async fn run_sync_third_party_tasks<T, U>(
        &self,
        third_party_task_service: Arc<U>,
        user_id: UserId,
        force_sync: bool,
    ) -> Result<Vec<TaskCreationResult>, UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + Debug,
        U: ThirdPartyTaskService<T>
            + ThirdPartyItemSourceService<T>
            + NotificationSource
            + TaskSource
            + Send
            + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        async fn fetch_and_upsert_third_party_tasks<T, U>(
            task_service: &TaskService,
            executor: &mut Transaction<'_, Postgres>,
            third_party_task_service: Arc<U>,
            user_id: UserId,
            last_tasks_sync_completed_at: Option<DateTime<Utc>>,
        ) -> Result<Vec<TaskCreationResult>, UniversalInboxError>
        where
            T: TryFrom<ThirdPartyItem> + Debug,
            U: ThirdPartyTaskService<T>
                + ThirdPartyItemSourceService<T>
                + NotificationSource
                + TaskSource
                + Send
                + Sync,
            <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
        {
            let third_party_items = task_service
                .third_party_item_service
                .upgrade()
                .context("Unable to access third_party_item_service from task_service")?
                .read()
                .await
                .sync_items(
                    executor,
                    third_party_task_service.clone(),
                    user_id,
                    last_tasks_sync_completed_at,
                )
                .await?;

            let mut task_creation_results = vec![];
            // The default project is resolved once for every item of the sync
            let mut project_seeds = ProjectSeeds::default();
            for third_party_item in third_party_items {
                if let Some(task_creation_result) = task_service
                    .create_task_from_third_party_item(
                        executor,
                        *third_party_item.value(),
                        third_party_task_service.clone(),
                        &mut project_seeds,
                        user_id,
                    )
                    .await?
                {
                    task_creation_results.push(task_creation_result);
                }
            }
            // Once the whole batch is stored, so a parent synced after its child is found
            task_service
                .nest_tasks_under_upstream_parents(
                    executor,
                    user_id,
                    task_creation_results
                        .iter_mut()
                        .map(|result| &mut result.task),
                )
                .await?;
            Ok(task_creation_results)
        }

        let integration_provider_kind = third_party_task_service.get_integration_provider_kind();
        let integration_connection_service = self.integration_connection_service.read().await;

        // Phase 1 — short transaction: check whether this connection is due, and if so
        // atomically claim the sync start (so an overlapping caller racing this one backs
        // off instead of double-syncing), then commit immediately, well before any
        // third-party network I/O. See the notification-side twin
        // (`NotificationService::sync_third_party_notifications`) for the full rationale.
        let mut claim_transaction = self.begin().await.context(format!(
            "Failed to create new transaction while claiming {integration_provider_kind} tasks sync start for user {user_id}"
        ))?;
        // Resolve the effective floor: plan-aware when billing is active,
        // otherwise the global config value. Force-sync bypasses the floor
        // for Paid users; Free users still respect the plan floor (per
        // goals/stripe-billing/facts.md).
        let min_sync_interval_in_minutes = match &self.billing_service {
            Some(billing) => {
                billing
                    .min_sync_interval(
                        &mut claim_transaction,
                        user_id,
                        self.min_sync_tasks_interval_in_minutes,
                        crate::billing::service::SyncKind::Tasks,
                        force_sync,
                    )
                    .await?
            }
            None if !force_sync => self.min_sync_tasks_interval_in_minutes,
            None => Default::default(),
        };

        let Some(integration_connection) = integration_connection_service
            .get_integration_connection_to_sync(
                &mut claim_transaction,
                integration_provider_kind,
                min_sync_interval_in_minutes,
                IntegrationConnectionSyncType::Tasks,
                user_id,
            )
            .await?
        else {
            debug!(
                "No validated {integration_provider_kind} integration found for user {user_id}, skipping tasks sync"
            );
            return Ok(vec![]);
        };

        if !integration_connection.provider.is_sync_tasks_enabled() {
            debug!(
                "{integration_provider_kind} integration for user {user_id} is disabled, skipping tasks sync"
            );
            return Ok(vec![]);
        }

        let synced_before = (min_sync_interval_in_minutes != 0).then(|| {
            Utc::now()
                - TimeDelta::try_minutes(min_sync_interval_in_minutes).unwrap_or_else(|| {
                    panic!(
                        "Invalid `min_sync_tasks_interval_in_minutes` value: {min_sync_interval_in_minutes}"
                    )
                })
        });
        let claimed = integration_connection_service
            .claim_task_sync_start(
                &mut claim_transaction,
                integration_connection.id,
                user_id,
                synced_before,
            )
            .await?;
        claim_transaction.commit().await.context(format!(
            "Failed to commit while claiming {integration_provider_kind} tasks sync start for user {user_id}"
        ))?;
        // Tell the web app now rather than once the whole job is done
        flush_events().await;

        if !claimed {
            debug!(
                "{integration_provider_kind} tasks sync for user {user_id} is already in flight, skipping"
            );
            return Ok(vec![]);
        }

        info!("Syncing {integration_provider_kind} tasks for user {user_id}");

        if let Err(err) = self
            .sync_project_contexts(user_id, integration_provider_kind)
            .await
        {
            warn!(
                { attr::USER_ID } = user_id.to_string(),
                "Failed to synchronize the {integration_provider_kind} project contexts: {err}"
            );
            let mut status_transaction = self.begin().await.context(format!(
                "Failed to create new transaction while checking the {integration_provider_kind} inbox for user {user_id}"
            ))?;
            if self
                .repository
                .get_inbox_context_id(&mut status_transaction, user_id, integration_provider_kind)
                .await?
                .is_none()
            {
                integration_connection_service
                    .error_tasks_sync_status(
                        &mut status_transaction,
                        integration_provider_kind,
                        format!("Failed to synchronize the {integration_provider_kind} projects"),
                        user_id,
                    )
                    .await?;
                status_transaction.commit().await.context(format!(
                    "Failed to commit while recording {integration_provider_kind} tasks sync status for user {user_id}"
                ))?;
                flush_events().await;
                return Err(UniversalInboxError::Recoverable(err.into()));
            }
        }

        // Phase 2 — the actual fetch + upsert, in its own transaction, committed
        // regardless of outcome for the same reason as the notification-side twin: a
        // fetch/upsert failure here was, before this split, still committed (always
        // wrapped as `Recoverable` before reaching `sync_tasks_with_transaction`'s
        // commit/rollback decision).
        let mut sync_transaction = self.begin().await.context(format!(
            "Failed to create new transaction while syncing {integration_provider_kind} tasks for user {user_id}"
        ))?;
        let sync_result = fetch_and_upsert_third_party_tasks(
            self,
            &mut sync_transaction,
            third_party_task_service,
            user_id,
            integration_connection.last_tasks_sync_completed_at,
        )
        .await;
        sync_transaction.commit().await.context(format!(
            "Failed to commit while syncing {integration_provider_kind} tasks for user {user_id}"
        ))?;
        flush_events().await;

        // Phase 3 — short transaction to record the outcome.
        let mut status_transaction = self.begin().await.context(format!(
            "Failed to create new transaction while recording {integration_provider_kind} tasks sync status for user {user_id}"
        ))?;
        let task_creation_results = match sync_result {
            Err(e) => {
                integration_connection_service
                    .error_tasks_sync_status(
                        &mut status_transaction,
                        integration_provider_kind,
                        format!("Failed to fetch tasks from {integration_provider_kind}"),
                        user_id,
                    )
                    .await?;
                status_transaction.commit().await.context(format!(
                    "Failed to commit while recording {integration_provider_kind} tasks sync status for user {user_id}"
                ))?;
                flush_events().await;
                return Err(UniversalInboxError::Recoverable(e.into()));
            }
            Ok(task_creation_results) => {
                integration_connection_service
                    .complete_tasks_sync_status(
                        &mut status_transaction,
                        integration_provider_kind,
                        user_id,
                    )
                    .await?;
                status_transaction.commit().await.context(format!(
                    "Failed to commit while recording {integration_provider_kind} tasks sync status for user {user_id}"
                ))?;
                flush_events().await;
                task_creation_results
            }
        };

        // Recorded on the `sync_tasks_for_source` span
        tracing::Span::current().record(attr::SYNC_ITEMS_COUNT, task_creation_results.len());
        info!(
            { attr::SYNC_ITEMS_COUNT } = task_creation_results.len(),
            "Successfully synced {integration_provider_kind} tasks"
        );

        Ok(task_creation_results)
    }

    /// Save a third party item as a task and apply side effects
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::THIRD_PARTY_ITEM_ID } = third_party_item.id.to_string(),
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn sync_third_party_item_as_task<T, U>(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_task_service: Arc<U>,
        third_party_item: &ThirdPartyItem,
        task_creation_config: Option<TaskCreationConfig>,
        user_id: UserId,
    ) -> Result<UpsertStatus<Box<Task>>, UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + Debug,
        U: ThirdPartyTaskService<T> + TaskSource + Send + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        let sink_provider_kind_hint = task_creation_config
            .as_ref()
            .and_then(|c| c.task_manager_provider_kind);
        let default_project = task_creation_config
            .as_ref()
            .and_then(|c| c.target_project.clone());

        let mut upsert_task = self
            .save_third_party_item_as_task(
                executor,
                third_party_task_service,
                third_party_item,
                task_creation_config,
                user_id,
            )
            .await?;

        if upsert_task.modified_value_ref().is_some() {
            self.apply_synced_task_side_effect(
                executor,
                third_party_item,
                &mut upsert_task,
                sink_provider_kind_hint,
                default_project.as_ref(),
                user_id,
            )
            .await?;
        }

        // Path 1: Auto-delete Linear notifications when a Linear issue is synced as a task
        if let ThirdPartyItemData::LinearIssue(ref linear_issue) = third_party_item.data {
            let integration_connection = self
                .integration_connection_service
                .read()
                .await
                .get_validated_integration_connection_per_kind(
                    executor,
                    IntegrationProviderKind::Linear,
                    user_id,
                )
                .await?;

            if let Some(ref integration_connection) = integration_connection
                && integration_connection
                    .provider
                    .is_auto_delete_notifications_on_task_sync_enabled()
            {
                let deleted_notifications = self
                    .notification_service
                    .upgrade()
                    .context("Unable to access notification_service from task_service")?
                    .read()
                    .await
                    .delete_notifications_for_linear_issue(
                        executor,
                        &linear_issue.id.to_string(),
                        user_id,
                    )
                    .await?;

                if !deleted_notifications.is_empty() {
                    debug!(
                        "Auto-deleted {} Linear notification(s) for issue {} after task sync",
                        deleted_notifications.len(),
                        linear_issue.id
                    );
                }
            }
        }

        Ok(upsert_task)
    }

    /// `config` with the project a new task starts in (`TaskCreationConfig::project`), from
    /// `seeds` when already resolved for the same default project. A task that already exists
    /// keeps its own context, so a stale default only fails a creation
    async fn with_project_seed(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: &ThirdPartyItem,
        config: Option<TaskCreationConfig>,
        seeds: &mut ProjectSeeds,
        user_id: UserId,
    ) -> Result<Option<TaskCreationConfig>, UniversalInboxError> {
        let Some(mut config) = config else {
            return Ok(None);
        };
        if config.project.is_some() {
            return Ok(Some(config));
        }
        let key = (
            config.target_project.clone(),
            config.task_manager_provider_kind,
        );
        let project = match seeds.0.get(&key) {
            Some(project) => project.clone(),
            None => {
                let task_manager = match config.task_manager_provider_kind {
                    Some(task_manager) => task_manager,
                    None => {
                        destination::preferred_task_manager(&self.repository, executor, user_id)
                            .await?
                    }
                };
                let default_project = config
                    .target_project
                    .as_ref()
                    .map(|reference| DefaultProject::new(reference, task_manager));
                match destination::seed_task_project(
                    &self.repository,
                    executor,
                    user_id,
                    default_project.as_ref(),
                    task_manager,
                )
                .await
                {
                    Ok(project) => {
                        seeds.0.insert(key, project.clone());
                        project
                    }
                    Err(err @ UniversalInboxError::UnresolvedTaskDestination(_)) => {
                        let task = self
                            .repository
                            .get_task_for_source_item_id(executor, third_party_item.id.0, user_id)
                            .await?
                            .ok_or(err)?;
                        TaskProject {
                            context_id: task.context_id,
                        }
                    }
                    Err(err) => return Err(err),
                }
            }
        };
        config.project = Some(project);
        Ok(Some(config))
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::THIRD_PARTY_ITEM_ID } = third_party_item.id.to_string(),
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn save_third_party_item_as_task<T, U>(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_task_service: Arc<U>,
        third_party_item: &ThirdPartyItem,
        task_creation_config: Option<TaskCreationConfig>,
        user_id: UserId,
    ) -> Result<UpsertStatus<Box<Task>>, UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + Debug,
        U: ThirdPartyTaskService<T> + TaskSource + Send + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        let data: T = third_party_item.clone().try_into().map_err(|_| {
            anyhow!(
                "Unexpected third party item kind {} for {}",
                third_party_item.kind(),
                third_party_task_service.get_integration_provider_kind()
            )
        })?;

        // A task from a source-only integration (Linear, Slack) starts in its integration's
        // default project. A sync resolves it once for all its items (`ProjectSeeds`), a single
        // item here.
        let task_creation_config = self
            .with_project_seed(
                executor,
                third_party_item,
                task_creation_config,
                &mut ProjectSeeds::default(),
                user_id,
            )
            .await?;
        let task_request = third_party_task_service
            .third_party_item_into_task(
                executor,
                &data,
                third_party_item,
                task_creation_config,
                user_id,
            )
            .await?;
        let upsert_task = self
            .repository
            .create_or_update_task(executor, task_request)
            .await?;
        record_tasks_changed(upsert_task.changed_value().map(|task| &**task));
        Ok(upsert_task)
    }

    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn create_or_update_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task_request: Box<CreateOrUpdateTaskRequest>,
    ) -> Result<UpsertStatus<Box<Task>>, UniversalInboxError> {
        let upsert_task = self
            .repository
            .create_or_update_task(executor, task_request)
            .await?;
        record_tasks_changed(upsert_task.changed_value().map(|task| &**task));
        Ok(upsert_task)
    }

    #[tracing::instrument(
        level = "info",
        skip_all,
        fields(
            { attr::SYNC_SOURCE_KIND } = source.to_string(),
            { attr::USER_ID } = user_id.to_string(),
            { attr::SYNC_FORCE } = force_sync,
            { attr::SYNC_ITEMS_COUNT } = tracing::field::Empty,
            { attr::ERROR_TYPE } = tracing::field::Empty
        )
    )]
    async fn sync_tasks_for_source(
        &self,
        source: TaskSyncSourceKind,
        user_id: UserId,
        force_sync: bool,
    ) -> Result<Vec<TaskCreationResult>, UniversalInboxError> {
        let result: Result<Vec<TaskCreationResult>, UniversalInboxError> = async move {
            match source {
                TaskSyncSourceKind::Todoist => {
                    self.sync_third_party_tasks(self.todoist_service.clone(), user_id, force_sync)
                        .await
                }
                TaskSyncSourceKind::Linear => {
                    self.sync_third_party_tasks(self.linear_service.clone(), user_id, force_sync)
                        .await
                }
                TaskSyncSourceKind::TickTick => {
                    self.sync_third_party_tasks(self.ticktick_service.clone(), user_id, force_sync)
                        .await
                }
            }
        }
        .await;
        result.record_span_error()
    }

    // no-span: thin wrapper, sync_tasks_for_source has the span
    pub async fn sync_tasks_with_transaction(
        &self,
        source: TaskSyncSourceKind,
        user_id: UserId,
        force_sync: bool,
    ) -> Result<Vec<TaskCreationResult>, UniversalInboxError> {
        self.sync_tasks_for_source(source, user_id, force_sync)
            .await
    }

    #[tracing::instrument(level = "debug", skip_all, fields({ attr::USER_ID } = user_id.to_string(), { attr::SYNC_FORCE } = force_sync))]
    pub async fn sync_all_tasks(
        &self,
        user_id: UserId,
        force_sync: bool,
    ) -> Result<Vec<TaskCreationResult>, UniversalInboxError> {
        let sync_result_from_todoist = self
            .sync_tasks_with_transaction(TaskSyncSourceKind::Todoist, user_id, force_sync)
            .await?;
        let sync_result_from_linear = self
            .sync_tasks_with_transaction(TaskSyncSourceKind::Linear, user_id, force_sync)
            .await?;
        let sync_result_from_ticktick = self
            .sync_tasks_with_transaction(TaskSyncSourceKind::TickTick, user_id, force_sync)
            .await?;
        Ok(sync_result_from_todoist
            .into_iter()
            .chain(sync_result_from_linear)
            .chain(sync_result_from_ticktick)
            .collect())
    }

    #[tracing::instrument(level = "debug", skip_all, fields({ attr::SYNC_SOURCE_KIND } = ?source, { attr::SYNC_FORCE } = force_sync))]
    pub async fn sync_tasks_for_all_users(
        &self,
        source: Option<TaskSyncSourceKind>,
        force_sync: bool,
    ) -> Result<(), UniversalInboxError> {
        let service = self.user_service.clone();
        let mut transaction = service
            .begin()
            .await
            .context("Failed to create new transaction while syncing tasks for all users")?;
        let users = service.fetch_all_users(&mut transaction).await?;

        for user in users {
            // Panic boundary: a malformed upstream value that panics while syncing
            // one user must not abort the sync for every other user of the instance.
            if let Err(panic) =
                AssertUnwindSafe(self.sync_tasks_for_user(source, user.id, force_sync))
                    .catch_unwind()
                    .await
            {
                error!(
                    "Panic while syncing tasks for user {}: {}",
                    user.id,
                    panic_message(&panic)
                );
            }
        }

        Ok(())
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::SYNC_SOURCE_KIND } = source.map(|source| source.to_string()),
            { attr::USER_ID } = user_id.to_string(),
            { attr::SYNC_FORCE } = force_sync,
            { attr::SYNC_ITEMS_COUNT } = tracing::field::Empty
        )
    )]
    pub async fn sync_tasks_for_user(
        &self,
        source: Option<TaskSyncSourceKind>,
        user_id: UserId,
        force_sync: bool,
    ) -> Result<(), UniversalInboxError> {
        info!("Syncing tasks for user {user_id}");

        let sync_result = if let Some(source) = source {
            self.sync_tasks_with_transaction(source, user_id, force_sync)
                .await
        } else {
            self.sync_all_tasks(user_id, force_sync).await
        };
        match sync_result {
            Ok(tasks) => {
                tracing::Span::current().record(attr::SYNC_ITEMS_COUNT, tasks.len());
                info!(
                    { attr::SYNC_ITEMS_COUNT } = tasks.len(),
                    "Tasks successfully synced"
                )
            }
            Err(err) => error!("Failed to sync tasks for user {user_id}: {err:?}"),
        };

        Ok(())
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::TASK_ID } = task_id.to_string(),
            { attr::USER_ID } = for_user_id.to_string()
        )
    )]
    pub async fn patch_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task_id: TaskId,
        patch: &TaskPatch,
        for_user_id: UserId,
    ) -> Result<UpdateStatus<Box<Task>>, UniversalInboxError> {
        // `sink_item_id` can arrive from the HTTP / MCP patch body: only let a
        // task point at a third-party item its owner owns, otherwise reading
        // the task back would return another user's item.
        if let Some(sink_item_id) = patch.sink_item_id
            && !self
                .repository
                .is_third_party_item_owned_by(executor, sink_item_id, for_user_id)
                .await?
        {
            return Err(UniversalInboxError::Forbidden(format!(
                "Third party item {sink_item_id} does not belong to user {for_user_id}"
            )));
        }

        let local_assignment = match &patch.destination {
            Some(TaskDestination::Context(context_id)) => {
                self.local_task_assignment(executor, task_id, *context_id, for_user_id)
                    .await?
            }
            _ => None,
        };
        let patch_without_move;
        let upstream_patch = match local_assignment {
            Some(_) => {
                patch_without_move = TaskPatch {
                    destination: None,
                    ..patch.clone()
                };
                &patch_without_move
            }
            None => patch,
        };
        let destination = match (local_assignment, &patch.destination) {
            (Some(assignment), _) => Some(assignment),
            (None, Some(destination)) => Some(
                self.resolve_task_destination(executor, destination, for_user_id)
                    .await?,
            ),
            (None, None) => None,
        };
        let mut updated_task = self
            .repository
            .update_task(executor, task_id, patch, destination.as_ref(), for_user_id)
            .await?;
        // A TickTick project id destination to a list not mirrored yet leaves no context id to
        // compare: a move between two lists sharing a name leaves the row as it is, and is still
        // a change to send upstream. Remove once the picker sends contexts only (qk5d.14).
        if let Some(task) = &updated_task.result
            && moves_to_another_ticktick_project(task, patch.destination.as_ref())
        {
            updated_task.updated = true;
        }
        record_tasks_changed(updated_task.changed_value().map(|task| &**task));

        if let UpdateStatus {
            updated: _,
            result: Some(task),
        } = &updated_task
            && (task.kind == TaskSourceKind::Todoist || task.kind == TaskSourceKind::TickTick)
            && patch.status.is_some()
        {
            let notification_patch = NotificationPatch {
                status: Some(NotificationStatus::Deleted),
                ..Default::default()
            };

            self.notification_service
                .upgrade()
                .context("Unable to access notification_service from task_service")?
                .read()
                .await
                .patch_notifications_for_task(executor, task.id, None, &notification_patch)
                .await?;
        }

        #[expect(
            clippy::collapsible_match,
            reason = "the nested if awaits a fallible repository call, which a match guard cannot do"
        )]
        match updated_task {
            UpdateStatus {
                updated: true,
                result: Some(ref task),
            } if *upstream_patch != TaskPatch::default() => {
                self.apply_task_third_party_item_side_effect(
                    executor,
                    upstream_patch,
                    &task.source_item,
                    for_user_id,
                )
                .await?;

                if let Some(sink_item) = &task.sink_item
                    && task.source_item.id != sink_item.id
                {
                    self.apply_task_third_party_item_side_effect(
                        executor,
                        upstream_patch,
                        sink_item,
                        for_user_id,
                    )
                    .await?;
                }
            }
            UpdateStatus {
                updated: false,
                result: None,
            } => {
                if self.repository.does_task_exist(executor, task_id).await? {
                    return Err(UniversalInboxError::Forbidden(format!(
                        "Only the owner of the task {task_id} can patch it"
                    )));
                }
            }
            _ => {}
        }

        Ok(updated_task)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_ID } = notification.id.to_string(),
            { attr::TASK_ID } = task_id.to_string(),
            { attr::USER_ID } = for_user_id.to_string()
        )
    )]
    pub async fn link_notification_with_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification: &Notification,
        task_id: TaskId,
        for_user_id: UserId,
    ) -> Result<Box<Task>, UniversalInboxError> {
        let task = self
            .get_task(executor, task_id, for_user_id)
            .await?
            .ok_or_else(|| {
                UniversalInboxError::Unexpected(anyhow!(
                    "Cannot link notification {} with unknown task {task_id}",
                    notification.id
                ))
            })?;

        let updated_task = self
            .patch_task(
                executor,
                task_id,
                &TaskPatch {
                    body: Some(format!(
                        "{}\n- [{}]({})",
                        task.body,
                        notification.title,
                        notification.get_html_url()
                    )),
                    ..Default::default()
                },
                for_user_id,
            )
            .await?;

        if let Some(task) = updated_task.result {
            Ok(task)
        } else {
            Err(UniversalInboxError::Unexpected(anyhow!(
                "Cannot update task {task_id} body while linking notification {} to it",
                notification.id
            )))
        }
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn search_projects(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        matches: &str,
        user_id: UserId,
        task_provider_kind: IntegrationProviderKind,
    ) -> Result<Vec<ProjectSummary>, UniversalInboxError> {
        match task_provider_kind {
            IntegrationProviderKind::TickTick => {
                self.ticktick_service
                    .search_projects(executor, matches, user_id)
                    .await
            }
            // Todoist projects are mirrored as contexts: `search_contexts`
            IntegrationProviderKind::Todoist => Err(UniversalInboxError::UnsupportedAction(
                "Todoist projects are searched as contexts (GET /contexts/search)".to_string(),
            )),
            _ => Err(UniversalInboxError::UnsupportedAction(format!(
                "Project search is not supported for {task_provider_kind}"
            ))),
        }
    }

    /// The user's contexts where one segment of the path contains `matches`, case-insensitively
    /// (a plain substring, never a pattern), with their path. For `Destination`, the contexts a
    /// task can be bound to (active, mirroring a task manager project); for `Navigate`, every
    /// context. `task_manager` keeps the contexts bound to it.
    ///
    /// Order: with an empty `matches` the inbox first; then the contexts whose own name matches
    /// before those matching only through a parent; then by path.
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    pub async fn search_contexts(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        matches: &str,
        task_manager: Option<IntegrationProviderKind>,
        purpose: ContextSearchPurpose,
        user_id: UserId,
    ) -> Result<Vec<ContextSearchResult>, UniversalInboxError> {
        let contexts = self
            .repository
            .list_contexts_for_user(executor, user_id)
            .await?;
        let summaries = summarize_contexts(&contexts);
        let mut capabilities = capabilities_of(&contexts);
        let matches = matches.trim().to_lowercase();
        let mut found: Vec<(bool, ContextSearchResult)> = contexts
            .iter()
            .filter(|context| match purpose {
                ContextSearchPurpose::Destination => context
                    .task_destination_provider()
                    .is_some_and(|provider| task_manager.is_none_or(|wanted| wanted == provider)),
                ContextSearchPurpose::Navigate => task_manager.is_none_or(|wanted| {
                    context
                        .binding
                        .as_ref()
                        .is_some_and(|binding| binding.provider == wanted)
                }),
            })
            .filter_map(|context| {
                Some(ContextSearchResult {
                    summary: summaries.get(&context.id).cloned()?,
                    capabilities: capabilities.remove(&context.id)?,
                })
            })
            .filter_map(|result| {
                let summary = &result.summary;
                let name_matches = summary.name.to_lowercase().contains(&matches);
                (name_matches
                    || summary
                        .path
                        .iter()
                        .any(|segment| segment.to_lowercase().contains(&matches)))
                .then_some((name_matches, result))
            })
            .collect();
        let inbox_first = matches.is_empty();
        found.sort_by(|(a_name, a), (b_name, b)| {
            (inbox_first && b.summary.is_inbox)
                .cmp(&(inbox_first && a.summary.is_inbox))
                .then(b_name.cmp(a_name))
                .then_with(|| a.summary.display_path().cmp(&b.summary.display_path()))
        });
        Ok(found.into_iter().map(|(_, result)| result).collect())
    }

    /// The context `context_id` the task `task_id` is assigned to in Universal Inbox only, never
    /// moved upstream: a task of the task manager that is not the context provider can go to any
    /// active context. `None` for any other task: its task manager places it.
    async fn local_task_assignment(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task_id: TaskId,
        context_id: ContextId,
        user_id: UserId,
    ) -> Result<Option<TaskProject>, UniversalInboxError> {
        let Some(task_manager) = self
            .repository
            .get_one_task(executor, task_id)
            .await?
            .filter(|task| task.user_id == user_id)
            .and_then(|task| task.task_manager())
        else {
            return Ok(None);
        };
        let context_provider = destination::context_provider(&self.repository, executor, user_id)
            .await?
            .map(IntegrationProviderKind::from);
        if context_provider.is_none_or(|context_provider| context_provider == task_manager) {
            return Ok(None);
        }
        let context = self
            .repository
            .get_context(executor, context_id)
            .await?
            .filter(|context| context.user_id == user_id)
            .ok_or_else(|| {
                UniversalInboxError::UnresolvedTaskDestination(format!(
                    "Project {context_id} does not exist"
                ))
            })?;
        if context.status != ContextStatus::Active {
            return Err(UniversalInboxError::UnresolvedTaskDestination(format!(
                "‘{}’ is {}, so it takes no task. Choose another context.",
                context.name,
                context.status.to_string().to_lowercase()
            )));
        }
        Ok(Some(TaskProject {
            context_id: context.id,
        }))
    }

    /// `destination` as the task is bound to it: its context, which for a TickTick project must
    /// be mirrored already. A destination that does not resolve is an error, nothing is created.
    #[tracing::instrument(level = "debug", skip_all, fields({ attr::USER_ID } = user_id.to_string()))]
    pub async fn resolve_task_destination(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        destination: &TaskDestination,
        user_id: UserId,
    ) -> Result<TaskProject, UniversalInboxError> {
        match destination {
            TaskDestination::Context(context_id) => {
                let (context, _) = destination::resolve_context(
                    &self.repository,
                    executor,
                    user_id,
                    *context_id,
                    None,
                )
                .await?;
                Ok(TaskProject {
                    context_id: context.id,
                })
            }
            TaskDestination::TickTickProject(project_id) => {
                self.ticktick_service
                    .resolve_project_for_user(executor, project_id, user_id)
                    .await?;
                let mirrored = self
                    .repository
                    .get_mirrored_context_id(
                        executor,
                        user_id,
                        IntegrationProviderKind::TickTick,
                        &TickTickList::of_project_id(&project_id.0).source_id(),
                    )
                    .await?;
                if let Some(context_id) = mirrored {
                    return Ok(TaskProject { context_id });
                }
                let ticktick_is_context_provider =
                    destination::context_provider(&self.repository, executor, user_id).await?
                        == Some(UpstreamProvider::TickTick);
                if ticktick_is_context_provider {
                    return Err(UniversalInboxError::UnresolvedTaskDestination(format!(
                        "The TickTick project {project_id} is not synchronized yet"
                    )));
                }
                let context_id = destination::inbox_context_id(
                    &self.repository,
                    executor,
                    user_id,
                    IntegrationProviderKind::TickTick,
                )
                .await?;
                Ok(TaskProject { context_id })
            }
        }
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::THIRD_PARTY_ITEM_ID } = third_party_item.id.to_string(),
            { attr::USER_ID } = for_user_id.to_string()
        )
    )]
    pub async fn apply_task_third_party_item_side_effect(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        patch: &TaskPatch,
        third_party_item: &ThirdPartyItem,
        for_user_id: UserId,
    ) -> Result<(), UniversalInboxError> {
        // Skip side effects for test accounts
        let user = self.user_service.get_user(executor, for_user_id).await?;
        if let Some(user) = user
            && user.is_testing
        {
            debug!("Skipping task side effects for test account {for_user_id}");
            return Ok(());
        }

        match third_party_item.get_third_party_item_source_kind() {
            ThirdPartyItemSourceKind::Todoist => {
                self.apply_updated_task_side_effect(
                    executor,
                    self.todoist_service.clone(),
                    patch,
                    third_party_item,
                    for_user_id,
                )
                .await
            }
            ThirdPartyItemSourceKind::TickTick => {
                self.apply_updated_task_side_effect(
                    executor,
                    self.ticktick_service.clone(),
                    patch,
                    third_party_item,
                    for_user_id,
                )
                .await
            }
            ThirdPartyItemSourceKind::LinearIssue => {
                self.apply_updated_task_side_effect(
                    executor,
                    self.linear_service.clone(),
                    patch,
                    third_party_item,
                    for_user_id,
                )
                .await
            }
            ThirdPartyItemSourceKind::SlackReaction => {
                self.apply_updated_task_side_effect::<SlackReaction, SlackService>(
                    executor,
                    self.slack_service.clone(),
                    patch,
                    third_party_item,
                    for_user_id,
                )
                .await
            }
            kind => Err(UniversalInboxError::Unexpected(anyhow!(
                "Cannot apply task side effect for third party item source kind {kind}"
            ))),
        }
    }
}

/// Record a realtime event for the users of the changed `tasks`.
fn record_tasks_changed<'a>(tasks: impl IntoIterator<Item = &'a Task>) {
    for task in tasks {
        record_event(
            task.user_id,
            RealtimeEventKind::TasksChanged,
            Some(task.id.0),
        );
    }
}

/// Whether `destination` moves `task` to another TickTick project, told from the task's TickTick
/// item: the row keeps the project name only, and two TickTick lists can share a name
fn moves_to_another_ticktick_project(task: &Task, destination: Option<&TaskDestination>) -> bool {
    let Some(TaskDestination::TickTickProject(project_id)) = destination else {
        return false;
    };
    [Some(&task.source_item), task.sink_item.as_ref()]
        .into_iter()
        .flatten()
        .find_map(|item| match &item.data {
            ThirdPartyItemData::TickTickItem(ticktick_item) => {
                Some(ticktick_item.project_id != project_id.0)
            }
            _ => None,
        })
        .unwrap_or(false)
}

/// How a task manager owning the nesting of its tasks nests one: under the task whose item of the
/// same kind it names
struct UpstreamNesting {
    /// The kind of item the parent is looked up by, as the parent's source or sink
    item_kind: ThirdPartyItemKind,
    /// `None`: a top-level task
    parent_source_id: Option<String>,
}

impl UpstreamNesting {
    /// How the task manager of `task` nests it, if it owns its nesting
    fn of(task: &Task) -> Option<Self> {
        match (task.kind, &task.source_item.data) {
            (TaskSourceKind::TickTick, ThirdPartyItemData::TickTickItem(item)) => Some(Self {
                item_kind: ThirdPartyItemKind::TickTickItem,
                parent_source_id: item.parent_id.clone(),
            }),
            (TaskSourceKind::Todoist, ThirdPartyItemData::TodoistItem(item)) => Some(Self {
                item_kind: ThirdPartyItemKind::TodoistItem,
                parent_source_id: item.parent_id.clone(),
            }),
            // Linear issues and Slack reactions carry no parent edge here, so their tasks stay at the
            // top level (a Todoist or TickTick subtask still nests under them, through their sink item)
            _ => None,
        }
    }
}
