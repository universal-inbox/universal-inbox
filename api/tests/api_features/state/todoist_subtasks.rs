use std::collections::HashMap;

use universal_inbox::task::TaskId;

#[derive(Default)]
pub struct TodoistSubtasks {
    pub known: HashMap<String, TaskId>,
}
