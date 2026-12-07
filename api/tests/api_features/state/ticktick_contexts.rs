use std::collections::HashMap;

use universal_inbox::{
    task::{Task, TaskCreationResult, TaskId, integrations::ticktick::TickTickProject},
    third_party::integrations::ticktick::{TickTickItem, TickTickProjectGroup},
};

#[derive(Default)]
pub struct TickTickContexts {
    pub folders: Vec<TickTickProjectGroup>,
    pub lists: Vec<TickTickProject>,
    pub tasks: Vec<TickTickItem>,
    pub lists_created_after_the_mirroring: Vec<TickTickProject>,
    /// `None`: TickTick lists its folders; `Some(status)`: it answers that status instead
    pub folders_failure: Option<u16>,
    pub results: Vec<TaskCreationResult>,
    pub known: HashMap<String, TaskId>,
    pub created_task: Option<Task>,
}
