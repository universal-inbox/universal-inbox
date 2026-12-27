use cucumber::{gherkin::Step, given, then, when};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{body_json, body_partial_json, header, method, path},
};

use universal_inbox::{
    context::ContextSummary,
    integration_connection::{
        config::IntegrationConnectionConfig,
        integrations::linear::{LinearConfig, LinearSyncTaskConfig},
        provider::IntegrationProviderKind,
    },
    task::{
        ProjectReference, ProjectSummary, Task, TaskCreation, TaskDestination, TaskId,
        TaskPriority, TaskSyncSourceKind, integrations::ticktick::TickTickProject,
    },
    third_party::{
        integrations::ticktick::{TickTickItem, TickTickProjectGroup},
        item::ThirdPartyItemData,
    },
};
use universal_inbox_api::universal_inbox::audit::actor_context::with_system_actor;

use crate::{
    common::settings,
    helpers::{
        context::contexts_with_notes,
        integration_connection::{create_and_mock_integration_connection, linear_oauth_credential},
        notification::create_task_from_notification_response,
        rest::get_resource,
        task::{
            linear::create_linear_task_with_ticktick_sink,
            ticktick::{
                mock_ticktick_inbox_data_service, mock_ticktick_list_projects_service,
                mock_ticktick_list_tasks_service, ticktick_item,
            },
        },
    },
    steps::{
        context_ownership::post_context,
        linear_tasks_sync::the_issue,
        todoist_project_contexts::{context_named, table_rows},
    },
    world::{ApiWorld, Response},
};

const INBOX_PROJECT_ID: &str = "inbox1111";

fn list(id: &str, name: &str, group_id: Option<&str>) -> TickTickProject {
    TickTickProject {
        id: id.to_string(),
        name: name.to_string(),
        color: None,
        group_id: group_id.map(str::to_string),
        sort_order: None,
        view_mode: None,
        closed: None,
    }
}

fn item(id: &str, project_id: &str, parent: Option<&str>) -> TickTickItem {
    TickTickItem {
        id: id.to_string(),
        project_id: project_id.to_string(),
        title: format!("Task {id}"),
        parent_id: parent.map(str::to_string),
        ..*ticktick_item()
    }
}

fn non_empty(row: &[String], index: usize) -> Option<&str> {
    row.get(index)
        .map(String::as_str)
        .filter(|cell| !cell.is_empty())
}

fn folders_from(step: &Step) -> Vec<TickTickProjectGroup> {
    table_rows(step)
        .iter()
        .map(|row| TickTickProjectGroup {
            id: row[0].clone(),
            name: row[1].clone(),
        })
        .collect()
}

fn lists_from(step: &Step) -> Vec<TickTickProject> {
    table_rows(step)
        .iter()
        .map(|row| list(&row[0], &row[1], non_empty(row, 2)))
        .collect()
}

fn tasks_from(step: &Step) -> Vec<TickTickItem> {
    table_rows(step)
        .iter()
        .map(|row| item(&row[0], &row[1], non_empty(row, 2)))
        .collect()
}

#[given("TickTick has these folders:")]
#[when("TickTick now has these folders:")]
fn ticktick_has_these_folders(world: &mut ApiWorld, step: &Step) {
    world.ticktick_contexts.folders = folders_from(step);
}

#[given("TickTick has these lists:")]
#[when("TickTick now has these lists:")]
fn ticktick_has_these_lists(world: &mut ApiWorld, step: &Step) {
    world.ticktick_contexts.lists = lists_from(step);
}

#[given("TickTick has these tasks:")]
fn ticktick_has_these_tasks(world: &mut ApiWorld, step: &Step) {
    world.ticktick_contexts.tasks.extend(tasks_from(step));
}

#[when("TickTick now has these tasks:")]
fn ticktick_now_has_these_tasks(world: &mut ApiWorld, step: &Step) {
    world.ticktick_contexts.tasks = tasks_from(step);
}

#[when(
    expr = "TickTick creates the list {string} as {string} once its lists are mirrored, with the task {string}"
)]
fn ticktick_creates_a_list_after_the_mirroring(
    world: &mut ApiWorld,
    name: String,
    list_id: String,
    task_id: String,
) {
    world.ticktick_contexts.lists_created_after_the_mirroring = vec![list(&list_id, &name, None)];
    world.ticktick_contexts.tasks = vec![item(&task_id, &list_id, None)];
}

