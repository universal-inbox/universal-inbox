use cucumber::{gherkin::Step, given, then, when};
use pretty_assertions::assert_eq;
use uuid::Uuid;
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{body_string_contains, method, path},
};

use universal_inbox::{
    context::{ContextId, ContextStatus, ContextSummary},
    integration_connection::{
        IntegrationConnection, IntegrationConnectionId,
        config::IntegrationConnectionConfig,
        integrations::{
            linear::{LinearConfig, LinearSyncTaskConfig},
            todoist::TodoistConfig,
        },
        provider::IntegrationProviderKind,
    },
    task::{
        DefaultProjectIssue, ProjectReference, ProjectSummary, Task, TaskCreation, TaskDestination,
        TaskId, TaskPriority,
    },
};

use crate::{
    common::settings,
    helpers::{
        auth::authenticate_user,
        context::{contexts_with_notes, task_bindings},
        integration_connection::{
            create_and_mock_integration_connection, linear_oauth_credential,
            list_integration_connections, todoist_oauth_credential,
        },
        notification::create_task_from_notification_response,
        rest::get_resource,
        task::todoist::{
            mirror_fixture_todoist_projects, mirror_todoist_projects, mock_todoist_no_project_add,
            todoist_project, todoist_projects_with,
        },
    },
    world::{ApiWorld, Response},
};

async fn read_task(world: &mut ApiWorld, task_id: TaskId) -> Task {
    let client = world.client();
    let app = world.app.get().await;
    *get_resource::<Task>(&client, &app.api_address, "tasks", task_id.into()).await
}

async fn task_of_the_item(world: &mut ApiWorld, source_id: &str) -> Task {
    let task_id = world
        .todoist_tasks
        .results
        .iter()
        .find(|creation| creation.task.source_item.source_id == source_id)
        .unwrap_or_else(|| panic!("The sync brought no task of the item {source_id:?}"))
        .task
        .id;
    read_task(world, task_id).await
}

async fn my_todoist_inbox(world: &mut ApiWorld) -> Option<ContextId> {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let mut transaction = app.repository.begin().await.unwrap();
    use universal_inbox_api::repository::context::ContextRepository;
    app.repository
        .get_inbox_context_id(&mut transaction, user_id, IntegrationProviderKind::Todoist)
        .await
        .unwrap()
}

fn notifications_of_the_task(world: &ApiWorld, task_id: TaskId) -> usize {
    world
        .todoist_tasks
        .results
        .iter()
        .find(|creation| creation.task.id == task_id)
        .unwrap()
        .notifications
        .len()
}

async fn assert_the_task_is_in(
    world: &mut ApiWorld,
    source_id: &str,
    name: &str,
    is_inbox: bool,
) -> Task {
    let task = task_of_the_item(world, source_id).await;
    let context = task.context.clone().expect("The task has no context");
    assert_eq!(context.name, name);
    assert_eq!(task.context_id, Some(context.id));
    assert_eq!(context.is_inbox, is_inbox);
    let inbox = my_todoist_inbox(world).await;
    assert_eq!(task.is_in_inbox(inbox), is_inbox);
    task
}

#[then(
    expr = "the task of the Todoist item {string} is in the context {string}, which is my inbox, and the sync gave it one notification"
)]
async fn the_task_is_in_my_inbox(world: &mut ApiWorld, source_id: String, name: String) {
    let task = assert_the_task_is_in(world, &source_id, &name, true).await;
    assert_eq!(notifications_of_the_task(world, task.id), 1);
}

#[then(
    expr = "the task of the Todoist item {string} is in the context {string}, which is not my inbox, and the sync gave it no notification"
)]
async fn the_task_is_not_in_my_inbox(world: &mut ApiWorld, source_id: String, name: String) {
    let task = assert_the_task_is_in(world, &source_id, &name, false).await;
    assert_eq!(notifications_of_the_task(world, task.id), 0);
}

#[then(
    expr = "the task of the Todoist item {string} is in the context {string}, whose path is {string}, which is not my inbox"
)]
async fn the_task_is_in_a_context_with_a_path(
    world: &mut ApiWorld,
    source_id: String,
    name: String,
    path: String,
) {
    let task = assert_the_task_is_in(world, &source_id, &name, false).await;
    assert_eq!(task.context.unwrap().display_path(), path);
}

#[then("every task of mine is still bound to the context it was bound to")]
async fn every_task_is_still_bound(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let bindings = |tasks: Vec<(Uuid, String, Option<Uuid>)>| {
        tasks
            .into_iter()
            .map(|(id, _, context_id)| (id, context_id))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        bindings(task_bindings(app, user_id).await),
        bindings(world.todoist_contexts.remembered_tasks.clone())
    );
}

