use anyhow::anyhow;
use async_trait::async_trait;
use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::{
    FromRow, Postgres, QueryBuilder, Row, Transaction, postgres::PgRow, query_builder::Separated,
};
use tracing::{debug, warn};
use uuid::Uuid;

use universal_inbox::{
    DEFAULT_PAGE_SIZE, Page, PageToken,
    notification::{
        Notification, NotificationId, NotificationListOrder, NotificationSourceKind,
        NotificationStatus, NotificationWithTask, service::NotificationPatch,
    },
    task::TaskId,
    third_party::item::{ThirdPartyItemData, ThirdPartyItemId, ThirdPartyItemKind},
    user::UserId,
};

use crate::observability::attr;
use crate::{
    repository::{Repository, task::TaskRow},
    universal_inbox::{UniversalInboxError, UpdateStatus, UpsertStatus},
};

use super::{
    FromRowWithPrefix, decode_rows_skipping_invalid,
    third_party::{ThirdPartyItemRow, decrypt_third_party_item_data},
};

#[async_trait]
pub trait NotificationRepository {
    async fn get_one_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: NotificationId,
    ) -> Result<Option<Notification>, UniversalInboxError>;
    async fn get_notification_for_source_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        source_id: &str,
        user_id: UserId,
    ) -> Result<Option<Notification>, UniversalInboxError>;
    async fn does_notification_exist(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: NotificationId,
    ) -> Result<bool, UniversalInboxError>;
    #[expect(
        clippy::too_many_arguments,
        reason = "one argument per optional notification list filter"
    )]
    async fn fetch_all_notifications(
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
    ) -> Result<Page<NotificationWithTask>, UniversalInboxError>;
    /// Every notification of the user, whatever its status, for the user data export
    async fn fetch_all_notifications_for_user(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<Vec<Notification>, UniversalInboxError>;
    async fn get_one_notification_with_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: NotificationId,
    ) -> Result<Option<NotificationWithTask>, UniversalInboxError>;
    async fn create_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification: Box<Notification>,
    ) -> Result<Box<Notification>, UniversalInboxError>;
    async fn update_stale_notifications_status_from_source_ids(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        active_source_third_party_item_ids: Vec<ThirdPartyItemId>,
        kind: NotificationSourceKind,
        status: NotificationStatus,
        user_id: UserId,
    ) -> Result<Vec<Notification>, UniversalInboxError>;
    async fn create_or_update_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification: Box<Notification>,
        kind: NotificationSourceKind,
        update_snoozed_until: bool,
    ) -> Result<UpsertStatus<Box<Notification>>, UniversalInboxError>;
    async fn update_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification_id: NotificationId,
        patch: &NotificationPatch,
        for_user_id: UserId,
    ) -> Result<UpdateStatus<Box<Notification>>, UniversalInboxError>;
    async fn update_notifications_for_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task_id: TaskId,
        notification_kind: Option<NotificationSourceKind>,
        patch: &NotificationPatch,
    ) -> Result<Vec<UpdateStatus<Notification>>, UniversalInboxError>;
    async fn update_notifications(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        status: Vec<NotificationStatus>,
        from_sources: Vec<NotificationSourceKind>,
        patch: &NotificationPatch,
        user_id: UserId,
    ) -> Result<Vec<Notification>, UniversalInboxError>;
    async fn update_notifications_by_ids(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification_ids: Vec<NotificationId>,
        patch: &NotificationPatch,
        user_id: UserId,
    ) -> Result<Vec<Notification>, UniversalInboxError>;
    async fn delete_notifications_for_linear_issue_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        linear_issue_id: &str,
        user_id: UserId,
    ) -> Result<Vec<Notification>, UniversalInboxError>;
    /// Take every visible notification of that kind out of the inbox, without
    /// removing it or disturbing its triage state. Returns the number of
    /// notifications set aside.
    async fn set_aside_notifications(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        kind: NotificationSourceKind,
        user_id: UserId,
    ) -> Result<u64, UniversalInboxError>;
    /// Bring every set aside notification of that kind back into the inbox,
    /// exactly as it was. Returns the number of notifications restored.
    async fn restore_set_aside_notifications(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        kind: NotificationSourceKind,
        user_id: UserId,
    ) -> Result<u64, UniversalInboxError>;
}

