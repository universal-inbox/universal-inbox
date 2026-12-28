//! Writes to the context tree under its ownership rules (see [`universal_inbox::context`]): the
//! provider owns the name and the parent of a mirrored context, Universal Inbox those of every
//! other one. A context created under a mirrored parent, or at the root of the context provider,
//! is created in the provider first, then bound to the project the provider returns.

use anyhow::{Context as _, anyhow};
use chrono::Utc;
use sqlx::{Acquire, Postgres, Transaction};
use tracing::{error, info};
use uuid::Uuid;

use universal_inbox::{
    context::{
        AttachableKind, Context, ContextBinding, ContextCounts, ContextCreation, ContextDetail,
        ContextId, ContextNode, ContextStatus, ContextStatusChange, ContextWriteError,
        NOTE_BODY_MAX_BYTES, Note, NoteBackend, NoteId, UpstreamCreationFailure, UpstreamProvider,
        check_context_archive, check_context_rename, check_context_reparent, context_capabilities,
        context_tree, plan_context_creation, plan_keep_as_local, plan_ticktick_folder_creation,
        upstream_creation_failed_message,
    },
    integration_connection::provider::IntegrationProviderKind,
    task::{ProjectId, TaskStatus, TaskSummaryWithStatus},
    third_party::integrations::ticktick::is_ticktick_folder_source_id,
    user::{UserId, UserPreferences, UserPreferencesPatch},
};

use crate::{
    integrations::oauth2::AccessToken,
    observability::attr,
    repository::{
        context::ContextRepository, task::TaskRepository,
        user_preferences::UserPreferencesRepository,
    },
    universal_inbox::{UniversalInboxError, task::service::TaskService},
};

/// Why a provider could not create the project of a new context, with its cause
pub struct UpstreamCreationError {
    pub failure: UpstreamCreationFailure,
    pub source: UniversalInboxError,
}

impl From<UniversalInboxError> for UpstreamCreationError {
    fn from(source: UniversalInboxError) -> Self {
        Self {
            failure: UpstreamCreationFailure::Unknown,
            source,
        }
    }
}

/// A project just created in the provider for a new context
struct UpstreamProject {
    provider: UpstreamProvider,
    source_id: ProjectId,
    access_token: AccessToken,
}

