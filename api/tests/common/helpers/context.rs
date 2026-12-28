use std::collections::HashMap;

use chrono::{SubsecRound, Utc};
use uuid::Uuid;

use sqlx::Row;

use universal_inbox::{
    audit::{AuditActor, AuditEntityKind, AuditEvent, AuditEventFilter, AuditUserChannel},
    context::{
        Context, ContextBinding, ContextId, ContextStatus, ContextStatusChange, Note, NoteId,
    },
    integration_connection::provider::IntegrationProviderKind,
    task::{CreateOrUpdateTaskRequest, Task},
    user::UserId,
    utils::default_value::DefaultValue,
};
use universal_inbox_api::{
    repository::{
        audit_event::AuditEventRepository,
        context::ContextRepository,
        task::{TaskContextBackfill, TaskRepository},
    },
    universal_inbox::UpsertStatus,
};

use crate::helpers::{TestedApp, set_audit_actor};

pub async fn contexts_with_notes(app: &TestedApp, user_id: UserId) -> Vec<(Context, Note)> {
    let mut transaction = app.repository.begin().await.unwrap();
    let contexts = app
        .repository
        .list_contexts_for_user(&mut transaction, user_id)
        .await
        .unwrap();
    let mut with_notes = Vec::with_capacity(contexts.len());
    for context in contexts {
        let note = app
            .repository
            .get_note_for_context(&mut transaction, context.id)
            .await
            .unwrap()
            .expect("a context has a note");
        with_notes.push((context, note));
    }
    with_notes
}

pub async fn create_context(
    app: &TestedApp,
    user_id: UserId,
    name: &str,
    binding: Option<ContextBinding>,
    parent_id: Option<ContextId>,
) -> Box<Context> {
    create_context_with(app, user_id, name, binding, parent_id, false).await
}

/// The context of `provider`'s project `source_id`, mirrored as the sync would. The existing
/// context is returned when the project is already mirrored.
pub async fn mirror_project_context(
    app: &TestedApp,
    user_id: UserId,
    provider: IntegrationProviderKind,
    name: &str,
    source_id: &str,
    is_inbox: bool,
) -> Box<Context> {
    let existing = contexts_with_notes(app, user_id)
        .await
        .into_iter()
        .map(|(context, _)| context)
        .find(|context| {
            context.binding.as_ref().is_some_and(|binding| {
                binding.provider == provider && binding.source_id.0 == source_id
            })
        });
    if let Some(context) = existing {
        return Box::new(context);
    }
    let binding = ContextBinding::new(provider, source_id.into(), true).unwrap();
    create_context_with(app, user_id, name, Some(binding), None, is_inbox).await
}

async fn create_context_with(
    app: &TestedApp,
    user_id: UserId,
    name: &str,
    binding: Option<ContextBinding>,
    parent_id: Option<ContextId>,
    is_inbox: bool,
) -> Box<Context> {
    let now = Utc::now().trunc_subsecs(6);
    let context = Box::new(Context {
        id: ContextId(Uuid::new_v4()),
        user_id,
        parent_id,
        name: name.to_string(),
        binding,
        status: ContextStatus::Active,
        is_inbox,
        note_id: NoteId(Uuid::new_v4()),
        created_at: now,
        updated_at: now,
    });
    let mut transaction = app.repository.begin().await.unwrap();
    set_audit_actor(
        &mut transaction,
        &AuditActor::User {
            via: AuditUserChannel::Web,
        },
    )
    .await;
    let (created, _) = app
        .repository
        .create_context_with_note(&mut transaction, context, String::new())
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    created
}

/// The audit events of a context, oldest first
pub async fn context_audit_events(
    app: &TestedApp,
    user_id: UserId,
    context_id: ContextId,
) -> Vec<AuditEvent> {
    let mut transaction = app.repository.begin().await.unwrap();
    let page = app
        .repository
        .fetch_audit_events(
            &mut transaction,
            user_id,
            &AuditEventFilter {
                entity_kind: Some(AuditEntityKind::Context),
                entity_id: Some(context_id.0),
                ..Default::default()
            },
            None,
            100,
        )
        .await
        .unwrap();
    let mut events: Vec<AuditEvent> = page
        .content
        .into_iter()
        .filter(|event| event.entity_id == context_id.0)
        .collect();
    events.reverse();
    events
}

/// `(task id, name of its context, task.context_id)` of every task of the user
pub async fn task_bindings(app: &TestedApp, user_id: UserId) -> Vec<(Uuid, String, Uuid)> {
    sqlx::query(
        "SELECT task.id, context.name, task.context_id FROM task JOIN context ON context.id = task.context_id WHERE task.user_id = $1 ORDER BY task.id",
    )
        .bind(user_id.0)
        .fetch_all(&*app.repository.pool)
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.get("id"), row.get("name"), row.get("context_id")))
        .collect()
}

