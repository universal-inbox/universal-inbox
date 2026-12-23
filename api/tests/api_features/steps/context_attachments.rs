use std::str::FromStr;

use cucumber::{Parameter, gherkin::Step, given, then, when};
use pretty_assertions::assert_eq;
use serde_json::json;
use url::Url;
use uuid::Uuid;
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{header, method, path},
};

use universal_inbox::{
    audit::{AuditActor, AuditUserChannel},
    context::{AttachableKind, Attachment, AttachmentIcon, AttachmentId, AttachmentKind},
    integration_connection::{IntegrationConnection, IntegrationConnectionStatus},
    notification::NotificationSyncSourceKind,
    user::UserId,
};

use universal_inbox_api::universal_inbox::audit::actor_context::with_actor;

use crate::{
    helpers::{
        notion::{MY_TOKEN, mock_notion_search},
        rest::delete_resource,
    },
    steps::todoist_project_contexts::context_named,
    world::ApiWorld,
};

const PAGE_ID: &str = "0123456789abcdef0123456789abcdef";
const PARENT_PAGE_ID: &str = "fedcba9876543210fedcba9876543210";

fn notion_url() -> String {
    format!("https://www.notion.so/Roadmap-{PAGE_ID}")
}

fn page_title(title: &str) -> serde_json::Value {
    json!({
        "title": {
            "id": "title",
            "type": "title",
            "title": [{ "type": "text", "plain_text": title, "text": { "content": title } }]
        }
    })
}

async fn mount_page(world: &mut ApiWorld, id: &str, response: ResponseTemplate) {
    let app = world.app.get().await;
    Mock::given(method("GET"))
        .and(path(format!("/v1/pages/{id}")))
        .and(header(
            "authorization",
            format!("Bearer {MY_TOKEN}").as_str(),
        ))
        .respond_with(response)
        .mount(&app.notion_mock_server)
        .await;
}

#[derive(Clone, Copy, Debug)]
enum NotionIcon {
    MapEmoji,
    OutsideImage,
    NotionHostedImage,
    JavascriptLink,
}

impl Parameter for NotionIcon {
    const REGEX: &'static str =
        "a map emoji|an outside image|a Notion-hosted image|a javascript: image link";
    const NAME: &'static str = "notion_icon";
}

impl FromStr for NotionIcon {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "a map emoji" => Ok(Self::MapEmoji),
            "an outside image" => Ok(Self::OutsideImage),
            "a Notion-hosted image" => Ok(Self::NotionHostedImage),
            "a javascript: image link" => Ok(Self::JavascriptLink),
            other => Err(format!("Unknown Notion icon {other:?}")),
        }
    }
}

impl NotionIcon {
    fn page_icon(self) -> serde_json::Value {
        match self {
            Self::MapEmoji => json!({ "type": "emoji", "emoji": "🗺️" }),
            Self::OutsideImage => {
                json!({ "type": "external", "external": { "url": "https://example.com/map.png" } })
            }
            Self::NotionHostedImage => json!({
                "type": "file",
                "file": {
                    "url": "https://prod-files-secure.s3.us-west-2.amazonaws.com/map.png",
                    "expiry_time": "2026-12-01T11:00:00Z"
                }
            }),
            Self::JavascriptLink => {
                json!({ "type": "external", "external": { "url": "javascript:alert(1)" } })
            }
        }
    }
}

#[derive(Clone, Debug)]
struct ShownIcon(Option<AttachmentIcon>);

impl Parameter for ShownIcon {
    const REGEX: &'static str = "the map emoji|the outside image|no icon";
    const NAME: &'static str = "shown_icon";
}

impl FromStr for ShownIcon {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "the map emoji" => Ok(Self(Some(AttachmentIcon::Emoji("🗺️".to_string())))),
            "the outside image" => Ok(Self(Some(
                AttachmentIcon::image(Url::parse("https://example.com/map.png").unwrap()).unwrap(),
            ))),
            "no icon" => Ok(Self(None)),
            other => Err(format!("Unknown shown icon {other:?}")),
        }
    }
}

