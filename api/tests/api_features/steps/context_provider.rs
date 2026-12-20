use cucumber::{given, then, when};
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::{
    Mock, Request, ResponseTemplate,
    matchers::{body_partial_json, method, path, path_regex},
};

use universal_inbox::{
    integration_connection::{IntegrationConnectionStatus, provider::IntegrationProviderKind},
    task::{TaskDestination, integrations::ticktick::TickTickProject, service::TaskPatch},
    user::UserPreferences,
};

use universal_inbox_api::{
    integrations::todoist::TodoistCommandStatus,
    repository::integration_connection::IntegrationConnectionRepository,
};

use crate::{
    helpers::rest::patch_resource_response,
    steps::{context_ownership::status_response, todoist_project_contexts::context_named},
    world::{ApiWorld, Response},
};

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

async fn set_ticktick_connection_status(world: &mut ApiWorld, status: IntegrationConnectionStatus) {
    let connection = world.integrations.ticktick_connection.as_ref().unwrap();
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
    set_ticktick_connection_status(world, IntegrationConnectionStatus::Created).await;
}

#[when("my TickTick connection is connected again")]
async fn my_ticktick_connection_is_connected_again(world: &mut ApiWorld) {
    set_ticktick_connection_status(world, IntegrationConnectionStatus::Validated).await;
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

#[when(expr = "I move the task of the TickTick item {string} to my context {string}")]
async fn i_move_the_ticktick_task_to_a_context(
    world: &mut ApiWorld,
    source_id: String,
    name: String,
) {
    let task_id = world.ticktick_contexts.known[&source_id];
    let context = context_named(world, &name).await;
    let client = world.client();
    let app = world.app.get().await;
    let patch = TaskPatch {
        destination: Some(TaskDestination::Context(context.id)),
        ..Default::default()
    };
    let response =
        patch_resource_response(&client, &app.api_address, "tasks", task_id.into(), &patch).await;
    world.http.record(Response::read(response).await);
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
