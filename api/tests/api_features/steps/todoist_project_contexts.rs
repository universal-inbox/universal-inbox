use std::{collections::HashMap, sync::atomic::Ordering};

use uuid::Uuid;

use cucumber::{gherkin::Step, given, then, when};
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{any, body_partial_json, header, method, path},
};

use universal_inbox::{
    audit::{AuditAction, AuditActor},
    context::{Context, ContextBinding, ContextStatus, Note},
    integration_connection::{integrations::todoist::SyncToken, provider::IntegrationProviderKind},
    task::{TaskSourceKind, TaskSyncSourceKind, integrations::todoist::TodoistProject},
    third_party::integrations::todoist::TodoistItem,
};
use universal_inbox_api::{
    integrations::todoist::TodoistSyncResponse, repository::task::TaskContextBackfill,
    universal_inbox::UpsertStatus,
};

use crate::{
    helpers::{
        context::{
            backfill_task_contexts, bind_all_tasks_to_a_context, bind_tasks_to_a_context,
            bind_the_context_named_to_the_project, context_audit_events, contexts_with_notes,
            create_context, task_audit_events_count, task_bindings, tombstone_context,
            update_a_task_without_context,
        },
        task::{
            sync_tasks,
            todoist::{
                mock_todoist_sync_resources_service, sync_todoist_items_response,
                sync_todoist_projects_response,
            },
        },
    },
    world::ApiWorld,
};

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ContextView {
    name: String,
    project: Option<String>,
    mirrored: bool,
    parent: Option<String>,
    status: String,
    note: String,
}

impl ContextView {
    fn expected(row: &[String]) -> Self {
        let non_empty = |index: usize| row.get(index).filter(|cell| !cell.is_empty()).cloned();
        Self {
            name: row[0].clone(),
            project: non_empty(1),
            mirrored: row[2] == "yes",
            parent: non_empty(3),
            status: non_empty(4).unwrap_or_else(|| ContextStatus::Active.to_string()),
            note: String::new(),
        }
    }

    fn all_of(contexts: &[(Context, Note)]) -> Vec<Self> {
        let mut views: Vec<Self> = contexts
            .iter()
            .map(|(context, note)| {
                assert_eq!(note.id, context.note_id);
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
                    parent: context.parent_id.map(|parent_id| {
                        contexts
                            .iter()
                            .find(|(candidate, _)| candidate.id == parent_id)
                            .map(|(parent, _)| parent.name.clone())
                            .expect("The parent of a context is one of the contexts")
                    }),
                    status: context.status.to_string(),
                    note: note.body.clone(),
                }
            })
            .collect();
        views.sort();
        views
    }

    fn expected_all(step: &Step) -> Vec<Self> {
        let mut views: Vec<Self> = table_rows(step)
            .iter()
            .map(|row| Self::expected(row))
            .collect();
        views.sort();
        views
    }
}

pub(super) fn table_rows(step: &Step) -> Vec<Vec<String>> {
    step.table
        .as_ref()
        .expect("The step needs a table")
        .rows
        .iter()
        .skip(1)
        .cloned()
        .collect()
}