#[given(expr = "Notion shares the page {string}, under the page {string}")]
async fn notion_shares_a_page(world: &mut ApiWorld, title: String, parent_title: String) {
    mount_shared_page(world, &title, &parent_title, serde_json::Value::Null).await;
}

#[given(
    expr = "Notion shares the page {string}, under the page {string}, with {notion_icon} as its icon"
)]
async fn notion_shares_a_page_with_an_icon(
    world: &mut ApiWorld,
    title: String,
    parent_title: String,
    icon: NotionIcon,
) {
    mount_shared_page(world, &title, &parent_title, icon.page_icon()).await;
}

async fn mount_shared_page(
    world: &mut ApiWorld,
    title: &str,
    parent_title: &str,
    icon: serde_json::Value,
) {
    mount_page(
        world,
        PAGE_ID,
        ResponseTemplate::new(200).set_body_json(json!({
            "object": "page",
            "id": PAGE_ID,
            "url": notion_url(),
            "last_edited_time": "2026-12-01T10:00:00Z",
            "parent": { "type": "page_id", "page_id": PARENT_PAGE_ID },
            "icon": icon,
            "properties": page_title(title)
        })),
    )
    .await;
    mount_page(
        world,
        PARENT_PAGE_ID,
        ResponseTemplate::new(200).set_body_json(json!({
            "object": "page",
            "id": PARENT_PAGE_ID,
            "url": format!("https://www.notion.so/Team-{PARENT_PAGE_ID}"),
            "parent": { "type": "workspace", "workspace": true },
            "properties": page_title(parent_title)
        })),
    )
    .await;
}

#[given("Notion does not share that page with my integration")]
async fn notion_does_not_share_the_page(world: &mut ApiWorld) {
    world.app.get().await.notion_mock_server.reset().await;
    mount_page(
        world,
        PAGE_ID,
        ResponseTemplate::new(404).set_body_json(json!({
            "object": "error",
            "status": 404,
            "code": "object_not_found",
            "message": "Could not find page"
        })),
    )
    .await;
}

#[given("Notion has no other page")]
async fn notion_has_no_other_page(world: &mut ApiWorld) {
    let app = world.app.get().await;
    mock_notion_search(&app.notion_mock_server, MY_TOKEN, vec![], None).await;
}

async fn attached_to(world: &mut ApiWorld, kind: &str, name: &str) -> (AttachableKind, Uuid) {
    match kind {
        "context" => (
            AttachableKind::Context,
            context_named(world, name).await.id.0,
        ),
        "task" => (AttachableKind::Task, world.tasks.named(name).id.0),
        other => panic!("Unknown attachable kind {other:?}"),
    }
}

async fn add_attachment(
    world: &mut ApiWorld,
    attached_to: (AttachableKind, Uuid),
    link: &str,
    title: Option<String>,
) -> Result<Attachment, universal_inbox_api::universal_inbox::UniversalInboxError> {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let service = app.task_service.read().await;
    with_actor(
        AuditActor::User {
            via: AuditUserChannel::Web,
        },
        service.add_attachment(user_id, attached_to, Url::parse(link).unwrap(), title),
    )
    .await
}

#[given(expr = "I add the link {string} to the {word} {string}")]
#[when(expr = "I add the link {string} to the {word} {string}")]
async fn i_add_a_link(world: &mut ApiWorld, link: String, kind: String, name: String) {
    let attached_to = attached_to(world, &kind, &name).await;
    add_attachment(world, attached_to, &link, None)
        .await
        .unwrap();
}

#[given(expr = "I add the link {string} to the context {string}, titled {string}")]
#[when(expr = "I add the link {string} to the context {string}, titled {string}")]
async fn i_add_a_titled_link(world: &mut ApiWorld, link: String, name: String, title: String) {
    let context = context_named(world, &name).await;
    add_attachment(
        world,
        (AttachableKind::Context, context.id.0),
        &link,
        Some(title),
    )
    .await
    .unwrap();
}

#[given(expr = "I add the Notion page link to the context {string}")]
#[when(expr = "I add the Notion page link to the context {string}")]
async fn i_add_the_notion_link(world: &mut ApiWorld, name: String) {
    let context = context_named(world, &name).await;
    add_attachment(
        world,
        (AttachableKind::Context, context.id.0),
        &notion_url(),
        None,
    )
    .await
    .unwrap();
}

