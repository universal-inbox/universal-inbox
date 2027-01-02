use std::{
    fmt::Debug,
    panic::AssertUnwindSafe,
    sync::{Arc, Weak},
};

use anyhow::{Context, anyhow};

use chrono::{DateTime, TimeDelta, Utc};
use futures::FutureExt;
use sqlx::{Postgres, Transaction};
use tokio::sync::RwLock;
use tokio_retry::{
    Retry,
    strategy::{ExponentialBackoff, jitter},
};
use tracing::{debug, error, info};

use universal_inbox::{
    Page, PageToken,
    integration_connection::{
        integrations::{ticktick::TickTickConfig, todoist::TodoistConfig},
        provider::{IntegrationProvider, IntegrationProviderKind},
    },
    notification::{
        Notification, NotificationId, NotificationListOrder, NotificationSource,
        NotificationSourceKind, NotificationStatus, NotificationSyncSourceKind,
        NotificationWithTask,
        service::{InvitationPatch, NotificationPatch},
    },
    realtime::RealtimeEventKind,
    task::{DueDate, Task, TaskCreation, TaskId, TaskStatus, service::TaskPatch},
    third_party::{
        integrations::{
            google_calendar::{
                EventMethod, GoogleCalendarEvent, GoogleCalendarEventAttendeeResponseStatus,
            },
            linear::LinearNotification,
            notion::{NotionBlock, NotionComment},
            slack::{SlackReaction, SlackThread},
        },
        item::{ThirdPartyItem, ThirdPartyItemData, ThirdPartyItemId, ThirdPartyItemKind},
    },
    user::UserId,
};

use crate::observability::RecordSpanError;
use crate::observability::attr;
use crate::universal_inbox::audit::actor_context::with_system_actor;
use crate::{
    integrations::{
        github::GithubService, google_calendar::GoogleCalendarService,
        google_drive::GoogleDriveService, google_mail::GoogleMailService, linear::LinearService,
        notification::ThirdPartyNotificationSourceService, notion::NotionService,
        slack::SlackService, third_party::ThirdPartyItemSourceService,
    },
    jobs::{JobStorage, UniversalInboxJob, push_job},
    repository::{
        Repository, notification::NotificationRepository, task::TaskRepository,
        third_party::ThirdPartyItemRepository,
    },
    universal_inbox::{
        UniversalInboxError, UpdateStatus, UpsertStatus,
        integration_connection::service::{
            IntegrationConnectionService, IntegrationConnectionSyncType,
        },
        realtime::{flush_events, record_event},
        task::service::TaskService,
        third_party::service::ThirdPartyItemService,
        user::service::UserService,
    },
    utils::panic::panic_message,
};

// tag: New notification integration
pub struct NotificationService {
    pub(super) repository: Arc<Repository>,
    pub github_service: Arc<GithubService>,
    pub linear_service: Arc<LinearService>,
    pub google_calendar_service: Arc<GoogleCalendarService>,
    pub google_drive_service: Arc<RwLock<GoogleDriveService>>,
    pub google_mail_service: Arc<RwLock<GoogleMailService>>,
    pub slack_service: Arc<SlackService>,
    pub notion_service: Arc<NotionService>,
    pub(super) task_service: Weak<RwLock<TaskService>>,
    pub integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
    pub(super) third_party_item_service: Weak<RwLock<ThirdPartyItemService>>,
    user_service: Arc<UserService>,
    min_sync_notifications_interval_in_minutes: i64,
    /// Optional plan-aware sync-interval source. `None` on instances without
    /// `[billing]` configured (today's behaviour preserved for self-hosters).
    billing_service: Option<Arc<crate::billing::service::BillingService>>,
}

