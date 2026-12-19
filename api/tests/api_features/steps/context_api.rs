use std::collections::{HashMap, HashSet};

use cucumber::{gherkin::Step, then, when};
use pretty_assertions::assert_eq;
use reqwest::{Client, Method, StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

use universal_inbox::{
    context::{
        Attachment, ContextDetail, ContextNode, ContextSearchResult, ContextStatus, CreateGoesTo,
        Note,
    },
    integration_connection::provider::IntegrationProviderKind,
};

use crate::{
    helpers::auth::authenticate_user,
    steps::{context_notes::sample, todoist_project_contexts::context_named},
    world::{ApiWorld, Response},
};

async fn call(world: &mut ApiWorld, method: Method, path: &str, body: Option<Value>) {
    let client = world.client();
    let response = send(world, &client, method, path, body).await;
    world.http.record(response);
}

async fn send(
    world: &mut ApiWorld,
    client: &Client,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Response {
    let app = world.app.get().await;
    let request = client.request(method, format!("{}{path}", app.api_address));
    let request = match body {
        Some(body) => request.json(&body),
        None => request,
    };
    Response::read(request.send().await.unwrap()).await
}

async fn attachable_path(world: &mut ApiWorld, kind: &str, name: &str) -> String {
    match kind {
        "context" => format!("contexts/{}", context_named(world, name).await.id),
        "task" => format!("tasks/{}", world.tasks.named(name).id),
        other => panic!("Unknown attachable kind {other:?}"),
    }
}

async fn list_attachments(world: &mut ApiWorld, kind: &str, name: &str) -> Vec<Attachment> {
    let path = attachable_path(world, kind, name).await;
    let client = world.client();
    let response = send(
        world,
        &client,
        Method::GET,
        &format!("{path}/attachments"),
        None,
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    response.json()
}

async fn attachment_id(world: &mut ApiWorld, kind: &str, name: &str, link: &str) -> Uuid {
    list_attachments(world, kind, name)
        .await
        .iter()
        .find(|attachment| attachment.url().as_str() == link)
        .unwrap_or_else(|| panic!("No link {link:?} on the {kind} {name:?}"))
        .id
        .0
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

#[when("I list my contexts through the API")]
async fn i_list_my_contexts(world: &mut ApiWorld) {
    call(world, Method::GET, "contexts", None).await;
}

#[when(expr = "I list my contexts with the status {string} through the API")]
async fn i_list_my_contexts_with_a_status(world: &mut ApiWorld, status: String) {
    call(
        world,
        Method::GET,
        &format!("contexts?status={status}"),
        None,
    )
    .await;
}

#[then("the tree I got is:")]
fn the_tree_is(world: &mut ApiWorld, step: &Step) {
    let tree: Vec<ContextNode> = world.http.last().json();
    let names: HashMap<_, _> = tree
        .iter()
        .map(|node| (node.context.id, node.context.name.clone()))
        .collect();
    let rows: Vec<Vec<String>> = tree
        .iter()
        .map(|node| {
            let capabilities = &node.capabilities;
            vec![
                node.context.name.clone(),
                node.context
                    .parent_id
                    .map(|id| names[&id].clone())
                    .unwrap_or_default(),
                node.context.status.to_string(),
                node.context
                    .mirrored_from()
                    .map(|provider| provider.to_string())
                    .unwrap_or_default(),
                yes_no(capabilities.can_rename).to_string(),
                yes_no(capabilities.can_move).to_string(),
                match capabilities.create_goes_to {
                    Some(CreateGoesTo::Local) => "Local".to_string(),
                    Some(CreateGoesTo::Upstream(provider)) => provider.to_string(),
                    None => String::new(),
                },
                yes_no(capabilities.create_blocked_reason.is_some()).to_string(),
            ]
        })
        .collect();
    let expected: Vec<Vec<String>> = step.table.as_ref().unwrap().rows[1..].to_vec();
    assert_eq!(rows, expected);
}

#[then(expr = "the tree I got names {string}")]
fn the_tree_names(world: &mut ApiWorld, names: String) {
    let tree: Vec<ContextNode> = world.http.last().json();
    let got: Vec<String> = tree.into_iter().map(|node| node.context.name).collect();
    assert_eq!(got.join(", "), names);
}

#[then("every parent in the tree I got is in it")]
fn every_parent_is_in_the_tree(world: &mut ApiWorld) {
    let tree: Vec<ContextNode> = world.http.last().json();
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

#[then("the answer is not cached")]
fn the_answer_is_not_cached(world: &mut ApiWorld) {
    assert_eq!(
        world.http.last().header("cache-control"),
        Some("private, no-store")
    );
}

#[when(expr = "I archive my context {string} through the API")]
async fn i_archive_my_context(world: &mut ApiWorld, name: String) {
    let id = context_named(world, &name).await.id;
    call(world, Method::POST, &format!("contexts/{id}/archive"), None).await;
}

#[when(expr = "I unarchive my context {string} through the API")]
async fn i_unarchive_my_context(world: &mut ApiWorld, name: String) {
    let id = context_named(world, &name).await.id;
    call(
        world,
        Method::POST,
        &format!("contexts/{id}/unarchive"),
        None,
    )
    .await;
}

#[when(expr = "I keep my context {string} as local through the API")]
async fn i_keep_my_context_as_local(world: &mut ApiWorld, name: String) {
    let id = context_named(world, &name).await.id;
    call(world, Method::POST, &format!("contexts/{id}/restore"), None).await;
}

#[then(expr = "my context {string} is {word}")]
async fn my_context_has_the_status(world: &mut ApiWorld, name: String, status: String) {
    assert_eq!(
        context_named(world, &name).await.status,
        status.parse::<ContextStatus>().unwrap()
    );
}

#[then(expr = "my context {string} is Active, and bound to no project")]
async fn my_context_is_active_and_unbound(world: &mut ApiWorld, name: String) {
    let context = context_named(world, &name).await;
    assert_eq!(context.status, ContextStatus::Active);
    assert_eq!(context.binding, None);
}

#[when(expr = "I get my context {string} through the API")]
async fn i_get_my_context(world: &mut ApiWorld, name: String) {
    let id = context_named(world, &name).await.id;
    call(world, Method::GET, &format!("contexts/{id}"), None).await;
}

#[then(
    expr = "the context I got is {string}, with the task {string}, the link {string} and the note sample {string}"
)]
fn the_context_i_got_is(
    world: &mut ApiWorld,
    name: String,
    task: String,
    link: String,
    sample_name: String,
) {
    let detail: ContextDetail = world.http.last().json();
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
    assert_eq!(detail.note.body, sample(&sample_name));
}

#[when(expr = "I add the link {string} to the {word} {string} through the API")]
async fn i_add_a_link(world: &mut ApiWorld, link: String, kind: String, name: String) {
    let path = attachable_path(world, &kind, &name).await;
    call(
        world,
        Method::POST,
        &format!("{path}/attachments"),
        Some(json!({ "url": link })),
    )
    .await;
}

async fn patch_link(world: &mut ApiWorld, kind: &str, name: &str, link: &str, patch: Value) {
    let id = attachment_id(world, kind, name, link).await;
    call(
        world,
        Method::PATCH,
        &format!("attachments/{id}"),
        Some(patch),
    )
    .await;
}

#[when(
    expr = "I set the title of the link {string} of the {word} {string} to {string} through the API"
)]
async fn i_set_the_title(
    world: &mut ApiWorld,
    link: String,
    kind: String,
    name: String,
    title: String,
) {
    patch_link(world, &kind, &name, &link, json!({ "title": title })).await;
}

#[when(
    expr = "I move the link {string} of the {word} {string} to the position {int} through the API"
)]
async fn i_move_a_link(
    world: &mut ApiWorld,
    link: String,
    kind: String,
    name: String,
    position: usize,
) {
    patch_link(world, &kind, &name, &link, json!({ "position": position })).await;
}

