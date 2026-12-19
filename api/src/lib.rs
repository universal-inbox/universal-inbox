#![recursion_limit = "256"]

use std::{
    collections::HashMap,
    fmt::{Debug, Display},
    net::TcpListener,
    num::NonZeroUsize,
    str::FromStr,
    sync::{Arc, OnceLock, Weak},
    thread,
    time::Duration as StdDuration,
};

use crate::middlewares::jwt_auth::{
    AuthenticateMiddlewareFactory, AuthenticateMiddlewareSettings, JWTSessionKey,
};
use actix_cors::Cors;
use actix_http::StatusCode;
use actix_session::{
    SessionMiddleware,
    config::{CookieContentSecurity, PersistentSession},
    storage::CookieSessionStore,
};
use actix_web::{
    App, HttpResponse, HttpServer, Result as ActixResult,
    cookie::{
        Cookie, Key, SameSite,
        time::{Duration, OffsetDateTime},
    },
    dev::{Server, Service, ServiceResponse},
    http::{self, header},
    middleware::{self, ErrorHandlerResponse, ErrorHandlers},
    web,
};
use anyhow::{Context, anyhow};
use apalis::{
    layers::tracing::{
        DefaultMakeSpan, DefaultOnRequest, DefaultOnResponse, OnFailure, TraceLayer,
    },
    prelude::*,
};
use apalis_cron::{CronStream, Schedule};

use base64::{Engine, engine::general_purpose::STANDARD as BASE64_STANDARD};
use chrono::{TimeDelta, Utc};
use configuration::{AuthenticationSettings, CronSettings};
use csp::{CSP, Directive, Source, Sources};
use integrations::{api::APIService, google_calendar::GoogleCalendarService, slack::SlackService};
use jobs::{JobMakeSpan, JobStorage, metrics::run_queue_sampler};
use jsonwebtoken::{Algorithm, Validation};
use mailer::Mailer;
use regex::Regex;
use ring::digest;
use sqlx::PgPool;
use tokio::sync::RwLock;
use tracing::{Level, Span, error, event, info};
use tracing_actix_web::TracingLogger;
use utils::cache::Cache;
use utils::{login_throttle::LoginThrottle, session_revocation::SessionRevocation};
use webauthn_rs::prelude::*;

use crate::{
    configuration::Settings,
    integrations::{
        github::{GithubService, oauth::GithubOAuth2Provider},
        google_drive::GoogleDriveService,
        google_mail::GoogleMailService,
        google_oauth::GoogleOAuth2Provider,
        linear::{LinearService, oauth::LinearOAuth2Provider},
        notion::{NotionService, oauth::NotionOAuth2Provider},
        oauth2::provider::{OAuth2FlowService, OAuth2Provider},
        slack_oauth::SlackOAuth2Provider,
        ticktick::{TickTickService, oauth::TickTickOAuth2Provider},
        todoist::TodoistService,
        todoist_oauth::TodoistOAuth2Provider,
    },
    jobs::{
        cron::{
            handle_pause_integration_connections_cron_tick, handle_purge_audit_events_cron_tick,
            handle_refresh_oauth_tokens_cron_tick, handle_retry_oauth_grant_revocations_cron_tick,
            handle_vacuum_jobs_cron_tick,
        },
        handle_universal_inbox_job,
    },
    observability::AuthenticatedRootSpanBuilder,
    repository::Repository,
    universal_inbox::{
        UniversalInboxError,
        audit::service::AuditService,
        auth_token::service::AuthenticationTokenService,
        integration_connection::service::IntegrationConnectionService,
        notification::service::NotificationService,
        oauth2::service::OAuth2Service,
        realtime::{
            EventPublisher, build_event_publisher, hub::EventHub, subscriber::run_event_subscriber,
            sync_scheduler::run_connected_users_sync_scheduler, with_event_scope_if,
        },
        slack_bridge::service::SlackBridgeService,
        task::service::TaskService,
        third_party::service::ThirdPartyItemService,
        user::service::UserService,
    },
    utils::{
        crypto::install_data_keyring,
        jwt::{Claims, JWT_SESSION_KEY, JWTBase64EncodedSigningKeys, JWTSigningKeys},
    },
};

use secrecy::{ExposeSecret, SecretBox};

pub mod billing;
pub mod commands;
pub mod configuration;
pub mod integrations;
pub mod jobs;
pub mod mailer;
pub mod mcp;
pub mod middlewares;
pub mod observability;
pub mod repository;
pub mod routes;
pub mod universal_inbox;
pub mod utils;

