use std::collections::HashSet;

use chrono::SubsecRound;
use cucumber::{then, when};
use pretty_assertions::assert_eq;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use universal_inbox::{
    context::{AttachableKind, Attachment, Context, ContextDetail, ContextNode, Note},
    integration_connection::provider::IntegrationProviderKind,
    task::ProjectId,
};

use crate::{
    helpers::context::{context_names, contexts_with_notes},
    steps::{
        context_notes::sample,
        mcp_protocol::{body, call_tool_in_a_new_session},
        todoist_project_contexts::context_named,
    },
    world::ApiWorld,
};

fn result<T: DeserializeOwned>(world: &ApiWorld) -> T {
    let result = &body(world)["result"];
    assert_eq!(result["isError"], false, "{}", body(world));
    serde_json::from_value(result["structuredContent"].clone())
        .unwrap_or_else(|err| panic!("Unexpected MCP answer ({err}): {}", body(world)))
}

async fn assert_stored(world: &mut ApiWorld, context: Context) {
    let user_id = world.user().id;
    let stored = contexts_with_notes(world.app.get().await, user_id)
        .await
        .into_iter()
        .map(|(stored, _)| stored)
        .find(|stored| stored.id == context.id)
        .unwrap_or_else(|| panic!("{:?} is not stored", context.id));
    assert_eq!(
        stored,
        Context {
            created_at: context.created_at.trunc_subsecs(6),
            updated_at: context.updated_at.trunc_subsecs(6),
            ..context
        }
    );
}

fn tree(world: &ApiWorld) -> Vec<ContextNode> {
    serde_json::from_value(result::<Value>(world)["contexts"].clone()).unwrap()
}

fn node<'a>(tree: &'a [ContextNode], name: &str) -> &'a ContextNode {
    tree.iter()
        .find(|node| node.context.name == name)
        .unwrap_or_else(|| panic!("No context {name:?} in the MCP tree"))
}

async fn attachable(world: &mut ApiWorld, kind: &str, name: &str) -> (&'static str, String) {
    match kind {
        "context" => (
            "context_id",
            context_named(world, name).await.id.to_string(),
        ),
        "task" => ("task_id", world.tasks.named(name).id.to_string()),
        other => panic!("Unknown attachable kind {other:?}"),
    }
}

#[when("I list my contexts through MCP")]
async fn i_list_my_contexts(world: &mut ApiWorld) {
    call_tool_in_a_new_session(world, "list_contexts", json!({})).await;
}

#[then(expr = "the MCP tree includes {string}")]
fn the_tree_includes(world: &mut ApiWorld, names: String) {
    let listed: Vec<String> = tree(world)
        .into_iter()
        .map(|node| node.context.name)
        .collect();
    for name in names.split(", ") {
        assert!(
            listed.iter().any(|listed| listed == name),
            "{name:?} is not in {listed:?}"
        );
    }
}

#[then("every parent in the MCP tree is in it")]
fn every_parent_is_in_the_tree(world: &mut ApiWorld) {
    let tree = tree(world);
    let ids: HashSet<_> = tree.iter().map(|node| node.context.id).collect();
    for node in &tree {
        if let Some(parent_id) = node.context.parent_id {
            assert!(
                ids.contains(&parent_id),
                "The parent of {:?} is not in the tree",
                node.context.name
            );
        }
    }
}

#[then(
    regex = r#"^the MCP tree shows "([^"]*)" holding (\d+) attachments? and (\d+) active tasks?$"#
)]
fn the_tree_shows_the_counts(
    world: &mut ApiWorld,
    name: String,
    attachments: usize,
    active_tasks: usize,
) {
    let tree = tree(world);
    let counts = node(&tree, &name).counts;
    assert_eq!(
        (counts.attachment_count, counts.active_task_count),
        (attachments, active_tasks)
    );
}

#[then(expr = "the MCP tree shows {string} as mirrored from Todoist")]
fn the_tree_shows_a_mirror(world: &mut ApiWorld, name: String) {
    let tree = tree(world);
    let node = node(&tree, &name);
    assert_eq!(
        node.context.mirrored_from(),
        Some(IntegrationProviderKind::Todoist)
    );
    assert!(!node.capabilities.can_rename);
}

