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

        let link = self
            .read_link(user_id, attachment.id, attachment.url())
            .await;

        let mut transaction = self.repository.begin().await?;
        let link = self
            .keep_link_if_connected(&mut transaction, user_id, link)
            .await?;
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

    /// Change the title (`Some(None)`: none), the url or the position (`0`: first, past the end:
    /// last) of the attachment `id`. An absent field is left as is. A given url is read by its
    /// provider like a new attachment, and is a plain link when the provider cannot read it.
    #[tracing::instrument(
        level = "debug",
        skip_all,
        fields(
            { attr::USER_ID } = user_id.to_string(),
            { attr::ATTACHMENT_ID } = id.to_string()
        )
    )]
    pub async fn update_attachment(
        &self,
        user_id: UserId,
        id: AttachmentId,
        title: Option<Option<String>>,
        url: Option<Url>,
        position: Option<usize>,
    ) -> Result<Attachment, UniversalInboxError> {
        let mut transaction = self.repository.begin().await?;
        let read = self.get_attachment(&mut transaction, user_id, id).await?;
        let attached_to = read.attached_to;
        transaction
            .commit()
            .await
            .context("Failed to commit the read of the attachment")?;
        let url = url.filter(|url| url != read.url());
        let new_link = match &url {
            Some(url) => Some(self.read_link(user_id, id, url).await),
            None => None,
        };

        // Locks in the order of a disconnect (connection, then attachments) and of a reorder
        // (attachments by id), so that neither can deadlock with this update
        let mut transaction = self.repository.begin().await?;
        let new_link = match new_link {
            Some(link) => Some(
                self.keep_link_if_connected(&mut transaction, user_id, link)
                    .await?,
            ),
            None => None,
        };
        if let Some(position) = position {
            let mut ordered_ids: Vec<AttachmentId> = self
                .repository
                .list_attachments(&mut transaction, user_id, attached_to)
                .await?
                .into_iter()
                .map(|attachment| attachment.id)
                .filter(|other| *other != id)
                .collect();
            ordered_ids.insert(position.min(ordered_ids.len()), id);
            self.repository
                .reorder_attachments(&mut transaction, user_id, attached_to, &ordered_ids)
                .await?;
        }
        let current = self.get_attachment(&mut transaction, user_id, id).await?;
        let attachment = attachment_with(
            &current,
            url.unwrap_or_else(|| current.url().clone()),
            title.unwrap_or_else(|| current.title().map(str::to_string)),
            new_link.unwrap_or_else(|| current.link.clone()),
        )?;
        self.repository
            .update_attachment(&mut transaction, &attachment)
            .await?;

        let attachment = self.get_attachment(&mut transaction, user_id, id).await?;
        transaction
            .commit()
            .await
            .context("Failed to commit the update of the attachment")?;
        Ok(attachment)
    }

    /// The attachment `id` of the user, locked until the transaction ends
    async fn get_attachment(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        id: AttachmentId,
    ) -> Result<Attachment, UniversalInboxError> {
        self.repository
            .get_attachment_for_update(executor, id, user_id)
            .await?
            .ok_or_else(|| UniversalInboxError::ItemNotFound(format!("Attachment {id} not found")))
    }

    /// What the provider that owns `url` knows of it. Never fails: a link the provider cannot
    /// read, or a provider that fails, gives a plain link. Called with no transaction open.
    async fn read_link(&self, user_id: UserId, id: AttachmentId, url: &Url) -> AttachmentLink {
        let Some(provider) = attachment_provider(url) else {
            return AttachmentLink::Url;
        };
        match self.enrich_attachment(user_id, provider, url).await {
            Ok(Some(link)) => link,
            Ok(None) => AttachmentLink::Url,
            Err(error) => {
                warn!(
                    { attr::ATTACHMENT_ID } = id.to_string(),
                    "Failed to enrich an attachment, kept as a plain link: {error:?}"
                );
                AttachmentLink::Url
            }
        }
    }

    /// `link`, if the user's connection to its provider is still `Validated`, under a shared lock
    /// that holds back a disconnect until the transaction ends. A plain link otherwise.
    async fn keep_link_if_connected(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        link: AttachmentLink,
    ) -> Result<AttachmentLink, UniversalInboxError> {
        Ok(match link {
            AttachmentLink::ThirdPartyItem { provider, .. }
                if !self
                    .repository
                    .lock_validated_connection(executor, user_id, provider)
                    .await? =>
            {
                AttachmentLink::Url
            }
            link => link,
        })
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

/// `current` with a new url, title and link, validated like a new attachment
fn attachment_with(
    current: &Attachment,
    url: Url,
    title: Option<String>,
    link: AttachmentLink,
) -> Result<Attachment, UniversalInboxError> {
    Attachment::from_parts(
        current.id,
        current.user_id,
        current.attached_to,
        url,
        title,
        link,
        current.position,
        current.created_at,
        Utc::now(),
    )
    .map_err(|err| UniversalInboxError::InvalidInputData {
        source: None,
        user_error: err.to_string(),
    })
}
