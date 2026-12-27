use std::{collections::HashSet, sync::Arc};

use anyhow::{Context as _, anyhow};

use chrono::{DateTime, Utc};
use rmcp::{handler::server::tool::schema_for_output, model::JsonObject};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::RwLock;
use tracing::warn;
use url::Url;
use validator::Validate;

use universal_inbox::{
    Page, PageToken,
    audit::{AuditActorKind, AuditChangeKind, AuditEntityKind, AuditEvent, AuditEventFilter},
    auth::oauth2::{OAUTH2_SCOPE_READ, OAUTH2_SCOPE_WRITE},
    context::{
        AttachableKind, Attachment, Context, ContextDetail, ContextId, ContextNode,
        ContextSearchPurpose, ContextStatus, ContextSummary, Note,
    },
    integration_connection::provider::IntegrationProviderKind,
    notification::{
        Notification, NotificationId, NotificationListOrder, NotificationSourceKind,
        NotificationStatus, NotificationSyncSourceKind, NotificationWithTask,
        NotificationWithTaskSummary, service::NotificationPatch,
    },
    task::{
        Task, TaskCreation, TaskCreationResult, TaskId, TaskStatus, TaskSummary,
        TaskSummaryWithStatus, TaskSyncSourceKind, service::TaskPatch,
    },
    user::UserId,
};

use crate::observability::attr;
use crate::{
    jobs::JobStorage,
    universal_inbox::{
        UpdateStatus,
        audit::service::{AuditService, MAX_AUDIT_EVENTS_PAGE_SIZE},
        integration_connection::service::IntegrationConnectionService,
        notification::service::NotificationService,
        realtime::EventPublisher,
        task::service::TaskService,
    },
    utils::rate_limit::{UserRateLimiters, check_user_rate_limit},
};

#[derive(Clone)]
pub struct McpServices {
    pub notification_service: Arc<RwLock<NotificationService>>,
    pub task_service: Arc<RwLock<TaskService>>,
    pub integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
    pub audit_service: Arc<AuditService>,
    pub job_storage: JobStorage,
    pub user_rate_limiters: UserRateLimiters,
    pub event_publisher: Arc<dyn EventPublisher>,
}

pub enum ToolCallError {
    UnknownTool(String),
    InvalidArguments(anyhow::Error),
    Execution(anyhow::Error),
}

impl ToolCallError {
    pub fn invalid_arguments(err: anyhow::Error) -> Self {
        Self::InvalidArguments(err)
    }

    pub fn execution<E>(err: E) -> Self
    where
        E: Into<anyhow::Error>,
    {
        Self::Execution(err.into())
    }
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NotificationAction {
    MarkRead,
    Delete,
    Unsubscribe,
    SnoozeUntil,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct ListNotificationsArgs {
    #[serde(default)]
    status: Vec<NotificationStatus>,
    #[serde(default)]
    sources: Vec<NotificationSourceKind>,
    #[serde(default)]
    include_snoozed_notifications: bool,
    order_by: Option<NotificationListOrder>,
    #[schemars(
        description = "Opaque pagination cursor — pass the previous_page_token or next_page_token returned by a prior list_notifications response."
    )]
    page_token: Option<PageToken>,
    task_id: Option<TaskId>,
    #[schemars(
        description = "Queue a background sync of due sources after reading. Does not wait: this response is unaffected."
    )]
    #[serde(default)]
    trigger_sync: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct GetNotificationArgs {
    notification_id: NotificationId,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct ActOnNotificationArgs {
    notification_id: NotificationId,
    action: NotificationAction,
    #[schemars(description = "Required when `action` is `snooze_until`; ignored otherwise.")]
    snoozed_until: Option<DateTime<Utc>>,
}

/// Upper bound on a `mode: list` batch. It belongs to the MCP surface rather
/// than the domain — a future HTTP list mode would declare its own — and is
/// advertised in the input schema so a model sees it before it calls.
///
/// Keep in sync with the `length(max = …)` on
/// [`BulkActNotificationsArgs::List::notifications`]: a `schemars` attribute
/// cannot reference a constant, and `registration_tests` asserts the two agree.
pub(crate) const MAX_LIST_MODE_ENTRIES: usize = 100;

/// How a `bulk_act_notifications` call says what it acts on. The two modes are
/// mutually exclusive, and expressing them as an internally tagged enum puts
/// that exclusivity in the published input schema: a payload mixing a filter
/// sweep with an explicit list, or naming no mode at all, fails in
/// `parse_args` before the tool arm runs. `deny_unknown_fields` is what makes
/// the mixed payload an error rather than a filter sweep with the list
/// silently dropped.
///
/// `extend("type" = "object")` is needed because `schemars` emits a bare
/// `oneOf` for an internally tagged enum, while the MCP spec (and
/// `registration_tests`) require every `inputSchema` root to be an object
/// schema.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
#[schemars(extend("type" = "object"))]
pub(crate) enum BulkActNotificationsArgs {
    Filter {
        #[serde(default)]
        statuses: Vec<NotificationStatus>,
        #[serde(default)]
        sources: Vec<NotificationSourceKind>,
        action: BulkNotificationAction,
        #[serde(default)]
        #[schemars(
            description = "Must be true to sweep every notification, i.e. when both statuses and sources are empty; rejected otherwise."
        )]
        confirm_all: bool,
    },
    List {
        #[schemars(length(min = 1, max = 100))]
        notifications: Vec<NotificationActionEntry>,
    },
}

