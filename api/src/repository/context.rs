use std::{collections::HashMap, str::FromStr};

use anyhow::{Context as _, anyhow};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::{Postgres, Transaction};
use url::Url;
use uuid::Uuid;

use universal_inbox::{
    context::{
        AttachableKind, Attachment, AttachmentEnrichment, AttachmentId, AttachmentKind,
        AttachmentLink, Context, ContextBinding, ContextCounts, ContextError, ContextId,
        ContextProviderInputs, ContextStatus, ContextStatusChange, MirroredProject,
        NOTE_BACKEND_LOCAL, Note, NoteBackend, NoteBackendBinding, NoteId, UpstreamProvider,
    },
    integration_connection::provider::IntegrationProviderKind,
    task::ProjectId,
    user::UserId,
};

use crate::observability::attr;
use crate::universal_inbox::{UniversalInboxError, UpsertStatus};
use crate::utils::crypto::{aad, data_keyring};

use super::Repository;

const NOTE_BODY_AAD: &str = "note.body";

#[async_trait]
pub trait ContextRepository {
    /// The only way to insert a context or a note: both rows are inserted in the same
    /// transaction (`context.note_id` is a deferred foreign key, so a commit without the note
    /// fails). The note takes the id `context.note_id` and the timestamps of the context.
    async fn create_context_with_note(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        context: Box<Context>,
        note_body: String,
    ) -> Result<(Box<Context>, Box<Note>), UniversalInboxError>;
    async fn get_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: ContextId,
    ) -> Result<Option<Context>, UniversalInboxError>;
    /// Create or rename the context mirroring the upstream project `source_id`, found on its
    /// binding `(user_id, provider, source_id)`, never on its name.
    ///
    /// - absent: created, mirrored and flat, `Archived` when `is_archived` else `Active`, with an
    ///   empty note (through `create_context_with_note`);
    /// - mirrored and the name, the archive state or the inbox flag differs: renamed, archived or
    ///   unarchived (through [`ContextStatus::apply`]) and flagged, upstream owns all three;
    /// - mirrored and `Tombstoned`: restored, the same project came back;
    /// - mirrored and all match: `Untouched`, nothing is written;
    /// - released (see [`Self::stop_mirroring_contexts`]): mirrored again, and upstream owns its
    ///   name, archive state and inbox flag again, whatever the user changed meanwhile;
    /// - otherwise not mirrored: `Untouched`.
    ///
    /// The parent and note are never changed here.
    async fn upsert_mirrored_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
        project: &MirroredProject,
    ) -> Result<UpsertStatus<Box<Context>>, UniversalInboxError>;
    /// Id of the mirrored inbox context of `provider`, if any. Read-only.
    async fn get_inbox_context_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
    ) -> Result<Option<ContextId>, UniversalInboxError>;
    /// What decides the context provider of the user, in one read
    async fn get_context_provider_inputs(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<ContextProviderInputs, UniversalInboxError>;
    /// Release the contexts mirrored from any task manager but `kept`, their inbox aside: they are
    /// no longer mirrored, so Universal Inbox owns their name and parent until their task manager
    /// is the context provider again, and they keep their status, note, attachments, tasks and the
    /// project they are bound to, where a new task for them goes. Returns the contexts released.
    async fn stop_mirroring_contexts(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        kept: IntegrationProviderKind,
    ) -> Result<Vec<Context>, UniversalInboxError>;
    /// The contexts of the user released from `provider` (see [`Self::stop_mirroring_contexts`]).
    /// Read-only.
    async fn list_released_contexts(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
    ) -> Result<Vec<Context>, UniversalInboxError>;
    /// Set the parent of a mirrored, non-`Tombstoned` context. Writes only when the parent
    /// differs; returns whether it wrote.
    async fn set_mirrored_context_parent(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: ContextId,
        parent_id: Option<ContextId>,
    ) -> Result<bool, UniversalInboxError>;
    /// Id of the mirrored context bound on `(user_id, provider, source_id)`, if any. Read-only.
    async fn get_mirrored_context_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
        source_id: &ProjectId,
    ) -> Result<Option<ContextId>, UniversalInboxError>;
    /// The context mirroring the project `source_id` of `provider`, or released from it, with the
    /// context provider the user chose, in one read: what binds each task of a sync
    async fn get_project_context_id_and_context_provider_setting(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
        source_id: &ProjectId,
    ) -> Result<(Option<ContextId>, Option<IntegrationProviderKind>), UniversalInboxError>;
    async fn list_contexts_for_user(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<Vec<Context>, UniversalInboxError>;
    /// Serialize the moves in the context tree of `user_id` until the transaction ends, so that
    /// two concurrent moves cannot close a parent cycle
    async fn lock_context_tree(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<(), UniversalInboxError>;
    /// Serialize the context syncs of `provider` for `user_id` until the transaction ends, so that
    /// a sync never writes a tree it read before another sync of the same provider wrote it. Taken
    /// before [`Self::lock_context_tree`], never after it.
    async fn lock_context_sync(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
    ) -> Result<(), UniversalInboxError>;
    /// Rename and move a context Universal Inbox owns. A mirrored context is never written:
    /// `Conflict`.
    async fn update_owned_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: ContextId,
        name: &str,
        parent_id: Option<ContextId>,
    ) -> Result<Context, UniversalInboxError>;
    /// The contexts `ids` and all their ancestors, so that their paths can be computed, in one
    /// query. Read-only.
    async fn list_contexts_with_ancestors(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        ids: &[ContextId],
    ) -> Result<Vec<Context>, UniversalInboxError>;
    async fn get_note_for_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        context_id: ContextId,
    ) -> Result<Option<Note>, UniversalInboxError>;
    /// Replace the body of a Local note, whatever the status of its context. `None` when the
    /// note does not exist or is not Local.
    async fn update_local_note_body(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        note_id: NoteId,
        body: &str,
    ) -> Result<Option<Note>, UniversalInboxError>;
    /// The only way to change the status of a context, through [`ContextStatus::apply`]
    async fn update_context_status(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: ContextId,
        change: ContextStatusChange,
    ) -> Result<Context, UniversalInboxError>;
    /// Unbind the tombstoned context `id` into a plain local context under `parent_id`, through
    /// [`ContextStatusChange::Restore`]
    async fn keep_context_as_local(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: ContextId,
        parent_id: Option<ContextId>,
    ) -> Result<Context, UniversalInboxError>;
    async fn create_attachment(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        attachment: Box<Attachment>,
    ) -> Result<Box<Attachment>, UniversalInboxError>;
    /// Whether the context or the task belongs to the user
    async fn attachable_belongs_to_user(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        attached_to: (AttachableKind, Uuid),
    ) -> Result<bool, UniversalInboxError>;
    /// The attachments the user has on the context or the task: none when it is not theirs
    async fn list_attachments(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        attached_to: (AttachableKind, Uuid),
    ) -> Result<Vec<Attachment>, UniversalInboxError>;
    /// The attachments and the active tasks each context of the user holds. A context holding
    /// neither is absent.
    async fn count_context_contents(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<HashMap<ContextId, ContextCounts>, UniversalInboxError>;
    /// The number of active contexts of the user that Universal Inbox owns, mirrored ones aside
    async fn count_active_owned_contexts(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<u32, UniversalInboxError>;
    /// The attachment of the user, locked until the transaction ends
    async fn get_attachment_for_update(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: AttachmentId,
        user_id: UserId,
    ) -> Result<Option<Attachment>, UniversalInboxError>;
    /// Write the url, title and link of the attachment
    async fn update_attachment(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        attachment: &Attachment,
    ) -> Result<(), UniversalInboxError>;
    /// Every attachment of the user, whatever it is attached to
    async fn list_user_attachments(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<Vec<Attachment>, UniversalInboxError>;
    /// Make the attachment a `ThirdPartyItem` of its provider, rendered with the enrichment, or
    /// the plain `Url` it started as. The title the user typed is never touched. Nothing is
    /// written if the attachment no longer has the `url` the link was read from.
    async fn update_attachment_link(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: AttachmentId,
        url: &Url,
        link: &AttachmentLink,
    ) -> Result<(), UniversalInboxError>;
    /// Take a shared lock on the user's `Validated` connection to the provider, which holds back
    /// a disconnect until the transaction ends. Returns whether there is such a connection.
    async fn lock_validated_connection(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
    ) -> Result<bool, UniversalInboxError>;
    /// Degrade every `ThirdPartyItem` of the provider to a `Url`. Returns how many were degraded.
    async fn degrade_attachments_of_provider(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
    ) -> Result<u64, UniversalInboxError>;
    /// Give the attachments of the context or the task the order `ordered_ids`, which must list
    /// each of them exactly once
    async fn reorder_attachments(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        attached_to: (AttachableKind, Uuid),
        ordered_ids: &[AttachmentId],
    ) -> Result<(), UniversalInboxError>;
    /// Returns whether the attachment of the user existed
    async fn delete_attachment(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: AttachmentId,
        user_id: UserId,
    ) -> Result<bool, UniversalInboxError>;
}

#[async_trait]
impl ContextRepository for Repository {
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::CONTEXT_ID } = context.id.to_string())
    )]
    async fn create_context_with_note(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        context: Box<Context>,
        note_body: String,
    ) -> Result<(Box<Context>, Box<Note>), UniversalInboxError> {
        let note = Box::new(Note {
            id: context.note_id,
            context_id: context.id,
            body: note_body,
            backend: NoteBackend::Local,
            created_at: context.created_at,
            updated_at: context.updated_at,
        });
        let body_enc = encrypt_note_body(&note.body, note.id)?;

        if let Some(parent_id) = context.parent_id
            && !context_belongs_to_user(executor, parent_id.0, context.user_id).await?
        {
            return Err(UniversalInboxError::InvalidInputData {
                source: None,
                user_error: format!("Parent context {parent_id} not found"),
            });
        }

        sqlx::query!(
            r#"
                INSERT INTO context
                  (
                    id,
                    user_id,
                    parent_id,
                    name,
                    binding_provider,
                    binding_source_id,
                    binding_mirrored,
                    status,
                    note_id,
                    created_at,
                    updated_at,
                    is_inbox
                  )
                VALUES
                  ($1, $2, $3, $4, $5::integration_provider_kind, $6, $7, $8::context_status, $9, $10, $11, $12)
            "#,
            context.id.0,
            context.user_id.0,
            context.parent_id.map(|id| id.0),
            context.name,
            context
                .binding
                .as_ref()
                .map(|binding| binding.provider.to_string()) as Option<String>,
            context
                .binding
                .as_ref()
                .map(|binding| binding.source_id.0.clone()),
            context.binding.as_ref().map(|binding| binding.mirrored),
            context.status.to_string() as _,
            context.note_id.0,
            context.created_at.naive_utc(),
            context.updated_at.naive_utc(),
            context.is_inbox,
        )
        .execute(&mut **executor)
        .await
        .map_err(|e| map_write_error(e, context.id.0, "context"))?;

        let (backend_kind, backend_binding) = note_backend_columns(&note.backend);
        sqlx::query!(
            r#"
                INSERT INTO note
                  (id, context_id, body_enc, backend_kind, backend_binding, created_at, updated_at)
                VALUES
                  ($1, $2, $3, $4, $5, $6, $7)
            "#,
            note.id.0,
            note.context_id.0,
            body_enc,
            backend_kind,
            backend_binding as Option<serde_json::Value>,
            note.created_at.naive_utc(),
            note.updated_at.naive_utc(),
        )
        .execute(&mut **executor)
        .await
        .map_err(|e| map_write_error(e, note.id.0, "note"))?;

        Ok((context, note))
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::CONTEXT_ID } = id.to_string())
    )]
    async fn get_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: ContextId,
    ) -> Result<Option<Context>, UniversalInboxError> {
        let row = sqlx::query_as!(
            ContextRow,
            r#"
                SELECT
                  id,
                  user_id,
                  parent_id,
                  name,
                  binding_provider::TEXT as "binding_provider?",
                  binding_source_id,
                  binding_mirrored,
                  status::TEXT as "status!",
                  is_inbox,
                  note_id,
                  created_at,
                  updated_at
                FROM context
                WHERE id = $1
            "#,
            id.0
        )
        .fetch_optional(&mut **executor)
        .await
        .context("Failed to fetch context from storage")?;

        row.map(Context::try_from).transpose()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    async fn get_mirrored_context_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
        source_id: &ProjectId,
    ) -> Result<Option<ContextId>, UniversalInboxError> {
        let id = sqlx::query_scalar!(
            r#"
                SELECT id
                FROM context
                WHERE user_id = $1
                  AND binding_provider = $2::integration_provider_kind
                  AND binding_source_id = $3
                  AND binding_mirrored
            "#,
            user_id.0,
            provider.to_string() as _,
            source_id.0
        )
        .fetch_optional(&mut **executor)
        .await
        .context("Failed to fetch context id by binding from storage")?;

        Ok(id.map(ContextId))
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    async fn get_project_context_id_and_context_provider_setting(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
        source_id: &ProjectId,
    ) -> Result<(Option<ContextId>, Option<IntegrationProviderKind>), UniversalInboxError> {
        let row = sqlx::query!(
            r#"
                SELECT
                  (
                    SELECT id
                    FROM context
                    WHERE user_id = $1
                      AND binding_provider = $2::integration_provider_kind
                      AND binding_source_id = $3
                      AND (binding_mirrored OR binding_released)
                  ) as context_id,
                  (
                    SELECT context_provider_kind
                    FROM user_preferences
                    WHERE user_id = $1
                  ) as setting
            "#,
            user_id.0,
            provider.to_string() as _,
            source_id.0
        )
        .fetch_one(&mut **executor)
        .await
        .context("Failed to fetch context id by binding and context provider from storage")?;

        let setting = row
            .setting
            .map(|kind| IntegrationProviderKind::from_str(&kind))
            .transpose()
            .map_err(|err| {
                UniversalInboxError::Unexpected(anyhow!(
                    "Failed to parse the stored context provider: {err}"
                ))
            })?;
        Ok((row.context_id.map(ContextId), setting))
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    async fn get_inbox_context_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
    ) -> Result<Option<ContextId>, UniversalInboxError> {
        let id = sqlx::query_scalar!(
            r#"
                SELECT id
                FROM context
                WHERE user_id = $1
                  AND binding_provider = $2::integration_provider_kind
                  AND is_inbox
            "#,
            user_id.0,
            provider.to_string() as _,
        )
        .fetch_optional(&mut **executor)
        .await
        .context("Failed to fetch the inbox context id from storage")?;

        Ok(id.map(ContextId))
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    async fn get_context_provider_inputs(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<ContextProviderInputs, UniversalInboxError> {
        let row = sqlx::query!(
            r#"
                SELECT
                  (
                    SELECT context_provider_kind
                    FROM user_preferences
                    WHERE user_id = $1
                  ) as setting,
                  ARRAY(
                    SELECT DISTINCT provider_kind::TEXT
                    FROM integration_connection
                    WHERE user_id = $1
                      AND provider_kind IN ('Todoist', 'TickTick')
                      AND status <> 'Created'
                  ) as "connected!",
                  ARRAY(
                    SELECT DISTINCT provider_kind::TEXT
                    FROM integration_connection
                    WHERE user_id = $1
                      AND provider_kind IN ('Todoist', 'TickTick')
                      AND status = 'Paused'
                  ) as "paused!",
                  ARRAY(
                    SELECT DISTINCT binding_provider::TEXT
                    FROM context
                    WHERE user_id = $1
                      AND binding_mirrored
                      AND NOT is_inbox
                  ) as "mirrored!"
            "#,
            user_id.0
        )
        .fetch_one(&mut **executor)
        .await
        .context("Failed to fetch what decides the context provider from storage")?;

        let providers = |kinds: Vec<String>| -> Vec<UpstreamProvider> {
            kinds
                .iter()
                .filter_map(|kind| IntegrationProviderKind::from_str(kind).ok())
                .filter_map(UpstreamProvider::of)
                .collect()
        };
        Ok(ContextProviderInputs {
            setting: providers(row.setting.into_iter().collect())
                .first()
                .copied(),
            connected: providers(row.connected),
            paused: providers(row.paused),
            mirrored: providers(row.mirrored),
        })
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    async fn stop_mirroring_contexts(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        kept: IntegrationProviderKind,
    ) -> Result<Vec<Context>, UniversalInboxError> {
        sqlx::query_as!(
            ContextRow,
            r#"
                UPDATE context
                SET binding_mirrored = FALSE, binding_released = TRUE, updated_at = $3
                WHERE user_id = $1
                  AND binding_mirrored
                  AND binding_provider <> $2::integration_provider_kind
                  AND NOT is_inbox
                RETURNING
                  id,
                  user_id,
                  parent_id,
                  name,
                  binding_provider::TEXT as "binding_provider?",
                  binding_source_id,
                  binding_mirrored,
                  status::TEXT as "status!",
                  is_inbox,
                  note_id,
                  created_at,
                  updated_at
            "#,
            user_id.0,
            kept.to_string() as _,
            Utc::now().naive_utc(),
        )
        .fetch_all(&mut **executor)
        .await
        .context("Failed to stop mirroring contexts in storage")?
        .into_iter()
        .map(Context::try_from)
        .collect()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    async fn list_released_contexts(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
    ) -> Result<Vec<Context>, UniversalInboxError> {
        sqlx::query_as!(
            ContextRow,
            r#"
                SELECT
                  id,
                  user_id,
                  parent_id,
                  name,
                  binding_provider::TEXT as "binding_provider?",
                  binding_source_id,
                  binding_mirrored,
                  status::TEXT as "status!",
                  is_inbox,
                  note_id,
                  created_at,
                  updated_at
                FROM context
                WHERE user_id = $1
                  AND binding_provider = $2::integration_provider_kind
                  AND binding_released
                ORDER BY created_at ASC, id ASC
            "#,
            user_id.0,
            provider.to_string() as _,
        )
        .fetch_all(&mut **executor)
        .await
        .context("Failed to fetch released contexts from storage")?
        .into_iter()
        .map(Context::try_from)
        .collect()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    async fn upsert_mirrored_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
        project: &MirroredProject,
    ) -> Result<UpsertStatus<Box<Context>>, UniversalInboxError> {
        let MirroredProject {
            source_id,
            name,
            is_archived,
            is_inbox,
            // The parent is set by `set_mirrored_context_parent`, once every project exists
            parent_source_id: _,
        } = project.clone();
        let upstream_status = if is_archived {
            ContextStatus::Archived
        } else {
            ContextStatus::Active
        };
        let binding = ContextBinding::new(provider, source_id.clone(), true).map_err(|err| {
            UniversalInboxError::InvalidInputData {
                source: None,
                user_error: err.to_string(),
            }
        })?;

        let existing = sqlx::query!(
            r#"
                SELECT
                  id,
                  user_id,
                  parent_id,
                  name,
                  binding_provider::TEXT as "binding_provider?",
                  binding_source_id,
                  binding_mirrored,
                  binding_released,
                  status::TEXT as "status!",
                  is_inbox,
                  note_id,
                  created_at,
                  updated_at
                FROM context
                WHERE user_id = $1
                  AND binding_provider = $2::integration_provider_kind
                  AND binding_source_id = $3
                FOR UPDATE
            "#,
            user_id.0,
            provider.to_string() as _,
            source_id.0
        )
        .fetch_optional(&mut **executor)
        .await
        .context("Failed to fetch context by binding from storage")?
        .map(|row| {
            Context::try_from(ContextRow {
                id: row.id,
                user_id: row.user_id,
                parent_id: row.parent_id,
                name: row.name,
                binding_provider: row.binding_provider,
                binding_source_id: row.binding_source_id,
                binding_mirrored: row.binding_mirrored,
                status: row.status,
                is_inbox: row.is_inbox,
                note_id: row.note_id,
                created_at: row.created_at,
                updated_at: row.updated_at,
            })
            .map(|context| (context, row.binding_released))
        })
        .transpose()?;

        let Some((existing, released)) = existing else {
            let now = Utc::now();
            let context = Box::new(Context {
                id: ContextId(Uuid::new_v4()),
                user_id,
                parent_id: None,
                name,
                binding: Some(binding),
                status: upstream_status,
                is_inbox,
                note_id: NoteId(Uuid::new_v4()),
                created_at: now,
                updated_at: now,
            });
            let (context, _) = self
                .create_context_with_note(executor, context, String::new())
                .await?;
            return Ok(UpsertStatus::Created(context));
        };

        let mirrored = existing
            .binding
            .as_ref()
            .is_some_and(|binding| binding.mirrored);
        if !(mirrored || released)
            || (mirrored
                && existing.name == name
                && existing.status == upstream_status
                && existing.is_inbox == is_inbox)
        {
            return Ok(UpsertStatus::Untouched(Box::new(existing)));
        }

        let status = match (existing.status, upstream_status) {
            (from, to) if from == to => Ok(from),
            (ContextStatus::Tombstoned, ContextStatus::Archived) => ContextStatus::Tombstoned
                .apply(ContextStatusChange::Restore)
                .and_then(|restored| restored.apply(ContextStatusChange::Archive)),
            (ContextStatus::Tombstoned, _) => {
                ContextStatus::Tombstoned.apply(ContextStatusChange::Restore)
            }
            (from, ContextStatus::Archived) => from.apply(ContextStatusChange::Archive),
            (from, _) => from.apply(ContextStatusChange::Unarchive),
        }
        .map_err(|err| UniversalInboxError::InvalidInputData {
            source: None,
            user_error: err.to_string(),
        })?;
        sqlx::query!(
            r#"
                UPDATE context
                SET
                  name = $1,
                  status = $2::context_status,
                  is_inbox = $3,
                  binding_mirrored = TRUE,
                  binding_released = FALSE,
                  updated_at = $4
                WHERE id = $5
            "#,
            name,
            status.to_string() as _,
            is_inbox,
            Utc::now().naive_utc(),
            existing.id.0
        )
        .execute(&mut **executor)
        .await
        .context("Failed to update mirrored context in storage")?;

        let updated = self
            .get_context(executor, existing.id)
            .await?
            .ok_or_else(|| {
                UniversalInboxError::ItemNotFound(format!("Context {} not found", existing.id))
            })?;
        Ok(UpsertStatus::Updated {
            old: Box::new(existing),
            new: Box::new(updated),
        })
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn set_mirrored_context_parent(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: ContextId,
        parent_id: Option<ContextId>,
    ) -> Result<bool, UniversalInboxError> {
        let result = sqlx::query!(
            r#"
                UPDATE context
                SET parent_id = $1, updated_at = $2
                WHERE id = $3
                  AND binding_mirrored
                  AND status <> 'Tombstoned'
                  AND parent_id IS DISTINCT FROM $1
            "#,
            parent_id.map(|id| id.0),
            Utc::now().naive_utc(),
            id.0
        )
        .execute(&mut **executor)
        .await
        .context("Failed to set the parent of a mirrored context in storage")?;

        Ok(result.rows_affected() > 0)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    async fn list_contexts_for_user(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<Vec<Context>, UniversalInboxError> {
        let rows = sqlx::query_as!(
            ContextRow,
            r#"
                SELECT
                  id,
                  user_id,
                  parent_id,
                  name,
                  binding_provider::TEXT as "binding_provider?",
                  binding_source_id,
                  binding_mirrored,
                  status::TEXT as "status!",
                  is_inbox,
                  note_id,
                  created_at,
                  updated_at
                FROM context
                WHERE user_id = $1
                ORDER BY created_at ASC, id ASC
            "#,
            user_id.0
        )
        .fetch_all(&mut **executor)
        .await
        .context("Failed to fetch contexts from storage")?;

        rows.into_iter().map(Context::try_from).collect()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    async fn lock_context_tree(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<(), UniversalInboxError> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0::bigint))")
            .bind(format!("context-tree:{user_id}"))
            .execute(&mut **executor)
            .await
            .map_err(|err| {
                let message = format!("Failed to lock the context tree of user {user_id}: {err}");
                UniversalInboxError::DatabaseError {
                    source: err,
                    message,
                }
            })?;
        Ok(())
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    async fn lock_context_sync(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
    ) -> Result<(), UniversalInboxError> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text, 0::bigint))")
            .bind(format!("context-sync:{provider}:{user_id}"))
            .execute(&mut **executor)
            .await
            .map_err(|err| {
                let message =
                    format!("Failed to lock the {provider} context sync of user {user_id}: {err}");
                UniversalInboxError::DatabaseError {
                    source: err,
                    message,
                }
            })?;
        Ok(())
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::CONTEXT_ID } = id.to_string())
    )]
    async fn update_owned_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: ContextId,
        name: &str,
        parent_id: Option<ContextId>,
    ) -> Result<Context, UniversalInboxError> {
        sqlx::query_as!(
            ContextRow,
            r#"
                UPDATE context
                SET name = $1, parent_id = $2, updated_at = $3
                WHERE id = $4
                  AND binding_mirrored IS NOT TRUE
                RETURNING
                  id,
                  user_id,
                  parent_id,
                  name,
                  binding_provider::TEXT as "binding_provider?",
                  binding_source_id,
                  binding_mirrored,
                  status::TEXT as "status!",
                  is_inbox,
                  note_id,
                  created_at,
                  updated_at
            "#,
            name,
            parent_id.map(|id| id.0),
            Utc::now().naive_utc(),
            id.0
        )
        .fetch_optional(&mut **executor)
        .await
        .context("Failed to update context in storage")?
        .map(Context::try_from)
        .transpose()?
        .ok_or_else(|| {
            UniversalInboxError::Conflict(format!("Context {id} is not owned by Universal Inbox"))
        })
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn list_contexts_with_ancestors(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        ids: &[ContextId],
    ) -> Result<Vec<Context>, UniversalInboxError> {
        let ids: Vec<Uuid> = ids.iter().map(|id| id.0).collect();
        // `UNION` (not `ALL`) stops on a context already found, so a parent cycle ends
        let rows = sqlx::query_as!(
            ContextRow,
            r#"
                WITH RECURSIVE tree AS (
                  SELECT * FROM context WHERE id = ANY($1)
                  UNION
                  SELECT context.* FROM context JOIN tree ON context.id = tree.parent_id
                )
                SELECT
                  id as "id!",
                  user_id as "user_id!",
                  parent_id,
                  name as "name!",
                  binding_provider::TEXT as "binding_provider?",
                  binding_source_id,
                  binding_mirrored,
                  status::TEXT as "status!",
                  is_inbox as "is_inbox!",
                  note_id as "note_id!",
                  created_at as "created_at!",
                  updated_at as "updated_at!"
                FROM tree
            "#,
            &ids
        )
        .fetch_all(&mut **executor)
        .await
        .context("Failed to fetch contexts and their ancestors from storage")?;

        rows.into_iter().map(Context::try_from).collect()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::CONTEXT_ID } = context_id.to_string())
    )]
    async fn get_note_for_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        context_id: ContextId,
    ) -> Result<Option<Note>, UniversalInboxError> {
        let row = sqlx::query!(
            r#"
                SELECT id, context_id, body_enc, backend_kind, backend_binding, created_at, updated_at
                FROM note
                WHERE context_id = $1
            "#,
            context_id.0
        )
        .fetch_optional(&mut **executor)
        .await
        .context("Failed to fetch note from storage")?;

        row.map(|row| {
            note_from_parts(
                row.id,
                row.context_id,
                &row.body_enc,
                row.backend_kind,
                row.backend_binding,
                row.created_at,
                row.updated_at,
            )
        })
        .transpose()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::NOTE_ID } = note_id.to_string())
    )]
    async fn update_local_note_body(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        note_id: NoteId,
        body: &str,
    ) -> Result<Option<Note>, UniversalInboxError> {
        let row = sqlx::query!(
            r#"
                UPDATE note
                SET body_enc = $1, updated_at = $2
                WHERE id = $3
                  AND backend_kind = $4
                RETURNING id, context_id, body_enc, backend_kind, backend_binding, created_at, updated_at
            "#,
            encrypt_note_body(body, note_id)?,
            Utc::now().naive_utc(),
            note_id.0,
            NOTE_BACKEND_LOCAL
        )
        .fetch_optional(&mut **executor)
        .await
        .context("Failed to update note in storage")?;

        row.map(|row| {
            note_from_parts(
                row.id,
                row.context_id,
                &row.body_enc,
                row.backend_kind,
                row.backend_binding,
                row.created_at,
                row.updated_at,
            )
        })
        .transpose()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::CONTEXT_ID } = id.to_string(),
            { attr::CONTEXT_STATUS_CHANGE } = change.to_string()
        )
    )]
    async fn update_context_status(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: ContextId,
        change: ContextStatusChange,
    ) -> Result<Context, UniversalInboxError> {
        let current = sqlx::query_scalar!(
            r#"SELECT status::TEXT as "status!" FROM context WHERE id = $1 FOR UPDATE"#,
            id.0
        )
        .fetch_optional(&mut **executor)
        .await
        .context("Failed to fetch context status from storage")?
        .ok_or_else(|| UniversalInboxError::ItemNotFound(format!("Context {id} not found")))?;
        let current = parse_status(&current)?;

        let new_status = current.apply(change).map_err(|err: ContextError| {
            UniversalInboxError::InvalidInputData {
                source: None,
                user_error: err.to_string(),
            }
        })?;

        sqlx::query!(
            r#"UPDATE context SET status = $1::context_status, updated_at = $2 WHERE id = $3"#,
            new_status.to_string() as _,
            Utc::now().naive_utc(),
            id.0
        )
        .execute(&mut **executor)
        .await
        .context("Failed to update context status in storage")?;

        self.get_context(executor, id)
            .await?
            .ok_or_else(|| UniversalInboxError::ItemNotFound(format!("Context {id} not found")))
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::CONTEXT_ID } = id.to_string())
    )]
    async fn keep_context_as_local(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: ContextId,
        parent_id: Option<ContextId>,
    ) -> Result<Context, UniversalInboxError> {
        let status = ContextStatus::Tombstoned
            .apply(ContextStatusChange::Restore)
            .map_err(|err| anyhow!("Cannot restore a tombstoned context: {err}"))?;
        sqlx::query_as!(
            ContextRow,
            r#"
                UPDATE context
                SET
                  binding_provider = NULL,
                  binding_source_id = NULL,
                  binding_mirrored = NULL,
                  binding_released = FALSE,
                  status = $1::context_status,
                  parent_id = $2,
                  updated_at = $3
                WHERE id = $4
                  AND status = 'Tombstoned'
                RETURNING
                  id,
                  user_id,
                  parent_id,
                  name,
                  binding_provider::TEXT as "binding_provider?",
                  binding_source_id,
                  binding_mirrored,
                  status::TEXT as "status!",
                  is_inbox,
                  note_id,
                  created_at,
                  updated_at
            "#,
            status.to_string() as _,
            parent_id.map(|id| id.0),
            Utc::now().naive_utc(),
            id.0
        )
        .fetch_optional(&mut **executor)
        .await
        .context("Failed to keep a context as local in storage")?
        .map(Context::try_from)
        .transpose()?
        .ok_or_else(|| UniversalInboxError::Conflict(format!("Context {id} is not tombstoned")))
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn create_attachment(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        attachment: Box<Attachment>,
    ) -> Result<Box<Attachment>, UniversalInboxError> {
        let (attached_kind, attached_id) = attachment.attached_to;
        let (context_id, task_id) = match attached_kind {
            AttachableKind::Context => (Some(attached_id), None),
            AttachableKind::Task => (None, Some(attached_id)),
        };
        if !self
            .attachable_belongs_to_user(executor, attachment.user_id, attachment.attached_to)
            .await?
        {
            return Err(UniversalInboxError::InvalidInputData {
                source: None,
                user_error: format!("{attached_kind} {attached_id} not found"),
            });
        }

        let enrichment = enrichment_to_json(attachment.enrichment())?;
        sqlx::query!(
            r#"
                INSERT INTO attachment
                  (id, user_id, context_id, task_id, kind, url, title, provider, enrichment, position, created_at, updated_at)
                VALUES
                  ($1, $2, $3, $4, $5::attachment_kind, $6, $7, $8::integration_provider_kind, $9, $10, $11, $12)
            "#,
            attachment.id.0,
            attachment.user_id.0,
            context_id,
            task_id,
            attachment.kind().to_string() as _,
            attachment.url().as_str(),
            attachment.title(),
            attachment.provider().map(|provider| provider.to_string()) as Option<String>,
            enrichment,
            attachment.position,
            attachment.created_at.naive_utc(),
            attachment.updated_at.naive_utc(),
        )
        .execute(&mut **executor)
        .await
        .map_err(|e| map_write_error(e, attachment.id.0, "attachment"))?;

        Ok(attachment)
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn attachable_belongs_to_user(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        attached_to: (AttachableKind, Uuid),
    ) -> Result<bool, UniversalInboxError> {
        let (attached_kind, attached_id) = attached_to;
        match attached_kind {
            AttachableKind::Context => {
                context_belongs_to_user(executor, attached_id, user_id).await
            }
            AttachableKind::Task => task_belongs_to_user(executor, attached_id, user_id).await,
        }
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn list_attachments(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        attached_to: (AttachableKind, Uuid),
    ) -> Result<Vec<Attachment>, UniversalInboxError> {
        let (attached_kind, attached_id) = attached_to;
        let (context_id, task_id) = match attached_kind {
            AttachableKind::Context => (Some(attached_id), None),
            AttachableKind::Task => (None, Some(attached_id)),
        };
        let rows = sqlx::query_as!(
            AttachmentRow,
            r#"
                SELECT
                  id,
                  user_id,
                  context_id,
                  task_id,
                  kind::TEXT as "kind!",
                  url,
                  title,
                  provider::TEXT as "provider?",
                  enrichment,
                  position,
                  created_at,
                  updated_at
                FROM attachment
                WHERE user_id = $1 AND (context_id = $2 OR task_id = $3)
                ORDER BY position ASC, id ASC
            "#,
            user_id.0,
            context_id,
            task_id
        )
        .fetch_all(&mut **executor)
        .await
        .context("Failed to fetch attachments from storage")?;

        rows.into_iter().map(Attachment::try_from).collect()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    async fn count_context_contents(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<HashMap<ContextId, ContextCounts>, UniversalInboxError> {
        let rows = sqlx::query!(
            r#"
                SELECT
                  context_id as "context_id!",
                  COUNT(*) FILTER (WHERE kind = 'attachment') as "attachment_count!",
                  COUNT(*) FILTER (WHERE kind = 'task') as "active_task_count!"
                FROM (
                  SELECT context_id, 'attachment' as kind
                  FROM attachment
                  WHERE user_id = $1 AND context_id IS NOT NULL
                  UNION ALL
                  SELECT context_id, 'task' as kind
                  FROM task
                  WHERE user_id = $1 AND status = 'Active'
                ) contents
                GROUP BY context_id
            "#,
            user_id.0
        )
        .fetch_all(&mut **executor)
        .await
        .context("Failed to count the contents of contexts from storage")?;

        rows.into_iter()
            .map(|row| {
                Ok((
                    ContextId(row.context_id),
                    ContextCounts {
                        attachment_count: usize::try_from(row.attachment_count)
                            .context("Negative attachment count")?,
                        active_task_count: usize::try_from(row.active_task_count)
                            .context("Negative task count")?,
                    },
                ))
            })
            .collect()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    async fn count_active_owned_contexts(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<u32, UniversalInboxError> {
        let count = sqlx::query_scalar!(
            r#"
                SELECT COUNT(*) as "count!"
                FROM context
                WHERE user_id = $1
                  AND status = 'Active'
                  AND binding_mirrored IS NOT TRUE
            "#,
            user_id.0
        )
        .fetch_one(&mut **executor)
        .await
        .context("Failed to count the active owned contexts from storage")?;

        Ok(u32::try_from(count).context("Active owned context count out of range")?)
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::ATTACHMENT_ID } = id.to_string())
    )]
    async fn get_attachment_for_update(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: AttachmentId,
        user_id: UserId,
    ) -> Result<Option<Attachment>, UniversalInboxError> {
        sqlx::query_as!(
            AttachmentRow,
            r#"
                SELECT
                  id,
                  user_id,
                  context_id,
                  task_id,
                  kind::TEXT as "kind!",
                  url,
                  title,
                  provider::TEXT as "provider?",
                  enrichment,
                  position,
                  created_at,
                  updated_at
                FROM attachment
                WHERE id = $1 AND user_id = $2
                FOR UPDATE
            "#,
            id.0,
            user_id.0
        )
        .fetch_optional(&mut **executor)
        .await
        .context("Failed to fetch the attachment from storage")?
        .map(Attachment::try_from)
        .transpose()
    }

    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::ATTACHMENT_ID } = attachment.id.to_string())
    )]
    async fn update_attachment(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        attachment: &Attachment,
    ) -> Result<(), UniversalInboxError> {
        sqlx::query!(
            r#"
                UPDATE attachment
                SET
                  url = $3,
                  title = $4,
                  kind = $5::attachment_kind,
                  provider = $6::integration_provider_kind,
                  enrichment = $7,
                  updated_at = $8
                WHERE id = $1 AND user_id = $2
            "#,
            attachment.id.0,
            attachment.user_id.0,
            attachment.url().as_str(),
            attachment.title(),
            attachment.kind().to_string() as _,
            attachment.provider().map(|provider| provider.to_string()) as Option<String>,
            enrichment_to_json(attachment.enrichment())?,
            Utc::now().naive_utc(),
        )
        .execute(&mut **executor)
        .await
        .context("Failed to update the attachment in storage")?;

        Ok(())
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn list_user_attachments(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<Vec<Attachment>, UniversalInboxError> {
        let rows = sqlx::query_as!(
            AttachmentRow,
            r#"
                SELECT
                  id,
                  user_id,
                  context_id,
                  task_id,
                  kind::TEXT as "kind!",
                  url,
                  title,
                  provider::TEXT as "provider?",
                  enrichment,
                  position,
                  created_at,
                  updated_at
                FROM attachment
                WHERE user_id = $1
                ORDER BY created_at ASC, id ASC
            "#,
            user_id.0
        )
        .fetch_all(&mut **executor)
        .await
        .context("Failed to fetch the attachments of the user from storage")?;

        rows.into_iter().map(Attachment::try_from).collect()
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn update_attachment_link(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: AttachmentId,
        url: &Url,
        link: &AttachmentLink,
    ) -> Result<(), UniversalInboxError> {
        let (kind, provider, enrichment) = match link {
            AttachmentLink::ThirdPartyItem {
                provider,
                enrichment,
            } => (
                AttachmentKind::ThirdPartyItem,
                Some(provider.to_string()),
                enrichment_to_json(Some(enrichment))?,
            ),
            AttachmentLink::Url => (AttachmentKind::Url, None, None),
        };
        sqlx::query!(
            r#"
                UPDATE attachment
                SET
                  kind = $2::attachment_kind,
                  provider = $3::integration_provider_kind,
                  enrichment = $4,
                  updated_at = $5
                WHERE id = $1 AND url = $6
            "#,
            id.0,
            kind.to_string() as _,
            provider as Option<String>,
            enrichment,
            Utc::now().naive_utc(),
            url.as_str(),
        )
        .execute(&mut **executor)
        .await
        .context("Failed to update the enrichment of the attachment in storage")?;

        Ok(())
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn lock_validated_connection(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
    ) -> Result<bool, UniversalInboxError> {
        Ok(sqlx::query_scalar!(
            r#"
                SELECT id
                FROM integration_connection
                WHERE user_id = $1
                  AND provider_kind = $2::integration_provider_kind
                  AND status = 'Validated'
                FOR SHARE
            "#,
            user_id.0,
            provider.to_string() as _,
        )
        .fetch_optional(&mut **executor)
        .await
        .context("Failed to lock the integration connection of the provider")?
        .is_some())
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn degrade_attachments_of_provider(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: IntegrationProviderKind,
    ) -> Result<u64, UniversalInboxError> {
        Ok(sqlx::query!(
            r#"
                UPDATE attachment
                SET kind = 'Url', provider = NULL, enrichment = NULL, updated_at = $3
                WHERE user_id = $1 AND provider = $2::integration_provider_kind
            "#,
            user_id.0,
            provider.to_string() as _,
            Utc::now().naive_utc(),
        )
        .execute(&mut **executor)
        .await
        .context("Failed to degrade the attachments of a provider in storage")?
        .rows_affected())
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn reorder_attachments(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        attached_to: (AttachableKind, Uuid),
        ordered_ids: &[AttachmentId],
    ) -> Result<(), UniversalInboxError> {
        let current: Vec<AttachmentId> = self
            .list_attachments(executor, user_id, attached_to)
            .await?
            .into_iter()
            .map(|attachment| attachment.id)
            .collect();
        let mut expected = current.iter().map(|id| id.0).collect::<Vec<_>>();
        let mut requested = ordered_ids.iter().map(|id| id.0).collect::<Vec<_>>();
        expected.sort();
        requested.sort();
        if expected != requested {
            return Err(UniversalInboxError::InvalidInputData {
                source: None,
                user_error: "The new order must list every attachment exactly once".to_string(),
            });
        }

        let mut positions: Vec<(Uuid, i32)> = ordered_ids
            .iter()
            .enumerate()
            .map(|(position, id)| (id.0, position as i32))
            .collect();
        positions.sort();
        for (id, position) in positions {
            sqlx::query!(
                "UPDATE attachment SET position = $2 WHERE id = $1 AND user_id = $3",
                id,
                position,
                user_id.0,
            )
            .execute(&mut **executor)
            .await
            .context("Failed to reorder the attachments in storage")?;
        }

        Ok(())
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn delete_attachment(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        id: AttachmentId,
        user_id: UserId,
    ) -> Result<bool, UniversalInboxError> {
        Ok(sqlx::query!(
            "DELETE FROM attachment WHERE id = $1 AND user_id = $2",
            id.0,
            user_id.0
        )
        .execute(&mut **executor)
        .await
        .context("Failed to delete the attachment from storage")?
        .rows_affected()
            > 0)
    }
}

fn enrichment_to_json(
    enrichment: Option<&AttachmentEnrichment>,
) -> Result<Option<serde_json::Value>, UniversalInboxError> {
    Ok(enrichment
        .map(serde_json::to_value)
        .transpose()
        .context("Failed to serialize the enrichment of an attachment")?)
}

/// The database does not tie the `user_id` of a row to the one of the context or task it points
/// at: the repository does, for the rows it inserts.
async fn context_belongs_to_user(
    executor: &mut Transaction<'_, Postgres>,
    context_id: Uuid,
    user_id: UserId,
) -> Result<bool, UniversalInboxError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM context WHERE id = $1 AND user_id = $2) as "exists!""#,
        context_id,
        user_id.0
    )
    .fetch_one(&mut **executor)
    .await
    .context("Failed to check the owner of the context")?)
}

async fn task_belongs_to_user(
    executor: &mut Transaction<'_, Postgres>,
    task_id: Uuid,
    user_id: UserId,
) -> Result<bool, UniversalInboxError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM task WHERE id = $1 AND user_id = $2) as "exists!""#,
        task_id,
        user_id.0
    )
    .fetch_one(&mut **executor)
    .await
    .context("Failed to check the owner of the task")?)
}