pub(super) fn project(row: &[String]) -> TodoistProject {
    let mut project = sync_todoist_projects_response().projects.unwrap().remove(1);
    project.id = row[0].clone();
    project.name = row[1].clone();
    project.is_deleted = row[2] == "deleted";
    project.is_archived = row[2] == "archived";
    project.parent_id = row.get(3).filter(|cell| !cell.is_empty()).cloned();
    project.inbox_project = row.get(4).is_some_and(|cell| cell == "yes");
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
pub(super) enum SyncRun {
    Requested,
    Forced,
}

async fn sync_with_no_item(world: &mut ApiWorld, projects: ProjectsAnswer, run: SyncRun) {
    sync_with_items(world, vec![], projects, run).await;
}

#[when(expr = "Todoist moves the item {string} to the project {string}, and I sync again")]
async fn todoist_moves_an_item(world: &mut ApiWorld, item_id: String, project_id: String) {
    let mut item = sync_todoist_items_response()
        .items
        .unwrap()
        .into_iter()
        .find(|item| item.id == item_id)
        .expect("Todoist does not report that item");
    item.project_id = project_id;
    sync_with_items(world, vec![item], ProjectsAnswer::Listed, SyncRun::Forced).await;
}

pub(super) async fn sync_with_items(
    world: &mut ApiWorld,
    items: Vec<TodoistItem>,
    projects: ProjectsAnswer,
    run: SyncRun,
) {
    let app = world.app.get().await;
    app.todoist_mock_server.reset().await;
    mount_sync_resource(
        world,
        "items",
        ResponseTemplate::new(200).set_body_json(TodoistSyncResponse {
            items: Some(items),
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
pub(super) enum ProjectsAnswer {
    Listed,
    Failing,
}

#[given("Todoist lists these projects:")]
#[when("Todoist now lists these projects:")]
fn todoist_lists_these_projects(world: &mut ApiWorld, step: &Step) {
    world.todoist_contexts.projects = table_rows(step).iter().map(|row| project(row)).collect();
}

#[given("Todoist can list these projects:")]
async fn todoist_can_list_these_projects(world: &mut ApiWorld, step: &Step) {
    todoist_lists_these_projects(world, step);
    let response = projects_response(world.todoist_contexts.projects.clone());
    let app = world.app.get().await;
    mock_todoist_sync_resources_service(&app.todoist_mock_server, "projects", &response, None)
        .await;
}

#[given(
    expr = "I own the context {string}, bound to the Todoist project {string} but not mirrored"
)]
#[when(expr = "I own the context {string}, bound to the Todoist project {string} but not mirrored")]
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
    create_context(app, user_id, &name, Some(binding), None).await;
}

#[given(expr = "I own the context {string}, bound to no project")]
async fn i_own_an_unbound_context(world: &mut ApiWorld, name: String) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    create_context(app, user_id, &name, None, None).await;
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
    create_context(app, user_id, &name, Some(binding), None).await;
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
    "I sync the tasks of my Todoist connection again, which reports no item and cannot list the projects"
)]
async fn i_sync_again_with_no_item_and_no_projects(world: &mut ApiWorld) {
    sync_with_no_item(world, ProjectsAnswer::Failing, SyncRun::Forced).await;
}

#[when(
    "I try to sync the tasks of my Todoist connection, which cannot list the projects and is never asked for its items"
)]
async fn i_try_to_sync_without_projects_nor_items(world: &mut ApiWorld) {
    let app = world.app.get().await;
    app.todoist_mock_server.reset().await;
    mount_sync_resource(world, "projects", ResponseTemplate::new(400)).await;
    let app = world.app.get().await;
    Mock::given(method("POST"))
        .and(path("/sync"))
        .and(body_partial_json(json!({ "resource_types": ["items"] })))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&app.todoist_mock_server)
        .await;
    let user_id = world.user().id;
    let app = world.app.get().await;
    world.todoist_tasks.sync_error = app
        .task_service
        .read()
        .await
        .sync_tasks_with_transaction(TaskSyncSourceKind::Todoist, user_id, true)
        .await
        .err()
        .map(|error| error.to_string());
}

#[when("the backoff of my Todoist tasks sync has elapsed")]
async fn the_backoff_has_elapsed(world: &mut ApiWorld) {
    let id = world.integrations.todoist_connection.as_ref().unwrap().id;
    let app = world.app.get().await;
    sqlx::query(
        "UPDATE integration_connection SET last_tasks_sync_failed_at = last_tasks_sync_failed_at - interval '1 day' WHERE id = $1",
    )
    .bind(id.0)
    .execute(&*app.repository.pool)
    .await
    .unwrap();
}

#[when("I sync the tasks of my Todoist connection again, which reports its items")]
async fn i_sync_again_with_its_items(world: &mut ApiWorld) {
    let items = sync_todoist_items_response().items.unwrap();
    sync_with_items(world, items, ProjectsAnswer::Listed, SyncRun::Forced).await;
}

#[then(expr = "the sync failed with {string}")]
fn the_sync_failed_with(world: &mut ApiWorld, message: String) {
    assert_eq!(
        world.todoist_tasks.sync_error.as_deref(),
        Some(message.as_str())
    );
}