#[async_trait]
impl NotificationRepository for Repository {
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::NOTIFICATION_ID } = id.to_string())
    )]
    async fn get_one_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: NotificationId,
    ) -> Result<Option<Notification>, UniversalInboxError> {
        let row = QueryBuilder::new(
            r#"
                SELECT
                  notification.id as notification__id,
                  notification.title as notification__title,
                  notification.status as notification__status,
                  notification.created_at as notification__created_at,
                  notification.updated_at as notification__updated_at,
                  notification.last_read_at as notification__last_read_at,
                  notification.snoozed_until as notification__snoozed_until,
                  notification.task_id as notification__task_id,
                  notification.user_id as notification__user_id,
                  notification.kind as notification__kind,
                  source_item.id as notification__source_item__id,
                  source_item.source_id as notification__source_item__source_id,
                  source_item.data_enc as notification__source_item__data_enc,
                  source_item.created_at as notification__source_item__created_at,
                  source_item.updated_at as notification__source_item__updated_at,
                  source_item.user_id as notification__source_item__user_id,
                  source_item.integration_connection_id as notification__source_item__integration_connection_id,
                  nested_source_item.id as notification__source_item__si__id,
                  nested_source_item.source_id as notification__source_item__si__source_id,
                  nested_source_item.data_enc as notification__source_item__si__data_enc,
                  nested_source_item.created_at as notification__source_item__si__created_at,
                  nested_source_item.updated_at as notification__source_item__si__updated_at,
                  nested_source_item.user_id as notification__source_item__si__user_id,
                  nested_source_item.integration_connection_id as notification__source_item__si__integration_connection_id
                FROM notification
                INNER JOIN third_party_item AS source_item
                  ON notification.source_item_id = source_item.id
                LEFT JOIN third_party_item AS nested_source_item
                  ON source_item.source_item_id = nested_source_item.id
                WHERE notification.id =
            "#,
        )
        .push_bind(id.0)
        .build_query_as::<NotificationRow>()
        .fetch_optional(&mut **executor)
        .await
        .map_err(|err| {
            let message = format!("Failed to fetch notification {id} from storage: {err}");
            UniversalInboxError::DatabaseError { source: err, message }
        })?;

        row.map(|notification_row| notification_row.try_into())
            .transpose()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::NOTIFICATION_ID } = id.to_string())
    )]
    async fn get_one_notification_with_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: NotificationId,
    ) -> Result<Option<NotificationWithTask>, UniversalInboxError> {
        let row = QueryBuilder::new(
            r#"
                SELECT
                  notification.id as notification__id,
                  notification.title as notification__title,
                  notification.status as notification__status,
                  notification.created_at as notification__created_at,
                  notification.updated_at as notification__updated_at,
                  notification.last_read_at as notification__last_read_at,
                  notification.snoozed_until as notification__snoozed_until,
                  notification.task_id as notification__task_id,
                  notification.user_id as notification__user_id,
                  notification.kind as notification__kind,
                  source_item.id as notification__source_item__id,
                  source_item.source_id as notification__source_item__source_id,
                  source_item.data_enc as notification__source_item__data_enc,
                  source_item.created_at as notification__source_item__created_at,
                  source_item.updated_at as notification__source_item__updated_at,
                  source_item.user_id as notification__source_item__user_id,
                  source_item.integration_connection_id as notification__source_item__integration_connection_id,
                  nested_source_item.id as notification__source_item__si__id,
                  nested_source_item.source_id as notification__source_item__si__source_id,
                  nested_source_item.data_enc as notification__source_item__si__data_enc,
                  nested_source_item.created_at as notification__source_item__si__created_at,
                  nested_source_item.updated_at as notification__source_item__si__updated_at,
                  nested_source_item.user_id as notification__source_item__si__user_id,
                  nested_source_item.integration_connection_id as notification__source_item__si__integration_connection_id,
                  task.id as notification__task__id,
                  task.title as notification__task__title,
                  task.body_enc as notification__task__body_enc,
                  task.status as notification__task__status,
                  task.completed_at as notification__task__completed_at,
                  task.priority as notification__task__priority,
                  task.due_at as notification__task__due_at,
                  task.tags as notification__task__tags,
                  task.parent_id as notification__task__parent_id,
                  task.project as notification__task__project,
                  task.context_id as notification__task__context_id,
                  task.is_recurring as notification__task__is_recurring,
                  task.created_at as notification__task__created_at,
                  task.updated_at as notification__task__updated_at,
                  task.kind::TEXT as notification__task__kind,
                  task.user_id as notification__task__user_id,
                  task_source_item.id as notification__task__source_item__id,
                  task_source_item.source_id as notification__task__source_item__source_id,
                  task_source_item.data_enc as notification__task__source_item__data_enc,
                  task_source_item.created_at as notification__task__source_item__created_at,
                  task_source_item.updated_at as notification__task__source_item__updated_at,
                  task_source_item.user_id as notification__task__source_item__user_id,
                  task_source_item.integration_connection_id as notification__task__source_item__integration_connection_id,
                  task_sink_item.id as notification__task__sink_item__id,
                  task_sink_item.source_id as notification__task__sink_item__source_id,
                  task_sink_item.data_enc as notification__task__sink_item__data_enc,
                  task_sink_item.created_at as notification__task__sink_item__created_at,
                  task_sink_item.updated_at as notification__task__sink_item__updated_at,
                  task_sink_item.user_id as notification__task__sink_item__user_id,
                  task_sink_item.integration_connection_id as notification__task__sink_item__integration_connection_id
                FROM
                  notification
                INNER JOIN third_party_item AS source_item
                  ON notification.source_item_id = source_item.id
                LEFT JOIN third_party_item AS nested_source_item
                  ON source_item.source_item_id = nested_source_item.id
                LEFT JOIN task ON task.id = notification.task_id
                LEFT JOIN third_party_item AS task_source_item
                  ON task.source_item_id = task_source_item.id
                LEFT JOIN third_party_item AS task_sink_item
                  ON task.sink_item_id = task_sink_item.id
                WHERE notification.id =
            "#,
        )
        .push_bind(id.0)
        .build_query_as::<NotificationWithTaskRow>()
        .fetch_optional(&mut **executor)
        .await
        .map_err(|err| {
            let message = format!("Failed to fetch notification {id} from storage: {err}");
            UniversalInboxError::DatabaseError { source: err, message }
        })?;

        let mut notification: Option<NotificationWithTask> = row
            .map(|notification_row| (&notification_row).try_into())
            .transpose()?;
        self.hydrate_task_contexts(
            executor,
            notification
                .iter_mut()
                .filter_map(|notification| notification.task.as_mut()),
        )
        .await?;
        Ok(notification)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::THIRD_PARTY_ITEM_SOURCE_ID } = source_id.to_string(), { attr::USER_ID } = user_id.to_string())
    )]
    async fn get_notification_for_source_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        source_id: &str,
        user_id: UserId,
    ) -> Result<Option<Notification>, UniversalInboxError> {
        let row = QueryBuilder::new(
            r#"
                SELECT
                  notification.id as notification__id,
                  notification.title as notification__title,
                  notification.status as notification__status,
                  notification.created_at as notification__created_at,
                  notification.updated_at as notification__updated_at,
                  notification.last_read_at as notification__last_read_at,
                  notification.snoozed_until as notification__snoozed_until,
                  notification.task_id as notification__task_id,
                  notification.user_id as notification__user_id,
                  notification.kind as notification__kind,
                  source_item.id as notification__source_item__id,
                  source_item.source_id as notification__source_item__source_id,
                  source_item.data_enc as notification__source_item__data_enc,
                  source_item.created_at as notification__source_item__created_at,
                  source_item.updated_at as notification__source_item__updated_at,
                  source_item.user_id as notification__source_item__user_id,
                  source_item.integration_connection_id as notification__source_item__integration_connection_id,
                  nested_source_item.id as notification__source_item__si__id,
                  nested_source_item.source_id as notification__source_item__si__source_id,
                  nested_source_item.data_enc as notification__source_item__si__data_enc,
                  nested_source_item.created_at as notification__source_item__si__created_at,
                  nested_source_item.updated_at as notification__source_item__si__updated_at,
                  nested_source_item.user_id as notification__source_item__si__user_id,
                  nested_source_item.integration_connection_id as notification__source_item__si__integration_connection_id
                FROM notification
                INNER JOIN third_party_item AS source_item
                  ON notification.source_item_id = source_item.id
                LEFT JOIN third_party_item AS nested_source_item
                  ON source_item.source_item_id = nested_source_item.id
                WHERE source_item.source_id =
            "#
        )
            .push_bind(source_id)
            .push(" AND notification.user_id = ")
            .push_bind(user_id.0)
            .build_query_as::<NotificationRow>()
            .fetch_optional(&mut **executor)
            .await
            .map_err(|err| {
                let message = format!("Failed to fetch notification for source ID {source_id} from storage: {err}");
                UniversalInboxError::DatabaseError { source: err, message }
            })?;

        row.map(|notification_row| notification_row.try_into())
            .transpose()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::NOTIFICATION_ID } = id.to_string())
    )]
    async fn does_notification_exist(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: NotificationId,
    ) -> Result<bool, UniversalInboxError> {
        let count: Option<i64> =
            sqlx::query_scalar!(r#"SELECT count(*) FROM notification WHERE id = $1"#, id.0)
                .fetch_one(&mut **executor)
                .await
                .map_err(|err| {
                    let message = format!("Failed to check if notification {id} exists: {err}");
                    UniversalInboxError::DatabaseError {
                        source: err,
                        message,
                    }
                })?;

        if let Some(1) = count {
            return Ok(true);
        }
        return Ok(false);
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_STATUS } = ?status,
            { attr::NOTIFICATION_LIST_INCLUDE_SNOOZED } = include_snoozed_notifications,
            { attr::TASK_ID } = task_id.map(|id| id.to_string()),
            { attr::NOTIFICATION_LIST_ORDER_BY } = ?order_by,
            { attr::NOTIFICATION_LIST_SOURCES } = ?from_sources,
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    async fn fetch_all_notifications(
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
        #[expect(
            clippy::too_many_arguments,
            reason = "one argument per optional notification list filter"
        )]
        fn add_filters(
            query_builder: &mut QueryBuilder<Postgres>,
            status: Vec<NotificationStatus>,
            include_snoozed_notifications: bool,
            only_snoozed_notifications: bool,
            task_id: Option<TaskId>,
            order_by: NotificationListOrder,
            from_sources: &[NotificationSourceKind],
            page_token: &Option<PageToken>,
            user_id: UserId,
        ) {
            let mut separated = query_builder.separated(" AND ");
            if !status.is_empty() {
                separated
                    .push("notification.status::TEXT = ANY(")
                    .push_bind_unseparated(
                        status
                            .into_iter()
                            .map(|s| s.to_string())
                            .collect::<Vec<String>>(),
                    )
                    .push_unseparated(")");
            }
            separated
                .push(" notification.user_id = ")
                .push_bind_unseparated(user_id.0);

            // Notifications of an integration that stopped feeding the inbox are
            // set aside: out of the inbox and out of its count, but not removed.
            separated.push(" notification.set_aside_at IS NULL ");

            if only_snoozed_notifications {
                separated
                    .push(
                        " notification.snoozed_until is not NULL AND notification.snoozed_until >",
                    )
                    .push_bind_unseparated(Utc::now().naive_utc());
            } else if !include_snoozed_notifications {
                separated
                    .push(" (notification.snoozed_until is NULL OR notification.snoozed_until <=")
                    .push_bind_unseparated(Utc::now().naive_utc())
                    .push_unseparated(")");
            }

            if let Some(id) = task_id {
                separated
                    .push(" notification.task_id = ")
                    .push_bind_unseparated(id.0);
            }

            if !from_sources.is_empty() {
                let from_sources_str = from_sources
                    .iter()
                    .map(|s| s.to_string())
                    .collect::<Vec<String>>();
                separated
                    .push(" notification.kind::TEXT = ANY(")
                    .push_bind_unseparated(from_sources_str)
                    .push_unseparated(")");
            }

            // The page scans away from the cursor, in the direction it is read in
            let comparator = if is_ascending_scan(order_by, page_token) {
                ">"
            } else {
                "<"
            };
            match page_token {
                Some(PageToken::After(updated_at) | PageToken::Before(updated_at)) => {
                    separated
                        .push(format!(" notification.updated_at {comparator} "))
                        .push_bind_unseparated(updated_at.naive_utc());
                }
                Some(
                    PageToken::AfterItem { updated_at, id }
                    | PageToken::BeforeItem { updated_at, id },
                ) => {
                    separated
                        .push(format!(
                            " (notification.updated_at, notification.id) {comparator} ("
                        ))
                        .push_bind_unseparated(updated_at.naive_utc())
                        .push_unseparated(", ")
                        .push_bind_unseparated(*id)
                        .push_unseparated(")");
                }
                Some(PageToken::Offset(_)) | None => {}
            }
        }

        let mut count_query_builder =
            QueryBuilder::new(r#"SELECT count(*) FROM notification WHERE "#);

        add_filters(
            &mut count_query_builder,
            status.clone(),
            include_snoozed_notifications,
            only_snoozed_notifications,
            task_id,
            order_by,
            &from_sources,
            &None,
            user_id,
        );

        let count = count_query_builder
            .build_query_scalar::<i64>()
            .fetch_one(&mut **executor)
            .await
            .map_err(|err| {
                let message = format!("Failed to fetch notifications count from storage: {err}");
                UniversalInboxError::DatabaseError {
                    source: err,
                    message,
                }
            })?;

        let mut query_builder = QueryBuilder::new(
            r#"
                SELECT
                  notification.id as notification__id,
                  notification.title as notification__title,
                  notification.status as notification__status,
                  notification.created_at as notification__created_at,
                  notification.updated_at as notification__updated_at,
                  notification.last_read_at as notification__last_read_at,
                  notification.snoozed_until as notification__snoozed_until,
                  notification.task_id as notification__task_id,
                  notification.user_id as notification__user_id,
                  notification.kind as notification__kind,
                  source_item.id as notification__source_item__id,
                  source_item.source_id as notification__source_item__source_id,
                  source_item.data_enc as notification__source_item__data_enc,
                  source_item.created_at as notification__source_item__created_at,
                  source_item.updated_at as notification__source_item__updated_at,
                  source_item.user_id as notification__source_item__user_id,
                  source_item.integration_connection_id as notification__source_item__integration_connection_id,
                  nested_source_item.id as notification__source_item__si__id,
                  nested_source_item.source_id as notification__source_item__si__source_id,
                  nested_source_item.data_enc as notification__source_item__si__data_enc,
                  nested_source_item.created_at as notification__source_item__si__created_at,
                  nested_source_item.updated_at as notification__source_item__si__updated_at,
                  nested_source_item.user_id as notification__source_item__si__user_id,
                  nested_source_item.integration_connection_id as notification__source_item__si__integration_connection_id,
                  task.id as notification__task__id,
                  task.title as notification__task__title,
                  task.body_enc as notification__task__body_enc,
                  task.status as notification__task__status,
                  task.completed_at as notification__task__completed_at,
                  task.priority as notification__task__priority,
                  task.due_at as notification__task__due_at,
                  task.tags as notification__task__tags,
                  task.parent_id as notification__task__parent_id,
                  task.project as notification__task__project,
                  task.context_id as notification__task__context_id,
                  task.is_recurring as notification__task__is_recurring,
                  task.created_at as notification__task__created_at,
                  task.updated_at as notification__task__updated_at,
                  task.kind::TEXT as notification__task__kind,
                  task.user_id as notification__task__user_id,
                  task_source_item.id as notification__task__source_item__id,
                  task_source_item.source_id as notification__task__source_item__source_id,
                  task_source_item.data_enc as notification__task__source_item__data_enc,
                  task_source_item.created_at as notification__task__source_item__created_at,
                  task_source_item.updated_at as notification__task__source_item__updated_at,
                  task_source_item.user_id as notification__task__source_item__user_id,
                  task_source_item.integration_connection_id as notification__task__source_item__integration_connection_id,
                  task_sink_item.id as notification__task__sink_item__id,
                  task_sink_item.source_id as notification__task__sink_item__source_id,
                  task_sink_item.data_enc as notification__task__sink_item__data_enc,
                  task_sink_item.created_at as notification__task__sink_item__created_at,
                  task_sink_item.updated_at as notification__task__sink_item__updated_at,
                  task_sink_item.user_id as notification__task__sink_item__user_id,
                  task_sink_item.integration_connection_id as notification__task__sink_item__integration_connection_id
                FROM
                  notification
                INNER JOIN third_party_item AS source_item
                  ON notification.source_item_id = source_item.id
                LEFT JOIN third_party_item AS nested_source_item
                  ON source_item.source_item_id = nested_source_item.id
                LEFT JOIN task ON task.id = notification.task_id
                LEFT JOIN third_party_item AS task_source_item
                  ON task.source_item_id = task_source_item.id
                LEFT JOIN third_party_item AS task_sink_item
                  ON task.sink_item_id = task_sink_item.id
                WHERE
            "#,
        );

        add_filters(
            &mut query_builder,
            status,
            include_snoozed_notifications,
            only_snoozed_notifications,
            task_id,
            order_by,
            &from_sources,
            &page_token,
            user_id,
        );

        let reverse_order = is_before_page_token(&page_token);
        let direction = if is_ascending_scan(order_by, &page_token) {
            "ASC"
        } else {
            "DESC"
        };

        // `id` breaks `updated_at` ties: a sync stamps many notifications with the same
        // second, and without a total order Postgres returns them in any order.
        query_builder
            .push(format!(
                " ORDER BY notification.updated_at {direction}, notification.id {direction} "
            ))
            .push(" LIMIT ")
            .push_bind(DEFAULT_PAGE_SIZE as i64);
        if let Some(PageToken::Offset(offset)) = page_token {
            query_builder.push(" OFFSET ").push_bind(offset as i64);
        }

        let records = query_builder
            .build()
            .fetch_all(&mut **executor)
            .await
            .map_err(|err| {
                let message = format!("Failed to fetch notifications from storage: {err}");
                UniversalInboxError::DatabaseError {
                    source: err,
                    message,
                }
            })?;

        let total: usize = count.try_into().unwrap(); // count(*) cannot be negative
        let mut content = decode_rows_skipping_invalid::<NotificationWithTaskRow>(
            &records,
            "notification__id",
            "notification",
        )
        .iter()
        .map(|r| r.try_into())
        .collect::<Result<Vec<NotificationWithTask>, UniversalInboxError>>()?;
        self.hydrate_task_contexts(
            executor,
            content
                .iter_mut()
                .filter_map(|notification| notification.task.as_mut()),
        )
        .await?;
        if reverse_order {
            content.reverse();
        }

        Ok(Page {
            per_page: DEFAULT_PAGE_SIZE,
            pages_count: total.div_ceil(DEFAULT_PAGE_SIZE),
            total,
            previous_page_token: content.first().map(|n| PageToken::BeforeItem {
                updated_at: n.updated_at,
                id: n.id.0,
            }),
            next_page_token: content.last().map(|n| PageToken::AfterItem {
                updated_at: n.updated_at,
                id: n.id.0,
            }),
            content,
        })
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::NOTIFICATION_ID } = notification.id.to_string())
    )]
    async fn create_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification: Box<Notification>,
    ) -> Result<Box<Notification>, UniversalInboxError> {
        sqlx::query!(
            r#"
                INSERT INTO notification
                  (
                    id,
                    title,
                    status,
                    created_at,
                    updated_at,
                    last_read_at,
                    snoozed_until,
                    kind,
                    user_id,
                    task_id,
                    source_item_id
                  )
                VALUES
                  ($1, $2, $3::notification_status, $4, $5, $6, $7, $8, $9, $10, $11)
            "#,
            notification.id.0,
            notification.title,
            notification.status.to_string() as _,
            notification.created_at.naive_utc(),
            notification.updated_at.naive_utc(),
            notification
                .last_read_at
                .map(|last_read_at| last_read_at.naive_utc()),
            notification
                .snoozed_until
                .map(|snoozed_until| snoozed_until.naive_utc()),
            notification.kind.to_string() as _,
            notification.user_id.0,
            notification.task_id.map(|task_id| task_id.0),
            notification.source_item.id.0,
        )
        .execute(&mut **executor)
        .await
        .map_err(|e| {
            match e
                .as_database_error()
                .and_then(|db_error| db_error.code().map(|code| code.to_string()))
            {
                Some(x) if x == *"23505" => UniversalInboxError::AlreadyExists {
                    source: Some(e),
                    id: notification.id.0,
                },
                _ => UniversalInboxError::Unexpected(anyhow!(
                    "Failed to insert new notification into storage: {e}"
                )),
            }
        })?;

        Ok(notification)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::SYNC_SOURCE_KIND } = kind.to_string(),
            { attr::NOTIFICATION_STATUS } = status.to_string(),
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    async fn update_stale_notifications_status_from_source_ids(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        active_source_third_party_item_ids: Vec<ThirdPartyItemId>,
        kind: NotificationSourceKind,
        status: NotificationStatus,
        user_id: UserId,
    ) -> Result<Vec<Notification>, UniversalInboxError> {
        let mut query_builder = QueryBuilder::new("UPDATE notification SET");
        query_builder
            .push(" status = ")
            .push_bind(status.to_string())
            .push("::notification_status");
        query_builder.push(
            r#"
                FROM
                  notification as n
                INNER JOIN third_party_item as source_item
                  ON n.source_item_id = source_item.id
                LEFT JOIN third_party_item AS nested_source_item
                  ON source_item.source_item_id = nested_source_item.id
                WHERE
                "#,
        );

        let mut separated = query_builder.separated(" AND ");
        separated.push(" notification.id = n.id ");
        let ids: Vec<String> = active_source_third_party_item_ids
            .into_iter()
            .map(|id| id.to_string())
            .collect();
        separated
            .push(" NOT source_item.id::TEXT = ANY(")
            .push_bind_unseparated(&ids)
            .push_unseparated(")");
        separated
            .push(" notification.kind::TEXT = ")
            .push_bind_unseparated(kind.to_string());
        separated
            .push(" (notification.status::TEXT = 'Read' OR notification.status::TEXT = 'Unread') ");
        separated
            .push(" notification.user_id = ")
            .push_bind_unseparated(user_id.0);

        query_builder.push(
            r#"
                RETURNING
                  notification.id as notification__id,
                  notification.title as notification__title,
                  notification.status as notification__status,
                  notification.created_at as notification__created_at,
                  notification.updated_at as notification__updated_at,
                  notification.last_read_at as notification__last_read_at,
                  notification.snoozed_until as notification__snoozed_until,
                  notification.task_id as notification__task_id,
                  notification.user_id as notification__user_id,
                  notification.kind as notification__kind,
                  source_item.id as notification__source_item__id,
                  source_item.source_id as notification__source_item__source_id,
                  source_item.data_enc as notification__source_item__data_enc,
                  source_item.created_at as notification__source_item__created_at,
                  source_item.updated_at as notification__source_item__updated_at,
                  source_item.user_id as notification__source_item__user_id,
                  source_item.integration_connection_id as notification__source_item__integration_connection_id,
                  nested_source_item.id as notification__source_item__si__id,
                  nested_source_item.source_id as notification__source_item__si__source_id,
                  nested_source_item.data_enc as notification__source_item__si__data_enc,
                  nested_source_item.created_at as notification__source_item__si__created_at,
                  nested_source_item.updated_at as notification__source_item__si__updated_at,
                  nested_source_item.user_id as notification__source_item__si__user_id,
                  nested_source_item.integration_connection_id as notification__source_item__si__integration_connection_id
            "#,
        );

        let rows = query_builder
            .build_query_as::<NotificationRow>()
            .fetch_all(&mut **executor)
            .await
            .map_err(|err| {
                let message =
                    format!("Failed to update stale notification status from storage: {err}");
                UniversalInboxError::DatabaseError {
                    source: err,
                    message,
                }
            })?;

        rows.iter()
            .map(|r| r.try_into())
            .collect::<Result<Vec<Notification>, UniversalInboxError>>()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    async fn fetch_all_notifications_for_user(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<Vec<Notification>, UniversalInboxError> {
        let mut query_builder = QueryBuilder::new(
            r#"
                SELECT
                  notification.id as notification__id,
                  notification.title as notification__title,
                  notification.status as notification__status,
                  notification.created_at as notification__created_at,
                  notification.updated_at as notification__updated_at,
                  notification.last_read_at as notification__last_read_at,
                  notification.snoozed_until as notification__snoozed_until,
                  notification.task_id as notification__task_id,
                  notification.user_id as notification__user_id,
                  notification.kind as notification__kind,
                  source_item.id as notification__source_item__id,
                  source_item.source_id as notification__source_item__source_id,
                  source_item.data_enc as notification__source_item__data_enc,
                  source_item.created_at as notification__source_item__created_at,
                  source_item.updated_at as notification__source_item__updated_at,
                  source_item.user_id as notification__source_item__user_id,
                  source_item.integration_connection_id as notification__source_item__integration_connection_id,
                  nested_source_item.id as notification__source_item__si__id,
                  nested_source_item.source_id as notification__source_item__si__source_id,
                  nested_source_item.data_enc as notification__source_item__si__data_enc,
                  nested_source_item.created_at as notification__source_item__si__created_at,
                  nested_source_item.updated_at as notification__source_item__si__updated_at,
                  nested_source_item.user_id as notification__source_item__si__user_id,
                  nested_source_item.integration_connection_id as notification__source_item__si__integration_connection_id
                FROM notification
                INNER JOIN third_party_item AS source_item
                  ON notification.source_item_id = source_item.id
                LEFT JOIN third_party_item AS nested_source_item
                  ON source_item.source_item_id = nested_source_item.id
                WHERE
            "#,
        );
        query_builder
            .push(" notification.user_id = ")
            .push_bind(user_id.0)
            .push(" ORDER BY notification.created_at ASC");

        let rows = query_builder
            .build_query_as::<NotificationRow>()
            .fetch_all(&mut **executor)
            .await
            .map_err(|err| {
                let message = format!(
                    "Failed to fetch all notifications of user {user_id} from storage: {err}"
                );
                UniversalInboxError::DatabaseError {
                    source: err,
                    message,
                }
            })?;

        rows.iter()
            .map(|r| r.try_into())
            .collect::<Result<Vec<Notification>, UniversalInboxError>>()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_ID } = notification.id.to_string(),
            { attr::SYNC_SOURCE_KIND } = kind.to_string(),
            { attr::NOTIFICATION_UPDATE_SNOOZED_UNTIL } = update_snoozed_until
        )
    )]
    async fn create_or_update_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        mut notification: Box<Notification>,
        kind: NotificationSourceKind,
        update_snoozed_until: bool,
    ) -> Result<UpsertStatus<Box<Notification>>, UniversalInboxError> {
        let mut query_builder = QueryBuilder::new(
            r#"
                SELECT
                  notification.id as notification__id,
                  notification.title as notification__title,
                  notification.status as notification__status,
                  notification.created_at as notification__created_at,
                  notification.updated_at as notification__updated_at,
                  notification.last_read_at as notification__last_read_at,
                  notification.snoozed_until as notification__snoozed_until,
                  notification.task_id as notification__task_id,
                  notification.user_id as notification__user_id,
                  notification.kind as notification__kind,
                  source_item.id as notification__source_item__id,
                  source_item.source_id as notification__source_item__source_id,
                  source_item.data_enc as notification__source_item__data_enc,
                  source_item.created_at as notification__source_item__created_at,
                  source_item.updated_at as notification__source_item__updated_at,
                  source_item.user_id as notification__source_item__user_id,
                  source_item.integration_connection_id as notification__source_item__integration_connection_id,
                  nested_source_item.id as notification__source_item__si__id,
                  nested_source_item.source_id as notification__source_item__si__source_id,
                  nested_source_item.data_enc as notification__source_item__si__data_enc,
                  nested_source_item.created_at as notification__source_item__si__created_at,
                  nested_source_item.updated_at as notification__source_item__si__updated_at,
                  nested_source_item.user_id as notification__source_item__si__user_id,
                  nested_source_item.integration_connection_id as notification__source_item__si__integration_connection_id
                FROM notification
                INNER JOIN third_party_item AS source_item
                  ON notification.source_item_id = source_item.id
                LEFT JOIN third_party_item AS nested_source_item
                  ON source_item.source_item_id = nested_source_item.id
                WHERE
            "#,
        );

        let mut separated = query_builder.separated(" AND ");
        separated
            .push(" notification.source_item_id = ")
            .push_bind_unseparated(notification.source_item.id.0)
            .push(" notification.kind::TEXT = ")
            .push_bind_unseparated(kind.to_string())
            .push(" notification.user_id = ")
            .push_bind_unseparated(notification.user_id.0);

        let existing_notification: Option<Notification> = query_builder
            .build_query_as::<NotificationRow>()
            .fetch_optional(&mut **executor)
            .await
            .map_err(|err| {
                let message = format!(
                    "Failed to search for notification with source ID {} from storage: {err}",
                    notification.source_item.source_id
                );
                UniversalInboxError::DatabaseError {
                    source: err,
                    message,
                }
            })?
            .map(TryInto::try_into)
            .transpose()?;

        // The source's read marker (ie. Github's `last_read_at`) ignores what the user did in
        // Universal Inbox: keep the latest of both so a re-synced notification does not show
        // already read content as new.
        if let Some(ref existing_notification) = existing_notification {
            notification.last_read_at = notification
                .last_read_at
                .max(existing_notification.last_read_at);
            // A synced notification carries no task: keep the task it is linked to, which the
            // UPDATE below never writes, so that an unchanged notification stays untouched.
            if notification.task_id.is_none() {
                notification.task_id = existing_notification.task_id;
            }
        }

        let last_read_at_naive_utc = notification
            .last_read_at
            .map(|last_read_at| last_read_at.naive_utc());
        let snoozed_until_naive_utc = notification
            .snoozed_until
            .map(|snoozed_until| snoozed_until.naive_utc());

        if let Some(existing_notification) = existing_notification {
            // `snoozed_until` is outside `Notification` equality, but a source that snoozes
            // (its snoozes are forwarded both ways) changes it on its own.
            if existing_notification == *notification
                && (!update_snoozed_until
                    || existing_notification.snoozed_until == notification.snoozed_until)
            {
                debug!(
                    "Existing {} notification {} (from {}) for {} does not need updating: {:?}",
                    kind,
                    existing_notification.id,
                    notification.source_item.source_id,
                    notification.user_id,
                    notification.updated_at
                );
                return Ok(UpsertStatus::Untouched(Box::new(existing_notification)));
            }

            debug!(
                "Updating existing {} notification {} (from {}) for {}",
                kind,
                existing_notification.id,
                notification.source_item.source_id,
                notification.user_id
            );
            let mut query_builder = QueryBuilder::new("UPDATE notification SET ");
            let mut separated = query_builder.separated(", ");
            separated
                .push("title = ")
                .push_bind_unseparated(notification.title.clone());
            separated
                .push("status = ")
                .push_bind_unseparated(notification.status.to_string())
                .push_unseparated("::notification_status");
            separated
                .push("updated_at = ")
                .push_bind_unseparated(notification.updated_at.naive_utc());
            separated
                .push("last_read_at = ")
                .push_bind_unseparated(last_read_at_naive_utc);
            if update_snoozed_until {
                separated
                    .push("snoozed_until = ")
                    .push_bind_unseparated(snoozed_until_naive_utc);
            }
            query_builder
                .push(" WHERE id = ")
                .push_bind(existing_notification.id.0);

            query_builder
                .build()
                .execute(&mut **executor)
                .await
                .map_err(|err| {
                    let message = format!(
                        "Failed to update notification {} from storage: {err}",
                        existing_notification.id
                    );
                    UniversalInboxError::DatabaseError {
                        source: err,
                        message,
                    }
                })?;

            return Ok(UpsertStatus::Updated {
                new: Box::new(Notification {
                    id: existing_notification.id,
                    kind: existing_notification.kind,
                    created_at: existing_notification.created_at,
                    source_item: existing_notification.source_item.clone(),
                    user_id: existing_notification.user_id,
                    task_id: existing_notification.task_id,
                    snoozed_until: if update_snoozed_until {
                        notification.snoozed_until
                    } else {
                        existing_notification.snoozed_until
                    },
                    ..*notification.clone()
                }),
                old: Box::new(existing_notification),
            });
        }

        debug!(
            "Creating new {} notification {} (from {}) for {}",
            kind, notification.id, notification.source_item.source_id, notification.user_id
        );
        let query = sqlx::query_scalar!(
            r#"
                INSERT INTO notification
                  (
                    id,
                    title,
                    status,
                    created_at,
                    updated_at,
                    last_read_at,
                    snoozed_until,
                    user_id,
                    task_id,
                    kind,
                    source_item_id
                  )
                VALUES
                  ($1, $2, $3::notification_status, $4, $5, $6, $7, $8, $9, $10::notification_source_kind, $11)
                RETURNING
                  id
                "#,
            notification.id.0, // no need to return the id as we already know it
            notification.title,
            notification.status.to_string() as _,
            notification.created_at.naive_utc(),
            notification.updated_at.naive_utc(),
            last_read_at_naive_utc,
            snoozed_until_naive_utc,
            notification.user_id.0,
            notification.task_id.map(|task_id| task_id.0),
            notification.kind.to_string() as _,
            notification.source_item.id.0,
        );

        let notification_id =
            NotificationId(query.fetch_one(&mut **executor).await.map_err(|err| {
                let message = format!(
                    "Failed to update notification with source ID {} from storage: {err}",
                    notification.source_item.source_id
                );
                UniversalInboxError::DatabaseError {
                    source: err,
                    message,
                }
            })?);

        Ok(UpsertStatus::Created(Box::new(Notification {
            id: notification_id,
            ..*notification
        })))
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_ID } = notification_id.to_string(),
            { attr::USER_ID } = for_user_id.to_string()
        )
    )]
    async fn update_notification(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification_id: NotificationId,
        patch: &NotificationPatch,
        for_user_id: UserId,
    ) -> Result<UpdateStatus<Box<Notification>>, UniversalInboxError> {
        if *patch == Default::default() {
            return Err(UniversalInboxError::InvalidInputData {
                source: None,
                user_error: format!(
                    "Missing `status` field value to update notification {notification_id}"
                ),
            });
        };

        let mut query_builder = QueryBuilder::new("UPDATE notification SET");
        let mut separated = query_builder.separated(", ");
        if let Some(status) = patch.status {
            separated
                .push(" status = ")
                .push_bind_unseparated(status.to_string())
                .push_unseparated("::notification_status");
        }
        if let Some(snoozed_until) = patch.snoozed_until {
            separated
                .push(" snoozed_until = ")
                .push_bind_unseparated(snoozed_until.naive_utc());
        }
        if let Some(task_id) = patch.task_id {
            separated
                .push(" task_id = ")
                .push_bind_unseparated(task_id.0);
        }
        push_last_read_at_on_dismiss(&mut separated, patch.status);

        query_builder
            .push(
                r#"
                FROM
                  notification as n
                INNER JOIN third_party_item AS source_item
                  ON n.source_item_id = source_item.id
                LEFT JOIN third_party_item AS nested_source_item
                  ON source_item.source_item_id = nested_source_item.id
                WHERE
              "#,
            )
            .separated(" AND ")
            .push(" notification.id = ")
            .push_bind_unseparated(notification_id.0)
            .push(" n.id = ")
            .push_bind_unseparated(notification_id.0)
            .push(" notification.user_id = ")
            .push_bind_unseparated(for_user_id.0);

        query_builder.push(
            r#"
                RETURNING
                  notification.id as notification__id,
                  notification.title as notification__title,
                  notification.status as notification__status,
                  notification.created_at as notification__created_at,
                  notification.updated_at as notification__updated_at,
                  notification.last_read_at as notification__last_read_at,
                  notification.snoozed_until as notification__snoozed_until,
                  notification.task_id as notification__task_id,
                  notification.user_id as notification__user_id,
                  notification.kind as notification__kind,
                  source_item.id as notification__source_item__id,
                  source_item.source_id as notification__source_item__source_id,
                  source_item.data_enc as notification__source_item__data_enc,
                  source_item.created_at as notification__source_item__created_at,
                  source_item.updated_at as notification__source_item__updated_at,
                  source_item.user_id as notification__source_item__user_id,
                  source_item.integration_connection_id as notification__source_item__integration_connection_id,
                  nested_source_item.id as notification__source_item__si__id,
                  nested_source_item.source_id as notification__source_item__si__source_id,
                  nested_source_item.data_enc as notification__source_item__si__data_enc,
                  nested_source_item.created_at as notification__source_item__si__created_at,
                  nested_source_item.updated_at as notification__source_item__si__updated_at,
                  nested_source_item.user_id as notification__source_item__si__user_id,
                  nested_source_item.integration_connection_id as notification__source_item__si__integration_connection_id,
                  (SELECT"#,
        );

        let mut separated = query_builder.separated(" OR ");
        if let Some(status) = patch.status {
            separated
                .push(" status::TEXT != ")
                .push_bind_unseparated(status.to_string());
        }
        if let Some(snoozed_until) = patch.snoozed_until {
            separated
                .push(" (snoozed_until is NULL OR snoozed_until != ")
                .push_bind_unseparated(snoozed_until.naive_utc())
                .push_unseparated(")");
        }
        if let Some(task_id) = patch.task_id {
            separated
                .push(" (task_id is NULL OR task_id != ")
                .push_bind_unseparated(task_id.0)
                .push_unseparated(")");
        }

        query_builder
            .push(" FROM notification WHERE id = ")
            .push_bind(notification_id.0);
        query_builder.push(r#") as "is_updated""#);

        let record: Option<UpdatedNotificationRow> = query_builder
            .build_query_as::<UpdatedNotificationRow>()
            .fetch_optional(&mut **executor)
            .await
            .map_err(|err| {
                let message =
                    format!("Failed to update notification {notification_id} from storage: {err}",);
                UniversalInboxError::DatabaseError {
                    source: err,
                    message,
                }
            })?;

        if let Some(updated_notification_row) = record {
            Ok(UpdateStatus {
                updated: updated_notification_row.is_updated,
                result: Some(Box::new(
                    updated_notification_row
                        .notification_row
                        .try_into()
                        .unwrap(),
                )),
            })
        } else {
            Ok(UpdateStatus {
                updated: false,
                result: None,
            })
        }
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::TASK_ID } = task_id.to_string(),
            { attr::NOTIFICATION_KIND } = notification_kind.map(|kind| kind.to_string())
        )
    )]
    async fn update_notifications_for_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task_id: TaskId,
        notification_kind: Option<NotificationSourceKind>,
        patch: &NotificationPatch,
    ) -> Result<Vec<UpdateStatus<Notification>>, UniversalInboxError> {
        if *patch == Default::default() {
            return Err(UniversalInboxError::InvalidInputData {
                source: None,
                user_error: format!(
                    "Missing `status` field value to update notifications for task {task_id}"
                ),
            });
        };

        let mut query_builder = QueryBuilder::new("UPDATE notification SET");
        let mut separated = query_builder.separated(", ");
        if let Some(status) = patch.status {
            separated
                .push(" status = ")
                .push_bind_unseparated(status.to_string())
                .push_unseparated("::notification_status");
        }
        if let Some(snoozed_until) = patch.snoozed_until {
            separated
                .push(" snoozed_until = ")
                .push_bind_unseparated(snoozed_until.naive_utc());
        }
        push_last_read_at_on_dismiss(&mut separated, patch.status);

        query_builder.push(
            r#"
                FROM
                  notification as n
                INNER JOIN third_party_item AS source_item
                  ON n.source_item_id = source_item.id
                LEFT JOIN third_party_item AS nested_source_item
                  ON source_item.source_item_id = nested_source_item.id
                WHERE
              "#,
        );
        let mut separated = query_builder.separated(" AND ");
        separated
            .push(" notification.id = n.id")
            .push(" notification.task_id = ")
            .push_bind_unseparated(task_id.0);

        if let Some(kind) = notification_kind {
            separated
                .push(" notification.kind = ")
                .push_bind_unseparated(kind.to_string())
                .push_unseparated("::notification_source_kind");
        }

        query_builder.push(
            r#"
                RETURNING
                  notification.id as notification__id,
                  notification.title as notification__title,
                  notification.status as notification__status,
                  notification.created_at as notification__created_at,
                  notification.updated_at as notification__updated_at,
                  notification.last_read_at as notification__last_read_at,
                  notification.snoozed_until as notification__snoozed_until,
                  notification.task_id as notification__task_id,
                  notification.user_id as notification__user_id,
                  notification.kind as notification__kind,
                  source_item.id as notification__source_item__id,
                  source_item.source_id as notification__source_item__source_id,
                  source_item.data_enc as notification__source_item__data_enc,
                  source_item.created_at as notification__source_item__created_at,
                  source_item.updated_at as notification__source_item__updated_at,
                  source_item.user_id as notification__source_item__user_id,
                  source_item.integration_connection_id as notification__source_item__integration_connection_id,
                  nested_source_item.id as notification__source_item__si__id,
                  nested_source_item.source_id as notification__source_item__si__source_id,
                  nested_source_item.data_enc as notification__source_item__si__data_enc,
                  nested_source_item.created_at as notification__source_item__si__created_at,
                  nested_source_item.updated_at as notification__source_item__si__updated_at,
                  nested_source_item.user_id as notification__source_item__si__user_id,
                  nested_source_item.integration_connection_id as notification__source_item__si__integration_connection_id,
                 "#,
        );

        query_builder.push("(");
        let mut separated = query_builder.separated(" OR ");
        if let Some(status) = patch.status {
            separated
                .push(" n.status::TEXT != ")
                .push_bind_unseparated(status.to_string());
        }
        if let Some(snoozed_until) = patch.snoozed_until {
            separated
                .push(" (n.snoozed_until is NULL OR n.snoozed_until != ")
                .push_bind_unseparated(snoozed_until.naive_utc())
                .push_unseparated(")");
        }
        query_builder.push(r#") as "is_updated""#);

        let records: Vec<UpdatedNotificationRow> = query_builder
            .build_query_as::<UpdatedNotificationRow>()
            .fetch_all(&mut **executor)
            .await
            .map_err(|err| {
                let message = format!(
                    "Failed to update notifications for task {task_id} from storage: {err}"
                );
                UniversalInboxError::DatabaseError {
                    source: err,
                    message,
                }
            })?;

        let update_statuses = records
            .into_iter()
            .map(|updated_notification_row| UpdateStatus {
                updated: updated_notification_row.is_updated,
                result: Some(
                    updated_notification_row
                        .notification_row
                        .try_into()
                        .unwrap(),
                ),
            })
            .collect();
        Ok(update_statuses)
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
    async fn update_notifications(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        status: Vec<NotificationStatus>,
        from_sources: Vec<NotificationSourceKind>,
        patch: &NotificationPatch,
        user_id: UserId,
    ) -> Result<Vec<Notification>, UniversalInboxError> {
        self.update_notifications_with_selector(
            executor,
            NotificationUpdateSelector::Filter {
                status,
                from_sources,
            },
            patch,
            user_id,
        )
        .await
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_IDS } = notification_ids.iter().map(|id| id.to_string()).collect::<Vec<String>>().join(","),
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    async fn update_notifications_by_ids(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        notification_ids: Vec<NotificationId>,
        patch: &NotificationPatch,
        user_id: UserId,
    ) -> Result<Vec<Notification>, UniversalInboxError> {
        self.update_notifications_with_selector(
            executor,
            NotificationUpdateSelector::Ids(notification_ids),
            patch,
            user_id,
        )
        .await
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::LINEAR_ISSUE_ID } = %linear_issue_id,
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    async fn delete_notifications_for_linear_issue_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        linear_issue_id: &str,
        user_id: UserId,
    ) -> Result<Vec<Notification>, UniversalInboxError> {
        // The issue id is in the encrypted source item data: select the candidate
        // notifications, then match the issue id once decrypted
        let candidate_rows = sqlx::query(
            r#"
                SELECT
                  notification.id AS notification_id,
                  source_item.id AS source_item_id,
                  source_item.data_enc AS source_item_data_enc
                FROM notification
                INNER JOIN third_party_item AS source_item
                  ON notification.source_item_id = source_item.id
                WHERE
                  notification.kind::TEXT = $1
                  AND source_item.kind::TEXT = $2
                  AND (notification.status::TEXT = 'Read' OR notification.status::TEXT = 'Unread')
                  AND notification.user_id = $3
            "#,
        )
        .bind(NotificationSourceKind::Linear.to_string())
        .bind(ThirdPartyItemKind::LinearNotification.to_string())
        .bind(user_id.0)
        .fetch_all(&mut **executor)
        .await
        .map_err(|err| {
            let message = format!(
                "Failed to fetch notifications for Linear issue {linear_issue_id} from storage: {err}"
            );
            UniversalInboxError::DatabaseError {
                source: err,
                message,
            }
        })?;
        let mut notification_ids = vec![];
        for row in &candidate_rows {
            let decode = || -> sqlx::Result<(Uuid, Uuid, Vec<u8>)> {
                Ok((
                    row.try_get("notification_id")?,
                    row.try_get("source_item_id")?,
                    row.try_get("source_item_data_enc")?,
                ))
            };
            let (notification_id, source_item_id, data_enc) =
                decode().map_err(|err| UniversalInboxError::DatabaseError {
                    message: format!("Failed to decode notification for Linear issue: {err}"),
                    source: err,
                })?;
            // Like the list queries, skip (and log) data that cannot be read anymore
            let data = match decrypt_third_party_item_data(&data_enc, source_item_id) {
                Ok(data) => data,
                Err(err) => {
                    warn!(
                        "Skipping third_party_item {source_item_id} that cannot be read: {err:?}"
                    );
                    continue;
                }
            };
            if let ThirdPartyItemData::LinearNotification(linear_notification) = data
                && linear_notification
                    .get_issue_id()
                    .is_some_and(|issue_id| issue_id.to_string() == linear_issue_id)
            {
                notification_ids.push(notification_id);
            }
        }
        if notification_ids.is_empty() {
            return Ok(vec![]);
        }

        let mut query_builder = QueryBuilder::new("UPDATE notification SET");
        let mut separated = query_builder.separated(", ");
        separated
            .push(" status = ")
            .push_bind_unseparated(NotificationStatus::Deleted.to_string())
            .push_unseparated("::notification_status");
        push_last_read_at_on_dismiss(&mut separated, Some(NotificationStatus::Deleted));
        query_builder.push(
            r#"
                FROM
                  notification as n
                INNER JOIN third_party_item as source_item
                  ON n.source_item_id = source_item.id
                LEFT JOIN third_party_item AS nested_source_item
                  ON source_item.source_item_id = nested_source_item.id
                WHERE
                "#,
        );

        let mut separated = query_builder.separated(" AND ");
        separated.push(" notification.id = n.id ");
        separated
            .push(" notification.id = ANY(")
            .push_bind_unseparated(notification_ids)
            .push_unseparated(")");
        separated
            .push(" notification.kind::TEXT = ")
            .push_bind_unseparated(NotificationSourceKind::Linear.to_string());
        separated
            .push(" (notification.status::TEXT = 'Read' OR notification.status::TEXT = 'Unread') ");
        separated
            .push(" notification.user_id = ")
            .push_bind_unseparated(user_id.0);

        query_builder.push(
            r#"
                RETURNING
                  notification.id as notification__id,
                  notification.title as notification__title,
                  notification.status as notification__status,
                  notification.created_at as notification__created_at,
                  notification.updated_at as notification__updated_at,
                  notification.last_read_at as notification__last_read_at,
                  notification.snoozed_until as notification__snoozed_until,
                  notification.task_id as notification__task_id,
                  notification.user_id as notification__user_id,
                  notification.kind as notification__kind,
                  source_item.id as notification__source_item__id,
                  source_item.source_id as notification__source_item__source_id,
                  source_item.data_enc as notification__source_item__data_enc,
                  source_item.created_at as notification__source_item__created_at,
                  source_item.updated_at as notification__source_item__updated_at,
                  source_item.user_id as notification__source_item__user_id,
                  source_item.integration_connection_id as notification__source_item__integration_connection_id,
                  nested_source_item.id as notification__source_item__si__id,
                  nested_source_item.source_id as notification__source_item__si__source_id,
                  nested_source_item.data_enc as notification__source_item__si__data_enc,
                  nested_source_item.created_at as notification__source_item__si__created_at,
                  nested_source_item.updated_at as notification__source_item__si__updated_at,
                  nested_source_item.user_id as notification__source_item__si__user_id,
                  nested_source_item.integration_connection_id as notification__source_item__si__integration_connection_id
            "#,
        );

        let rows = query_builder
            .build_query_as::<NotificationRow>()
            .fetch_all(&mut **executor)
            .await
            .map_err(|err| {
                let message = format!(
                    "Failed to delete notifications for Linear issue {linear_issue_id} from storage: {err}"
                );
                UniversalInboxError::DatabaseError {
                    source: err,
                    message,
                }
            })?;

        rows.iter()
            .map(|r| r.try_into())
            .collect::<Result<Vec<Notification>, UniversalInboxError>>()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_KIND } = kind.to_string(),
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    async fn set_aside_notifications(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        kind: NotificationSourceKind,
        user_id: UserId,
    ) -> Result<u64, UniversalInboxError> {
        update_set_aside_at(executor, kind, user_id, Some(Utc::now())).await
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::NOTIFICATION_KIND } = kind.to_string(),
            { attr::USER_ID } = user_id.to_string()
        )
    )]
    async fn restore_set_aside_notifications(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        kind: NotificationSourceKind,
        user_id: UserId,
    ) -> Result<u64, UniversalInboxError> {
        update_set_aside_at(executor, kind, user_id, None).await
    }
}