fn note_from_parts(
    id: Uuid,
    context_id: Uuid,
    body_enc: &[u8],
    backend_kind: String,
    backend_binding: Option<serde_json::Value>,
    created_at: NaiveDateTime,
    updated_at: NaiveDateTime,
) -> Result<Note, UniversalInboxError> {
    let backend = if backend_kind == NOTE_BACKEND_LOCAL {
        NoteBackend::Local
    } else {
        NoteBackend::External(
            NoteBackendBinding::new(
                backend_kind,
                backend_binding.unwrap_or(serde_json::Value::Null),
            )
            .map_err(|err| anyhow!("Invalid note backend in storage: {err}"))?,
        )
    };
    Ok(Note {
        id: id.into(),
        context_id: context_id.into(),
        body: decrypt_note_body(body_enc, id)?,
        backend,
        created_at: created_at.and_utc(),
        updated_at: updated_at.and_utc(),
    })
}

fn encrypt_note_body(body: &str, id: NoteId) -> Result<Vec<u8>, UniversalInboxError> {
    data_keyring()?.encrypt(body.as_bytes(), &aad(NOTE_BODY_AAD, id.0))
}

/// Decrypt `note.body_enc` of the note `id`
fn decrypt_note_body(body_enc: &[u8], id: Uuid) -> Result<String, UniversalInboxError> {
    data_keyring()?.decrypt_string(body_enc, &aad(NOTE_BODY_AAD, id))
}

