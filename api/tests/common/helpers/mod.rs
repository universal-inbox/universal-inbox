use std::{collections::HashMap, env, fs, sync::Arc};

use chrono::{DateTime, Utc};
use openidconnect::{ClientId, IntrospectionUrl, IssuerUrl};
use rstest::*;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::RwLock;
use tracing::info;

use secrecy::SecretBox;
use url::Url;

use universal_inbox_api::{
    billing::{
        service::{BillingService, RepositoryIntegrationCounter},
        stripe::client::StripeApiClient,
    },
    configuration::{
        AuthenticationSettings, FreePlanSettings, LocalAuthenticationSettings, OIDCFlowSettings,
        Settings, StripeApiKey, StripeWebhookSecret,
    },
    integrations::slack::SlackService,
    jobs::JobStorage,
    repository::Repository,
    universal_inbox::{
        audit::service::AuditService,
        integration_connection::service::IntegrationConnectionService,
        notification::service::NotificationService, oauth2::service::OAuth2Service,
        task::service::TaskService, third_party::service::ThirdPartyItemService,
        user::service::UserService,
    },
    utils::cache::Cache,
};

use universal_inbox::{
    audit::AuditActor, billing::StripePriceId,
    integration_connection::provider::IntegrationProviderKind,
};

use crate::common::mailer::MailerStub;
use crate::common::{
    LazyMockServer, build_and_spawn, build_and_spawn_with_billing, setup_test_env,
};

// Re-export shared fixtures so rstest can resolve them by name in this module's fixtures
pub use crate::common::test_db::TestDb;
pub use crate::common::{db_connection, redis_storage, settings, tracing_setup};

pub mod auth;
pub mod billing;
pub mod context;
pub mod data_encryption;
pub mod integration_connection;
pub mod jobs;
pub mod mailer;
pub mod migration;
pub mod notification;
pub mod notion;
pub mod oauth2_cimd;
pub mod oauth2_revocation;
pub mod realtime;
pub mod rest;
pub mod slack;
pub mod slack_bridge;
pub mod slack_revocation;
pub mod task;
pub mod third_party;
pub mod user;

pub struct TestedApp {
    pub app_address: String,
    pub api_address: String,
    pub front_base_url: Url,
    pub repository: Arc<Repository>,
    pub user_service: Arc<UserService>,
    pub task_service: Arc<RwLock<TaskService>>,
    pub notification_service: Arc<RwLock<NotificationService>>,
    pub integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
    pub third_party_item_service: Arc<RwLock<ThirdPartyItemService>>,
    pub slack_service: Arc<SlackService>,
    pub oauth2_service: Arc<OAuth2Service>,
    pub audit_service: Arc<AuditService>,
    pub github_mock_server: LazyMockServer,
    pub linear_mock_server: LazyMockServer,
    pub google_calendar_mock_server: LazyMockServer,
    pub google_mail_mock_server: LazyMockServer,
    pub google_drive_mock_server: LazyMockServer,
    pub notion_mock_server: LazyMockServer,
    pub slack_mock_server: LazyMockServer,
    pub todoist_mock_server: LazyMockServer,
    pub ticktick_mock_server: LazyMockServer,
    pub oidc_issuer_mock_server: Option<LazyMockServer>,
    pub stripe_mock_server: Option<LazyMockServer>,
    pub mailer_stub: Arc<RwLock<MailerStub>>,
    pub redis_storage: JobStorage,
    pub cache: Cache,
    /// Holds the test database slot for the lifetime of the app.
    pub _test_db: TestDb,
}

impl TestedApp {
    /// Session cookie name as the server computes it. The server port-scopes the
    /// cookie on loopback hosts (`id-{port}`), so tests must derive the expected
    /// name from the bound port rather than hard-coding `"id"`.
    pub fn session_cookie_name(&self) -> String {
        let port = Url::parse(&self.app_address)
            .ok()
            .and_then(|url| url.port())
            .expect("test app_address must carry a port");
        universal_inbox_api::session_cookie_name(&self.front_base_url, port)
    }