#[expect(
    clippy::too_many_arguments,
    reason = "startup wiring: receives every shared service and setting it hands on"
)]
pub async fn run_server(
    listener: TcpListener,
    redis_storage: JobStorage,
    settings: Settings,
    cache: Cache,
    notification_service: Arc<RwLock<NotificationService>>,
    task_service: Arc<RwLock<TaskService>>,
    user_service: Arc<UserService>,
    integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
    auth_token_service: Arc<RwLock<AuthenticationTokenService>>,
    third_party_item_service: Arc<RwLock<ThirdPartyItemService>>,
    slack_bridge_service: Arc<SlackBridgeService>,
    oauth2_service: Arc<OAuth2Service>,
    audit_service: Arc<AuditService>,
    billing_service: Option<Arc<billing::service::BillingService>>,
) -> Result<Server, UniversalInboxError> {
    let api_path = settings.application.api_path.clone();
    let http_workers = settings.application.http_workers;
    let front_base_url = settings
        .application
        .front_base_url
        .as_str()
        .trim_end_matches('/')
        .to_string();
    let static_path = settings.application.static_path.clone();
    let static_dir = settings
        .application
        .static_dir
        .clone()
        .unwrap_or_else(|| ".".to_string());
    let listen_address = listener.local_addr().unwrap();
    // Trunk injects the WASM bootstrap as an inline <script type="module"> into the
    // served index.html. Since script-src no longer allows 'unsafe-inline', derive a
    // 'sha256-…' source for each inline script from the actual served file so the
    // bootstrap can run. Only relevant when this server mounts the SPA statics.
    let script_hashes = if static_path.is_some() {
        inline_script_hashes(&format!("{static_dir}/index.html"))
    } else {
        Vec::new()
    };
    let csp_header_value = build_csp_header(&settings, &script_hashes);
    let api_version = settings.application.version.clone();

    // Refuse to run with an empty signing key or with secrets committed to the
    // repository (outside dev/test).
    settings
        .check_committed_secrets()
        .map_err(|message| anyhow!(message))?;

    // Slack webhook signing secret: required when the Slack integration is enabled.
    // Without it, `POST /api/hooks/slack/events` would accept forged payloads and queue
    // jobs that later run with victims' OAuth credentials.
    if let Some(slack_settings) = settings.integrations.get("slack")
        && slack_settings.is_enabled
        && slack_settings
            .signing_secret
            .as_ref()
            .is_none_or(|s| s.expose_secret().0.is_empty())
    {
        return Err(anyhow!(
            "Slack integration is enabled but `integrations.slack.signing_secret` is empty. \
             Set UNIVERSAL_INBOX__INTEGRATIONS__SLACK__SIGNING_SECRET (from \
             https://api.slack.com/apps → Basic Information → Signing Secret) before booting."
        )
        .into());
    }
    let slack_signing_secret: Option<routes::webhook::SlackSigningSecret> = settings
        .integrations
        .get("slack")
        .and_then(|s| s.signing_secret.clone())
        // An empty secret is no secret: treat it as unset so the webhook
        // rejects every event instead of verifying against an empty HMAC key.
        .filter(|secret| !secret.expose_secret().0.is_empty());
    let slack_signing_secret_data = web::Data::new(slack_signing_secret);
    // The Notion verification token only exists once the webhook
    // subscription handshake is done, so it is not required at boot: without
    // it the webhook only answers the handshake.
    let notion_signing_secret_data = web::Data::new(routes::webhook::NotionSigningSecret(
        settings
            .integrations
            .get("notion")
            .and_then(|s| s.signing_secret.clone())
            .filter(|secret| !secret.expose_secret().0.is_empty()),
    ));

    // Setup HTTP session + JWT auth
    let session_secret_key = Key::from(settings.application.http_session.secret_key.as_bytes());
    let max_age_days = settings.application.http_session.max_age_days;
    // `__Host-` cookie name in deployed envs, port-scoped on localhost so
    // parallel instances don't share a session cookie. See
    // [`session_cookie_name`].
    let session_cookie_name =
        session_cookie_name(&settings.application.front_base_url, listen_address.port());
    let jwt_signing_keys =
        JWTSigningKeys::load_from_base64_encoded_keys(JWTBase64EncodedSigningKeys {
            secret_key: settings.application.http_session.jwt_secret_key.clone(),
            public_key: settings.application.http_session.jwt_public_key.clone(),
        })?;
    let auth_middleware_settings = {
        AuthenticateMiddlewareSettings {
            jwt_decoding_key: jwt_signing_keys.decoding_key,
            jwt_session_key: Some(JWTSessionKey(JWT_SESSION_KEY.to_string())),
            jwt_authorization_header_prefixes: Some(vec!["Bearer".to_string()]),
            // Stored API tokens are looked up on every bearer request so a
            // revoked or expired one stops authenticating.
            bearer_token_checker: Some(Arc::new(
                crate::universal_inbox::auth_token::service::StoredBearerTokenChecker(
                    auth_token_service.clone(),
                ),
            )),
            // Session cookies issued before a password change or reset stop
            // authenticating.
            session_token_checker: Some(Arc::new(
                crate::universal_inbox::user::service::UserSessionChecker(user_service.clone()),
            )),
            jwt_validator: {
                let mut validation = Validation::new(Algorithm::EdDSA);
                // Disable aud validation at the global JWT level because
                // OAuth2 tokens carry an `aud` claim that the MCP
                // RequireAuthenticated middleware validates against the
                // resource URL — enabling it here (with no expected
                // audience configured) would reject them before they
                // reach that middleware.  Session tokens omit `aud`.
                //
                // The non-MCP `/api` scope is wrapped with
                // `middlewares::audience_guard::RejectAudiencedTokens`,
                // which rejects any token that carries an `aud` claim — so
                // OAuth2 MCP tokens cannot be used on regular API routes.
                validation.validate_aud = false;
                validation
            },
        }
    };

    let storage_data = web::Data::new(redis_storage.clone());
    let mcp_session_store: Arc<dyn rmcp::transport::streamable_http_server::session::SessionStore> =
        Arc::new(mcp::RedisSessionStore::new(
            cache.connection_manager.clone(),
            settings.application.mcp_session_store.ttl_seconds,
        ));
    let mcp_session_owners = mcp::McpSessionOwnerStore::new(
        cache.connection_manager.clone(),
        settings.application.mcp_session_store.ttl_seconds,
    );
    let event_publisher = build_event_publisher(&settings.application.realtime, &cache);
    // One subscriber per API pod feeds the event streams opened on it
    let event_hub = EventHub::new();
    if settings.application.realtime.enabled {
        tokio::spawn(run_event_subscriber(
            settings.redis.clone(),
            settings.application.realtime.channel.clone(),
            event_hub.clone(),
        ));
        // The web application no longer schedules the syncs by polling the lists
        let sync_scheduling_interval_in_seconds = settings
            .application
            .realtime
            .sync_scheduling_interval_in_seconds;
        if sync_scheduling_interval_in_seconds > 0 {
            tokio::spawn(run_connected_users_sync_scheduler(
                event_hub.clone(),
                integration_connection_service.clone(),
                redis_storage.clone(),
                event_publisher.clone(),
                std::time::Duration::from_secs(sync_scheduling_interval_in_seconds),
            ));
        }
    }
    let realtime_events_path = format!(
        "{}{}",
        api_path.trim_end_matches('/'),
        routes::realtime::EVENTS_PATH
    );
    let cache_data = web::Data::new(cache);
    let mcp_extra_allowed_origins = settings
        .application
        .security
        .mcp_extra_allowed_origins
        .clone();
    let mcp_allowed_hosts = mcp::mcp_allowed_hosts(
        &settings.application.front_base_url,
        &settings.application.security.mcp_extra_allowed_hosts,
    );
    let settings_web_data = web::Data::new(settings);

    info!("Listening on {}", listen_address);

    // Per-user budgets for costly authenticated endpoints (syncs, bulk
    // patches, MCP tools), shared across workers so a user cannot reset a
    // budget by hopping between workers.
    let user_rate_limiters = utils::rate_limit::UserRateLimiters::new();
    // Build the MCP service and rate limiter once so they are shared across
    // all Actix-web worker threads (each worker clones these Arc-backed values).
    let mcp_http_service = mcp::build_http_service(
        notification_service.clone(),
        task_service.clone(),
        integration_connection_service.clone(),
        audit_service.clone(),
        redis_storage.clone(),
        user_rate_limiters.clone(),
        mcp_session_store,
        mcp_allowed_hosts,
        event_publisher.clone(),
    );
    let oauth2_rate_limiter = routes::oauth2::build_rate_limiter();
    let mcp_rate_limiter = mcp::build_rate_limiter();
    // Per-IP rate limiter for the unauthenticated `/ping` endpoint
    // Built once outside the `HttpServer::new`
    // closure so all worker threads share the same governor state and a
    // client can't bypass the limit by hopping between workers.
    let ping_rate_limiter = routes::health_check::build_rate_limiter();
    // Per-IP rate limiter for authentication-state-changing endpoints
    // (login, register, email/password-reset, passkey ceremonies).
    // Same Arc-sharing reasoning as `ping_rate_limiter`
    // so workers can't be hopped to reset the budget.
    let auth_rate_limiter = routes::user::build_auth_rate_limiter();

    // OAuth2 access tokens carry `aud` = MCP resource URL. Only the MCP scope
    // accepts them; every other API endpoint runs behind this guard to ensure
    // an MCP-audience token cannot be used as a general session token.
    let mcp_path_prefix = format!("{}mcp", api_path);
    let audience_guard_exempt_prefixes = vec![mcp_path_prefix];

    let server = HttpServer::new(move || {
        info!("Mounting API on {}", api_path);

        // Per-worker clones of the port-scoped session cookie name — used both
        // to name the session cookie and to clear the matching cookie on 401.
        let session_cookie_name = session_cookie_name.clone();
        let reset_cookie_name = session_cookie_name.clone();

        let auth_middleware_factory =
            AuthenticateMiddlewareFactory::<Claims>::new(auth_middleware_settings.clone());

        let mut api_scope = web::scope(api_path.trim_end_matches('/'))
            .wrap(
                middlewares::audience_guard::RejectAudiencedTokens::new()
                    .with_exempt_prefixes(audience_guard_exempt_prefixes.clone()),
            )
            .service(routes::auth::scope())
            .service(routes::integration_connection::scope())
            .service(routes::oauth::authorize_scope())
            .service(routes::oauth2::scope(oauth2_rate_limiter.clone()))
            .service(routes::notification::scope())
            .service(routes::task::scope())
            .service(routes::context::scope())
            .service(routes::attachment::scope())
            .service(routes::user::scope(auth_rate_limiter.clone()))
            .service(routes::webhook::scope())
            .service(routes::third_party::scope())
            .service(routes::slack_bridge::scope())
            .service(routes::audit_event::scope())
            .service(routes::realtime::scope())
            .service(mcp::scope(
                mcp_http_service.clone(),
                mcp_session_owners.clone(),
                mcp_rate_limiter.clone(),
                format!("{front_base_url}{api_path}mcp"),
                mcp_extra_allowed_origins.clone(),
            ))
            .app_data(web::Data::new(user_rate_limiters.clone()))
            .app_data(web::Data::new(event_hub.clone()))
            .app_data(web::Data::new(notification_service.clone()))
            .app_data(web::Data::new(task_service.clone()))
            .app_data(web::Data::new(user_service.clone()))
            .app_data(web::Data::new(auth_token_service.clone()))
            .app_data(web::Data::new(third_party_item_service.clone()))
            .app_data(web::Data::new(slack_bridge_service.clone()))
            .app_data(web::Data::new(oauth2_service.clone()))
            .app_data(web::Data::new(audit_service.clone()))
            .app_data(slack_signing_secret_data.clone())
            .app_data(notion_signing_secret_data.clone());

        // Billing endpoints only exist when `[billing]` is configured. On a
        // self-hosted instance without billing, /api/billing/* returns 404 —
        // the frontend treats that as "billing disabled" and hides plan UI.
        if let Some(billing) = billing_service.clone() {
            api_scope = api_scope
                .service(billing::routes::scope())
                .app_data(web::Data::new(billing));
        }

        let api_path_for_cors = api_path.clone();
        let mcp_extra_origins_for_cors = mcp_extra_allowed_origins.clone();
        // Single CORS layer with the wildcard-origin + credentials combo
        // removed:
        //
        // - `front_base_url` is the only origin granted credentialed CORS for
        //   cookie-authenticated routes. In production the front-end is
        //   same-origin and CORS does not apply; in development the dev
        //   server proxies API requests, so cross-origin XHR with cookies is
        //   not part of the normal flow.
        // - Configured `mcp_extra_allowed_origins` (e.g. the MCP inspector)
        //   are accepted only on the MCP, OAuth2 and `.well-known/oauth-`
        //   paths via the path-restricted `allowed_origin_fn` below. The
        //   previous implementation evaluated this allowlist *before* the
        //   path filter, granting configured origins credentialed CORS to
        //   every API endpoint — a configuration footgun.
        // - `supports_credentials()` is intentionally NOT called: MCP and
        //   OAuth2 endpoints are Bearer-only by design, and the path filter
        //   below only ever reflects bearer-auth origins. Browsers will not
        //   carry cookies on these cross-origin requests, which is exactly
        //   what we want.
        let cors = Cors::default()
            .allowed_origin(&front_base_url)
            .allowed_origin_fn(move |origin, req_head| {
                // Configured MCP/OAuth2 extra origins (e.g. the MCP inspector)
                // are honored ONLY on MCP, OAuth2 and the OAuth2 well-known
                // discovery paths. They no longer leak credentialed CORS to
                // the rest of the API surface.
                let origin_str = origin.to_str().unwrap_or("");
                if !mcp_extra_origins_for_cors.iter().any(|o| o == origin_str) {
                    return false;
                }
                let path = req_head.uri.path();
                let api_root = api_path_for_cors.trim_end_matches('/');
                path.starts_with(&format!("{api_root}/mcp"))
                    || path.starts_with(&format!("{api_root}/oauth2"))
                    || path.starts_with("/.well-known/oauth-")
            })
            .allowed_methods(vec!["GET", "POST", "PATCH", "DELETE", "PUT"])
            .allowed_headers(vec![
                http::header::AUTHORIZATION,
                http::header::COOKIE,
                http::header::CONTENT_TYPE,
                http::header::ACCEPT,
                http::header::HeaderName::from_static("mcp-session-id"),
                http::header::HeaderName::from_static("mcp-protocol-version"),
                http::header::HeaderName::from_static(middlewares::audit_actor::CLIENT_HEADER),
            ])
            .expose_headers(vec![
                http::header::HeaderName::from_static("x-app-version"),
                http::header::HeaderName::from_static("mcp-session-id"),
            ])
            .max_age(3600);

        let csp_header_value = csp_header_value.clone();
        let api_version = api_version.clone();
        let api_path_prefix = api_path.clone();
        let mut app = App::new()
            .wrap_fn(move |req, srv| {
                let fut = srv.call(req);
                async move {
                    let res = fut.await?;
                    info!(
                        target: observability::ACCESS_LOG_TARGET,
                        "{} {} {}",
                        res.request().method(),
                        observability::redact_path(res.request().uri().path()),
                        res.status()
                    );
                    Ok(res)
                }
            })
            // Declared before the auth middleware so that it runs after it
            // (`wrap` is LIFO) and sees the authenticated user.
            .wrap(middleware::from_fn(
                middlewares::audit_actor::audit_actor_middleware,
            ))
            // Publish the realtime events recorded by the request once it is handled, ie. after
            // its transactions are committed
            .wrap_fn({
                let event_publisher = event_publisher.clone();
                move |req, srv| {
                    // An error response rolled back its changes
                    with_event_scope_if(event_publisher.clone(), srv.call(req), |response| {
                        response.as_ref().is_ok_and(|response| {
                            !response.status().is_client_error()
                                && !response.status().is_server_error()
                        })
                    })
                }
            })
            .wrap(middlewares::user_activity::RecordUserActivity::new(
                user_service.clone(),
            ))
            .wrap(TracingLogger::<AuthenticatedRootSpanBuilder>::new())
            // Declared after the `TracingLogger` so that it runs before it
            .wrap_fn({
                let realtime_events_path = realtime_events_path.clone();
                move |req, srv| {
                    if req.path() == realtime_events_path {
                        actix_web::HttpMessage::extensions_mut(&req)
                            .insert(observability::UntracedRequest);
                    }
                    srv.call(req)
                }
            })
            .wrap(auth_middleware_factory.clone())
            .wrap(
                SessionMiddleware::builder(
                    CookieSessionStore::default(),
                    session_secret_key.clone(),
                )
                .session_lifecycle(
                    PersistentSession::default().session_ttl(Duration::days(max_age_days)),
                )
                .cookie_name(session_cookie_name)
                // Set explicitly rather than relying on actix-session defaults:
                // the `__Host-` prefix requires Secure, Path=/ and no Domain.
                .cookie_secure(true)
                .cookie_http_only(true)
                .cookie_path("/".to_string())
                .cookie_domain(None)
                .cookie_same_site(SameSite::Lax)
                .cookie_content_security(CookieContentSecurity::Signed)
                .build(),
            )
            .wrap(middleware::Compress::default())
            .wrap(cors)
            // Cookies are reset when returning an 401 because it can be due to an invalid JWT token
            .wrap(
                ErrorHandlers::new().handler(StatusCode::UNAUTHORIZED, move |res| {
                    reset_cookies(res, &reset_cookie_name)
                }),
            )
            .wrap_fn(move |req, srv| {
                let csp_header_value = csp_header_value.clone();
                let api_version = api_version.clone();
                let is_api_request = req.path().starts_with(api_path_prefix.as_str());
                let fut = srv.call(req);
                async move {
                    let mut res = fut.await?;
                    let is_html = res
                        .headers()
                        .get(header::CONTENT_TYPE)
                        .map(|value| {
                            value
                                .to_str()
                                .map(|s| s.starts_with("text/html"))
                                .unwrap_or_default()
                        })
                        .unwrap_or_default();
                    if is_html {
                        res.headers_mut().insert(
                            header::CONTENT_SECURITY_POLICY,
                            header::HeaderValue::from_str(&csp_header_value).unwrap(),
                        );
                    }
                    // Clickjacking defense:
                    // `X-Frame-Options: DENY` is injected on every response —
                    // not just `text/html` ones — so that any response a
                    // misconfigured proxy or CDN might serve as HTML is still
                    // un-embeddable in third-party iframes.
                    res.headers_mut().insert(
                        header::HeaderName::from_static("x-frame-options"),
                        header::HeaderValue::from_static("DENY"),
                    );
                    // HSTS: force HTTPS-only for this host and all subdomains.
                    // Emitted on every response (browsers ignore it over
                    // plaintext, honor it over HTTPS). The `preload` directive
                    // makes the host eligible for the browser HSTS preload list.
                    res.headers_mut().insert(
                        header::STRICT_TRANSPORT_SECURITY,
                        header::HeaderValue::from_static(
                            "max-age=63072000; includeSubDomains; preload",
                        ),
                    );
                    // Stop browsers from MIME-sniffing a response into a
                    // different (e.g. executable) content type.
                    res.headers_mut().insert(
                        header::X_CONTENT_TYPE_OPTIONS,
                        header::HeaderValue::from_static("nosniff"),
                    );
                    // Send only the origin on cross-origin requests and no
                    // referrer at all on HTTPS -> HTTP downgrades, so that
                    // in-app URLs never leak to third parties.
                    res.headers_mut().insert(
                        header::REFERRER_POLICY,
                        header::HeaderValue::from_static("strict-origin-when-cross-origin"),
                    );
                    if is_api_request {
                        // API responses carry user data: keep them out of any
                        // browser or intermediary cache, unless the handler
                        // explicitly chose a caching policy.
                        if !res.headers().contains_key(header::CACHE_CONTROL) {
                            res.headers_mut().insert(
                                header::CACHE_CONTROL,
                                header::HeaderValue::from_static("no-store"),
                            );
                        }
                        // Never render an API response inline if a browser
                        // navigates to it directly. Redirects (OAuth flows)
                        // are left untouched so that browsers follow them. A
                        // disposition set by the handler (e.g. a download
                        // filename) is kept.
                        if !is_html
                            && !res.status().is_redirection()
                            && !res.headers().contains_key(header::CONTENT_DISPOSITION)
                        {
                            res.headers_mut().insert(
                                header::CONTENT_DISPOSITION,
                                header::HeaderValue::from_static("attachment"),
                            );
                        }
                    }
                    if let Some(ref version) = api_version {
                        res.headers_mut().insert(
                            header::HeaderName::from_static("x-app-version"),
                            header::HeaderValue::from_str(version).unwrap(),
                        );
                    }
                    Ok(res)
                }
            })
            .route("/ping", web::get().to(routes::health_check::ping))
            .route(
                "/api/front_config",
                web::get().to(routes::config::front_config),
            )
            .route(
                "/api/oauth/callback",
                web::get().to(routes::oauth::oauth_callback),
            )
            .route(
                "/.well-known/oauth-protected-resource",
                web::get().to(routes::well_known::protected_resource_metadata),
            )
            .route(
                &format!("/.well-known/oauth-protected-resource{}mcp", api_path),
                web::get().to(routes::well_known::protected_resource_metadata),
            )
            .route(
                "/.well-known/oauth-authorization-server",
                web::get().to(routes::well_known::authorization_server_metadata),
            )
            .service(api_scope)
            .app_data(web::Data::new(notification_service.clone()))
            .app_data(web::Data::new(task_service.clone()))
            .app_data(settings_web_data.clone())
            .app_data(storage_data.clone())
            .app_data(cache_data.clone())
            .app_data(web::Data::new(integration_connection_service.clone()))
            .app_data(web::Data::new(ping_rate_limiter.clone()));

        if let Some(path) = &static_path {
            info!(
                "Mounting static files on {}",
                if path.is_empty() { "/" } else { path }
            );
            // actix-files rejects any path segment starting with '.' or '*', ending
            // with ':', '<' or '>', or containing an encoded '/' (`%2F`, which the
            // router keeps encoded), with a 400 (e.g. "segment started with
            // invalid character: ('.')"). Scanners probing `/.env`, `/.git/...`,
            // `/..%2f.env` trigger these constantly. Answer them with a plain 404
            // before they reach the SPA service.
            app = app.route(
                &format!(r"{path}/{{invalid_path:(.*/)?([.*]|[^/]*[:<>](/|$)).*|.*%2[fF].*}}"),
                web::route().to(|| async { HttpResponse::NotFound().finish() }),
            );
            app = app.service(routes::static_files::spa_service(path, &static_dir));
        }
        app
    })
    .keep_alive(http::KeepAlive::Timeout(
        Duration::seconds(60).try_into().unwrap(),
    ))
    .shutdown_timeout(10);
    let server = match http_workers {
        Some(workers) => server.workers(workers),
        None => server,
    }
    .listen(listener)
    .context(format!("Failed to listen on {listen_address}"))?;

    Ok(server.run())
}

