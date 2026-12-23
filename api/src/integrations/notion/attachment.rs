//! What Notion knows of the links a user attached to a context or a task: the title, the icon,
//! the last edit and the parent pages of a page, read with the user's own Notion connection.

use anyhow::Context as _;
use tracing::warn;
use url::Url;

use universal_inbox::{
    context::{
        AttachmentEnrichment, AttachmentIcon, AttachmentLink, attachment_provider, notion_page_id,
    },
    integration_connection::provider::IntegrationProviderKind,
    user::UserId,
};

use crate::{
    integrations::oauth2::AccessToken, observability::attr, repository::context::ContextRepository,
    universal_inbox::UniversalInboxError,
};

use super::{NotionService, RawNotionBlockParent, RawNotionIcon, is_access_denied, webhook};

/// How many parent pages are read to build the breadcrumb of an attached page.
const MAX_BREADCRUMB_HOPS: usize = 3;

impl RawNotionIcon {
    /// The icon to show next to the attachment. An external image that is not an http(s) link
    /// is dropped, not refused: the page is still enriched.
    fn into_attachment_icon(self) -> Option<AttachmentIcon> {
        match self {
            RawNotionIcon::Emoji { emoji } => Some(AttachmentIcon::Emoji(emoji)),
            RawNotionIcon::External { external } => Url::parse(&external.url)
                .ok()
                .and_then(|url| AttachmentIcon::image(url).ok()),
            RawNotionIcon::Other => None,
        }
    }
}

impl NotionService {
    /// What the user's Notion integration reads of the page `url` opens. `None` when the user has
    /// no validated Notion connection, `url` opens no page, or the page is not shared with the
    /// integration: the attachment then stays a plain link. Notion is read with no transaction
    /// open.
    pub async fn enrich_attachment(
        &self,
        user_id: UserId,
        url: &Url,
    ) -> Result<Option<AttachmentEnrichment>, UniversalInboxError> {
        let mut transaction = self.repository.begin().await?;
        let token = self
            .integration_connection_service
            .read()
            .await
            .find_access_token(&mut transaction, IntegrationProviderKind::Notion, user_id)
            .await?;
        transaction
            .commit()
            .await
            .context("Failed to commit the read of the Notion access token")?;
        let Some((access_token, _)) = token else {
            return Ok(None);
        };
        self.fetch_attachment_enrichment(&access_token, url).await
    }

    async fn fetch_attachment_enrichment(
        &self,
        access_token: &AccessToken,
        url: &Url,
    ) -> Result<Option<AttachmentEnrichment>, UniversalInboxError> {
        let Some(page_id) = notion_page_id(url) else {
            return Ok(None);
        };
        let page = match self.get_page(access_token, &page_id).await {
            Ok(page) => page,
            Err(error) if is_access_denied(&error) => return Ok(None),
            Err(error) => return Err(error),
        };

        let mut breadcrumb = vec![];
        let mut parent = page.parent.clone();
        for _ in 0..MAX_BREADCRUMB_HOPS {
            let Some(RawNotionBlockParent::PageId { page_id }) = parent else {
                break;
            };
            if !webhook::is_notion_id(&page_id) {
                break;
            }
            let parent_page = match self.get_page(access_token, &page_id).await {
                Ok(parent_page) => parent_page,
                Err(error) if is_access_denied(&error) => break,
                Err(error) => return Err(error),
            };
            breadcrumb.push(parent_page.title());
            parent = parent_page.parent;
        }
        breadcrumb.reverse();

        Ok(Some(AttachmentEnrichment {
            title: page.title(),
            last_edited_at: page.last_edited_time,
            breadcrumb,
            icon: page.icon.and_then(RawNotionIcon::into_attachment_icon),
        }))
    }