#[when(expr = "I change the link {string} of the {word} {string} to {string} through the API")]
async fn i_change_a_link(
    world: &mut ApiWorld,
    link: String,
    kind: String,
    name: String,
    new_link: String,
) {
    patch_link(world, &kind, &name, &link, json!({ "url": new_link })).await;
}

#[when(expr = "I put the links of the {word} {string} in this order through the API: {string}")]
async fn i_reorder_the_links(world: &mut ApiWorld, kind: String, name: String, links: String) {
    let mut ids = vec![];
    for link in links.split(", ") {
        ids.push(attachment_id(world, &kind, &name, link).await);
    }
    let path = attachable_path(world, &kind, &name).await;
    call(
        world,
        Method::PUT,
        &format!("{path}/attachments/order"),
        Some(json!({ "ids": ids })),
    )
    .await;
}

#[when(expr = "I remove the link {string} of the {word} {string} through the API")]
async fn i_remove_a_link(world: &mut ApiWorld, link: String, kind: String, name: String) {
    let id = attachment_id(world, &kind, &name, &link).await;
    call(world, Method::DELETE, &format!("attachments/{id}"), None).await;
}

#[then(expr = "the {word} {string} lists {string} through the API")]
async fn the_attachable_lists(world: &mut ApiWorld, kind: String, name: String, titles: String) {
    let got: Vec<String> = list_attachments(world, &kind, &name)
        .await
        .iter()
        .map(Attachment::display_title)
        .collect();
    assert_eq!(got.join(", "), titles);
}

#[when(expr = "I save the note of the context {string} with the sample {string} through the API")]
async fn i_save_the_note(world: &mut ApiWorld, name: String, sample_name: String) {
    let id = context_named(world, &name).await.id;
    call(
        world,
        Method::PUT,
        &format!("contexts/{id}/note"),
        Some(json!({ "body": sample(&sample_name) })),
    )
    .await;
}