/// `note.backend_kind` and `note.backend_binding` of a backend
fn note_backend_columns(backend: &NoteBackend) -> (String, Option<serde_json::Value>) {
    match backend {
        NoteBackend::Local => (NOTE_BACKEND_LOCAL.to_string(), None),
        NoteBackend::External(binding) => {
            (binding.kind().to_string(), Some(binding.binding().clone()))
        }
    }
}

fn map_write_error(e: sqlx::Error, id: Uuid, entity: &str) -> UniversalInboxError {
    let error_code = e
        .as_database_error()
        .and_then(|db_error| db_error.code().map(|code| code.to_string()));
    match error_code {
        // PG `unique_violation` error
        Some(x) if x == *"23505" => UniversalInboxError::AlreadyExists {
            source: Some(e),
            id,
        },
        // PG `check_violation` error
        Some(x) if x == *"23514" => UniversalInboxError::InvalidInputData {
            source: Some(e),
            user_error: format!("Submitted {entity} is invalid"),
        },
        _ => UniversalInboxError::Unexpected(anyhow!(
            "Failed to insert new {entity} into storage: {e}"
        )),
    }
}

fn parse_status(status: &str) -> Result<ContextStatus, UniversalInboxError> {
    status
        .parse::<ContextStatus>()
        .map_err(|err| UniversalInboxError::InvalidEnumData {
            source: err,
            output: status.to_string(),
        })
}

