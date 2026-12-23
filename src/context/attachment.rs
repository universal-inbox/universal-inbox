use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use strum::{Display, EnumIter, EnumString, IntoStaticStr};
use url::Url;
use uuid::Uuid;

use crate::{integration_connection::provider::IntegrationProviderKind, user::UserId};

use super::{AttachmentId, ContextError};

/// A link attached to a context or to a task.
///
/// A `Url` is any http(s) link, shown with the title the user typed. A `ThirdPartyItem` is a link
/// the connected provider recognised and enriched. Dropping the enrichment gives back the `Url`
/// the attachment started as: the title the user typed is never touched.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, JsonSchema)]
#[serde(try_from = "AttachmentData")]
pub struct Attachment {
    pub id: AttachmentId,
    pub user_id: UserId,
    pub attached_to: (AttachableKind, Uuid),
    url: Url,
    title: Option<String>,
    pub link: AttachmentLink,
    pub position: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, JsonSchema)]
#[serde(tag = "type", content = "content")]
pub enum AttachmentLink {
    Url,
    ThirdPartyItem {
        provider: IntegrationProviderKind,
        enrichment: AttachmentEnrichment,
    },
}

/// What a provider knows of an attached link. Plain text, never Markdown.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, JsonSchema)]
pub struct AttachmentEnrichment {
    pub title: String,
    pub last_edited_at: Option<DateTime<Utc>>,
    /// The titles of the parents, from the root down to the parent of the item
    pub breadcrumb: Vec<String>,
    #[serde(default)]
    pub icon: Option<AttachmentIcon>,
}

/// The icon a provider shows next to an item. An image is always an http(s) link.
#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, JsonSchema)]
#[serde(tag = "type", content = "content", try_from = "AttachmentIconData")]
pub enum AttachmentIcon {
    Emoji(String),
    Image(Url),
}

/// Deserialization shape of [`AttachmentIcon`], validated through [`AttachmentIcon::image`]
#[derive(Deserialize, JsonSchema)]
#[serde(tag = "type", content = "content")]
enum AttachmentIconData {
    Emoji(String),
    Image(Url),
}

impl TryFrom<AttachmentIconData> for AttachmentIcon {
    type Error = ContextError;

    fn try_from(data: AttachmentIconData) -> Result<Self, Self::Error> {
        match data {
            AttachmentIconData::Emoji(emoji) => Ok(AttachmentIcon::Emoji(emoji)),
            AttachmentIconData::Image(url) => AttachmentIcon::image(url),
        }
    }
}

impl AttachmentIcon {
    /// An image icon: only an http(s) link is accepted.
    pub fn image(url: Url) -> Result<Self, ContextError> {
        check_http_url(&url)?;
        Ok(AttachmentIcon::Image(url))
    }
}

fn check_http_url(url: &Url) -> Result<(), ContextError> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ContextError::InvalidAttachmentUrl(format!(
            "scheme {}",
            url.scheme()
        )));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(ContextError::InvalidAttachmentUrl("no host".to_string()));
    }
    Ok(())
}

/// Deserialization shape of [`Attachment`], validated through [`Attachment::from_parts`]
#[derive(Deserialize, JsonSchema)]
struct AttachmentData {
    id: AttachmentId,
    user_id: UserId,
    attached_to: (AttachableKind, Uuid),
    url: Url,
    title: Option<String>,
    link: AttachmentLink,
    position: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl TryFrom<AttachmentData> for Attachment {
    type Error = ContextError;

    fn try_from(data: AttachmentData) -> Result<Self, Self::Error> {
        Attachment::from_parts(
            data.id,
            data.user_id,
            data.attached_to,
            data.url,
            data.title,
            data.link,
            data.position,
            data.created_at,
            data.updated_at,
        )
    }
}

impl Attachment {
    /// A new `Url` attachment: only an http(s) link is accepted.
    pub fn new(
        user_id: UserId,
        attached_to: (AttachableKind, Uuid),
        url: Url,
        title: Option<String>,
        position: i32,
        now: DateTime<Utc>,
    ) -> Result<Self, ContextError> {
        Self::from_parts(
            AttachmentId(Uuid::new_v4()),
            user_id,
            attached_to,
            url,
            title,
            AttachmentLink::Url,
            position,
            now,
            now,
        )
    }

