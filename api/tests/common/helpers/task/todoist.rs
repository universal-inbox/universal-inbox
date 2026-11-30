use std::collections::HashMap;

use chrono::NaiveDate;
use pretty_assertions::assert_eq;
use rstest::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use url::Url;
use uuid::Uuid;
use wiremock::matchers::{
    body_json, body_partial_json, body_string_contains, header, method, path, path_regex,
};
use wiremock::{Mock, MockServer, ResponseTemplate};

use universal_inbox::{
    HasHtmlUrl,
    audit::{AuditActor, AuditUserChannel},
    context::{ContextId, MirroredProject},
    integration_connection::{integrations::todoist::SyncToken, provider::IntegrationProviderKind},
    notification::{NotificationSourceKind, NotificationStatus},
    task::{
        DueDate, ProjectId, TaskCreationResult, TaskStatus, integrations::todoist::TodoistProject,
    },
    third_party::{
        integrations::todoist::{TodoistItem, TodoistItemDue, TodoistItemPriority},
        item::ThirdPartyItemData,
    },
    user::UserId,
};

use universal_inbox_api::integrations::todoist::{
    TodoistCommandStatus, TodoistIdMapping, TodoistSyncCommandItemAddArgs,
    TodoistSyncCommandItemCompleteArgs, TodoistSyncCommandItemDeleteArgs,
    TodoistSyncCommandItemMoveArgs, TodoistSyncCommandItemUncompleteArgs,
    TodoistSyncCommandItemUpdateArgs, TodoistSyncCommandProjectAddArgs, TodoistSyncResponse,
    TodoistSyncStatusResponse,
};

use crate::helpers::{TestedApp, load_json_fixture_file, set_audit_actor};

#[fixture]
pub fn sync_todoist_items_response() -> TodoistSyncResponse {
    load_json_fixture_file("sync_todoist_items_response.json")
}

#[fixture]
pub fn sync_todoist_projects_response() -> TodoistSyncResponse {
    load_json_fixture_file("sync_todoist_projects_response.json")
}

pub async fn mock_todoist_item_add_service(
    todoist_mock_server: &MockServer,
    new_item_id: &str,
    content: String,
    description: Option<String>,
    project_id: Option<String>,
    due: Option<TodoistItemDue>,
    priority: TodoistItemPriority,
) {
    mount_item_add_mock(
        todoist_mock_server,
        new_item_id,
        content,
        description,
        project_id,
        due,
        priority,
        None,
    )
    .await;
}

/// Same as [`mock_todoist_item_add_service`], but pinning the call count to exactly one, so a
/// second add of the same item fails the test.
pub async fn mock_todoist_item_add_service_expecting_one_call(
    todoist_mock_server: &MockServer,
    new_item_id: &str,
    content: String,
    description: Option<String>,
    project_id: Option<String>,
    due: Option<TodoistItemDue>,
    priority: TodoistItemPriority,
) {
    mount_item_add_mock(
        todoist_mock_server,
        new_item_id,
        content,
        description,
        project_id,
        due,
        priority,
        Some(1),
    )
    .await;
}

#[expect(
    clippy::too_many_arguments,
    reason = "besides the mock server, its returned item id and expected call count, each argument is a field the mock matches in the Todoist item_add command"
)]
async fn mount_item_add_mock(
    todoist_mock_server: &MockServer,
    new_item_id: &str,
    content: String,
    description: Option<String>,
    project_id: Option<String>,
    due: Option<TodoistItemDue>,
    priority: TodoistItemPriority,
    expected_calls: Option<u64>,
) {
    let sync_item_add_todoist_response = TodoistSyncStatusResponse {
        sync_status: HashMap::from([(Uuid::new_v4(), TodoistCommandStatus::Ok("ok".to_string()))]),
        full_sync: false,
        temp_id_mapping: HashMap::from([(Uuid::new_v4().to_string(), new_item_id.to_string())]),
        sync_token: SyncToken("sync token".to_string()),
    };

    mount_todoist_sync_mock(
        todoist_mock_server,
        vec![TodoistSyncPartialCommand::ItemAdd {
            args: TodoistSyncCommandItemAddArgs {
                content,
                description,
                project_id,
                due,
                priority,
                duration: None,
            },
        }],
        Some(sync_item_add_todoist_response),
        expected_calls,
    )
    .await;
}

