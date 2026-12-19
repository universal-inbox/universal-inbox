use chrono::Utc;
use cucumber::{given, then, when};
use pretty_assertions::assert_eq;
use url::Url;
use uuid::Uuid;

use universal_inbox::context::{
    AttachableKind, Attachment, AttachmentId, AttachmentKind, ContextStatus,
};

use universal_inbox_api::repository::context::ContextRepository;

use crate::{steps::todoist_project_contexts::context_named, world::ApiWorld};

async fn attach(world: &mut ApiWorld, attached_to: (AttachableKind, Uuid), link: &str) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let now = Utc::now();
    let mut transaction = app.repository.begin().await.unwrap();
    app.repository
        .create_attachment(
            &mut transaction,
            Box::new(Attachment {
                id: AttachmentId(Uuid::new_v4()),
                user_id,
                attached_to,
                kind: AttachmentKind::Url,
                url: Url::parse(link).unwrap(),
                title: None,
                provider: None,
                position: 0,
                created_at: now,
                updated_at: now,
            }),
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

async fn links_of(world: &mut ApiWorld, attached_to: (AttachableKind, Uuid)) -> Vec<String> {
    let app = world.app.get().await;
    let mut transaction = app.repository.begin().await.unwrap();
    app.repository
        .list_attachments(&mut transaction, attached_to)
        .await
        .unwrap()
        .into_iter()
        .map(|attachment| attachment.url.to_string())
        .collect()
}

#[given(expr = "I attach the link {string} to the context {string}")]
#[when(expr = "I attach the link {string} to the context {string}")]
async fn i_attach_a_link_to_a_context(world: &mut ApiWorld, link: String, name: String) {
    let context = context_named(world, &name).await;
    attach(world, (AttachableKind::Context, context.id.0), &link).await;
}

#[then(expr = "the context {string} still lists the link {string}")]
async fn the_context_still_lists_the_link(world: &mut ApiWorld, name: String, link: String) {
    let context = context_named(world, &name).await;
    assert_eq!(
        links_of(world, (AttachableKind::Context, context.id.0)).await,
        [link]
    );
}

#[given(expr = "I attach the link {string} to the task of the Todoist item {string}")]
async fn i_attach_a_link_to_a_task(world: &mut ApiWorld, link: String, source_id: String) {
    let task_id = known_task_id(world, &source_id);
    attach(world, (AttachableKind::Task, task_id), &link).await;
}

#[then(expr = "the task of the Todoist item {string} still lists the link {string}")]
async fn the_task_still_lists_the_link(world: &mut ApiWorld, source_id: String, link: String) {
    let task_id = known_task_id(world, &source_id);
    assert_eq!(
        links_of(world, (AttachableKind::Task, task_id)).await,
        [link]
    );
}

fn known_task_id(world: &ApiWorld, source_id: &str) -> Uuid {
    world
        .todoist_tasks
        .known
        .iter()
        .find(|creation| creation.third_party_item.source_id == source_id)
        .and_then(|creation| creation.task.as_ref())
        .unwrap_or_else(|| panic!("No known task of the Todoist item {source_id:?}"))
        .id
        .0
}

#[then(expr = "the context {string} is {word}, and still bound to the Todoist project {string}")]
async fn the_context_is_in_status_and_bound(
    world: &mut ApiWorld,
    name: String,
    status: ContextStatus,
    project_id: String,
) {
    let context = context_named(world, &name).await;
    assert_eq!(context.status, status);
    let binding = context.binding.expect("The context lost its binding");
    assert!(binding.mirrored);
    assert_eq!(binding.source_id.0, project_id);
}