/// One entry of a `mode: list` batch, shaped exactly like
/// [`ActOnNotificationArgs`] so a model fills in the form it already knows
/// from the single-notification tool.
#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct NotificationActionEntry {
    notification_id: NotificationId,
    action: NotificationAction,
    #[schemars(description = "Required when `action` is `snooze_until`; ignored otherwise.")]
    snoozed_until: Option<DateTime<Utc>>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BulkNotificationAction {
    MarkRead,
    Delete,
    Unsubscribe,
}

#[derive(Deserialize, Serialize, JsonSchema, Validate)]
pub(crate) struct CreateTaskFromNotificationArgs {
    notification_id: NotificationId,
    #[validate(nested)]
    task_creation: Option<TaskCreation>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct SyncNotificationsArgs {
    source: Option<NotificationSyncSourceKind>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct ListTasksArgs {
    status: Option<TaskStatus>,
    #[serde(default = "default_true")]
    only_synced_tasks: bool,
    #[schemars(
        description = "Queue a background sync of due sources after reading. Does not wait: this response is unaffected."
    )]
    #[serde(default)]
    trigger_sync: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct GetTaskArgs {
    task_id: TaskId,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct SearchTasksArgs {
    #[schemars(
        length(min = 1),
        description = "Words to match against task title, body, project, and tags."
    )]
    matches: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct SearchContextsArgs {
    #[schemars(
        description = "Text to find, case-insensitively, in the name of a project or of one of its parents. Omit it to list every project."
    )]
    matches: Option<String>,
    #[schemars(
        description = "Only the projects a task of this task manager (Todoist or TickTick) can go to. Omit it for every task manager."
    )]
    #[serde(default)]
    provider_kind: Option<IntegrationProviderKind>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct ListContextsArgs {
    #[schemars(
        description = "Only the contexts with this status, plus their ancestors whatever their status, so that every parent_id is in the list. Omit it for every context."
    )]
    status: Option<ContextStatus>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct ContextIdArgs {
    context_id: ContextId,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct CreateContextArgs {
    #[schemars(length(min = 1))]
    name: String,
    #[schemars(description = "The parent context. Omit it to create the context at the root.")]
    parent_id: Option<ContextId>,
    #[schemars(
        description = "Create a TickTick folder, which holds TickTick lists but no task. Only at the root (no parent_id), and only when TickTick is the user's context provider."
    )]
    #[serde(default)]
    ticktick_folder: bool,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct AddAttachmentArgs {
    #[schemars(
        description = "The context to attach the link to. Give either context_id or task_id."
    )]
    context_id: Option<ContextId>,
    #[schemars(description = "The task to attach the link to. Give either context_id or task_id.")]
    task_id: Option<TaskId>,
    #[schemars(description = "An http or https link.")]
    url: Url,
    #[schemars(description = "The title to show for the link. Omit it to show the link itself.")]
    title: Option<String>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct WriteNoteArgs {
    context_id: ContextId,
    #[schemars(description = "Markdown: the whole new body, which replaces the current one.")]
    body: String,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct SearchAuditLogArgs {
    #[schemars(description = "Case-insensitive text to match in notification and task titles.")]
    query: Option<String>,
    #[schemars(
        description = "Only events of notifications or of tasks. Ignored when entity_id is set."
    )]
    entity_kind: Option<AuditEntityKind>,
    #[schemars(
        description = "History of one notification or task id. A task's history also includes the events of the notifications linked to it."
    )]
    entity_id: Option<uuid::Uuid>,
    #[serde(default)]
    #[schemars(description = "Only changes made by these kinds of actors.")]
    actor_kinds: Vec<AuditActorKind>,
    #[serde(default)]
    #[schemars(
        description = "Only events of these sources (notification or task source kinds, eg. Github, Slack, Todoist)."
    )]
    source_kinds: Vec<String>,
    #[schemars(description = "Only this kind of change.")]
    change: Option<AuditChangeKind>,
    #[schemars(description = "Only events at or after this time.")]
    since: Option<DateTime<Utc>>,
    #[schemars(description = "Only events before this time.")]
    until: Option<DateTime<Utc>>,
    #[schemars(
        description = "Opaque pagination cursor — pass the next_page_token returned by a prior search_audit_log response."
    )]
    page_token: Option<PageToken>,
    #[schemars(
        range(min = 1, max = 200),
        description = "Events per page, 50 by default."
    )]
    limit: Option<usize>,
}

#[derive(Deserialize, Serialize, JsonSchema, Validate)]
pub(crate) struct UpdateTaskArgs {
    task_id: TaskId,
    #[validate(nested)]
    patch: TaskPatch,
}

#[derive(Deserialize, Serialize, JsonSchema)]
pub(crate) struct SyncTasksArgs {
    source: Option<TaskSyncSourceKind>,
}