pub async fn mock_todoist_get_item_service(
    todoist_mock_server: &MockServer,
    result: Box<TodoistItem>,
) {
    let item_id = result.id.clone();

    Mock::given(method("GET"))
        .and(path(format!("/tasks/{item_id}")))
        .and(header("authorization", "Bearer todoist_test_access_token"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_json(&*result),
        )
        .mount(todoist_mock_server)
        .await;
}

pub async fn mock_todoist_delete_item_service(todoist_mock_server: &MockServer, task_id: &str) {
    mock_todoist_sync_service(
        todoist_mock_server,
        vec![TodoistSyncPartialCommand::ItemDelete {
            args: TodoistSyncCommandItemDeleteArgs {
                id: task_id.to_string(),
            },
        }],
        None,
    )
    .await;
}

pub async fn mock_todoist_complete_item_service(todoist_mock_server: &MockServer, task_id: &str) {
    mock_todoist_sync_service(
        todoist_mock_server,
        vec![TodoistSyncPartialCommand::ItemComplete {
            args: TodoistSyncCommandItemCompleteArgs {
                id: task_id.to_string(),
            },
        }],
        None,
    )
    .await;
}

pub async fn mock_todoist_uncomplete_item_service(todoist_mock_server: &MockServer, task_id: &str) {
    mock_todoist_sync_service(
        todoist_mock_server,
        vec![TodoistSyncPartialCommand::ItemUncomplete {
            args: TodoistSyncCommandItemUncompleteArgs {
                id: task_id.to_string(),
            },
        }],
        None,
    )
    .await;
}

pub async fn mock_todoist_sync_service(
    todoist_mock_server: &MockServer,
    commands: Vec<TodoistSyncPartialCommand>,
    result: Option<TodoistSyncStatusResponse>,
) {
    mount_todoist_sync_mock(todoist_mock_server, commands, result, None).await;
}

/// Same as [`mock_todoist_sync_service`], but pinning the call count to exactly
/// one.
///
/// A mounted mock that is never called is silently satisfied, so a test whose
/// point is that an outbound command *is* sent has to state the expectation.
/// It is verified when the `MockServer` is dropped, i.e. at the end of the test.
pub async fn mock_todoist_sync_service_expecting_one_call(
    todoist_mock_server: &MockServer,
    commands: Vec<TodoistSyncPartialCommand>,
    result: Option<TodoistSyncStatusResponse>,
) {
    mount_todoist_sync_mock(todoist_mock_server, commands, result, Some(1)).await;
}

/// Same as [`mock_todoist_sync_service`], but answering with a failing command
/// status instead of an `ok`.
///
/// Todoist reports a per-command failure inside a `200` response, and error code
/// `22` ("item not found") is the one Universal Inbox turns into
/// `UniversalInboxError::ItemNotFound`, which triggers the sink item recreation.
pub async fn mock_todoist_sync_service_with_command_error(
    todoist_mock_server: &MockServer,
    commands: Vec<TodoistSyncPartialCommand>,
    error_code: i32,
    expected_calls: Option<u64>,
) {
    mount_todoist_sync_mock(
        todoist_mock_server,
        commands,
        Some(TodoistSyncStatusResponse {
            sync_status: HashMap::from([(
                Uuid::new_v4(),
                TodoistCommandStatus::Error {
                    error_code,
                    error: format!("Command failed with error code {error_code}"),
                },
            )]),
            full_sync: false,
            temp_id_mapping: HashMap::new(),
            sync_token: SyncToken("sync token".to_string()),
        }),
        expected_calls,
    )
    .await;
}

/// Mock Todoist's `GET /id_mappings/{obj_name}/{ids}` endpoint translating
/// legacy IDs (pre API v1) of `obj_name` objects into their new ID. It answers
/// with all of `mappings` whatever the requested IDs, and expects to be asked at least once (a change sending several commands asks once per command).
pub async fn mock_todoist_id_mappings_service(
    todoist_mock_server: &MockServer,
    obj_name: &str,
    mappings: Vec<(&str, &str)>,
) {
    let mappings: Vec<TodoistIdMapping> = mappings
        .into_iter()
        .map(|(old_id, new_id)| TodoistIdMapping {
            old_id: old_id.to_string(),
            new_id: new_id.to_string(),
        })
        .collect();
    Mock::given(method("GET"))
        .and(path_regex(format!("^/id_mappings/{obj_name}/")))
        .and(header("authorization", "Bearer todoist_test_access_token"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_json(&mappings),
        )
        .expect(1..)
        .mount(todoist_mock_server)
        .await;
}

async fn mount_todoist_sync_mock(
    todoist_mock_server: &MockServer,
    commands: Vec<TodoistSyncPartialCommand>,
    result: Option<TodoistSyncStatusResponse>,
    expected_calls: Option<u64>,
) {
    let body = json!({ "commands": commands });

    let response = result.unwrap_or_else(|| {
        let status: HashMap<Uuid, TodoistCommandStatus> = commands
            .iter()
            .map(|_| (Uuid::new_v4(), TodoistCommandStatus::Ok("ok".to_string())))
            .collect();
        TodoistSyncStatusResponse {
            sync_status: status,
            full_sync: false,
            temp_id_mapping: HashMap::new(),
            sync_token: SyncToken("sync token".to_string()),
        }
    });

    let mock = Mock::given(method("POST"))
        .and(path("/sync"))
        .and(body_partial_json(body))
        .and(header("authorization", "Bearer todoist_test_access_token"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_json(&response),
        );

    match expected_calls {
        Some(expected_calls) => mock.expect(expected_calls).mount(todoist_mock_server).await,
        None => mock.mount(todoist_mock_server).await,
    }
}

/// Assert that *nothing* is sent to Todoist's Sync API.
///
/// `mock_todoist_sync_service` matches with `body_partial_json` and every field
/// of `TodoistSyncCommandItemUpdateArgs` is `skip_serializing_if =
/// "Option::is_none"`, so pinning `content: None` in a command fixture
/// serializes to *absence* and proves nothing. The only way to assert a field
/// was not pushed is to assert the endpoint was never called at all.
///
/// The zero expectation is verified when the `MockServer` is dropped, i.e. at
/// the end of the test.
pub async fn mock_todoist_no_sync_call(todoist_mock_server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/sync"))
        .and(header("authorization", "Bearer todoist_test_access_token"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_json(TodoistSyncStatusResponse {
                    sync_status: HashMap::new(),
                    full_sync: false,
                    temp_id_mapping: HashMap::new(),
                    sync_token: SyncToken("sync token".to_string()),
                }),
        )
        .expect(0)
        .mount(todoist_mock_server)
        .await;
}

pub async fn mock_todoist_sync_resources_service(
    todoist_mock_server: &MockServer,
    resource_name: &str,
    result: &TodoistSyncResponse,
    sync_token: Option<SyncToken>,
) {
    Mock::given(method("POST"))
        .and(path("/sync"))
        .and(body_json(json!({
            "sync_token": sync_token
                .map(|sync_token| sync_token.0)
                .unwrap_or_else(|| "*".to_string()),
            "resource_types": [resource_name]
        })))
        .and(header("authorization", "Bearer todoist_test_access_token"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_json(result),
        )
        .mount(todoist_mock_server)
        .await;
}

#[fixture]
pub fn todoist_item() -> Box<TodoistItem> {
    load_json_fixture_file("todoist_item.json")
}

pub fn assert_sync_items(
    task_creations: &[TaskCreationResult],
    sync_todoist_items: &[TodoistItem],
    expected_user_id: UserId,
    context_names: &HashMap<Uuid, String>,
) {
    for task_creation in task_creations.iter() {
        let task = &task_creation.task;
        let notification = task_creation.notifications.first();

        assert_eq!(task.user_id, expected_user_id);
        match task.source_item.source_id.as_ref() {
            "1123" => {
                assert_eq!(
                    task.title,
                    "Release new version of Universal Inbox".to_string()
                );
                assert_eq!(
                    task.status,
                    if sync_todoist_items[0].checked {
                        TaskStatus::Done
                    } else {
                        TaskStatus::Active
                    }
                );
                assert_eq!(
                    task.due_at,
                    Some(DueDate::Date(NaiveDate::from_ymd_opt(2016, 9, 1).unwrap()))
                );
                assert_eq!(
                    task.get_html_url(),
                    "https://todoist.com/showTask?id=1123"
                        .parse::<Url>()
                        .unwrap()
                );
                assert_eq!(context_names[&task.context_id.0], "Inbox");
                assert_eq!(
                    task.source_item.data,
                    ThirdPartyItemData::TodoistItem(Box::new(sync_todoist_items[0].clone()))
                );

                assert!(notification.is_some());
                let notif = notification.unwrap();
                assert_eq!(notif.title, task.title);
                assert_eq!(notif.kind, NotificationSourceKind::Todoist);
                assert_eq!(
                    notif.status,
                    if sync_todoist_items[0].checked {
                        NotificationStatus::Deleted
                    } else {
                        NotificationStatus::Unread
                    }
                );
                assert_eq!(notif.source_item.id, task.source_item.id);
                assert_eq!(notif.task_id, Some(task.id));
                assert_eq!(notif.user_id, expected_user_id);
            }
            // This task should be updated
            "1456" => {
                assert_eq!(task.title, "Task 2".to_string());
                assert_eq!(task.status, TaskStatus::Active);
                assert_eq!(
                    task.get_html_url(),
                    "https://todoist.com/showTask?id=1456"
                        .parse::<Url>()
                        .unwrap()
                );
                assert_eq!(context_names[&task.context_id.0], "Project2");
                assert_eq!(
                    task.source_item.data,
                    ThirdPartyItemData::TodoistItem(Box::new(sync_todoist_items[1].clone()))
                );
                assert!(notification.is_some());
                let notif = notification.unwrap();
                assert_eq!(notif.status, NotificationStatus::Deleted);
                assert_eq!(notif.kind, NotificationSourceKind::Todoist);
                assert_eq!(notif.source_item.id, task.source_item.id);
            }
            _ => {
                unreachable!("Unexpected task title '{}'", &task.title);
            }
        }
    }
}

#[derive(Deserialize, Serialize, PartialEq, Eq, Debug, Clone)]
#[serde(tag = "type")]
pub enum TodoistSyncPartialCommand {
    #[serde(rename = "item_add")]
    ItemAdd { args: TodoistSyncCommandItemAddArgs },
    #[serde(rename = "item_delete")]
    ItemDelete {
        args: TodoistSyncCommandItemDeleteArgs,
    },
    #[serde(rename = "item_complete")]
    ItemComplete {
        args: TodoistSyncCommandItemCompleteArgs,
    },
    #[serde(rename = "item_uncomplete")]
    ItemUncomplete {
        args: TodoistSyncCommandItemUncompleteArgs,
    },
    #[serde(rename = "item_update")]
    ItemUpdate {
        args: TodoistSyncCommandItemUpdateArgs,
    },
    #[serde(rename = "item_move")]
    ItemMove {
        args: TodoistSyncCommandItemMoveArgs,
    },
    #[serde(rename = "project_add")]
    ProjectAdd {
        args: TodoistSyncCommandProjectAddArgs,
    },
}

/// Mirror the Todoist `projects` of `user_id` as contexts, as the Todoist sync does, and return
/// the context id of each project `source_id`.
pub async fn mirror_todoist_projects(
    app: &TestedApp,
    user_id: UserId,
    projects: &[TodoistProject],
) -> HashMap<String, ContextId> {
    let mut transaction = app.repository.begin().await.unwrap();
    set_audit_actor(
        &mut transaction,
        &AuditActor::User {
            via: AuditUserChannel::Web,
        },
    )
    .await;
    let upserts = app
        .task_service
        .read()
        .await
        .upsert_mirrored_contexts(
            &mut transaction,
            user_id,
            IntegrationProviderKind::Todoist,
            projects
                .iter()
                .map(|project| MirroredProject {
                    source_id: ProjectId(project.id.clone()),
                    name: project.name.clone(),
                    parent_source_id: project.parent_id.clone().map(ProjectId),
                    is_archived: project.is_archived,
                    is_inbox: project.inbox_project,
                })
                .collect(),
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    projects
        .iter()
        .zip(upserts)
        .map(|(project, upsert)| (project.id.clone(), upsert.value_ref().id))
        .collect()
}

/// Mirror the projects of `sync_todoist_projects_response` as contexts: `1111` (the inbox) and
/// `2222` ("Project2")
pub async fn mirror_fixture_todoist_projects(
    app: &TestedApp,
    user_id: UserId,
) -> HashMap<String, ContextId> {
    mirror_todoist_projects(
        app,
        user_id,
        &sync_todoist_projects_response().projects.unwrap(),
    )
    .await
}

/// Fail the test (when the `MockServer` is dropped) if any Todoist sync command adds a project:
/// a project is never created from a name.
pub async fn mock_todoist_no_project_add(todoist_mock_server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/sync"))
        .and(body_string_contains("project_add"))
        .respond_with(ResponseTemplate::new(500))
        .with_priority(1)
        .expect(0)
        .mount(todoist_mock_server)
        .await;
}

/// The Todoist projects of `sync_todoist_projects_response` plus `extra` ones
pub fn todoist_projects_with(extra: Vec<TodoistProject>) -> TodoistSyncResponse {
    let mut response = sync_todoist_projects_response();
    response.projects.get_or_insert_with(Vec::new).extend(extra);
    response
}

/// A Todoist project as the sync API returns it
pub fn todoist_project(id: &str, name: &str, parent_id: Option<&str>) -> TodoistProject {
    TodoistProject {
        id: id.to_string(),
        name: name.to_string(),
        color: "grey".to_string(),
        parent_id: parent_id.map(str::to_string),
        child_order: 0,
        collapsed: false,
        is_shared: false,
        sync_id: None,
        is_deleted: false,
        is_archived: false,
        is_favorite: false,
        view_style: "list".to_string(),
        inbox_project: false,
    }
}