    /// Starts the mock server of a provider (see [`LazyMockServer`]). Once a test connects a
    /// provider, the code under test may call it even where the test mounts no mock (side
    /// effects, OAuth revocation...): an unmatched call must get wiremock's 404, not hang.
    pub fn start_mock_server(&self, kind: IntegrationProviderKind) {
        // tag: New notification integration
        let mock_server = match kind {
            IntegrationProviderKind::Github => &self.github_mock_server,
            IntegrationProviderKind::Linear => &self.linear_mock_server,
            IntegrationProviderKind::GoogleCalendar => &self.google_calendar_mock_server,
            IntegrationProviderKind::GoogleDrive => &self.google_drive_mock_server,
            IntegrationProviderKind::GoogleMail => &self.google_mail_mock_server,
            IntegrationProviderKind::Notion => &self.notion_mock_server,
            IntegrationProviderKind::Slack => &self.slack_mock_server,
            IntegrationProviderKind::Todoist => &self.todoist_mock_server,
            IntegrationProviderKind::TickTick => &self.ticktick_mock_server,
            IntegrationProviderKind::API => return,
        };
        let _ = &**mock_server;
    }
}

impl Drop for TestedApp {
    fn drop(&mut self) {
        let cache = self.cache.clone();
        tokio::spawn(async move {
            let _ = cache.clear(&None).await;
        });
    }
}

#[fixture]
pub async fn tested_app(
    mut settings: Settings,
    #[from(tracing_setup)] _tracing_setup: (),
    #[future] db_connection: TestDb,
    #[future] redis_storage: JobStorage,
) -> TestedApp {
    info!("Setting up server");

    let (listener, port, cache, mock_servers) = setup_test_env(&settings).await;

    let oidc_issuer_mock_server = LazyMockServer::new();
    let oidc_issuer_mock_server_url = &oidc_issuer_mock_server.uri();

    if let AuthenticationSettings::OpenIDConnect(oidc_settings) =
        &mut settings.application.security.authentication[0]
    {
        oidc_settings.oidc_issuer_url =
            IssuerUrl::new(oidc_issuer_mock_server_url.to_string()).unwrap();
        if let OIDCFlowSettings::AuthorizationCodePKCEFlow(ref mut flow_settings) =
            oidc_settings.oidc_flow_settings
        {
            flow_settings.introspection_url =
                IntrospectionUrl::new(format!("{oidc_issuer_mock_server_url}/introspect")).unwrap();
            flow_settings.front_client_id = ClientId::new("12345".to_string());
        }
    }

    let test_db = db_connection.await;
    let pool: Arc<PgPool> = test_db.pool.clone();
    let redis_storage = redis_storage.await;

    let (services, mailer_stub, redis_storage) = build_and_spawn(
        listener,
        pool.clone(),
        settings.clone(),
        cache.clone(),
        &mock_servers,
        redis_storage,
    )
    .await;

    let app_address = format!("http://127.0.0.1:{port}");
    let api_address = format!("{app_address}{}", settings.application.api_path);
    let front_base_url = settings.application.front_base_url.clone();
    let repository = Arc::new(Repository::new(pool.clone()));

    TestedApp {
        app_address,
        api_address,
        front_base_url,
        repository,
        user_service: services.user_service,
        task_service: services.task_service,
        notification_service: services.notification_service,
        integration_connection_service: services.integration_connection_service,
        third_party_item_service: services.third_party_item_service,
        slack_service: services.slack_service,
        oauth2_service: services.oauth2_service.clone(),
        audit_service: services.audit_service.clone(),
        github_mock_server: mock_servers.github,
        linear_mock_server: mock_servers.linear,
        google_calendar_mock_server: mock_servers.google_calendar,
        google_mail_mock_server: mock_servers.google_mail,
        google_drive_mock_server: mock_servers.google_drive,
        notion_mock_server: mock_servers.notion,
        slack_mock_server: mock_servers.slack,
        todoist_mock_server: mock_servers.todoist,
        ticktick_mock_server: mock_servers.ticktick,
        oidc_issuer_mock_server: Some(oidc_issuer_mock_server),
        stripe_mock_server: None,
        mailer_stub,
        redis_storage,
        cache,
        _test_db: test_db,
    }
}

