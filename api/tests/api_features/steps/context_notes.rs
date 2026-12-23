use cucumber::{given, then, when};
use pretty_assertions::assert_eq;
use serde_json::json;
use sqlx::Row;

use universal_inbox::{
    audit::{AuditActor, AuditUserChannel},
    context::{
        ContextId, ContextStatusChange, NOTE_BACKEND_LOCAL, NOTE_BODY_MAX_BYTES, Note, NoteBackend,
    },
    user::UserId,
};
use universal_inbox_api::{
    repository::context::ContextRepository, universal_inbox::UniversalInboxError,
};

use crate::{
    helpers::{auth::authenticate_user, set_audit_actor},
    state::NoteOutcome,
    steps::todoist_project_contexts::context_named,
    world::ApiWorld,
};

pub(super) fn sample(name: &str) -> String {
    match name {
        "empty" => String::new(),
        "trailing newline" => "# Title\n\n- one\n".to_string(),
        "windows newlines" => "line 1\r\nline 2\r\n".to_string(),
        "emoji" => "Café ☕ 日本語 👩‍💻\n".to_string(),
        "markdown" => "# Plan\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n- [x] done\n\n```rust\nfn main() {}\n```\n"
            .to_string(),
        "raw html" => "<script>alert(1)</script>\n<b>x</b>\n".to_string(),
        "the size limit" => "a".repeat(NOTE_BODY_MAX_BYTES),
        "over the size limit" => "a".repeat(NOTE_BODY_MAX_BYTES + 1),
        other => panic!("Unknown note sample {other:?}"),
    }
}

async fn read_note(world: &mut ApiWorld, user_id: UserId, context_id: ContextId) -> Note {
    try_read_note(world, user_id, context_id).await.unwrap()
}

async fn try_read_note(
    world: &mut ApiWorld,
    user_id: UserId,
    context_id: ContextId,
) -> Result<Note, UniversalInboxError> {
    let app = world.app.get().await;
    let service = app.task_service.read().await;
    let mut transaction = app.repository.begin().await.unwrap();
    service
        .get_note(&mut transaction, user_id, context_id)
        .await
}

async fn save_note(
    world: &mut ApiWorld,
    user_id: UserId,
    context_id: ContextId,
    body: &str,
) -> Result<Note, UniversalInboxError> {
    let app = world.app.get().await;
    let service = app.task_service.read().await;
    let mut transaction = app.repository.begin().await.unwrap();
    set_audit_actor(
        &mut transaction,
        &AuditActor::User {
            via: AuditUserChannel::Web,
        },
    )
    .await;
    let note = service
        .update_note(&mut transaction, user_id, context_id, body)
        .await?;
    transaction.commit().await.unwrap();
    Ok(note)
}

fn record(world: &mut ApiWorld, result: &Result<Note, UniversalInboxError>) {
    world.context_notes.last_outcome = Some(match result {
        Ok(_) => NoteOutcome::Saved,
        Err(UniversalInboxError::InvalidInputData { .. }) => NoteOutcome::InvalidInput,
        Err(UniversalInboxError::ItemNotFound(_)) => NoteOutcome::NotFound,
        Err(err) => panic!("Unexpected error: {err:?}"),
    });
}

#[given(expr = "I save the note of the context {string} with the sample {string}")]
#[when(expr = "I save the note of the context {string} with the sample {string}")]
async fn i_save_the_note(world: &mut ApiWorld, name: String, sample_name: String) {
    let user_id = world.user().id;
    let context = context_named(world, &name).await;
    let result = save_note(world, user_id, context.id, &sample(&sample_name)).await;
    record(world, &result);
}

#[then(expr = "the note of the context {string} reads back as the sample {string}")]
async fn the_note_reads_back(world: &mut ApiWorld, name: String, sample_name: String) {
    let user_id = world.user().id;
    let context = context_named(world, &name).await;
    let note = read_note(world, user_id, context.id).await;
    assert_eq!(note.body, sample(&sample_name));
    assert_eq!(note.backend, NoteBackend::Local);
    assert_eq!(note.id, context.note_id);
}

