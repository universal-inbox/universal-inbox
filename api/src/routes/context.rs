use std::sync::Arc;

use actix_web::{
    HttpResponse, Scope,
    http::header::{self, CacheDirective},
    web,
};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use universal_inbox::{
    context::{
        ContextId, ContextSearchPurpose, ContextSearchResult, ContextStatus, ContextStatusChange,
        NOTE_BODY_MAX_BYTES,
    },
    integration_connection::provider::IntegrationProviderKind,
};

use crate::{
    middlewares::jwt_auth::Authenticated,
    routes::{attachment, authenticated_user_id},
    universal_inbox::{UniversalInboxError, task::service::TaskService},
    utils::jwt::Claims,
};

pub fn scope() -> Scope {
    web::scope("/contexts")
        .route("/search", web::get().to(search_contexts))
        .service(
            web::resource("")
                .route(web::get().to(list_contexts))
                .route(web::post().to(create_context)),
        )
        .service(
            web::resource("/{context_id}")
                .route(web::get().to(get_context))
                .route(web::patch().to(patch_context)),
        )
        .route("/{context_id}/archive", web::post().to(archive_context))
        .route("/{context_id}/unarchive", web::post().to(unarchive_context))
        .route(
            "/{context_id}/restore",
            web::post().to(keep_context_as_local),
        )
        .service(
            web::resource("/{context_id}/note")
                // A note of NOTE_BODY_MAX_BYTES fits even when JSON escapes every byte as \uXXXX
                .app_data(web::JsonConfig::default().limit(6 * NOTE_BODY_MAX_BYTES + 1024))
                .route(web::get().to(get_note))
                .route(web::put().to(put_note)),
        )
        .service(
            web::resource("/{context_id}/attachments")
                .route(web::get().to(attachment::list_context_attachments))
                .route(web::post().to(attachment::add_context_attachment)),
        )
        .route(
            "/{context_id}/attachments/order",
            web::put().to(attachment::reorder_context_attachments),
        )
}

fn private_json<T: Serialize>(value: &T, what: &str) -> Result<HttpResponse, UniversalInboxError> {
    Ok(HttpResponse::Ok()
        .content_type("application/json")
        .insert_header(header::CacheControl(vec![
            CacheDirective::Private,
            CacheDirective::NoStore,
        ]))
        .body(serde_json::to_string(value).context(format!("Cannot serialize {what}"))?))
}

#[derive(Debug, Deserialize)]
pub struct SearchContextsRequest {
    /// Matched as a plain, case-insensitive substring on each segment of the path. Absent or
    /// empty: every context.
    matches: Option<String>,
    /// Only the contexts bound to this task manager. Absent: those of every task manager.
    provider_kind: Option<IntegrationProviderKind>,
    /// Absent: `destination`, the contexts a task can be bound to
    #[serde(default)]
    purpose: ContextSearchPurpose,
}

/// The contexts matching a search, with their path: what the project picker lists
pub async fn search_contexts(
    search_contexts_request: web::Query<SearchContextsRequest>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;
    let request = search_contexts_request.into_inner();

    let service = task_service.read().await;
    let mut transaction = service
        .begin()
        .await
        .context("Failed to create new transaction while searching contexts")?;
    let contexts: Vec<ContextSearchResult> = service
        .search_contexts(
            &mut transaction,
            request.matches.as_deref().unwrap_or_default(),
            request.provider_kind,
            request.purpose,
            user_id,
        )
        .await?;

    private_json(&contexts, "contexts")
}

#[derive(Debug, Deserialize)]
pub struct ListContextsRequest {
    /// Absent: every status
    status: Option<ContextStatus>,
}

/// The context tree, as a flat list where each context names its `parent_id`
pub async fn list_contexts(
    list_contexts_request: web::Query<ListContextsRequest>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;

    let service = task_service.read().await;
    let mut transaction = service
        .begin()
        .await
        .context("Failed to create new transaction while listing contexts")?;
    let contexts = service
        .list_contexts(&mut transaction, user_id, list_contexts_request.status)
        .await?;

    private_json(&contexts, "contexts")
}