/// Local auth settings shared by the test fixtures. The per-account request
/// budgets are Redis-backed, so they are shared by every test run on the
/// machine: they are set high enough that tests reusing a fixed email across
/// runs never hit them. `tested_app_with_account_rate_limits` lowers them.
pub fn local_auth_settings() -> LocalAuthenticationSettings {
    LocalAuthenticationSettings {
        argon2_algorithm: argon2::Algorithm::Argon2id,
        argon2_version: argon2::Version::V0x13,
        argon2_memory_size: 20000,
        argon2_iterations: 2,
        argon2_parallelism: 1,
        max_login_attempts: 5,
        login_attempt_window_seconds: 900,
        login_lockout_base_seconds: 60,
        login_lockout_max_seconds: 900,
        max_login_requests_per_account: 10_000,
        login_request_window_seconds: 60,
        max_account_emails_per_address: 10_000,
        account_email_window_seconds: 3600,
    }
}

/// Per-account budgets of `tested_app_with_account_rate_limits`.
pub const TEST_MAX_LOGIN_REQUESTS_PER_ACCOUNT: u32 = 8;
pub const TEST_MAX_ACCOUNT_EMAILS_PER_ADDRESS: u32 = 3;

#[fixture]
pub async fn tested_app_with_local_auth(
    settings: Settings,
    #[from(tracing_setup)] _tracing_setup: (),
    #[future] db_connection: TestDb,
    #[future] redis_storage: JobStorage,
) -> TestedApp {
    setup_tested_app_with_local_auth(
        settings,
        local_auth_settings(),
        true,
        db_connection.await,
        redis_storage.await,
    )
    .await
}

/// Like `tested_app_with_local_auth`, with `Passkey` authentication disabled.
#[fixture]
pub async fn tested_app_with_local_auth_without_passkey(
    settings: Settings,
    #[from(tracing_setup)] _tracing_setup: (),
    #[future] db_connection: TestDb,
    #[future] redis_storage: JobStorage,
) -> TestedApp {
    setup_tested_app_with_local_auth(
        settings,
        local_auth_settings(),
        false,
        db_connection.await,
        redis_storage.await,
    )
    .await
}

/// Like `tested_app_with_local_auth`, without any email (SMTP) settings.
#[fixture]
pub async fn tested_app_with_local_auth_without_email(
    mut settings: Settings,
    #[from(tracing_setup)] _tracing_setup: (),
    #[future] db_connection: TestDb,
    #[future] redis_storage: JobStorage,
) -> TestedApp {
    settings.application.email = None;
    setup_tested_app_with_local_auth(
        settings,
        local_auth_settings(),
        true,
        db_connection.await,
        redis_storage.await,
    )
    .await
}

/// Reauthentication window of `tested_app_with_short_reauthentication_window`.
pub const TEST_REAUTHENTICATION_WINDOW_SECONDS: u32 = 2;

/// Local auth app whose sessions must re-authenticate
/// `TEST_REAUTHENTICATION_WINDOW_SECONDS` after login, so tests can let a
/// session go stale without waiting the default window.
#[fixture]
pub async fn tested_app_with_short_reauthentication_window(
    mut settings: Settings,
    #[from(tracing_setup)] _tracing_setup: (),
    #[future] db_connection: TestDb,
    #[future] redis_storage: JobStorage,
) -> TestedApp {
    settings
        .application
        .security
        .reauthentication_window_in_seconds = TEST_REAUTHENTICATION_WINDOW_SECONDS;
    setup_tested_app_with_local_auth(
        settings,
        local_auth_settings(),
        true,
        db_connection.await,
        redis_storage.await,
    )
    .await
}

#[fixture]
pub async fn tested_app_with_account_rate_limits(
    settings: Settings,
    #[from(tracing_setup)] _tracing_setup: (),
    #[future] db_connection: TestDb,
    #[future] redis_storage: JobStorage,
) -> TestedApp {
    setup_tested_app_with_local_auth(
        settings,
        LocalAuthenticationSettings {
            max_login_requests_per_account: TEST_MAX_LOGIN_REQUESTS_PER_ACCOUNT,
            max_account_emails_per_address: TEST_MAX_ACCOUNT_EMAILS_PER_ADDRESS,
            ..local_auth_settings()
        },
        true,
        db_connection.await,
        redis_storage.await,
    )
    .await
}

