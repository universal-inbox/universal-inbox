use std::{collections::HashMap, sync::Arc};

use actix_web::cookie::{Cookie, CookieJar, Key};
use argon2::{Argon2, PasswordHasher};
use chrono::{DateTime, TimeDelta, Utc};
use email_address::EmailAddress;
use jsonwebtoken::{Header, Validation, decode, encode};
use reqwest::{
    Client,
    cookie::{CookieStore, Jar},
    header::{AUTHORIZATION, HeaderValue},
};
use secrecy::SecretBox;
use serde_json::Value;
use universal_inbox::pii::Pii;
use url::Url;
use uuid::Uuid;
use webauthn_rs::prelude::{
    CreationChallengeResponse, PublicKeyCredential, RegisterPublicKeyCredential,
};

use universal_inbox::{
    auth::SessionAuthValidationParameters,
    user::{
        Credentials, EmailValidationToken, Password, PasswordHash, PasswordReset,
        PasswordResetToken, RegisterUserParameters, User, UserAuthKind, UserAuthMethod, UserId,
        UserPatch, Username,
    },
};

use universal_inbox_api::{
    mailer::EmailTemplate,
    repository::user::{UserRepository, hash_one_time_token},
    universal_inbox::user::model::{LocalUserAuth, SessionAuthentication, UserAuth},
    utils::jwt::{
        Claims, JWT_SESSION_KEY, JWT_SIGNING_ALGO, JWTBase64EncodedSigningKeys, JWTSigningKeys,
    },
};

use crate::{common::settings, helpers::TestedApp};

/// Helper: return the test app's front-end Origin header value.
/// All `/passkeys/*` and `/auth-methods/*` endpoints reject requests
/// whose `Origin` (or `Referer`) does not match the configured
/// `application.front_base_url` (universal-inbox-bkj.32).
pub fn front_origin_header(app: &TestedApp) -> String {
    app.front_base_url.origin().ascii_serialization()
}

/// Parse a passkey start response into the underlying
/// `CreationChallengeResponse` plus the server-generated nonce that
/// must be echoed back on finish. The body shape post-bkj.32 is
/// `{"publicKey": {...}, "nonce": "..."}`.
pub fn split_creation_challenge(body: &str) -> (CreationChallengeResponse, String) {
    let value: Value = serde_json::from_str(body).expect("Start response must be JSON object");
    let nonce = value
        .get("nonce")
        .and_then(|v| v.as_str())
        .expect("Start response must include a `nonce` field")
        .to_string();
    let challenge: CreationChallengeResponse =
        serde_json::from_str(body).expect("Start response must deserialize as challenge");
    (challenge, nonce)
}

/// Build the JSON body for a passkey finish call: serialize the
/// `RegisterPublicKeyCredential` (or `PublicKeyCredential`) and splice
/// in the `nonce` field at the top level.
pub fn finish_body_with_nonce<T: serde::Serialize>(credential: &T, nonce: &str) -> Value {
    let mut value = serde_json::to_value(credential).expect("Credential serializes to JSON object");
    if let Some(obj) = value.as_object_mut() {
        obj.insert("nonce".to_string(), Value::String(nonce.to_string()));
    }
    value
}

pub async fn register_user_response(
    client: &Client,
    app: &TestedApp,
    email: Pii<EmailAddress>,
    password: &str,
) -> reqwest::Response {
    client
        .post(format!("{}users", app.api_address))
        .json(&RegisterUserParameters {
            credentials: Credentials {
                email,
                password: SecretBox::new(Box::new(Password(password.to_string()))),
            },
        })
        .send()
        .await
        .unwrap()
}

pub async fn register_user(
    app: &TestedApp,
    email: Pii<EmailAddress>,
    password: &str,
) -> (Client, User) {
    let client = reqwest::Client::builder()
        .cookie_store(true)
        .build()
        .unwrap();

    let response = register_user_response(&client, app, email.clone(), password).await;
    assert_eq!(response.status(), 200);

    let login_response = login_user_response(&client, app, email, password).await;
    assert_eq!(login_response.status(), 200);

    let user: User = get_current_user(&client, app).await;

    (client, user)
}