/// Both directions of the set aside reconciliation, written once: the target
/// value decides which rows are selected.
///
/// `(set_aside_at IS NULL) = ($3 IS NOT NULL)` is the idempotence guard and
/// reads both ways — hiding touches only visible notifications, restoring only
/// set aside ones. A second save while an integration is muted therefore matches
/// nothing rather than overwriting an existing `set_aside_at` with a fresher
/// timestamp.
async fn update_set_aside_at(
    executor: &mut Transaction<'_, Postgres>,
    kind: NotificationSourceKind,
    user_id: UserId,
    set_aside_at: Option<DateTime<Utc>>,
) -> Result<u64, UniversalInboxError> {
    let mut query_builder = QueryBuilder::new("UPDATE notification SET set_aside_at = ");
    query_builder
        .push_bind(set_aside_at)
        .push(" WHERE notification.kind::TEXT = ")
        .push_bind(kind.to_string())
        .push(" AND notification.user_id = ")
        .push_bind(user_id.0)
        .push(" AND (notification.set_aside_at IS NULL) = (")
        .push_bind(set_aside_at)
        .push("::TIMESTAMPTZ IS NOT NULL)");

    let result = query_builder
        .build()
        .execute(&mut **executor)
        .await
        .map_err(|err| {
            let message = format!(
                "Failed to update the set aside status of {kind} notifications for user {user_id}: {err}"
            );
            UniversalInboxError::DatabaseError {
                source: err,
                message,
            }
        })?;

    let updated_notifications_count = result.rows_affected();
    debug!(
        "{updated_notifications_count} {kind} notifications for user {user_id} have been {}",
        if set_aside_at.is_some() {
            "set aside"
        } else {
            "restored"
        }
    );

    Ok(updated_notifications_count)
}