pub async fn setup_tested_app_with_local_auth(
    mut settings: Settings,
    local_auth_settings: LocalAuthenticationSettings,
    passkey_enabled: bool,
    test_db: TestDb,
    redis_storage: JobStorage,
) -> TestedApp {
    info!("Setting up server");

    let (listener, port, cache, mock_servers) = setup_test_env(&settings).await;

    settings.application.security.authentication =
        vec![AuthenticationSettings::Local(local_auth_settings)];
    if passkey_enabled {
        settings
            .application
            .security
            .authentication
            .push(AuthenticationSettings::Passkey);
    }
    settings.application.security.email_domain_blacklist = HashMap::new();

    let pool: Arc<PgPool> = test_db.pool.clone();

    let (services, mailer_stub, redis_storage) = build_and_spawn(
        listener,
        pool.clone(),
        settings.clone(),
        cache.clone(),
        &mock_servers,
        redis_storage,
    )
    .await;

    let app_address = format!("http://127.0.0.1:{port}");
    let api_address = format!("{app_address}{}", settings.application.api_path);
    let front_base_url = settings.application.front_base_url.clone();
    let repository = Arc::new(Repository::new(pool.clone()));

    TestedApp {
        app_address,
        api_address,
        front_base_url,
        repository,
        user_service: services.user_service,
        task_service: services.task_service,
        notification_service: services.notification_service,
        integration_connection_service: services.integration_connection_service,
        third_party_item_service: services.third_party_item_service,
        slack_service: services.slack_service,
        oauth2_service: services.oauth2_service.clone(),
        audit_service: services.audit_service.clone(),
        github_mock_server: mock_servers.github,
        linear_mock_server: mock_servers.linear,
        google_calendar_mock_server: mock_servers.google_calendar,
        google_mail_mock_server: mock_servers.google_mail,
        google_drive_mock_server: mock_servers.google_drive,
        notion_mock_server: mock_servers.notion,
        slack_mock_server: mock_servers.slack,
        todoist_mock_server: mock_servers.todoist,
        ticktick_mock_server: mock_servers.ticktick,
        oidc_issuer_mock_server: None,
        stripe_mock_server: None,
        mailer_stub,
        redis_storage,
        cache,
        _test_db: test_db,
    }
}

pub const TEST_STRIPE_WEBHOOK_SECRET: &str = "whsec_test_webhook_secret";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Billing {
    #[default]
    Disabled,
    WithStripe,
}