/// Minimal HTTP server exposing only the `GET /ping` health-check endpoint.
///
/// Started alongside the apalis worker `Monitor` (see the `StartWorkers` command)
/// so a worker process can be probed for liveness/readiness the same way as the API.
/// Reuses the API's `routes::health_check::ping` handler (Redis + Postgres checks).
pub async fn run_ping_server(
    listener: TcpListener,
    cache: Cache,
    integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
) -> Result<Server, UniversalInboxError> {
    let cache_data = web::Data::new(cache);
    let integration_connection_service_data = web::Data::new(integration_connection_service);
    // Built once outside the `HttpServer::new` closure so all Actix worker threads
    // share the same governor state (same reasoning as the API's `/ping`).
    let ping_rate_limiter = routes::health_check::build_rate_limiter();

    // Not wrapped in `TracingLogger`: health checks are not traced (see
    // `observability::AuthenticatedRootSpanBuilder` for the API's `/ping`).
    let server = HttpServer::new(move || {
        App::new()
            .route("/ping", web::get().to(routes::health_check::ping))
            .app_data(cache_data.clone())
            .app_data(integration_connection_service_data.clone())
            .app_data(web::Data::new(ping_rate_limiter.clone()))
    })
    .shutdown_timeout(10)
    .listen(listener)
    .context("Failed to listen on worker health-check port")?;

    Ok(server.run())
}

