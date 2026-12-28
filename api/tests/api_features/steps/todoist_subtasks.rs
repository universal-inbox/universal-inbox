use cucumber::{gherkin::Step, then, when};
use pretty_assertions::assert_eq;

use universal_inbox::{
    task::{Task, TaskId},
    third_party::integrations::todoist::TodoistItem,
    user::UserId,
};

use crate::{
    helpers::{
        rest::get_resource,
        task::{set_task_parent, todoist::sync_todoist_items_response},
    },
    steps::{
        todoist_project_contexts::{ProjectsAnswer, SyncRun, sync_with_items, table_rows},
        todoist_tasks_sync::INBOX_PROJECT_ID,
    },
    world::ApiWorld,
};

fn items_from(step: &Step) -> Vec<TodoistItem> {
    let template = sync_todoist_items_response()
        .items
        .unwrap()
        .into_iter()
        .next()
        .expect("The fixture holds no item");
    table_rows(step)
        .iter()
        .map(|row| TodoistItem {
            id: row[0].clone(),
            parent_id: row.get(1).filter(|cell| !cell.is_empty()).cloned(),
            project_id: INBOX_PROJECT_ID.to_string(),
            content: format!("Item {}", row[0]),
            ..template.clone()
        })
        .collect()
}

async fn sync_the_items(world: &mut ApiWorld, step: &Step, run: SyncRun) {
    sync_with_items(world, items_from(step), ProjectsAnswer::Listed, run).await;
    for result in &world.todoist_tasks.results {
        world
            .todoist_subtasks
            .known
            .insert(result.task.source_item.source_id.clone(), result.task.id);
    }
}

#[when("I sync the tasks of my Todoist connection, which reports these items:")]
async fn i_sync_these_items(world: &mut ApiWorld, step: &Step) {
    sync_the_items(world, step, SyncRun::Requested).await;
}

#[when("I sync the tasks of my Todoist connection again, which reports these items:")]
async fn i_sync_these_items_again(world: &mut ApiWorld, step: &Step) {
    sync_the_items(world, step, SyncRun::Forced).await;
}

#[then(expr = "the Todoist sync brought back {int} task(s)")]
fn the_sync_brought_back(world: &mut ApiWorld, count: usize) {
    assert_eq!(world.todoist_tasks.results.len(), count);
}

fn known_task(world: &ApiWorld, source_id: &str) -> TaskId {
    *world
        .todoist_subtasks
        .known
        .get(source_id)
        .unwrap_or_else(|| panic!("No task was synced from the Todoist item {source_id:?}"))
}

async fn write_the_parent(world: &mut ApiWorld, user_id: UserId, child: &str, parent: &str) {
    let task_id = known_task(world, child);
    let parent_id = known_task(world, parent);
    let app = world.app.get().await;
    set_task_parent(app, user_id, task_id, Some(parent_id)).await;
}

#[when(expr = "the task of {string} is put under the task of {string} on my behalf")]
async fn the_parent_is_written_for_me(world: &mut ApiWorld, child: String, parent: String) {
    let user_id = world.user().id;
    write_the_parent(world, user_id, &child, &parent).await;
}

#[when(
    expr = "the task of {string} is put under the task of {string} on behalf of that other user"
)]
async fn the_parent_is_written_for_the_other_user(
    world: &mut ApiWorld,
    child: String,
    parent: String,
) {
    let user_id = world.other_session.as_ref().expect("No other user").user.id;
    write_the_parent(world, user_id, &child, &parent).await;
}

fn expected_parent(world: &ApiWorld, row: &[String]) -> Option<TaskId> {
    row.get(1)
        .filter(|cell| !cell.is_empty())
        .map(|parent| known_task(world, parent))
}

#[then("the Todoist tasks are stored nested as follows:")]
async fn the_tasks_are_stored_nested(world: &mut ApiWorld, step: &Step) {
    for row in table_rows(step) {
        let expected = expected_parent(world, &row);
        let task_id = known_task(world, &row[0]);
        let client = world.client();
        let app = world.app.get().await;
        let stored = get_resource::<Task>(&client, &app.api_address, "tasks", task_id.into()).await;
        assert_eq!(stored.parent_id, expected, "stored parent of {}", row[0]);
    }
}

#[then("the Todoist sync returned the tasks nested as follows:")]
fn the_sync_returned_the_tasks_nested(world: &mut ApiWorld, step: &Step) {
    for row in table_rows(step) {
        let expected = expected_parent(world, &row);
        let task_id = known_task(world, &row[0]);
        let returned = world
            .todoist_tasks
            .results
            .iter()
            .find(|result| result.task.id == task_id)
            .unwrap_or_else(|| panic!("The sync did not return the task of {}", row[0]));
        assert_eq!(
            returned.task.parent_id, expected,
            "returned parent of {}",
            row[0]
        );
    }
}