#[given(expr = "TickTick fails to list its folders, with the status {int}")]
#[when(expr = "TickTick now fails to list its folders, with the status {int}")]
fn ticktick_fails_to_list_its_folders(world: &mut ApiWorld, status: u16) {
    world.ticktick_contexts.folders_failure = Some(status);
}

async fn serve_ticktick(world: &mut ApiWorld) {
    let state = &world.ticktick_contexts;
    let late_lists = state.lists_created_after_the_mirroring.clone();
    let (lists, folders, tasks, failure) = (
        state.lists.clone(),
        state.folders.clone(),
        state.tasks.clone(),
        state.folders_failure,
    );
    let app = world.app.get().await;
    let server = &app.ticktick_mock_server;
    server.reset().await;
    let all_lists = [lists.clone(), late_lists.clone()].concat();
    if !late_lists.is_empty() {
        Mock::given(method("GET"))
            .and(path("/project"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&lists))
            .up_to_n_times(1)
            .expect(1)
            .mount(server)
            .await;
    }
    mock_ticktick_list_projects_service(server, &all_lists).await;
    let answer = match failure {
        Some(status) => ResponseTemplate::new(status),
        None => ResponseTemplate::new(200).set_body_json(&folders),
    };
    Mock::given(method("GET"))
        .and(path("/project/group"))
        .respond_with(answer)
        .mount(server)
        .await;
    let of_project = |project_id: &str| -> Vec<TickTickItem> {
        tasks
            .iter()
            .filter(|task| task.project_id == project_id)
            .cloned()
            .collect()
    };
    mock_ticktick_inbox_data_service(server, &of_project(INBOX_PROJECT_ID)).await;
    for list in &all_lists {
        mock_ticktick_list_tasks_service(server, &list.id, &of_project(&list.id)).await;
    }
}

#[given("I sync my TickTick tasks, whatever the time since the last sync")]
#[when("I sync my TickTick tasks, whatever the time since the last sync")]
async fn i_force_a_ticktick_sync(world: &mut ApiWorld) {
    serve_ticktick(world).await;
    let user_id = world.user().id;
    let app = world.app.get().await;
    let results = app
        .task_service
        .read()
        .await
        .sync_tasks_with_transaction(TaskSyncSourceKind::TickTick, user_id, true)
        .await
        .unwrap();
    for result in &results {
        world
            .ticktick_contexts
            .known
            .insert(result.task.source_item.source_id.clone(), result.task.id);
    }
    world.ticktick_contexts.results = results;
}

#[given("I synced the TickTick folders and lists as contexts")]
#[when("I sync the TickTick folders and lists as contexts")]
async fn i_sync_the_ticktick_contexts(world: &mut ApiWorld) {
    serve_ticktick(world).await;
    let user_id = world.user().id;
    let app = world.app.get().await;
    let task_service = app.task_service.read().await;
    with_system_actor(
        "SyncTasks",
        Some(IntegrationProviderKind::TickTick),
        task_service.sync_project_contexts(user_id, IntegrationProviderKind::TickTick),
    )
    .await
    .unwrap();
}

async fn read_task(world: &mut ApiWorld, task_id: TaskId) -> Task {
    let client = world.client();
    let app = world.app.get().await;
    *get_resource::<Task>(&client, &app.api_address, "tasks", task_id.into()).await
}

fn known_task(world: &ApiWorld, source_id: &str) -> TaskId {
    *world
        .ticktick_contexts
        .known
        .get(source_id)
        .unwrap_or_else(|| panic!("No task was synced from the TickTick item {source_id:?}"))
}

#[then(expr = "the task of the TickTick item {string} is in the context {string}")]
async fn the_task_is_in_the_context(world: &mut ApiWorld, source_id: String, name: String) {
    let context = context_named(world, &name).await;
    let task = read_task(world, known_task(world, &source_id)).await;
    assert_eq!(task.context_id, context.id);
}

#[derive(Clone, Copy)]
enum NestedAs {
    Stored,
    StoredAndReturned,
}

async fn check_the_nesting(world: &mut ApiWorld, step: &Step, checked: NestedAs) {
    for row in table_rows(step) {
        let expected = non_empty(&row, 1).map(|parent| known_task(world, parent));
        let task_id = known_task(world, &row[0]);
        assert_eq!(
            read_task(world, task_id).await.parent_id,
            expected,
            "stored parent of {}",
            row[0]
        );
        if matches!(checked, NestedAs::StoredAndReturned) {
            let returned = world
                .ticktick_contexts
                .results
                .iter()
                .find(|result| result.task.id == task_id)
                .map(|result| result.task.parent_id);
            if let Some(returned) = returned {
                assert_eq!(returned, expected, "returned parent of {}", row[0]);
            }
        }
    }
}

