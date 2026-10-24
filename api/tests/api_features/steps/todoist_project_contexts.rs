use std::{collections::HashMap, sync::atomic::Ordering};

use cucumber::{gherkin::Step, given, then, when};
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{any, body_partial_json, header, method, path},
};

use universal_inbox::{
    audit::{AuditAction, AuditActor},
    context::{Context, ContextBinding, ContextStatus},
    integration_connection::{integrations::todoist::SyncToken, provider::IntegrationProviderKind},
    task::{TaskSourceKind, TaskSyncSourceKind, integrations::todoist::TodoistProject},
};
use universal_inbox_api::integrations::todoist::TodoistSyncResponse;

use crate::{
    helpers::{
        context::{context_audit_events, contexts_with_notes, create_context},
        task::{sync_tasks, todoist::sync_todoist_projects_response},
    },
    world::ApiWorld,
};

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ContextView {
    name: String,
    project: Option<String>,
    mirrored: bool,
    flat: bool,
    active: bool,
    note: String,
}

impl ContextView {
    fn expected(name: &str, project: &str, mirrored: bool) -> Self {
        Self {
            name: name.to_string(),
            project: (!project.is_empty()).then(|| project.to_string()),
            mirrored,
            flat: true,
            active: true,
            note: String::new(),
        }
    }

    fn of(context: &Context, note_body: &str) -> Self {
        Self {
            name: context.name.clone(),
            project: context
                .binding
                .as_ref()
                .map(|binding| binding.source_id.0.clone()),
            mirrored: context
                .binding
                .as_ref()
                .is_some_and(|binding| binding.mirrored),
            flat: context.parent_id.is_none(),
            active: context.status == ContextStatus::Active,
            note: note_body.to_string(),
        }
    }
}

fn table_rows(step: &Step) -> Vec<Vec<String>> {
    step.table
        .as_ref()
        .expect("The step needs a table")
        .rows
        .iter()
        .skip(1)
        .cloned()
        .collect()
}

fn project(id: &str, name: &str, state: &str) -> TodoistProject {
    let mut project = sync_todoist_projects_response().projects.unwrap().remove(1);
    project.id = id.to_string();
    project.name = name.to_string();
    project.is_deleted = state == "deleted";
    project.is_archived = state == "archived";
    project
}

fn projects_response(projects: Vec<TodoistProject>) -> TodoistSyncResponse {
    TodoistSyncResponse {
        items: None,
        projects: Some(projects),
        labels: None,
        full_sync: true,
        temp_id_mapping: HashMap::new(),
        sync_token: SyncToken("project_sync_token".to_string()),
    }
}

async fn mount_sync_resource(world: &mut ApiWorld, resource: &str, answer: ResponseTemplate) {
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/sync"))
        .and(header("authorization", "Bearer todoist_test_access_token"))
        .and(body_partial_json(json!({ "resource_types": [resource] })))
        .respond_with(answer)
        .expect(1)
        .mount(&app.todoist_mock_server)
        .await;
}

#[derive(Clone, Copy)]
enum SyncRun {
    Requested,
    Forced,
}

async fn sync_with_no_item(world: &mut ApiWorld, projects: ProjectsAnswer, run: SyncRun) {
    let app = world.app.get().await;
    app.todoist_mock_server.reset().await;
    mount_sync_resource(
        world,
        "items",
        ResponseTemplate::new(200).set_body_json(TodoistSyncResponse {
            items: Some(vec![]),
            projects: None,
            labels: None,
            full_sync: false,
            temp_id_mapping: HashMap::new(),
            sync_token: SyncToken("items_sync_token".to_string()),
        }),
    )
    .await;
    mount_sync_resource(
        world,
        "labels",
        ResponseTemplate::new(200).set_body_json(TodoistSyncResponse {
            items: None,
            projects: None,
            labels: Some(vec![]),
            full_sync: true,
            temp_id_mapping: HashMap::new(),
            sync_token: SyncToken("labels_sync_token".to_string()),
        }),
    )
    .await;
    let answer = match projects {
        ProjectsAnswer::Listed => ResponseTemplate::new(200)
            .set_body_json(projects_response(world.todoist_contexts.projects.clone())),
        ProjectsAnswer::Failing => ResponseTemplate::new(400),
    };
    mount_sync_resource(world, "projects", answer).await;
    let app = world.app.get().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(400))
        .expect(0)
        .mount(&app.todoist_mock_server)
        .await;

    let user_id = world.user().id;
    let client = world.client();
    let app = world.app.get().await;
    world.todoist_tasks.results = match run {
        SyncRun::Requested => {
            sync_tasks(
                &client,
                &app.api_address,
                Some(TaskSourceKind::Todoist),
                false,
            )
            .await
        }
        SyncRun::Forced => app
            .task_service
            .read()
            .await
            .sync_tasks_with_transaction(TaskSyncSourceKind::Todoist, user_id, true)
            .await
            .unwrap(),
    };
}