#[then(expr = "my tasks of {string} are in the context {string}")]
async fn my_tasks_are_in_the_context(world: &mut ApiWorld, project: String, name: String) {
    let task_ids: Vec<Uuid> = world
        .todoist_contexts
        .remembered_tasks
        .iter()
        .filter(|(_, task_project, _)| *task_project == project)
        .map(|(id, _, _)| *id)
        .collect();
    assert!(!task_ids.is_empty());
    for task_id in task_ids {
        let task = read_task(world, task_id.into()).await;
        assert_eq!(task.context.unwrap().name, name);
    }
}

#[when(expr = "I search my contexts for {string}")]
async fn i_search_my_contexts(world: &mut ApiWorld, matches: String) {
    let client = world.client();
    let app = world.app.get().await;
    world.todoist_contexts.found = client
        .get(format!(
            "{}contexts/search?matches={matches}",
            app.api_address
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
}

#[then("I find these contexts, in that order:")]
fn i_find_these_contexts(world: &mut ApiWorld, step: &Step) {
    let expected: Vec<String> = step
        .table
        .as_ref()
        .unwrap()
        .rows
        .iter()
        .skip(1)
        .map(|row| row[0].clone())
        .collect();
    assert_eq!(
        world
            .todoist_contexts
            .found
            .iter()
            .map(ContextSummary::display_path)
            .collect::<Vec<_>>(),
        expected
    );
}

#[then(
    expr = "I find {int} contexts, my inbox {string} first, and none of them archived or tombstoned"
)]
fn i_find_the_contexts_inbox_first(world: &mut ApiWorld, count: usize, inbox: String) {
    let found = &world.todoist_contexts.found;
    assert_eq!(found.len(), count);
    assert!(found[0].is_inbox);
    assert_eq!(found[0].name, inbox);
    assert!(
        found
            .iter()
            .all(|context| context.status == ContextStatus::Active)
    );
}

#[then("I find no context")]
fn i_find_no_context(world: &mut ApiWorld) {
    assert_eq!(world.todoist_contexts.found, vec![]);
}

#[given("Todoist is never asked to create a project or an item")]
async fn todoist_is_never_asked_to_create(world: &mut ApiWorld) {
    let app = world.app.get().await;
    mock_todoist_no_project_add(&app.todoist_mock_server).await;
    Mock::given(method("POST"))
        .and(path("/sync"))
        .and(body_string_contains("item_add"))
        .respond_with(ResponseTemplate::new(500))
        .with_priority(1)
        .expect(0)
        .mount(&app.todoist_mock_server)
        .await;
}

#[derive(Clone, Copy, Debug)]
enum Destination {
    UnknownContext,
    ArchivedContextOfMine,
    ContextOfAnotherUser,
    TickTickProject,
}

impl std::str::FromStr for Destination {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "a context that does not exist" => Ok(Self::UnknownContext),
            "an archived context of mine" => Ok(Self::ArchivedContextOfMine),
            "a context of another user" => Ok(Self::ContextOfAnotherUser),
            "the TickTick project tt_proj_2222" => Ok(Self::TickTickProject),
            other => Err(format!("Unknown destination {other:?}")),
        }
    }
}

async fn context_to_refuse(world: &mut ApiWorld, destination: Destination) -> ContextId {
    let user_id = world.user().id;
    let app = world.app.get().await;
    match destination {
        Destination::UnknownContext => ContextId(Uuid::new_v4()),
        Destination::ArchivedContextOfMine => {
            let mut project = todoist_project("13", "Old", None);
            project.is_archived = true;
            mirror_todoist_projects(app, user_id, &[project]).await["13"]
        }
        Destination::ContextOfAnotherUser => {
            let (_, other_user) =
                authenticate_user(app, "5678", "Jane", "Doe", "jane@example.com").await;
            mirror_fixture_todoist_projects(app, other_user.id).await["2222"]
        }
        Destination::TickTickProject => unreachable!("A TickTick project is not a context"),
    }
}