/// Tracing layer of the job worker. Each job runs in a new trace whose root is
/// a `process` consumer span linked to the span that enqueued the job.
fn job_trace_layer(
    redis_storage: &JobStorage,
) -> TraceLayer<JobMakeSpan, DefaultOnRequest, DefaultOnResponse, WorkerOnFailure> {
    TraceLayer::new()
        .make_span_with(JobMakeSpan::new(redis_storage))
        .on_request(DefaultOnRequest::default().level(Level::INFO))
        .on_response(DefaultOnResponse::default().level(Level::INFO))
        .on_failure(WorkerOnFailure {})
}

/// Tracing layer of the cron workers. The `task` span is raised from apalis'
/// default DEBUG to INFO so it is exported under the default
/// `otel_trace_directive` ("info"): it is the tick's root span, and the parent
/// of the `send` span of the job the tick enqueues.
fn cron_trace_layer()
-> TraceLayer<DefaultMakeSpan, DefaultOnRequest, DefaultOnResponse, WorkerOnFailure> {
    TraceLayer::new()
        .make_span_with(DefaultMakeSpan::default().level(Level::INFO))
        .on_request(DefaultOnRequest::default().level(Level::INFO))
        .on_response(DefaultOnResponse::default().level(Level::INFO))
        .on_failure(WorkerOnFailure {})
}

#[derive(Clone, Debug)]
struct WorkerOnFailure {}