/// OAuth2 scope a tool requires. Read-only tools need `read`; every other
/// tool — including any tool added later and not listed here — mutates the
/// user's inbox, their task providers, or triggers syncs, and needs `write`.
///
/// `list_notifications` with `trigger_sync: true` stays a `read` call: it only
/// enqueues the syncs that are already due on their regular schedule.
pub fn required_scope(tool_name: &str) -> &'static str {
    match tool_name {
        "list_notifications" | "get_notification" | "list_tasks" | "get_task" | "search_tasks"
        | "search_contexts" | "search_audit_log" | "list_contexts" | "get_context"
        | "read_note" => OAUTH2_SCOPE_READ,
        _ => OAUTH2_SCOPE_WRITE,
    }
}

pub async fn execute_tool(
    name: &str,
    arguments: Option<Value>,
    services: &McpServices,
    user_id: UserId,
) -> Result<Value, ToolCallError> {
    match name {
        "list_notifications" => {
            let args: ListNotificationsArgs = parse_args(arguments)?;
            let service = services.notification_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let page: Page<NotificationWithTask> = service
                .list_notifications(
                    &mut transaction,
                    args.status,
                    args.include_snoozed_notifications,
                    false,
                    args.task_id,
                    args.order_by
                        .unwrap_or(NotificationListOrder::UpdatedAtDesc),
                    args.sources,
                    args.page_token,
                    user_id,
                )
                .await
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            if args.trigger_sync {
                // Best-effort, after commit — see IntegrationConnectionService::schedule_due_syncs.
                let mut job_storage = services.job_storage.clone();
                if let Err(error) = services
                    .integration_connection_service
                    .read()
                    .await
                    .schedule_due_syncs(user_id, &mut job_storage)
                    .await
                {
                    warn!(?error, { attr::USER_ID } = %user_id, "Failed to schedule integration syncs from MCP list_notifications; serving notifications anyway");
                }
            }
            let summary_page = page.map(NotificationWithTaskSummary::from);
            serde_json::to_value(summary_page)
                .context("Failed to serialize notifications page")
                .map_err(ToolCallError::execution)
        }
        "get_notification" => {
            let args: GetNotificationArgs = parse_args(arguments)?;
            let service = services.notification_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let notification = service
                .get_notification(&mut transaction, args.notification_id, user_id)
                .await
                .map_err(ToolCallError::execution)?
                .ok_or_else(|| anyhow!("Notification {} was not found", args.notification_id))
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serde_json::to_value(notification)
                .context("Failed to serialize notification")
                .map_err(ToolCallError::execution)
        }
        "act_on_notification" => {
            let args: ActOnNotificationArgs = parse_args(arguments)?;
            let patch = notification_patch_from_action(args.action, args.snoozed_until)?;
            let service = services.notification_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let updated = service
                .patch_notification(
                    &mut transaction,
                    args.notification_id,
                    &patch,
                    true,
                    true,
                    user_id,
                )
                .await
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serialize_update_status_notification(updated, args.notification_id)
        }
        "bulk_act_notifications" => {
            let args: BulkActNotificationsArgs = parse_args(arguments)?;
            check_user_rate_limit(&services.user_rate_limiters.bulk_patch, user_id)
                .map_err(ToolCallError::execution)?;
            let selection = bulk_act_selection(args)?;
            let service = services.notification_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let mut storage = services.job_storage.clone();
            let notifications = match selection {
                BulkActSelection::Filter {
                    status_filters,
                    source_filters,
                    patch,
                } => service
                    .patch_notifications_bulk(
                        &mut transaction,
                        status_filters,
                        source_filters,
                        &patch,
                        user_id,
                        &mut storage,
                    )
                    .await
                    .map_err(ToolCallError::execution)?,
                BulkActSelection::List(patches) => service
                    .patch_notifications_by_ids(&mut transaction, patches, user_id, &mut storage)
                    .await
                    .map_err(ToolCallError::execution)?,
            };
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            let notifications: Vec<NotificationWithTaskSummary> = notifications
                .into_iter()
                .map(NotificationWithTaskSummary::from)
                .collect();
            serialize_result(BulkActResult {
                count: notifications.len(),
                notifications,
            })
        }
        "create_task_from_notification" => {
            let args: CreateTaskFromNotificationArgs = parse_validated_args(arguments)?;
            let service = services.notification_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let notification = service
                .create_task_from_notification(
                    &mut transaction,
                    args.notification_id,
                    args.task_creation,
                    true,
                    user_id,
                )
                .await
                .map_err(ToolCallError::execution)?
                .ok_or_else(|| anyhow!("Notification {} was not updated", args.notification_id))
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serialize_result(CreateTaskFromNotificationResult { notification })
        }
        "sync_notifications" => {
            let args: SyncNotificationsArgs = parse_args(arguments)?;
            check_user_rate_limit(&services.user_rate_limiters.sync, user_id)
                .map_err(ToolCallError::execution)?;
            let service = services.notification_service.read().await;
            let notifications: Vec<Notification> = if let Some(source) = args.source {
                service
                    .sync_notifications_with_transaction(source, user_id, false)
                    .await
                    .map_err(ToolCallError::execution)?
            } else {
                service
                    .sync_all_notifications(user_id, false)
                    .await
                    .map_err(ToolCallError::execution)?
            };
            let notifications: Vec<NotificationWithTaskSummary> = notifications
                .into_iter()
                .map(NotificationWithTaskSummary::from)
                .collect();
            serialize_result(SyncNotificationsResult {
                count: notifications.len(),
                notifications,
            })
        }
        "list_tasks" => {
            let args: ListTasksArgs = parse_args(arguments)?;
            let service = services.task_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let page: Page<Task> = service
                .list_tasks(
                    &mut transaction,
                    args.status.unwrap_or(TaskStatus::Active),
                    args.only_synced_tasks,
                    user_id,
                )
                .await
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            if args.trigger_sync {
                // Best-effort, after commit — see IntegrationConnectionService::schedule_due_syncs.
                let mut job_storage = services.job_storage.clone();
                if let Err(error) = services
                    .integration_connection_service
                    .read()
                    .await
                    .schedule_due_syncs(user_id, &mut job_storage)
                    .await
                {
                    warn!(?error, { attr::USER_ID } = %user_id, "Failed to schedule integration syncs from MCP list_tasks; serving tasks anyway");
                }
            }
            let summary_page = page.map(TaskSummaryWithStatus::from);
            serde_json::to_value(summary_page)
                .context("Failed to serialize tasks page")
                .map_err(ToolCallError::execution)
        }
        "get_task" => {
            let args: GetTaskArgs = parse_args(arguments)?;
            let service = services.task_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let task = service
                .get_task(&mut transaction, args.task_id, user_id)
                .await
                .map_err(ToolCallError::execution)?
                .ok_or_else(|| anyhow!("Task {} was not found", args.task_id))
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serde_json::to_value(task)
                .context("Failed to serialize task")
                .map_err(ToolCallError::execution)
        }
        "search_tasks" => {
            let args: SearchTasksArgs = parse_args(arguments)?;
            let service = services.task_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let tasks: Vec<TaskSummary> = service
                .search_tasks(&mut transaction, &args.matches, None, user_id)
                .await
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serialize_result(SearchTasksResult { tasks })
        }
        "search_contexts" => {
            let args: SearchContextsArgs = parse_args(arguments)?;
            let service = services.task_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let contexts: Vec<ContextSummary> = service
                .search_contexts(
                    &mut transaction,
                    args.matches.as_deref().unwrap_or_default(),
                    args.provider_kind,
                    ContextSearchPurpose::Destination,
                    user_id,
                )
                .await
                .map_err(ToolCallError::execution)?
                .into_iter()
                .map(|result| result.summary)
                .collect();
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serialize_result(SearchContextsResult { contexts })
        }
        "search_audit_log" => {
            let args: SearchAuditLogArgs = parse_args(arguments)?;
            let filter = AuditEventFilter {
                entity_kind: args.entity_kind,
                entity_id: args.entity_id,
                actor_kinds: args.actor_kinds,
                source_kinds: args.source_kinds,
                change: args.change,
                query: args.query,
                since: args.since,
                until: args.until,
            };
            let service = &services.audit_service;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let page = service
                .fetch_audit_events(
                    &mut transaction,
                    user_id,
                    &filter,
                    args.page_token,
                    args.limit
                        .map(|limit| limit.min(MAX_AUDIT_EVENTS_PAGE_SIZE)),
                )
                .await
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serialize_result(SearchAuditLogResult {
                total: page.total,
                next_page_token: page.next_page_token,
                events: page.content,
            })
        }
        "update_task" => {
            let args: UpdateTaskArgs = parse_validated_args(arguments)?;
            let service = services.task_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let updated = service
                .patch_task(&mut transaction, args.task_id, &args.patch, user_id)
                .await
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serialize_update_status_task(updated, args.task_id)
        }
        "sync_tasks" => {
            let args: SyncTasksArgs = parse_args(arguments)?;
            check_user_rate_limit(&services.user_rate_limiters.sync, user_id)
                .map_err(ToolCallError::execution)?;
            let service = services.task_service.read().await;
            let results: Vec<TaskCreationResult> = if let Some(source) = args.source {
                service
                    .sync_tasks_with_transaction(source, user_id, false)
                    .await
                    .map_err(ToolCallError::execution)?
            } else {
                service
                    .sync_all_tasks(user_id, false)
                    .await
                    .map_err(ToolCallError::execution)?
            };
            let tasks: Vec<TaskSummaryWithStatus> = results
                .into_iter()
                .map(|r| TaskSummaryWithStatus::from(r.task))
                .collect();
            serialize_result(SyncTasksResult {
                count: tasks.len(),
                tasks,
            })
        }
        "list_contexts" => {
            let args: ListContextsArgs = parse_args(arguments)?;
            let service = services.task_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let contexts = service
                .list_contexts(&mut transaction, user_id, args.status)
                .await
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serialize_result(ListContextsResult { contexts })
        }
        "get_context" => {
            let args: ContextIdArgs = parse_args(arguments)?;
            let service = services.task_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let context = service
                .get_context_detail(&mut transaction, user_id, args.context_id)
                .await
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serialize_result(context)
        }
        "create_context" => {
            let args: CreateContextArgs = parse_args(arguments)?;
            let service = services.task_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let context = service
                .create_context(
                    &mut transaction,
                    user_id,
                    &args.name,
                    args.parent_id,
                    args.ticktick_folder,
                )
                .await
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serialize_result(context)
        }
        "add_attachment" => {
            let args: AddAttachmentArgs = parse_args(arguments)?;
            let attached_to = match (args.context_id, args.task_id) {
                (Some(context_id), None) => (AttachableKind::Context, context_id.0),
                (None, Some(task_id)) => (AttachableKind::Task, task_id.0),
                _ => {
                    return Err(ToolCallError::invalid_arguments(anyhow!(
                        "Give exactly one of context_id and task_id"
                    )));
                }
            };
            let attachment = services
                .task_service
                .read()
                .await
                .add_attachment(user_id, attached_to, args.url, args.title)
                .await
                .map_err(ToolCallError::execution)?;
            serialize_result(attachment)
        }
        "read_note" => {
            let args: ContextIdArgs = parse_args(arguments)?;
            let service = services.task_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let note = service
                .get_note(&mut transaction, user_id, args.context_id)
                .await
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serialize_result(note)
        }
        "write_note" => {
            let args: WriteNoteArgs = parse_args(arguments)?;
            let service = services.task_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let note = service
                .update_note(&mut transaction, user_id, args.context_id, &args.body)
                .await
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serialize_result(note)
        }
        "archive_context" => {
            let args: ContextIdArgs = parse_args(arguments)?;
            let service = services.task_service.read().await;
            let mut transaction = service.begin().await.map_err(ToolCallError::execution)?;
            let context = service
                .set_context_archived(&mut transaction, user_id, args.context_id, true)
                .await
                .map_err(ToolCallError::execution)?;
            transaction
                .commit()
                .await
                .map_err(ToolCallError::execution)?;
            serialize_result(context)
        }
        "activate_context" => {
            let _args: ContextIdArgs = parse_args(arguments)?;
            serialize_result(ActivateContextResult {
                activated: false,
                reason: ACTIVATE_CONTEXT_NOT_AVAILABLE.to_string(),
            })
        }
        _ => Err(ToolCallError::UnknownTool(name.to_string())),
    }
}