#[when(expr = "I create a task from that notification, in {}")]
async fn i_create_a_task_in(world: &mut ApiWorld, destination: String) {
    let destination: Destination = destination.parse().unwrap();
    let task_destination = match destination {
        Destination::TickTickProject => TaskDestination::TickTickProject("tt_proj_2222".into()),
        other => TaskDestination::Context(context_to_refuse(world, other).await),
    };
    let notification_id = world.integrations.github_notification.as_ref().unwrap().id;
    let client = world.client();
    let app = world.app.get().await;
    let response = create_task_from_notification_response(
        &client,
        &app.api_address,
        notification_id,
        Some(TaskCreation {
            title: "Plan the launch".to_string(),
            body: None,
            destination: Some(task_destination),
            parent_id: None,
            due_at: None,
            priority: TaskPriority::P4,
            task_provider_kind: Some(IntegrationProviderKind::Todoist),
            time_config: None,
        }),
    )
    .await;
    world.http.record(Response::read(response).await);
}

#[when("I try to create a task from that notification, without any detail")]
async fn i_try_to_create_a_task_without_details(world: &mut ApiWorld) {
    let notification_id = world.integrations.github_notification.as_ref().unwrap().id;
    let client = world.client();
    let app = world.app.get().await;
    let response =
        create_task_from_notification_response(&client, &app.api_address, notification_id, None)
            .await;
    world.http.record(Response::read(response).await);
}

#[when(expr = "I save {} as the default project of my Todoist connection")]
async fn i_save_a_default_project(world: &mut ApiWorld, context: String) {
    let destination: Destination = context.parse().unwrap();
    let context_id = context_to_refuse(world, destination).await;
    let connection_id = world.integrations.todoist_connection.as_ref().unwrap().id;
    let client = world.client();
    let app = world.app.get().await;
    let response = client
        .put(format!(
            "{}integration-connections/{connection_id}/config",
            app.api_address
        ))
        .json(&IntegrationConnectionConfig::Todoist(TodoistConfig {
            default_project: Some(ProjectReference::Context { context_id }),
            ..TodoistConfig::enabled()
        }))
        .send()
        .await
        .expect("Failed to execute request");
    world.http.record(Response::read(response).await);
}

async fn connections(world: &mut ApiWorld) -> Vec<IntegrationConnection> {
    let client = world.client();
    let app = world.app.get().await;
    list_integration_connections(&client, &app.api_address).await
}

fn connection_of(
    connections: &[IntegrationConnection],
    kind: IntegrationProviderKind,
) -> &IntegrationConnection {
    connections
        .iter()
        .find(|connection| connection.provider.kind() == kind)
        .unwrap_or_else(|| panic!("No {kind} connection"))
}

fn default_project_of(connection: &IntegrationConnection) -> Option<ProjectReference> {
    match connection.provider.config() {
        IntegrationConnectionConfig::Todoist(config) => config.default_project,
        IntegrationConnectionConfig::Linear(config) => config.sync_task_config.target_project,
        config => panic!("No default project in {config:?}"),
    }
}

#[then("my Todoist connection has no default project")]
async fn my_todoist_connection_has_no_default_project(world: &mut ApiWorld) {
    let connections = connections(world).await;
    assert_eq!(
        default_project_of(connection_of(
            &connections,
            IntegrationProviderKind::Todoist
        )),
        None
    );
}

#[given(
    expr = "I am connected to Todoist, with the stored default project {string} of the Todoist project {string}"
)]
async fn connected_to_todoist_with_a_stored_default(
    world: &mut ApiWorld,
    name: String,
    source_id: String,
) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let connection = create_and_mock_integration_connection(
        app,
        user_id,
        IntegrationConnectionConfig::Todoist(TodoistConfig {
            default_project: Some(ProjectReference::Project(ProjectSummary {
                source_id: source_id.as_str().into(),
                name,
            })),
            ..TodoistConfig::enabled()
        }),
        &settings(),
        todoist_oauth_credential(),
        None,
        None,
    )
    .await;
    world.integrations.todoist_connection = Some(connection);
}

#[given(
    expr = "I am connected to Linear, with the stored default project {string} of the unknown Todoist project {string}"
)]
async fn connected_to_linear_with_a_stored_default(
    world: &mut ApiWorld,
    name: String,
    source_id: String,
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
                    source_id: source_id.as_str().into(),
                    name,
                })),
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
    expr = "I am connected to Todoist, with the default project being the context of the Todoist project {string}"
)]
async fn connected_to_todoist_with_a_context_default(world: &mut ApiWorld, source_id: String) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let contexts = mirror_fixture_todoist_projects(app, user_id).await;
    let connection = create_and_mock_integration_connection(
        app,
        user_id,
        IntegrationConnectionConfig::Todoist(TodoistConfig {
            default_project: Some(ProjectReference::Context {
                context_id: contexts[&source_id],
            }),
            ..TodoistConfig::enabled()
        }),
        &settings(),
        todoist_oauth_credential(),
        None,
        None,
    )
    .await;
    world.integrations.todoist_connection = Some(connection);
}