    /// Enrich the Notion links the user attached, now that the integration is syncing: a plain
    /// link the integration can read becomes a `ThirdPartyItem`, an enriched one is refreshed,
    /// and one the integration cannot read any more goes back to a plain link. A link whose
    /// provider fails (an outage, a rate limit) is left as it is.
    ///
    /// Notion is read with no transaction open. The writes are made under a shared lock on the
    /// connection, which holds back a disconnect, and only if the connection is still `Validated`:
    /// a disconnect that came in between is never undone.
    pub async fn refresh_attachments(&self, user_id: UserId) -> Result<(), UniversalInboxError> {
        let mut transaction = self.repository.begin().await?;
        let token = self
            .integration_connection_service
            .read()
            .await
            .find_access_token(&mut transaction, IntegrationProviderKind::Notion, user_id)
            .await?;
        let attachments = self
            .repository
            .list_user_attachments(&mut transaction, user_id)
            .await?;
        transaction
            .commit()
            .await
            .context("Failed to commit the read of the attachments to refresh")?;
        let Some((access_token, _)) = token else {
            return Ok(());
        };

        let mut changes = vec![];
        for attachment in attachments {
            if attachment_provider(attachment.url()) != Some(IntegrationProviderKind::Notion) {
                continue;
            }
            let link = match self
                .fetch_attachment_enrichment(&access_token, attachment.url())
                .await
            {
                Ok(Some(enrichment)) => AttachmentLink::ThirdPartyItem {
                    provider: IntegrationProviderKind::Notion,
                    enrichment,
                },
                Ok(None) => AttachmentLink::Url,
                Err(error) => {
                    warn!(
                        { attr::ATTACHMENT_ID } = attachment.id.to_string(),
                        "Failed to enrich a Notion attachment, left as it is: {error:?}"
                    );
                    continue;
                }
            };
            if link != attachment.link {
                changes.push((attachment.id, attachment.url().clone(), link));
            }
        }
        if changes.is_empty() {
            return Ok(());
        }

        changes.sort_by_key(|(id, _, _)| id.0);
        let mut transaction = self.repository.begin().await?;
        if self
            .repository
            .lock_validated_connection(&mut transaction, user_id, IntegrationProviderKind::Notion)
            .await?
        {
            for (id, url, link) in &changes {
                self.repository
                    .update_attachment_link(&mut transaction, *id, url, link)
                    .await?;
            }
        }
        transaction
            .commit()
            .await
            .context("Failed to commit the refreshed attachments")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::*;
    use serde_json::{Value, json};

    use crate::integrations::notion::RawNotionPage;

    fn page_icon(icon: Value) -> Option<AttachmentIcon> {
        let page: RawNotionPage = serde_json::from_value(json!({
            "id": "page-id",
            "url": "https://www.notion.so/Roadmap-pageid",
            "created_by": null,
            "icon": icon
        }))
        .unwrap();
        page.icon.and_then(RawNotionIcon::into_attachment_icon)
    }

    #[rstest]
    #[case(
        json!({ "type": "emoji", "emoji": "🗺️" }),
        Some(AttachmentIcon::Emoji("🗺️".to_string()))
    )]
    #[case(
        json!({ "type": "external", "external": { "url": "https://example.com/icon.png" } }),
        Some(AttachmentIcon::image(Url::parse("https://example.com/icon.png").unwrap()).unwrap())
    )]
    #[case(json!({ "type": "external", "external": { "url": "javascript:alert(1)" } }), None)]
    #[case(json!({ "type": "external", "external": { "url": "not a url" } }), None)]
    #[case(
        json!({
            "type": "file",
            "file": { "url": "https://s3.amazonaws.com/icon.png", "expiry_time": "2026-12-23T12:00:00Z" }
        }),
        None
    )]
    #[case(
        json!({
            "type": "custom_emoji",
            "custom_emoji": { "id": "e1", "name": "party", "url": "https://s3.amazonaws.com/party.png" }
        }),
        None
    )]
    #[case(json!({ "type": "icon", "icon": { "name": "map" } }), None)]
    #[case(Value::Null, None)]
    fn test_the_page_icon_shown_next_to_an_attachment(
        #[case] icon: Value,
        #[case] expected: Option<AttachmentIcon>,
    ) {
        assert_eq!(page_icon(icon), expected);
    }
}