pub async fn get_current_user_response(client: &Client, app: &TestedApp) -> reqwest::Response {
    client
        .get(format!("{}users/me", app.api_address))
        .send()
        .await
        .unwrap()
}

pub async fn get_current_user(client: &Client, app: &TestedApp) -> User {
    get_current_user_response(client, app)
        .await
        .json()
        .await
        .unwrap()
}

pub async fn login_user_response(
    client: &Client,
    app: &TestedApp,
    email: Pii<EmailAddress>,
    password: &str,
) -> reqwest::Response {
    client
        .post(format!("{}users/me", app.api_address))
        .json(&Credentials {
            email,
            password: SecretBox::new(Box::new(Password(password.to_string()))),
        })
        .send()
        .await
        .unwrap()
}

/// A user's session as an attacker who copied it would hold it: a client logged in
/// with the cookie jar kept, to read back the session cookie and the session JWT it holds.
pub struct CopiedSession {
    pub client: Client,
    pub cookie: HeaderValue,
    jar: Arc<Jar>,
    api_url: Url,
}

impl CopiedSession {
    /// The session JWT stored (signed, not encrypted) in the session cookie.
    pub fn jwt(&self) -> String {
        let cookie = self.cookie.to_str().unwrap();
        regex::Regex::new(r"eyJ[\w-]+\.[\w-]+\.[\w-]+")
            .unwrap()
            .find(cookie)
            .expect("the session cookie holds the session JWT")
            .as_str()
            .to_string()
    }

    /// Rewrites the session cookie as if the user had signed in `by` earlier: the time of the
    /// last identity proof and the dates of the session JWT move back, the rest is kept.
    pub fn grow_older(&mut self, by: TimeDelta) {
        let http_session = settings().application.http_session;
        let cookie_key = Key::from(http_session.secret_key.as_bytes());
        let jwt_keys = JWTSigningKeys::load_from_base64_encoded_keys(JWTBase64EncodedSigningKeys {
            secret_key: http_session.jwt_secret_key,
            public_key: http_session.jwt_public_key,
        })
        .unwrap();

        let sent_cookie = self.jar.cookies(&self.api_url).unwrap();
        let signed_cookie =
            Cookie::parse_encoded(sent_cookie.to_str().unwrap().to_string()).unwrap();
        let name = signed_cookie.name().to_string();
        let mut cookies = CookieJar::new();
        cookies.add_original(signed_cookie);
        let mut cookie = cookies.signed(&cookie_key).get(&name).unwrap();
        let mut content: Value = serde_json::from_str(cookie.value()).unwrap();
        let state = &mut content["state"];

        let mut authentication: SessionAuthentication =
            serde_json::from_value(state["authenticated_at"].take()).unwrap();
        authentication.authenticated_at -= by;
        state["authenticated_at"] = serde_json::to_value(authentication).unwrap();

        let mut claims = decode::<Claims>(
            state[JWT_SESSION_KEY].as_str().unwrap(),
            &jwt_keys.decoding_key,
            &Validation::new(JWT_SIGNING_ALGO),
        )
        .unwrap()
        .claims;
        let seconds = usize::try_from(by.num_seconds()).unwrap();
        claims.iat -= seconds;
        claims.exp -= seconds;
        state[JWT_SESSION_KEY] = encode(
            &Header::new(JWT_SIGNING_ALGO),
            &claims,
            &jwt_keys.encoding_key,
        )
        .unwrap()
        .into();

        cookie.set_value(content.to_string());
        cookies.signed_mut(&cookie_key).add(cookie);
        let older_cookie = cookies.get(&name).unwrap().encoded().to_string();
        self.jar
            .add_cookie_str(&format!("{older_cookie}; Path=/"), &self.api_url);
        self.cookie = self.jar.cookies(&self.api_url).unwrap();
    }
}

