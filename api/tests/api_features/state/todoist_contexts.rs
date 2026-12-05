use uuid::Uuid;

use universal_inbox::{
    context::{Context, ContextSummary, Note},
    integration_connection::{IntegrationConnectionId, config::IntegrationConnectionConfig},
    task::{Task, integrations::todoist::TodoistProject},
};
use universal_inbox_api::repository::task::TaskContextBackfill;

#[derive(Default)]
pub struct TodoistContexts {
    pub projects: Vec<TodoistProject>,
    pub remembered: Vec<(Context, Note)>,
    pub remembered_tasks: Vec<(Uuid, String, Option<Uuid>)>,
    pub remembered_task_events: i64,
    pub remembered_task: Option<Task>,
    pub backfill: Option<TaskContextBackfill>,
    pub task_update_was_stored: bool,
    pub created: Option<Context>,
    pub found: Vec<ContextSummary>,
    pub configs: Vec<(IntegrationConnectionId, IntegrationConnectionConfig)>,
}