impl NotificationService {
    #[expect(
        clippy::too_many_arguments,
        reason = "constructor takes each repository, client and sibling service this service depends on"
    )]
    pub fn new(
        repository: Arc<Repository>,
        github_service: Arc<GithubService>,
        linear_service: Arc<LinearService>,
        google_calendar_service: Arc<GoogleCalendarService>,
        google_drive_service: Arc<RwLock<GoogleDriveService>>,
        google_mail_service: Arc<RwLock<GoogleMailService>>,
        slack_service: Arc<SlackService>,
        notion_service: Arc<NotionService>,
        task_service: Weak<RwLock<TaskService>>,
        integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
        third_party_item_service: Weak<RwLock<ThirdPartyItemService>>,
        user_service: Arc<UserService>,
        min_sync_notifications_interval_in_minutes: i64,
        // Plan-aware sync-interval source. `None` on instances without
        // `[billing]` configured. Required at construction so "billing is
        // wired" is a type-enforced invariant, not a post-hoc mutation.
        billing_service: Option<Arc<crate::billing::service::BillingService>>,
    ) -> NotificationService {
        NotificationService {
            repository,
            github_service,
            linear_service,
            google_calendar_service,
            google_drive_service,
            google_mail_service,
            slack_service,
            notion_service,
            task_service,
            integration_connection_service,
            third_party_item_service,
            user_service,
            min_sync_notifications_interval_in_minutes,
            billing_service,
        }
    }

    pub fn set_task_service(&mut self, task_service: Weak<RwLock<TaskService>>) {
        self.task_service = task_service;
    }

    // no-span: transaction plumbing, the caller's span covers it
    pub async fn begin(&self) -> Result<Transaction<'_, Postgres>, UniversalInboxError> {
        self.repository.begin().await
    }
    #[tracing::instrument(
        level = "info",
        skip_all,
        fields(
            { attr::NOTIFICATION_ID } = notification.id.to_string(),
            { attr::NOTIFICATION_APPLY_TASK_SIDE_EFFECTS } = apply_task_side_effects,
            { attr::USER_ID } = for_user_id.to_string(),
            { attr::ERROR_TYPE } = tracing::field::Empty
        )
    )]
    pub async fn apply_notification_side_effects(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification: &mut Notification,
        patch: &NotificationPatch,
        apply_task_side_effects: bool,
        for_user_id: UserId,
    ) -> Result<(), UniversalInboxError> {
        let result: Result<(), UniversalInboxError> = async move {
            // Skip side effects for test accounts
            let user = self.user_service.get_user(executor, for_user_id).await?;
            if let Some(user) = user
                && user.is_testing
            {
                debug!("Skipping notification side effects for test account {for_user_id}");
                return Ok(());
            }

            debug!(
                "Applying {} side effects for updated notification from third party item {}",
                notification.kind, notification.source_item.id
            );
            // tag: New notification integration
            match notification.kind {
                NotificationSourceKind::Github => {
                    self.apply_updated_notification_side_effect(
                        executor,
                        self.github_service.clone(),
                        patch,
                        &mut notification.source_item,
                        for_user_id,
                    )
                    .await?;
                }
                NotificationSourceKind::Linear => {
                    self.apply_updated_notification_side_effect(
                        executor,
                        self.linear_service.clone(),
                        patch,
                        &mut notification.source_item,
                        for_user_id,
                    )
                    .await?
                }
                NotificationSourceKind::GoogleCalendar => {
                    // Google Calendar events are derived from Google Mail threads
                    if let Some(ref mut source_item) = notification.source_item.source_item {
                        match source_item.kind() {
                            ThirdPartyItemKind::GoogleMailThread => {
                                self.apply_updated_notification_side_effect(
                                    executor,
                                    (*self.google_mail_service.read().await).clone().into(),
                                    patch,
                                    source_item,
                                    for_user_id,
                                )
                                .await?
                            }
                            ThirdPartyItemKind::TodoistItem
                            | ThirdPartyItemKind::TickTickItem
                            | ThirdPartyItemKind::SlackReaction
                            | ThirdPartyItemKind::SlackThread
                            | ThirdPartyItemKind::LinearIssue
                            | ThirdPartyItemKind::LinearNotification
                            | ThirdPartyItemKind::GithubNotification
                            | ThirdPartyItemKind::GoogleCalendarEvent
                            | ThirdPartyItemKind::GoogleDriveComment
                            | ThirdPartyItemKind::NotionComment
                            | ThirdPartyItemKind::NotionBlock
                            | ThirdPartyItemKind::WebPage => {}
                        }
                    }

                    self.apply_updated_notification_side_effect(
                        executor,
                        self.google_calendar_service.clone(),
                        patch,
                        &mut notification.source_item,
                        for_user_id,
                    )
                    .await?
                }
                NotificationSourceKind::GoogleDrive => {
                    self.apply_updated_notification_side_effect(
                        executor,
                        (*self.google_drive_service.read().await).clone().into(),
                        patch,
                        &mut notification.source_item,
                        for_user_id,
                    )
                    .await?
                }
                NotificationSourceKind::GoogleMail => {
                    self.apply_updated_notification_side_effect(
                        executor,
                        (*self.google_mail_service.read().await).clone().into(),
                        patch,
                        &mut notification.source_item,
                        for_user_id,
                    )
                    .await?
                }
                NotificationSourceKind::Slack => {
                    match notification.source_item.data {
                        ThirdPartyItemData::SlackReaction(_) => self
                            .apply_updated_notification_side_effect::<SlackReaction, SlackService>(
                                executor,
                                self.slack_service.clone(),
                                patch,
                                &mut notification.source_item,
                                for_user_id,
                            )
                            .await?,
                        ThirdPartyItemData::SlackThread(_) => self
                            .apply_updated_notification_side_effect::<SlackThread, SlackService>(
                                executor,
                                self.slack_service.clone(),
                                patch,
                                &mut notification.source_item,
                                for_user_id,
                            )
                            .await?,
                        ThirdPartyItemData::TodoistItem(_)
                        | ThirdPartyItemData::TickTickItem(_)
                        | ThirdPartyItemData::LinearIssue(_)
                        | ThirdPartyItemData::LinearNotification(_)
                        | ThirdPartyItemData::GithubNotification(_)
                        | ThirdPartyItemData::GoogleMailThread(_)
                        | ThirdPartyItemData::GoogleCalendarEvent(_)
                        | ThirdPartyItemData::GoogleDriveComment(_)
                        | ThirdPartyItemData::NotionComment(_)
                        | ThirdPartyItemData::NotionBlock(_)
                        | ThirdPartyItemData::WebPage(_) => {
                            return Err(UniversalInboxError::Unexpected(anyhow!(
                                "Unsupported Slack notification data type for third party item {}",
                                notification.source_item.id
                            )));
                        }
                    }
                }
                NotificationSourceKind::Todoist | NotificationSourceKind::TickTick => {
                    if let Some(NotificationStatus::Deleted) = patch.status {
                        if let Some(task_id) = notification.task_id {
                            if apply_task_side_effects {
                                self.task_service
                                    .upgrade()
                                    .context(
                                        "Unable to access task_service from notification_service",
                                    )?
                                    .read()
                                    .await
                                    .patch_task(
                                        executor,
                                        task_id,
                                        &TaskPatch {
                                            status: Some(TaskStatus::Deleted),
                                            ..Default::default()
                                        },
                                        for_user_id,
                                    )
                                    .await?;
                            }
                        } else {
                            return Err(UniversalInboxError::Unexpected(anyhow!(
                                "{} notification {} is expected to be linked to a task",
                                notification.kind,
                                notification.id
                            )));
                        }
                        // Other actions than delete or snoozing is not supported
                    } else if patch.snoozed_until.is_none() {
                        return Err(UniversalInboxError::UnsupportedAction(format!(
                            "Cannot update the status of {} notification {}, update task's project",
                            notification.kind, notification.id
                        )));
                    }
                }
                NotificationSourceKind::API => {
                    // API notifications do not have side effects
                }
                NotificationSourceKind::Notion => {
                    // The Notion public API has no read, archive or unsubscribe
                    // for comments and mentions: status changes stay local
                }
            };

            if let Some(task_id) = patch.task_id
                && apply_task_side_effects
            {
                self.task_service
                    .upgrade()
                    .context("Unable to access task_service from notification_service")?
                    .read()
                    .await
                    .link_notification_with_task(executor, notification, task_id, for_user_id)
                    .await?;
            }

            Ok(())
        }
        .await;
        result.record_span_error()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::THIRD_PARTY_ITEM_ID } = source_item.id.to_string(),
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn apply_updated_notification_side_effect<T, U>(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification_source_service: Arc<U>,
        patch: &NotificationPatch,
        source_item: &mut ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + Debug,
        U: ThirdPartyNotificationSourceService<T, Error = UniversalInboxError>
            + NotificationSource
            + Send
            + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        match patch.status {
            Some(NotificationStatus::Deleted) => {
                match &mut source_item.data {
                    ThirdPartyItemData::SlackThread(slack_thread) => {
                        slack_thread.last_read =
                            Some(slack_thread.messages.last().origin.ts.clone());

                        self.third_party_item_service
                            .upgrade()
                            .context(
                                "Unable to access third_party_item_service from notification_service",
                            )?
                            .read()
                            .await
                            .create_or_update_third_party_item(
                                executor,
                                Box::new(source_item.clone()),
                            )
                            .await?;
                    }
                    ThirdPartyItemData::TodoistItem(_)
                    | ThirdPartyItemData::TickTickItem(_)
                    | ThirdPartyItemData::SlackReaction(_)
                    | ThirdPartyItemData::LinearIssue(_)
                    | ThirdPartyItemData::LinearNotification(_)
                    | ThirdPartyItemData::GithubNotification(_)
                    | ThirdPartyItemData::GoogleMailThread(_)
                    | ThirdPartyItemData::GoogleCalendarEvent(_)
                    | ThirdPartyItemData::GoogleDriveComment(_)
                    | ThirdPartyItemData::NotionComment(_)
                    | ThirdPartyItemData::NotionBlock(_)
                    | ThirdPartyItemData::WebPage(_) => {}
                }

                notification_source_service
                    .delete_notification_from_source(executor, source_item, user_id)
                    .await
            }
            Some(NotificationStatus::Unsubscribed) => {
                match &mut source_item.data {
                    ThirdPartyItemData::SlackThread(slack_thread) => {
                        slack_thread.subscribed = false;

                        self.third_party_item_service
                            .upgrade()
                            .context(
                                "Unable to access third_party_item_service from notification_service",
                            )?
                            .read()
                            .await
                            .create_or_update_third_party_item(
                                executor,
                                Box::new(source_item.clone()),
                            )
                            .await?;
                    }
                    ThirdPartyItemData::TodoistItem(_)
                    | ThirdPartyItemData::TickTickItem(_)
                    | ThirdPartyItemData::SlackReaction(_)
                    | ThirdPartyItemData::LinearIssue(_)
                    | ThirdPartyItemData::LinearNotification(_)
                    | ThirdPartyItemData::GithubNotification(_)
                    | ThirdPartyItemData::GoogleMailThread(_)
                    | ThirdPartyItemData::GoogleCalendarEvent(_)
                    | ThirdPartyItemData::GoogleDriveComment(_)
                    | ThirdPartyItemData::NotionComment(_)
                    | ThirdPartyItemData::NotionBlock(_)
                    | ThirdPartyItemData::WebPage(_) => {}
                }

                notification_source_service
                    .unsubscribe_notification_from_source(executor, source_item, user_id)
                    .await
            }
            _ => {
                if let Some(snoozed_until) = patch.snoozed_until {
                    notification_source_service
                        .snooze_notification_from_source(
                            executor,
                            source_item,
                            snoozed_until,
                            user_id,
                        )
                        .await
                } else {
                    Ok(())
                }
            }
        }
    }

    #[tracing::instrument(
        level = "debug", 
        skip_all,
        fields(
            { attr::NOTIFICATION_STATUS } = status.iter().map(|s| s.to_string()).collect::<Vec<String>>().join(","),
            { attr::NOTIFICATION_LIST_INCLUDE_SNOOZED } = include_snoozed_notifications,
            { attr::TASK_ID } = task_id.map(|id| id.to_string()),
            { attr::NOTIFICATION_LIST_ORDER_BY } = ?order_by,
            { attr::NOTIFICATION_LIST_SOURCES } = ?from_sources,
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    #[expect(
        clippy::too_many_arguments,
        reason = "one argument per optional notification list filter"
    )]
    pub async fn list_notifications(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        status: Vec<NotificationStatus>,
        include_snoozed_notifications: bool,
        only_snoozed_notifications: bool,
        task_id: Option<TaskId>,
        order_by: NotificationListOrder,
        from_sources: Vec<NotificationSourceKind>,
        page_token: Option<PageToken>,
        user_id: UserId,
    ) -> Result<Page<NotificationWithTask>, UniversalInboxError> {
        // Sync scheduling used to run here, on this same read transaction (see
        // `IntegrationConnectionService::schedule_due_syncs` for the replacement and why).
        // Callers that want to trigger a sync now call it themselves, after this
        // transaction has committed.
        self.repository
            .fetch_all_notifications(
                executor,
                status,
                include_snoozed_notifications,
                only_snoozed_notifications,
                task_id,
                order_by,
                from_sources,
                page_token,
                user_id,
            )
            .await
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_ID } = notification_id.to_string(),
            { attr::USER_ID } = for_user_id.to_string()
        )
    )]
    pub async fn get_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification_id: NotificationId,
        for_user_id: UserId,
    ) -> Result<Option<Notification>, UniversalInboxError> {
        let notification = self
            .repository
            .get_one_notification(executor, notification_id)
            .await?;

        if let Some(ref notif) = notification
            && notif.user_id != for_user_id
        {
            return Err(UniversalInboxError::Forbidden(format!(
                "Only the owner of the notification {notification_id} can access it"
            )));
        }

        Ok(notification)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_ID } = notification_id.to_string(),
            { attr::USER_ID } = for_user_id.to_string()
        )
    )]
    pub async fn get_notification_with_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification_id: NotificationId,
        for_user_id: UserId,
    ) -> Result<Option<NotificationWithTask>, UniversalInboxError> {
        let notification = self
            .repository
            .get_one_notification_with_task(executor, notification_id)
            .await?;

        if let Some(ref notif) = notification
            && notif.user_id != for_user_id
        {
            return Err(UniversalInboxError::Forbidden(format!(
                "Only the owner of the notification {notification_id} can access it"
            )));
        }

        Ok(notification)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::THIRD_PARTY_ITEM_SOURCE_ID } = %source_id,
            { attr::USER_ID } = for_user_id.to_string()
        )
    )]
    pub async fn get_notification_for_source_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        source_id: &str,
        for_user_id: UserId,
    ) -> Result<Option<Notification>, UniversalInboxError> {
        self.repository
            .get_notification_for_source_id(executor, source_id, for_user_id)
            .await
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_ID } = notification.id.to_string(),
            { attr::USER_ID } = for_user_id.to_string()
        )
    )]
    pub async fn create_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification: Box<Notification>,
        for_user_id: UserId,
    ) -> Result<Box<Notification>, UniversalInboxError> {
        if notification.user_id != for_user_id {
            return Err(UniversalInboxError::Forbidden(format!(
                "A notification can only be created for {for_user_id}"
            )));
        }

        let notification = self
            .repository
            .create_notification(executor, notification)
            .await?;
        record_notifications_changed([&*notification]);
        Ok(notification)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_ID } = notification.id.to_string(),
            { attr::SYNC_SOURCE_KIND } = notification_source_kind.to_string(),
            { attr::NOTIFICATION_UPDATE_SNOOZED_UNTIL } = update_snoozed_until
        )
    )]
    pub async fn create_or_update_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification: Box<Notification>,
        notification_source_kind: NotificationSourceKind,
        update_snoozed_until: bool,
    ) -> Result<UpsertStatus<Box<Notification>>, UniversalInboxError> {
        let upsert_notification = self
            .repository
            .create_or_update_notification(
                executor,
                notification,
                notification_source_kind,
                update_snoozed_until,
            )
            .await?;
        record_notifications_changed(upsert_notification.changed_value().map(|n| &**n));
        Ok(upsert_notification)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::SYNC_SOURCE_KIND } = notification_source_kind.to_string(),
            { attr::USER_ID } = user_id.to_string(),
            { attr::SYNC_DELETED_ITEMS_COUNT } = tracing::field::Empty
        )
    )]
    pub async fn delete_stale_notifications_status_from_source_ids(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        active_source_third_party_item_ids: Vec<ThirdPartyItemId>,
        notification_source_kind: NotificationSourceKind,
        user_id: UserId,
    ) -> Result<Vec<Notification>, UniversalInboxError> {
        let deleted_notifications = self
            .repository
            .update_stale_notifications_status_from_source_ids(
                executor,
                active_source_third_party_item_ids,
                notification_source_kind,
                NotificationStatus::Deleted,
                user_id,
            )
            .await?;
        record_notifications_changed(&deleted_notifications);
        tracing::Span::current()
            .record(attr::SYNC_DELETED_ITEMS_COUNT, deleted_notifications.len());
        info!(
            { attr::SYNC_DELETED_ITEMS_COUNT } = deleted_notifications.len(),
            "Stale notifications marked as deleted"
        );

        Ok(deleted_notifications)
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
    async fn sync_notifications_for_source(
        &self,
        source: NotificationSyncSourceKind,
        user_id: UserId,
        force_sync: bool,
    ) -> Result<Vec<Notification>, UniversalInboxError> {
        let result: Result<Vec<Notification>, UniversalInboxError> = async move {
            // tag: New notification integration
            match source {
                NotificationSyncSourceKind::Github => {
                    self.sync_third_party_notifications(
                        self.github_service.clone(),
                        user_id,
                        force_sync,
                    )
                    .await
                }
                NotificationSyncSourceKind::Linear => {
                    self.sync_third_party_notifications(
                        self.linear_service.clone(),
                        user_id,
                        force_sync,
                    )
                    .await
                }
                NotificationSyncSourceKind::GoogleDrive => {
                    self.sync_third_party_notifications(
                        (*self.google_drive_service.read().await).clone().into(),
                        user_id,
                        force_sync,
                    )
                    .await
                }
                NotificationSyncSourceKind::GoogleMail => {
                    self.sync_third_party_notifications(
                        (*self.google_mail_service.read().await).clone().into(),
                        user_id,
                        force_sync,
                    )
                    .await
                }
                NotificationSyncSourceKind::Notion => {
                    self.sync_third_party_notifications::<NotionComment, NotionService>(
                        self.notion_service.clone(),
                        user_id,
                        force_sync,
                    )
                    .await
                }
                NotificationSyncSourceKind::Slack => {
                    self.sync_third_party_notifications(
                        self.slack_service.clone(),
                        user_id,
                        force_sync,
                    )
                    .await
                }
                // Todoist and TickTick notifications are produced as a side effect
                // of task sync (see `create_notification_from_inbox_task`), so
                // delegate to the task service here. This now runs in the task
                // service's own transaction(s) rather than sharing this one — see
                // `sync_third_party_notifications` for why sharing a transaction across a
                // whole sync (including third-party network I/O) is what this refactor
                // moves away from. The two are no longer atomic with each other, but the
                // `Recoverable` path already meant a failed sync could commit partial
                // work, so this was never a hard atomicity guarantee.
                NotificationSyncSourceKind::Todoist | NotificationSyncSourceKind::TickTick => {
                    let task_sync_source = source
                        .try_into()
                        .context("Unable to convert notification source to task sync source")?;
                    self.task_service
                        .upgrade()
                        .context("Unable to access task_service from notification_service")?
                        .read()
                        .await
                        .sync_tasks_with_transaction(task_sync_source, user_id, force_sync)
                        .await?;
                    // Notifications have been upserted by the task sync; the
                    // current API contract returns the list of notifications, but
                    // for task-derived notifications we don't enumerate them here.
                    Ok(vec![])
                }
            }
        }
        .await;
        result.record_span_error()
    }

    // no-span: thin wrapper, sync_notifications_for_source has the span
    pub async fn sync_notifications_with_transaction(
        &self,
        source: NotificationSyncSourceKind,
        user_id: UserId,
        force_sync: bool,
    ) -> Result<Vec<Notification>, UniversalInboxError> {
        self.sync_notifications_for_source(source, user_id, force_sync)
            .await
    }

    #[tracing::instrument(level = "debug", skip_all, fields({ attr::USER_ID } = user_id.to_string(), { attr::SYNC_FORCE } = force_sync))]
    pub async fn sync_all_notifications(
        &self,
        user_id: UserId,
        force_sync: bool,
    ) -> Result<Vec<Notification>, UniversalInboxError> {
        // tag: New notification integration
        let notifications_from_github = self
            .sync_notifications_with_transaction(
                NotificationSyncSourceKind::Github,
                user_id,
                force_sync,
            )
            .await?;
        let notifications_from_linear = self
            .sync_notifications_with_transaction(
                NotificationSyncSourceKind::Linear,
                user_id,
                force_sync,
            )
            .await?;
        let notifications_from_google_drive = self
            .sync_notifications_with_transaction(
                NotificationSyncSourceKind::GoogleDrive,
                user_id,
                force_sync,
            )
            .await?;
        let notifications_from_google_mail = self
            .sync_notifications_with_transaction(
                NotificationSyncSourceKind::GoogleMail,
                user_id,
                force_sync,
            )
            .await?;
        let notifications_from_notion = self
            .sync_notifications_with_transaction(
                NotificationSyncSourceKind::Notion,
                user_id,
                force_sync,
            )
            .await?;
        let notifications_from_slack = self
            .sync_notifications_with_transaction(
                NotificationSyncSourceKind::Slack,
                user_id,
                force_sync,
            )
            .await?;
        let notifications_from_todoist = self
            .sync_notifications_with_transaction(
                NotificationSyncSourceKind::Todoist,
                user_id,
                force_sync,
            )
            .await?;
        let notifications_from_ticktick = self
            .sync_notifications_with_transaction(
                NotificationSyncSourceKind::TickTick,
                user_id,
                force_sync,
            )
            .await?;

        Ok(notifications_from_github
            .into_iter()
            .chain(notifications_from_linear)
            .chain(notifications_from_google_drive)
            .chain(notifications_from_google_mail)
            .chain(notifications_from_notion)
            .chain(notifications_from_slack)
            .chain(notifications_from_todoist)
            .chain(notifications_from_ticktick)
            .collect())
    }

    #[tracing::instrument(level = "debug", skip_all, fields({ attr::SYNC_SOURCE_KIND } = ?source, { attr::SYNC_FORCE } = force_sync))]
    pub async fn sync_notifications_for_all_users(
        &self,
        source: Option<NotificationSyncSourceKind>,
        force_sync: bool,
    ) -> Result<(), UniversalInboxError> {
        let service = self.user_service.clone();
        let mut transaction = service.begin().await.context(
            "Failed to create new transaction while syncing notifications for all users",
        )?;
        let users = service.fetch_all_users(&mut transaction).await?;

        for user in users {
            // Panic boundary: a malformed upstream value that panics while syncing
            // one user must not abort the sync for every other user of the instance.
            if let Err(panic) =
                AssertUnwindSafe(self.sync_notifications_for_user(source, user.id, force_sync))
                    .catch_unwind()
                    .await
            {
                error!(
                    "Panic while syncing notifications for user {}: {}",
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
    pub async fn sync_notifications_for_user(
        &self,
        source: Option<NotificationSyncSourceKind>,
        user_id: UserId,
        force_sync: bool,
    ) -> Result<(), UniversalInboxError> {
        info!("Syncing notifications for user {user_id}");

        let sync_result = if let Some(source) = source {
            self.sync_notifications_with_transaction(source, user_id, force_sync)
                .await
        } else {
            self.sync_all_notifications(user_id, force_sync).await
        };
        match sync_result {
            Ok(notifications) => {
                tracing::Span::current().record(attr::SYNC_ITEMS_COUNT, notifications.len());
                info!(
                    { attr::SYNC_ITEMS_COUNT } = notifications.len(),
                    "Notifications successfully synced"
                )
            }
            Err(err) => error!("Failed to sync notifications for user {user_id}: {err:?}"),
        };

        Ok(())
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_ID } = notification_id.to_string(),
            { attr::NOTIFICATION_APPLY_TASK_SIDE_EFFECTS } = apply_task_side_effects,
            { attr::NOTIFICATION_APPLY_SIDE_EFFECTS } = apply_notification_side_effects,
            { attr::USER_ID } = for_user_id.to_string()
        )
    )]
    pub async fn patch_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification_id: NotificationId,
        patch: &NotificationPatch,
        apply_task_side_effects: bool,
        apply_notification_side_effects: bool,
        for_user_id: UserId,
    ) -> Result<UpdateStatus<Box<Notification>>, UniversalInboxError> {
        let mut updated_notification = self
            .repository
            .update_notification(executor, notification_id, patch, for_user_id)
            .await?;
        record_notifications_changed(updated_notification.changed_value().map(|n| &**n));

        if !apply_notification_side_effects {
            return Ok(updated_notification);
        }

        #[expect(
            clippy::collapsible_match,
            reason = "the nested if awaits a fallible repository call, which a match guard cannot do"
        )]
        match updated_notification {
            UpdateStatus {
                updated: true,
                result: Some(ref mut notification),
            } => {
                self.apply_notification_side_effects(
                    executor,
                    notification,
                    patch,
                    apply_task_side_effects,
                    for_user_id,
                )
                .await?;
            }
            UpdateStatus {
                updated: false,
                result: None,
            } => {
                if self
                    .repository
                    .does_notification_exist(executor, notification_id)
                    .await?
                {
                    return Err(UniversalInboxError::Forbidden(format!(
                        "Only the owner of the notification {notification_id} can patch it"
                    )));
                }
            }
            _ => {}
        }

        Ok(updated_notification)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::TASK_ID } = task_id.to_string(),
            { attr::NOTIFICATION_KIND } = notification_kind.map(|k| k.to_string())
        )
    )]
    pub async fn patch_notifications_for_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task_id: TaskId,
        notification_kind: Option<NotificationSourceKind>,
        patch: &NotificationPatch,
    ) -> Result<Vec<UpdateStatus<Notification>>, UniversalInboxError> {
        let updated_notifications = self
            .repository
            .update_notifications_for_task(executor, task_id, notification_kind, patch)
            .await?;
        record_notifications_changed(
            updated_notifications
                .iter()
                .filter_map(UpdateStatus::changed_value),
        );
        Ok(updated_notifications)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::LINEAR_ISSUE_ID } = %linear_issue_id,
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn delete_notifications_for_linear_issue(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        linear_issue_id: &str,
        user_id: UserId,
    ) -> Result<Vec<Notification>, UniversalInboxError> {
        let deleted_notifications = self
            .repository
            .delete_notifications_for_linear_issue_id(executor, linear_issue_id, user_id)
            .await?;
        record_notifications_changed(&deleted_notifications);
        Ok(deleted_notifications)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_STATUS } = status.iter().map(|s| s.to_string()).collect::<Vec<String>>().join(","),
            { attr::NOTIFICATION_LIST_SOURCES } = ?from_sources,
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn patch_notifications_bulk(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        status: Vec<NotificationStatus>,
        from_sources: Vec<NotificationSourceKind>,
        patch: &NotificationPatch,
        user_id: UserId,
        job_storage: &mut JobStorage,
    ) -> Result<Vec<Notification>, UniversalInboxError> {
        let updated_notifications = self
            .repository
            .update_notifications(executor, status, from_sources, patch, user_id)
            .await?;
        record_notifications_changed(&updated_notifications);

        self.enqueue_notification_side_effects(&updated_notifications, patch, user_id, job_storage)
            .await?;

        Ok(updated_notifications)
    }

    /// Apply one patch per named notification, grouping the entries that share
    /// a patch so each group is a single `UPDATE`.
    ///
    /// Selection is best effort: an ID that no longer exists, or that belongs
    /// to another user, matches no row and is simply absent from the result.
    /// The caller diffs its input list against the returned notifications to
    /// see what landed.
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_COUNT } = patches.len(),
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn patch_notifications_by_ids(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        patches: Vec<(NotificationId, NotificationPatch)>,
        user_id: UserId,
        job_storage: &mut JobStorage,
    ) -> Result<Vec<Notification>, UniversalInboxError> {
        // The action vocabulary bounds this at 4 groups, and `NotificationPatch`
        // derives `PartialEq` but not `Hash`, so a linear scan beats a map.
        let mut groups: Vec<(NotificationPatch, Vec<NotificationId>)> = Vec::new();
        for (notification_id, patch) in patches {
            match groups
                .iter_mut()
                .find(|(group_patch, _)| *group_patch == patch)
            {
                Some((_, notification_ids)) => notification_ids.push(notification_id),
                None => groups.push((patch, vec![notification_id])),
            }
        }

        let mut updated_notifications = Vec::new();
        for (patch, notification_ids) in groups {
            let updated = self
                .repository
                .update_notifications_by_ids(executor, notification_ids, &patch, user_id)
                .await?;
            record_notifications_changed(&updated);

            self.enqueue_notification_side_effects(&updated, &patch, user_id, job_storage)
                .await?;

            updated_notifications.extend(updated);
        }

        Ok(updated_notifications)
    }

    /// Queue async side effects processing for each updated notification.
    ///
    /// The push runs inside the caller's still-open transaction, so an
    /// exhausted retry returns `Err` before `commit` and rolls the whole call
    /// back.
    async fn enqueue_notification_side_effects(
        &self,
        notifications: &[Notification],
        patch: &NotificationPatch,
        user_id: UserId,
        job_storage: &mut JobStorage,
    ) -> Result<(), UniversalInboxError> {
        for notification in notifications {
            Retry::start(
                ExponentialBackoff::from_millis(10).map(jitter).take(10),
                || async {
                    push_job(
                        &*job_storage,
                        UniversalInboxJob::ProcessNotificationSideEffects {
                            notification_id: notification.id,
                            patch: patch.clone(),
                            user_id,
                        },
                    )
                    .await
                },
            )
            .await
            .context("Failed to enqueue job to process notification side effects")?;
        }

        Ok(())
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_ID } = notification_id.to_string(),
            { attr::NOTIFICATION_APPLY_SIDE_EFFECTS } = apply_notification_side_effects,
            { attr::USER_ID } = for_user_id.to_string()
        )
    )]
    pub async fn create_task_from_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification_id: NotificationId,
        task_creation: Option<TaskCreation>,
        apply_notification_side_effects: bool,
        for_user_id: UserId,
    ) -> Result<Option<NotificationWithTask>, UniversalInboxError> {
        let notification = self
            .get_notification(executor, notification_id, for_user_id)
            .await?
            .ok_or_else(|| {
                anyhow!("Cannot create task from unknown notification {notification_id}")
            })?;

        // Resolve the task provider kind:
        // 1. From task_creation.task_provider_kind (explicit user choice)
        // 2. From user preferences default_task_manager_provider_kind
        // 3. Fall back to Todoist
        let explicit_provider_kind = task_creation.as_ref().and_then(|tc| tc.task_provider_kind);
        let resolved_provider_kind = if let Some(kind) = explicit_provider_kind {
            kind
        } else if let Some(prefs) = self
            .user_service
            .get_user_preferences(executor, for_user_id)
            .await?
        {
            prefs
                .default_task_manager_provider_kind
                .unwrap_or(IntegrationProviderKind::Todoist)
        } else {
            IntegrationProviderKind::Todoist
        };

        let task_creation = if let Some(task_creation) = task_creation {
            task_creation
        } else {
            debug!(
                "No task creation details provided, using default values from {resolved_provider_kind} integration connection config"
            );
            let Some(integration_connection) = self
                .integration_connection_service
                .read()
                .await
                .get_validated_integration_connection_per_kind(
                    executor,
                    resolved_provider_kind,
                    for_user_id,
                )
                .await?
            else {
                return Err(UniversalInboxError::Unexpected(anyhow!(
                    "Cannot create task from notification {notification_id} as no {resolved_provider_kind} integration is connected for user {for_user_id}"
                )));
            };

            let (default_project, default_due_at, default_priority, default_time_config) =
                match integration_connection.provider {
                    IntegrationProvider::Todoist {
                        config:
                            TodoistConfig {
                                default_project,
                                default_due_at,
                                default_priority,
                                default_time_config,
                                ..
                            },
                        ..
                    } => (
                        default_project,
                        default_due_at,
                        default_priority,
                        default_time_config,
                    ),
                    IntegrationProvider::TickTick {
                        config:
                            TickTickConfig {
                                default_project,
                                default_due_at,
                                default_priority,
                                default_time_config,
                                ..
                            },
                        ..
                    } => (
                        default_project,
                        default_due_at,
                        default_priority,
                        default_time_config,
                    ),
                    IntegrationProvider::Github { .. }
                    | IntegrationProvider::Linear { .. }
                    | IntegrationProvider::GoogleCalendar { .. }
                    | IntegrationProvider::GoogleDrive { .. }
                    | IntegrationProvider::GoogleMail { .. }
                    | IntegrationProvider::Notion { .. }
                    | IntegrationProvider::Slack { .. }
                    | IntegrationProvider::API => {
                        return Err(UniversalInboxError::Unexpected(anyhow!(
                            "Cannot create task from notification {notification_id}: unsupported provider {resolved_provider_kind}"
                        )));
                    }
                };

            let due_at = default_due_at
                .map(DueDate::from)
                .map(|due| match &default_time_config {
                    Some(time_config) => due.with_time_config(time_config),
                    None => due,
                });

            TaskCreation {
                title: notification.title.clone(),
                body: None,
                project_name: default_project.map(|p| p.name),
                due_at,
                priority: default_priority.unwrap_or_default(),
                task_provider_kind: Some(resolved_provider_kind),
                time_config: default_time_config,
            }
        };

        let task = self
            .task_service
            .upgrade()
            .context("Unable to access task_service from notification_service")?
            .read()
            .await
            .create_task_from_notification(
                executor,
                &task_creation,
                &notification,
                resolved_provider_kind,
            )
            .await?;

        let delete_patch = NotificationPatch {
            status: Some(NotificationStatus::Deleted),
            task_id: Some(task.id),
            ..Default::default()
        };
        let updated_notification = self
            .patch_notification(
                executor,
                notification_id,
                &delete_patch,
                false,
                apply_notification_side_effects,
                for_user_id,
            )
            .await?;

        if let UpdateStatus {
            updated: true,
            result: Some(ref notification),
        } = updated_notification
        {
            return Ok(Some(NotificationWithTask::build(notification, Some(*task))));
        }

        Ok(None)
    }

    // no-span: upsert_notification_from_third_party_item records the span under this fn's name, kept stable for dashboards
    pub async fn create_notification_from_third_party_item<T, U>(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: ThirdPartyItem,
        third_party_notification_service: Arc<U>,
        user_id: UserId,
        source_unchanged: bool,
    ) -> Result<Option<Notification>, UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + Debug,
        U: ThirdPartyNotificationSourceService<T, Error = UniversalInboxError>
            + NotificationSource
            + Send
            + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        let upsert_notification = self
            .upsert_notification_from_third_party_item(
                executor,
                third_party_item,
                third_party_notification_service,
                user_id,
                source_unchanged,
            )
            .await?;

        Ok(Some(*upsert_notification.value()))
    }

    /// Like [`Self::create_notification_from_third_party_item`], telling whether the
    /// notification was created, updated or left untouched. Its span keeps the
    /// `create_notification_from_third_party_item` name (see that fn): both paths are one
    /// per-item boundary.
    #[tracing::instrument(
        name = "create_notification_from_third_party_item",
        level = "info",
        skip_all,
        fields(
            { attr::THIRD_PARTY_ITEM_ID } = third_party_item.id.to_string(),
            { attr::THIRD_PARTY_ITEM_SOURCE_ID } = third_party_item.source_id,
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn upsert_notification_from_third_party_item<T, U>(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: ThirdPartyItem,
        third_party_notification_service: Arc<U>,
        user_id: UserId,
        source_unchanged: bool,
    ) -> Result<UpsertStatus<Box<Notification>>, UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + Debug,
        U: ThirdPartyNotificationSourceService<T, Error = UniversalInboxError>
            + NotificationSource
            + Send
            + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        self.save_third_party_item_as_notification(
            executor,
            &third_party_item,
            third_party_notification_service,
            None,
            user_id,
            source_unchanged,
        )
        .await
    }

    /// Path 2 of the Linear auto-delete: a notification about a Linear issue that already has
    /// a synced task is always saved as Deleted. Deciding it before the upsert writes the
    /// status once, so a re-sync does not bring the notification back as Unread and then
    /// delete it again.
    async fn is_linear_notification_issue_synced_as_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        linear_notification: &LinearNotification,
        user_id: UserId,
    ) -> Result<bool, UniversalInboxError> {
        let Some(linear_issue_id) = linear_notification.get_issue_id() else {
            return Ok(false);
        };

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
        if !integration_connection.is_some_and(|integration_connection| {
            integration_connection
                .provider
                .is_auto_delete_notifications_on_task_sync_enabled()
        }) {
            return Ok(false);
        }

        let linear_issue_items = self
            .repository
            .find_third_party_items_for_source_id(
                executor,
                ThirdPartyItemKind::LinearIssue,
                &linear_issue_id.to_string(),
                Some(user_id),
            )
            .await?;

        for linear_issue_item in &linear_issue_items {
            let task = self
                .repository
                .get_task_for_source_item_id(executor, linear_issue_item.id.0, user_id)
                .await?;

            if task.is_some_and(|task| task.status != TaskStatus::Deleted) {
                debug!(
                    "Auto-deleting Linear notification for issue {linear_issue_id} as it already has a synced task"
                );
                return Ok(true);
            }
        }

        Ok(false)
    }

    /// Synchronize a source as a system job, triggered by the current audit actor: the
    /// changes it makes are recorded as made by the "SyncNotifications" job.
    async fn sync_third_party_notifications<T, U>(
        &self,
        third_party_notification_service: Arc<U>,
        user_id: UserId,
        force_sync: bool,
    ) -> Result<Vec<Notification>, UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + Debug,
        U: ThirdPartyNotificationSourceService<T, Error = UniversalInboxError>
            + ThirdPartyItemSourceService<T, Error = UniversalInboxError>
            + NotificationSource
            + Send
            + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        let integration_provider_kind =
            third_party_notification_service.get_integration_provider_kind();
        with_system_actor(
            "SyncNotifications",
            Some(integration_provider_kind),
            self.run_sync_third_party_notifications(
                third_party_notification_service,
                user_id,
                force_sync,
            ),
        )
        .await
    }

    async fn run_sync_third_party_notifications<T, U>(
        &self,
        third_party_notification_service: Arc<U>,
        user_id: UserId,
        force_sync: bool,
    ) -> Result<Vec<Notification>, UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + Debug,
        U: ThirdPartyNotificationSourceService<T, Error = UniversalInboxError>
            + ThirdPartyItemSourceService<T, Error = UniversalInboxError>
            + NotificationSource
            + Send
            + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        async fn fetch_and_upsert_third_party_notifications<T, U>(
            notification_service: &NotificationService,
            executor: &mut Transaction<'_, Postgres>,
            third_party_notification_service: Arc<U>,
            user_id: UserId,
            last_notifications_sync_completed_at: Option<DateTime<Utc>>,
        ) -> Result<Vec<Notification>, UniversalInboxError>
        where
            T: TryFrom<ThirdPartyItem> + Debug,
            U: ThirdPartyNotificationSourceService<T, Error = UniversalInboxError>
                + ThirdPartyItemSourceService<T, Error = UniversalInboxError>
                + NotificationSource
                + Send
                + Sync,
            <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
        {
            let third_party_items = notification_service
                .third_party_item_service
                .upgrade()
                .context("Unable to access third_party_item_service from notification_service")?
                .read()
                .await
                .sync_items(
                    executor,
                    third_party_notification_service.clone(),
                    user_id,
                    last_notifications_sync_completed_at,
                )
                .await?;

            let mut notification_creation_results = vec![];
            for upserted_third_party_item in third_party_items {
                let source_unchanged = upserted_third_party_item.modified_value_ref().is_none();
                let third_party_item = *upserted_third_party_item.value();
                // tag: New notification integration
                if let Some(notification_creation_result) = match third_party_item.kind() {
                    // For now, only Google Calendar events are derived from another third party item
                    // and thus need an updated third party notification service
                    ThirdPartyItemKind::GoogleCalendarEvent => {
                        notification_service
                            .create_notification_from_third_party_item(
                                executor,
                                third_party_item,
                                notification_service.google_calendar_service.clone(),
                                user_id,
                                source_unchanged,
                            )
                            .await?
                    }
                    // The Notion sync returns mentioning blocks along with
                    // discussions
                    ThirdPartyItemKind::NotionBlock => notification_service
                        .create_notification_from_third_party_item::<NotionBlock, NotionService>(
                            executor,
                            third_party_item,
                            notification_service.notion_service.clone(),
                            user_id,
                            source_unchanged,
                        )
                        .await?,
                    ThirdPartyItemKind::TodoistItem
                    | ThirdPartyItemKind::TickTickItem
                    | ThirdPartyItemKind::SlackReaction
                    | ThirdPartyItemKind::SlackThread
                    | ThirdPartyItemKind::LinearIssue
                    | ThirdPartyItemKind::LinearNotification
                    | ThirdPartyItemKind::GithubNotification
                    | ThirdPartyItemKind::GoogleMailThread
                    | ThirdPartyItemKind::GoogleDriveComment
                    | ThirdPartyItemKind::NotionComment
                    | ThirdPartyItemKind::WebPage => {
                        notification_service
                            .create_notification_from_third_party_item(
                                executor,
                                third_party_item,
                                third_party_notification_service.clone(),
                                user_id,
                                source_unchanged,
                            )
                            .await?
                    }
                } {
                    notification_creation_results.push(notification_creation_result);
                }
            }
            Ok(notification_creation_results)
        }

        let integration_provider_kind =
            third_party_notification_service.get_integration_provider_kind();
        let integration_connection_service = self.integration_connection_service.read().await;
        // Phase 1 — short transaction: check whether this connection is due, and if so
        // atomically claim the sync start (so an overlapping caller racing this one backs
        // off instead of double-syncing), then commit immediately, well before any
        // third-party network I/O. This is what keeps a slow/stuck provider from pinning a
        // Postgres row lock — and a pool connection — for the sync's whole duration.
        let mut claim_transaction = self.begin().await.context(format!(
            "Failed to create new transaction while claiming {integration_provider_kind} notifications sync start for user {user_id}"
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
                        self.min_sync_notifications_interval_in_minutes,
                        crate::billing::service::SyncKind::Notifications,
                        force_sync,
                    )
                    .await?
            }
            None if !force_sync => self.min_sync_notifications_interval_in_minutes,
            None => Default::default(),
        };

        let Some(integration_connection) = integration_connection_service
            .get_integration_connection_to_sync(
                &mut claim_transaction,
                integration_provider_kind,
                min_sync_interval_in_minutes,
                IntegrationConnectionSyncType::Notifications,
                user_id,
            )
            .await?
        else {
            debug!(
                "No validated {integration_provider_kind} integration found for user {user_id}, skipping notifications sync"
            );
            return Ok(vec![]);
        };

        if !integration_connection
            .provider
            .is_sync_notifications_enabled()
        {
            debug!(
                "{integration_provider_kind} integration for user {user_id} is disabled, skipping notifications sync"
            );
            return Ok(vec![]);
        }

        let synced_before = (min_sync_interval_in_minutes != 0).then(|| {
            Utc::now()
                - TimeDelta::try_minutes(min_sync_interval_in_minutes).unwrap_or_else(|| {
                    panic!(
                        "Invalid `min_sync_notifications_interval_in_minutes` value: {min_sync_interval_in_minutes}"
                    )
                })
        });
        let claimed = integration_connection_service
            .claim_notification_sync_start(
                &mut claim_transaction,
                integration_connection.id,
                user_id,
                synced_before,
            )
            .await?;
        claim_transaction.commit().await.context(format!(
            "Failed to commit while claiming {integration_provider_kind} notifications sync start for user {user_id}"
        ))?;
        // Tell the web app now rather than once the whole job is done
        flush_events().await;

        if !claimed {
            debug!(
                "{integration_provider_kind} notifications sync for user {user_id} is already in flight, skipping"
            );
            return Ok(vec![]);
        }

        info!("Syncing {integration_provider_kind} notifications for user {user_id}");

        // Phase 2 — the actual fetch + upsert, in its own transaction. This is the one that
        // may hold third-party network I/O open for minutes, but it no longer holds the
        // `integration_connection` row lock: that was released when phase 1 committed.
        // Commit regardless of outcome: a fetch/upsert failure here was, before this split,
        // still committed (the failure was always wrapped as `Recoverable` before reaching
        // `sync_notifications_with_transaction`'s commit/rollback decision), so any partial
        // upserts from a failed attempt persist, same as before.
        let mut sync_transaction = self.begin().await.context(format!(
            "Failed to create new transaction while syncing {integration_provider_kind} notifications for user {user_id}"
        ))?;
        let sync_result = fetch_and_upsert_third_party_notifications(
            self,
            &mut sync_transaction,
            third_party_notification_service,
            user_id,
            integration_connection.last_notifications_sync_completed_at,
        )
        .await;
        sync_transaction.commit().await.context(format!(
            "Failed to commit while syncing {integration_provider_kind} notifications for user {user_id}"
        ))?;
        flush_events().await;

        // Phase 3 — short transaction to record the outcome.
        let mut status_transaction = self.begin().await.context(format!(
            "Failed to create new transaction while recording {integration_provider_kind} notifications sync status for user {user_id}"
        ))?;
        let notification_creation_results = match sync_result {
            Err(e) => {
                integration_connection_service
                    .error_notifications_sync_status(
                        &mut status_transaction,
                        integration_provider_kind,
                        format!("Failed to fetch notifications from {integration_provider_kind}"),
                        user_id,
                    )
                    .await?;
                status_transaction.commit().await.context(format!(
                    "Failed to commit while recording {integration_provider_kind} notifications sync status for user {user_id}"
                ))?;
                flush_events().await;
                return Err(UniversalInboxError::Recoverable(e.into()));
            }
            Ok(notification_creation_results) => {
                integration_connection_service
                    .complete_notifications_sync_status(
                        &mut status_transaction,
                        integration_provider_kind,
                        user_id,
                    )
                    .await?;
                status_transaction.commit().await.context(format!(
                    "Failed to commit while recording {integration_provider_kind} notifications sync status for user {user_id}"
                ))?;
                flush_events().await;
                notification_creation_results
            }
        };

        // Recorded on the `sync_notifications_for_source` span
        tracing::Span::current()
            .record(attr::SYNC_ITEMS_COUNT, notification_creation_results.len());
        info!(
            { attr::SYNC_ITEMS_COUNT } = notification_creation_results.len(),
            "Successfully synced {integration_provider_kind} notifications"
        );

        Ok(notification_creation_results)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::THIRD_PARTY_ITEM_ID } = third_party_item.id.to_string(),
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn save_third_party_item_as_notification<T, U>(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: &ThirdPartyItem,
        third_party_notification_service: Arc<U>,
        task_id: Option<TaskId>,
        user_id: UserId,
        source_unchanged: bool,
    ) -> Result<UpsertStatus<Box<Notification>>, UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + Debug,
        U: ThirdPartyNotificationSourceService<T, Error = UniversalInboxError>
            + NotificationSource
            + Send
            + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        let data: T = third_party_item.clone().try_into().map_err(|_| {
            anyhow!(
                "Unexpected third party item kind {} for {}",
                third_party_item.kind(),
                third_party_notification_service.get_integration_provider_kind()
            )
        })?;

        let mut notification = third_party_notification_service
            .third_party_item_into_notification(&data, third_party_item, user_id)
            .await?;
        notification.task_id = task_id;
        if let ThirdPartyItemData::GoogleCalendarEvent(ref event) = third_party_item.data
            && event.is_cancelled()
        {
            notification.status = self
                .get_cancelled_google_calendar_event_notification_status(
                    executor,
                    event,
                    notification.status,
                    user_id,
                )
                .await?;
        }
        if let ThirdPartyItemData::LinearNotification(ref linear_notification) =
            third_party_item.data
            && self
                .is_linear_notification_issue_synced_as_task(executor, linear_notification, user_id)
                .await?
        {
            notification.status = NotificationStatus::Deleted;
        }
        if source_unchanged
            && notification.status == NotificationStatus::Unread
            && let Some(user_status) = self
                .get_user_dismissal_status(executor, third_party_item, user_id)
                .await?
        {
            notification.status = user_status;
        }
        let upsert_notification = self
            .repository
            .create_or_update_notification(
                executor,
                notification,
                third_party_notification_service.get_notification_source_kind(),
                third_party_notification_service.is_supporting_snoozed_notifications(),
            )
            .await?;
        record_notifications_changed(upsert_notification.changed_value().map(|n| &**n));
        Ok(upsert_notification)
    }

    /// Read and dismissals stay in Universal Inbox: most sources still report the item as
    /// unread. When the source item did not change since the last sync, there is no new
    /// activity, so the user's status (returned here) wins over the `Unread` rebuilt from
    /// the source. This also leaves `updated_at` alone, so the notification keeps its place
    /// in the list.
    async fn get_user_dismissal_status(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<Option<NotificationStatus>, UniversalInboxError> {
        let existing_notification = self
            .repository
            .get_notification_for_source_id(executor, &third_party_item.source_id, user_id)
            .await?;

        Ok(existing_notification
            .filter(|existing_notification| {
                existing_notification.source_item.id == third_party_item.id
                    && matches!(
                        existing_notification.status,
                        NotificationStatus::Read
                            | NotificationStatus::Deleted
                            | NotificationStatus::Unsubscribed
                    )
            })
            .map(|existing_notification| existing_notification.status))
    }

    /// A cancelled event replaces its invitation when the invitation is still waiting for
    /// an answer: there is nothing left to answer. Otherwise the cancellation is news and
    /// shows up, unless it was already handled (the notification changed after the event was
    /// cancelled), so that each sync of the Gmail thread does not bring it back.
    async fn get_cancelled_google_calendar_event_notification_status(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        event: &GoogleCalendarEvent,
        cancellation_status: NotificationStatus,
        user_id: UserId,
    ) -> Result<NotificationStatus, UniversalInboxError> {
        let Some(existing_notification) = self
            .repository
            .get_notification_for_source_id(executor, &event.id.to_string(), user_id)
            .await?
        else {
            return Ok(cancellation_status);
        };

        if existing_notification.updated_at >= event.updated {
            return Ok(existing_notification.status);
        }

        let is_waiting_for_an_answer = event.get_self_attendee().is_some_and(|attendee| {
            attendee.response_status == GoogleCalendarEventAttendeeResponseStatus::NeedsAction
        });
        if existing_notification.status != NotificationStatus::Deleted && is_waiting_for_an_answer {
            return Ok(NotificationStatus::Deleted);
        }

        Ok(cancellation_status)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "takes the task, its third-party item and provider plus the service that owns the source"
    )]
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::TASK_ID } = task.id.to_string(),
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    pub async fn save_task_as_notification<T, U>(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_task_service: Arc<U>,
        task: &Task,
        third_party_item: &ThirdPartyItem,
        integration_connection_provider: &IntegrationProvider,
        _is_incremental_update: bool,
        user_id: UserId,
    ) -> Result<Option<UpsertStatus<Box<Notification>>>, UniversalInboxError>
    where
        T: TryFrom<ThirdPartyItem> + Debug,
        U: ThirdPartyNotificationSourceService<T, Error = UniversalInboxError>
            + NotificationSource
            + Send
            + Sync,
        <T as TryFrom<ThirdPartyItem>>::Error: Send + Sync,
    {
        let existing_notifications = self
            .list_notifications(
                executor,
                vec![],
                true,
                false,
                Some(task.id),
                NotificationListOrder::UpdatedAtAsc,
                vec![],
                None,
                user_id,
            )
            .await?
            // Considering the list of notifications for a task is small enough to fit in a single page
            .content;

        let notification_source_kind = third_party_task_service.get_notification_source_kind();

        if task.is_in_inbox() {
            if !integration_connection_provider.should_create_notification_from_inbox_task() {
                return Ok(None);
            }

            // Create notifications from tasks in the inbox if there is no existing notification
            // for this task or if there is an existing notification for the task with the same
            // source kind
            let task_has_a_notification_from_the_same_source = existing_notifications
                .iter()
                .any(|n| n.kind == notification_source_kind);
            if !existing_notifications.is_empty() && !task_has_a_notification_from_the_same_source {
                return Ok(None);
            }

            debug!(
                "Creating notification from {} task {}",
                notification_source_kind, task.id
            );
            return self
                .save_third_party_item_as_notification(
                    executor,
                    third_party_item,
                    third_party_task_service,
                    Some(task.id),
                    user_id,
                    false,
                )
                .await
                .map(Some);
        }

        // Update existing notifications for a task that is not in the Inbox anymore
        let mut updated_notifications = self
            .patch_notifications_for_task(
                executor,
                task.id,
                Some(notification_source_kind),
                &NotificationPatch {
                    status: Some(NotificationStatus::Deleted),
                    ..Default::default()
                },
            )
            .await?;
        debug!(
            "{} {} notifications deleted for task {}",
            updated_notifications.len(),
            notification_source_kind,
            task.id
        );

        updated_notifications
            .pop()
            .map(|update_status| {
                Ok::<UpsertStatus<Box<Notification>>, UniversalInboxError>({
                    let notification =
                        Box::new(update_status.result.clone().ok_or_else(|| {
                            anyhow!("Expected a notification from the UpdateStatus")
                        })?);
                    if update_status.updated {
                        // the `old` value is wrong here, but we don't need it
                        UpsertStatus::Updated {
                            new: notification.clone(),
                            old: notification,
                        }
                    } else {
                        UpsertStatus::Untouched(notification)
                    }
                })
            })
            .transpose()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_ID } = notification_id.to_string(),
            { attr::USER_ID } = for_user_id.to_string()
        )
    )]
    pub async fn update_invitation_from_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification_id: NotificationId,
        patch: &InvitationPatch,
        for_user_id: UserId,
    ) -> Result<UpdateStatus<Box<Notification>>, UniversalInboxError> {
        let Some(notification) = self
            .get_notification(executor, notification_id, for_user_id)
            .await?
        else {
            return Ok(UpdateStatus {
                updated: false,
                result: None,
            });
        };

        match notification.kind {
            NotificationSourceKind::GoogleCalendar => {}
            NotificationSourceKind::Github
            | NotificationSourceKind::Todoist
            | NotificationSourceKind::TickTick
            | NotificationSourceKind::Linear
            | NotificationSourceKind::GoogleMail
            | NotificationSourceKind::GoogleDrive
            | NotificationSourceKind::Notion
            | NotificationSourceKind::Slack
            | NotificationSourceKind::API => {
                return Err(UniversalInboxError::UnsupportedAction(format!(
                    "Cannot update invitation from notification {notification_id}, expected GoogleCalendar notification"
                )));
            }
        }

        if let ThirdPartyItemData::GoogleCalendarEvent(event) = &notification.source_item.data
            && event.method == EventMethod::Reply
        {
            return Err(UniversalInboxError::UnsupportedAction(format!(
                "Cannot answer notification {notification_id}: it is an attendee reply, not an invitation"
            )));
        }

        let updated_event = self
            .google_calendar_service
            .answer_invitation(
                executor,
                &notification.source_item,
                patch.response_status,
                for_user_id,
            )
            .await?;

        // Update the third party item with the updated event data
        let mut updated_third_party_item = notification.source_item.clone();
        updated_third_party_item.data =
            ThirdPartyItemData::GoogleCalendarEvent(Box::new(updated_event));
        self.third_party_item_service
            .upgrade()
            .context("Unable to access third_party_item_service from notification_service")?
            .read()
            .await
            .create_or_update_third_party_item(executor, Box::new(updated_third_party_item))
            .await?;

        let updated_notification = self
            .patch_notification(
                executor,
                notification_id,
                &NotificationPatch {
                    status: Some(NotificationStatus::Deleted),
                    ..Default::default()
                },
                true,
                true,
                for_user_id,
            )
            .await?;

        Ok(updated_notification)
    }
}

/// Record a realtime event for the users of the changed `notifications`.
fn record_notifications_changed<'a>(notifications: impl IntoIterator<Item = &'a Notification>) {
    for notification in notifications {
        record_event(
            notification.user_id,
            RealtimeEventKind::NotificationsChanged,
            Some(notification.id.0),
        );
    }
}
