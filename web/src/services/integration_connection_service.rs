use anyhow::{Result, anyhow};
use dioxus::prelude::*;

use futures_util::StreamExt;
use log::{debug, error};
use reqwest::Method;
use serde::Deserialize;
use url::Url;

use universal_inbox::integration_connection::{
    IntegrationConnection, IntegrationConnectionCreation, IntegrationConnectionId,
    IntegrationConnectionStatus, config::IntegrationConnectionConfig,
    provider::IntegrationProviderKind,
};

use crate::{
    components::toast_zone::{Toast, ToastKind},
    config::AppConfig,
    model::{LoadState, UniversalInboxUIModel},
    services::{
        api::call_api, billing_service::UPGRADE_TRIGGER, notification_service::NotificationCommand,
        task_service::TaskCommand, toast_service::ToastCommand,
    },
};

#[derive(Debug)]
pub enum IntegrationConnectionCommand {
    Refresh,
    CreateIntegrationConnection(IntegrationProviderKind),
    UpdateIntegrationConnectionConfig(IntegrationConnection, IntegrationConnectionConfig),
    AuthenticateIntegrationConnection(IntegrationConnection),
    DisconnectIntegrationConnection(IntegrationConnectionId),
    ReconnectIntegrationConnection(IntegrationConnection),
}

pub static INTEGRATION_CONNECTIONS: GlobalSignal<Option<Vec<IntegrationConnection>>> =
    Signal::global(|| None);
pub static TASK_SERVICE_INTEGRATION_CONNECTION: GlobalSignal<
    LoadState<Option<IntegrationConnection>>,
> = Signal::global(|| LoadState::None);
pub static TASK_SERVICE_INTEGRATION_CONNECTIONS: GlobalSignal<
    LoadState<Vec<IntegrationConnection>>,
> = Signal::global(|| LoadState::None);