impl<E: Display + Debug> OnFailure<E> for WorkerOnFailure {
    fn on_failure(&mut self, error: &E, latency: StdDuration, span: &Span) {
        event!(
            parent: span,
            Level::ERROR,
            done_in = format!("{} ms", latency.as_millis()),
            "{:?}", error
        );
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "startup wiring: receives every shared service and setting it hands on"
)]
pub async fn run_worker(
    workers_count: Option<usize>,
    redis_storage: JobStorage,
    cron_settings: CronSettings,
    cache: Cache,
    event_publisher: Arc<dyn EventPublisher>,
    notification_service: Arc<RwLock<NotificationService>>,
    task_service: Arc<RwLock<TaskService>>,
    integration_connection_service: Arc<RwLock<IntegrationConnectionService>>,
    third_party_item_service: Arc<RwLock<ThirdPartyItemService>>,
    slack_service: Arc<SlackService>,
    audit_service: Arc<AuditService>,
) -> Monitor {
    let count = workers_count.unwrap_or_else(|| {
        thread::available_parallelism()
            .unwrap_or(NonZeroUsize::new(1).unwrap())
            .get()
    });
    info!("Starting {count} asynchronous Workers");
    tokio::spawn(run_queue_sampler(redis_storage.clone()));
    let mut monitor = Monitor::new().register(
        WorkerBuilder::new("universal-inbox-worker")
            .layer(job_trace_layer(&redis_storage))
            .concurrency(count)
            .data(notification_service)
            .data(task_service)
            .data(integration_connection_service)
            .data(third_party_item_service)
            .data(slack_service)
            .data(audit_service)
            .data(event_publisher)
            .backend(redis_storage.clone())
            .build_fn(handle_universal_inbox_job),
    );

    let refresh_oauth_tokens_settings = cron_settings.refresh_oauth_tokens;
    if refresh_oauth_tokens_settings.is_enabled {
        let schedule = Schedule::from_str(&refresh_oauth_tokens_settings.schedule)
            .expect("Invalid cron schedule for the refresh-oauth-tokens job");
        info!(
            "Registering refresh-oauth-tokens cron worker with schedule `{}`",
            refresh_oauth_tokens_settings.schedule
        );
        monitor = monitor.register(
            WorkerBuilder::new("universal-inbox-cron-refresh-oauth-tokens")
                .layer(cron_trace_layer())
                .data(redis_storage.clone())
                .data(cache.clone())
                .data(refresh_oauth_tokens_settings)
                .backend(CronStream::new_with_timezone(schedule, Utc))
                .build_fn(handle_refresh_oauth_tokens_cron_tick),
        );
    }

    let retry_oauth_grant_revocations_settings = cron_settings.retry_oauth_grant_revocations;
    if retry_oauth_grant_revocations_settings.is_enabled {
        let schedule = Schedule::from_str(&retry_oauth_grant_revocations_settings.schedule)
            .expect("Invalid cron schedule for the retry-oauth-grant-revocations job");
        info!(
            "Registering retry-oauth-grant-revocations cron worker with schedule `{}`",
            retry_oauth_grant_revocations_settings.schedule
        );
        monitor = monitor.register(
            WorkerBuilder::new("universal-inbox-cron-retry-oauth-grant-revocations")
                .layer(cron_trace_layer())
                .data(redis_storage.clone())
                .data(cache.clone())
                .data(retry_oauth_grant_revocations_settings)
                .backend(CronStream::new_with_timezone(schedule, Utc))
                .build_fn(handle_retry_oauth_grant_revocations_cron_tick),
        );
    }

    let vacuum_jobs_settings = cron_settings.vacuum_jobs;
    if vacuum_jobs_settings.is_enabled {
        let schedule = Schedule::from_str(&vacuum_jobs_settings.schedule)
            .expect("Invalid cron schedule for the vacuum-jobs job");
        info!(
            "Registering vacuum-jobs cron worker with schedule `{}`",
            vacuum_jobs_settings.schedule
        );
        monitor = monitor.register(
            WorkerBuilder::new("universal-inbox-cron-vacuum-jobs")
                .layer(cron_trace_layer())
                .data(redis_storage.clone())
                .data(cache.clone())
                .data(vacuum_jobs_settings)
                .backend(CronStream::new_with_timezone(schedule, Utc))
                .build_fn(handle_vacuum_jobs_cron_tick),
        );
    }

    let pause_integration_connections_settings = cron_settings.pause_integration_connections;
    if pause_integration_connections_settings.is_enabled {
        let schedule = Schedule::from_str(&pause_integration_connections_settings.schedule)
            .expect("Invalid cron schedule for the pause-integration-connections job");
        info!(
            "Registering pause-integration-connections cron worker with schedule `{}`",
            pause_integration_connections_settings.schedule
        );
        monitor = monitor.register(
            WorkerBuilder::new("universal-inbox-cron-pause-integration-connections")
                .layer(cron_trace_layer())
                .data(redis_storage.clone())
                .data(cache.clone())
                .data(pause_integration_connections_settings)
                .backend(CronStream::new_with_timezone(schedule, Utc))
                .build_fn(handle_pause_integration_connections_cron_tick),
        );
    }

    let purge_audit_events_settings = cron_settings.purge_audit_events;
    if purge_audit_events_settings.is_enabled {
        let schedule = Schedule::from_str(&purge_audit_events_settings.schedule)
            .expect("Invalid cron schedule for the purge-audit-events job");
        info!(
            "Registering purge-audit-events cron worker with schedule `{}`",
            purge_audit_events_settings.schedule
        );
        monitor = monitor.register(
            WorkerBuilder::new("universal-inbox-cron-purge-audit-events")
                .layer(cron_trace_layer())
                .data(redis_storage.clone())
                .data(cache)
                .data(purge_audit_events_settings)
                .backend(CronStream::new_with_timezone(schedule, Utc))
                .build_fn(handle_purge_audit_events_cron_tick),
        );
    }

    monitor.on_event(|e| {
        let worker_id = e.id();
        match e.inner() {
            Event::Start => {
                info!("Worker [{worker_id}] started");
            }
            Event::Error(e) => {
                error!("Worker [{worker_id}] encountered an error: {e}");
            }

            Event::Exit => {
                info!("Worker [{worker_id}] exited");
            }
            _ => {}
        }
    })
}

#[derive(Debug, Clone, Copy)]
pub enum ExecutionContext {
    Http,
    Worker,
}