fn is_before_page_token(page_token: &Option<PageToken>) -> bool {
    matches!(
        page_token,
        Some(PageToken::Before(_) | PageToken::BeforeItem { .. })
    )
}

/// Whether a list page is read by ascending `(updated_at, id)`: the list order, reversed
/// for a page before a cursor (the page is reversed back once read).
fn is_ascending_scan(order_by: NotificationListOrder, page_token: &Option<PageToken>) -> bool {
    (order_by == NotificationListOrder::UpdatedAtAsc) != is_before_page_token(page_token)
}

/// Push `last_read_at = now` when the patch dismisses the notification (read, deleted or
/// unsubscribed): the user has seen its content by then, while the source's own read marker
/// (ie. Github's `last_read_at`) may not reflect it. A re-synced notification then only shows
/// content posted after this as new. Rows already in that status keep their marker, so a
/// no-op patch stays a no-op.
fn push_last_read_at_on_dismiss<Sep: std::fmt::Display>(
    separated: &mut Separated<'_, Postgres, Sep>,
    status: Option<NotificationStatus>,
) {
    if let Some(
        status @ (NotificationStatus::Read
        | NotificationStatus::Deleted
        | NotificationStatus::Unsubscribed),
    ) = status
    {
        separated
            .push(" last_read_at = CASE WHEN notification.status::TEXT != ")
            .push_bind_unseparated(status.to_string())
            .push_unseparated(" THEN ")
            .push_bind_unseparated(Utc::now().naive_utc())
            .push_unseparated(" ELSE notification.last_read_at END");
    }
}

