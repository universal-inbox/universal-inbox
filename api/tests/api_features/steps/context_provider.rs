use chrono::Utc;
use cucumber::{given, then, when};
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::{
    Mock, Request, ResponseTemplate,
    matchers::{body_partial_json, method, path, path_regex},
};

use universal_inbox::{
    context::ContextId,
    integration_connection::{
        IntegrationConnectionPausedReason, IntegrationConnectionStatus,
        provider::IntegrationProviderKind,
    },
    task::{
        DefaultProject, ProjectId, ProjectSummary, TaskDestination, TaskId, TaskProject,
        integrations::ticktick::TickTickProject, service::TaskPatch,
    },
    user::UserPreferences,
};

use universal_inbox_api::{
    integrations::todoist::TodoistCommandStatus,
    repository::integration_connection::IntegrationConnectionRepository,
    universal_inbox::{UniversalInboxError, task::destination},
};

use crate::{
    helpers::{
        context::create_context, rest::patch_resource_response,
        task::todoist::sync_todoist_items_response,
    },
    steps::{
        context_ownership::status_response,
        task_contexts::task_of_the_item,
        todoist_project_contexts::{ProjectsAnswer, SyncRun, context_named, sync_with_items},
    },
    world::{ApiWorld, Response},
};

#[when(
    expr = "I sync the tasks of my Todoist connection, which reports the item {string} in the project {string}"
)]
async fn i_sync_one_todoist_item(world: &mut ApiWorld, item_id: String, project_id: String) {
    sync_one_todoist_item(world, item_id, project_id, SyncRun::Requested).await;
}

#[when(
    expr = "I sync the tasks of my Todoist connection again, which reports the item {string} in the project {string}"
)]
async fn i_sync_one_todoist_item_again(world: &mut ApiWorld, item_id: String, project_id: String) {
    sync_one_todoist_item(world, item_id, project_id, SyncRun::Forced).await;
}

async fn sync_one_todoist_item(
    world: &mut ApiWorld,
    item_id: String,
    project_id: String,
    run: SyncRun,
) {
    let mut item = sync_todoist_items_response()
        .items
        .unwrap()
        .into_iter()
        .find(|item| item.id == item_id)
        .expect("Todoist does not report that item");
    item.project_id = project_id;
    sync_with_items(world, vec![item], ProjectsAnswer::Listed, run).await;
}

async fn read_context_provider(world: &mut ApiWorld) -> Option<IntegrationProviderKind> {
    let client = world.client();
    let app = world.app.get().await;
    let response = client
        .get(format!("{}users/me/preferences", app.api_address))
        .send()
        .await
        .expect("Failed to read the preferences");
    let preferences: UserPreferences = response.json().await.unwrap();
    preferences.context_provider_kind
}

#[given(expr = "I set my context provider to {word}")]
#[when(expr = "I set my context provider to {word}")]
async fn i_set_my_context_provider(world: &mut ApiWorld, provider: String) {
    let client = world.client();
    let app = world.app.get().await;
    let response = client
        .patch(format!("{}users/me/preferences", app.api_address))
        .json(&json!({ "context_provider_kind": provider }))
        .send()
        .await
        .expect("Failed to patch the preferences");
    world.http.record(Response::read(response).await);
}

#[then(expr = "my context provider is {word}")]
async fn my_context_provider_is(world: &mut ApiWorld, provider: String) {
    assert_eq!(
        read_context_provider(world)
            .await
            .map(|kind| kind.to_string()),
        Some(provider)
    );
}

#[then("I have no context provider set")]
async fn i_have_no_context_provider(world: &mut ApiWorld) {
    assert_eq!(read_context_provider(world).await, None);
}

