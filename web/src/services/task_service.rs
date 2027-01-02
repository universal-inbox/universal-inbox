use anyhow::Result;
use dioxus::prelude::*;

use futures_channel::oneshot;
use futures_util::StreamExt;
use reqwest::Method;
use url::Url;

use universal_inbox::{
    Page,
    task::{
        Task, TaskCreationResult, TaskId, TaskPlanning, TaskStatus, TaskSyncSourceKind,
        service::{SyncTasksParameters, TaskPatch},
    },
};

use crate::{
    model::UniversalInboxUIModel,
    services::{
        api::{call_api, call_api_and_notify},
        toast_service::ToastCommand,
    },
};

/// Tells the sender of a command whether its API call succeeded.
pub type TaskResultSender = oneshot::Sender<bool>;

#[derive(Debug)]
pub enum TaskCommand {
    RefreshSyncedTasks,
    Delete(TaskId, Option<TaskResultSender>),
    Complete(TaskId, Option<TaskResultSender>),
    Plan(TaskId, TaskPlanning, Option<TaskResultSender>),
    Sync(Option<TaskSyncSourceKind>),
}

pub static SYNCED_TASKS_PAGE: GlobalSignal<Page<Task>> = Signal::global(Page::default);

pub async fn task_service(
    mut rx: UnboundedReceiver<TaskCommand>,
    api_base_url: Url,
    synced_tasks_page: Signal<Page<Task>>,
    ui_model: Signal<UniversalInboxUIModel>,
    toast_service: Coroutine<ToastCommand>,
) {
    loop {
        let msg = rx.next().await;

        match msg {
            Some(TaskCommand::Delete(task_id, result_sender)) => {
                let result: Result<Option<Task>> = call_api_and_notify(
                    Method::PATCH,
                    &api_base_url,
                    &format!("tasks/{task_id}"),
                    Some(TaskPatch {
                        status: Some(TaskStatus::Deleted),
                        ..Default::default()
                    }),
                    Some(ui_model),
                    &toast_service,
                    "Deleting task...",
                    "Successfully deleted task",
                )
                .await;
                send_result(result_sender, result.is_ok());
            }

            Some(TaskCommand::Complete(task_id, result_sender)) => {
                let succeeded = complete_task(
                    &api_base_url,
                    task_id,
                    synced_tasks_page,
                    ui_model,
                    toast_service,
                )
                .await;
                send_result(result_sender, succeeded);
            }

            Some(TaskCommand::Plan(task_id, parameters, result_sender)) => {
                let result: Result<Option<Task>> = call_api_and_notify(
                    Method::PATCH,
                    &api_base_url,
                    &format!("tasks/{task_id}"),
                    Some(TaskPatch {
                        project_name: Some(parameters.project_name),
                        due_at: Some(parameters.due_at),
                        priority: Some(parameters.priority),
                        status: Some(TaskStatus::Active),
                        ..Default::default()
                    }),
                    Some(ui_model),
                    &toast_service,
                    "Planning task...",
                    "Successfully planned task",
                )
                .await;
                send_result(result_sender, result.is_ok());
            }

            Some(TaskCommand::Sync(source)) => {
                let _result: Result<Vec<TaskCreationResult>> = call_api_and_notify(
                    Method::POST,
                    &api_base_url,
                    "tasks/sync",
                    Some(SyncTasksParameters {
                        source,
                        asynchronous: Some(false),
                    }),
                    Some(ui_model),
                    &toast_service,
                    "Syncing tasks...",
                    "Successfully synced tasks",
                )
                .await;
            }

            Some(TaskCommand::RefreshSyncedTasks) => {
                refresh_synced_tasks(&api_base_url, synced_tasks_page, ui_model).await;
            }

            None => (),
        }
    }
}

fn send_result(result_sender: Option<TaskResultSender>, succeeded: bool) {
    if let Some(result_sender) = result_sender {
        let _ = result_sender.send(succeeded);
    }
}

async fn refresh_synced_tasks(
    api_base_url: &Url,
    mut synced_tasks_page: Signal<Page<Task>>,
    ui_model: Signal<UniversalInboxUIModel>,
) {
    let result: Result<Page<Task>> = call_api(
        Method::GET,
        api_base_url,
        "tasks?status=Active&only_synced_tasks=true",
        None::<i32>,
        Some(ui_model),
    )
    .await;

    if let Ok(new_synced_tasks_page) = result {
        *synced_tasks_page.write() = new_synced_tasks_page;
    }
}

async fn complete_task(
    api_base_url: &Url,
    task_id: TaskId,
    mut synced_tasks_page: Signal<Page<Task>>,
    ui_model: Signal<UniversalInboxUIModel>,
    toast_service: Coroutine<ToastCommand>,
) -> bool {
    synced_tasks_page
        .write()
        .remove_element(|t| t.id != task_id);

    let result: Result<Option<Task>> = call_api_and_notify(
        Method::PATCH,
        api_base_url,
        &format!("tasks/{task_id}"),
        Some(TaskPatch {
            status: Some(TaskStatus::Done),
            ..Default::default()
        }),
        Some(ui_model),
        &toast_service,
        "Completing task...",
        "Successfully completed task",
    )
    .await;
    result.is_ok()
}