    /// The single constructor: every other way to get an `Attachment` goes through it.
    #[expect(
        clippy::too_many_arguments,
        reason = "every column of the attachments row: one constructor validates all of them"
    )]
    pub fn from_parts(
        id: AttachmentId,
        user_id: UserId,
        attached_to: (AttachableKind, Uuid),
        url: Url,
        title: Option<String>,
        link: AttachmentLink,
        position: i32,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> Result<Self, ContextError> {
        check_http_url(&url)?;
        let title = title
            .map(|title| title.trim().to_string())
            .filter(|title| !title.is_empty());

        Ok(Self {
            id,
            user_id,
            attached_to,
            url,
            title,
            link,
            position,
            created_at,
            updated_at,
        })
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    /// What the user typed. Plain text, never Markdown.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn kind(&self) -> AttachmentKind {
        match self.link {
            AttachmentLink::Url => AttachmentKind::Url,
            AttachmentLink::ThirdPartyItem { .. } => AttachmentKind::ThirdPartyItem,
        }
    }

    pub fn provider(&self) -> Option<IntegrationProviderKind> {
        match &self.link {
            AttachmentLink::Url => None,
            AttachmentLink::ThirdPartyItem { provider, .. } => Some(*provider),
        }
    }

    pub fn enrichment(&self) -> Option<&AttachmentEnrichment> {
        match &self.link {
            AttachmentLink::Url => None,
            AttachmentLink::ThirdPartyItem { enrichment, .. } => Some(enrichment),
        }
    }

    /// The text to render for the attachment, as plain text: the provider's title, else the
    /// user's, else the host and the path of the link
    pub fn display_title(&self) -> String {
        if let Some(enrichment) = self.enrichment() {
            return enrichment.title.clone();
        }
        if let Some(title) = &self.title {
            return title.clone();
        }
        let host = self.url.host_str().unwrap_or_default();
        let path = self.url.path().trim_end_matches('/');
        format!("{host}{path}")
    }
}

#[derive(
    Debug,
    Serialize,
    Deserialize,
    PartialEq,
    Clone,
    Copy,
    Eq,
    Hash,
    EnumString,
    EnumIter,
    IntoStaticStr,
    Display,
    JsonSchema,
)]
pub enum AttachableKind {
    Context,
    Task,
}

#[derive(
    Debug,
    Serialize,
    Deserialize,
    PartialEq,
    Clone,
    Copy,
    Eq,
    Hash,
    EnumString,
    EnumIter,
    IntoStaticStr,
    Display,
)]
pub enum AttachmentKind {
    Url,
    ThirdPartyItem,
}

/// The provider whose item `url` is, by its host alone. Whether the provider can read it is
/// another matter.
pub fn attachment_provider(url: &Url) -> Option<IntegrationProviderKind> {
    let host = url.host_str()?;
    (host == "notion.so" || host.ends_with(".notion.so") || host.ends_with(".notion.site"))
        .then_some(IntegrationProviderKind::Notion)
}

