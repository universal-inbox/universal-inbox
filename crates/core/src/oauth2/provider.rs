use std::collections::HashMap;
use std::time::Duration;

use anyhow::Context;
use chrono::{DateTime, TimeDelta, Utc};
use http::HeaderMap;
use reqwest_middleware::{ClientBuilder, ClientWithMiddleware, Extension};
use reqwest_tracing::{DisableOtelPropagation, OtelName, SpanBackendWithUrl, TracingMiddleware};
use secrecy::{ExposeSecret, SecretBox};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::debug;
use universal_inbox::integration_connection::provider::{
    IntegrationConnectionContext, IntegrationProviderKind,
};
use url::Url;

use crate::{
    error::IntegrationError,
    oauth2::{AccessToken, AuthorizationCode, ClientSecret, PkceVerifier, RefreshToken},
    utils::api::APP_USER_AGENT,
};

/// Token response without the tokens themselves.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafeOAuthTokenResponse {
    /// Token type, usually `Bearer`.
    pub token_type: Option<String>,
    /// Lifetime of the access token, in seconds.
    pub expires_in: Option<i64>,
    #[serde(flatten)]
    /// Every other field of the response.
    pub extra: Value,
}

/// Response from a token exchange or refresh operation.
#[derive(Debug, Clone, Deserialize)]
pub struct OAuthTokenResponse {
    /// The access token.
    pub access_token: SecretBox<AccessToken>,
    /// The refresh token, when the provider gives one.
    pub refresh_token: Option<SecretBox<RefreshToken>>,
    /// Token type, usually `Bearer`.
    pub token_type: Option<String>,
    /// Lifetime of the access token, in seconds.
    pub expires_in: Option<i64>,
    #[serde(flatten)]
    /// Every other field of the response.
    pub extra: Value,
}

impl OAuthTokenResponse {
    /// When the access token expires, counted from now.
    pub fn expires_at(&self) -> Option<DateTime<Utc>> {
        self.expires_in
            .and_then(TimeDelta::try_seconds)
            .map(|delta| Utc::now() + delta)
    }

    /// The response without its tokens.
    pub fn as_safe_token_response(&self) -> SafeOAuthTokenResponse {
        SafeOAuthTokenResponse {
            token_type: self.token_type.clone(),
            expires_in: self.expires_in,
            extra: self.extra.clone(),
        }
    }
}

/// Why a grant revocation did not go through.
#[derive(Debug)]
pub enum TokenRevocationError {
    /// The provider no longer accepts the token (already revoked, invalid,
    /// account deactivated): there is nothing left to revoke.
    TokenDead(String),
    /// The access token expired: refresh it, then revoke again.
    AccessTokenExpired(String),
    /// Any other failure (network, provider outage): retry later.
    Failed(IntegrationError),
}

impl std::fmt::Display for TokenRevocationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TokenDead(detail) => write!(f, "token already dead: {detail}"),
            Self::AccessTokenExpired(detail) => write!(f, "access token expired: {detail}"),
            Self::Failed(err) => write!(f, "{err:?}"),
        }
    }
}

/// Configuration for an OAuth2 provider that manages its own token lifecycle.
pub trait OAuth2Provider: Send + Sync + std::fmt::Debug {
    /// The integration this provider belongs to.
    fn provider_kind(&self) -> IntegrationProviderKind;
    /// Page where the user agrees to the connection.
    fn authorize_url(&self) -> &Url;
    /// Endpoint exchanging and refreshing tokens.
    fn token_url(&self) -> &Url;
    /// Id of our OAuth2 application.
    fn client_id(&self) -> &str;
    /// Secret of our OAuth2 application.
    fn client_secret(&self) -> &SecretBox<ClientSecret>;
    /// Scopes asked to the user.
    fn required_scopes(&self) -> &[String];
    /// Whether the provider accepts PKCE.
    fn supports_pkce(&self) -> bool;

    /// Parse the token response and extract registered scopes.
    fn extract_registered_scopes(
        &self,
        raw_response: &Value,
    ) -> Result<Vec<String>, IntegrationError>;

    /// Parse the token response and extract the provider user ID (if available).
    fn extract_provider_user_id(&self, raw_response: &Value) -> Option<String>;

    /// Endpoint returning the account an access token belongs to, called at
    /// code exchange when the token response does not carry the provider user
    /// ID (e.g. Google). Default: none.
    fn provider_user_id_url(&self) -> Option<&Url> {
        None
    }

    /// Extract the provider user ID from the [`Self::provider_user_id_url`]
    /// response body.
    fn parse_provider_user_id_response(&self, _response: &Value) -> Option<String> {
        None
    }