/// How a multi-row notification `UPDATE` chooses the rows it writes. Both ways
/// produce the same statement — the same `FROM … INNER JOIN third_party_item`
/// block and the same `RETURNING notification__*` projection — and differ only
/// in the predicates appended to the `WHERE` clause.
enum NotificationUpdateSelector {
    Filter {
        status: Vec<NotificationStatus>,
        from_sources: Vec<NotificationSourceKind>,
    },
    Ids(Vec<NotificationId>),
}

impl Repository {
    async fn update_notifications_with_selector(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        selector: NotificationUpdateSelector,
        patch: &NotificationPatch,
        user_id: UserId,
    ) -> Result<Vec<Notification>, UniversalInboxError> {
        // `task_id` is deliberately not writable in bulk: no notification action
        // maps to it and neither patch builder ever sets it.
        if patch.status.is_none() && patch.snoozed_until.is_none() {
            return Ok(vec![]);
        }

        let mut query_builder = QueryBuilder::new("UPDATE notification SET");
        let mut set_clauses = query_builder.separated(", ");
        if let Some(new_status) = patch.status {
            set_clauses
                .push(" status = ")
                .push_bind_unseparated(new_status.to_string())
                .push_unseparated("::notification_status");
        }
        if let Some(new_snoozed_until) = patch.snoozed_until {
            set_clauses
                .push(" snoozed_until = ")
                .push_bind_unseparated(new_snoozed_until);
        }
        push_last_read_at_on_dismiss(&mut set_clauses, patch.status);

        query_builder.push(
            r#"
                FROM
                  notification as n
                INNER JOIN third_party_item as source_item
                  ON n.source_item_id = source_item.id
                LEFT JOIN third_party_item AS nested_source_item
                  ON source_item.source_item_id = nested_source_item.id
                WHERE
             "#,
        );

        let mut separated = query_builder.separated(" AND ");
        separated.push(" notification.id = n.id ");
        separated.push("notification.user_id = ");
        separated.push_bind_unseparated(user_id.0);

        match selector {
            NotificationUpdateSelector::Filter {
                status,
                from_sources,
            } => {
                let status_str: Vec<String> = status.into_iter().map(|s| s.to_string()).collect();
                if !status_str.is_empty() {
                    separated.push(" notification.status::TEXT = ANY(");
                    separated.push_bind_unseparated(status_str);
                    separated.push_unseparated(")");
                }

                let sources: Vec<String> =
                    from_sources.into_iter().map(|s| s.to_string()).collect();
                if !sources.is_empty() {
                    separated.push(" notification.kind::TEXT = ANY(");
                    separated.push_bind_unseparated(sources);
                    separated.push_unseparated(")");
                }

                // Set aside notifications are out of the inbox, so bulk actions on
                // the inbox (mark all as read and friends) leave them alone. A
                // selection by id is explicit, so it still reaches them.
                separated.push(" notification.set_aside_at IS NULL ");
            }
            NotificationUpdateSelector::Ids(notification_ids) => {
                // An ID that no longer exists, or that belongs to another user,
                // matches no row and is simply absent from `RETURNING`.
                let ids: Vec<Uuid> = notification_ids.into_iter().map(|id| id.0).collect();
                separated.push(" notification.id = ANY(");
                separated.push_bind_unseparated(ids);
                separated.push_unseparated(")");
            }
        }

        query_builder.push(
            r#"
                RETURNING
                  notification.id as notification__id,
                  notification.title as notification__title,
                  notification.status as notification__status,
                  notification.created_at as notification__created_at,
                  notification.updated_at as notification__updated_at,
                  notification.last_read_at as notification__last_read_at,
                  notification.snoozed_until as notification__snoozed_until,
                  notification.task_id as notification__task_id,
                  notification.user_id as notification__user_id,
                  notification.kind as notification__kind,
                  source_item.id as notification__source_item__id,
                  source_item.source_id as notification__source_item__source_id,
                  source_item.data_enc as notification__source_item__data_enc,
                  source_item.created_at as notification__source_item__created_at,
                  source_item.updated_at as notification__source_item__updated_at,
                  source_item.user_id as notification__source_item__user_id,
                  source_item.integration_connection_id as notification__source_item__integration_connection_id,
                  nested_source_item.id as notification__source_item__si__id,
                  nested_source_item.source_id as notification__source_item__si__source_id,
                  nested_source_item.data_enc as notification__source_item__si__data_enc,
                  nested_source_item.created_at as notification__source_item__si__created_at,
                  nested_source_item.updated_at as notification__source_item__si__updated_at,
                  nested_source_item.user_id as notification__source_item__si__user_id,
                  nested_source_item.integration_connection_id as notification__source_item__si__integration_connection_id
            "#,
        );

        let rows = query_builder
            .build_query_as::<NotificationRow>()
            .fetch_all(&mut **executor)
            .await
            .map_err(|err| {
                let message =
                    format!("Failed to update stale notification status from storage: {err}");
                UniversalInboxError::DatabaseError {
                    source: err,
                    message,
                }
            })?;

        rows.iter()
            .map(|r| r.try_into())
            .collect::<Result<Vec<Notification>, UniversalInboxError>>()
    }
}