/// The id of the Notion page a Notion link opens: the 32 hexadecimal digits that end the last
/// segment of its path, with or without a title before them
pub fn notion_page_id(url: &Url) -> Option<String> {
    let segment = url.path_segments()?.rfind(|segment| !segment.is_empty())?;
    let compact = segment.replace('-', "");
    let id = compact.get(compact.len().checked_sub(32)?..)?;
    id.bytes()
        .all(|byte| byte.is_ascii_hexdigit())
        .then(|| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::*;

    fn attach(url: &str, title: Option<&str>) -> Result<Attachment, ContextError> {
        Attachment::new(
            Uuid::new_v4().into(),
            (AttachableKind::Context, Uuid::new_v4()),
            Url::parse(url).unwrap(),
            title.map(str::to_string),
            0,
            Utc::now(),
        )
    }

    fn enriched_link() -> AttachmentLink {
        AttachmentLink::ThirdPartyItem {
            provider: IntegrationProviderKind::Notion,
            enrichment: AttachmentEnrichment {
                title: "Roadmap".to_string(),
                last_edited_at: None,
                breadcrumb: vec!["Team".to_string()],
                icon: Some(AttachmentIcon::Emoji("🗺️".to_string())),
            },
        }
    }

    #[rstest]
    #[case(AttachmentIcon::Emoji("🗺️".to_string()))]
    #[case(AttachmentIcon::image(Url::parse("https://example.com/icon.png").unwrap()).unwrap())]
    fn test_an_icon_round_trips(#[case] icon: AttachmentIcon) {
        let round_trip: AttachmentIcon =
            serde_json::from_value(serde_json::to_value(&icon).unwrap()).unwrap();
        assert_eq!(round_trip, icon);
    }

    #[rstest]
    #[case("javascript:alert(1)")]
    #[case("data:image/png;base64,AAAA")]
    #[case("file:///etc/passwd")]
    fn test_an_image_icon_must_be_an_http_link(#[case] url: &str) {
        assert!(matches!(
            AttachmentIcon::image(Url::parse(url).unwrap()),
            Err(ContextError::InvalidAttachmentUrl(_))
        ));
        assert!(
            serde_json::from_value::<AttachmentIcon>(
                serde_json::json!({ "type": "Image", "content": url })
            )
            .is_err()
        );
    }

    #[test]
    fn test_an_enrichment_stored_without_an_icon_has_none() {
        let enrichment: AttachmentEnrichment = serde_json::from_value(serde_json::json!({
            "title": "Roadmap",
            "last_edited_at": null,
            "breadcrumb": ["Team"]
        }))
        .unwrap();
        assert_eq!(enrichment.icon, None);
    }

    #[rstest]
    #[case("https://example.com/a")]
    #[case("http://example.com/a")]
    fn test_http_and_https_links_are_accepted(#[case] url: &str) {
        assert!(attach(url, None).is_ok());
    }

    #[rstest]
    #[case("javascript:alert(1)")]
    #[case("data:text/html,<b>x</b>")]
    #[case("file:///etc/passwd")]
    #[case("ftp://example.com/a")]
    #[case("mailto:someone@example.com")]
    fn test_other_schemes_are_rejected(#[case] url: &str) {
        assert!(matches!(
            attach(url, None),
            Err(ContextError::InvalidAttachmentUrl(_))
        ));
    }

    #[test]
    fn test_deserialization_rejects_other_schemes() {
        let attachment = attach("https://example.com/a", Some("A")).unwrap();
        let round_trip: Attachment =
            serde_json::from_value(serde_json::to_value(&attachment).unwrap()).unwrap();
        assert_eq!(round_trip, attachment);

        let mut value = serde_json::to_value(&attachment).unwrap();
        value["url"] = serde_json::json!("javascript:alert(1)");
        assert!(serde_json::from_value::<Attachment>(value).is_err());
    }

    #[test]
    fn test_display_title() {
        assert_eq!(
            attach("https://example.com/docs/page/", None)
                .unwrap()
                .display_title(),
            "example.com/docs/page"
        );
        assert_eq!(
            attach("https://example.com/docs", Some("  My *doc*  "))
                .unwrap()
                .display_title(),
            "My *doc*"
        );
        assert_eq!(
            attach("https://example.com/docs", Some("   "))
                .unwrap()
                .display_title(),
            "example.com/docs"
        );
    }

    #[test]
    fn test_an_enriched_attachment_shows_the_provider_title_and_keeps_the_user_title() {
        let url = Url::parse("https://www.notion.so/x").unwrap();
        let attachment = Attachment::from_parts(
            AttachmentId(Uuid::new_v4()),
            Uuid::new_v4().into(),
            (AttachableKind::Context, Uuid::new_v4()),
            url,
            Some("My title".to_string()),
            enriched_link(),
            0,
            Utc::now(),
            Utc::now(),
        )
        .unwrap();

        assert_eq!(attachment.kind(), AttachmentKind::ThirdPartyItem);
        assert_eq!(attachment.provider(), Some(IntegrationProviderKind::Notion));
        assert_eq!(attachment.display_title(), "Roadmap");
        assert_eq!(attachment.title(), Some("My title"));
        assert_eq!(
            attachment.enrichment().map(|e| e.breadcrumb.clone()),
            Some(vec!["Team".to_string()])
        );
    }

    #[test]
    fn test_a_plain_attachment_has_no_provider_and_no_enrichment() {
        let attachment = attach("https://example.com/a", None).unwrap();
        assert_eq!(attachment.kind(), AttachmentKind::Url);
        assert_eq!(attachment.provider(), None);
        assert_eq!(attachment.enrichment(), None);
    }

    #[rstest]
    #[case("https://www.notion.so/Roadmap-0123456789abcdef0123456789abcdef", true)]
    #[case(
        "https://notion.so/workspace/0123456789abcdef0123456789abcdef?v=1",
        true
    )]
    #[case("https://team.notion.site/Page-0123456789abcdef0123456789abcdef", true)]
    #[case("https://example.com/notion.so", false)]
    #[case("https://notion.so.example.com/page", false)]
    fn test_attachment_provider(#[case] url: &str, #[case] notion: bool) {
        assert_eq!(
            attachment_provider(&Url::parse(url).unwrap()),
            notion.then_some(IntegrationProviderKind::Notion)
        );
    }

    #[rstest]
    #[case(
        "https://www.notion.so/Roadmap-0123456789abcdef0123456789abcdef",
        Some("0123456789abcdef0123456789abcdef")
    )]
    #[case(
        "https://www.notion.so/01234567-89ab-cdef-0123-456789abcdef",
        Some("0123456789abcdef0123456789abcdef")
    )]
    #[case(
        "https://www.notion.so/ws/Roadmap-0123456789abcdef0123456789abcdef/",
        Some("0123456789abcdef0123456789abcdef")
    )]
    #[case("https://www.notion.so/Roadmap", None)]
    #[case("https://www.notion.so/", None)]
    fn test_notion_page_id(#[case] url: &str, #[case] expected: Option<&str>) {
        assert_eq!(
            notion_page_id(&Url::parse(url).unwrap()),
            expected.map(str::to_string)
        );
    }
}