#[expect(
    clippy::too_many_arguments,
    reason = "takes each signal and coroutine it updates, as the other Dioxus service coroutines do"
)]
pub async fn integration_connnection_service(
    mut rx: UnboundedReceiver<IntegrationConnectionCommand>,
    app_config: ReadSignal<Option<AppConfig>>,
    integration_connections: Signal<Option<Vec<IntegrationConnection>>>,
    task_service_integration_connection: Signal<LoadState<Option<IntegrationConnection>>>,
    ui_model: Signal<UniversalInboxUIModel>,
    toast_service: Coroutine<ToastCommand>,
    notification_service: Coroutine<NotificationCommand>,
    task_service: Coroutine<TaskCommand>,
) {
    loop {
        let msg = rx.next().await;
        match msg {
            Some(IntegrationConnectionCommand::Refresh) => {
                if let Err(error) = refresh_integration_connection(
                    integration_connections,
                    task_service_integration_connection,
                    app_config,
                    ui_model,
                    &notification_service,
                    &task_service,
                )
                .await
                {
                    error!("An error occurred while refreshing integration connections: {error:?}");
                }
            }
            Some(IntegrationConnectionCommand::CreateIntegrationConnection(
                integration_provider_kind,
            )) => {
                match create_integration_connection(
                    integration_provider_kind,
                    integration_connections,
                    app_config,
                    ui_model,
                )
                .await
                {
                    Ok(integration_connection) => sync_integration_connection(
                        &integration_connection,
                        &notification_service,
                        &task_service,
                    ),
                    Err(error) => {
                        error!(
                            "An error occurred while connecting with {integration_provider_kind}: {error:?}"
                        );
                        toast_service.send(ToastCommand::Push(Toast {
                            kind: ToastKind::Failure,
                            message: format!("An error occurred while connecting with {integration_provider_kind}. Please, retry 🙏 If the issue keeps happening, please contact our support."),
                            timeout: Some(10_000),
                            ..Default::default()
                        }));
                    }
                }
            }
            Some(IntegrationConnectionCommand::UpdateIntegrationConnectionConfig(
                integration_connection,
                config,
            )) => {
                match update_integration_connection_config(
                    integration_connection.id,
                    config,
                    integration_connections,
                    task_service_integration_connection,
                    app_config,
                    ui_model,
                    &notification_service,
                    &task_service,
                )
                .await
                {
                    Ok(()) => sync_integration_connection(
                        &integration_connection,
                        &notification_service,
                        &task_service,
                    ),
                    Err(error) => {
                        error!(
                            "An error occurred while updating integration connection {} configuration: {error:?}",
                            integration_connection.id
                        );
                        toast_service.send(ToastCommand::Push(Toast {
                            kind: ToastKind::Failure,
                            message: format!(
                                "An error occurred while updating integration connection {}. Please, retry 🙏 If the issue keeps happening, please contact our support.",
                                integration_connection.id
                            ),
                            timeout: Some(10_000),
                            ..Default::default()
                        }));
                    }
                }
            }
            Some(IntegrationConnectionCommand::AuthenticateIntegrationConnection(
                integration_connection,
            )) => {
                match authenticate_integration_connection(
                    &integration_connection,
                    app_config,
                    ui_model,
                )
                .await
                {
                    Ok(integration_connection) => sync_integration_connection(
                        &integration_connection,
                        &notification_service,
                        &task_service,
                    ),
                    Err(_) if UPGRADE_TRIGGER.read().is_some() => {
                        // The Free-plan cap refused this connection and
                        // `call_api` already opened the upgrade modal, which is
                        // the whole message — no failure toast on top of it.
                    }
                    Err(error) => {
                        let provider_kind = integration_connection.provider.kind();
                        error!(
                            "An error occurred while authenticating with {provider_kind}: {error:?}"
                        );
                        toast_service.send(ToastCommand::Push(Toast {
                            kind: ToastKind::Failure,
                            message: format!(
                                "An error occurred while authenticating with {provider_kind}. Please, retry 🙏 If the issue keeps happening, please contact our support."
                            ),
                            timeout: Some(10_000),
                            ..Default::default()
                        }));
                    }
                }
            }
            Some(IntegrationConnectionCommand::DisconnectIntegrationConnection(
                integration_connection_id,
            )) => {
                let _result = disconnect_integration_connection(
                    integration_connection_id,
                    integration_connections,
                    task_service_integration_connection,
                    app_config,
                    ui_model,
                    &notification_service,
                    &task_service,
                )
                .await;
            }
            Some(IntegrationConnectionCommand::ReconnectIntegrationConnection(
                integration_connection,
            )) => {
                match reconnect_integration_connection(
                    &integration_connection,
                    integration_connections,
                    task_service_integration_connection,
                    app_config,
                    ui_model,
                    &notification_service,
                    &task_service,
                )
                .await
                {
                    Ok(integration_connection) => sync_integration_connection(
                        &integration_connection,
                        &notification_service,
                        &task_service,
                    ),
                    Err(error) => {
                        let provider_kind = integration_connection.provider.kind();
                        error!(
                            "An error occurred while reconnecting with {provider_kind}: {error:?}"
                        );
                        toast_service.send(ToastCommand::Push(Toast {
                            kind: ToastKind::Failure,
                            message: format!(
                                "An error occurred while reconnecting with {provider_kind}. Please, retry 🙏 If the issue keeps happening, please contact our support."
                            ),
                            timeout: Some(10_000),
                            ..Default::default()
                        }));
                    }
                }
            }
            None => {}
        }
    }
}

