use uuid::Uuid;

use universal_inbox::{
    context::{Context, Note},
    task::integrations::todoist::TodoistProject,
};
use universal_inbox_api::repository::task::TaskContextBackfill;

#[derive(Default)]
pub struct TodoistContexts {
    pub projects: Vec<TodoistProject>,
    pub remembered: Vec<(Context, Note)>,
    pub remembered_tasks: Vec<(Uuid, String, Option<Uuid>)>,
    pub remembered_task_events: i64,
    pub backfill: Option<TaskContextBackfill>,
    pub task_update_was_stored: bool,
}