const ACTIVATE_CONTEXT_NOT_AVAILABLE: &str = "Activating a context opens its tabs in the Universal Inbox browser extension, which does not support it yet: nothing was done.";

fn parse_args<T>(arguments: Option<Value>) -> Result<T, ToolCallError>
where
    T: for<'de> Deserialize<'de>,
{
    serde_json::from_value(arguments.unwrap_or_else(|| json!({})))
        .context("Invalid tool arguments")
        .map_err(ToolCallError::invalid_arguments)
}

/// `parse_args`, then enforce the arguments' `Validate` rules (e.g. length
/// limits on user-supplied text).
fn parse_validated_args<T>(arguments: Option<Value>) -> Result<T, ToolCallError>
where
    T: for<'de> Deserialize<'de> + Validate,
{
    let args: T = parse_args(arguments)?;
    args.validate()
        .context("Invalid tool arguments")
        .map_err(ToolCallError::invalid_arguments)?;
    Ok(args)
}

fn notification_patch_from_action(
    action: NotificationAction,
    snoozed_until: Option<DateTime<Utc>>,
) -> Result<NotificationPatch, ToolCallError> {
    Ok(match action {
        NotificationAction::MarkRead => NotificationPatch {
            status: Some(NotificationStatus::Read),
            ..Default::default()
        },
        NotificationAction::Delete => NotificationPatch {
            status: Some(NotificationStatus::Deleted),
            ..Default::default()
        },
        NotificationAction::Unsubscribe => NotificationPatch {
            status: Some(NotificationStatus::Unsubscribed),
            ..Default::default()
        },
        NotificationAction::SnoozeUntil => NotificationPatch {
            snoozed_until: Some(
                snoozed_until
                    .ok_or_else(|| anyhow!("`snoozed_until` is required for `snooze_until`"))
                    .map_err(ToolCallError::invalid_arguments)?,
            ),
            ..Default::default()
        },
    })
}

