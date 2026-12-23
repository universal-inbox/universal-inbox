use std::sync::Arc;

use crate::middlewares::jwt_auth::Authenticated;
use crate::observability::attr;
use actix_http::body::BoxBody;
use actix_web::{
    HttpResponse, Scope,
    http::header::{self, CacheDirective},
    web,
};
use anyhow::Context;

use serde::Deserialize;
use serde_json::json;
use tokio::sync::RwLock;
use tracing::warn;
use validator::Validate;

use universal_inbox::{
    Page,
    integration_connection::provider::IntegrationProviderKind,
    task::{
        ProjectSummary, Task, TaskId, TaskStatus, TaskSummary, service::SyncTasksParameters,
        service::TaskPatch,
    },
    user::UserId,
};

use crate::{
    jobs::JobStorage,
    routes::attachment,
    universal_inbox::{
        UniversalInboxError, UpdateStatus,
        integration_connection::service::IntegrationConnectionService, task::service::TaskService,
    },
    utils::{
        jwt::Claims,
        rate_limit::{UserRateLimiters, check_user_rate_limit},
    },
};

pub fn scope() -> Scope {
    web::scope("/tasks")
        .route("/sync", web::post().to(sync_tasks))
        .route("/search", web::get().to(search_tasks))
        .service(
            web::resource("")
                .name("tasks")
                .route(web::get().to(list_tasks)),
        )
        .service(
            web::resource("/{task_id}")
                .route(web::get().to(get_task))
                .route(web::patch().to(patch_task)),
        )
        .service(
            web::resource("/{task_id}/attachments")
                .route(web::get().to(attachment::list_task_attachments))
                .route(web::post().to(attachment::add_task_attachment)),
        )
        .route(
            "/{task_id}/attachments/order",
            web::put().to(attachment::reorder_task_attachments),
        )
        .service(web::scope("/projects").route("/search", web::get().to(search_projects)))
}

#[derive(Debug, Deserialize)]
pub struct ListTaskRequest {
    status: TaskStatus,
    only_synced_tasks: Option<bool>,
    trigger_sync: Option<bool>,
}

pub async fn list_tasks(
    list_task_request: web::Query<ListTaskRequest>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    integration_connection_service: web::Data<Arc<RwLock<IntegrationConnectionService>>>,
    authenticated: Authenticated<Claims>,
    job_storage: web::Data<JobStorage>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated
        .claims
        .sub
        .parse::<UserId>()
        .context("Wrong user ID format")?;

    let service = task_service.read().await;
    let mut transaction = service
        .begin()
        .await
        .context("Failed to create new transaction while listing tasks")?;
    let tasks_page: Page<Task> = service
        .list_tasks(
            &mut transaction,
            list_task_request.status,
            list_task_request.only_synced_tasks.unwrap_or_default(),
            user_id,
        )
        .await?;
    transaction
        .commit()
        .await
        .context("Failed to commit while listing tasks")?;

    if list_task_request.trigger_sync.unwrap_or(true) {
        // Scheduling runs after this transaction has committed, in its own short
        // transaction — see IntegrationConnectionService::schedule_due_syncs. Best-effort:
        // a failure here must never turn a successful tasks page fetch into a 500.
        let mut storage = job_storage.as_ref().clone();
        if let Err(error) = integration_connection_service
            .read()
            .await
            .schedule_due_syncs(user_id, &mut storage)
            .await
        {
            warn!(
                ?error,
                { attr::USER_ID } = %user_id,
                "Failed to schedule integration syncs while listing tasks; serving tasks anyway"
            );
        }
    }

    Ok(HttpResponse::Ok()
        .content_type("application/json")
        .body(serde_json::to_string(&tasks_page).context("Cannot serialize tasks")?))
}

#[derive(Debug, Deserialize)]
pub struct SearchTaskRequest {
    matches: Option<String>,
    provider_kind: Option<IntegrationProviderKind>,
}

pub async fn search_tasks(
    search_task_request: web::Query<SearchTaskRequest>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated
        .claims
        .sub
        .parse::<UserId>()
        .context("Wrong user ID format")?;

    let Some(matches) = &search_task_request.matches else {
        return Ok(HttpResponse::Ok()
            .content_type("application/json")
            .insert_header(header::CacheControl(vec![
                CacheDirective::Private,
                CacheDirective::MaxAge(600u32),
            ]))
            .body("[]"));
    };

    let service = task_service.read().await;
    let mut transaction = service
        .begin()
        .await
        .context("Failed to create new transaction while listing tasks")?;
    let tasks: Vec<TaskSummary> = service
        .search_tasks(
            &mut transaction,
            matches,
            search_task_request.provider_kind,
            user_id,
        )
        .await?;

    Ok(HttpResponse::Ok()
        .content_type("application/json")
        .body(serde_json::to_string(&tasks).context("Cannot serialize tasks")?))
}