async fn refresh_integration_connection(
    mut integration_connections: Signal<Option<Vec<IntegrationConnection>>>,
    mut task_service_integration_connection_ref: Signal<LoadState<Option<IntegrationConnection>>>,
    app_config: ReadSignal<Option<AppConfig>>,
    mut ui_model: Signal<UniversalInboxUIModel>,
    notification_service: &Coroutine<NotificationCommand>,
    task_service: &Coroutine<TaskCommand>,
) -> Result<()> {
    let api_base_url = get_api_base_url(app_config)?;

    let new_integration_connections: Vec<IntegrationConnection> = call_api(
        Method::GET,
        &api_base_url,
        "integration-connections",
        // random type as we don't care about the body's type
        None::<i32>,
        Some(ui_model),
    )
    .await?;

    let task_service_integration_connections: Vec<IntegrationConnection> =
        new_integration_connections
            .iter()
            .filter(|c| c.is_connected_task_service())
            .cloned()
            .collect();
    ui_model.write().is_task_actions_enabled = !task_service_integration_connections.is_empty();
    *task_service_integration_connection_ref.write() =
        LoadState::Loaded(task_service_integration_connections.first().cloned());
    *TASK_SERVICE_INTEGRATION_CONNECTIONS.write() =
        LoadState::Loaded(task_service_integration_connections);

    let was_syncing = ui_model.read().is_syncing_notifications || ui_model.read().is_syncing_tasks;
    ui_model.write().is_syncing_notifications = new_integration_connections
        .iter()
        .any(|c| c.is_syncing_notifications());
    ui_model.write().is_syncing_tasks = new_integration_connections
        .iter()
        .any(|c| c.is_syncing_tasks());

    if was_syncing
        && !(ui_model.read().is_syncing_notifications || ui_model.read().is_syncing_tasks)
    {
        debug!("Sync completed, refreshing notifications");
        notification_service.send(NotificationCommand::Refresh);
        task_service.send(TaskCommand::RefreshSyncedTasks);
    }

    *integration_connections.write() = Some(new_integration_connections);

    Ok(())
}

async fn create_integration_connection(
    integration_provider_kind: IntegrationProviderKind,
    mut integration_connections: Signal<Option<Vec<IntegrationConnection>>>,
    app_config: ReadSignal<Option<AppConfig>>,
    ui_model: Signal<UniversalInboxUIModel>,
) -> Result<IntegrationConnection> {
    let api_base_url = get_api_base_url(app_config)?;

    debug!("Creating new integration connection for {integration_provider_kind}");

    // `call_api` centralizes 402 handling (a Free-plan limit pops the global
    // upgrade modal) along with the version check and auth-state bookkeeping.
    let new_connection: IntegrationConnection = call_api(
        Method::POST,
        &api_base_url,
        "integration-connections",
        Some(IntegrationConnectionCreation {
            provider_kind: integration_provider_kind,
        }),
        Some(ui_model),
    )
    .await?;

    {
        let mut integration_connections = integration_connections.write();
        if let Some(integration_connections) = integration_connections.as_mut() {
            integration_connections.push(new_connection.clone());
        } else {
            *integration_connections = Some(vec![new_connection.clone()]);
        }
    }

    authenticate_integration_connection(&new_connection, app_config, ui_model).await
}

/// `GET /oauth/authorize-url/{id}` response: where to send the browser next.
#[derive(Deserialize)]
struct AuthorizationUrlResponse {
    authorization_url: Url,
}

async fn authenticate_integration_connection(
    integration_connection: &IntegrationConnection,
    app_config: ReadSignal<Option<AppConfig>>,
    ui_model: Signal<UniversalInboxUIModel>,
) -> Result<IntegrationConnection> {
    let provider_kind = integration_connection.provider.kind();

    debug!(
        "Authenticating integration_connection {} for {provider_kind}",
        integration_connection.id
    );

    // Ask for the provider URL over the API *before* navigating, so a refusal
    // stays inside the SPA: `call_api` turns a Free-plan 402 into the upgrade
    // modal and we never navigate at all.
    let response: AuthorizationUrlResponse = call_api(
        Method::GET,
        &get_api_base_url(app_config)?,
        &format!("oauth/authorize-url/{}", integration_connection.id),
        None::<i32>,
        Some(ui_model),
    )
    .await?;

    web_sys::window()
        .ok_or_else(|| anyhow!("No window object"))?
        .location()
        .set_href(response.authorization_url.as_str())
        .map_err(|_| anyhow!("Failed to redirect to OAuth authorization URL"))?;
    // Return the connection as-is; the page will navigate away
    Ok(integration_connection.clone())
}