/// What a `bulk_act_notifications` call resolves to once its arguments have
/// been understood: either a widened filter sweep sharing one patch, or one
/// patch per named notification.
enum BulkActSelection {
    Filter {
        status_filters: Vec<NotificationStatus>,
        source_filters: Vec<NotificationSourceKind>,
        patch: NotificationPatch,
    },
    List(Vec<(NotificationId, NotificationPatch)>),
}

/// Resolve the tool arguments before any transaction is opened, so a request
/// that cannot be understood costs nothing.
fn bulk_act_selection(args: BulkActNotificationsArgs) -> Result<BulkActSelection, ToolCallError> {
    match args {
        BulkActNotificationsArgs::Filter {
            statuses,
            sources,
            action: _,
            confirm_all,
        } if statuses.is_empty() && sources.is_empty() && !confirm_all => {
            // An unfiltered sweep touches the whole inbox and every connected
            // provider. It is the payload a prompt injection hidden in some
            // third-party content would ask for, so it needs an explicit,
            // deliberate opt-in rather than being the default of an empty
            // filter.
            Err(ToolCallError::InvalidArguments(anyhow!(
                "mode: filter with no statuses and no sources would act on every notification; \
                 pass confirm_all: true only if the user explicitly asked for that"
            )))
        }
        BulkActNotificationsArgs::Filter {
            statuses,
            sources,
            action,
            confirm_all: _,
        } => Ok(BulkActSelection::Filter {
            status_filters: if statuses.is_empty() {
                all_notification_statuses()
            } else {
                statuses
            },
            source_filters: if sources.is_empty() {
                all_notification_sources()
            } else {
                sources
            },
            patch: bulk_notification_patch(action),
        }),
        BulkActNotificationsArgs::List { notifications } => {
            validate_list_mode_entries(&notifications)?;
            notifications
                .into_iter()
                .map(|entry| {
                    notification_patch_from_action(entry.action, entry.snoozed_until)
                        .map(|patch| (entry.notification_id, patch))
                })
                .collect::<Result<Vec<_>, ToolCallError>>()
                .map(BulkActSelection::List)
        }
    }
}