fn parse_provider(provider: &str) -> Result<IntegrationProviderKind, UniversalInboxError> {
    provider.parse::<IntegrationProviderKind>().map_err(|err| {
        UniversalInboxError::InvalidEnumData {
            source: err,
            output: provider.to_string(),
        }
    })
}

struct ContextRow {
    id: Uuid,
    user_id: Uuid,
    parent_id: Option<Uuid>,
    name: String,
    binding_provider: Option<String>,
    binding_source_id: Option<String>,
    binding_mirrored: Option<bool>,
    status: String,
    is_inbox: bool,
    note_id: Uuid,
    created_at: NaiveDateTime,
    updated_at: NaiveDateTime,
}

impl TryFrom<ContextRow> for Context {
    type Error = UniversalInboxError;

    fn try_from(row: ContextRow) -> Result<Self, Self::Error> {
        // The binding columns are all set or all NULL (`context_binding_all_or_none`)
        let binding = match (
            row.binding_provider,
            row.binding_source_id,
            row.binding_mirrored,
        ) {
            (Some(provider), Some(source_id), Some(mirrored)) => Some(
                ContextBinding::new(parse_provider(&provider)?, source_id.into(), mirrored)
                    .map_err(|err| anyhow!("Invalid context binding in storage: {err}"))?,
            ),
            (None, None, None) => None,
            _ => {
                return Err(UniversalInboxError::Unexpected(anyhow!(
                    "Partial context binding in storage for context {}",
                    row.id
                )));
            }
        };

        Ok(Context {
            id: row.id.into(),
            user_id: row.user_id.into(),
            parent_id: row.parent_id.map(Into::into),
            name: row.name,
            binding,
            status: parse_status(&row.status)?,
            is_inbox: row.is_inbox,
            note_id: row.note_id.into(),
            created_at: DateTime::<Utc>::from_naive_utc_and_offset(row.created_at, Utc),
            updated_at: DateTime::<Utc>::from_naive_utc_and_offset(row.updated_at, Utc),
        })
    }
}

