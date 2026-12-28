use chrono::{TimeDelta, TimeZone, Utc};
use openidconnect::{
    AccessToken, Audience, EmptyAdditionalClaims, EndUserEmail, IssuerUrl, StandardClaims,
    SubjectIdentifier,
    core::{CoreHmacKey, CoreIdToken, CoreIdTokenClaims, CoreJwsSigningAlgorithm},
};
use reqwest::Client;
use rstest::fixture;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

use universal_inbox::{
    auth::{
        SessionAuthValidationParameters,
        auth_token::{AuthenticationTokenId, TruncatedAuthenticationToken},
    },
    user::{User, UserAuthKind, UserId},
};

use universal_inbox_api::{
    repository::{auth_token::AuthenticationTokenRepository, user::UserRepository},
    universal_inbox::user::model::UserAuth,
};

use super::{TestedApp, tested_app};

pub struct AuthenticatedApp {
    pub client: Client,
    pub app: TestedApp,
    pub user: User,
}

pub async fn authenticate_user(
    app: &TestedApp,
    auth_provider_user_id: &str,
    first_name: &str,
    last_name: &str,
    email: &str,
) -> (Client, User) {
    app.oidc_issuer_mock_server.as_ref().unwrap().reset().await;
    mock_oidc_openid_configuration(app).await;
    mock_oidc_keys(app).await;
    mock_oidc_introspection(app, auth_provider_user_id, true).await;
    mock_oidc_user_info(app, auth_provider_user_id, first_name, last_name, email).await;

    let client = Client::builder().cookie_store(true).build().unwrap();

    let signing_key = CoreHmacKey::new("secret".as_bytes());
    let oidc_issuer_mock_server_url = app
        .oidc_issuer_mock_server
        .as_ref()
        .map(|s| s.uri())
        .unwrap();
    let id_token = CoreIdToken::new(
        CoreIdTokenClaims::new(
            IssuerUrl::new(oidc_issuer_mock_server_url.to_string()).unwrap(),
            vec![Audience::new(format!("{email}-client-id-123"))],
            Utc::now() + TimeDelta::try_seconds(120).unwrap(),
            Utc::now(),
            StandardClaims::new(SubjectIdentifier::new(format!("{first_name}-{last_name}")))
                .set_email(Some(EndUserEmail::new(email.to_string()))),
            EmptyAdditionalClaims {},
        ),
        &signing_key,
        CoreJwsSigningAlgorithm::HmacSha256,
        None,
        None,
    )
    .unwrap();
    let response = client
        .post(format!("{}auth/session", app.api_address))
        .json(&SessionAuthValidationParameters {
            auth_id_token: id_token.to_string().into(),
            access_token: AccessToken::new("fake_token".to_string()),
        })
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);

    let user: User = client
        .get(format!("{}users/me", app.api_address))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    (client, user)
}

#[fixture]
pub async fn authenticated_app(#[future] tested_app: TestedApp) -> AuthenticatedApp {
    let app = tested_app.await;
    let (client, user) = authenticate_user(&app, "1234", "John", "Doe", "test@example.com").await;

    AuthenticatedApp { client, app, user }
}

pub async fn mock_oidc_openid_configuration(app: &TestedApp) {
    let oidc_issuer_mock_server_url = app.oidc_issuer_mock_server.as_ref().unwrap().uri();

    Mock::given(method("GET"))
        .and(path("/.well-known/openid-configuration"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "application/json")
                .set_body_json(json!({
                    "authorization_endpoint": format!("{oidc_issuer_mock_server_url}/authorize"),
                    "jwks_uri": format!("{oidc_issuer_mock_server_url}/keys"),
                    "introspection_endpoint": format!("{oidc_issuer_mock_server_url}/introspect"),
                    "introspection_endpoint_auth_methods_supported": [
                        "client_secret_basic",
                        "private_key_jwt"
                    ],
                    "introspection_endpoint_auth_signing_alg_values_supported": [
                        "RS256"
                    ],
                    "issuer": &oidc_issuer_mock_server_url,
                    "response_types_supported": [
                        "code",
                        "id_token",
                        "id_token token"
                    ],
                    "subject_types_supported": [
                        "public"
                    ],
                    "id_token_signing_alg_values_supported": [
                        "RS256"
                    ],
                    "userinfo_endpoint": format!("{oidc_issuer_mock_server_url}/userinfo"),
                    "end_session_endpoint": format!("{oidc_issuer_mock_server_url}/end_session")
                })),
        )
        .mount(app.oidc_issuer_mock_server.as_ref().unwrap())
        .await;
}

