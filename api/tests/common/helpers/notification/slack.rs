use std::collections::HashMap;
use universal_inbox::pii::Pii;

use rstest::*;
use serde_json::{Value, json};
use slack_blocks_render::SlackReferences;
use slack_morphism::prelude::*;
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use universal_inbox::{
    integration_connection::IntegrationConnectionId,
    notification::Notification,
    third_party::{
        integrations::slack::{
            SlackMessageDetails, SlackMessageSenderDetails, SlackReactionItem, SlackThread,
        },
        item::ThirdPartyItemData,
    },
    user::UserId,
};
use universal_inbox_api::integrations::slack::SlackService;

use crate::helpers::{
    TestedApp, fixture_path, load_json_fixture_file,
    notification::create_notification_from_source_item,
};

#[fixture]
pub fn slack_push_reaction_added_event() -> Box<SlackPushEvent> {
    load_json_fixture_file("slack_push_reaction_added_event.json")
}

#[fixture]
pub fn slack_push_reaction_removed_event() -> Box<SlackPushEvent> {
    load_json_fixture_file("slack_push_reaction_removed_event.json")
}

#[fixture]
pub fn slack_push_message_event() -> Box<SlackPushEvent> {
    load_json_fixture_file("slack_push_message_event.json")
}

#[fixture]
pub fn slack_push_message_in_thread_event() -> Box<SlackPushEvent> {
    load_json_fixture_file("slack_push_message_in_thread_event.json")
}

#[fixture]
pub fn slack_thread() -> Box<SlackThread> {
    let message_response: SlackApiConversationsHistoryResponse =
        load_json_fixture_file("slack_fetch_thread_response.json");
    let channel_response: SlackApiConversationsInfoResponse =
        load_json_fixture_file("slack_fetch_channel_response.json");
    let team_response: SlackApiTeamInfoResponse =
        load_json_fixture_file("slack_fetch_team_response.json");

    Box::new(SlackThread {
        url: "https://example.com".parse().unwrap(),
        messages: message_response.messages.try_into().unwrap(),
        subscribed: true,
        last_read: None,
        channel: channel_response.channel.clone(),
        team: team_response.team.clone(),
        references: None,
        sender_profiles: Default::default(),
        user_slack_id: None,
    })
}

pub async fn create_notification_from_slack_thread(
    app: &TestedApp,
    slack_thread: &SlackThread,
    user_id: UserId,
    slack_integration_connection_id: IntegrationConnectionId,
) -> Box<Notification> {
    create_notification_from_source_item::<SlackThread, SlackService>(
        app,
        slack_thread.messages.first().origin.ts.to_string(),
        ThirdPartyItemData::SlackThread(Box::new(slack_thread.clone())),
        app.notification_service.read().await.slack_service.clone(),
        user_id,
        slack_integration_connection_id,
    )
    .await
}

pub async fn mock_slack_fetch_user(
    slack_mock_server: &MockServer,
    user_id: &str,
    fixture_response_file: &str,
) {
    Mock::given(method("GET"))
        .and(path("/users.info"))
        .and(query_param("user", user_id))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            std::fs::read_to_string(fixture_path(fixture_response_file)).unwrap(),
            "application/json",
        ))
        .mount(slack_mock_server)
        .await;
}

pub async fn mock_slack_fetch_bot(
    slack_mock_server: &MockServer,
    bot_id: &str,
    fixture_response_file: &str,
) {
    Mock::given(method("GET"))
        .and(path("/bots.info"))
        .and(query_param("bot", bot_id))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            std::fs::read_to_string(fixture_path(fixture_response_file)).unwrap(),
            "application/json",
        ))
        .mount(slack_mock_server)
        .await;
}

pub async fn mock_slack_fetch_reply(
    slack_mock_server: &MockServer,
    channel_id: &str,
    message_id: &str,
    fixture_response_file: &str,
) {
    Mock::given(method("GET"))
        .and(path("/conversations.replies"))
        .and(query_param("channel", channel_id))
        .and(query_param("ts", message_id))
        .and(query_param("latest", message_id))
        .and(query_param("limit", "1"))
        .and(query_param("inclusive", "true"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            std::fs::read_to_string(fixture_path(fixture_response_file)).unwrap(),
            "application/json",
        ))
        .mount(slack_mock_server)
        .await;
}