/// Apply the optional `oauth_revocation_url` setting of an integration to its
/// OAuth2 provider (tests point it at a mock server; production uses the
/// provider's default endpoint).
fn with_revocation_url_override<P>(
    provider: P,
    integration_settings: &configuration::IntegrationSettings,
    with_revocation_url: fn(P, url::Url) -> P,
) -> P {
    match &integration_settings.oauth_revocation_url {
        Some(revocation_url) => with_revocation_url(provider, revocation_url.clone()),
        None => provider,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "builds every service from the shared repository, clients and settings"
)]
pub async fn build_services(
    pool: Arc<PgPool>,
    settings: &Settings,
    cache: Cache,
    github_address: Option<String>,
    linear_graphql_url: Option<String>,
    google_mail_base_url: Option<String>,
    google_drive_base_url: Option<String>,
    google_calendar_base_url: Option<String>,
    slack_base_url: Option<String>,
    todoist_address: Option<String>,
    ticktick_address: Option<String>,
    notion_base_url: Option<String>,
    mailer: Arc<RwLock<dyn Mailer + Send + Sync>>,
    webauthn: Arc<Webauthn>,
    execution_context: ExecutionContext,
) -> (
    Arc<RwLock<NotificationService>>,
    Arc<RwLock<TaskService>>,
    Arc<UserService>,
    Arc<RwLock<IntegrationConnectionService>>,
    Arc<RwLock<AuthenticationTokenService>>,
    Arc<RwLock<ThirdPartyItemService>>,
    Arc<SlackService>,
    Arc<SlackBridgeService>,
    Arc<OAuth2Service>,
    Arc<AuditService>,
    Option<Arc<billing::service::BillingService>>,
) {
    // Installed before any repository use: rows are decrypted while they are decoded
    let data_keyring = install_data_keyring(Arc::new(
        settings
            .data_keyring()
            .expect("Invalid data encryption configuration"),
    ));
    let repository = Arc::new(
        Repository::new(pool.clone())
            .with_audit_strict(settings.application.audit_log.strict_actor),
    );
    let audit_service = Arc::new(AuditService::new(
        repository.clone(),
        settings.application.audit_log.retention_days,
    ));

    let auth_token_service = Arc::new(RwLock::new(AuthenticationTokenService::new(
        repository.clone(),
        settings.application.http_session.clone(),
        TimeDelta::seconds(
            settings
                .application
                .security
                .reauthentication_window_in_seconds
                .into(),
        ),
    )));

    // Per-account login throttle (Redis-backed), built once and shared by the
    // UserService. `None` when local password auth is unconfigured (nothing to
    // throttle). See utils::login_throttle.
    //
    // Session revocation (logout, password change / reset) shares the same
    // Redis connection. Session checks fail closed, so the API refuses to start
    // without Redis rather than run with revocation disabled. See
    // utils::session_revocation.
    let session_revocation = SessionRevocation::new(
        cache.connection_manager.clone(),
        (settings
            .application
            .http_session
            .jwt_token_expiration_in_days
            .max(0) as u64)
            * 24
            * 3600,
    );
    let login_throttle = settings
        .application
        .security
        .authentication
        .iter()
        .find_map(|auth| match auth {
            AuthenticationSettings::Local(local) => Some(local.clone()),
            _ => None,
        })
        .map(|local| LoginThrottle::new(cache.connection_manager, local));

    // Build the map of internal OAuth2 providers
    use ::universal_inbox::integration_connection::provider::IntegrationProviderKind;
    let mut oauth2_providers: HashMap<IntegrationProviderKind, Arc<dyn OAuth2Provider>> =
        HashMap::new();
    if let Some(linear_settings) = settings.integrations.get("linear") {
        oauth2_providers.insert(
            IntegrationProviderKind::Linear,
            Arc::new(with_revocation_url_override(
                LinearOAuth2Provider::new(
                    linear_settings.oauth_client_id.clone(),
                    SecretBox::new(Box::new(linear_settings.oauth_client_secret.clone())),
                    linear_settings.required_oauth_scopes.clone(),
                ),
                linear_settings,
                LinearOAuth2Provider::with_revocation_url,
            )),
        );
    }
    if let Some(github_settings) = settings.integrations.get("github") {
        oauth2_providers.insert(
            IntegrationProviderKind::Github,
            Arc::new(with_revocation_url_override(
                GithubOAuth2Provider::new(
                    github_settings.oauth_client_id.clone(),
                    SecretBox::new(Box::new(github_settings.oauth_client_secret.clone())),
                    github_settings.required_oauth_scopes.clone(),
                ),
                github_settings,
                GithubOAuth2Provider::with_revocation_url,
            )),
        );
    }
    if let Some(slack_settings) = settings.integrations.get("slack") {
        let mut provider = with_revocation_url_override(
            SlackOAuth2Provider::new(
                slack_settings.oauth_client_id.clone(),
                SecretBox::new(Box::new(slack_settings.oauth_client_secret.clone())),
                slack_settings.required_oauth_scopes.clone(),
            ),
            slack_settings,
            SlackOAuth2Provider::with_revocation_url,
        );
        if let Some(token_url) = &slack_settings.oauth_token_url {
            provider = provider.with_token_url(token_url.clone());
        }
        oauth2_providers.insert(IntegrationProviderKind::Slack, Arc::new(provider));
    }
    if let Some(todoist_settings) = settings.integrations.get("todoist") {
        oauth2_providers.insert(
            IntegrationProviderKind::Todoist,
            Arc::new(with_revocation_url_override(
                TodoistOAuth2Provider::new(
                    todoist_settings.oauth_client_id.clone(),
                    SecretBox::new(Box::new(todoist_settings.oauth_client_secret.clone())),
                    todoist_settings.required_oauth_scopes.clone(),
                ),
                todoist_settings,
                TodoistOAuth2Provider::with_revocation_url,
            )),
        );
    }
    for (settings_key, provider_kind, api_base_url) in [
        (
            "google_mail",
            IntegrationProviderKind::GoogleMail,
            &google_mail_base_url,
        ),
        (
            "google_calendar",
            IntegrationProviderKind::GoogleCalendar,
            &google_calendar_base_url,
        ),
        (
            "google_drive",
            IntegrationProviderKind::GoogleDrive,
            &google_drive_base_url,
        ),
    ] {
        if let Some(google_settings) = settings.integrations.get(settings_key) {
            let mut provider = with_revocation_url_override(
                GoogleOAuth2Provider::new(
                    provider_kind,
                    google_settings.oauth_client_id.clone(),
                    SecretBox::new(Box::new(google_settings.oauth_client_secret.clone())),
                    google_settings.required_oauth_scopes.clone(),
                ),
                google_settings,
                GoogleOAuth2Provider::with_revocation_url,
            );
            if let Some(token_url) = &google_settings.oauth_token_url {
                provider = provider.with_token_url(token_url.clone());
            }
            if let Some(api_base_url) = api_base_url {
                provider = provider
                    .with_api_base_url(api_base_url)
                    .expect("Invalid Google API base URL");
            }
            oauth2_providers.insert(provider_kind, Arc::new(provider));
        }
    }
    if let Some(ticktick_settings) = settings.integrations.get("ticktick") {
        oauth2_providers.insert(
            IntegrationProviderKind::TickTick,
            Arc::new(with_revocation_url_override(
                TickTickOAuth2Provider::new(
                    ticktick_settings.oauth_client_id.clone(),
                    SecretBox::new(Box::new(ticktick_settings.oauth_client_secret.clone())),
                    ticktick_settings.required_oauth_scopes.clone(),
                ),
                ticktick_settings,
                TickTickOAuth2Provider::with_revocation_url,
            )),
        );
    }

    if let Some(notion_settings) = settings.integrations.get("notion") {
        let mut provider = with_revocation_url_override(
            NotionOAuth2Provider::new(
                notion_settings.oauth_client_id.clone(),
                SecretBox::new(Box::new(notion_settings.oauth_client_secret.clone())),
                notion_settings.required_oauth_scopes.clone(),
            ),
            notion_settings,
            NotionOAuth2Provider::with_revocation_url,
        );
        if let Some(token_url) = &notion_settings.oauth_token_url {
            provider = provider.with_token_url(token_url.clone());
        }
        oauth2_providers.insert(IntegrationProviderKind::Notion, Arc::new(provider));
    }

    let redirect_uri = settings
        .application
        .get_oauth_redirect_url()
        .expect("Failed to compute OAuth redirect URL");
    let oauth2_flow_service =
        OAuth2FlowService::new(redirect_uri).expect("Failed to create OAuth2FlowService");

    // Optional billing service: wired up only when `[billing]` is configured.
    // Built BEFORE the services that consult it so it can be passed into their
    // constructors — "billing is wired" is then a type-enforced invariant
    // (every construction site must pass it, even as `None`), not a post-hoc
    // `Arc<RwLock>` mutation a future call site could silently forget.
    let billing_service = settings
        .application
        .billing
        .as_ref()
        .map(|billing_settings| {
            let stripe_client: Arc<dyn crate::billing::stripe::StripeClient> =
                Arc::new(crate::billing::stripe::client::StripeApiClient::new(
                    &billing_settings.stripe_secret_key,
                    SecretBox::new(Box::new(crate::configuration::StripeWebhookSecret(
                        billing_settings
                            .stripe_webhook_signing_secret
                            .expose_secret()
                            .0
                            .clone(),
                    ))),
                ));
            let integration_counter =
                Arc::new(crate::billing::service::RepositoryIntegrationCounter {
                    repository: repository.clone(),
                });
            Arc::new(crate::billing::service::BillingService::new(
                repository.clone(),
                stripe_client,
                &billing_settings.free_plan,
                billing_settings.stripe_price_id.clone(),
                integration_counter,
            ))
        });

    let integration_connection_service = Arc::new(RwLock::new(IntegrationConnectionService::new(
        repository.clone(),
        settings.required_oauth_scopes(),
        oauth2_providers,
        oauth2_flow_service,
        data_keyring,
        settings
            .application
            .min_sync_notifications_interval_in_minutes,
        settings.application.min_sync_tasks_interval_in_minutes,
        settings.application.sync_backoff_base_delay_in_seconds,
        settings.application.sync_backoff_max_delay_in_seconds,
        settings.application.sync_failure_window_in_hours,
        billing_service.clone(),
        mailer.clone(),
        settings.application.front_base_url.clone(),
    )));

    // Built after the integration connection service: account deletion
    // revokes the user's provider grants through it.
    let user_service = Arc::new(UserService::new(
        repository.clone(),
        settings.application.clone(),
        mailer.clone(),
        webauthn.clone(),
        login_throttle,
        session_revocation,
        integration_connection_service.clone(),
    ));

    let todoist_service = Arc::new(
        TodoistService::new(
            todoist_address,
            repository.clone(),
            integration_connection_service.clone(),
            settings.get_integration_max_retry_duration(execution_context, "todoist"),
        )
        .expect("Failed to create new TodoistService"),
    );
    let ticktick_service = Arc::new(
        TickTickService::new(
            ticktick_address,
            repository.clone(),
            integration_connection_service.clone(),
            settings.get_integration_max_retry_duration(execution_context, "ticktick"),
        )
        .expect("Failed to create new TickTickService"),
    );
    // tag: New notification integration
    let github_settings = settings
        .integrations
        .get("github")
        .expect("Missing Github settings");
    let github_service = Arc::new(
        GithubService::new(
            github_address,
            github_settings.page_size.unwrap_or(100),
            integration_connection_service.clone(),
            settings.get_integration_max_retry_duration(execution_context, "github"),
        )
        .expect("Failed to create new GithubService"),
    );
    let linear_service = Arc::new(
        LinearService::new(
            linear_graphql_url,
            integration_connection_service.clone(),
            settings.get_integration_max_retry_duration(execution_context, "linear"),
        )
        .expect("Failed to create new LinearService"),
    );

    let google_calendar_service = Arc::new(
        GoogleCalendarService::new(
            google_calendar_base_url,
            Arc::downgrade(&integration_connection_service),
            settings.get_integration_max_retry_duration(execution_context, "google_calendar"),
        )
        .expect("Failed to create new GoogleCalendarService"),
    );

    let google_mail_settings = settings
        .integrations
        .get("google_mail")
        .expect("Missing Google Mail settings");
    let google_mail_service = Arc::new(RwLock::new(
        GoogleMailService::new(
            google_mail_base_url,
            google_mail_settings.page_size.unwrap_or(100),
            Arc::downgrade(&integration_connection_service),
            Weak::new(),
            google_calendar_service.clone(),
            settings.get_integration_max_retry_duration(execution_context, "google_mail"),
        )
        .expect("Failed to create new GoogleMailService"),
    ));

    let google_drive_settings = settings
        .integrations
        .get("google_drive")
        .expect("Missing Google Drive settings");
    let google_drive_service = Arc::new(RwLock::new(
        GoogleDriveService::new(
            google_drive_base_url,
            google_drive_settings.page_size.unwrap_or(100),
            Arc::downgrade(&integration_connection_service),
            Weak::new(), // notification_service - will be set later
            settings.get_integration_max_retry_duration(execution_context, "google_drive"),
        )
        .expect("Failed to create new GoogleDriveService"),
    ));

    let notion_service = Arc::new(
        NotionService::new(
            notion_base_url,
            repository.clone(),
            integration_connection_service.clone(),
            settings.get_integration_max_retry_duration(execution_context, "notion"),
        )
        .expect("Failed to create new NotionService"),
    );

    let slack_bridge_service = Arc::new(SlackBridgeService::new(repository.clone()));
    let slack_service = Arc::new(SlackService::new(
        slack_base_url,
        repository.clone(),
        integration_connection_service.clone(),
        slack_bridge_service.clone(),
    ));
    let api_service = Arc::new(APIService::new());

    let third_party_item_service = Arc::new(RwLock::new(ThirdPartyItemService::new(
        repository.clone(),
        Weak::new(),
        Weak::new(),
        integration_connection_service.clone(),
        todoist_service.clone(),
        ticktick_service.clone(),
        slack_service.clone(),
        linear_service.clone(),
        api_service.clone(),
    )));

    // tag: New notification integration
    let notification_service = Arc::new(RwLock::new(NotificationService::new(
        repository.clone(),
        github_service.clone(),
        linear_service.clone(),
        google_calendar_service.clone(),
        google_drive_service.clone(),
        google_mail_service.clone(),
        slack_service.clone(),
        notion_service.clone(),
        Weak::new(),
        integration_connection_service.clone(),
        Arc::downgrade(&third_party_item_service),
        user_service.clone(),
        settings
            .application
            .min_sync_notifications_interval_in_minutes,
        billing_service.clone(),
    )));

    google_mail_service
        .write()
        .await
        .set_notification_service(Arc::downgrade(&notification_service));
    google_drive_service
        .write()
        .await
        .set_notification_service(Arc::downgrade(&notification_service));

    let task_service = Arc::new(RwLock::new(TaskService::new(
        repository.clone(),
        todoist_service.clone(),
        ticktick_service.clone(),
        linear_service.clone(),
        Arc::downgrade(&notification_service),
        slack_service.clone(),
        notion_service.clone(),
        integration_connection_service.clone(),
        user_service.clone(),
        Arc::downgrade(&third_party_item_service),
        settings.application.min_sync_tasks_interval_in_minutes,
        billing_service.clone(),
    )));

    notification_service
        .write()
        .await
        .set_task_service(Arc::downgrade(&task_service));

    third_party_item_service
        .write()
        .await
        .set_task_service(Arc::downgrade(&task_service));

    third_party_item_service
        .write()
        .await
        .set_notification_service(Arc::downgrade(&notification_service));

    let resource_url = format!(
        "{}{}mcp",
        settings
            .application
            .front_base_url
            .as_str()
            .trim_end_matches('/'),
        settings.application.api_path
    );
    let oauth2_service = Arc::new(OAuth2Service::new(
        repository.clone(),
        settings.application.http_session.jwt_secret_key.clone(),
        settings.application.http_session.jwt_public_key.clone(),
        resource_url,
        settings.oauth2.cimd.clone(),
    ));

    (
        notification_service,
        task_service,
        user_service,
        integration_connection_service,
        auth_token_service,
        third_party_item_service,
        slack_service,
        slack_bridge_service,
        oauth2_service,
        audit_service,
        billing_service,
    )
}