#[derive(Clone, Copy)]
enum ProjectsAnswer {
    Listed,
    Failing,
}

#[given("Todoist lists these projects:")]
#[when("Todoist now lists these projects:")]
fn todoist_lists_these_projects(world: &mut ApiWorld, step: &Step) {
    world.todoist_contexts.projects = table_rows(step)
        .iter()
        .map(|row| project(&row[0], &row[1], &row[2]))
        .collect();
}

#[given(
    expr = "I own the context {string}, bound to the Todoist project {string} but not mirrored"
)]
async fn i_own_a_context_bound_but_not_mirrored(
    world: &mut ApiWorld,
    name: String,
    project_id: String,
) {
    let user_id = world.user().id;
    let binding = ContextBinding::new(
        IntegrationProviderKind::Todoist,
        project_id.as_str().into(),
        false,
    )
    .unwrap();
    let app = world.app.get().await;
    create_context(app, user_id, &name, Some(binding)).await;
}

#[given(expr = "I own the context {string}, bound to no project")]
async fn i_own_an_unbound_context(world: &mut ApiWorld, name: String) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    create_context(app, user_id, &name, None).await;
}

#[given(expr = "that other user mirrors the Todoist project {string} as {string}")]
async fn that_other_user_mirrors_a_project(world: &mut ApiWorld, project_id: String, name: String) {
    let user_id = world.other_session.as_ref().unwrap().user.id;
    let binding = ContextBinding::new(
        IntegrationProviderKind::Todoist,
        project_id.as_str().into(),
        true,
    )
    .unwrap();
    let app = world.app.get().await;
    create_context(app, user_id, &name, Some(binding)).await;
}

#[when("I sync the tasks of my Todoist connection, which reports no item")]
async fn i_sync_with_no_item(world: &mut ApiWorld) {
    sync_with_no_item(world, ProjectsAnswer::Listed, SyncRun::Requested).await;
}

#[when("I sync the tasks of my Todoist connection again, which reports no item")]
async fn i_sync_again_with_no_item(world: &mut ApiWorld) {
    sync_with_no_item(world, ProjectsAnswer::Listed, SyncRun::Forced).await;
}

#[when(
    "I sync the tasks of my Todoist connection, which reports no item and cannot list the projects"
)]
async fn i_sync_with_no_item_and_no_projects(world: &mut ApiWorld) {
    sync_with_no_item(world, ProjectsAnswer::Failing, SyncRun::Requested).await;
}

#[when("the cached list of Todoist projects expires")]
async fn the_cached_list_of_projects_expires(world: &mut ApiWorld) {
    let app = world.app.get().await;
    app.task_service
        .read()
        .await
        .todoist_service
        .projects_cache_index
        .fetch_add(1, Ordering::Relaxed);
}

#[when("I remember my contexts")]
async fn i_remember_my_contexts(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    world.todoist_contexts.remembered = contexts_with_notes(app, user_id).await;
}

#[then(expr = "every task names its Todoist project, {string} or {string}")]
fn every_task_names_its_project(world: &mut ApiWorld, first: String, second: String) {
    assert!(!world.todoist_tasks.results.is_empty());
    for creation in &world.todoist_tasks.results {
        assert!(
            [first.as_str(), second.as_str()].contains(&creation.task.project.as_str()),
            "the task {:?} is in the project {:?}",
            creation.task.title,
            creation.task.project
        );
    }
}

