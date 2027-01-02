use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use pretty_assertions::assert_eq;
use rstest::*;
use uuid::Uuid;

use universal_inbox::{
    audit::AuditActor,
    integration_connection::{
        config::IntegrationConnectionConfig, integrations::slack::SlackConfig,
        provider::IntegrationProviderKind,
    },
    realtime::{RealtimeEvent, RealtimeEventKind},
    third_party::{
        integrations::slack::SlackThread,
        item::{ThirdPartyItemData, ThirdPartyItemFromSource, ThirdPartyItemKind},
    },
};
use universal_inbox_api::{
    configuration::Settings,
    universal_inbox::{
        ports::ServicesInboxStore,
        realtime::{EventPublisher, with_event_scope},
    },
};
use universal_inbox_core::{
    error::IntegrationError,
    ports::{ConnectionStore, InboxStore},
    status::{NotificationEventOutcome, UpsertStatus},
};

use crate::{
    common::settings,
    helpers::{
        auth::{AuthenticatedApp, authenticate_user, authenticated_app},
        integration_connection::{
            OAuthCredentialFixture, create_and_mock_integration_connection, slack_oauth_credential,
        },
        notification::slack::slack_thread,
        set_audit_actor,
    },
};

#[rstest]
#[tokio::test]
async fn test_connection_store_gives_a_token_to_its_owner_only(
    settings: Settings,
    #[future] authenticated_app: AuthenticatedApp,
    slack_oauth_credential: OAuthCredentialFixture,
) {
    let app = authenticated_app.await;
    let (_, other_user) =
        authenticate_user(&app.app, "5678", "Jane", "Doe", "jane@example.com").await;
    let connection = create_and_mock_integration_connection(
        &app.app,
        app.user.id,
        IntegrationConnectionConfig::Slack(SlackConfig::enabled_as_notifications()),
        &settings,
        slack_oauth_credential.clone(),
        None,
        None,
    )
    .await;
    let service = app.app.integration_connection_service.read().await;
    let store: &dyn ConnectionStore = &*service;
    let mut transaction = app.app.repository.begin().await.unwrap();

    let (access_token, found_connection) = store
        .find_access_token(
            &mut transaction,
            IntegrationProviderKind::Slack,
            app.user.id,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(access_token == slack_oauth_credential.access_token);
    assert_eq!(found_connection, *connection);

    let (access_token, found_connection) = store
        .find_access_token_for_connection(&mut transaction, connection.id, app.user.id)
        .await
        .unwrap()
        .unwrap();
    assert!(access_token == slack_oauth_credential.access_token);
    assert_eq!(found_connection, *connection);

    assert!(
        store
            .find_access_token(
                &mut transaction,
                IntegrationProviderKind::Slack,
                other_user.id
            )
            .await
            .unwrap()
            .is_none()
    );

    let Err(IntegrationError::Forbidden(reason)) = store
        .find_access_token_for_connection(&mut transaction, connection.id, other_user.id)
        .await
    else {
        panic!("expected the connection of another user to be forbidden");
    };
    assert_eq!(
        reason,
        format!(
            "Integration connection {} does not belong to user {}",
            connection.id, other_user.id
        )
    );
}

#[rstest]
#[tokio::test]
async fn test_inbox_store_saves_a_notification_once_per_change(
    settings: Settings,
    #[future] authenticated_app: AuthenticatedApp,
    slack_oauth_credential: OAuthCredentialFixture,
    slack_thread: Box<SlackThread>,
) {
    let app = authenticated_app.await;
    let connection = create_and_mock_integration_connection(
        &app.app,
        app.user.id,
        IntegrationConnectionConfig::Slack(SlackConfig::enabled_as_notifications()),
        &settings,
        slack_oauth_credential,
        None,
        None,
    )
    .await;
    let item = Box::new(slack_thread.into_third_party_item(app.user.id, connection.id));
    let third_party_item_service = app.app.third_party_item_service.read().await;
    let notification_service = app.app.notification_service.read().await;
    let store: &dyn InboxStore = &ServicesInboxStore {
        third_party_item_service: &third_party_item_service,
        notification_service: &notification_service,
    };
    let mut transaction = app.app.repository.begin().await.unwrap();
    set_audit_actor(
        &mut transaction,
        &AuditActor::Webhook {
            provider: IntegrationProviderKind::Slack,
        },
    )
    .await;

    let NotificationEventOutcome::Saved(UpsertStatus::Created(notification)) = store
        .save_notification_from_event(&mut transaction, item.clone())
        .await
        .unwrap()
    else {
        panic!("expected the notification to be created");
    };
    assert_eq!(
        store
            .get_notification_for_source_id(&mut transaction, &item.source_id, app.user.id)
            .await
            .unwrap(),
        Some(*notification)
    );
    assert_eq!(
        store
            .find_third_party_items_for_source_id(
                &mut transaction,
                ThirdPartyItemKind::SlackThread,
                &item.source_id,
                Some(app.user.id),
            )
            .await
            .unwrap(),
        vec![*item.clone()]
    );

    assert!(matches!(
        store
            .create_or_update_third_party_item(&mut transaction, item.clone())
            .await
            .unwrap(),
        UpsertStatus::Untouched(_)
    ));
    assert!(matches!(
        store
            .save_notification_from_event(&mut transaction, item)
            .await
            .unwrap(),
        NotificationEventOutcome::ItemUnchanged
    ));
}

#[rstest]
#[tokio::test]
async fn test_inbox_store_saves_the_subscription_of_a_thread_as_given(
    settings: Settings,
    #[future] authenticated_app: AuthenticatedApp,
    slack_oauth_credential: OAuthCredentialFixture,
    slack_thread: Box<SlackThread>,
) {
    let app = authenticated_app.await;
    let connection = create_and_mock_integration_connection(
        &app.app,
        app.user.id,
        IntegrationConnectionConfig::Slack(SlackConfig::enabled_as_notifications()),
        &settings,
        slack_oauth_credential,
        None,
        None,
    )
    .await;
    let third_party_item_service = app.app.third_party_item_service.read().await;
    let notification_service = app.app.notification_service.read().await;
    let store: &dyn InboxStore = &ServicesInboxStore {
        third_party_item_service: &third_party_item_service,
        notification_service: &notification_service,
    };
    let mut transaction = app.app.repository.begin().await.unwrap();
    set_audit_actor(
        &mut transaction,
        &AuditActor::Webhook {
            provider: IntegrationProviderKind::Slack,
        },
    )
    .await;

    for subscribed in [false, true] {
        let thread = Box::new(SlackThread {
            subscribed,
            ..*slack_thread.clone()
        });
        let item = Box::new(thread.into_third_party_item(app.user.id, connection.id));
        let source_id = item.source_id.clone();
        store
            .save_notification_from_event(&mut transaction, item)
            .await
            .unwrap();

        let saved_subscriptions: Vec<bool> = store
            .find_third_party_items_for_source_id(
                &mut transaction,
                ThirdPartyItemKind::SlackThread,
                &source_id,
                Some(app.user.id),
            )
            .await
            .unwrap()
            .into_iter()
            .map(|item| {
                let ThirdPartyItemData::SlackThread(thread) = item.data else {
                    panic!("expected a Slack thread, got {:?}", item.data);
                };
                thread.subscribed
            })
            .collect();
        assert_eq!(saved_subscriptions, vec![subscribed]);
    }
}

#[derive(Default)]
struct PublishedEvents(Mutex<Vec<RealtimeEvent>>);

#[async_trait]
impl EventPublisher for PublishedEvents {
    async fn publish(&self, events: Vec<RealtimeEvent>) {
        self.0.lock().unwrap().extend(events);
    }
}

#[rstest]
#[tokio::test]
async fn test_inbox_store_records_events_in_the_scope_of_the_caller(
    #[future] authenticated_app: AuthenticatedApp,
) {
    let app = authenticated_app.await;
    let third_party_item_service = app.app.third_party_item_service.read().await;
    let notification_service = app.app.notification_service.read().await;
    let store: &dyn InboxStore = &ServicesInboxStore {
        third_party_item_service: &third_party_item_service,
        notification_service: &notification_service,
    };
    let published = Arc::new(PublishedEvents::default());
    let id = Uuid::new_v4();

    with_event_scope(published.clone(), async {
        store.record_event(
            app.user.id,
            RealtimeEventKind::NotificationsChanged,
            Some(id),
        );
        Ok::<(), ()>(())
    })
    .await
    .unwrap();

    assert_eq!(
        *published.0.lock().unwrap(),
        vec![RealtimeEvent {
            user_id: app.user.id,
            kind: RealtimeEventKind::NotificationsChanged,
            ids: Some(vec![id]),
        }]
    );
}