/// Compute CSP `'sha256-…'` source values (base64-encoded SHA-256 digests) for
/// every inline `<script>` in the served `index.html`.
///
/// Trunk injects the WASM bootstrap as an inline `<script type="module">` whose
/// body references content-hashed filenames, so the digest changes on every
/// build. Deriving it at startup from the actual served file keeps `script-src`
/// correct without re-introducing `'unsafe-inline'`. Returns an empty vec when
/// the file can't be read (e.g. dev servers that don't serve the built SPA).
fn inline_script_hashes(index_html_path: &str) -> Vec<String> {
    static SCRIPT_RE: OnceLock<Regex> = OnceLock::new();
    static SRC_ATTR_RE: OnceLock<Regex> = OnceLock::new();

    let Ok(html) = std::fs::read_to_string(index_html_path) else {
        return Vec::new();
    };

    let script_re = SCRIPT_RE.get_or_init(|| {
        Regex::new(r"(?is)<script(?P<attrs>[^>]*)>(?P<body>.*?)</script>").unwrap()
    });
    // Matches a real `src` attribute, not the substring "src" elsewhere in attrs.
    let src_attr_re = SRC_ATTR_RE.get_or_init(|| Regex::new(r"(?i)\bsrc\s*=").unwrap());

    script_re
        .captures_iter(&html)
        .filter(|caps| !src_attr_re.is_match(&caps["attrs"]))
        .filter(|caps| !caps["body"].trim().is_empty())
        // Hash the exact bytes between `>` and `</script>` — what the browser hashes.
        .map(|caps| {
            BASE64_STANDARD.encode(digest::digest(&digest::SHA256, caps["body"].as_bytes()))
        })
        .collect()
}