#[when(
    "I sync the tasks of my Todoist connection once more, which reports no item and cannot list the projects"
)]
async fn i_sync_once_more_with_no_item_and_no_projects(world: &mut ApiWorld) {
    sync_with_no_item(world, ProjectsAnswer::Failing, SyncRun::Forced).await;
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

#[given("I remember my contexts")]
#[when("I remember my contexts")]
async fn i_remember_my_contexts(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    world.todoist_contexts.remembered = contexts_with_notes(app, user_id).await;
}

#[then(expr = "every task names its Todoist project, {string} or {string}")]
async fn every_task_names_its_project(world: &mut ApiWorld, first: String, second: String) {
    assert!(!world.todoist_tasks.results.is_empty());
    let user_id = world.user().id;
    let app = world.app.get().await;
    let names: HashMap<Uuid, String> = contexts_with_notes(app, user_id)
        .await
        .into_iter()
        .map(|(context, _)| (context.id.0, context.name))
        .collect();
    for creation in &world.todoist_tasks.results {
        let project = &names[&creation.task.context_id.0];
        assert!(
            [first.as_str(), second.as_str()].contains(&project.as_str()),
            "the task {:?} is in the project {:?}",
            creation.task.title,
            project
        );
    }
}

#[then("my contexts are, each with an empty note:")]
async fn my_contexts_are(world: &mut ApiWorld, step: &Step) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    assert_eq!(
        ContextView::all_of(&contexts_with_notes(app, user_id).await),
        ContextView::expected_all(step)
    );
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
    assert_eq!(
        ContextView::all_of(&contexts_with_notes(app, user_id).await),
        ContextView::expected_all(step)
    );
}

#[when("I remember my tasks, with their contexts")]
async fn i_remember_my_tasks(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    world.todoist_contexts.remembered_tasks = task_bindings(app, user_id).await;
    world.todoist_contexts.remembered_task_events = task_audit_events_count(app).await;
    assert!(!world.todoist_contexts.remembered_tasks.is_empty());
}

#[given(expr = "my tasks are all bound to the context {string}")]
#[when(expr = "my tasks are all bound to the context {string}")]
async fn my_tasks_are_all_bound_to_a_context(world: &mut ApiWorld, name: String) {
    let context = context_named(world, &name).await;
    let user_id = world.user().id;
    let app = world.app.get().await;
    bind_all_tasks_to_a_context(app, user_id, context.id).await;
}

#[when(expr = "the context {string} is bound to the Todoist project {string} instead")]
async fn the_context_is_bound_to_another_project(
    world: &mut ApiWorld,
    name: String,
    source_id: String,
) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    bind_the_context_named_to_the_project(app, user_id, &name, &source_id).await;
}

#[when(expr = "my tasks of the project {string} are bound to the context {string}")]
async fn my_tasks_are_bound_to_a_context(world: &mut ApiWorld, project: String, name: String) {
    let context = context_named(world, &name).await;
    let task_ids: Vec<Uuid> = world
        .todoist_contexts
        .remembered_tasks
        .iter()
        .filter(|(_, task_project, _)| *task_project == project)
        .map(|(id, _, _)| *id)
        .collect();
    let app = world.app.get().await;
    bind_tasks_to_a_context(app, &task_ids, context.id).await;
}

#[when("the contexts of my Todoist tasks are backfilled")]
#[when("the contexts of my Todoist tasks are backfilled again")]
async fn the_task_contexts_are_backfilled(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    world.todoist_contexts.backfill = Some(backfill_task_contexts(app, user_id).await);
}

#[when("a task of mine is updated by a sync that gives it no context")]
async fn a_task_is_updated_without_context(world: &mut ApiWorld) {
    let task_id = world.todoist_contexts.remembered_tasks[0].0;
    let app = world.app.get().await;
    let status = update_a_task_without_context(app, task_id).await;
    world.todoist_contexts.task_update_was_stored = matches!(status, UpsertStatus::Updated { .. });
}

