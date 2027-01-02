use std::collections::HashMap;

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use strum::Display;
use url::Url;

use integration_connection::provider::IntegrationProviderKind;
use utils::base64::{decode_base64, encode_base64};

pub mod audit;
pub mod auth;
pub mod billing;
pub mod context;
pub mod integration_connection;
pub mod notification;
pub mod observability;
pub mod pii;
pub mod realtime;
pub mod slack_bridge;
pub mod task;
pub mod third_party;
pub mod typed_id;
pub mod user;
pub mod utils;

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq)]
pub struct FrontConfig {
    pub authentication_configs: Vec<FrontAuthenticationConfig>,
    pub integration_providers: HashMap<IntegrationProviderKind, IntegrationProviderStaticConfig>,
    pub support_href: Option<String>,
    /// Privacy policy and terms of service links. `None` when the instance did
    /// not configure them: the corresponding links are then not rendered.
    pub privacy_policy_href: Option<String>,
    pub terms_href: Option<String>,
    pub show_changelog: bool,
    pub chat_support_website_id: Option<String>,
    pub version: Option<String>,
    /// False when no email (SMTP) settings are configured: the flows that
    /// need to send an email (password reset, verification resend) are hidden.
    pub email_enabled: bool,
    /// Number of days audit events are kept
    #[serde(default)]
    pub audit_log_retention_days: u32,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq)]
pub struct IntegrationProviderStaticConfig {
    pub name: String,
    pub warning_message: Option<String>,
    pub is_enabled: bool,
    pub oauth_user_scopes: Vec<String>,
    pub required_oauth_scopes: Vec<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum FrontAuthenticationConfig {
    OIDCAuthorizationCodePKCEFlow(FrontOIDCAuthorizationCodePKCEFlowConfig),
    OIDCGoogleAuthorizationCodeFlow(FrontOIDCGoogleAuthorizationCodeFlowConfig),
    Local,
    Passkey,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq)]
pub struct FrontOIDCAuthorizationCodePKCEFlowConfig {
    pub oidc_issuer_url: Url,
    pub oidc_client_id: String,
    pub oidc_redirect_url: Url,
    pub user_profile_url: Url,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq)]
pub struct FrontOIDCGoogleAuthorizationCodeFlowConfig {
    pub user_profile_url: Url,
}

pub trait HasHtmlUrl {
    fn get_html_url(&self) -> Url;
}

/// Marks an enum whose variants stand for integrations, so that the `ui_lints` dylint lints find it.
pub trait IntegrationEnum {}

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, Hash)]
pub struct SuccessResponse {
    pub success: bool,
    pub message: String,
}

pub const DEFAULT_PAGE_SIZE: usize = 25;

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Eq, Hash, schemars::JsonSchema)]
#[serde(bound = "T: Serialize + for<'d> Deserialize<'d>")]
#[schemars(bound = "T: schemars::JsonSchema")]
pub struct Page<T> {
    pub per_page: usize,
    pub pages_count: usize,
    pub total: usize,
    pub previous_page_token: Option<PageToken>,
    pub next_page_token: Option<PageToken>,
    pub content: Vec<T>,
}

impl<T> Default for Page<T>
where
    T: Serialize + for<'d> Deserialize<'d>,
{
    fn default() -> Self {
        Self {
            per_page: 0,
            pages_count: 1,
            total: 0,
            previous_page_token: None,
            next_page_token: None,
            content: vec![],
        }
    }
}

impl<T> Page<T>
where
    T: Serialize + for<'d> Deserialize<'d>,
{
    pub fn remove_element<F>(&mut self, filter: F)
    where
        F: FnMut(&T) -> bool,
    {
        let original_len = self.content.len();
        self.content.retain(filter);
        if original_len != self.content.len() {
            self.total -= 1;
        }
    }

    pub fn map<U, F>(self, f: F) -> Page<U>
    where
        U: Serialize + for<'d> Deserialize<'d>,
        F: FnMut(T) -> U,
    {
        Page {
            per_page: self.per_page,
            pages_count: self.pages_count,
            total: self.total,
            previous_page_token: self.previous_page_token,
            next_page_token: self.next_page_token,
            content: self.content.into_iter().map(f).collect(),
        }
    }
}

#[derive(
    Debug, Serialize, Deserialize, PartialEq, Clone, Eq, Hash, Display, schemars::JsonSchema,
)]
pub enum PageToken {
    Before(DateTime<Utc>),
    After(DateTime<Utc>),
    Offset(usize),
    /// Keyset cursors on `(updated_at, id)` of the boundary item. Unlike `Before` and
    /// `After`, they do not skip the items sharing the boundary item's `updated_at`.
    BeforeItem {
        updated_at: DateTime<Utc>,
        id: uuid::Uuid,
    },
    AfterItem {
        updated_at: DateTime<Utc>,
        id: uuid::Uuid,
    },
}

impl Default for PageToken {
    fn default() -> Self {
        PageToken::Offset(0)
    }
}

impl PageToken {
    pub fn to_url_parameter(&self) -> Result<String> {
        let json = serde_json::to_string(self)?;
        Ok(encode_base64(json.as_bytes()))
    }

    pub fn from_url_parameter(data: &str) -> Result<Self> {
        let decoded = decode_base64(data)?;
        Ok(serde_json::from_str(&decoded)?)
    }
}

#[cfg(test)]
pub mod test_helpers {
    use std::{env, fs};

    pub fn fixture_path(fixture_file_name: &str) -> String {
        format!(
            "{}/tests/fixtures/{fixture_file_name}",
            env::var("CARGO_MANIFEST_DIR").unwrap()
        )
    }
    pub fn load_json_fixture_file<T: for<'de> serde::de::Deserialize<'de>>(
        fixture_file_name: &str,
    ) -> T {
        let input_str = fs::read_to_string(fixture_path(fixture_file_name)).unwrap();
        serde_json::from_str::<T>(&input_str).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        integration_connection::{
            config::IntegrationConnectionConfig,
            provider::{IntegrationConnectionContext, IntegrationProvider},
        },
        notification::{NotificationSourceKind, NotificationSyncSourceKind},
        task::{TaskSourceKind, TaskSyncSourceKind},
        third_party::item::{ThirdPartyItemData, ThirdPartyItemKind, ThirdPartyItemSyncSourceKind},
    };

    fn assert_integration_enum<T: IntegrationEnum>() {}

    #[test]
    fn test_integration_enums_are_marked() {
        assert_integration_enum::<IntegrationProvider>();
        assert_integration_enum::<IntegrationProviderKind>();
        assert_integration_enum::<IntegrationConnectionContext>();
        assert_integration_enum::<IntegrationConnectionConfig>();
        assert_integration_enum::<ThirdPartyItemData>();
        assert_integration_enum::<ThirdPartyItemKind>();
        assert_integration_enum::<ThirdPartyItemSyncSourceKind>();
        assert_integration_enum::<NotificationSourceKind>();
        assert_integration_enum::<NotificationSyncSourceKind>();
        assert_integration_enum::<TaskSourceKind>();
        assert_integration_enum::<TaskSyncSourceKind>();
    }
}