#[given(expr = "I add the Notion page link to the context {string}, titled {string}")]
async fn i_add_the_titled_notion_link(world: &mut ApiWorld, name: String, title: String) {
    let context = context_named(world, &name).await;
    add_attachment(
        world,
        (AttachableKind::Context, context.id.0),
        &notion_url(),
        Some(title),
    )
    .await
    .unwrap();
}

#[then(expr = "adding the link {string} to the context {string} is refused")]
async fn adding_a_link_is_refused(world: &mut ApiWorld, link: String, name: String) {
    let context = context_named(world, &name).await;
    let error = add_attachment(world, (AttachableKind::Context, context.id.0), &link, None)
        .await
        .expect_err("The link was accepted");
    assert!(
        matches!(
            error,
            universal_inbox_api::universal_inbox::UniversalInboxError::InvalidInputData { .. }
        ),
        "{error:?}"
    );
}

#[when("I sync my Notion notifications, which finds no page")]
async fn i_sync_notion(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    app.notification_service
        .read()
        .await
        .sync_notifications_with_transaction(NotificationSyncSourceKind::Notion, user_id, true)
        .await
        .unwrap();
}

#[when("I disconnect Notion")]
async fn i_disconnect_notion(world: &mut ApiWorld) {
    let id = world.notion_sync.connection.as_ref().unwrap().id;
    let client = world.client();
    let app = world.app.get().await;
    let disconnected: Box<IntegrationConnection> = delete_resource(
        &client,
        &app.api_address,
        "integration-connections",
        id.into(),
    )
    .await;
    assert_eq!(disconnected.status, IntegrationConnectionStatus::Created);
}

async fn attachments_of(world: &mut ApiWorld, kind: &str, name: &str) -> Vec<Attachment> {
    let attached_to = attached_to(world, kind, name).await;
    let user_id = world.user().id;
    let app = world.app.get().await;
    let mut transaction = app.repository.begin().await.unwrap();
    app.task_service
        .read()
        .await
        .list_attachments(&mut transaction, user_id, attached_to)
        .await
        .unwrap()
}

#[then(expr = "the {word} {string} lists these attachments, in this order:")]
async fn the_owner_lists_attachments(
    world: &mut ApiWorld,
    kind: String,
    name: String,
    step: &Step,
) {
    let attachments = attachments_of(world, &kind, &name).await;
    let actual: Vec<Vec<String>> = attachments
        .iter()
        .map(|attachment| {
            vec![
                attachment.display_title(),
                attachment.kind().to_string(),
                attachment
                    .enrichment()
                    .map(|enrichment| enrichment.breadcrumb.join(" / "))
                    .unwrap_or_default(),
                attachment.url().to_string(),
            ]
        })
        .collect();
    let expected: Vec<Vec<String>> = step
        .table
        .as_ref()
        .expect("The step needs a table")
        .rows
        .iter()
        .skip(1)
        .map(|row| {
            row.iter()
                .map(|cell| cell.replace("{notion}", &notion_url()))
                .collect()
        })
        .collect();
    assert_eq!(actual, expected);
}

#[then(expr = "the Notion page attached to the context {string} shows {shown_icon}")]
async fn the_notion_page_shows_the_icon(world: &mut ApiWorld, name: String, shown: ShownIcon) {
    let attachments = attachments_of(world, "context", &name).await;
    let icons: Vec<(String, AttachmentKind, Option<AttachmentIcon>)> = attachments
        .iter()
        .map(|attachment| {
            (
                attachment.url().to_string(),
                attachment.kind(),
                attachment
                    .enrichment()
                    .and_then(|enrichment| enrichment.icon.clone()),
            )
        })
        .collect();
    assert_eq!(
        icons,
        vec![(notion_url(), AttachmentKind::ThirdPartyItem, shown.0)]
    );
}

async fn attachment_id_of(world: &mut ApiWorld, kind: &str, name: &str, url: &str) -> AttachmentId {
    attachments_of(world, kind, name)
        .await
        .iter()
        .find(|attachment| attachment.url().as_str() == url)
        .unwrap_or_else(|| panic!("No attachment of {url}"))
        .id
}