    /// Parse the token response and extract the provider context (if available).
    fn extract_provider_context(
        &self,
        raw_response: &Value,
    ) -> Option<IntegrationConnectionContext>;

    /// Extra query params to append to the authorize URL (e.g. Google's
    /// `access_type=offline` / `prompt=consent`). Default: none.
    fn extra_authorize_params(&self) -> Vec<(&'static str, &'static str)> {
        Vec::new()
    }

    /// Delimiter used when joining scopes in the authorize URL scope param.
    /// Defaults to "," (Linear / GitHub). Providers using RFC 6749 space
    /// separation override to " ".
    fn scope_delimiter(&self) -> &'static str {
        ","
    }

    /// Name of the scope query parameter. Defaults to "scope". Slack with
    /// `use_as_oauth_user_scopes = true` overrides to "user_scope".
    fn scope_param_name(&self) -> &'static str {
        "scope"
    }

    /// Extra HTTP headers to send with token exchange / refresh requests
    /// (e.g. GitHub requires `Accept: application/json`). Default: none.
    fn token_request_headers(&self) -> HeaderMap {
        HeaderMap::new()
    }

    /// Parse the raw token endpoint response body into an `OAuthTokenResponse`.
    /// Default implementation parses standard OAuth2 JSON; providers with
    /// non-standard response shapes (e.g. Slack v2) can override.
    fn parse_token_response(&self, body: &str) -> Result<OAuthTokenResponse, IntegrationError> {
        serde_json::from_str(body)
            .map_err(|err| IntegrationError::from_json_serde_error(err, body.to_string()))
    }

    /// Endpoint revoking a grant at the provider, called when a user
    /// disconnects the integration or deletes their account (retried until
    /// done, see `oauth_grant_revocation`).
    fn revocation_url(&self) -> &Url;

    /// Build the revocation request sent to [`Self::revocation_url`].
    ///
    /// Default: RFC 7009 — form POST of the refresh token when there is one
    /// (revoking it revokes the whole grant), otherwise the access token.
    fn build_revocation_request(
        &self,
        client: &ClientWithMiddleware,
        revocation_url: &Url,
        access_token: &AccessToken,
        refresh_token: Option<&RefreshToken>,
    ) -> reqwest_middleware::RequestBuilder {
        let (token, token_type_hint) = match refresh_token {
            Some(refresh_token) => (refresh_token.as_str(), "refresh_token"),
            None => (access_token.as_str(), "access_token"),
        };
        client
            .post(revocation_url.as_str())
            .form(&[("token", token), ("token_type_hint", token_type_hint)])
    }

    /// Whether the provider accepted the revocation. Default: any 2xx status,
    /// and an RFC 6749 `invalid_grant` / `invalid_token` error means the token
    /// is already dead. Providers answering errors with a 200 (e.g. Slack)
    /// override.
    fn check_revocation_response(
        &self,
        status: http::StatusCode,
        body: &str,
    ) -> Result<(), TokenRevocationError> {
        if status.is_success() {
            return Ok(());
        }
        if (status == http::StatusCode::BAD_REQUEST || status == http::StatusCode::UNAUTHORIZED)
            && let Ok(error_body) = serde_json::from_str::<OAuth2ErrorBody>(body)
            && (error_body.error == "invalid_grant" || error_body.error == "invalid_token")
        {
            return Err(TokenRevocationError::TokenDead(format!(
                "Token revocation answered with status {status}: {body}"
            )));
        }
        Err(TokenRevocationError::Failed(IntegrationError::Unexpected(
            anyhow::anyhow!("Token revocation failed with status {status}: {body}"),
        )))
    }

    /// Return a copy of the raw provider response with secret material stripped
    /// (access tokens, refresh tokens, id tokens). The result is what gets
    /// persisted to `oauth_credential.raw_response`.
    ///
    /// Default: strip well-known top-level OAuth2 token fields. Providers with
    /// non-standard shapes (e.g. Slack) MUST override to also strip nested
    /// occurrences.
    fn sanitize_raw_response(&self, raw: &Value) -> Value {
        let mut cleaned = raw.clone();
        if let Some(obj) = cleaned.as_object_mut() {
            for key in ["access_token", "refresh_token", "id_token"] {
                obj.remove(key);
            }
        }
        cleaned
    }
}

/// Service that executes OAuth2 flows (authorization URL generation, code exchange,
/// token refresh) using a given `OAuth2Provider`.
#[derive(Clone, Debug)]
pub struct OAuth2FlowService {
    client: ClientWithMiddleware,
    redirect_uri: Url,
}