pub async fn mock_oidc_keys(app: &TestedApp) {
    Mock::given(method("GET"))
        .and(path("/keys"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "application/json")
                .set_body_json(json!({
                    "keys": [
                        {
                            "alg": "RS256",
                            "e": "AAAA",
                            "kid": "12345",
                            "kty": "RSA",
                            "n": "xxxx",
                            "use": "sig"
                        },
                    ]
                })),
        )
        .mount(app.oidc_issuer_mock_server.as_ref().unwrap())
        .await;
}

pub async fn mock_oidc_introspection(app: &TestedApp, auth_provider_user_id: &str, active: bool) {
    let oidc_issuer_mock_server_url = &app.oidc_issuer_mock_server.as_ref().unwrap().uri();

    Mock::given(method("POST"))
        .and(path("/introspect"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "application/json")
                .set_body_json(json!({
                    "active": active,
                    "scopes": "openid, profile, email",
                    "client_id": "1234567890",
                    "username": "test@example.com",
                    "token_type": "Bearer",
                    "exp": Utc.with_ymd_and_hms(2122, 1, 1, 0, 0, 0).unwrap().timestamp(),
                    "iat": Utc.with_ymd_and_hms(2022, 1, 1, 0, 0, 0).unwrap().timestamp(),
                    "nbf": Utc.with_ymd_and_hms(2022, 1, 1, 0, 0, 0).unwrap().timestamp(),
                    "sub": auth_provider_user_id,
                    "aud": ["1234567890"],
                    "iss": &oidc_issuer_mock_server_url,
                    "jti": "1234567",
                })),
        )
        .mount(app.oidc_issuer_mock_server.as_ref().unwrap())
        .await;
}

pub async fn mock_oidc_user_info(
    app: &TestedApp,
    auth_provider_user_id: &str,
    first_name: &str,
    last_name: &str,
    email: &str,
) {
    Mock::given(method("GET"))
        .and(path("/userinfo"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "application/json")
                .set_body_json(json!({
                    "sub": auth_provider_user_id,
                    "name": format!("{} {}", first_name, last_name),
                    "given_name": first_name,
                    "family_name": last_name,
                    "preferred_username": "username",
                    "email": email,
                })),
        )
        .mount(app.oidc_issuer_mock_server.as_ref().unwrap())
        .await;
}

pub async fn fetch_auth_tokens_for_user(
    app: &TestedApp,
    user_id: UserId,
) -> Vec<TruncatedAuthenticationToken> {
    let mut transaction = app.repository.begin().await.unwrap();
    let auth_tokens = app
        .repository
        .fetch_auth_tokens_for_user(&mut transaction, user_id, false)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    auth_tokens
}

pub async fn get_user_auth(app: &TestedApp, user_id: UserId, kind: UserAuthKind) -> UserAuth {
    let mut transaction = app.repository.begin().await.unwrap();
    let user_auth = app
        .repository
        .get_user_auth(&mut transaction, user_id, kind)
        .await
        .unwrap()
        .unwrap();
    transaction.commit().await.unwrap();
    user_auth
}

pub async fn fetch_authentication_token_as_text(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: AuthenticationTokenId,
) -> String {
    sqlx::query_scalar(
        "SELECT row_to_json(authentication_token)::text FROM authentication_token WHERE id = $1",
    )
    .bind(id.0)
    .fetch_one(&mut **transaction)
    .await
    .unwrap()
}

pub async fn expire_authentication_token(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: AuthenticationTokenId,
) {
    sqlx::query(
        "UPDATE authentication_token SET expire_at = now() - interval '1 day' WHERE id = $1",
    )
    .bind(id.0)
    .execute(&mut **transaction)
    .await
    .unwrap();
}

pub async fn backdate_password_reset_sent_at(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user_id: UserId,
) {
    sqlx::query(
        "UPDATE user_auth SET password_reset_sent_at = password_reset_sent_at - interval '2 hours' WHERE user_id = $1",
    )
    .bind(user_id.0)
    .execute(&mut **transaction)
    .await
    .unwrap();
}

pub async fn get_all_user_auths(app: &TestedApp, user_id: UserId) -> Vec<UserAuth> {
    let mut transaction = app.repository.begin().await.unwrap();
    let user_auths = app
        .repository
        .get_all_user_auths(&mut transaction, user_id, false)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    user_auths
}
