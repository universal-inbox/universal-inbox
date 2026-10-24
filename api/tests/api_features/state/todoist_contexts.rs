use universal_inbox::{
    context::{Context, Note},
    task::integrations::todoist::TodoistProject,
};

#[derive(Default)]
pub struct TodoistContexts {
    pub projects: Vec<TodoistProject>,
    pub remembered: Vec<(Context, Note)>,
}