#[then(expr = "the note of the context {string} is empty and local")]
async fn the_note_is_empty_and_local(world: &mut ApiWorld, name: String) {
    let user_id = world.user().id;
    let context = context_named(world, &name).await;
    let note = read_note(world, user_id, context.id).await;
    assert_eq!(note.body, "");
    assert_eq!(note.backend, NoteBackend::Local);
    assert_eq!(note.id, context.note_id);
    assert_eq!(NOTE_BACKEND_LOCAL, "Local");
}

#[when(expr = "the context {string} becomes {word}")]
async fn the_context_changes_status(world: &mut ApiWorld, name: String, status: String) {
    let change = match status.as_str() {
        "archived" => ContextStatusChange::Archive,
        "tombstoned" => ContextStatusChange::Tombstone,
        other => panic!("Unknown status {other:?}"),
    };
    let context = context_named(world, &name).await;
    let app = world.app.get().await;
    let mut transaction = app.repository.begin().await.unwrap();
    set_audit_actor(
        &mut transaction,
        &AuditActor::User {
            via: AuditUserChannel::Web,
        },
    )
    .await;
    app.repository
        .update_context_status(&mut transaction, context.id, change)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

#[then("saving the note was refused as invalid input")]
fn saving_was_refused(world: &mut ApiWorld) {
    assert_eq!(
        world.context_notes.last_outcome,
        Some(NoteOutcome::InvalidInput)
    );
}

#[when(expr = "another user reads the note of my context {string}")]
async fn another_user_reads(world: &mut ApiWorld, name: String) {
    let context = context_named(world, &name).await;
    let other_user_id = other_user(world).await;
    let result = try_read_note(world, other_user_id, context.id).await;
    record(world, &result);
}

#[when(expr = "another user saves the note of my context {string}")]
async fn another_user_saves(world: &mut ApiWorld, name: String) {
    let context = context_named(world, &name).await;
    let other_user_id = other_user(world).await;
    let result = save_note(world, other_user_id, context.id, "not yours").await;
    record(world, &result);
}

#[when(expr = "another user saves an oversized note in my context {string}")]
async fn another_user_saves_an_oversized_note(world: &mut ApiWorld, name: String) {
    let context = context_named(world, &name).await;
    let other_user_id = other_user(world).await;
    let result = save_note(
        world,
        other_user_id,
        context.id,
        &sample("over the size limit"),
    )
    .await;
    record(world, &result);
}

async fn other_user(world: &mut ApiWorld) -> UserId {
    let app = world.app.get().await;
    let (_, user) = authenticate_user(app, "5678", "Jane", "Doe", "jane@example.com").await;
    user.id
}

#[then("a context stored without a note is refused")]
async fn a_context_without_a_note_is_refused(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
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
    .bind(uuid::Uuid::new_v4())
    .bind(user_id.0)
    .bind(uuid::Uuid::new_v4())
    .execute(&mut *transaction)
    .await
    .unwrap();
    let error = transaction.commit().await.unwrap_err();
    assert!(
        error.to_string().contains("context_note_id_fkey"),
        "Unexpected commit error: {error}"
    );
}

#[then("the note was not found")]
fn the_note_was_not_found(world: &mut ApiWorld) {
    assert_eq!(
        world.context_notes.last_outcome,
        Some(NoteOutcome::NotFound)
    );
}

#[then(expr = "the audit log of the context {string} records the note as set, without its body")]
async fn the_audit_log_has_no_body(world: &mut ApiWorld, name: String) {
    let context = context_named(world, &name).await;
    let app = world.app.get().await;
    let rows = sqlx::query(
        "SELECT params::TEXT AS params FROM audit_event WHERE related_entity_id = $1 AND action = 'Updated' AND params->>'resource' = 'Note'",
    )
    .bind(context.id.0)
    .fetch_all(&*app.repository.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    let params: serde_json::Value =
        serde_json::from_str(&rows[0].get::<String, _>("params")).unwrap();
    assert_eq!(params, json!({ "resource": "Note", "body_present": true }));
}