#[when(expr = "I get my context {string} through MCP")]
async fn i_get_my_context(world: &mut ApiWorld, name: String) {
    let id = context_named(world, &name).await.id;
    call_tool_in_a_new_session(world, "get_context", json!({ "context_id": id })).await;
}

#[then(
    expr = "the MCP context is {string}, with the task {string}, the link {string} and the note sample {string}"
)]
fn the_mcp_context_is(
    world: &mut ApiWorld,
    name: String,
    task: String,
    link: String,
    sample_name: String,
) {
    let detail: ContextDetail = result(world);
    assert_eq!(detail.node.context.name, name);
    assert_eq!(
        detail.tasks.iter().map(|task| task.id).collect::<Vec<_>>(),
        vec![world.tasks.named(&task).id]
    );
    assert_eq!(
        detail
            .attachments
            .iter()
            .map(|attachment| attachment.url().as_str())
            .collect::<Vec<_>>(),
        vec![link.as_str()]
    );
    assert_eq!(
        (
            detail.node.counts.attachment_count,
            detail.node.counts.active_task_count
        ),
        (1, 1)
    );
    assert_eq!(detail.note.body, sample(&sample_name));
}

#[when(expr = "I create through MCP the context {string}")]
async fn i_create_a_root_context(world: &mut ApiWorld, name: String) {
    call_tool_in_a_new_session(world, "create_context", json!({ "name": name })).await;
}

#[when(expr = "I create through MCP the TickTick folder {string}")]
async fn i_create_a_ticktick_folder(world: &mut ApiWorld, name: String) {
    call_tool_in_a_new_session(
        world,
        "create_context",
        json!({ "name": name, "ticktick_folder": true }),
    )
    .await;
}

#[when(expr = "I create through MCP the context {string} under my context {string}")]
async fn i_create_a_context_under(world: &mut ApiWorld, name: String, parent: String) {
    let parent_id = context_named(world, &parent).await.id;
    call_tool_in_a_new_session(
        world,
        "create_context",
        json!({ "name": name, "parent_id": parent_id }),
    )
    .await;
}

#[then(expr = "the MCP answer is the context {string}, under no context and bound to no project")]
async fn the_answer_is_a_root_context(world: &mut ApiWorld, name: String) {
    let context: Context = result(world);
    assert_eq!(context.name, name);
    assert_eq!(context.parent_id, None);
    assert_eq!(context.binding, None);
    assert_stored(world, context).await;
}

#[then(expr = "the MCP answer is the context {string}, under {string} and bound to no project")]
async fn the_answer_is_a_local_context(world: &mut ApiWorld, name: String, parent: String) {
    let context: Context = result(world);
    let parent_id = context_named(world, &parent).await.id;
    assert_eq!(context.name, name);
    assert_eq!(context.parent_id, Some(parent_id));
    assert_eq!(context.binding, None);
    assert_stored(world, context).await;
}

#[then(
    expr = "the MCP answer is the context {string}, under {string} and mirrored from the Todoist project {string}"
)]
async fn the_answer_is_a_mirrored_context(
    world: &mut ApiWorld,
    name: String,
    parent: String,
    source_id: String,
) {
    let context: Context = result(world);
    let parent_id = context_named(world, &parent).await.id;
    assert_eq!(context.name, name);
    assert_eq!(context.parent_id, Some(parent_id));
    let binding = context
        .binding
        .clone()
        .expect("The context is bound to no project");
    assert_eq!(binding.provider, IntegrationProviderKind::Todoist);
    assert_eq!(binding.source_id, ProjectId(source_id));
    assert!(binding.mirrored);
    assert_stored(world, context).await;
}

#[then(expr = "the MCP tool failed with the message {string}")]
fn the_tool_failed_with(world: &mut ApiWorld, message: String) {
    let result = &body(world)["result"];
    assert_eq!(result["isError"], true, "{}", body(world));
    assert_eq!(result["content"][0]["text"], message);
}