#[derive(sqlx::Type, Debug)]
#[sqlx(type_name = "notification_status")]
enum PgNotificationStatus {
    Unread,
    Read,
    Deleted,
    Unsubscribed,
}

impl TryFrom<&PgNotificationStatus> for NotificationStatus {
    type Error = UniversalInboxError;

    fn try_from(status: &PgNotificationStatus) -> Result<Self, Self::Error> {
        let status_str = format!("{status:?}");
        status_str
            .parse()
            .map_err(|e| UniversalInboxError::InvalidEnumData {
                source: e,
                output: status_str,
            })
    }
}

#[derive(sqlx::Type, Debug)]
#[sqlx(type_name = "notification_source_kind")]
enum PgNotificationSourceKind {
    Github,
    Todoist,
    Linear,
    GoogleMail,
    GoogleDrive,
    GoogleCalendar,
    Notion,
    Slack,
    TickTick,
    #[expect(
        clippy::upper_case_acronyms,
        reason = "variant name must match the Postgres notification_source_kind enum value"
    )]
    API,
}

impl TryFrom<&PgNotificationSourceKind> for NotificationSourceKind {
    type Error = UniversalInboxError;

    fn try_from(kind: &PgNotificationSourceKind) -> Result<Self, Self::Error> {
        let kind_str = format!("{kind:?}");
        kind_str
            .parse()
            .map_err(|e| UniversalInboxError::InvalidEnumData {
                source: e,
                output: kind_str,
            })
    }
}

