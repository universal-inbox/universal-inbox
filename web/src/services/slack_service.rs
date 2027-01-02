use anyhow::Result;
use reqwest::Method;
use url::Url;

use universal_inbox::{
    integration_connection::{IntegrationConnectionId, integrations::slack::SlackEmojiSuggestion},
    slack_bridge::SlackBridgeStatus,
};

use crate::services::api::call_api;

pub async fn search_slack_emojis(
    api_base_url: &Url,
    connection_id: IntegrationConnectionId,
    query: &str,
) -> Result<Vec<SlackEmojiSuggestion>> {
    let params = serde_urlencoded::to_string([("matches", query)])?;
    call_api(
        Method::GET,
        api_base_url,
        &format!("integration-connections/{connection_id}/slack/emojis/search?{params}"),
        None::<()>,
        None,
    )
    .await
}

pub async fn fetch_slack_bridge_status(api_base_url: &Url) -> Result<SlackBridgeStatus> {
    call_api(
        Method::GET,
        api_base_url,
        "slack-bridge/status",
        None::<()>,
        None,
    )
    .await
}