/// Starts an app from independent settings: single sign-on with a test identity provider, local
/// auth (password, with or without passkey) and the domains that cannot register.
pub async fn build_tested_app(
    mut settings: Settings,
    identity_provider: bool,
    local_auth: Option<(LocalAuthenticationSettings, bool)>,
    blocked_domains: &[String],
    billing: Billing,
    test_db: TestDb,
    redis_storage: JobStorage,
) -> TestedApp {
    info!("Setting up server");

    let (listener, port, cache, mock_servers) = setup_test_env(&settings).await;

    let oidc_issuer_mock_server = identity_provider.then(LazyMockServer::new);
    if let Some(oidc_issuer_mock_server) = &oidc_issuer_mock_server {
        let oidc_issuer_mock_server_url = oidc_issuer_mock_server.uri();
        if let AuthenticationSettings::OpenIDConnect(oidc_settings) =
            &mut settings.application.security.authentication[0]
        {
            oidc_settings.oidc_issuer_url =
                IssuerUrl::new(oidc_issuer_mock_server_url.to_string()).unwrap();
            if let OIDCFlowSettings::AuthorizationCodePKCEFlow(ref mut flow_settings) =
                oidc_settings.oidc_flow_settings
            {
                flow_settings.introspection_url =
                    IntrospectionUrl::new(format!("{oidc_issuer_mock_server_url}/introspect"))
                        .unwrap();
                flow_settings.front_client_id = ClientId::new("12345".to_string());
            }
        }
    } else {
        settings.application.security.authentication = vec![];
    }
    if let Some((local_auth_settings, passkey)) = local_auth {
        settings
            .application
            .security
            .authentication
            .push(AuthenticationSettings::Local(local_auth_settings));
        if passkey {
            settings
                .application
                .security
                .authentication
                .push(AuthenticationSettings::Passkey);
        }
    }
    assert!(
        !settings.application.security.authentication.is_empty(),
        "The app has no way to sign in"
    );
    settings.application.security.email_domain_blacklist = blocked_domains
        .iter()
        .map(|domain| {
            (
                domain.clone(),
                "Registration is not allowed from this domain".to_string(),
            )
        })
        .collect();

    let pool: Arc<PgPool> = test_db.pool.clone();

    let stripe_mock_server = match billing {
        Billing::Disabled => None,
        Billing::WithStripe => Some(LazyMockServer::new()),
    };
    let billing_service = stripe_mock_server.as_ref().map(|stripe_mock_server| {
        let repository = Arc::new(Repository::new(pool.clone()));
        Arc::new(BillingService::new(
            repository.clone(),
            Arc::new(StripeApiClient::new_with_base_url(
                &SecretBox::new(Box::new(StripeApiKey("test-stripe-api-key".to_string()))),
                SecretBox::new(Box::new(StripeWebhookSecret(
                    TEST_STRIPE_WEBHOOK_SECRET.to_string(),
                ))),
                &stripe_mock_server.uri(),
            )),
            &FreePlanSettings::default(),
            StripePriceId("price_test".to_string()),
            Arc::new(RepositoryIntegrationCounter { repository }),
        ))
    });

    let (services, mailer_stub, redis_storage) = build_and_spawn_with_billing(
        listener,
        pool.clone(),
        settings.clone(),
        cache.clone(),
        &mock_servers,
        redis_storage,
        billing_service,
    )
    .await;

    let app_address = format!("http://127.0.0.1:{port}");
    let api_address = format!("{app_address}{}", settings.application.api_path);
    let front_base_url = settings.application.front_base_url.clone();
    let repository = Arc::new(Repository::new(pool.clone()));

    TestedApp {
        app_address,
        api_address,
        front_base_url,
        repository,
        user_service: services.user_service,
        task_service: services.task_service,
        notification_service: services.notification_service,
        integration_connection_service: services.integration_connection_service,
        third_party_item_service: services.third_party_item_service,
        slack_service: services.slack_service,
        oauth2_service: services.oauth2_service.clone(),
        audit_service: services.audit_service.clone(),
        github_mock_server: mock_servers.github,
        linear_mock_server: mock_servers.linear,
        google_calendar_mock_server: mock_servers.google_calendar,
        google_mail_mock_server: mock_servers.google_mail,
        google_drive_mock_server: mock_servers.google_drive,
        notion_mock_server: mock_servers.notion,
        slack_mock_server: mock_servers.slack,
        todoist_mock_server: mock_servers.todoist,
        ticktick_mock_server: mock_servers.ticktick,
        oidc_issuer_mock_server,
        stripe_mock_server,
        mailer_stub,
        redis_storage,
        cache,
        _test_db: test_db,
    }
}