struct AttachmentRow {
    id: Uuid,
    user_id: Uuid,
    context_id: Option<Uuid>,
    task_id: Option<Uuid>,
    kind: String,
    url: String,
    title: Option<String>,
    provider: Option<String>,
    enrichment: Option<serde_json::Value>,
    position: i32,
    created_at: NaiveDateTime,
    updated_at: NaiveDateTime,
}

impl TryFrom<AttachmentRow> for Attachment {
    type Error = UniversalInboxError;

    fn try_from(row: AttachmentRow) -> Result<Self, Self::Error> {
        // Exactly one target is set (`attachment_has_one_target`)
        let attached_to = match (row.context_id, row.task_id) {
            (Some(context_id), None) => (AttachableKind::Context, context_id),
            (None, Some(task_id)) => (AttachableKind::Task, task_id),
            _ => {
                return Err(UniversalInboxError::Unexpected(anyhow!(
                    "Attachment {} has no or two targets in storage",
                    row.id
                )));
            }
        };
        let kind = row.kind.parse::<AttachmentKind>().map_err(|err| {
            UniversalInboxError::InvalidEnumData {
                source: err,
                output: row.kind.clone(),
            }
        })?;
        let url = Url::parse(&row.url).map_err(|err| UniversalInboxError::InvalidUrlData {
            source: err,
            output: row.url.clone(),
        })?;

        let enrichment = row
            .enrichment
            .map(serde_json::from_value::<AttachmentEnrichment>)
            .transpose()
            .context("Failed to parse the enrichment of an attachment")?;

        let provider = row.provider.as_deref().map(parse_provider).transpose()?;
        let link = match (kind, provider, enrichment) {
            (AttachmentKind::Url, None, None) => AttachmentLink::Url,
            (AttachmentKind::ThirdPartyItem, Some(provider), Some(enrichment)) => {
                AttachmentLink::ThirdPartyItem {
                    provider,
                    enrichment,
                }
            }
            _ => {
                return Err(UniversalInboxError::Unexpected(anyhow!(
                    "Attachment {} has an inconsistent kind, provider and enrichment in storage",
                    row.id
                )));
            }
        };

        Attachment::from_parts(
            AttachmentId(row.id),
            row.user_id.into(),
            attached_to,
            url,
            row.title,
            link,
            row.position,
            DateTime::<Utc>::from_naive_utc_and_offset(row.created_at, Utc),
            DateTime::<Utc>::from_naive_utc_and_offset(row.updated_at, Utc),
        )
        .map_err(|err| {
            UniversalInboxError::Unexpected(anyhow!(
                "Attachment {} is invalid in storage: {err}",
                row.id
            ))
        })
    }
}