pub async fn login_and_copy_session(
    app: &TestedApp,
    email: Pii<EmailAddress>,
    password: &str,
) -> CopiedSession {
    let jar = Arc::new(Jar::default());
    let client = Client::builder()
        .cookie_provider(jar.clone())
        .build()
        .unwrap();
    let response = login_user_response(&client, app, email, password).await;
    assert_eq!(response.status(), http::StatusCode::OK);
    let api_url: Url = app.api_address.parse().unwrap();
    let cookie = jar
        .cookies(&api_url)
        .expect("the login sets a session cookie");
    CopiedSession {
        client,
        cookie,
        jar,
        api_url,
    }
}

/// `GET /users/me` with `jwt` sent as a bearer token and no cookie.
pub async fn get_current_user_with_bearer_response(
    app: &TestedApp,
    jwt: &str,
) -> reqwest::Response {
    Client::new()
        .get(format!("{}users/me", app.api_address))
        .header(AUTHORIZATION, format!("Bearer {jwt}"))
        .send()
        .await
        .unwrap()
}

pub async fn logout_user_response(client: &Client, api_address: &str) -> reqwest::Response {
    client
        .delete(format!("{api_address}auth/session"))
        .send()
        .await
        .unwrap()
}

/// One-time tokens are only stored hashed: find, among the tokens emailed to the user (most
/// recent first), the one matching the stored hash.
async fn find_emailed_token(
    app: &TestedApp,
    user_id: UserId,
    token_hash: Option<String>,
) -> Option<Uuid> {
    let token_hash = token_hash?;
    let mailer_stub = app.mailer_stub.read().await;
    let emails_sent = mailer_stub.emails_sent.read().await;
    let token = emails_sent
        .iter()
        .rev()
        .filter(|(user, _)| user.id == user_id)
        .flat_map(|(_, template)| emailed_urls(template))
        .filter_map(|url| {
            url.path_segments()
                .and_then(|mut segments| segments.next_back())
                .and_then(|segment| segment.parse::<Uuid>().ok())
        })
        .find(|token| hash_one_time_token(token) == token_hash);
    Some(token.expect("The stored token hash should match a token sent by email"))
}

fn emailed_urls(template: &EmailTemplate) -> Vec<Url> {
    match template {
        EmailTemplate::EmailVerification {
            email_verification_url,
            ..
        } => vec![email_verification_url.clone()],
        EmailTemplate::PasswordReset {
            password_reset_url, ..
        } => vec![password_reset_url.clone()],
        _ => vec![],
    }
}

pub async fn get_user_email_validation_token(
    app: &TestedApp,
    user_id: UserId,
) -> Option<EmailValidationToken> {
    let mut transaction = app.repository.begin().await.unwrap();
    let token_hash = app
        .repository
        .get_user_email_validation_token_hash(&mut transaction, user_id)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    find_emailed_token(app, user_id, token_hash)
        .await
        .map(|token| token.into())
}

pub async fn get_pending_email_change_token(
    app: &TestedApp,
    user_id: UserId,
) -> Option<EmailValidationToken> {
    let mut transaction = app.repository.begin().await.unwrap();
    let pending_change = app
        .repository
        .get_pending_email_change(&mut transaction, user_id)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    find_emailed_token(
        app,
        user_id,
        pending_change.map(|change| change.validation_token_hash),
    )
    .await
    .map(|token| token.into())
}

pub async fn get_password_reset_token(
    app: &TestedApp,
    user_id: UserId,
) -> Option<PasswordResetToken> {
    let mut transaction = app.repository.begin().await.unwrap();
    let token_hash = app
        .repository
        .get_password_reset_token_hash(&mut transaction, user_id)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    find_emailed_token(app, user_id, token_hash)
        .await
        .map(|token| token.into())
}

