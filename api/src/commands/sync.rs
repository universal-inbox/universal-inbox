use std::sync::Arc;

use tokio::sync::RwLock;
use tracing::{error, info};

use universal_inbox::{
    notification::NotificationSyncSourceKind, task::TaskSyncSourceKind, user::UserId,
};

use crate::observability::RecordSpanError;
use crate::observability::{ErrorChain, attr};
use crate::universal_inbox::{
    UniversalInboxError, notification::service::NotificationService, task::service::TaskService,
};

#[tracing::instrument(
    name = "sync-notifications-command",
    level = "info",
    skip_all,
    fields(
        { attr::SYNC_SOURCE_KIND } = ?source,
        { attr::USER_ID } = ?user_id,
        { attr::ERROR_TYPE } = tracing::field::Empty
    )
)]
pub async fn sync_notifications_for_all_users(
    notification_service: Arc<RwLock<NotificationService>>,
    source: Option<NotificationSyncSourceKind>,
    user_id: Option<UserId>,
) -> Result<(), UniversalInboxError> {
    let result: Result<(), UniversalInboxError> = async move {
        let source_kind_string = source
            .map(|s| s.to_string())
            .unwrap_or_else(|| "all types of".to_string());
        info!("Syncing {source_kind_string} notifications for all users");
        let service = notification_service.read().await;

        let result = if let Some(user_id) = user_id {
            service
                .sync_notifications_for_user(source, user_id, true)
                .await
        } else {
            service.sync_notifications_for_all_users(source, true).await
        };

        match &result {
            Ok(_) => info!("{source_kind_string} notifications successfully synced"),
            Err(err) => {
                error!(
                    { attr::ERROR } = err as &dyn std::error::Error,
                    { attr::ERROR_CHAIN } = %ErrorChain(err),
                    "Failed to sync {source_kind_string} notifications"
                )
            }
        };

        result
    }
    .await;
    result.record_span_error()
}

#[tracing::instrument(
    name = "sync-tasks-command",
    level = "info",
    skip_all,
    fields(
        { attr::SYNC_SOURCE_KIND } = ?source,
        { attr::USER_ID } = ?user_id,
        { attr::ERROR_TYPE } = tracing::field::Empty
    )
)]
pub async fn sync_tasks_for_all_users(
    task_service: Arc<RwLock<TaskService>>,
    source: Option<TaskSyncSourceKind>,
    user_id: Option<UserId>,
) -> Result<(), UniversalInboxError> {
    let result: Result<(), UniversalInboxError> = async move {
        let source_kind_string = source
            .map(|s| s.to_string())
            .unwrap_or_else(|| "all types of".to_string());
        info!("Syncing {source_kind_string} tasks for all users");
        let service = task_service.read().await;

        let result = if let Some(user_id) = user_id {
            service.sync_tasks_for_user(source, user_id, true).await
        } else {
            service.sync_tasks_for_all_users(source, true).await
        };

        match &result {
            Ok(_) => info!("{source_kind_string} tasks successfully synced"),
            Err(err) => {
                error!(
                    { attr::ERROR } = err as &dyn std::error::Error,
                    { attr::ERROR_CHAIN } = %ErrorChain(err),
                    "Failed to sync {source_kind_string} tasks"
                )
            }
        };

        result
    }
    .await;
    result.record_span_error()
}