/// One context with its attachments, its active tasks and its note
pub async fn get_context(
    path: web::Path<ContextId>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;
    let context_id = path.into_inner();

    let service = task_service.read().await;
    let mut transaction = service.begin().await.context(format!(
        "Failed to create new transaction while getting context {context_id}"
    ))?;
    let context = service
        .get_context_detail(&mut transaction, user_id, context_id)
        .await?;

    private_json(&context, "context")
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateContextRequest {
    name: String,
    /// Absent or `null`: at the root
    #[serde(default)]
    parent_id: Option<ContextId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchContextRequest {
    name: Option<String>,
    /// Absent: unchanged; `null`: to the root
    #[serde(default, with = "::serde_with::rust::double_option")]
    parent_id: Option<Option<ContextId>>,
}

/// Create a context. Under a parent synced from a provider, the project is created in the
/// provider too.
pub async fn create_context(
    request: web::Json<CreateContextRequest>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;
    let request = request.into_inner();

    let service = task_service.read().await;
    let mut transaction = service
        .begin()
        .await
        .context("Failed to create new transaction while creating a context")?;
    let context = service
        .create_context(&mut transaction, user_id, &request.name, request.parent_id)
        .await?;
    transaction
        .commit()
        .await
        .context("Failed to commit while creating a context")?;

    Ok(HttpResponse::Created()
        .content_type("application/json")
        .body(serde_json::to_string(&context).context("Cannot serialize context")?))
}

/// Rename or move a context Universal Inbox owns
pub async fn patch_context(
    path: web::Path<ContextId>,
    patch: web::Json<PatchContextRequest>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;
    let context_id = path.into_inner();
    let patch = patch.into_inner();

    let service = task_service.read().await;
    let mut transaction = service.begin().await.context(format!(
        "Failed to create new transaction while patching context {context_id}"
    ))?;
    let context = service
        .update_context(
            &mut transaction,
            user_id,
            context_id,
            patch.name.as_deref(),
            patch.parent_id,
        )
        .await?;
    transaction.commit().await.context(format!(
        "Failed to commit while patching context {context_id}"
    ))?;

    Ok(HttpResponse::Ok()
        .content_type("application/json")
        .body(serde_json::to_string(&context).context("Cannot serialize context")?))
}

async fn change_context_archive(
    context_id: ContextId,
    change: ContextStatusChange,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;

    let service = task_service.read().await;
    let mut transaction = service.begin().await.context(format!(
        "Failed to create new transaction while changing the archive of context {context_id}"
    ))?;
    let context = service
        .change_context_archive(&mut transaction, user_id, context_id, change)
        .await?;
    transaction.commit().await.context(format!(
        "Failed to commit while changing the archive of context {context_id}"
    ))?;

    Ok(HttpResponse::Ok()
        .content_type("application/json")
        .body(serde_json::to_string(&context).context("Cannot serialize context")?))
}

/// Archive a context Universal Inbox owns
pub async fn archive_context(
    path: web::Path<ContextId>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    change_context_archive(
        path.into_inner(),
        ContextStatusChange::Archive,
        task_service,
        authenticated,
    )
    .await
}

/// Unarchive a context Universal Inbox owns
pub async fn unarchive_context(
    path: web::Path<ContextId>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    change_context_archive(
        path.into_inner(),
        ContextStatusChange::Unarchive,
        task_service,
        authenticated,
    )
    .await
}

/// "Keep as local": unbind a tombstoned context into a plain local one
pub async fn keep_context_as_local(
    path: web::Path<ContextId>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;
    let context_id = path.into_inner();

    let service = task_service.read().await;
    let mut transaction = service.begin().await.context(format!(
        "Failed to create new transaction while keeping context {context_id} as local"
    ))?;
    let context = service
        .keep_context_as_local(&mut transaction, user_id, context_id)
        .await?;
    transaction.commit().await.context(format!(
        "Failed to commit while keeping context {context_id} as local"
    ))?;

    Ok(HttpResponse::Ok()
        .content_type("application/json")
        .body(serde_json::to_string(&context).context("Cannot serialize context")?))
}

/// The note of a context, whatever its status
pub async fn get_note(
    path: web::Path<ContextId>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;
    let context_id = path.into_inner();

    let service = task_service.read().await;
    let mut transaction = service.begin().await.context(format!(
        "Failed to create new transaction while getting the note of context {context_id}"
    ))?;
    let note = service
        .get_note(&mut transaction, user_id, context_id)
        .await?;

    private_json(&note, "note")
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutNoteRequest {
    /// Markdown: the whole new body
    body: String,
}

/// Replace the whole body of the note of a context
pub async fn put_note(
    path: web::Path<ContextId>,
    request: web::Json<PutNoteRequest>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;
    let context_id = path.into_inner();

    let service = task_service.read().await;
    let mut transaction = service.begin().await.context(format!(
        "Failed to create new transaction while saving the note of context {context_id}"
    ))?;
    let note = service
        .update_note(&mut transaction, user_id, context_id, &request.body)
        .await?;
    transaction.commit().await.context(format!(
        "Failed to commit while saving the note of context {context_id}"
    ))?;

    private_json(&note, "note")
}