pub async fn reset_password_response(
    client: &Client,
    app: &TestedApp,
    user_id: UserId,
    password_reset_token: PasswordResetToken,
    new_password: &str,
) -> reqwest::Response {
    client
        .post(format!("{}users/{user_id}/password-reset", app.api_address))
        .json(&PasswordReset {
            password_reset_token,
            new_password: SecretBox::new(Box::new(Password(new_password.to_string()))),
        })
        .send()
        .await
        .unwrap()
}

pub async fn export_user_data_response(client: &Client, api_address: &str) -> reqwest::Response {
    client
        .get(format!("{api_address}users/me/export"))
        .send()
        .await
        .unwrap()
}

pub async fn list_auth_methods_response(client: &Client, app: &TestedApp) -> reqwest::Response {
    client
        .get(format!("{}users/me/auth-methods", app.api_address))
        .send()
        .await
        .unwrap()
}

pub async fn list_auth_methods(client: &Client, app: &TestedApp) -> Vec<UserAuthMethod> {
    list_auth_methods_response(client, app)
        .await
        .json()
        .await
        .unwrap()
}

pub async fn add_local_auth_response(
    client: &Client,
    app: &TestedApp,
    password: &str,
) -> reqwest::Response {
    client
        .post(format!("{}users/me/auth-methods/local", app.api_address))
        .header(reqwest::header::ORIGIN, front_origin_header(app))
        .json(&SecretBox::new(Box::new(Password(password.to_string()))))
        .send()
        .await
        .unwrap()
}

pub async fn remove_auth_method_response(
    client: &Client,
    app: &TestedApp,
    kind: UserAuthKind,
) -> reqwest::Response {
    client
        .delete(format!("{}users/me/auth-methods/{kind}", app.api_address))
        .header(reqwest::header::ORIGIN, front_origin_header(app))
        .send()
        .await
        .unwrap()
}

pub async fn delete_current_user_response(
    client: &Client,
    app: &TestedApp,
    confirmation: &str,
) -> reqwest::Response {
    client
        .delete(format!("{}users/me", app.api_address))
        .header(reqwest::header::ORIGIN, front_origin_header(app))
        .json(&universal_inbox::user::DeleteAccountParameters {
            confirmation: confirmation.to_string(),
        })
        .send()
        .await
        .unwrap()
}