#[expect(
    clippy::too_many_arguments,
    reason = "besides the mock server and its access token, each argument shapes the mocked Slack thread replies"
)]
pub async fn mock_slack_fetch_thread(
    slack_mock_server: &MockServer,
    channel_id: &str,
    first_message_id: &str,
    message_id: &str,
    fixture_response_file: &str,
    subscribed: bool,
    last_read_message_index: Option<usize>,
    access_token: &str,
) {
    let mut json_body: Value = load_json_fixture_file(fixture_response_file);
    json_body["messages"][0]["subscribed"] = Value::Bool(subscribed);
    json_body["messages"][0]["last_read"] = match last_read_message_index {
        Some(index) => Value::String(
            json_body["messages"][index]["ts"]
                .as_str()
                .unwrap()
                .to_string(),
        ),
        None => Value::Null,
    };

    Mock::given(method("GET"))
        .and(header(
            "authorization",
            format!("Bearer {access_token}").as_str(),
        ))
        .and(path("/conversations.replies"))
        .and(query_param("channel", channel_id))
        .and(query_param("ts", first_message_id))
        .and(query_param("latest", message_id))
        .and(query_param("inclusive", "true"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_json(json_body),
        )
        .mount(slack_mock_server)
        .await;
}

pub async fn mock_slack_fetch_full_thread(
    slack_mock_server: &MockServer,
    channel_id: &str,
    first_message_id: &str,
    fixture_response_file: &str,
    subscribed: bool,
    last_read_message_index: Option<usize>,
    access_token: &str,
) {
    let mut json_body: Value = load_json_fixture_file(fixture_response_file);
    json_body["messages"][0]["subscribed"] = Value::Bool(subscribed);
    json_body["messages"][0]["last_read"] = match last_read_message_index {
        Some(index) => Value::String(
            json_body["messages"][index]["ts"]
                .as_str()
                .unwrap()
                .to_string(),
        ),
        None => Value::Null,
    };

    Mock::given(method("GET"))
        .and(header(
            "authorization",
            format!("Bearer {access_token}").as_str(),
        ))
        .and(path("/conversations.replies"))
        .and(query_param("channel", channel_id))
        .and(query_param("ts", first_message_id))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_json(json_body),
        )
        .mount(slack_mock_server)
        .await;
}

pub async fn mock_slack_fetch_channel(
    slack_mock_server: &MockServer,
    channel_id: &str,
    fixture_response_file: &str,
) {
    Mock::given(method("GET"))
        .and(path("/conversations.info"))
        .and(query_param("channel", channel_id))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            std::fs::read_to_string(fixture_path(fixture_response_file)).unwrap(),
            "application/json",
        ))
        .mount(slack_mock_server)
        .await;
}

pub async fn mock_slack_fetch_team(
    slack_mock_server: &MockServer,
    team_id: &str,
    fixture_response_file: &str,
) {
    Mock::given(method("GET"))
        .and(path("/team.info"))
        .and(query_param("team", team_id))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            std::fs::read_to_string(fixture_path(fixture_response_file)).unwrap(),
            "application/json",
        ))
        .mount(slack_mock_server)
        .await;
}

pub async fn mock_slack_list_usergroups(
    slack_mock_server: &MockServer,
    fixture_response_file: &str,
) {
    Mock::given(method("GET"))
        .and(path("/usergroups.list"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            std::fs::read_to_string(fixture_path(fixture_response_file)).unwrap(),
            "application/json",
        ))
        .mount(slack_mock_server)
        .await;
}

pub async fn mock_slack_list_users_in_usergroup(
    slack_mock_server: &MockServer,
    usergroup_id: &str,
    fixture_response_file: &str,
) {
    Mock::given(method("GET"))
        .and(path("/usergroups.users.list"))
        .and(query_param("usergroup", usergroup_id))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            std::fs::read_to_string(fixture_path(fixture_response_file)).unwrap(),
            "application/json",
        ))
        .mount(slack_mock_server)
        .await;
}

pub async fn mock_slack_get_chat_permalink(
    slack_mock_server: &MockServer,
    channel_id: &str,
    message_id: &str,
    fixture_response_file: &str,
) {
    Mock::given(method("GET"))
        .and(path("/chat.getPermalink"))
        .and(query_param("channel", channel_id))
        .and(query_param("message_ts", message_id))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            std::fs::read_to_string(fixture_path(fixture_response_file)).unwrap(),
            "application/json",
        ))
        .mount(slack_mock_server)
        .await;
}

pub async fn mock_slack_list_emojis(slack_mock_server: &MockServer, fixture_response_file: &str) {
    Mock::given(method("GET"))
        .and(path("/emoji.list"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            std::fs::read_to_string(fixture_path(fixture_response_file)).unwrap(),
            "application/json",
        ))
        .mount(slack_mock_server)
        .await;
}

