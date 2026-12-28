use std::collections::HashMap;

use cucumber::{gherkin::Step, given, then, when};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use uuid::Uuid;
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{body_partial_json, method, path},
};

use universal_inbox::{
    context::{Context, ContextId, ContextSummary},
    integration_connection::{integrations::todoist::SyncToken, provider::IntegrationProviderKind},
};
use universal_inbox_api::integrations::todoist::{TodoistCommandStatus, TodoistSyncStatusResponse};

use crate::{
    helpers::{
        auth::authenticate_user,
        context::create_context,
        task::todoist::{mirror_fixture_todoist_projects, mirror_todoist_projects},
    },
    steps::todoist_project_contexts::{context_named, project, table_rows},
    world::{ApiWorld, Response},
};

pub(super) fn status_response(
    status: TodoistCommandStatus,
    new_id: Option<&str>,
) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(TodoistSyncStatusResponse {
        sync_status: HashMap::from([(Uuid::new_v4(), status)]),
        full_sync: false,
        temp_id_mapping: new_id
            .map(|id| HashMap::from([(Uuid::new_v4().to_string(), id.to_string())]))
            .unwrap_or_default(),
        sync_token: SyncToken("sync token".to_string()),
    })
}

#[given("these Todoist projects are mirrored as contexts:")]
async fn these_projects_are_mirrored(world: &mut ApiWorld, step: &Step) {
    let projects: Vec<_> = table_rows(step).iter().map(|row| project(row)).collect();
    let user_id = world.user().id;
    let app = world.app.get().await;
    mirror_todoist_projects(app, user_id, &projects).await;
}

#[given(expr = "Todoist creates the project {string} under the project {string} as {string}, once")]
async fn todoist_creates_the_project(
    world: &mut ApiWorld,
    name: String,
    parent_id: String,
    new_id: String,
) {
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/sync"))
        .and(body_partial_json(json!({
            "commands": [{
                "type": "project_add",
                "args": { "name": name, "parent_id": parent_id }
            }]
        })))
        .respond_with(status_response(
            TodoistCommandStatus::Ok("ok".to_string()),
            Some(&new_id),
        ))
        .with_priority(1)
        .expect(1)
        .mount(&app.todoist_mock_server)
        .await;
}

#[given(expr = "Todoist answers the creation of a project with {}")]
async fn todoist_fails_the_creation(world: &mut ApiWorld, failure: String) {
    let answer = match failure.as_str() {
        "an HTTP error" => ResponseTemplate::new(400),
        "a command error, about an invalid parent" => status_response(
            TodoistCommandStatus::Error {
                error_code: 42,
                error: "Invalid parent".to_string(),
            },
            None,
        ),
        other => panic!("Unknown failure {other:?}"),
    };
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/sync"))
        .and(body_partial_json(
            json!({ "commands": [{ "type": "project_add" }] }),
        ))
        .respond_with(answer)
        .with_priority(1)
        .expect(1)
        .mount(&app.todoist_mock_server)
        .await;
}

#[given(expr = "I own the context {string}, under no context")]
async fn i_own_a_root_context(world: &mut ApiWorld, name: String) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    create_context(app, user_id, &name, None, None).await;
}

async fn send(world: &mut ApiWorld, request: reqwest::RequestBuilder) {
    let response = request.send().await.unwrap();
    world.http.record(Response::read(response).await);
}

pub(crate) async fn post_context(world: &mut ApiWorld, body: Value) {
    let client = world.client();
    let app = world.app.get().await;
    let request = client
        .post(format!("{}contexts", app.api_address))
        .json(&body);
    send(world, request).await;
    let last = world.http.last();
    if last.status == reqwest::StatusCode::CREATED {
        world.todoist_contexts.created = Some(last.json());
    }
}

async fn patch_context(world: &mut ApiWorld, name: &str, body: Value) {
    let id = context_named(world, name).await.id;
    let client = world.client();
    let app = world.app.get().await;
    let request = client
        .patch(format!("{}contexts/{id}", app.api_address))
        .json(&body);
    send(world, request).await;
}

#[when(expr = "I create the context {string}")]
async fn i_create_a_root_context(world: &mut ApiWorld, name: String) {
    post_context(world, json!({ "name": name })).await;
}

#[when(expr = "I create the context {string} under my context {string}")]
async fn i_create_a_context_under(world: &mut ApiWorld, name: String, parent: String) {
    let parent = context_named(world, &parent).await;
    post_context(world, json!({ "name": name, "parent_id": parent.id })).await;
}

