//! The ports of the core crate ([`ConnectionStore`], [`InboxStore`]), over the services.

use async_trait::async_trait;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use universal_inbox::{
    integration_connection::{
        IntegrationConnection, IntegrationConnectionId,
        config::IntegrationConnectionConfig,
        provider::{IntegrationConnectionContext, IntegrationProviderKind},
    },
    notification::Notification,
    realtime::RealtimeEventKind,
    third_party::item::{ThirdPartyItem, ThirdPartyItemKind},
    user::UserId,
};
use universal_inbox_core::{
    error::IntegrationError,
    oauth2::AccessToken,
    ports::{ConnectionStore, InboxStore},
};

use crate::universal_inbox::{
    UpdateStatus, UpsertStatus,
    integration_connection::service::IntegrationConnectionService,
    notification::{NotificationEventOutcome, service::NotificationService},
    realtime,
    third_party::service::ThirdPartyItemService,
};

#[async_trait]
impl ConnectionStore for IntegrationConnectionService {
    async fn find_access_token(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        integration_provider_kind: IntegrationProviderKind,
        for_user_id: UserId,
    ) -> Result<Option<(AccessToken, IntegrationConnection)>, IntegrationError> {
        Ok(self
            .find_access_token(executor, integration_provider_kind, for_user_id)
            .await?)
    }

    async fn find_access_token_for_connection(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        integration_connection_id: IntegrationConnectionId,
        for_user_id: UserId,
    ) -> Result<Option<(AccessToken, IntegrationConnection)>, IntegrationError> {
        Ok(self
            .find_access_token_for_connection(executor, integration_connection_id, for_user_id)
            .await?)
    }

    async fn get_integration_connection(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        integration_connection_id: IntegrationConnectionId,
    ) -> Result<Option<IntegrationConnection>, IntegrationError> {
        Ok(self
            .get_integration_connection(executor, integration_connection_id)
            .await?)
    }

    async fn update_integration_connection_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        integration_connection_id: IntegrationConnectionId,
        context: IntegrationConnectionContext,
    ) -> Result<UpdateStatus<Box<IntegrationConnection>>, IntegrationError> {
        Ok(self
            .update_integration_connection_context(executor, integration_connection_id, context)
            .await?)
    }

    async fn get_integration_connection_per_provider_user_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        integration_provider_kind: IntegrationProviderKind,
        provider_user_id: String,
    ) -> Result<Option<IntegrationConnection>, IntegrationError> {
        Ok(self
            .get_integration_connection_per_provider_user_id(
                executor,
                integration_provider_kind,
                provider_user_id,
            )
            .await?)
    }

    async fn find_integration_connection_per_provider_user_ids(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        integration_provider_kind: IntegrationProviderKind,
        provider_user_ids: Vec<String>,
    ) -> Result<Vec<IntegrationConnection>, IntegrationError> {
        Ok(self
            .find_integration_connection_per_provider_user_ids(
                executor,
                integration_provider_kind,
                provider_user_ids,
            )
            .await?)
    }

    async fn get_integration_connection_config_for_provider_user_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        provider_kind: IntegrationProviderKind,
        provider_user_id: String,
    ) -> Result<Option<IntegrationConnectionConfig>, IntegrationError> {
        Ok(self
            .get_integration_connection_config_for_provider_user_id(
                executor,
                provider_kind,
                provider_user_id,
            )
            .await?)
    }

    async fn find_validated_integration_connections_per_provider_workspace(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        provider_kind: IntegrationProviderKind,
        provider_workspace_id: &str,
    ) -> Result<Vec<IntegrationConnection>, IntegrationError> {
        Ok(self
            .find_validated_integration_connections_per_provider_workspace(
                executor,
                provider_kind,
                provider_workspace_id,
            )
            .await?)
    }
}

/// The [`InboxStore`] of one call: it borrows the services, so it cannot outlive the call.
pub struct ServicesInboxStore<'a> {
    pub third_party_item_service: &'a ThirdPartyItemService,
    pub notification_service: &'a NotificationService,
}

#[async_trait]
impl InboxStore for ServicesInboxStore<'_> {
    async fn find_third_party_items_for_source_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        kind: ThirdPartyItemKind,
        source_id: &str,
        user_id: Option<UserId>,
    ) -> Result<Vec<ThirdPartyItem>, IntegrationError> {
        Ok(self
            .third_party_item_service
            .find_third_party_items_for_source_id(executor, kind, source_id, user_id)
            .await?)
    }

    async fn create_or_update_third_party_item(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: Box<ThirdPartyItem>,
    ) -> Result<UpsertStatus<Box<ThirdPartyItem>>, IntegrationError> {
        Ok(self
            .third_party_item_service
            .create_or_update_third_party_item(executor, third_party_item)
            .await?)
    }

    async fn get_notification_for_source_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        source_id: &str,
        for_user_id: UserId,
    ) -> Result<Option<Notification>, IntegrationError> {
        Ok(self
            .notification_service
            .get_notification_for_source_id(executor, source_id, for_user_id)
            .await?)
    }

    async fn save_notification_from_event(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: Box<ThirdPartyItem>,
    ) -> Result<NotificationEventOutcome, IntegrationError> {
        let user_id = third_party_item.user_id;
        let upsert_item = self
            .third_party_item_service
            .create_or_update_third_party_item(executor, third_party_item)
            .await?;
        Ok(self
            .notification_service
            .save_notification_from_upserted_item(executor, upsert_item, user_id)
            .await?)
    }

    fn record_event(&self, user_id: UserId, kind: RealtimeEventKind, id: Option<Uuid>) {
        realtime::record_event(user_id, kind, id);
    }
}