#[derive(Debug)]
struct NotificationRow {
    id: Uuid,
    title: String,
    status: PgNotificationStatus,
    created_at: NaiveDateTime,
    updated_at: NaiveDateTime,
    last_read_at: Option<NaiveDateTime>,
    snoozed_until: Option<NaiveDateTime>,
    user_id: Uuid,
    task_id: Option<Uuid>,
    kind: PgNotificationSourceKind,
    source_item: ThirdPartyItemRow,
}

impl FromRow<'_, PgRow> for NotificationRow {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        NotificationRow::from_row_with_prefix(row, "notification__")
    }
}

impl FromRowWithPrefix<'_, PgRow> for NotificationRow {
    fn from_row_with_prefix(row: &PgRow, prefix: &str) -> sqlx::Result<Self> {
        Ok(NotificationRow {
            id: row.try_get(format!("{prefix}id").as_str())?,
            title: row.try_get(format!("{prefix}title").as_str())?,
            status: row
                .try_get::<PgNotificationStatus, &str>(format!("{prefix}status").as_str())?,
            created_at: row.try_get(format!("{prefix}created_at").as_str())?,
            updated_at: row.try_get(format!("{prefix}updated_at").as_str())?,
            last_read_at: row.try_get(format!("{prefix}last_read_at").as_str())?,
            snoozed_until: row.try_get(format!("{prefix}snoozed_until").as_str())?,
            user_id: row.try_get(format!("{prefix}user_id").as_str())?,
            task_id: row.try_get(format!("{prefix}task_id").as_str())?,
            kind: row
                .try_get::<PgNotificationSourceKind, &str>(format!("{prefix}kind").as_str())?,
            source_item: ThirdPartyItemRow::from_row_with_prefix(
                row,
                format!("{prefix}source_item__").as_str(),
            )?,
        })
    }
}

