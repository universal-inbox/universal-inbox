use anyhow::anyhow;
use reqwest::{Client, Response};
use serde_json::json;
use tokio_retry::{Retry, strategy::FixedInterval};

use universal_inbox::{
    Page,
    audit::{AuditActor, AuditUserChannel},
    integration_connection::provider::IntegrationProviderKind,
    task::{
        ProjectSummary, Task, TaskCreationResult, TaskId, TaskSourceKind, TaskStatus, TaskSummary,
    },
    user::UserId,
};

use universal_inbox_api::repository::task::TaskRepository;

use crate::helpers::{TestedApp, set_audit_actor};

pub mod linear;
pub mod ticktick;
pub mod todoist;

pub async fn set_task_parent(
    app: &TestedApp,
    user_id: UserId,
    task_id: TaskId,
    parent_id: Option<TaskId>,
) {
    let mut transaction = app.repository.begin().await.unwrap();
    set_audit_actor(
        &mut transaction,
        &AuditActor::User {
            via: AuditUserChannel::Web,
        },
    )
    .await;
    app.repository
        .set_task_parent(&mut transaction, user_id, task_id, parent_id)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

pub async fn list_tasks_response(
    client: &Client,
    api_address: &str,
    status_filter: TaskStatus,
    trigger_sync: bool,
    only_synced_tasks: Option<bool>,
) -> Response {
    let params = only_synced_tasks.map_or("".to_string(), |synced| {
        format!("&only_synced_tasks={}", synced)
    });

    client
        .get(format!(
            "{api_address}tasks?status={status_filter}&trigger_sync={trigger_sync}{params}"
        ))
        .send()
        .await
        .expect("Failed to execute request")
}

pub async fn list_synced_tasks(
    client: &Client,
    api_address: &str,
    status_filter: TaskStatus,
    trigger_sync: bool,
) -> Vec<Task> {
    let tasks: Page<Task> =
        list_tasks_response(client, api_address, status_filter, trigger_sync, Some(true))
            .await
            .json()
            .await
            .expect("Cannot parse JSON result");
    tasks.content
}

pub async fn list_tasks(
    client: &Client,
    api_address: &str,
    status_filter: TaskStatus,
    trigger_sync: bool,
) -> Vec<Task> {
    let tasks: Page<Task> =
        list_tasks_response(client, api_address, status_filter, trigger_sync, None)
            .await
            .json()
            .await
            .expect("Cannot parse JSON result");
    tasks.content
}

pub async fn list_tasks_until(
    client: &Client,
    api_address: &str,
    status_filter: TaskStatus,
    expected_tasks_count: usize,
) -> Vec<Task> {
    Retry::start(FixedInterval::from_millis(500).take(10), || async {
        let tasks = list_tasks(client, api_address, status_filter, false).await;

        if tasks.len() == expected_tasks_count {
            Ok(tasks)
        } else {
            Err(anyhow!("Not yet synchronized"))
        }
    })
    .await
    .unwrap()
}

pub async fn get_task_response(client: &Client, api_address: &str, task_id: TaskId) -> Response {
    client
        .get(format!("{api_address}tasks/{task_id}"))
        .send()
        .await
        .expect("Failed to execute request")
}

pub async fn get_task(client: &Client, api_address: &str, task_id: TaskId) -> Option<Task> {
    get_task_response(client, api_address, task_id)
        .await
        .json()
        .await
        .expect("Cannot parse JSON result")
}

pub async fn search_tasks_response(
    client: &Client,
    api_address: &str,
    matches: &str,
    provider_kind: Option<IntegrationProviderKind>,
) -> Response {
    let mut url = format!("{api_address}tasks/search?matches={matches}");
    if let Some(kind) = provider_kind {
        url.push_str(&format!("&provider_kind={kind}"));
    }
    client
        .get(url)
        .send()
        .await
        .expect("Failed to execute request")
}

pub async fn search_tasks(
    client: &Client,
    api_address: &str,
    matches: &str,
    provider_kind: Option<IntegrationProviderKind>,
) -> Vec<TaskSummary> {
    search_tasks_response(client, api_address, matches, provider_kind)
        .await
        .json()
        .await
        .expect("Cannot parse JSON result")
}

pub async fn sync_tasks_response(
    client: &Client,
    api_address: &str,
    source: Option<TaskSourceKind>,
    asynchronous: bool,
) -> Response {
    client
        .post(format!("{api_address}tasks/sync"))
        .json(
            &source
                .map(|src| json!({"source": src.to_string(), "asynchronous": asynchronous}))
                .unwrap_or_else(|| json!({ "asynchronous": asynchronous })),
        )
        .send()
        .await
        .expect("Failed to execute request")
}

pub async fn sync_tasks(
    client: &Client,
    api_address: &str,
    source: Option<TaskSourceKind>,
    asynchronous: bool,
) -> Vec<TaskCreationResult> {
    sync_tasks_response(client, api_address, source, asynchronous)
        .await
        .json()
        .await
        .expect("Cannot parse JSON result")
}

pub async fn search_projects_response(
    client: &Client,
    api_address: &str,
    matches: &str,
    provider_kind: Option<IntegrationProviderKind>,
) -> Response {
    let mut url = format!("{api_address}tasks/projects/search?matches={matches}");
    if let Some(kind) = provider_kind {
        url.push_str(&format!("&provider_kind={kind}"));
    }
    client
        .get(url)
        .send()
        .await
        .expect("Failed to execute request")
}

pub async fn search_projects(
    client: &Client,
    api_address: &str,
    matches: &str,
    provider_kind: Option<IntegrationProviderKind>,
) -> Vec<ProjectSummary> {
    search_projects_response(client, api_address, matches, provider_kind)
        .await
        .json()
        .await
        .expect("Cannot parse JSON result")
}