fn count_of_project(world: &ApiWorld, project: &str) -> u64 {
    world
        .todoist_contexts
        .remembered_tasks
        .iter()
        .filter(|(_, task_project, _)| task_project == project)
        .count() as u64
}

#[then("every task of mine is bound to the context of its Todoist project, by project id")]
async fn every_task_is_bound_to_the_context_of_its_project(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let contexts = contexts_with_notes(app, user_id).await;
    let stored: HashMap<Uuid, Uuid> = task_bindings(app, user_id)
        .await
        .into_iter()
        .map(|(task_id, _, context_id)| (task_id, context_id))
        .collect();
    let reported = world
        .todoist_tasks
        .reported
        .as_ref()
        .and_then(|response| response.items.as_ref())
        .expect("Todoist reported no item");
    let results = &world.todoist_tasks.results;
    assert!(!results.is_empty());
    let mut upstream_projects = vec![];
    for result in results {
        let source_id = &result.task.source_item.source_id;
        let project_id = &reported
            .iter()
            .find(|item| &item.id == source_id)
            .unwrap_or_else(|| panic!("Todoist did not report the item {source_id}"))
            .project_id;
        let (context, _) = contexts
            .iter()
            .find(|(context, _)| {
                context
                    .binding
                    .as_ref()
                    .is_some_and(|binding| &binding.source_id.0 == project_id)
            })
            .unwrap_or_else(|| panic!("No context for the project {project_id}"));
        assert_eq!(
            stored[&result.task.id.0], context.id.0,
            "task of the item {source_id} of the project {project_id}"
        );
        upstream_projects.push(project_id.clone());
    }
    upstream_projects.sort();
    upstream_projects.dedup();
    assert_eq!(upstream_projects, ["1111", "2222"]);
}

#[then("my tasks are bound to the same contexts as I remembered, and no task event was recorded")]
async fn my_tasks_are_bound_as_remembered(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    assert_eq!(
        binding_ids(task_bindings(app, user_id).await),
        binding_ids(world.todoist_contexts.remembered_tasks.clone())
    );
    assert_eq!(
        task_audit_events_count(app).await,
        world.todoist_contexts.remembered_task_events
    );
}

#[then("the backfill bound no task, and left none unmatched or unreadable")]
fn the_backfill_changed_nothing(world: &mut ApiWorld) {
    assert_eq!(
        world.todoist_contexts.backfill,
        Some(TaskContextBackfill {
            bound: 0,
            unmatched: 0,
            unreadable: 0
        })
    );
}

#[then(
    expr = "the backfill bound the tasks of {string}, left the tasks of {string} unmatched, and found none unreadable"
)]
fn the_backfill_bound_and_left_unmatched(world: &mut ApiWorld, bound: String, unmatched: String) {
    assert_eq!(
        world.todoist_contexts.backfill,
        Some(TaskContextBackfill {
            bound: count_of_project(world, &bound),
            unmatched: count_of_project(world, &unmatched),
            unreadable: 0
        })
    );
}

#[then(expr = "the backfill bound no task, and still left the tasks of {string} unmatched")]
fn the_backfill_bound_nothing_more(world: &mut ApiWorld, unmatched: String) {
    assert_eq!(
        world.todoist_contexts.backfill,
        Some(TaskContextBackfill {
            bound: 0,
            unmatched: count_of_project(world, &unmatched),
            unreadable: 0
        })
    );
}

#[then(expr = "the backfill bound the tasks of {string} again")]
fn the_backfill_bound_the_tasks_again(world: &mut ApiWorld, project: String) {
    assert_eq!(
        world.todoist_contexts.backfill.map(|result| result.bound),
        Some(count_of_project(world, &project))
    );
}