impl OAuth2FlowService {
    /// Where the provider sends the user back.
    pub fn redirect_uri(&self) -> &Url {
        &self.redirect_uri
    }

    /// Builds the service, with its own HTTP client.
    pub fn new(redirect_uri: Url) -> Result<OAuth2FlowService, IntegrationError> {
        let reqwest_client = reqwest_middleware::reqwest::Client::builder()
            .user_agent(APP_USER_AGENT)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()
            .context("Failed to build OAuth2 HTTP client")?;
        let client = ClientBuilder::new(reqwest_client)
            .with_init(Extension(DisableOtelPropagation))
            .with(TracingMiddleware::<SpanBackendWithUrl>::new())
            .build();
        Ok(OAuth2FlowService {
            client,
            redirect_uri,
        })
    }

    /// Exchanges the authorization code for the tokens.
    pub async fn exchange_code_for_token(
        &self,
        provider: &dyn OAuth2Provider,
        code: &SecretBox<AuthorizationCode>,
        pkce_verifier: Option<&SecretBox<PkceVerifier>>,
    ) -> Result<OAuthTokenResponse, IntegrationError> {
        let client_secret = provider.client_secret().expose_secret().as_str();
        let mut params = HashMap::new();
        params.insert("grant_type", "authorization_code");
        params.insert("code", code.expose_secret().as_str());
        params.insert("client_id", provider.client_id());
        params.insert("client_secret", client_secret);
        let redirect_uri_str = self.redirect_uri.to_string();
        params.insert("redirect_uri", &redirect_uri_str);

        let pkce_verifier_str;
        if let Some(verifier) = pkce_verifier {
            pkce_verifier_str = verifier.expose_secret().as_str().to_string();
            params.insert("code_verifier", &pkce_verifier_str);
        }

        debug!(
            "Exchanging authorization code for token at {}",
            provider.token_url()
        );

        let response = self
            .client
            .post(provider.token_url().as_str())
            .with_extension(OtelName("POST oauth2.token".into()))
            .headers(provider.token_request_headers())
            .form(&params)
            .send()
            .await
            .context("Failed to exchange authorization code for token")?;

        let status = response.status();
        let body = response
            .text()
            .await
            .context("Failed to read token exchange response body")?;

        if !status.is_success() {
            return Err(IntegrationError::Unexpected(anyhow::anyhow!(
                "Token exchange failed with status {status}: {body}"
            )));
        }

        provider.parse_token_response(&body)
    }

    /// Fetch the provider user ID of `access_token` from the provider's
    /// identity endpoint. `Ok(None)` when the provider has no such endpoint.
    pub async fn fetch_provider_user_id(
        &self,
        provider: &dyn OAuth2Provider,
        access_token: &AccessToken,
    ) -> Result<Option<String>, IntegrationError> {
        let Some(provider_user_id_url) = provider.provider_user_id_url() else {
            return Ok(None);
        };

        debug!(
            "Fetching provider user ID at {provider_user_id_url} for {:?}",
            provider.provider_kind()
        );

        let response = self
            .client
            .get(provider_user_id_url.as_str())
            .with_extension(OtelName("GET oauth2.provider_user_id".into()))
            .bearer_auth(access_token.as_str())
            .send()
            .await
            .context("Failed to fetch the provider user ID")?;

        let status = response.status();
        let body = response
            .text()
            .await
            .context("Failed to read provider user ID response body")?;

        if !status.is_success() {
            return Err(IntegrationError::Unexpected(anyhow::anyhow!(
                "Provider user ID request failed with status {status}: {body}"
            )));
        }

        let response: Value = serde_json::from_str(&body)
            .map_err(|err| IntegrationError::from_json_serde_error(err, body.clone()))?;
        provider
            .parse_provider_user_id_response(&response)
            .map(Some)
            .ok_or_else(|| {
                IntegrationError::Unexpected(anyhow::anyhow!(
                    "No provider user ID in the response of {provider_user_id_url}"
                ))
            })
    }

    /// Revoke a grant at the provider.
    pub async fn revoke_token(
        &self,
        provider: &dyn OAuth2Provider,
        access_token: &AccessToken,
        refresh_token: Option<&RefreshToken>,
    ) -> Result<(), TokenRevocationError> {
        let revocation_url = provider.revocation_url();

        debug!(
            "Revoking OAuth grant at {revocation_url} for {:?}",
            provider.provider_kind()
        );

        let response = provider
            .build_revocation_request(&self.client, revocation_url, access_token, refresh_token)
            .with_extension(OtelName("oauth2.revoke".into()))
            .send()
            .await
            .context("Failed to send the token revocation request")
            .map_err(|err| TokenRevocationError::Failed(err.into()))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .context("Failed to read token revocation response body")
            .map_err(|err| TokenRevocationError::Failed(err.into()))?;

        provider.check_revocation_response(status, &body)
    }