async fn set_connection_status(
    world: &mut ApiWorld,
    provider: IntegrationProviderKind,
    status: IntegrationConnectionStatus,
) {
    let connection = match provider {
        IntegrationProviderKind::Todoist => world.integrations.todoist_connection.as_ref(),
        _ => world.integrations.ticktick_connection.as_ref(),
    }
    .unwrap();
    let (id, user_id) = (connection.id, connection.user_id);
    let app = world.app.get().await;
    let mut transaction = app.repository.begin().await.unwrap();
    app.repository
        .update_integration_connection_status(&mut transaction, id, status, None, None, user_id)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

#[when("my TickTick connection is disconnected")]
async fn my_ticktick_connection_is_disconnected(world: &mut ApiWorld) {
    set_connection_status(
        world,
        IntegrationProviderKind::TickTick,
        IntegrationConnectionStatus::Created,
    )
    .await;
}

#[when("my TickTick connection is connected again")]
async fn my_ticktick_connection_is_connected_again(world: &mut ApiWorld) {
    set_connection_status(
        world,
        IntegrationProviderKind::TickTick,
        IntegrationConnectionStatus::Validated,
    )
    .await;
}

#[when("my Todoist connection is failing")]
async fn my_todoist_connection_is_failing(world: &mut ApiWorld) {
    set_connection_status(
        world,
        IntegrationProviderKind::Todoist,
        IntegrationConnectionStatus::Failing,
    )
    .await;
}

#[given("my TickTick connection is paused")]
async fn my_ticktick_connection_is_paused(world: &mut ApiWorld) {
    let id = world.integrations.ticktick_connection.as_ref().unwrap().id;
    let app = world.app.get().await;
    let mut transaction = app.repository.begin().await.unwrap();
    app.repository
        .pause_integration_connection(
            &mut transaction,
            id,
            Utc::now(),
            IntegrationConnectionPausedReason::Inactivity,
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

#[given("TickTick is never asked to update a task")]
async fn ticktick_is_never_asked_to_update_a_task(world: &mut ApiWorld) {
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path_regex("^/task/.+"))
        .respond_with(ResponseTemplate::new(500))
        .with_priority(1)
        .expect(0)
        .mount(&app.ticktick_mock_server)
        .await;
}

#[given(expr = "TickTick creates the list {string} at the root as {string}, once")]
async fn ticktick_creates_a_root_list(world: &mut ApiWorld, name: String, new_id: String) {
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/project"))
        .and(body_partial_json(json!({ "name": name })))
        .and(|request: &Request| {
            !serde_json::from_slice::<serde_json::Value>(&request.body)
                .is_ok_and(|body| body.get("groupId").is_some())
        })
        .respond_with(ResponseTemplate::new(200).set_body_json(TickTickProject {
            id: new_id,
            name,
            color: None,
            group_id: None,
            sort_order: None,
            view_mode: None,
            closed: None,
        }))
        .expect(1)
        .mount(&app.ticktick_mock_server)
        .await;
}

#[given(expr = "Todoist creates the project {string} at the root as {string}, once")]
async fn todoist_creates_a_root_project(world: &mut ApiWorld, name: String, new_id: String) {
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/sync"))
        .and(body_partial_json(json!({
            "commands": [{ "type": "project_add", "args": { "name": name } }]
        })))
        .and(|request: &Request| {
            serde_json::from_slice::<serde_json::Value>(&request.body)
                .is_ok_and(|body| body["commands"][0]["args"].get("parent_id").is_none())
        })
        .respond_with(status_response(
            TodoistCommandStatus::Ok("ok".to_string()),
            Some(&new_id),
        ))
        .with_priority(1)
        .expect(1)
        .mount(&app.todoist_mock_server)
        .await;
}

async fn move_task(world: &mut ApiWorld, task_id: TaskId, context_id: ContextId) {
    let client = world.client();
    let app = world.app.get().await;
    let patch = TaskPatch {
        destination: Some(TaskDestination::Context(context_id)),
        ..Default::default()
    };
    let response =
        patch_resource_response(&client, &app.api_address, "tasks", task_id.into(), &patch).await;
    world.http.record(Response::read(response).await);
}

#[when(expr = "I move the task of the TickTick item {string} to my context {string}")]
async fn i_move_the_ticktick_task_to_a_context(
    world: &mut ApiWorld,
    source_id: String,
    name: String,
) {
    let task_id = world.ticktick_contexts.known[&source_id];
    let context = context_named(world, &name).await;
    move_task(world, task_id, context.id).await;
}

#[when(expr = "I move the task of the TickTick item {string} to a context of that other user")]
async fn i_move_the_ticktick_task_to_a_context_of_another_user(
    world: &mut ApiWorld,
    source_id: String,
) {
    let task_id = world.ticktick_contexts.known[&source_id];
    let other_user_id = world.other_session.as_ref().unwrap().user.id;
    let app = world.app.get().await;
    let context = create_context(app, other_user_id, "Hers", None, None).await;
    move_task(world, task_id, context.id).await;
}

#[when(expr = "I move the task of the Todoist item {string} to my context {string}")]
async fn i_move_the_todoist_task_to_a_context(
    world: &mut ApiWorld,
    source_id: String,
    name: String,
) {
    let task_id = task_of_the_item(world, &source_id).await.id;
    let context = context_named(world, &name).await;
    move_task(world, task_id, context.id).await;
}

#[then(expr = "the task of the Todoist item {string} is in the context {string}")]
async fn the_todoist_task_is_in_the_context(world: &mut ApiWorld, source_id: String, name: String) {
    let context = context_named(world, &name).await;
    let task = task_of_the_item(world, &source_id).await;
    assert_eq!(task.context_id, context.id);
}

#[then(
    expr = "a Linear or Slack task for the TickTick list {string} starts in the context {string}"
)]
async fn a_task_for_a_ticktick_list_starts_in_the_context(
    world: &mut ApiWorld,
    list_id: String,
    name: String,
) {
    let context = context_named(world, &name).await;
    let project = seed_from_a_ticktick_list(world, list_id).await.unwrap();
    assert_eq!(project.context_id, context.id);
}

