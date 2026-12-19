use std::sync::Arc;

use actix_web::{
    HttpResponse, Scope,
    http::header::{self, CacheDirective},
    web,
};
use anyhow::Context;
use serde::Deserialize;
use tokio::sync::RwLock;
use url::Url;
use uuid::Uuid;

use universal_inbox::{
    context::{AttachableKind, AttachmentId, ContextId},
    task::TaskId,
};

use crate::{
    middlewares::jwt_auth::Authenticated,
    routes::authenticated_user_id,
    universal_inbox::{UniversalInboxError, task::service::TaskService},
    utils::jwt::Claims,
};

pub fn scope() -> Scope {
    web::scope("/attachments").service(
        web::resource("/{attachment_id}")
            .route(web::patch().to(patch_attachment))
            .route(web::delete().to(delete_attachment)),
    )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddAttachmentRequest {
    url: Url,
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReorderAttachmentsRequest {
    /// Every attachment of the context or task, exactly once, in the new order
    ids: Vec<AttachmentId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchAttachmentRequest {
    /// Absent: unchanged; `null`: no title
    #[serde(default, with = "::serde_with::rust::double_option")]
    title: Option<Option<String>>,
    url: Option<Url>,
    /// `0`: first; past the end: last
    position: Option<usize>,
}

async fn add_attachment(
    attached_to: (AttachableKind, Uuid),
    request: AddAttachmentRequest,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;

    let attachment = task_service
        .read()
        .await
        .add_attachment(user_id, attached_to, request.url, request.title)
        .await?;

    Ok(HttpResponse::Created()
        .content_type("application/json")
        .body(serde_json::to_string(&attachment).context("Cannot serialize attachment")?))
}

async fn list_attachments(
    attached_to: (AttachableKind, Uuid),
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;
    let (kind, id) = attached_to;

    let service = task_service.read().await;
    let mut transaction = service.begin().await.context(format!(
        "Failed to create new transaction while listing the attachments of {kind} {id}"
    ))?;
    let attachments = service
        .list_attachments(&mut transaction, user_id, attached_to)
        .await?;

    Ok(HttpResponse::Ok()
        .content_type("application/json")
        .insert_header(header::CacheControl(vec![
            CacheDirective::Private,
            CacheDirective::NoStore,
        ]))
        .body(serde_json::to_string(&attachments).context("Cannot serialize attachments")?))
}

async fn reorder_attachments(
    attached_to: (AttachableKind, Uuid),
    request: ReorderAttachmentsRequest,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;
    let (kind, id) = attached_to;

    let service = task_service.read().await;
    let mut transaction = service.begin().await.context(format!(
        "Failed to create new transaction while reordering the attachments of {kind} {id}"
    ))?;
    service
        .reorder_attachments(&mut transaction, user_id, attached_to, &request.ids)
        .await?;
    transaction.commit().await.context(format!(
        "Failed to commit while reordering the attachments of {kind} {id}"
    ))?;

    Ok(HttpResponse::NoContent().finish())
}

/// Attach a link to a context
pub async fn add_context_attachment(
    path: web::Path<ContextId>,
    request: web::Json<AddAttachmentRequest>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    add_attachment(
        (AttachableKind::Context, path.into_inner().0),
        request.into_inner(),
        task_service,
        authenticated,
    )
    .await
}

/// Attach a link to a task
pub async fn add_task_attachment(
    path: web::Path<TaskId>,
    request: web::Json<AddAttachmentRequest>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    add_attachment(
        (AttachableKind::Task, path.into_inner().0),
        request.into_inner(),
        task_service,
        authenticated,
    )
    .await
}

/// The attachments of a context, in their order
pub async fn list_context_attachments(
    path: web::Path<ContextId>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    list_attachments(
        (AttachableKind::Context, path.into_inner().0),
        task_service,
        authenticated,
    )
    .await
}

/// The attachments of a task, in their order
pub async fn list_task_attachments(
    path: web::Path<TaskId>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    list_attachments(
        (AttachableKind::Task, path.into_inner().0),
        task_service,
        authenticated,
    )
    .await
}

/// Give the attachments of a context a new order
pub async fn reorder_context_attachments(
    path: web::Path<ContextId>,
    request: web::Json<ReorderAttachmentsRequest>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    reorder_attachments(
        (AttachableKind::Context, path.into_inner().0),
        request.into_inner(),
        task_service,
        authenticated,
    )
    .await
}

/// Give the attachments of a task a new order
pub async fn reorder_task_attachments(
    path: web::Path<TaskId>,
    request: web::Json<ReorderAttachmentsRequest>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    reorder_attachments(
        (AttachableKind::Task, path.into_inner().0),
        request.into_inner(),
        task_service,
        authenticated,
    )
    .await
}

/// Change the title, the url or the position of an attachment
pub async fn patch_attachment(
    path: web::Path<AttachmentId>,
    request: web::Json<PatchAttachmentRequest>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;
    let request = request.into_inner();

    let attachment = task_service
        .read()
        .await
        .update_attachment(
            user_id,
            path.into_inner(),
            request.title,
            request.url,
            request.position,
        )
        .await?;

    Ok(HttpResponse::Ok()
        .content_type("application/json")
        .body(serde_json::to_string(&attachment).context("Cannot serialize attachment")?))
}

pub async fn delete_attachment(
    path: web::Path<AttachmentId>,
    task_service: web::Data<Arc<RwLock<TaskService>>>,
    authenticated: Authenticated<Claims>,
) -> Result<HttpResponse, UniversalInboxError> {
    let user_id = authenticated_user_id(&authenticated)?;
    let attachment_id = path.into_inner();

    let service = task_service.read().await;
    let mut transaction = service.begin().await.context(format!(
        "Failed to create new transaction while deleting attachment {attachment_id}"
    ))?;
    service
        .remove_attachment(&mut transaction, user_id, attachment_id)
        .await?;
    transaction.commit().await.context(format!(
        "Failed to commit while deleting attachment {attachment_id}"
    ))?;

    Ok(HttpResponse::NoContent().finish())
}