pub async fn create_user(app: &TestedApp, email: Pii<EmailAddress>, password: &str) -> User {
    let service = app.user_service.clone();
    let mut transaction = app.repository.begin().await.unwrap();
    let new_user = app
        .repository
        .create_user(
            &mut transaction,
            User::new(None, None, email),
            UserAuth::Local(Box::new(LocalUserAuth {
                password_hash: service
                    .get_new_password_hash(SecretBox::new(Box::new(password.parse().unwrap())))
                    .unwrap(),
                password_reset_at: None,
                password_reset_sent_at: None,
            })),
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    new_user
}

/// Create a local user whose password was set under an older, looser policy:
/// the hash is computed directly, bypassing the password policy.
pub async fn create_user_with_legacy_password(
    app: &TestedApp,
    email: Pii<EmailAddress>,
    legacy_password: &str,
) -> User {
    let password_hash = Argon2::default()
        .hash_password(legacy_password.as_bytes())
        .unwrap()
        .to_string();
    let mut transaction = app.repository.begin().await.unwrap();
    let new_user = app
        .repository
        .create_user(
            &mut transaction,
            User::new(None, None, email),
            UserAuth::Local(Box::new(LocalUserAuth {
                password_hash: SecretBox::new(Box::new(PasswordHash(password_hash))),
                password_reset_at: None,
                password_reset_sent_at: None,
            })),
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    new_user
}

pub async fn create_user_and_login(
    app: &TestedApp,
    email: Pii<EmailAddress>,
    password: &str,
) -> (Client, User) {
    let user = create_user(app, email.clone(), password).await;
    let client = Client::builder().cookie_store(true).build().unwrap();
    let login_response = login_user_response(&client, app, email, password).await;
    assert_eq!(login_response.status(), http::StatusCode::OK);
    (client, user)
}

pub async fn patch_user_response(
    client: &Client,
    app: &TestedApp,
    patch: &UserPatch,
) -> reqwest::Response {
    client
        .patch(format!("{}users/me", app.api_address))
        .json(patch)
        .send()
        .await
        .unwrap()
}

pub async fn start_add_passkey_registration_response(
    client: &Client,
    app: &TestedApp,
    username: &str,
) -> reqwest::Response {
    client
        .post(format!(
            "{}users/me/auth-methods/passkey/registration/start",
            app.api_address
        ))
        .header(reqwest::header::ORIGIN, front_origin_header(app))
        .json(&Username(username.to_string()))
        .send()
        .await
        .unwrap()
}

pub async fn finish_add_passkey_registration_response(
    client: &Client,
    app: &TestedApp,
    register_credentials: &RegisterPublicKeyCredential,
    nonce: &str,
) -> reqwest::Response {
    client
        .post(format!(
            "{}users/me/auth-methods/passkey/registration/finish",
            app.api_address
        ))
        .header(reqwest::header::ORIGIN, front_origin_header(app))
        .json(&finish_body_with_nonce(register_credentials, nonce))
        .send()
        .await
        .unwrap()
}

pub async fn link_oidc_pkce_session_response(
    client: &Client,
    app: &TestedApp,
    params: &SessionAuthValidationParameters,
) -> reqwest::Response {
    client
        .post(format!("{}auth/link-oidc/session", app.api_address))
        .json(params)
        .send()
        .await
        .unwrap()
}

pub async fn start_passkey_registration_response(
    client: &Client,
    app: &TestedApp,
    username: &str,
) -> reqwest::Response {
    client
        .post(format!(
            "{}users/passkeys/registration/start",
            app.api_address
        ))
        .header(reqwest::header::ORIGIN, front_origin_header(app))
        .json(&Username(username.to_string()))
        .send()
        .await
        .unwrap()
}

pub async fn start_passkey_authentication_response(
    client: &Client,
    app: &TestedApp,
    username: &str,
) -> reqwest::Response {
    client
        .post(format!(
            "{}users/passkeys/authentication/start",
            app.api_address
        ))
        .header(reqwest::header::ORIGIN, front_origin_header(app))
        .json(&Username(username.to_string()))
        .send()
        .await
        .unwrap()
}

pub async fn finish_passkey_authentication_response(
    client: &Client,
    app: &TestedApp,
    credential: &PublicKeyCredential,
    nonce: &str,
) -> reqwest::Response {
    client
        .post(format!(
            "{}users/passkeys/authentication/finish",
            app.api_address
        ))
        .header(reqwest::header::ORIGIN, front_origin_header(app))
        .json(&finish_body_with_nonce(credential, nonce))
        .send()
        .await
        .unwrap()
}

pub async fn finish_passkey_registration_response_unauthenticated(
    client: &Client,
    app: &TestedApp,
    register_credentials: &RegisterPublicKeyCredential,
    nonce: &str,
) -> reqwest::Response {
    client
        .post(format!(
            "{}users/passkeys/registration/finish",
            app.api_address
        ))
        .header(reqwest::header::ORIGIN, front_origin_header(app))
        .json(&finish_body_with_nonce(register_credentials, nonce))
        .send()
        .await
        .unwrap()
}

/// Templates of the emails sent so far to `email`, oldest first.
pub async fn emails_sent_to(app: &TestedApp, email: &Pii<EmailAddress>) -> Vec<EmailTemplate> {
    app.mailer_stub
        .read()
        .await
        .emails_sent
        .read()
        .await
        .iter()
        .filter(|(user, _)| user.email.as_ref() == Some(email))
        .map(|(_, template)| template.clone())
        .collect()
}

/// Emulate a discoverable authenticator for a start response.
///
/// The start endpoint never sends credential IDs (`allowCredentials` is
/// always empty), but `SoftPasskey` is not discoverable and can only sign for
/// a credential named in the allow-list. This puts the authenticator's own
/// credential back, as a resident-key authenticator would find it itself.
pub fn with_discoverable_credential(
    mut challenge: webauthn_rs::prelude::RequestChallengeResponse,
    credential_id: &[u8],
) -> webauthn_rs::prelude::RequestChallengeResponse {
    assert!(challenge.public_key.allow_credentials.is_empty());
    challenge.public_key.allow_credentials = vec![webauthn_rs_proto::AllowCredentials {
        type_: "public-key".to_string(),
        id: credential_id.to_vec(),
        transports: None,
    }];
    challenge
}

pub async fn set_last_active_at(app: &TestedApp, user_id: UserId, last_active_at: DateTime<Utc>) {
    sqlx::query(r#"UPDATE "user" SET last_active_at = $2 WHERE id = $1"#)
        .bind(user_id.0)
        .bind(last_active_at.naive_utc())
        .execute(&*app.repository.pool)
        .await
        .expect("Failed to set the user last activity");
}

pub async fn fetch_last_active_at(app: &TestedApp, user_id: UserId) -> DateTime<Utc> {
    sqlx::query_scalar::<_, chrono::NaiveDateTime>(
        r#"SELECT last_active_at FROM "user" WHERE id = $1"#,
    )
    .bind(user_id.0)
    .fetch_one(&*app.repository.pool)
    .await
    .map(|last_active_at| last_active_at.and_utc())
    .expect("Failed to fetch the user last activity")
}

pub async fn mark_as_testing_account(app: &TestedApp, user_id: UserId) {
    sqlx::query(r#"UPDATE "user" SET is_testing = true WHERE id = $1"#)
        .bind(user_id.0)
        .execute(&*app.repository.pool)
        .await
        .unwrap();
}

pub async fn backdate_email_validation_sent_at(
    app: &TestedApp,
    user_id: UserId,
    validity_in_hours: i32,
) {
    sqlx::query(
        r#"
            UPDATE "user"
            SET email_validation_sent_at = NOW() - make_interval(hours => $2, mins => 1)
            WHERE id = $1
        "#,
    )
    .bind(user_id.0)
    .bind(validity_in_hours)
    .execute(&*app.repository.pool)
    .await
    .unwrap();
}

pub async fn rows_owned_by(app: &TestedApp, user_id: UserId) -> HashMap<String, i64> {
    let mut counts = HashMap::new();
    for (table, column) in user_foreign_keys(app).await {
        let count = count_rows(app, &table, &column, user_id.0).await;
        counts.insert(format!("{table}.{column}"), count);
    }
    counts.insert(
        "user.id".to_string(),
        count_rows(app, "\"user\"", "id", user_id.0).await,
    );
    counts
}

async fn user_foreign_keys(app: &TestedApp) -> Vec<(String, String)> {
    sqlx::query_as::<_, (String, String)>(
        r#"
            SELECT c.conrelid::regclass::text, a.attname::text
            FROM pg_constraint c
            JOIN pg_attribute a
              ON a.attrelid = c.conrelid AND a.attnum = ANY (c.conkey)
            WHERE c.contype = 'f' AND c.confrelid = '"user"'::regclass
        "#,
    )
    .fetch_all(&*app.repository.pool)
    .await
    .unwrap()
}

async fn count_rows(app: &TestedApp, table: &str, column: &str, id: Uuid) -> i64 {
    sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM {table} WHERE {column} = $1"
    )))
    .bind(id)
    .fetch_one(&*app.repository.pool)
    .await
    .unwrap()
}