#[then(
    expr = "a Linear or Slack task for the TickTick list {string} fails, as a default that no longer exists"
)]
async fn a_task_for_a_ticktick_list_fails(world: &mut ApiWorld, list_id: String) {
    let error = seed_from_a_ticktick_list(world, list_id).await.unwrap_err();
    assert!(
        matches!(&error, UniversalInboxError::UnresolvedTaskDestination(message) if message.contains("no longer exists")),
        "expected a missing default, got: {error:?}"
    );
}

#[then(
    expr = "a Linear or Slack task for the context {string} starts in it, and goes to the Todoist project {string}"
)]
async fn a_task_for_a_context_goes_to_its_todoist_project(
    world: &mut ApiWorld,
    name: String,
    project_id: String,
) {
    let context = context_named(world, &name).await;
    let user_id = world.user().id;
    let app = world.app.get().await;
    let mut transaction = app.repository.begin().await.unwrap();
    let default_project = DefaultProject::Context(context.id);

    let project = destination::seed_task_project(
        &app.repository,
        &mut transaction,
        user_id,
        Some(&default_project),
        IntegrationProviderKind::Todoist,
    )
    .await
    .unwrap();
    assert_eq!(project.context_id, context.id);

    let sink = destination::resolve_default_destination(
        &app.repository,
        &mut transaction,
        user_id,
        Some(&default_project),
    )
    .await
    .unwrap();
    assert_eq!(sink, Some(TaskDestination::Context(context.id)));
    let (_, upstream_project) = destination::resolve_todoist_context(
        &app.repository,
        &mut transaction,
        user_id,
        context.id,
    )
    .await
    .unwrap();
    assert_eq!(upstream_project, ProjectId(project_id));
}

async fn seed_from_a_ticktick_list(
    world: &mut ApiWorld,
    list_id: String,
) -> Result<TaskProject, UniversalInboxError> {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let mut transaction = app.repository.begin().await.unwrap();
    let default_project = DefaultProject::TickTick(ProjectSummary {
        source_id: ProjectId(list_id),
        name: "Errands".to_string(),
    });
    destination::seed_task_project(
        &app.repository,
        &mut transaction,
        user_id,
        Some(&default_project),
        IntegrationProviderKind::TickTick,
    )
    .await
}

#[then(expr = "the context I created is named {string}, at the root, and local")]
fn the_created_context_is_a_local_root(world: &mut ApiWorld, name: String) {
    let created = world.todoist_contexts.created.clone().unwrap();
    assert_eq!(created.name, name);
    assert_eq!(created.parent_id, None);
    assert_eq!(created.binding, None);
}

#[then(
    expr = "the context I created is named {string}, at the root, and bound to the TickTick list {string}"
)]
fn the_created_context_is_a_ticktick_root_list(
    world: &mut ApiWorld,
    name: String,
    list_id: String,
) {
    let created = world.todoist_contexts.created.clone().unwrap();
    assert_eq!(created.name, name);
    assert_eq!(created.parent_id, None);
    let binding = created.binding.unwrap();
    assert_eq!(binding.provider, IntegrationProviderKind::TickTick);
    assert_eq!(binding.source_id.0, list_id);
    assert!(binding.mirrored);
}