#[derive(Debug)]
struct NotificationWithTaskRow {
    id: Uuid,
    title: String,
    status: PgNotificationStatus,
    created_at: NaiveDateTime,
    updated_at: NaiveDateTime,
    last_read_at: Option<NaiveDateTime>,
    snoozed_until: Option<NaiveDateTime>,
    user_id: Uuid,
    task: Option<TaskRow>,
    kind: PgNotificationSourceKind,
    source_item: ThirdPartyItemRow,
}

impl FromRow<'_, PgRow> for NotificationWithTaskRow {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        NotificationWithTaskRow::from_row_with_prefix(row, "notification__")
    }
}

impl FromRowWithPrefix<'_, PgRow> for NotificationWithTaskRow {
    fn from_row_with_prefix(row: &PgRow, prefix: &str) -> sqlx::Result<Self> {
        Ok(NotificationWithTaskRow {
            id: row.try_get(format!("{prefix}id").as_str())?,
            title: row.try_get(format!("{prefix}title").as_str())?,
            status: row
                .try_get::<PgNotificationStatus, &str>(format!("{prefix}status").as_str())?,
            created_at: row.try_get(format!("{prefix}created_at").as_str())?,
            updated_at: row.try_get(format!("{prefix}updated_at").as_str())?,
            last_read_at: row.try_get(format!("{prefix}last_read_at").as_str())?,
            snoozed_until: row.try_get(format!("{prefix}snoozed_until").as_str())?,
            user_id: row.try_get(format!("{prefix}user_id").as_str())?,
            task: row
                .try_get::<Option<Uuid>, &str>(format!("{prefix}task__id").as_str())?
                .map(|_task_id| {
                    TaskRow::from_row_with_prefix(row, format!("{prefix}task__").as_str())
                })
                .transpose()?,
            kind: row
                .try_get::<PgNotificationSourceKind, &str>(format!("{prefix}kind").as_str())?,
            source_item: ThirdPartyItemRow::from_row_with_prefix(
                row,
                format!("{prefix}source_item__").as_str(),
            )?,
        })
    }
}

#[derive(Debug, sqlx::FromRow)]
struct UpdatedNotificationRow {
    #[sqlx(flatten)]
    pub notification_row: NotificationRow,
    pub is_updated: bool,
}

impl TryFrom<NotificationRow> for Notification {
    type Error = UniversalInboxError;

    fn try_from(row: NotificationRow) -> Result<Self, Self::Error> {
        (&row).try_into()
    }
}

impl TryFrom<&NotificationRow> for Notification {
    type Error = UniversalInboxError;

    fn try_from(row: &NotificationRow) -> Result<Self, Self::Error> {
        let status = (&row.status).try_into()?;
        let kind = (&row.kind).try_into()?;

        Ok(Notification {
            id: row.id.into(),
            title: row.title.to_string(),
            status,
            created_at: DateTime::from_naive_utc_and_offset(row.created_at, Utc),
            updated_at: DateTime::from_naive_utc_and_offset(row.updated_at, Utc),
            last_read_at: row
                .last_read_at
                .map(|last_read_at| DateTime::from_naive_utc_and_offset(last_read_at, Utc)),
            snoozed_until: row
                .snoozed_until
                .map(|snoozed_until| DateTime::from_naive_utc_and_offset(snoozed_until, Utc)),
            user_id: row.user_id.into(),
            task_id: row.task_id.map(|task_id| task_id.into()),
            kind,
            source_item: row.source_item.clone().try_into()?,
        })
    }
}

impl TryFrom<&NotificationWithTaskRow> for NotificationWithTask {
    type Error = UniversalInboxError;

    fn try_from(row: &NotificationWithTaskRow) -> Result<Self, Self::Error> {
        let status = (&row.status).try_into()?;
        let kind = (&row.kind).try_into()?;

        Ok(NotificationWithTask {
            id: row.id.into(),
            title: row.title.to_string(),
            status,
            created_at: DateTime::from_naive_utc_and_offset(row.created_at, Utc),
            updated_at: DateTime::from_naive_utc_and_offset(row.updated_at, Utc),
            last_read_at: row
                .last_read_at
                .map(|last_read_at| DateTime::from_naive_utc_and_offset(last_read_at, Utc)),
            snoozed_until: row
                .snoozed_until
                .map(|snoozed_until| DateTime::from_naive_utc_and_offset(snoozed_until, Utc)),
            user_id: row.user_id.into(),
            task: row
                .task
                .as_ref()
                .map(|task_row| task_row.try_into())
                .transpose()?,
            kind,
            source_item: row.source_item.clone().try_into()?,
        })
    }
}