#[fixture]
pub async fn tested_app_with_domain_blacklist(
    mut settings: Settings,
    #[from(tracing_setup)] _tracing_setup: (),
    #[future] db_connection: TestDb,
    #[future] redis_storage: JobStorage,
) -> TestedApp {
    info!("Setting up server with domain blacklist");

    let (listener, port, cache, mock_servers) = setup_test_env(&settings).await;

    let oidc_issuer_mock_server = LazyMockServer::new();
    let oidc_issuer_mock_server_url = &oidc_issuer_mock_server.uri();

    // Set up OIDC authentication settings pointing to mock server
    if let AuthenticationSettings::OpenIDConnect(oidc_settings) =
        &mut settings.application.security.authentication[0]
    {
        oidc_settings.oidc_issuer_url =
            IssuerUrl::new(oidc_issuer_mock_server_url.to_string()).unwrap();
        if let OIDCFlowSettings::AuthorizationCodePKCEFlow(ref mut flow_settings) =
            oidc_settings.oidc_flow_settings
        {
            flow_settings.introspection_url =
                IntrospectionUrl::new(format!("{oidc_issuer_mock_server_url}/introspect")).unwrap();
            flow_settings.front_client_id = ClientId::new("12345".to_string());
        }
    }
    // Also add local auth for local registration tests
    settings
        .application
        .security
        .authentication
        .push(AuthenticationSettings::Local(local_auth_settings()));
    settings
        .application
        .security
        .authentication
        .push(AuthenticationSettings::Passkey);
    settings.application.security.email_domain_blacklist.insert(
        "blocked.com".to_string(),
        "Registration is not allowed from this domain".to_string(),
    );

    let test_db = db_connection.await;
    let pool: Arc<PgPool> = test_db.pool.clone();
    let redis_storage = redis_storage.await;

    let (services, mailer_stub, redis_storage) = build_and_spawn(
        listener,
        pool.clone(),
        settings.clone(),
        cache.clone(),
        &mock_servers,
        redis_storage,
    )
    .await;

    let app_address = format!("http://127.0.0.1:{port}");
    let api_address = format!("{app_address}{}", settings.application.api_path);
    let front_base_url = settings.application.front_base_url.clone();
    let repository = Arc::new(Repository::new(pool.clone()));

    TestedApp {
        app_address,
        api_address,
        front_base_url,
        repository,
        user_service: services.user_service,
        task_service: services.task_service,
        notification_service: services.notification_service,
        integration_connection_service: services.integration_connection_service,
        third_party_item_service: services.third_party_item_service,
        slack_service: services.slack_service,
        oauth2_service: services.oauth2_service.clone(),
        audit_service: services.audit_service.clone(),
        github_mock_server: mock_servers.github,
        linear_mock_server: mock_servers.linear,
        google_calendar_mock_server: mock_servers.google_calendar,
        google_mail_mock_server: mock_servers.google_mail,
        google_drive_mock_server: mock_servers.google_drive,
        notion_mock_server: mock_servers.notion,
        slack_mock_server: mock_servers.slack,
        todoist_mock_server: mock_servers.todoist,
        ticktick_mock_server: mock_servers.ticktick,
        oidc_issuer_mock_server: Some(oidc_issuer_mock_server),
        stripe_mock_server: None,
        mailer_stub,
        redis_storage,
        cache,
        _test_db: test_db,
    }
}

/// Custom wiremock matcher: query parameter is absent
pub struct QueryParamAbsent(pub String);

impl wiremock::Match for QueryParamAbsent {
    fn matches(&self, request: &wiremock::Request) -> bool {
        !request
            .url
            .query_pairs()
            .any(|(name, _)| name == self.0.as_str())
    }
}

/// Custom wiremock matcher: query parameter exists (any value)
pub struct QueryParamPresent(pub String);

impl wiremock::Match for QueryParamPresent {
    fn matches(&self, request: &wiremock::Request) -> bool {
        request
            .url
            .query_pairs()
            .any(|(name, _)| name == self.0.as_str())
    }
}

/// Set the audit actor of a transaction begun by a test outside of any entry point (which
/// would set it, see `universal_inbox_api::universal_inbox::audit::actor_context`).
pub async fn set_audit_actor(transaction: &mut Transaction<'_, Postgres>, actor: &AuditActor) {
    sqlx::query("SELECT set_config('app.audit_actor', $1, true)")
        .bind(serde_json::to_string(actor).unwrap())
        .execute(&mut **transaction)
        .await
        .expect("Failed to set the audit actor");
}

pub async fn backdate_creation_audit_events(app: &TestedApp, created_at: DateTime<Utc>) {
    sqlx::query("UPDATE audit_event SET created_at = $1 WHERE action = 'Created'")
        .bind(created_at)
        .execute(&*app.repository.pool)
        .await
        .unwrap();
}

pub fn fixture_path(fixture_file_name: &str) -> String {
    format!(
        "{}/tests/api/fixtures/{fixture_file_name}",
        env::var("CARGO_MANIFEST_DIR").unwrap()
    )
}

pub fn load_json_fixture_file<T: for<'de> serde::de::Deserialize<'de>>(
    fixture_file_name: &str,
) -> T {
    let input_str = fs::read_to_string(fixture_path(fixture_file_name)).unwrap();
    serde_json::from_str::<T>(&input_str).unwrap()
}