    /// Gets a new access token. A refresh token the provider rejects for good is an
    /// [`OAuth2InvalidGrant`](IntegrationError::OAuth2InvalidGrant) error.
    pub async fn refresh_access_token(
        &self,
        provider: &dyn OAuth2Provider,
        refresh_token: &RefreshToken,
    ) -> Result<OAuthTokenResponse, IntegrationError> {
        let client_secret = provider.client_secret().expose_secret().as_str();
        let params = HashMap::from([
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.as_str()),
            ("client_id", provider.client_id()),
            ("client_secret", client_secret),
        ]);

        debug!(
            "Refreshing access token at {} for {:?}",
            provider.token_url(),
            provider.provider_kind()
        );

        let response = self
            .client
            .post(provider.token_url().as_str())
            .with_extension(OtelName("POST oauth2.token".into()))
            .headers(provider.token_request_headers())
            .form(&params)
            .send()
            .await
            .context("Failed to refresh access token")?;

        let status = response.status();
        let body = response
            .text()
            .await
            .context("Failed to read token refresh response body")?;

        if !status.is_success() {
            // RFC 6749 §5.2: an authorization server returns HTTP 400 with
            // `{"error":"invalid_grant",...}` when the refresh token has expired
            // or been revoked (some providers deviate, see
            // `OAuth2ErrorBody::is_terminal_refresh_error`). Surface this as a typed error so the caller can
            // mark the integration connection Failing and prompt re-auth.
            if status == http::StatusCode::BAD_REQUEST
                && let Ok(error_body) = serde_json::from_str::<OAuth2ErrorBody>(&body)
                && error_body.is_terminal_refresh_error()
            {
                let detail = error_body.error_description.unwrap_or_default();
                return Err(IntegrationError::OAuth2InvalidGrant(detail));
            }
            return Err(IntegrationError::Unexpected(anyhow::anyhow!(
                "Token refresh failed with status {status}: {body}"
            )));
        }

        provider.parse_token_response(&body)
    }
}

#[derive(Debug, Deserialize)]
struct OAuth2ErrorBody {
    error: String,
    error_description: Option<String>,
}