#[then(
    expr = "my tasks of {string} are bound to the context {string}, and my tasks of {string} to the context {string}"
)]
async fn my_tasks_are_bound_to_the_contexts(
    world: &mut ApiWorld,
    project: String,
    name: String,
    other_project: String,
    other_name: String,
) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let contexts = contexts_with_notes(app, user_id).await;
    let context_of = |name: &str| {
        contexts
            .iter()
            .find(|(context, _)| context.name == name)
            .unwrap_or_else(|| panic!("No context named {name:?}"))
            .0
            .id
            .0
    };
    let bindings = task_bindings(app, user_id).await;
    for (task_id, task_project, _) in &world.todoist_contexts.remembered_tasks {
        let expected = if *task_project == project {
            context_of(&name)
        } else if *task_project == other_project {
            context_of(&other_name)
        } else {
            continue;
        };
        let (_, _, context_id) = bindings.iter().find(|(id, _, _)| id == task_id).unwrap();
        assert_eq!(*context_id, expected, "task of {task_project}");
    }
}

#[then("the update was stored, and my tasks are still bound as I remembered")]
async fn the_update_was_stored_and_bindings_kept(world: &mut ApiWorld) {
    assert!(world.todoist_contexts.task_update_was_stored);
    let user_id = world.user().id;
    let app = world.app.get().await;
    assert_eq!(
        binding_ids(task_bindings(app, user_id).await),
        binding_ids(world.todoist_contexts.remembered_tasks.clone())
    );
}

fn binding_ids(tasks: Vec<(Uuid, String, Uuid)>) -> Vec<(Uuid, Uuid)> {
    tasks
        .into_iter()
        .map(|(id, _, context_id)| (id, context_id))
        .collect()
}

pub(super) async fn context_named(world: &mut ApiWorld, name: &str) -> Context {
    let user_id = world.user().id;
    let app = world.app.get().await;
    contexts_with_notes(app, user_id)
        .await
        .into_iter()
        .map(|(context, _)| context)
        .find(|context| context.name == name)
        .unwrap_or_else(|| panic!("No context named {name:?}"))
}

#[given(expr = "I own the context {string}, under the context {string}")]
#[when(expr = "I own the context {string}, under the context {string}")]
async fn i_own_a_context_under(world: &mut ApiWorld, name: String, parent_name: String) {
    let parent = context_named(world, &parent_name).await;
    let user_id = world.user().id;
    let app = world.app.get().await;
    create_context(app, user_id, &name, None, Some(parent.id)).await;
}

#[given(expr = "the context {string} is tombstoned")]
#[when(expr = "the context {string} is tombstoned")]
async fn the_context_is_tombstoned(world: &mut ApiWorld, name: String) {
    let context = context_named(world, &name).await;
    let app = world.app.get().await;
    tombstone_context(app, context.id).await;
}

#[then(
    expr = "the context {string} has the audit events {string}, all made by the Todoist task sync"
)]
async fn the_context_has_the_audit_events(world: &mut ApiWorld, name: String, actions: String) {
    let events = actions_of_context(world, &name).await;
    assert_eq!(
        events
            .iter()
            .map(|(action, _)| action.to_string())
            .collect::<Vec<_>>()
            .join(", "),
        actions
    );
    assert!(
        events
            .iter()
            .all(|(_, actor)| made_by_the_todoist_task_sync(actor)),
        "{events:?}"
    );
}

#[then(expr = "the context {string} has no parent")]
async fn the_context_has_no_parent(world: &mut ApiWorld, name: String) {
    assert_eq!(context_named(world, &name).await.parent_id, None);
}

#[then(expr = "the context {string} is exactly as I remembered it")]
async fn the_context_is_as_remembered(world: &mut ApiWorld, name: String) {
    let remembered = world
        .todoist_contexts
        .remembered
        .iter()
        .find(|(context, _)| context.name == name)
        .map(|(context, _)| context.clone())
        .unwrap_or_else(|| panic!("No remembered context named {name:?}"));
    assert_eq!(context_named(world, &name).await, remembered);
}

#[then(expr = "every task of mine is bound to the context {string}")]
async fn every_task_is_bound_to_the_context(world: &mut ApiWorld, name: String) {
    let context = context_named(world, &name).await;
    let user_id = world.user().id;
    let app = world.app.get().await;
    let tasks = task_bindings(app, user_id).await;
    assert!(!tasks.is_empty());
    for (_, _, context_id) in tasks {
        assert_eq!(context_id, context.id.0);
    }
}