#[when(expr = "I put the attachments of the {word} {string} in this order: {string}")]
async fn i_reorder_the_attachments(world: &mut ApiWorld, kind: String, name: String, urls: String) {
    let attached_to = attached_to(world, &kind, &name).await;
    let mut ordered_ids: Vec<AttachmentId> = vec![];
    for url in urls.split(", ") {
        ordered_ids.push(attachment_id_of(world, &kind, &name, url).await);
    }
    let user_id = world.user().id;
    let app = world.app.get().await;
    let mut transaction = app.repository.begin().await.unwrap();
    app.task_service
        .read()
        .await
        .reorder_attachments(&mut transaction, user_id, attached_to, &ordered_ids)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

#[then(expr = "putting only the first attachment of the context {string} in an order is refused")]
async fn a_partial_order_is_refused(world: &mut ApiWorld, name: String) {
    let attached_to = attached_to(world, "context", &name).await;
    let current = attachments_of(world, "context", &name).await;
    let user_id = world.user().id;
    let app = world.app.get().await;
    let mut transaction = app.repository.begin().await.unwrap();
    let result = app
        .task_service
        .read()
        .await
        .reorder_attachments(&mut transaction, user_id, attached_to, &[current[0].id])
        .await;
    assert!(matches!(
        result,
        Err(universal_inbox_api::universal_inbox::UniversalInboxError::InvalidInputData { .. })
    ));
}

#[when(expr = "I remove the link {string} from the {word} {string}")]
async fn i_remove_a_link(world: &mut ApiWorld, link: String, kind: String, name: String) {
    let id = attachment_id_of(world, &kind, &name, &link).await;
    let user_id = world.user().id;
    let app = world.app.get().await;
    let mut transaction = app.repository.begin().await.unwrap();
    app.task_service
        .read()
        .await
        .remove_attachment(&mut transaction, user_id, id)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

#[then(expr = "another user is refused every operation on the attachments of the context {string}")]
async fn another_user_is_refused(world: &mut ApiWorld, name: String) {
    let attached_to = attached_to(world, "context", &name).await;
    let attachment = attachments_of(world, "context", &name)
        .await
        .into_iter()
        .next()
        .expect("The context has no attachment");
    let stranger: UserId = Uuid::new_v4().into();
    let app = world.app.get().await;
    let mut transaction = app.repository.begin().await.unwrap();
    let service = app.task_service.read().await;

    assert!(
        service
            .list_attachments(&mut transaction, stranger, attached_to)
            .await
            .is_err()
    );
    assert!(
        service
            .add_attachment(
                stranger,
                attached_to,
                Url::parse("https://example.com/intruder").unwrap(),
                None,
            )
            .await
            .is_err()
    );
    assert!(
        service
            .reorder_attachments(&mut transaction, stranger, attached_to, &[attachment.id])
            .await
            .is_err()
    );
    assert!(matches!(
        service
            .remove_attachment(&mut transaction, stranger, attachment.id)
            .await,
        Err(universal_inbox_api::universal_inbox::UniversalInboxError::ItemNotFound(_))
    ));
}

#[given(expr = "Notion shares the page {string} but fails with a server error on its parent page")]
async fn notion_fails_on_the_parent_page(world: &mut ApiWorld, title: String) {
    world.app.get().await.notion_mock_server.reset().await;
    mount_page(
        world,
        PAGE_ID,
        ResponseTemplate::new(200).set_body_json(json!({
            "object": "page",
            "id": PAGE_ID,
            "url": notion_url(),
            "last_edited_time": "2026-12-01T10:00:00Z",
            "parent": { "type": "page_id", "page_id": PARENT_PAGE_ID },
            "properties": page_title(&title)
        })),
    )
    .await;
    mount_page(world, PARENT_PAGE_ID, ResponseTemplate::new(500)).await;
}

#[given("Notion fails with a server error on that page")]
async fn notion_fails_on_the_page(world: &mut ApiWorld) {
    world.app.get().await.notion_mock_server.reset().await;
    mount_page(world, PAGE_ID, ResponseTemplate::new(500)).await;
}