impl OAuth2ErrorBody {
    /// Whether the refresh token can never be used again, so retrying is pointless.
    /// Linear deviates from RFC 6749 and answers a revoked refresh token with
    /// `invalid_request` + "Refresh token revoked" instead of `invalid_grant`.
    /// Other `invalid_request` errors (e.g. missing client_id) are configuration
    /// bugs and must stay non-terminal.
    fn is_terminal_refresh_error(&self) -> bool {
        self.error == "invalid_grant"
            || (self.error == "invalid_request"
                && self
                    .error_description
                    .as_deref()
                    .is_some_and(|d| d.to_ascii_lowercase().contains("revoked")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[derive(Debug)]
    struct StubProvider {
        token_url: Url,
        client_secret: SecretBox<ClientSecret>,
    }

    impl StubProvider {
        fn new(token_url: Url) -> Self {
            Self {
                token_url,
                client_secret: SecretBox::new(Box::new(ClientSecret("secret".to_string()))),
            }
        }
    }

    impl OAuth2Provider for StubProvider {
        fn provider_kind(&self) -> IntegrationProviderKind {
            IntegrationProviderKind::Linear
        }
        fn authorize_url(&self) -> &Url {
            &self.token_url
        }
        fn token_url(&self) -> &Url {
            &self.token_url
        }
        fn revocation_url(&self) -> &Url {
            &self.token_url
        }
        fn client_id(&self) -> &str {
            "test-client"
        }
        fn client_secret(&self) -> &SecretBox<ClientSecret> {
            &self.client_secret
        }
        fn required_scopes(&self) -> &[String] {
            &[]
        }
        fn supports_pkce(&self) -> bool {
            true
        }
        fn extract_registered_scopes(
            &self,
            _raw_response: &Value,
        ) -> Result<Vec<String>, IntegrationError> {
            Ok(vec![])
        }
        fn extract_provider_user_id(&self, _raw_response: &Value) -> Option<String> {
            None
        }
        fn extract_provider_context(
            &self,
            _raw_response: &Value,
        ) -> Option<IntegrationConnectionContext> {
            None
        }
    }

    async fn refresh_with_response(template: ResponseTemplate) -> IntegrationError {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(template)
            .mount(&server)
            .await;

        let token_url = Url::parse(&format!("{}/token", server.uri())).unwrap();
        let provider = StubProvider::new(token_url);
        let flow =
            OAuth2FlowService::new(Url::parse("https://example.com/callback").unwrap()).unwrap();
        let refresh_token = RefreshToken("refresh-value".to_string());

        flow.refresh_access_token(&provider, &refresh_token)
            .await
            .expect_err("expected refresh failure")
    }

    #[tokio::test]
    async fn test_refresh_invalid_grant_returns_typed_error() {
        let body = serde_json::json!({
            "error": "invalid_grant",
            "error_description": "Token has been revoked",
        });
        let err = refresh_with_response(ResponseTemplate::new(400).set_body_json(body)).await;
        match err {
            IntegrationError::OAuth2InvalidGrant(detail) => {
                assert_eq!(detail, "Token has been revoked");
            }
            other => panic!("expected OAuth2InvalidGrant, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_refresh_invalid_grant_without_description() {
        let body = serde_json::json!({ "error": "invalid_grant" });
        let err = refresh_with_response(ResponseTemplate::new(400).set_body_json(body)).await;
        assert!(matches!(err, IntegrationError::OAuth2InvalidGrant(s) if s.is_empty()));
    }

    #[tokio::test]
    async fn test_refresh_linear_revoked_invalid_request_returns_typed_error() {
        let body = serde_json::json!({
            "error": "invalid_request",
            "error_description": "Refresh token revoked",
        });
        let err = refresh_with_response(ResponseTemplate::new(400).set_body_json(body)).await;
        assert!(
            matches!(&err, IntegrationError::OAuth2InvalidGrant(s) if s == "Refresh token revoked"),
            "Linear's revoked refresh token must be terminal, got {err:?}"
        );
    }

    #[tokio::test]
    async fn test_refresh_other_400_error_stays_unexpected() {
        let body = serde_json::json!({
            "error": "invalid_request",
            "error_description": "missing client_id",
        });
        let err = refresh_with_response(ResponseTemplate::new(400).set_body_json(body)).await;
        assert!(
            matches!(err, IntegrationError::Unexpected(_)),
            "non-invalid_grant 4xx must not flip to OAuth2InvalidGrant, got {err:?}"
        );
    }

    #[tokio::test]
    async fn test_refresh_500_error_stays_unexpected() {
        let body = serde_json::json!({ "error": "server_error" });
        let err = refresh_with_response(ResponseTemplate::new(500).set_body_json(body)).await;
        assert!(
            matches!(err, IntegrationError::Unexpected(_)),
            "5xx must not flip to OAuth2InvalidGrant, got {err:?}"
        );
    }

    #[test]
    fn test_default_check_revocation_response() {
        let provider = StubProvider::new(Url::parse("https://example.com/token").unwrap());

        assert!(
            provider
                .check_revocation_response(http::StatusCode::OK, "")
                .is_ok()
        );
        for error in ["invalid_grant", "invalid_token"] {
            assert!(matches!(
                provider.check_revocation_response(
                    http::StatusCode::BAD_REQUEST,
                    &format!(r#"{{"error":"{error}"}}"#)
                ),
                Err(TokenRevocationError::TokenDead(_))
            ));
        }
        assert!(matches!(
            provider.check_revocation_response(
                http::StatusCode::BAD_REQUEST,
                r#"{"error":"invalid_client"}"#
            ),
            Err(TokenRevocationError::Failed(_))
        ));
        assert!(matches!(
            provider.check_revocation_response(http::StatusCode::SERVICE_UNAVAILABLE, ""),
            Err(TokenRevocationError::Failed(_))
        ));
    }

    #[test]
    fn test_oauth_token_response_expires_at() {
        let response = OAuthTokenResponse {
            access_token: SecretBox::new(Box::new(AccessToken("token".to_string()))),
            refresh_token: None,
            token_type: Some("Bearer".to_string()),
            expires_in: Some(86400),
            extra: Value::Null,
        };

        let expires_at = response.expires_at().unwrap();
        let expected = Utc::now() + TimeDelta::try_seconds(86400).unwrap();
        // Allow 2 second tolerance
        assert!((expires_at - expected).num_seconds().abs() < 2);
    }

    #[test]
    fn test_oauth_token_response_no_expiry() {
        let response = OAuthTokenResponse {
            access_token: SecretBox::new(Box::new(AccessToken("token".to_string()))),
            refresh_token: None,
            token_type: None,
            expires_in: None,
            extra: Value::Null,
        };

        assert!(response.expires_at().is_none());
    }
}
