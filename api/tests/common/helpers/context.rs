use chrono::{SubsecRound, Utc};
use uuid::Uuid;

use universal_inbox::{
    audit::{AuditActor, AuditEntityKind, AuditEvent, AuditEventFilter, AuditUserChannel},
    context::{Context, ContextBinding, ContextId, ContextStatus, Note, NoteId},
    user::UserId,
};
use universal_inbox_api::repository::{
    audit_event::AuditEventRepository, context::ContextRepository,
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
) -> Box<Context> {
    let now = Utc::now().trunc_subsecs(6);
    let context = Box::new(Context {
        id: ContextId(Uuid::new_v4()),
        user_id,
        parent_id: None,
        name: name.to_string(),
        binding,
        status: ContextStatus::Active,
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