#[given(expr = "the Todoist project {string} was archived, and is mirrored so")]
async fn the_project_was_archived(world: &mut ApiWorld, source_id: String) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let mut projects = todoist_projects_with(vec![]).projects.unwrap();
    for project in projects
        .iter_mut()
        .filter(|project| project.id == source_id)
    {
        project.is_archived = true;
    }
    mirror_todoist_projects(app, user_id, &projects).await;
}

#[then(
    expr = "the default project of my Todoist connection and of my Linear connection is the context of the Todoist project {string}, without any issue"
)]
async fn the_defaults_moved_to_the_context(world: &mut ApiWorld, source_id: String) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let context = contexts_with_notes(app, user_id)
        .await
        .into_iter()
        .map(|(context, _)| context)
        .find(|context| {
            context
                .binding
                .as_ref()
                .is_some_and(|binding| binding.source_id.0 == source_id)
        })
        .unwrap();
    let expected = Some(ProjectReference::Context {
        context_id: context.id,
    });
    let connections = connections(world).await;
    for kind in [
        IntegrationProviderKind::Todoist,
        IntegrationProviderKind::Linear,
    ] {
        let connection = connection_of(&connections, kind);
        assert_eq!(default_project_of(connection), expected, "{kind}");
        assert_eq!(connection.default_project_issue, None, "{kind}");
    }
}

#[when("I remember the configuration of my integrations")]
async fn i_remember_the_configuration(world: &mut ApiWorld) {
    world.todoist_contexts.configs = configurations(world).await;
}

async fn configurations(
    world: &mut ApiWorld,
) -> Vec<(IntegrationConnectionId, IntegrationConnectionConfig)> {
    connections(world)
        .await
        .iter()
        .map(|connection| (connection.id, connection.provider.config()))
        .collect()
}

#[then("my integrations are configured exactly as I remembered")]
async fn my_integrations_are_configured_as_remembered(world: &mut ApiWorld) {
    assert_eq!(configurations(world).await, world.todoist_contexts.configs);
}

#[then(
    expr = "the default project of my Todoist connection is unresolved, {string} of the Todoist project {string}, and is reported as missing"
)]
async fn the_default_is_unresolved(world: &mut ApiWorld, name: String, source_id: String) {
    let connections = connections(world).await;
    let todoist = connection_of(&connections, IntegrationProviderKind::Todoist);
    assert_eq!(
        default_project_of(todoist),
        Some(ProjectReference::Unresolved {
            unresolved: ProjectSummary {
                source_id: source_id.as_str().into(),
                name: name.clone(),
            }
        })
    );
    assert_eq!(
        todoist.default_project_issue,
        Some(DefaultProjectIssue::Missing {
            provider: IntegrationProviderKind::Todoist,
            name: Some(name),
        })
    );
}

#[then(expr = "the default project of my Todoist connection is reported as archived, {string}")]
async fn the_default_is_archived(world: &mut ApiWorld, name: String) {
    let connections = connections(world).await;
    assert_eq!(
        connection_of(&connections, IntegrationProviderKind::Todoist).default_project_issue,
        Some(DefaultProjectIssue::Archived {
            provider: IntegrationProviderKind::Todoist,
            name,
        })
    );
}

#[then(
    expr = "the task of that Linear issue is bound to the context of the Todoist project {string}"
)]
async fn the_linear_task_is_bound(world: &mut ApiWorld, source_id: String) {
    let user_id = world.user().id;
    let task_id = world.linear_tasks.task.as_ref().unwrap().id;
    let app = world.app.get().await;
    let context = contexts_with_notes(app, user_id)
        .await
        .into_iter()
        .map(|(context, _)| context)
        .find(|context| {
            context
                .binding
                .as_ref()
                .is_some_and(|binding| binding.source_id.0 == source_id)
        })
        .unwrap();
    assert_eq!(read_task(world, task_id).await.context_id, Some(context.id));
}

#[when("I remember the task of that Linear issue")]
async fn i_remember_the_linear_task(world: &mut ApiWorld) {
    let task_id = world.linear_tasks.task.as_ref().unwrap().id;
    world.todoist_contexts.remembered_task = Some(read_task(world, task_id).await);
}

#[then("the task of that Linear issue is exactly as I remembered it")]
async fn the_linear_task_is_as_remembered(world: &mut ApiWorld) {
    let task_id = world.linear_tasks.task.as_ref().unwrap().id;
    assert_eq!(
        Some(read_task(world, task_id).await),
        world.todoist_contexts.remembered_task
    );
}