#[when(expr = "I add through MCP the link {string} to the {word} {string}")]
async fn i_add_a_link(world: &mut ApiWorld, link: String, kind: String, name: String) {
    let (key, id) = attachable(world, &kind, &name).await;
    call_tool_in_a_new_session(world, "add_attachment", json!({ key: id, "url": link })).await;
}

#[when(
    expr = "I add through MCP the link {string} to both the context {string} and the task {string}"
)]
async fn i_add_a_link_to_both(world: &mut ApiWorld, link: String, context: String, task: String) {
    let context_id = context_named(world, &context).await.id;
    let task_id = world.tasks.named(&task).id;
    call_tool_in_a_new_session(
        world,
        "add_attachment",
        json!({ "context_id": context_id, "task_id": task_id, "url": link }),
    )
    .await;
}

#[when(expr = "I add through MCP the link {string} to nothing")]
async fn i_add_a_link_to_nothing(world: &mut ApiWorld, link: String) {
    call_tool_in_a_new_session(world, "add_attachment", json!({ "url": link })).await;
}

#[then(expr = "the MCP answer is the link {string}, attached to the {word} {string}")]
async fn the_answer_is_the_link(world: &mut ApiWorld, link: String, kind: String, name: String) {
    let attachment: Attachment = result(world);
    let (_, id) = attachable(world, &kind, &name).await;
    let kind = match kind.as_str() {
        "context" => AttachableKind::Context,
        _ => AttachableKind::Task,
    };
    assert_eq!(attachment.url().as_str(), link);
    assert_eq!(
        (
            attachment.attached_to.0,
            attachment.attached_to.1.to_string()
        ),
        (kind, id)
    );
}

#[when(expr = "I write through MCP the note of the context {string} with the sample {string}")]
async fn i_write_the_note(world: &mut ApiWorld, name: String, sample_name: String) {
    let id = context_named(world, &name).await.id;
    call_tool_in_a_new_session(
        world,
        "write_note",
        json!({ "context_id": id, "body": sample(&sample_name) }),
    )
    .await;
}

#[when(expr = "I read through MCP the note of the context {string}")]
async fn i_read_the_note(world: &mut ApiWorld, name: String) {
    let id = context_named(world, &name).await.id;
    call_tool_in_a_new_session(world, "read_note", json!({ "context_id": id })).await;
}

#[then(expr = "the MCP answer is the note of the context {string}, reading the sample {string}")]
async fn the_answer_is_the_note(world: &mut ApiWorld, name: String, sample_name: String) {
    let note: Note = result(world);
    let context = context_named(world, &name).await;
    assert_eq!(note.id, context.note_id);
    assert_eq!(note.context_id, context.id);
    assert_eq!(note.body, sample(&sample_name));
}

#[then(expr = "I have no context named {string}")]
async fn i_have_no_context_named(world: &mut ApiWorld, name: String) {
    let user_id = world.user().id;
    let names = context_names(world.app.get().await, user_id).await;
    assert!(
        !names.values().any(|listed| *listed == name),
        "{name:?} is in {names:?}"
    );
}

#[when(expr = "I archive through MCP my context {string}")]
async fn i_archive_my_context(world: &mut ApiWorld, name: String) {
    let id = context_named(world, &name).await.id;
    call_tool_in_a_new_session(world, "archive_context", json!({ "context_id": id })).await;
}

#[then(expr = "the MCP answer is the context {string}, {word}")]
async fn the_answer_is_the_context_with_status(world: &mut ApiWorld, name: String, status: String) {
    let context: Context = result(world);
    assert_eq!(context.name, name);
    assert_eq!(context.status.to_string(), status);
    assert_stored(world, context).await;
}

#[when(expr = "I activate through MCP my context {string}")]
async fn i_activate_my_context(world: &mut ApiWorld, name: String) {
    let id = context_named(world, &name).await.id;
    call_tool_in_a_new_session(world, "activate_context", json!({ "context_id": id })).await;
}

#[then("the MCP answer says the context was not activated")]
fn the_context_was_not_activated(world: &mut ApiWorld) {
    let answer: Value = result(world);
    assert_eq!(answer["activated"], false);
    assert!(
        answer["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty())
    );
}