async fn disconnect_integration_connection(
    integration_connection_id: IntegrationConnectionId,
    integration_connections: Signal<Option<Vec<IntegrationConnection>>>,
    task_service_integration_connection: Signal<LoadState<Option<IntegrationConnection>>>,
    app_config: ReadSignal<Option<AppConfig>>,
    ui_model: Signal<UniversalInboxUIModel>,
    notification_service: &Coroutine<NotificationCommand>,
    task_service: &Coroutine<TaskCommand>,
) -> Result<()> {
    let api_base_url = get_api_base_url(app_config)?;

    debug!("Disconnecting integration connection {integration_connection_id}");
    let result: IntegrationConnection = call_api(
        Method::DELETE,
        &api_base_url,
        &format!("integration-connections/{integration_connection_id}"),
        // random type as we don't care about the body's type
        None::<i32>,
        Some(ui_model),
    )
    .await?;

    update_integration_connection_status(
        result.id,
        result.status,
        result.failure_message,
        integration_connections,
    );

    refresh_integration_connection(
        integration_connections,
        task_service_integration_connection,
        app_config,
        ui_model,
        notification_service,
        task_service,
    )
    .await
}

async fn reconnect_integration_connection(
    integration_connection: &IntegrationConnection,
    integration_connections: Signal<Option<Vec<IntegrationConnection>>>,
    task_service_integration_connection: Signal<LoadState<Option<IntegrationConnection>>>,
    app_config: ReadSignal<Option<AppConfig>>,
    ui_model: Signal<UniversalInboxUIModel>,
    notification_service: &Coroutine<NotificationCommand>,
    task_service: &Coroutine<TaskCommand>,
) -> Result<IntegrationConnection> {
    disconnect_integration_connection(
        integration_connection.id,
        integration_connections,
        task_service_integration_connection,
        app_config,
        ui_model,
        notification_service,
        task_service,
    )
    .await?;

    authenticate_integration_connection(integration_connection, app_config, ui_model).await
}

fn update_integration_connection_status(
    integration_connection_id: IntegrationConnectionId,
    status: IntegrationConnectionStatus,
    failure_message: Option<String>,
    mut integration_connections: Signal<Option<Vec<IntegrationConnection>>>,
) {
    debug!("Updating integration connection {integration_connection_id} status with {status}");
    if let Some(integration_connections) = integration_connections.write().as_mut()
        && let Some(integration_connection) = integration_connections
            .iter_mut()
            .find(|integration_connection| integration_connection.id == integration_connection_id)
    {
        integration_connection.status = status;
        integration_connection.failure_message = failure_message;
    }
}

fn sync_integration_connection(
    integration_connection: &IntegrationConnection,
    notification_service: &Coroutine<NotificationCommand>,
    task_service: &Coroutine<TaskCommand>,
) {
    if integration_connection.is_connected() {
        if let Ok(source) = integration_connection.provider.kind().try_into() {
            notification_service.send(NotificationCommand::Sync(Some(source)));
        }
        if let Ok(source) = integration_connection.provider.kind().try_into() {
            task_service.send(TaskCommand::Sync(Some(source)));
        }
    }
}

fn get_api_base_url(app_config: ReadSignal<Option<AppConfig>>) -> Result<Url> {
    if let Some(app_config) = app_config.read().as_ref() {
        Ok(app_config.api_base_url.clone())
    } else {
        Err(anyhow!("Application not yet loaded, it is unexpected."))
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "takes each signal and coroutine it updates, as the other Dioxus service coroutines do"
)]
async fn update_integration_connection_config(
    integration_connection_id: IntegrationConnectionId,
    config: IntegrationConnectionConfig,
    integration_connections: Signal<Option<Vec<IntegrationConnection>>>,
    task_service_integration_connection: Signal<LoadState<Option<IntegrationConnection>>>,
    app_config: ReadSignal<Option<AppConfig>>,
    ui_model: Signal<UniversalInboxUIModel>,
    notification_service: &Coroutine<NotificationCommand>,
    task_service: &Coroutine<TaskCommand>,
) -> Result<()> {
    let api_base_url = get_api_base_url(app_config)?;

    debug!("Updating integration connection {integration_connection_id} configuration: {config:?}");
    let _: IntegrationConnectionConfig = call_api(
        Method::PUT,
        &api_base_url,
        &format!("integration-connections/{integration_connection_id}/config"),
        Some(config),
        Some(ui_model),
    )
    .await?;

    refresh_integration_connection(
        integration_connections,
        task_service_integration_connection,
        app_config,
        ui_model,
        notification_service,
        task_service,
    )
    .await?;

    Ok(())
}