/// The well-formedness rules `mode: list` adds: between 1 and
/// [`MAX_LIST_MODE_ENTRIES`] entries, each notification named once. The bounds
/// are also published in the input schema, but nothing validates an incoming
/// payload against it, so they are enforced here too; the duplicate rule is
/// the one a JSON schema cannot express at all.
///
/// Nothing is truncated and nothing partially applies: a rejected list never
/// reaches the service.
fn validate_list_mode_entries(entries: &[NotificationActionEntry]) -> Result<(), ToolCallError> {
    if entries.is_empty() {
        return Err(ToolCallError::invalid_arguments(anyhow!(
            "`notifications` must name at least one notification"
        )));
    }

    if entries.len() > MAX_LIST_MODE_ENTRIES {
        return Err(ToolCallError::invalid_arguments(anyhow!(
            "`notifications` is limited to {MAX_LIST_MODE_ENTRIES} entries but {} were given, \
             nothing was applied: split the batch into several calls",
            entries.len()
        )));
    }

    let mut seen = HashSet::with_capacity(entries.len());
    let mut duplicates = Vec::new();
    for entry in entries {
        if !seen.insert(entry.notification_id) && !duplicates.contains(&entry.notification_id) {
            duplicates.push(entry.notification_id);
        }
    }
    if !duplicates.is_empty() {
        return Err(ToolCallError::invalid_arguments(anyhow!(
            "Each notification must be named once but {} appears more than once",
            duplicates
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }

    Ok(())
}

fn bulk_notification_patch(action: BulkNotificationAction) -> NotificationPatch {
    match action {
        BulkNotificationAction::MarkRead => NotificationPatch {
            status: Some(NotificationStatus::Read),
            ..Default::default()
        },
        BulkNotificationAction::Delete => NotificationPatch {
            status: Some(NotificationStatus::Deleted),
            ..Default::default()
        },
        BulkNotificationAction::Unsubscribe => NotificationPatch {
            status: Some(NotificationStatus::Unsubscribed),
            ..Default::default()
        },
    }
}

fn serialize_update_status_notification(
    update_status: UpdateStatus<Box<Notification>>,
    notification_id: NotificationId,
) -> Result<Value, ToolCallError> {
    match update_status {
        UpdateStatus {
            updated: _,
            result: Some(notification),
        } => serde_json::to_value(notification)
            .context("Failed to serialize notification")
            .map_err(ToolCallError::execution),
        UpdateStatus {
            updated: _,
            result: None,
        } => Err(ToolCallError::execution(anyhow!(
            "Notification {} was not updated",
            notification_id
        ))),
    }
}

fn serialize_update_status_task(
    update_status: UpdateStatus<Box<Task>>,
    task_id: TaskId,
) -> Result<Value, ToolCallError> {
    match update_status {
        UpdateStatus {
            updated: _,
            result: Some(task),
        } => serde_json::to_value(task)
            .context("Failed to serialize task")
            .map_err(ToolCallError::execution),
        UpdateStatus {
            updated: _,
            result: None,
        } => Err(ToolCallError::execution(anyhow!(
            "Task {} was not updated",
            task_id
        ))),
    }
}

fn all_notification_statuses() -> Vec<NotificationStatus> {
    vec![
        NotificationStatus::Unread,
        NotificationStatus::Read,
        NotificationStatus::Deleted,
        NotificationStatus::Unsubscribed,
    ]
}

fn all_notification_sources() -> Vec<NotificationSourceKind> {
    vec![
        NotificationSourceKind::Github,
        NotificationSourceKind::Todoist,
        NotificationSourceKind::TickTick,
        NotificationSourceKind::Linear,
        NotificationSourceKind::GoogleMail,
        NotificationSourceKind::GoogleCalendar,
        NotificationSourceKind::GoogleDrive,
        NotificationSourceKind::Notion,
        NotificationSourceKind::Slack,
        NotificationSourceKind::API,
    ]
}

/// Result wrappers for tools whose response is a small object with named
/// fields. They are typed so each tool has a single `T` to point
/// `schema_for_output::<T>()` at, and so the executor constructs them
/// statically instead of building ad-hoc `json!` literals.
#[derive(Serialize, JsonSchema)]
pub struct BulkActResult {
    pub count: usize,
    pub notifications: Vec<NotificationWithTaskSummary>,
}

#[derive(Serialize, JsonSchema)]
pub struct CreateTaskFromNotificationResult {
    pub notification: NotificationWithTask,
}

#[derive(Serialize, JsonSchema)]
pub struct SyncNotificationsResult {
    pub count: usize,
    pub notifications: Vec<NotificationWithTaskSummary>,
}

#[derive(Serialize, JsonSchema)]
pub struct SearchTasksResult {
    pub tasks: Vec<TaskSummary>,
}

#[derive(Serialize, JsonSchema)]
pub struct SearchContextsResult {
    /// The projects a task can be created in or moved to, with their path from the root project
    pub contexts: Vec<ContextSummary>,
}

#[derive(Serialize, JsonSchema)]
pub struct ListContextsResult {
    /// The context tree as a flat list: rebuild it from each context's parent_id
    pub contexts: Vec<ContextNode>,
}

#[derive(Serialize, JsonSchema)]
pub struct ActivateContextResult {
    pub activated: bool,
    pub reason: String,
}

#[derive(Serialize, JsonSchema)]
pub struct SearchAuditLogResult {
    /// Number of events matching the filters, across all pages
    pub total: usize,
    pub next_page_token: Option<PageToken>,
    /// Newest first
    pub events: Vec<AuditEvent>,
}

#[derive(Serialize, JsonSchema)]
pub struct SyncTasksResult {
    pub count: usize,
    pub tasks: Vec<TaskSummaryWithStatus>,
}

fn serialize_result<T: Serialize>(value: T) -> Result<Value, ToolCallError> {
    serde_json::to_value(value)
        .context("Failed to serialize tool result")
        .map_err(ToolCallError::execution)
}

pub(crate) fn list_notifications_output_schema() -> Arc<JsonObject> {
    schema_for_output::<Page<NotificationWithTaskSummary>>()
}

pub(crate) fn get_notification_output_schema() -> Arc<JsonObject> {
    schema_for_output::<Notification>()
}

pub(crate) fn act_on_notification_output_schema() -> Arc<JsonObject> {
    schema_for_output::<Notification>()
}

pub(crate) fn bulk_act_notifications_output_schema() -> Arc<JsonObject> {
    schema_for_output::<BulkActResult>()
}

pub(crate) fn create_task_from_notification_output_schema() -> Arc<JsonObject> {
    schema_for_output::<CreateTaskFromNotificationResult>()
}

pub(crate) fn sync_notifications_output_schema() -> Arc<JsonObject> {
    schema_for_output::<SyncNotificationsResult>()
}

pub(crate) fn list_tasks_output_schema() -> Arc<JsonObject> {
    schema_for_output::<Page<TaskSummaryWithStatus>>()
}

pub(crate) fn get_task_output_schema() -> Arc<JsonObject> {
    schema_for_output::<Task>()
}

pub(crate) fn search_tasks_output_schema() -> Arc<JsonObject> {
    schema_for_output::<SearchTasksResult>()
}

pub(crate) fn search_contexts_output_schema() -> Arc<JsonObject> {
    schema_for_output::<SearchContextsResult>()
}

pub(crate) fn list_contexts_output_schema() -> Arc<JsonObject> {
    schema_for_output::<ListContextsResult>()
}

pub(crate) fn get_context_output_schema() -> Arc<JsonObject> {
    schema_for_output::<ContextDetail>()
}

pub(crate) fn context_output_schema() -> Arc<JsonObject> {
    schema_for_output::<Context>()
}

pub(crate) fn add_attachment_output_schema() -> Arc<JsonObject> {
    schema_for_output::<Attachment>()
}

pub(crate) fn note_output_schema() -> Arc<JsonObject> {
    schema_for_output::<Note>()
}

pub(crate) fn activate_context_output_schema() -> Arc<JsonObject> {
    schema_for_output::<ActivateContextResult>()
}

pub(crate) fn search_audit_log_output_schema() -> Arc<JsonObject> {
    schema_for_output::<SearchAuditLogResult>()
}

pub(crate) fn update_task_output_schema() -> Arc<JsonObject> {
    schema_for_output::<Task>()
}

pub(crate) fn sync_tasks_output_schema() -> Arc<JsonObject> {
    schema_for_output::<SyncTasksResult>()
}

#[cfg(test)]
mod output_schema_tests {
    use super::*;

    fn assert_object_with_keys(schema: &JsonObject, required: &[&str]) {
        assert_eq!(
            schema.get("type").and_then(|v| v.as_str()),
            Some("object"),
            "schema must declare type=object"
        );
        let actual_required: Vec<&str> = schema
            .get("required")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        for key in required {
            assert!(
                actual_required.contains(key),
                "expected required key `{key}` in schema, got {actual_required:?}"
            );
        }
    }

    #[test]
    fn list_notifications_output_schema_shape() {
        let schema = list_notifications_output_schema();
        assert_object_with_keys(&schema, &["per_page", "pages_count", "total", "content"]);
    }

    #[test]
    fn get_notification_output_schema_shape() {
        let schema = get_notification_output_schema();
        assert_object_with_keys(&schema, &["id", "title", "status", "kind", "source_item"]);
    }

    #[test]
    fn act_on_notification_output_schema_shape() {
        let schema = act_on_notification_output_schema();
        assert_object_with_keys(&schema, &["id", "status", "source_item"]);
    }

    #[test]
    fn bulk_act_notifications_output_schema_shape() {
        let schema = bulk_act_notifications_output_schema();
        assert_object_with_keys(&schema, &["count", "notifications"]);
    }

    #[test]
    fn create_task_from_notification_output_schema_shape() {
        let schema = create_task_from_notification_output_schema();
        assert_object_with_keys(&schema, &["notification"]);
    }

    #[test]
    fn sync_notifications_output_schema_shape() {
        let schema = sync_notifications_output_schema();
        assert_object_with_keys(&schema, &["count", "notifications"]);
    }

    #[test]
    fn list_tasks_output_schema_shape() {
        let schema = list_tasks_output_schema();
        assert_object_with_keys(&schema, &["per_page", "pages_count", "total", "content"]);
    }

    #[test]
    fn get_task_output_schema_shape() {
        let schema = get_task_output_schema();
        assert_object_with_keys(&schema, &["id", "title", "status", "kind", "source_item"]);
    }

    #[test]
    fn search_tasks_output_schema_shape() {
        let schema = search_tasks_output_schema();
        assert_object_with_keys(&schema, &["tasks"]);
    }

    #[test]
    fn search_contexts_output_schema_shape() {
        let schema = search_contexts_output_schema();
        assert_object_with_keys(&schema, &["contexts"]);
    }

    #[test]
    fn search_audit_log_output_schema_shape() {
        let schema = search_audit_log_output_schema();
        // `next_page_token` is optional, so not a required key
        assert_object_with_keys(&schema, &["total", "events"]);
    }

    #[test]
    fn update_task_output_schema_shape() {
        let schema = update_task_output_schema();
        assert_object_with_keys(&schema, &["id", "title", "status", "source_item"]);
    }

    #[test]
    fn sync_tasks_output_schema_shape() {
        let schema = sync_tasks_output_schema();
        assert_object_with_keys(&schema, &["count", "tasks"]);
    }

    #[test]
    fn context_tools_need_the_write_scope_unless_they_only_read() {
        for tool in ["list_contexts", "get_context", "read_note"] {
            assert_eq!(required_scope(tool), OAUTH2_SCOPE_READ, "{tool}");
        }
        for tool in [
            "create_context",
            "add_attachment",
            "write_note",
            "archive_context",
            "activate_context",
        ] {
            assert_eq!(required_scope(tool), OAUTH2_SCOPE_WRITE, "{tool}");
        }
    }

    #[test]
    fn list_contexts_output_schema_shape() {
        let schema = list_contexts_output_schema();
        assert_object_with_keys(&schema, &["contexts"]);
    }

    #[test]
    fn get_context_output_schema_shape() {
        let schema = get_context_output_schema();
        assert_object_with_keys(
            &schema,
            &[
                "id",
                "name",
                "status",
                "can_rename",
                "attachment_count",
                "active_task_count",
                "attachments",
                "tasks",
                "note",
            ],
        );
    }

    #[test]
    fn context_output_schema_shape() {
        let schema = context_output_schema();
        assert_object_with_keys(&schema, &["id", "name", "status", "note_id"]);
    }

    #[test]
    fn add_attachment_output_schema_shape() {
        let schema = add_attachment_output_schema();
        assert_object_with_keys(&schema, &["id", "attached_to", "url", "link", "position"]);
    }

    #[test]
    fn note_output_schema_shape() {
        let schema = note_output_schema();
        assert_object_with_keys(&schema, &["id", "context_id", "body", "backend"]);
    }

    #[test]
    fn activate_context_output_schema_shape() {
        let schema = activate_context_output_schema();
        assert_object_with_keys(&schema, &["activated", "reason"]);
    }

    #[test]
    #[ignore = "manual visual inspection only"]
    fn dump_context_schemas() {
        for schema in [get_context_output_schema(), list_contexts_output_schema()] {
            println!(
                "{}",
                serde_json::to_string_pretty(&*schema).expect("serialize")
            );
        }
    }

    #[test]
    #[ignore = "manual visual inspection only"]
    fn dump_notification_schema() {
        let schema = get_notification_output_schema();
        println!(
            "{}",
            serde_json::to_string_pretty(&*schema).expect("serialize")
        );
    }

    /// Sanity: the opaque-data annotation on `ThirdPartyItem` must keep the
    /// 11-variant provider union out of `Notification`'s schema.
    #[test]
    fn third_party_item_data_is_opaque() {
        let schema = get_notification_output_schema();
        let serialized = serde_json::to_string(&schema).expect("schema must serialize to JSON");
        for variant in [
            "TodoistItem",
            "TickTickItem",
            "SlackReaction",
            "SlackThread",
            "LinearIssue",
            "LinearNotification",
            "GithubNotification",
            "GoogleMailThread",
            "GoogleCalendarEvent",
            "GoogleDriveComment",
            "WebPage",
        ] {
            assert!(
                !serialized.contains(variant),
                "`{variant}` leaked into the Notification outputSchema — the opaque-`data` annotation regressed"
            );
        }
    }
}