impl TaskService {
    /// Create the context `name` under `parent_id` (`None`: at the root) with an empty note.
    ///
    /// Under a mirrored parent, or at the root when the user's context provider is connected (see
    /// [`universal_inbox::context::context_provider`]), the project is created in the provider
    /// first and the context is bound to it: a provider failure stores nothing, and a failure to
    /// insert the context deletes the project again. With `ticktick_folder`, a TickTick folder is
    /// created the same way, at the root of TickTick as the context provider only. When the sync
    /// has already mirrored the new project, that context is returned instead of a second one. If
    /// the caller's commit fails afterwards, the project stays in the provider and the next sync
    /// mirrors it.
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    pub async fn create_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        name: &str,
        parent_id: Option<ContextId>,
        ticktick_folder: bool,
    ) -> Result<Context, UniversalInboxError> {
        let name = context_name(name)?;
        let parent = match parent_id {
            Some(parent_id) => Some(
                self.repository
                    .get_context(executor, parent_id)
                    .await?
                    .filter(|parent| parent.user_id == user_id)
                    .ok_or_else(|| {
                        UniversalInboxError::ItemNotFound(format!("Context {parent_id} not found"))
                    })?,
            ),
            None => None,
        };

        let parent_of_parent = match parent.as_ref().and_then(|parent| parent.parent_id) {
            Some(id) => self
                .repository
                .get_context(executor, id)
                .await?
                .filter(|context| context.user_id == user_id),
            None => None,
        };

        let context_provider = match parent {
            Some(_) => None,
            None => self
                .repository
                .get_context_provider_inputs(executor, user_id)
                .await?
                .connected_context_provider(),
        };
        let upstream = if ticktick_folder {
            plan_ticktick_folder_creation(parent.as_ref(), context_provider)
                .map_err(ownership_error)?;
            Some(
                self.create_ticktick_folder(executor, user_id, &name)
                    .await
                    .map_err(|err| upstream_write_failed(&name, UpstreamProvider::TickTick, err))?,
            )
        } else {
            match plan_context_creation(
                parent.as_ref(),
                parent_of_parent.as_ref(),
                context_provider,
            )
            .map_err(ownership_error)?
            {
                ContextCreation::Local => {
                    self.assert_can_activate_context(executor, user_id).await?;
                    None
                }
                ContextCreation::Upstream {
                    provider,
                    parent_source_id,
                } => Some(
                    self.create_upstream_project(
                        executor,
                        user_id,
                        provider,
                        &name,
                        parent_source_id.as_ref(),
                    )
                    .await
                    .map_err(|err| upstream_write_failed(&name, provider, err))?,
                ),
            }
        };

        let binding = upstream
            .as_ref()
            .map(|upstream| {
                ContextBinding::new(upstream.provider.into(), upstream.source_id.clone(), true)
            })
            .transpose()
            .map_err(|err| anyhow!("Cannot bind the new context: {err}"))?;
        let now = Utc::now();
        let context = Box::new(Context {
            id: ContextId(Uuid::new_v4()),
            user_id,
            parent_id,
            name,
            binding,
            status: ContextStatus::Active,
            is_inbox: false,
            note_id: NoteId(Uuid::new_v4()),
            created_at: now,
            updated_at: now,
        });

        match (self.insert_in_savepoint(executor, context).await, upstream) {
            (stored, None) | (stored @ Ok(_), Some(_)) => stored,
            // The sync mirrored the new project first: its context is the one
            (Err(UniversalInboxError::AlreadyExists { .. }), Some(upstream)) => {
                self.get_mirrored_context(executor, user_id, &upstream)
                    .await
            }
            (Err(err), Some(upstream)) => {
                self.delete_upstream_project(user_id, &upstream).await;
                Err(err)
            }
        }
    }

    /// Rename the context `id` to `name` and move it under `parent_id` (`Some(None)`: to the
    /// root). An absent field, or a field set to its current value, is left as is. Only a
    /// context Universal Inbox owns is written, never under a parent the provider owns the
    /// children of.
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::USER_ID } = user_id.to_string(),
            { attr::CONTEXT_ID } = id.to_string()
        )
    )]
    pub async fn update_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        id: ContextId,
        name: Option<&str>,
        parent_id: Option<Option<ContextId>>,
    ) -> Result<Context, UniversalInboxError> {
        self.repository.lock_context_tree(executor, user_id).await?;
        let contexts = self
            .repository
            .list_contexts_for_user(executor, user_id)
            .await?;
        let find = |id: ContextId| {
            contexts
                .iter()
                .find(|context| context.id == id)
                .ok_or_else(|| UniversalInboxError::ItemNotFound(format!("Context {id} not found")))
        };
        let context = find(id)?;

        let name = name
            .map(context_name)
            .transpose()?
            .unwrap_or_else(|| context.name.clone());
        let parent_id = parent_id.unwrap_or(context.parent_id);
        let parent = parent_id.map(find).transpose()?;
        check_context_rename(context, &name).map_err(ownership_error)?;
        check_context_reparent(context, parent, &contexts).map_err(ownership_error)?;
        if name == context.name && parent_id == context.parent_id {
            return Ok(context.clone());
        }

        self.repository
            .update_owned_context(executor, id, &name, parent_id)
            .await
    }

    /// Returns the context provider of the user (see
    /// [`universal_inbox::context::context_provider`]), stored once both task managers are
    /// connected. The contexts mirrored from the other task manager, its inbox aside, are
    /// released: they stay bound to their project, so a Linear or Slack default set to one still
    /// sends its tasks there, and are mirrored again once it is the context provider. The context
    /// tree stays locked until the transaction ends: a sync mirrors the tree of the provider it
    /// read, while a change of provider waits.
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    pub async fn apply_context_provider(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<Option<IntegrationProviderKind>, UniversalInboxError> {
        self.repository.lock_context_tree(executor, user_id).await?;
        let inputs = self
            .repository
            .get_context_provider_inputs(executor, user_id)
            .await?;
        let Some(context_provider) = inputs.context_provider().map(IntegrationProviderKind::from)
        else {
            return Ok(None);
        };
        if inputs.needs_pinning() {
            self.repository
                .create_or_update_user_preferences(
                    executor,
                    user_id,
                    &UserPreferencesPatch {
                        context_provider_kind: Some(Some(context_provider)),
                        ..Default::default()
                    },
                )
                .await?;
        }
        let released = self
            .repository
            .stop_mirroring_contexts(executor, user_id, context_provider)
            .await?;
        if !released.is_empty() {
            info!(
                { attr::USER_ID } = user_id.to_string(),
                "Stopped mirroring {} context(s) of a task manager other than the context \
                 provider {context_provider}",
                released.len()
            );
        }
        Ok(Some(context_provider))
    }

    /// Patch the preferences of the user. A change of context provider stops mirroring the
    /// contexts of the previous one at once; the tree of the new one is mirrored on its next
    /// sync.
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    pub async fn patch_user_preferences(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        patch: &UserPreferencesPatch,
    ) -> Result<UserPreferences, UniversalInboxError> {
        if let Some(Some(kind)) = patch.context_provider_kind
            && UpstreamProvider::of(kind).is_none()
        {
            return Err(UniversalInboxError::InvalidInputData {
                source: None,
                user_error: format!("{kind} cannot be the context provider"),
            });
        }
        if patch.context_provider_kind.is_some() {
            self.repository.lock_context_tree(executor, user_id).await?;
        }
        let preferences = self
            .repository
            .create_or_update_user_preferences(executor, user_id, patch)
            .await?;
        if patch.context_provider_kind.is_none() {
            return Ok(preferences);
        }
        self.apply_context_provider(executor, user_id).await?;
        self.repository
            .get_user_preferences(executor, user_id)
            .await?
            .ok_or_else(|| {
                UniversalInboxError::ItemNotFound(format!(
                    "Preferences of user {user_id} not found"
                ))
            })
    }

    /// The context tree of the user: the contexts with `status` (`None`: every one), with their
    /// ancestors whatever their status, so that every `parent_id` is in the tree, each with the
    /// number of attachments and active tasks it holds
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields({ attr::USER_ID } = user_id.to_string())
    )]
    pub async fn list_contexts(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        status: Option<ContextStatus>,
    ) -> Result<Vec<ContextNode>, UniversalInboxError> {
        let contexts = self
            .repository
            .list_contexts_for_user(executor, user_id)
            .await?;
        let counts = self
            .repository
            .count_context_contents(executor, user_id)
            .await?;
        Ok(context_tree(&contexts, status, &counts))
    }

    /// The context `id` with its attachments, its active tasks and its note
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::USER_ID } = user_id.to_string(),
            { attr::CONTEXT_ID } = id.to_string()
        )
    )]
    pub async fn get_context_detail(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        id: ContextId,
    ) -> Result<ContextDetail, UniversalInboxError> {
        let context = self.get_owned_context(executor, user_id, id).await?;
        let parent = match context.parent_id {
            Some(parent_id) => self.repository.get_context(executor, parent_id).await?,
            None => None,
        };
        let attachments = self
            .repository
            .list_attachments(executor, user_id, (AttachableKind::Context, id.0))
            .await?;
        let task_ids = self
            .repository
            .find_task_ids_in_context(executor, user_id, id, TaskStatus::Active)
            .await?;
        let mut tasks = self.repository.get_tasks(executor, task_ids).await?;
        tasks.retain(|task| task.status == TaskStatus::Active && task.context_id == id);
        tasks.sort_by_key(|task| (task.created_at, task.id.0));
        let note = self.get_note(executor, user_id, id).await?;

        Ok(ContextDetail {
            node: ContextNode {
                capabilities: context_capabilities(&context, parent.as_ref()),
                counts: ContextCounts {
                    attachment_count: attachments.len(),
                    active_task_count: tasks.len(),
                },
                context,
            },
            attachments,
            tasks: tasks.into_iter().map(TaskSummaryWithStatus::from).collect(),
            note,
        })
    }

    /// Archive (`archived`) or unarchive the context `id`, a context Universal Inbox owns: the
    /// provider owns the archive state of a synced one. Its children keep their own status.
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::USER_ID } = user_id.to_string(),
            { attr::CONTEXT_ID } = id.to_string(),
            archived = archived
        )
    )]
    pub async fn set_context_archived(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        id: ContextId,
        archived: bool,
    ) -> Result<Context, UniversalInboxError> {
        let context = self.get_owned_context(executor, user_id, id).await?;
        check_context_archive(&context).map_err(ownership_error)?;
        let change = if archived {
            ContextStatusChange::Archive
        } else {
            if context.status == ContextStatus::Archived {
                self.assert_can_activate_context(executor, user_id).await?;
            }
            ContextStatusChange::Unarchive
        };
        self.repository
            .update_context_status(executor, id, change)
            .await
    }

    /// "Keep as local": unbind the tombstoned context `id` into a plain local context, which
    /// Universal Inbox owns from then on. It stays under its parent, unless the provider owns
    /// the children of that parent: it then goes to the root.
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::USER_ID } = user_id.to_string(),
            { attr::CONTEXT_ID } = id.to_string()
        )
    )]
    pub async fn keep_context_as_local(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        id: ContextId,
    ) -> Result<Context, UniversalInboxError> {
        self.repository.lock_context_tree(executor, user_id).await?;
        let context = self.get_owned_context(executor, user_id, id).await?;
        let parent = match context.parent_id {
            Some(parent_id) => self.repository.get_context(executor, parent_id).await?,
            None => None,
        };
        let parent_id = plan_keep_as_local(&context, parent.as_ref()).map_err(ownership_error)?;
        self.assert_can_activate_context(executor, user_id).await?;
        self.repository
            .keep_context_as_local(executor, id, parent_id)
            .await
    }

    /// The note of the context `context_id`, whatever the status of the context: the note of an
    /// archived or tombstoned context stays readable
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::USER_ID } = user_id.to_string(),
            { attr::CONTEXT_ID } = context_id.to_string()
        )
    )]
    pub async fn get_note(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        context_id: ContextId,
    ) -> Result<Note, UniversalInboxError> {
        let context = self
            .get_owned_context(executor, user_id, context_id)
            .await?;
        let note = self
            .repository
            .get_note_for_context(executor, context.id)
            .await?
            .ok_or_else(|| anyhow!("Context {context_id} has no note"))?;
        if note.backend != NoteBackend::Local {
            return Err(UniversalInboxError::Conflict(format!(
                "The note of context {context_id} is not owned by Universal Inbox"
            )));
        }
        Ok(note)
    }

    /// Replace the whole body of the note of the context `context_id`, whatever the status of the
    /// context: the note of an archived or tombstoned context stays editable. The last write
    /// wins and saving the same body again is harmless, so a client can autosave.
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::USER_ID } = user_id.to_string(),
            { attr::CONTEXT_ID } = context_id.to_string()
        )
    )]
    pub async fn update_note(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        context_id: ContextId,
        body: &str,
    ) -> Result<Note, UniversalInboxError> {
        let context = self
            .get_owned_context(executor, user_id, context_id)
            .await?;
        if body.len() > NOTE_BODY_MAX_BYTES {
            return Err(UniversalInboxError::InvalidInputData {
                source: None,
                user_error: format!("A note is at most {NOTE_BODY_MAX_BYTES} bytes long"),
            });
        }
        self.repository
            .update_local_note_body(executor, context.note_id, body)
            .await?
            .ok_or_else(|| {
                UniversalInboxError::Conflict(format!(
                    "The note of context {context_id} is not owned by Universal Inbox"
                ))
            })
    }

    async fn get_owned_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        context_id: ContextId,
    ) -> Result<Context, UniversalInboxError> {
        self.repository
            .get_context(executor, context_id)
            .await?
            .filter(|context| context.user_id == user_id)
            .ok_or_else(|| {
                UniversalInboxError::ItemNotFound(format!("Context {context_id} not found"))
            })
    }

    async fn assert_can_activate_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
    ) -> Result<(), UniversalInboxError> {
        match &self.billing_service {
            Some(billing_service) => {
                billing_service
                    .assert_can_activate_context(executor, user_id)
                    .await
            }
            None => Ok(()),
        }
    }

    /// Store `context` with an empty note in a savepoint, so that a failed insert leaves the
    /// caller's transaction usable
    async fn insert_in_savepoint(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        context: Box<Context>,
    ) -> Result<Context, UniversalInboxError> {
        let mut savepoint = executor
            .begin()
            .await
            .context("Failed to open a savepoint while creating a context")?;
        match self
            .repository
            .create_context_with_note(&mut savepoint, context, String::new())
            .await
        {
            Ok((context, _)) => {
                savepoint
                    .commit()
                    .await
                    .context("Failed to release the savepoint while creating a context")?;
                Ok(*context)
            }
            Err(err) => {
                savepoint
                    .rollback()
                    .await
                    .context("Failed to roll back the savepoint while creating a context")?;
                Err(err)
            }
        }
    }

    async fn create_upstream_project(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        provider: UpstreamProvider,
        name: &str,
        parent_source_id: Option<&ProjectId>,
    ) -> Result<UpstreamProject, UpstreamCreationError> {
        let (source_id, access_token) = match provider {
            UpstreamProvider::Todoist => {
                let access_token = self
                    .todoist_service
                    .find_access_token(executor, user_id)
                    .await?;
                let source_id = self
                    .todoist_service
                    .create_project(&access_token, name, parent_source_id)
                    .await?;
                (source_id, access_token)
            }
            UpstreamProvider::TickTick => {
                let access_token = self
                    .ticktick_service
                    .find_access_token(executor, user_id)
                    .await?;
                let source_id = self
                    .ticktick_service
                    .create_list(&access_token, name, parent_source_id)
                    .await?;
                (source_id, access_token)
            }
        };
        Ok(UpstreamProject {
            provider,
            source_id,
            access_token,
        })
    }

    async fn create_ticktick_folder(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        name: &str,
    ) -> Result<UpstreamProject, UpstreamCreationError> {
        let access_token = self
            .ticktick_service
            .find_access_token(executor, user_id)
            .await?;
        let source_id = self
            .ticktick_service
            .create_folder(&access_token, name)
            .await?;
        Ok(UpstreamProject {
            provider: UpstreamProvider::TickTick,
            source_id,
            access_token,
        })
    }

    /// Undo [`TaskService::create_upstream_project`] or [`TaskService::create_ticktick_folder`].
    /// Best effort: a failure is logged, the next sync then mirrors the project.
    async fn delete_upstream_project(&self, user_id: UserId, upstream: &UpstreamProject) {
        let deleted = match upstream.provider {
            UpstreamProvider::Todoist => {
                self.todoist_service
                    .delete_project(&upstream.access_token, &upstream.source_id)
                    .await
            }
            UpstreamProvider::TickTick if is_ticktick_folder_source_id(&upstream.source_id.0) => {
                self.ticktick_service
                    .delete_folder(&upstream.access_token, &upstream.source_id)
                    .await
            }
            UpstreamProvider::TickTick => {
                self.ticktick_service
                    .delete_list(&upstream.access_token, &upstream.source_id)
                    .await
            }
        };
        if let Err(err) = deleted {
            error!(
                { attr::USER_ID } = user_id.to_string(),
                "Failed to delete the {} project {} created for a context that could not be \
                 stored: {err:?}",
                IntegrationProviderKind::from(upstream.provider),
                upstream.source_id
            );
        }
    }

    async fn get_mirrored_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        upstream: &UpstreamProject,
    ) -> Result<Context, UniversalInboxError> {
        let provider = IntegrationProviderKind::from(upstream.provider);
        let id = self
            .repository
            .get_mirrored_context_id(executor, user_id, provider, &upstream.source_id)
            .await?
            .ok_or_else(|| {
                anyhow!(
                    "No context mirrors the {provider} project {}",
                    upstream.source_id
                )
            })?;
        self.repository
            .get_context(executor, id)
            .await?
            .ok_or_else(|| UniversalInboxError::ItemNotFound(format!("Context {id} not found")))
    }
}

fn context_name(name: &str) -> Result<String, UniversalInboxError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(UniversalInboxError::InvalidInputData {
            source: None,
            user_error: "A project needs a name".to_string(),
        });
    }
    Ok(name.to_string())
}

fn upstream_write_failed(
    name: &str,
    provider: UpstreamProvider,
    err: UpstreamCreationError,
) -> UniversalInboxError {
    UniversalInboxError::UpstreamWriteFailed {
        message: upstream_creation_failed_message(name, provider, err.failure),
        source: Box::new(err.source),
    }
}

/// The message of `err` is shown to the user as is. A parent cycle is a request that can never
/// succeed (400); every other refusal is owed to the state of the tree (409).
fn ownership_error(err: ContextWriteError) -> UniversalInboxError {
    match err {
        ContextWriteError::ParentIsSelf { .. } | ContextWriteError::ParentIsDescendant { .. } => {
            UniversalInboxError::InvalidRequest(err.to_string())
        }
        _ => UniversalInboxError::Conflict(err.to_string()),
    }
}