pub async fn mock_slack_reactions_add(
    slack_mock_server: &MockServer,
    channel_id: &str,
    message_id: &str,
    reaction_name: &str,
) {
    Mock::given(method("POST"))
        .and(path("/reactions.add"))
        .and(header(
            "authorization",
            "Bearer slack_test_user_access_token",
        ))
        .and(body_json(json!({
            "channel": channel_id,
            "name": reaction_name,
            "timestamp": message_id,
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_json(json!({ "ok": true })),
        )
        .mount(slack_mock_server)
        .await;
}

pub async fn mock_slack_reactions_remove(
    slack_mock_server: &MockServer,
    channel_id: &str,
    message_id: &str,
    reaction_name: &str,
) {
    mock_slack_reactions_remove_with_error(
        slack_mock_server,
        channel_id,
        message_id,
        reaction_name,
        None,
    )
    .await;
}

pub async fn mock_slack_reactions_remove_with_error(
    slack_mock_server: &MockServer,
    channel_id: &str,
    message_id: &str,
    reaction_name: &str,
    error: Option<&str>,
) {
    let response_body = match error {
        Some(error) => json!({ "ok": false, "error": error }),
        None => json!({ "ok": true }),
    };
    Mock::given(method("POST"))
        .and(path("/reactions.remove"))
        .and(header(
            "authorization",
            "Bearer slack_test_user_access_token",
        ))
        .and(body_json(json!({
            "name": reaction_name,
            "channel": channel_id,
            "timestamp": message_id,
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_json(response_body),
        )
        .mount(slack_mock_server)
        .await;
}

#[fixture]
pub fn slack_reacted_message() -> Box<SlackReactionItem> {
    let message_response: SlackApiConversationsHistoryResponse =
        load_json_fixture_file("slack_fetch_message_response.json");
    let channel_response: SlackApiConversationsInfoResponse =
        load_json_fixture_file("slack_fetch_channel_response.json");
    let user_response: SlackApiUsersInfoResponse =
        load_json_fixture_file("slack_fetch_user_response.json");
    let sender =
        SlackMessageSenderDetails::User(Box::new(Pii::new(user_response.user.profile.unwrap())));
    let team_response: SlackApiTeamInfoResponse =
        load_json_fixture_file("slack_fetch_team_response.json");

    Box::new(SlackReactionItem::SlackMessage(SlackMessageDetails {
        url: "https://example.com".parse().unwrap(),
        message: message_response.messages[0].clone(),
        channel: channel_response.channel,
        sender,
        team: team_response.team,
        references: Some(SlackReferences {
            users: HashMap::from([(
                SlackUserId("U05YYY".to_string()),
                Some("john.doe".to_string()),
            )]),
            channels: HashMap::from([(
                SlackChannelId("C05XXX".to_string()),
                Some("universal-inbox".to_string()),
            )]),
            usergroups: HashMap::from([(
                SlackUserGroupId("S05ZZZ".to_string()),
                Some("admins".to_string()),
            )]),
            emojis: HashMap::from([
                (
                    SlackEmojiName("unknown1".to_string()),
                    Some(SlackEmojiRef::Alias(SlackEmojiName("wave".to_string()))),
                ),
                (
                    SlackEmojiName("unknown2".to_string()),
                    Some(SlackEmojiRef::Url(
                        "https://emoji.com/unknown2.png".parse().unwrap(),
                    )),
                ),
            ]),
            ..SlackReferences::default()
        }),
    }))
}

pub async fn mock_slack_auth_test(
    slack_mock_server: &MockServer,
    access_token: &str,
    response: Value,
    expected_calls: u64,
) {
    Mock::given(method("GET"))
        .and(path("/auth.test"))
        .and(header(
            "authorization",
            format!("Bearer {access_token}").as_str(),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(response))
        .expect(expected_calls)
        .mount(slack_mock_server)
        .await;
}

pub fn slack_auth_test_response(team_id: &str) -> Value {
    json!({
        "ok": true,
        "url": "https://test-workspace.slack.com/",
        "team": "Test Workspace",
        "user": "test.user",
        "team_id": team_id,
        "user_id": "U05XXX"
    })
}

pub async fn mock_slack_list_emojis_for_token(
    slack_mock_server: &MockServer,
    access_token: &str,
    emojis: Value,
    expected_calls: u64,
) {
    Mock::given(method("GET"))
        .and(path("/emoji.list"))
        .and(header(
            "authorization",
            format!("Bearer {access_token}").as_str(),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true,
            "emoji": emojis,
        })))
        .expect(expected_calls)
        .mount(slack_mock_server)
        .await;
}