#[then("the TickTick tasks are nested as follows, as stored:")]
async fn the_tasks_are_nested_as_stored(world: &mut ApiWorld, step: &Step) {
    check_the_nesting(world, step, NestedAs::Stored).await;
}

#[then("the TickTick tasks are nested as follows, as stored and as the sync returned them:")]
async fn the_tasks_are_nested_and_returned(world: &mut ApiWorld, step: &Step) {
    check_the_nesting(world, step, NestedAs::StoredAndReturned).await;
}

#[then(expr = "the sync brought back {int} task(s)")]
fn the_sync_brought_back(world: &mut ApiWorld, count: usize) {
    assert_eq!(world.ticktick_contexts.results.len(), count);
}

#[then(expr = "the task of the TickTick item {string} is {task_state}")]
async fn the_task_is(
    world: &mut ApiWorld,
    source_id: String,
    state: crate::steps::todoist_task_changes::TaskState,
) {
    let task = read_task(world, known_task(world, &source_id)).await;
    assert_eq!(task.status, state.0);
}

#[then("none of my contexts is a TickTick folder")]
async fn none_is_a_folder(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    assert!(
        !contexts_with_notes(app, user_id)
            .await
            .iter()
            .any(|(context, _)| context.is_ticktick_folder())
    );
}

#[when(expr = "I search my {word} contexts for {string}")]
async fn i_search_contexts_of_a_provider(world: &mut ApiWorld, provider: String, matches: String) {
    let client = world.client();
    let app = world.app.get().await;
    world.todoist_contexts.found = client
        .get(format!(
            "{}contexts/search?matches={matches}&provider_kind={provider}",
            app.api_address
        ))
        .send()
        .await
        .unwrap()
        .json::<Vec<ContextSummary>>()
        .await
        .unwrap();
}

#[given(expr = "TickTick creates the list {string} in the folder {string} as {string}, once")]
async fn ticktick_creates_a_list(
    world: &mut ApiWorld,
    name: String,
    folder_id: String,
    new_id: String,
) {
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/project"))
        .and(body_partial_json(
            json!({ "name": name, "groupId": folder_id }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(list(
            &new_id,
            &name,
            Some(&folder_id),
        )))
        .expect(1)
        .mount(&app.ticktick_mock_server)
        .await;
}

#[given(
    expr = "TickTick lists the list {string} as {string} in the folder {string} from now on, and creates it when asked"
)]
async fn ticktick_lists_the_new_list_from_now_on(
    world: &mut ApiWorld,
    name: String,
    new_id: String,
    folder_id: String,
) {
    let mut lists = world.ticktick_contexts.lists.clone();
    let created = list(&new_id, &name, Some(&folder_id));
    lists.push(created.clone());
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/project"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&created))
        .mount(&app.ticktick_mock_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/project"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&lists))
        .with_priority(1)
        .mount(&app.ticktick_mock_server)
        .await;
}

#[given(expr = "TickTick answers the creation of a list with the status {int}, once")]
async fn ticktick_answers_the_list_creation(world: &mut ApiWorld, status: u16) {
    let answer = if status == 500 {
        ResponseTemplate::new(500).set_body_json(json!({ "errorCode": "unknown_exception" }))
    } else {
        ResponseTemplate::new(status)
    };
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/project"))
        .respond_with(answer)
        .expect(1)
        .mount(&app.ticktick_mock_server)
        .await;
}

#[given("TickTick is never asked to create a list")]
async fn ticktick_is_never_asked_to_create_a_list(world: &mut ApiWorld) {
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/project"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&app.ticktick_mock_server)
        .await;
}

#[given(expr = "TickTick creates the folder {string} as {string}, once")]
async fn ticktick_creates_a_folder(world: &mut ApiWorld, name: String, new_id: String) {
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/project/group"))
        .and(header("authorization", "Bearer ticktick_test_access_token"))
        .and(body_json(json!({ "name": name })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(TickTickProjectGroup { id: new_id, name }),
        )
        .expect(1)
        .mount(&app.ticktick_mock_server)
        .await;
}

#[given(expr = "TickTick answers the creation of a folder with the status {int}, once")]
async fn ticktick_answers_the_folder_creation(world: &mut ApiWorld, status: u16) {
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/project/group"))
        .respond_with(ResponseTemplate::new(status))
        .expect(1)
        .mount(&app.ticktick_mock_server)
        .await;
}

#[given("TickTick is never asked to create a folder")]
async fn ticktick_is_never_asked_to_create_a_folder(world: &mut ApiWorld) {
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/project/group"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&app.ticktick_mock_server)
        .await;
}

#[when(expr = "I create the TickTick folder {string}")]
async fn i_create_a_ticktick_folder(world: &mut ApiWorld, name: String) {
    post_context(world, json!({ "name": name, "ticktick_folder": true })).await;
}

#[when(expr = "I create the TickTick folder {string} under my context {string}")]
async fn i_create_a_ticktick_folder_under(world: &mut ApiWorld, name: String, parent: String) {
    let parent = context_named(world, &parent).await;
    post_context(
        world,
        json!({ "name": name, "parent_id": parent.id, "ticktick_folder": true }),
    )
    .await;
}

#[then(
    expr = "the context I created is named {string}, at the root, stored, and bound to the TickTick folder {string}"
)]
async fn the_created_context_is_a_root_folder(
    world: &mut ApiWorld,
    name: String,
    folder_id: String,
) {
    let created = world.todoist_contexts.created.clone().unwrap();
    let binding = created.binding.clone().unwrap();
    assert_eq!(
        (
            created.name.as_str(),
            created.parent_id,
            binding.provider,
            binding.source_id.0.as_str(),
            binding.mirrored
        ),
        (
            name.as_str(),
            None,
            IntegrationProviderKind::TickTick,
            format!("group:{folder_id}").as_str(),
            true
        )
    );
    let stored = context_named(world, &name).await;
    assert_eq!(stored.id, created.id);
    assert_eq!(stored.binding, created.binding);
}