#[then(expr = "the note of the context {string} reads back as the sample {string} through the API")]
async fn the_note_reads_back(world: &mut ApiWorld, name: String, sample_name: String) {
    let id = context_named(world, &name).await.id;
    let client = world.client();
    let response = send(
        world,
        &client,
        Method::GET,
        &format!("contexts/{id}/note"),
        None,
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json::<Note>().body, sample(&sample_name));
}

#[when("I search my contexts through the API to navigate")]
async fn i_search_to_navigate(world: &mut ApiWorld) {
    call(world, Method::GET, "contexts/search?purpose=navigate", None).await;
}

#[when("I search my contexts through the API for a task destination")]
async fn i_search_for_a_destination(world: &mut ApiWorld) {
    call(world, Method::GET, "contexts/search", None).await;
}

#[then(expr = "the search found {string}")]
fn the_search_found(world: &mut ApiWorld, names: String) {
    let found: Vec<ContextSearchResult> = world.http.last().json();
    let got: Vec<String> = found
        .into_iter()
        .map(|result| result.summary.name)
        .collect();
    assert_eq!(got.join(", "), names);
}

#[then(expr = "the search found {string} blocked for creation, and {string} creating locally")]
fn the_search_tells_where_creation_goes(world: &mut ApiWorld, blocked: String, local: String) {
    let found: Vec<ContextSearchResult> = world.http.last().json();
    let named = |name: &str| {
        found
            .iter()
            .find(|result| result.summary.name == name)
            .unwrap_or_else(|| panic!("The search did not find {name:?}"))
    };
    let blocked = named(&blocked);
    assert_eq!(blocked.capabilities.create_goes_to, None);
    assert!(blocked.capabilities.create_blocked_reason.is_some());
    assert_eq!(
        blocked.summary.mirrored_from,
        Some(IntegrationProviderKind::Todoist)
    );
    assert_eq!(
        named(&local).capabilities.create_goes_to,
        Some(CreateGoesTo::Local)
    );
}

#[when(
    expr = "another user calls every route on my context {string}, my task {string} and my link {string}"
)]
async fn another_user_calls_every_route(
    world: &mut ApiWorld,
    context: String,
    task: String,
    link: String,
) {
    let context_id = context_named(world, &context).await.id;
    let task_id = world.tasks.named(&task).id;
    let attachment_id = attachment_id(world, "context", &context, &link).await;
    let app = world.app.get().await;
    let (other, _) = authenticate_user(app, "5678", "Jane", "Doe", "jane@example.com").await;
    let link_body = json!({ "url": "https://example.com/other" });
    let calls: Vec<(Method, String, Option<Value>)> = vec![
        (Method::GET, format!("contexts/{context_id}"), None),
        (Method::POST, format!("contexts/{context_id}/archive"), None),
        (
            Method::POST,
            format!("contexts/{context_id}/unarchive"),
            None,
        ),
        (Method::POST, format!("contexts/{context_id}/restore"), None),
        (Method::GET, format!("contexts/{context_id}/note"), None),
        (
            Method::PUT,
            format!("contexts/{context_id}/note"),
            Some(json!({ "body": "taken" })),
        ),
        (
            Method::GET,
            format!("contexts/{context_id}/attachments"),
            None,
        ),
        (
            Method::POST,
            format!("contexts/{context_id}/attachments"),
            Some(link_body.clone()),
        ),
        (
            Method::PUT,
            format!("contexts/{context_id}/attachments/order"),
            Some(json!({ "ids": [attachment_id] })),
        ),
        (Method::GET, format!("tasks/{task_id}/attachments"), None),
        (
            Method::POST,
            format!("tasks/{task_id}/attachments"),
            Some(link_body),
        ),
        (
            Method::PUT,
            format!("tasks/{task_id}/attachments/order"),
            Some(json!({ "ids": [] })),
        ),
        (
            Method::PATCH,
            format!("attachments/{attachment_id}"),
            Some(json!({ "title": "taken" })),
        ),
        (Method::DELETE, format!("attachments/{attachment_id}"), None),
    ];
    let mut refusals = vec![];
    for (method, path, body) in calls {
        let response = send(world, &other, method.clone(), &path, body).await;
        refusals.push((format!("{method} {path}"), response.status, response.text()));
    }
    world.context_api.refusals = refusals;
}

#[then(expr = "every call was refused with {int}, as not found")]
fn every_call_was_refused(world: &mut ApiWorld, status: u16) {
    let unexpected: Vec<_> = world
        .context_api
        .refusals
        .iter()
        .filter(|(_, got, body)| got.as_u16() != status || !body.contains("not found"))
        .collect();
    assert!(unexpected.is_empty(), "{unexpected:?}");
}