pub async fn task_audit_events_count(app: &TestedApp) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_event WHERE entity_kind = 'Task'")
        .fetch_one(&*app.repository.pool)
        .await
        .unwrap()
}

pub async fn bind_all_tasks_to_a_context(app: &TestedApp, user_id: UserId, context_id: ContextId) {
    sqlx::query("UPDATE task SET context_id = $1 WHERE user_id = $2")
        .bind(context_id.0)
        .bind(user_id.0)
        .execute(&*app.repository.pool)
        .await
        .unwrap();
}

pub async fn bind_the_context_named_to_the_project(
    app: &TestedApp,
    user_id: UserId,
    name: &str,
    source_id: &str,
) {
    sqlx::query("UPDATE context SET binding_source_id = $1 WHERE user_id = $2 AND name = $3")
        .bind(source_id)
        .bind(user_id.0)
        .bind(name)
        .execute(&*app.repository.pool)
        .await
        .unwrap();
}

pub async fn bind_tasks_to_a_context(app: &TestedApp, task_ids: &[Uuid], context_id: ContextId) {
    sqlx::query("UPDATE task SET context_id = $1 WHERE id = ANY($2)")
        .bind(context_id.0)
        .bind(task_ids)
        .execute(&*app.repository.pool)
        .await
        .unwrap();
}

pub async fn backfill_task_contexts(app: &TestedApp, user_id: UserId) -> TaskContextBackfill {
    let mut transaction = app.repository.begin().await.unwrap();
    set_audit_actor(
        &mut transaction,
        &AuditActor::User {
            via: AuditUserChannel::Web,
        },
    )
    .await;
    let result = app
        .repository
        .backfill_task_context_ids(&mut transaction, user_id, IntegrationProviderKind::Todoist)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    result
}

/// Store an update of the task that carries no context, as a sync whose context step failed does
pub async fn update_a_task_without_context(
    app: &TestedApp,
    task_id: Uuid,
) -> UpsertStatus<Box<Task>> {
    let mut transaction = app.repository.begin().await.unwrap();
    set_audit_actor(
        &mut transaction,
        &AuditActor::User {
            via: AuditUserChannel::Web,
        },
    )
    .await;
    let task = app
        .repository
        .get_one_task(&mut transaction, task_id.into())
        .await
        .unwrap()
        .unwrap();
    let status = app
        .repository
        .create_or_update_task(
            &mut transaction,
            Box::new(CreateOrUpdateTaskRequest {
                id: task.id,
                title: DefaultValue::new(task.title.clone(), None),
                body: "changed body".to_string(),
                status: task.status,
                completed_at: task.completed_at,
                priority: task.priority,
                due_at: DefaultValue::new(task.due_at.clone(), None),
                tags: task.tags.clone(),
                context_id: DefaultValue::new(task.context_id, None),
                is_recurring: task.is_recurring,
                created_at: task.created_at,
                updated_at: Utc::now(),
                kind: task.kind,
                source_item: task.source_item.clone(),
                sink_item: task.sink_item.clone(),
                user_id: task.user_id,
            }),
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    status
}

pub async fn tombstone_context(app: &TestedApp, context_id: ContextId) {
    let mut transaction = app.repository.begin().await.unwrap();
    set_audit_actor(
        &mut transaction,
        &AuditActor::User {
            via: AuditUserChannel::Web,
        },
    )
    .await;
    app.repository
        .update_context_status(&mut transaction, context_id, ContextStatusChange::Tombstone)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

pub async fn context_names(app: &TestedApp, user_id: UserId) -> HashMap<Uuid, String> {
    contexts_with_notes(app, user_id)
        .await
        .into_iter()
        .map(|(context, _)| (context.id.0, context.name))
        .collect()
}

pub async fn commit_a_context_without_note(
    app: &TestedApp,
    user_id: UserId,
) -> Result<(), sqlx::Error> {
    let mut transaction = app.repository.begin().await.unwrap();
    set_audit_actor(
        &mut transaction,
        &AuditActor::User {
            via: AuditUserChannel::Web,
        },
    )
    .await;
    sqlx::query(
        "INSERT INTO context (id, user_id, name, note_id, created_at, updated_at) VALUES ($1, $2, 'Orphan', $3, now(), now())",
    )
    .bind(Uuid::new_v4())
    .bind(user_id.0)
    .bind(Uuid::new_v4())
    .execute(&mut *transaction)
    .await
    .unwrap();
    transaction.commit().await
}

pub async fn note_audit_params(app: &TestedApp, context_id: ContextId) -> Vec<serde_json::Value> {
    sqlx::query(
        "SELECT params::TEXT AS params FROM audit_event WHERE related_entity_id = $1 AND action = 'Updated' AND params->>'resource' = 'Note'",
    )
    .bind(context_id.0)
    .fetch_all(&*app.repository.pool)
    .await
    .unwrap()
    .iter()
    .map(|row| serde_json::from_str(&row.get::<String, _>("params")).unwrap())
    .collect()
}