#[given("TickTick is never asked to create a task")]
async fn ticktick_is_never_asked_to_create_a_task(world: &mut ApiWorld) {
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/task"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&app.ticktick_mock_server)
        .await;
}

#[then(
    expr = "the context I created is named {string}, under {string}, and bound to the TickTick list {string}"
)]
async fn the_created_context_is_a_list(
    world: &mut ApiWorld,
    name: String,
    parent: String,
    list_id: String,
) {
    let parent = context_named(world, &parent).await;
    let created = world.todoist_contexts.created.clone().unwrap();
    assert_eq!(created.name, name);
    assert_eq!(created.parent_id, Some(parent.id));
    let binding = created.binding.unwrap();
    assert_eq!(binding.provider, IntegrationProviderKind::TickTick);
    assert_eq!(binding.source_id.0, list_id);
    assert!(binding.mirrored);
}

#[given(
    expr = "I am connected to Linear, syncing its tasks into the TickTick list {string} of the id {string}"
)]
async fn connected_to_linear_into_a_ticktick_list(
    world: &mut ApiWorld,
    name: String,
    list_id: String,
) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let connection = create_and_mock_integration_connection(
        app,
        user_id,
        IntegrationConnectionConfig::Linear(LinearConfig {
            sync_notifications_enabled: true,
            sync_task_config: LinearSyncTaskConfig {
                enabled: true,
                target_project: Some(ProjectReference::Project(ProjectSummary {
                    name,
                    source_id: list_id.as_str().into(),
                })),
                task_manager_provider_kind: Some(IntegrationProviderKind::TickTick),
                ..Default::default()
            },
        }),
        &settings(),
        linear_oauth_credential(),
        None,
        None,
    )
    .await;
    world.integrations.linear_connection = Some(connection);
}

#[given(
    expr = "I already have the task of that issue, synced to TickTick as the item {string} of the list {string} named {string}"
)]
async fn i_have_a_task_synced_to_ticktick(
    world: &mut ApiWorld,
    sink_id: String,
    list_id: String,
    list_name: String,
) {
    let user_id = world.user().id;
    let linear_id = world.integrations.linear_connection.as_ref().unwrap().id;
    let ticktick_id = world.integrations.ticktick_connection.as_ref().unwrap().id;
    let app = world.app.get().await;
    let task = create_linear_task_with_ticktick_sink(
        app,
        &the_issue(),
        ProjectSummary {
            name: list_name,
            source_id: list_id.as_str().into(),
        },
        user_id,
        linear_id,
        ticktick_id,
        sink_id,
        list_id,
    )
    .await;
    let ThirdPartyItemData::TickTickItem(sink_item) = task.sink_item.as_ref().unwrap().data.clone()
    else {
        panic!("Expected the sink item to be a TickTick item");
    };
    world.ticktick_contexts.tasks.push(*sink_item);
    world.linear_tasks.task = Some(task);
}

