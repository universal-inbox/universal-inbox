#![expect(non_snake_case, reason = "Dioxus components are PascalCase functions")]

#[macro_use]
extern crate lazy_static;

use cfg_if::cfg_if;
use dioxus::prelude::dioxus_core::Runtime;
use dioxus::prelude::dioxus_router::RouterConfig;
use dioxus::prelude::*;
use gloo_timers::future::TimeoutFuture;
use gloo_utils::errors::JsError;
use keyboard_manager::{KeyboardHandler, KeyboardManager};
use log::{debug, warn};
use wasm_bindgen::{JsCast, prelude::Closure};
use web_sys::KeyboardEvent;

use config::{APP_CONFIG, get_api_base_url, get_app_config};
use model::UI_MODEL;
use route::Route;
use services::{
    authentication_token_service::{
        AUTHENTICATION_TOKENS, CREATED_AUTHENTICATION_TOKEN, authentication_token_service,
    },
    integration_connection_service::{INTEGRATION_CONNECTIONS, integration_connnection_service},
    notification_service::{NOTIFICATION_FILTERS, NOTIFICATIONS_PAGE, notification_service},
    oauth2_client_service::{OAUTH2_AUTHORIZED_CLIENTS, oauth2_client_service},
    realtime_service::realtime_service,
    task_service::task_service,
    toast_service::{TOASTS, VIEWPORT_WIDTH, toast_service},
    user_preferences_service::{
        USER_PREFERENCES, UserPreferencesCommand, user_preferences_service,
    },
    user_service::{AUTH_METHODS, CONNECTED_USER, user_service},
};
use theme::{IS_DARK_MODE, IS_SIDEBAR_COLLAPSED, init_sidebar_collapsed, toggle_dark_mode};
use utils::{current_location, get_local_storage};

use crate::{
    keyboard_manager::KEYBOARD_MANAGER,
    services::{
        integration_connection_service::TASK_SERVICE_INTEGRATION_CONNECTION,
        task_service::SYNCED_TASKS_PAGE,
    },
};

mod auth;
mod components;
mod config;
mod form;
mod icons;
mod images;
mod keyboard_manager;
mod layouts;
mod model;
mod pages;
mod route;
mod services;
mod settings;
mod theme;
mod utils;

const APP_CONFIG_RETRY_DELAY_MS: u32 = 2_000;