#[then("my contexts are, each with an empty note, without a parent and active:")]
async fn my_contexts_are(world: &mut ApiWorld, step: &Step) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let mut stored: Vec<ContextView> = contexts_with_notes(app, user_id)
        .await
        .iter()
        .map(|(context, note)| {
            assert_eq!(note.id, context.note_id);
            ContextView::of(context, &note.body)
        })
        .collect();
    stored.sort();
    let mut expected: Vec<ContextView> = table_rows(step)
        .iter()
        .map(|row| ContextView::expected(&row[0], &row[1], row[2] == "yes"))
        .collect();
    expected.sort();
    assert_eq!(stored, expected);
}

#[then("I have no context")]
async fn i_have_no_context(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    assert_eq!(contexts_with_notes(app, user_id).await, vec![]);
}

#[then("my contexts are exactly as I remembered them")]
async fn my_contexts_are_as_remembered(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    assert_eq!(
        contexts_with_notes(app, user_id).await,
        world.todoist_contexts.remembered
    );
}

#[then(
    expr = "my only context is the one I remembered, renamed to {string}, with its note and binding kept"
)]
async fn my_only_context_was_renamed(world: &mut ApiWorld, name: String) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let stored = contexts_with_notes(app, user_id).await;
    let [(before, before_note)] = world.todoist_contexts.remembered.as_slice() else {
        panic!("Expected a single remembered context");
    };
    let [(after, after_note)] = stored.as_slice() else {
        panic!("Expected a single context, got {stored:?}");
    };
    assert_eq!(after.name, name);
    assert_eq!(
        (after.id, after.note_id, &after.binding, after_note),
        (before.id, before.note_id, &before.binding, before_note)
    );
    assert!(after.updated_at > before.updated_at);
}

async fn actions_of_context(world: &mut ApiWorld, name: &str) -> Vec<(AuditAction, AuditActor)> {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let (context, _) = contexts_with_notes(app, user_id)
        .await
        .into_iter()
        .find(|(context, _)| context.name == name)
        .unwrap_or_else(|| panic!("No context named {name:?}"));
    context_audit_events(app, user_id, context.id)
        .await
        .into_iter()
        .map(|event| (event.action, event.actor))
        .collect()
}

fn made_by_the_todoist_task_sync(actor: &AuditActor) -> bool {
    matches!(
        actor,
        AuditActor::System { job, source: Some(IntegrationProviderKind::Todoist), .. }
            if job == "SyncTasks"
    )
}

#[then(
    expr = "the context {string} was created once, by the Todoist task sync, and not changed since"
)]
async fn the_context_was_only_created(world: &mut ApiWorld, name: String) {
    let events = actions_of_context(world, &name).await;
    assert_eq!(
        events.iter().map(|(action, _)| *action).collect::<Vec<_>>(),
        vec![AuditAction::Created]
    );
    assert!(made_by_the_todoist_task_sync(&events[0].1), "{events:?}");
}

#[then(expr = "the context {string} was created, then updated, both by the Todoist task sync")]
async fn the_context_was_created_then_updated(world: &mut ApiWorld, name: String) {
    let events = actions_of_context(world, &name).await;
    assert_eq!(
        events.iter().map(|(action, _)| *action).collect::<Vec<_>>(),
        vec![AuditAction::Created, AuditAction::Updated]
    );
    assert!(
        events
            .iter()
            .all(|(_, actor)| made_by_the_todoist_task_sync(actor)),
        "{events:?}"
    );
}

#[then("the contexts of that other user are still:")]
async fn the_contexts_of_that_other_user_are(world: &mut ApiWorld, step: &Step) {
    let user_id = world.other_session.as_ref().unwrap().user.id;
    let app = world.app.get().await;
    let mut stored: Vec<ContextView> = contexts_with_notes(app, user_id)
        .await
        .iter()
        .map(|(context, note)| ContextView::of(context, &note.body))
        .collect();
    stored.sort();
    let mut expected: Vec<ContextView> = table_rows(step)
        .iter()
        .map(|row| ContextView::expected(&row[0], &row[1], row[2] == "yes"))
        .collect();
    expected.sort();
    assert_eq!(stored, expected);
}