#[then(
    expr = "the task of the TickTick item {string} is nested under the task of that Linear issue"
)]
async fn the_task_is_under_the_linear_task(world: &mut ApiWorld, source_id: String) {
    let linear_task_id = world.linear_tasks.task.as_ref().unwrap().id;
    let task_id = known_task(world, &source_id);
    assert_eq!(
        read_task(world, task_id).await.parent_id,
        Some(linear_task_id)
    );
    let returned = world
        .ticktick_contexts
        .results
        .iter()
        .find(|result| result.task.id == task_id)
        .unwrap()
        .task
        .parent_id;
    assert_eq!(returned, Some(linear_task_id));
}

fn title_creation(destination: Option<TaskDestination>, parent_id: Option<TaskId>) -> TaskCreation {
    TaskCreation {
        title: "Pack".to_string(),
        body: None,
        destination,
        due_at: None,
        priority: TaskPriority::P4,
        task_provider_kind: Some(IntegrationProviderKind::TickTick),
        time_config: None,
        parent_id,
    }
}

async fn create_from_the_notification(world: &mut ApiWorld, creation: TaskCreation) {
    let notification_id = world.integrations.github_notification.as_ref().unwrap().id;
    let client = world.client();
    let app = world.app.get().await;
    let response = create_task_from_notification_response(
        &client,
        &app.api_address,
        notification_id,
        Some(creation),
    )
    .await;
    let response = Response::read(response).await;
    if response.status == reqwest::StatusCode::OK {
        let body: Value = response.json();
        world.ticktick_contexts.created_task =
            Some(serde_json::from_value(body["task"].clone()).unwrap());
    }
    world.http.record(response);
}

#[given(
    expr = "TickTick creates the item {string} in the list {string}, once, as the task titled \"Pack\""
)]
async fn ticktick_creates_the_item(world: &mut ApiWorld, item_id: String, list_id: String) {
    let created = item(&item_id, &list_id, None);
    mock_task_creation(
        world,
        json!({ "title": "Pack", "projectId": list_id }),
        created,
    )
    .await;
}

#[given(
    expr = "TickTick creates the item {string} in the list {string}, under the item {string}, once, as the task titled \"Pack\""
)]
async fn ticktick_creates_the_nested_item(
    world: &mut ApiWorld,
    item_id: String,
    list_id: String,
    parent_id: String,
) {
    let created = item(&item_id, &list_id, Some(&parent_id));
    mock_task_creation(
        world,
        json!({ "title": "Pack", "projectId": list_id, "parentId": parent_id }),
        created,
    )
    .await;
}

async fn mock_task_creation(world: &mut ApiWorld, expected: Value, created: TickTickItem) {
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/task"))
        .and(body_partial_json(expected))
        .respond_with(ResponseTemplate::new(200).set_body_json(&created))
        .expect(1)
        .mount(&app.ticktick_mock_server)
        .await;
}

#[when(expr = "I create the task \"Pack\" from that notification, in my context {string}")]
async fn i_create_a_task_in_a_context(world: &mut ApiWorld, name: String) {
    let context = context_named(world, &name).await;
    create_from_the_notification(
        world,
        title_creation(Some(TaskDestination::Context(context.id)), None),
    )
    .await;
}

#[when(
    expr = "I create the task \"Pack\" from that notification, under the task of the TickTick item {string}"
)]
async fn i_create_a_task_under_a_task(world: &mut ApiWorld, parent_source_id: String) {
    let parent_id = known_task(world, &parent_source_id);
    create_from_the_notification(world, title_creation(None, Some(parent_id))).await;
}

#[then(expr = "the task I created is in the context {string}")]
async fn the_created_task_is_in_the_context(world: &mut ApiWorld, name: String) {
    let context = context_named(world, &name).await;
    let task = world.ticktick_contexts.created_task.clone().unwrap();
    assert_eq!(task.context_id, context.id);
}

#[then(
    expr = "the task I created is nested under the task of the TickTick item {string}, in its context, and its link names the item {string}"
)]
async fn the_created_task_is_nested(
    world: &mut ApiWorld,
    parent_source_id: String,
    item_id: String,
) {
    let parent_id = known_task(world, &parent_source_id);
    let parent = read_task(world, parent_id).await;
    let task = world.ticktick_contexts.created_task.clone().unwrap();
    assert_eq!(task.parent_id, Some(parent_id));
    let read_back = read_task(world, task.id).await;
    assert_eq!(read_back.parent_id, Some(parent_id));
    assert_eq!(read_back.context_id, parent.context_id);
    use universal_inbox::HasHtmlUrl;
    assert!(read_back.get_html_url().as_str().contains(&item_id));
}