fn build_csp_header(settings: &Settings, script_hashes: &[String]) -> String {
    let mut connect_srcs = Sources::new_with(Source::Self_);
    for oidc_issuer_url in settings
        .application
        .security
        .authentication
        .iter()
        .filter_map(|auth| {
            if let AuthenticationSettings::OpenIDConnect(oidc_settings) = auth {
                Some(oidc_settings.oidc_issuer_url.as_str())
            } else {
                None
            }
        })
    {
        connect_srcs.push_borrowed(Source::Host(oidc_issuer_url));
    }
    for url in settings.application.security.csp_extra_connect_src.iter() {
        connect_srcs.push_borrowed(Source::Host(url));
    }
    connect_srcs = connect_srcs
        .push(Source::Host("https://client.crisp.chat"))
        .push(Source::Host("wss://client.relay.crisp.chat"));

    let mut script_srcs = Sources::new_with(Source::Self_)
        .push(Source::WasmUnsafeEval)
        .push(Source::Host("https://client.crisp.chat"))
        .push(Source::Host("https://cdn.headwayapp.co"));
    // Allow each inline script in the served index.html (e.g. Trunk's WASM
    // bootstrap) by its SHA-256 hash instead of 'unsafe-inline'.
    for hash in script_hashes {
        script_srcs = script_srcs.push(Source::Hash(("sha256", hash.as_str())));
    }

    CSP::new()
        .push(Directive::DefaultSrc(Sources::new_with(Source::Self_)))
        .push(Directive::ScriptSrc(script_srcs))
        .push(Directive::StyleSrc(
            Sources::new_with(Source::Self_)
                .push(Source::UnsafeInline)
                .push(Source::Host("https://client.crisp.chat")),
        ))
        .push(Directive::ObjectSrc(Sources::new()))
        .push(Directive::ConnectSrc(connect_srcs))
        .push(Directive::ImgSrc(
            Sources::new_with(Source::Host("*"))
                .push(Source::Self_)
                .push(Source::Scheme("data")),
        ))
        .push(Directive::FontSrc(
            Sources::new_with(Source::Self_).push(Source::Host("https://client.crisp.chat")),
        ))
        .push(Directive::WorkerSrc(Sources::new()))
        .push(Directive::FrameSrc(
            Sources::new_with(Source::Self_).push(Source::Host("https://headway-widget.net")),
        ))
        // Clickjacking defense: only the application
        // itself may embed its own pages. Modern browsers honor
        // `frame-ancestors`; the legacy `X-Frame-Options: DENY` header
        // (injected on every response by the middleware in `run_server`)
        // covers older user agents.
        .push(Directive::FrameAncestors(Sources::new_with(Source::Self_)))
        // `base-uri` and `form-action` do NOT fall back to `default-src`;
        // without them an injected `<base>` can hijack relative-URL resolution
        // and an injected `<form>` can exfiltrate to any origin. Restrict both
        // to self. The OIDC login and Crisp widget use top-level redirects /
        // XHR / websockets (covered by `connect-src`), not cross-origin form
        // posts, so `'self'` is sufficient here.
        .push(Directive::BaseUri(Sources::new_with(Source::Self_)))
        .push(Directive::FormAction(Sources::new_with(Source::Self_)))
        .to_string()
}

/// Name of the session cookie.
///
/// Cookies are not scoped by port (RFC 6265 §1: "the port ... is not part of
/// [a cookie's] identity"), so two Universal Inbox instances on
/// `localhost:8000` and `localhost:8001` would otherwise share a single `id`
/// cookie and clobber each other's session — a problem when the same user does
/// not exist on every local instance. To isolate them, the listening port is
/// folded into the cookie *name* (the one cookie attribute that does
/// distinguish them) for loopback front-ends.
///
/// On real hosts the stable `__Host-id` name is used, so several replicas
/// behind a load balancer continue to share sessions (we never want
/// per-replica cookie fragmentation in production). The `__Host-` prefix makes
/// browsers accept the cookie only when it is Secure, has Path=/ and no Domain,
/// so a sibling subdomain or a plain-http page cannot set or overwrite it.
/// Loopback front-ends are often served over plain http, so they keep the
/// unprefixed name.
pub fn session_cookie_name(front_base_url: &url::Url, port: u16) -> String {
    let is_loopback = matches!(
        front_base_url.host_str(),
        Some("localhost") | Some("127.0.0.1") | Some("::1") | Some("[::1]")
    );
    if is_loopback {
        format!("id-{port}")
    } else {
        "__Host-id".to_string()
    }
}

fn reset_cookies<B>(
    mut res: ServiceResponse<B>,
    cookie_name: &str,
) -> ActixResult<ErrorHandlerResponse<B>> {
    res.response_mut().add_cookie(
        &Cookie::build(cookie_name.to_string(), "")
            .path("/")
            .http_only(true)
            .secure(true)
            .same_site(SameSite::Lax)
            .expires(OffsetDateTime::now_utc())
            .max_age(Duration::seconds(0))
            .finish(),
    )?;
    Ok(ErrorHandlerResponse::Response(res.map_into_left_body()))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::{inline_script_hashes, session_cookie_name};

    #[test]
    fn session_cookie_name_uses_host_prefix_on_real_hosts() {
        let url = "https://app.example.com/".parse().unwrap();
        assert_eq!(session_cookie_name(&url, 8000), "__Host-id");
    }

    #[rstest]
    #[case("http://localhost:8080/")]
    #[case("http://127.0.0.1:8080/")]
    #[case("http://[::1]:8080/")]
    fn session_cookie_name_is_port_scoped_on_loopback(#[case] front_base_url: &str) {
        let url = front_base_url.parse().unwrap();
        assert_eq!(session_cookie_name(&url, 8000), "id-8000");
    }

    /// base64(sha256(`console.log("test");`)).
    const CONSOLE_LOG_HASH: &str = "uAESwGgY2G0W8BhcAjQ5tDZK88YZcbjq65DW8JTcims=";

    fn write_temp_html(name: &str, contents: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "ui_csp_{}_{}_{name}.html",
            std::process::id(),
            // thread id keeps parallel test cases from clobbering each other.
            format!("{:?}", std::thread::current().id())
                .replace(|c: char| !c.is_alphanumeric(), "")
        ));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn hashes_inline_script_and_ignores_external_and_empty() {
        let path = write_temp_html(
            "mixed",
            r#"<!DOCTYPE html><html><body>
                <div id="main"></div>
                <script type="module">console.log("test");</script>
                <script defer src="/headway-config.js"></script>
                <script async id="headway-script" src="https://cdn.headwayapp.co/widget.js"></script>
                <script>   </script>
            </body></html>"#,
        );

        let hashes = inline_script_hashes(path.to_str().unwrap());
        std::fs::remove_file(&path).ok();

        assert_eq!(hashes, vec![CONSOLE_LOG_HASH.to_string()]);
    }

    #[test]
    fn returns_empty_for_missing_file() {
        assert!(inline_script_hashes("/nonexistent/path/to/index.html").is_empty());
    }
}