#[when(expr = "I create the context {string} under a context that does not exist")]
async fn i_create_a_context_under_an_unknown_one(world: &mut ApiWorld, name: String) {
    post_context(
        world,
        json!({ "name": name, "parent_id": ContextId(Uuid::new_v4()) }),
    )
    .await;
}

#[when(expr = "I create the context {string} under a context of another user")]
async fn i_create_a_context_under_one_of_another_user(world: &mut ApiWorld, name: String) {
    let app = world.app.get().await;
    let (_, other_user) = authenticate_user(app, "5678", "Jane", "Doe", "jane@example.com").await;
    let contexts = mirror_fixture_todoist_projects(app, other_user.id).await;
    post_context(
        world,
        json!({ "name": name, "parent_id": contexts["2222"] }),
    )
    .await;
}

#[when(expr = "I rename my context {string} to {string}")]
async fn i_rename_a_context(world: &mut ApiWorld, name: String, new_name: String) {
    patch_context(world, &name, json!({ "name": new_name })).await;
}

#[when(expr = "I rename my context {string} to {string}, and move it to the root")]
async fn i_rename_and_move_to_the_root(world: &mut ApiWorld, name: String, new_name: String) {
    patch_context(world, &name, json!({ "name": new_name, "parent_id": null })).await;
}

#[when(expr = "I move my context {string} under my context {string}")]
async fn i_move_a_context(world: &mut ApiWorld, name: String, parent: String) {
    let parent = context_named(world, &parent).await;
    patch_context(world, &name, json!({ "parent_id": parent.id })).await;
}

#[when(expr = "I send back the current name and the root parent of my context {string}")]
async fn i_send_back_the_current_values(world: &mut ApiWorld, name: String) {
    patch_context(world, &name, json!({ "name": name, "parent_id": null })).await;
}

#[then(expr = "the app answers {int}, with the message {string}")]
fn the_app_answers_with_the_message(world: &mut ApiWorld, status: u16, message: String) {
    let response = world.http.last();
    assert_eq!(response.status.as_u16(), status);
    assert_eq!(response.json::<Value>()["message"], message);
}

#[then(
    expr = "the context I created is named {string}, under {string}, and bound to the Todoist project {string}"
)]
async fn the_created_context_is(
    world: &mut ApiWorld,
    name: String,
    parent: String,
    project_id: String,
) {
    let parent = context_named(world, &parent).await;
    let created = world.todoist_contexts.created.clone().unwrap();
    assert_eq!(created.name, name);
    assert_eq!(created.parent_id, Some(parent.id));
    let binding = created.binding.unwrap();
    assert_eq!(binding.provider, IntegrationProviderKind::Todoist);
    assert_eq!(binding.source_id.0, project_id);
    assert!(binding.mirrored);
}

#[then(expr = "the context {string} is the one I created")]
async fn the_context_is_the_one_i_created(world: &mut ApiWorld, name: String) {
    let created = world.todoist_contexts.created.clone().unwrap();
    assert_eq!(context_named(world, &name).await.id, created.id);
}

#[then(expr = "the context I created is the context {string} that I already had")]
async fn the_created_context_was_already_there(world: &mut ApiWorld, name: String) {
    let created: Context = world.todoist_contexts.created.clone().unwrap();
    let remembered = world
        .todoist_contexts
        .remembered
        .iter()
        .find(|(context, _)| context.name == name)
        .map(|(context, _)| context.id)
        .unwrap_or_else(|| panic!("No remembered context named {name:?}"));
    assert_eq!(created.id, remembered);
}

#[then(expr = "the search of my contexts shows {string} as mirrored from Todoist")]
async fn the_search_shows_the_context_as_mirrored(world: &mut ApiWorld, name: String) {
    let id = context_named(world, &name).await.id;
    let client = world.client();
    let app = world.app.get().await;
    let summaries: Vec<ContextSummary> = client
        .get(format!("{}contexts/search", app.api_address))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let summary = summaries.iter().find(|summary| summary.id == id).unwrap();
    assert_eq!(
        summary.mirrored_from,
        Some(IntegrationProviderKind::Todoist)
    );
}

#[then(expr = "my context {string} has no parent")]
async fn my_context_has_no_parent(world: &mut ApiWorld, name: String) {
    assert_eq!(context_named(world, &name).await.parent_id, None);
}

#[then(expr = "my context {string} is under the context {string}")]
async fn my_context_is_under(world: &mut ApiWorld, name: String, parent: String) {
    let parent = context_named(world, &parent).await;
    assert_eq!(context_named(world, &name).await.parent_id, Some(parent.id));
}