pub fn App() -> Element {
    let api_base_url = use_memo(move || get_api_base_url().unwrap());

    let toast_service_handle = use_coroutine(|rx| toast_service(rx, TOASTS.signal()));
    let task_service_handle = use_coroutine(move |rx| {
        to_owned![toast_service_handle];

        task_service(
            rx,
            api_base_url(),
            SYNCED_TASKS_PAGE.signal(),
            UI_MODEL.signal(),
            toast_service_handle,
        )
    });
    let notification_service_handle = use_coroutine(move |rx| {
        to_owned![toast_service_handle];
        to_owned![task_service_handle];

        notification_service(
            rx,
            api_base_url(),
            NOTIFICATIONS_PAGE.signal(),
            NOTIFICATION_FILTERS.signal(),
            UI_MODEL.signal(),
            task_service_handle,
            toast_service_handle,
        )
    });
    let _user_service_handle = use_coroutine(move |rx| {
        user_service(
            rx,
            api_base_url(),
            CONNECTED_USER.signal(),
            AUTH_METHODS.signal(),
            UI_MODEL.signal(),
        )
    });
    let integration_connection_service_handle = use_coroutine(move |rx| {
        integration_connnection_service(
            rx,
            APP_CONFIG.signal().into(),
            INTEGRATION_CONNECTIONS.signal(),
            TASK_SERVICE_INTEGRATION_CONNECTION.signal(),
            UI_MODEL.signal(),
            toast_service_handle,
            notification_service_handle,
            task_service_handle,
        )
    });

    let _realtime_service_handle = use_coroutine(move |rx| {
        realtime_service(
            rx,
            api_base_url(),
            UI_MODEL.signal(),
            notification_service_handle,
            task_service_handle,
            integration_connection_service_handle,
        )
    });

    let user_preferences_service_handle = use_coroutine(move |rx| {
        to_owned![toast_service_handle];

        user_preferences_service(
            rx,
            api_base_url(),
            USER_PREFERENCES.signal(),
            UI_MODEL.signal(),
            toast_service_handle,
        )
    });

    // Optional billing service. The coroutine itself never fails on
    // self-hosted instances — a 404 from /api/billing/me is treated as
    // BillingAvailability::Disabled and every billing UI hides itself.
    let billing_service_handle = use_coroutine(move |rx| {
        crate::services::billing_service::billing_service(
            rx,
            api_base_url(),
            crate::services::billing_service::BILLING_STATE.signal(),
        )
    });

    // Refresh billing state whenever the user becomes authenticated. Login via
    // Local password / passkey / signup is pure SPA navigation (no page
    // reload), so the coroutine's mount-time fetch ran while logged out (401 →
    // state stays Unknown). Without this, the sidebar plan pill, upgrade
    // banner, and dunning warnings never render until the user opens the
    // dedicated billing page. OIDC (full redirect) already remounts and is
    // covered; the extra refresh there is harmless.
    use_effect(move || {
        if crate::services::user_service::CONNECTED_USER
            .read()
            .is_some()
        {
            billing_service_handle.send(crate::services::billing_service::BillingCommand::Refresh);
        }
    });

    let _authentication_token_service_handle = use_coroutine(move |rx| {
        authentication_token_service(
            rx,
            api_base_url(),
            AUTHENTICATION_TOKENS.signal(),
            CREATED_AUTHENTICATION_TOKEN.signal(),
            UI_MODEL.signal(),
            toast_service_handle,
        )
    });

    let _oauth2_client_service_handle = use_coroutine(move |rx| {
        oauth2_client_service(
            rx,
            api_base_url(),
            OAUTH2_AUTHORIZED_CLIENTS.signal(),
            UI_MODEL.signal(),
            toast_service_handle,
        )
    });

    // Initialize viewport width and set up resize listener
    use_effect(move || {
        // Set initial viewport width
        if let Some(window) = web_sys::window() {
            *VIEWPORT_WIDTH.write() = window
                .inner_width()
                .ok()
                .and_then(|w| w.as_f64())
                .unwrap_or(1024.0);

            // Set up resize listener
            let closure = Closure::wrap(Box::new(move || {
                if let Some(window) = web_sys::window()
                    && let Some(width) = window.inner_width().ok().and_then(|w| w.as_f64())
                {
                    *VIEWPORT_WIDTH.write() = width;
                }
            }) as Box<dyn FnMut()>);

            if let Err(e) =
                window.add_event_listener_with_callback("resize", closure.as_ref().unchecked_ref())
            {
                debug!("Failed to add resize event listener: {:?}", e);
            }

            // Keep closure alive
            closure.forget();
        }
    });

    use_future(move || async move {
        *IS_DARK_MODE.write() = toggle_dark_mode(false).expect("Failed to initialize the theme");
        *IS_SIDEBAR_COLLAPSED.write() = init_sidebar_collapsed(*VIEWPORT_WIDTH.read())
            .expect("Failed to initialize the sidebar state");

        setup_key_bindings(KEYBOARD_MANAGER.signal().into());

        // Retry instead of panicking: a panic here poisons every pending wasm
        // closure ("closure invoked recursively or after being dropped") and
        // leaves a blank page when the API is briefly unreachable (e.g. still
        // starting). The app keeps showing its loading screen until it answers.
        let app_config = loop {
            match get_app_config().await {
                Ok(app_config) => break app_config,
                Err(error) => {
                    warn!(
                        "Failed to load the app configuration, retrying in {APP_CONFIG_RETRY_DELAY_MS}ms: {error:?}"
                    );
                    TimeoutFuture::new(APP_CONFIG_RETRY_DELAY_MS).await;
                }
            }
        };
        APP_CONFIG.write().replace(app_config);

        // Load user preferences app-wide so behaviors that read them outside the
        // settings page (e.g. the Enter shortcut's foreground/background link
        // opening) see the saved value.
        user_preferences_service_handle.send(UserPreferencesCommand::Refresh);
    });

    // Dioxus 0.4.1 bug workaround: https://github.com/DioxusLabs/dioxus/issues/1511
    let current_url = current_location().unwrap();
    let auth_code = current_url
        .query_pairs()
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.to_string());
    let local_storage = get_local_storage().unwrap();
    if let Some(auth_code) = auth_code {
        local_storage
            .set_item("auth-oidc-callback-code", &auth_code)
            .map_err(|err| JsError::try_from(err).unwrap())
            .unwrap();
    }
    // end workaround

    debug!("Rendering app");
    cfg_if! {
        if #[cfg(feature = "trunk")] {
            let head = rsx! {};
        } else {
            let head = rsx! {
                document::Stylesheet { href: asset!("/public/css/flatpickr.min.css") }
                document::Stylesheet { href: asset!("/public/css/universal-inbox.min.css") }
                document::Link { rel: "icon", href: asset!("/images/favicon.ico") }
            };
        }
    }

    rsx! {
        { head }

        Router::<Route> {
            config: move || {
                RouterConfig::default()
            }
        }
    }
}

fn setup_key_bindings(keyboard_manager: ReadSignal<KeyboardManager>) -> Option<()> {
    let window = web_sys::window()?;
    let document = window.document()?;
    let runtime = Runtime::current();
    let scope_id = runtime.current_scope_id();

    let handler = Closure::wrap(Box::new(move |evt: KeyboardEvent| {
        runtime.spawn(scope_id, async move {
            if keyboard_manager.read().handle_keydown(&evt) {
                evt.prevent_default();
            }
        });
    }) as Box<dyn FnMut(KeyboardEvent)>);

    document
        .add_event_listener_with_callback("keydown", handler.as_ref().unchecked_ref())
        .expect("Failed to add `keydown` event listener");
    handler.forget();

    Some(())
}
