//! The links attached to a context or to a task. A link is accepted whatever the integrations
//! connected: it is enriched only when the provider that owns it is connected and can read it,
//! and stays a plain link otherwise (see [`universal_inbox::context::Attachment`]).

use anyhow::Context as _;
use chrono::Utc;
use sqlx::{Postgres, Transaction};
use tracing::warn;
use url::Url;
use uuid::Uuid;

use universal_inbox::{
    context::{AttachableKind, Attachment, AttachmentId, AttachmentLink, attachment_provider},
    integration_connection::provider::IntegrationProviderKind,
    user::UserId,
};

use crate::{
    observability::attr,
    repository::context::ContextRepository,
    universal_inbox::{UniversalInboxError, task::service::TaskService},
};

impl TaskService {
    /// Attach `url` at the end of the attachments of the context or task. Only an http(s) link is
    /// accepted. Enrichment never fails the call: a link the provider cannot read, or a provider
    /// that fails, gives a plain link.
    ///
    /// The provider is read with no transaction open. The link is stored under a shared lock on the
    /// connection, which holds back a disconnect, and stays enriched only if the connection is
    /// still `Validated`: a link added during a disconnect is never left enriched.
    #[tracing::instrument(level = "debug", skip_all, fields({ attr::USER_ID } = user_id.to_string()))]
    pub async fn add_attachment(
        &self,
        user_id: UserId,
        attached_to: (AttachableKind, Uuid),
        url: Url,
        title: Option<String>,
    ) -> Result<Attachment, UniversalInboxError> {
        let mut transaction = self.repository.begin().await?;
        self.check_attachable_owner(&mut transaction, user_id, attached_to)
            .await?;
        transaction
            .commit()
            .await
            .context("Failed to commit the check of the attachable")?;
        let attachment =
            Attachment::new(user_id, attached_to, url, title, 0, Utc::now()).map_err(|err| {
                UniversalInboxError::InvalidInputData {
                    source: None,
                    user_error: err.to_string(),
                }
            })?;

        let link = match attachment_provider(attachment.url()) {
            Some(provider) => match self
                .enrich_attachment(user_id, provider, attachment.url())
                .await
            {
                Ok(Some(link)) => link,
                Ok(None) => AttachmentLink::Url,
                Err(error) => {
                    warn!(
                        { attr::ATTACHMENT_ID } = attachment.id.to_string(),
                        "Failed to enrich a new attachment, kept as a plain link: {error:?}"
                    );
                    AttachmentLink::Url
                }
            },
            None => AttachmentLink::Url,
        };

        let mut transaction = self.repository.begin().await?;
        let link = match link {
            AttachmentLink::ThirdPartyItem { provider, .. }
                if !self
                    .repository
                    .lock_validated_connection(&mut transaction, user_id, provider)
                    .await? =>
            {
                AttachmentLink::Url
            }
            link => link,
        };
        let position = self
            .repository
            .list_attachments(&mut transaction, user_id, attached_to)
            .await?
            .last()
            .map_or(0, |attachment| attachment.position + 1);
        let attachment = Attachment::from_parts(
            attachment.id,
            user_id,
            attached_to,
            attachment.url().clone(),
            attachment.title().map(str::to_string),
            link,
            position,
            attachment.created_at,
            attachment.updated_at,
        )
        .map_err(|err| UniversalInboxError::InvalidInputData {
            source: None,
            user_error: err.to_string(),
        })?;

        let attachment = self
            .repository
            .create_attachment(&mut transaction, Box::new(attachment))
            .await?;
        transaction
            .commit()
            .await
            .context("Failed to commit the new attachment")?;
        Ok(*attachment)
    }

    async fn check_attachable_owner(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        attached_to: (AttachableKind, Uuid),
    ) -> Result<(), UniversalInboxError> {
        let (kind, id) = attached_to;
        if !self
            .repository
            .attachable_belongs_to_user(executor, user_id, attached_to)
            .await?
        {
            return Err(UniversalInboxError::InvalidInputData {
                source: None,
                user_error: format!("{kind} {id} not found"),
            });
        }
        Ok(())
    }

    /// `None` when the provider cannot read the link, or the user has no connection to it
    async fn enrich_attachment(
        &self,
        user_id: UserId,
        provider: IntegrationProviderKind,
        url: &Url,
    ) -> Result<Option<AttachmentLink>, UniversalInboxError> {
        match provider {
            IntegrationProviderKind::Notion => Ok(self
                .notion_service
                .enrich_attachment(user_id, url)
                .await?
                .map(|enrichment| AttachmentLink::ThirdPartyItem {
                    provider,
                    enrichment,
                })),
            _ => Ok(None),
        }
    }

    /// The attachments of the user on the context or task, in the order the user gave them
    #[tracing::instrument(level = "debug", skip_all, fields({ attr::USER_ID } = user_id.to_string()))]
    pub async fn list_attachments(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        attached_to: (AttachableKind, Uuid),
    ) -> Result<Vec<Attachment>, UniversalInboxError> {
        self.check_attachable_owner(executor, user_id, attached_to)
            .await?;
        self.repository
            .list_attachments(executor, user_id, attached_to)
            .await
    }

    /// Give the attachments of the context or task the order `ordered_ids`, which must list each
    /// of them exactly once
    #[tracing::instrument(level = "debug", skip_all, fields({ attr::USER_ID } = user_id.to_string()))]
    pub async fn reorder_attachments(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        attached_to: (AttachableKind, Uuid),
        ordered_ids: &[AttachmentId],
    ) -> Result<(), UniversalInboxError> {
        self.check_attachable_owner(executor, user_id, attached_to)
            .await?;
        self.repository
            .reorder_attachments(executor, user_id, attached_to, ordered_ids)
            .await
    }

    #[tracing::instrument(level = "debug", skip_all, fields({ attr::USER_ID } = user_id.to_string()))]
    pub async fn remove_attachment(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        id: AttachmentId,
    ) -> Result<(), UniversalInboxError> {
        if !self
            .repository
            .delete_attachment(executor, id, user_id)
            .await?
        {
            return Err(UniversalInboxError::ItemNotFound(format!(
                "Attachment {id} not found"
            )));
        }
        Ok(())
    }
}