pub async fn get_task(
    path: web::Path<TaskId>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated
        .claims
        .sub
        .parse::<UserId>()
        .context("Wrong user ID format")?;
    let task_id = path.into_inner();
    let service = task_service.read().await;
    let mut transaction = service
        .begin()
        .await
        .context("Failed to create new transaction while getting task")?;

    match service.get_task(&mut transaction, task_id, user_id).await? {
        Some(task) => Ok(HttpResponse::Ok()
            .content_type("application/json")
            .body(serde_json::to_string(&task).context("Cannot serialize task")?)),
        None => Ok(HttpResponse::NotFound()
            .content_type("application/json")
            .body(BoxBody::new(
                json!({ "message": format!("Cannot find task {task_id}") }).to_string(),
            ))),
    }
}

pub async fn sync_tasks(
    params: web::Json<SyncTasksParameters>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    integration_connection_service: web::Data<Arc<RwLock<IntegrationConnectionService>>>,
    authenticated: Authenticated<Claims>,
    storage: web::Data<JobStorage>,
    user_rate_limiters: web::Data<UserRateLimiters>,
) -> Result<HttpResponse, UniversalInboxError> {
    let source = params.source;
    let mut storage = storage.as_ref().clone();

    // Authentication is mandatory: this route used to accept anonymous
    // requests and then scheduled a sync of every user's connections. The
    // all-users sync stays available to operators through the CLI
    // (`sync-notifications` / `sync-tasks` commands).
    let user_id = authenticated
        .claims
        .sub
        .parse::<UserId>()
        .context("Wrong user ID format")?;
    check_user_rate_limit(&user_rate_limiters.sync, user_id)?;
    if params.asynchronous.unwrap_or(true) {
        let service = integration_connection_service.read().await;
        let mut transaction = service
            .begin()
            .await
            .context("Failed to create new transaction while triggering tasks sync")?;
        service
            .schedule_tasks_sync_status(&mut transaction, source.map(Into::into), Some(user_id))
            .await?;
        transaction
            .commit()
            .await
            .context("Failed to commit while triggering tasks sync")?;
        // Push the job only after the scheduling transaction has committed and
        // released its row lock(s) — the Redis push retries with backoff and must
        // never hold a Postgres lock open for that long.
        service
            .push_sync_tasks_job(&mut storage, source, Some(user_id))
            .await?;
        Ok(HttpResponse::Created().finish())
    } else {
        let service = task_service.read().await;

        let tasks = if let Some(source) = source {
            service
                .sync_tasks_with_transaction(source, user_id, false)
                .await?
        } else {
            service.sync_all_tasks(user_id, false).await?
        };
        Ok(HttpResponse::Ok()
            .content_type("application/json")
            .body(serde_json::to_string(&tasks).context("Cannot serialize tasks")?))
    }
}

pub async fn patch_task(
    path: web::Path<TaskId>,
    patch: web::Json<TaskPatch>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated
        .claims
        .sub
        .parse::<UserId>()
        .context("Wrong user ID format")?;
    let task_id = path.into_inner();
    let task_patch = patch.into_inner();
    task_patch
        .validate()
        .map_err(UniversalInboxError::InvalidParameters)?;
    let service = task_service.read().await;
    let mut transaction = service
        .begin()
        .await
        .context(format!("Failed to patch task {task_id}"))?;

    let updated_task = service
        .patch_task(&mut transaction, task_id, &task_patch, user_id)
        .await?;

    transaction
        .commit()
        .await
        .context(format!("Failed to commit while patching task {task_id}"))?;

    match updated_task {
        UpdateStatus {
            updated: true,
            result: Some(task),
        } => Ok(HttpResponse::Ok()
            .content_type("application/json")
            .body(serde_json::to_string(&task).context("Cannot serialize task")?)),
        UpdateStatus {
            updated: false,
            result: Some(_),
        } => Ok(HttpResponse::NotModified().finish()),
        UpdateStatus {
            updated: _,
            result: None,
        } => Ok(HttpResponse::NotFound()
            .content_type("application/json")
            .body(BoxBody::new(
                json!({ "message": format!("Cannot update unknown task {task_id}") }).to_string(),
            ))),
    }
}

#[derive(Debug, Deserialize)]
pub struct SearchProjectRequest {
    matches: Option<String>,
    provider_kind: Option<IntegrationProviderKind>,
}

pub async fn search_projects(
    search_project_request: web::Query<SearchProjectRequest>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated
        .claims
        .sub
        .parse::<UserId>()
        .context("Wrong user ID format")?;

    let Some(matches) = &search_project_request.matches else {
        return Ok(HttpResponse::Ok()
            .content_type("application/json")
            .insert_header(header::CacheControl(vec![
                CacheDirective::Private,
                CacheDirective::MaxAge(600u32),
            ]))
            .body("[]"));
    };

    let provider_kind = search_project_request
        .provider_kind
        .unwrap_or(IntegrationProviderKind::Todoist);

    let service = task_service.read().await;
    let mut transaction = service
        .begin()
        .await
        .context("Failed to create new transaction while listing tasks")?;

    let task_projects: Vec<ProjectSummary> = service
        .search_projects(&mut transaction, matches, user_id, provider_kind)
        .await?;

    Ok(HttpResponse::Ok()
        .content_type("application/json")
        .insert_header(header::CacheControl(vec![
            CacheDirective::Private,
            CacheDirective::MaxAge(10u32),
        ]))
        .body(serde_json::to_string(&task_projects).context("Cannot serialize task projects")?))
}
