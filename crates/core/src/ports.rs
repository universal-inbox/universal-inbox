//! What an integration asks of its host: the user's connections and their inbox.
//!
//! The API implements these traits over its services. An integration may hold a [`ConnectionStore`]:
//! the connection service is built before the integrations and holds none of them. It takes an
//! [`InboxStore`] as a `&dyn` argument of the call and never stores it, so it holds no pointer back
//! to the services that hold it.
//!
//! The methods read and write in the transaction of the caller. An error that only the host knows
//! comes back as [`IntegrationError::Host`]: return it as is, the host gets its own error back.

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

use crate::{
    error::IntegrationError,
    oauth2::AccessToken,
    status::{NotificationEventOutcome, UpdateStatus, UpsertStatus},
};

/// The integration connections of the users, and their access tokens.
#[async_trait]
pub trait ConnectionStore: Send + Sync {
    /// The access token of the user's validated connection to a provider, or `None` when the user
    /// has none. An expired token is an [`IntegrationError::Recoverable`] error.
    async fn find_access_token(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        integration_provider_kind: IntegrationProviderKind,
        for_user_id: UserId,
    ) -> Result<Option<(AccessToken, IntegrationConnection)>, IntegrationError>;

    /// Like [`Self::find_access_token`], for one connection. The connection of another user is an
    /// [`IntegrationError::Forbidden`] error.
    async fn find_access_token_for_connection(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        integration_connection_id: IntegrationConnectionId,
        for_user_id: UserId,
    ) -> Result<Option<(AccessToken, IntegrationConnection)>, IntegrationError>;

    /// A connection, whoever owns it: the caller checks its user.
    async fn get_integration_connection(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        integration_connection_id: IntegrationConnectionId,
    ) -> Result<Option<IntegrationConnection>, IntegrationError>;

    /// Replaces the provider context of a connection (eg. its sync cursor), whoever owns it.
    async fn update_integration_connection_context(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        integration_connection_id: IntegrationConnectionId,
        context: IntegrationConnectionContext,
    ) -> Result<UpdateStatus<Box<IntegrationConnection>>, IntegrationError>;

    /// The validated connection of the user known to the provider as `provider_user_id`.
    async fn get_integration_connection_per_provider_user_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        integration_provider_kind: IntegrationProviderKind,
        provider_user_id: String,
    ) -> Result<Option<IntegrationConnection>, IntegrationError>;

    /// The validated connections of the users known to the provider as `provider_user_ids`.
    async fn find_integration_connection_per_provider_user_ids(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        integration_provider_kind: IntegrationProviderKind,
        provider_user_ids: Vec<String>,
    ) -> Result<Vec<IntegrationConnection>, IntegrationError>;

    /// The configuration of the validated connection of the user known to the provider as
    /// `provider_user_id`, with every sync off when the plan paused the connection. May come from a
    /// cache, as webhooks receive many events about unknown users.
    async fn get_integration_connection_config_for_provider_user_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        provider_kind: IntegrationProviderKind,
        provider_user_id: String,
    ) -> Result<Option<IntegrationConnectionConfig>, IntegrationError>;

    /// The validated connections of a provider workspace (Slack team, Notion workspace).
    async fn find_validated_integration_connections_per_provider_workspace(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        provider_kind: IntegrationProviderKind,
        provider_workspace_id: &str,
    ) -> Result<Vec<IntegrationConnection>, IntegrationError>;
}

/// The third-party items and the notifications of the users.
#[async_trait]
pub trait InboxStore: Send + Sync {
    /// The items a provider knows as `source_id`: those of `user_id`, or of every user when `None`.
    async fn find_third_party_items_for_source_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        kind: ThirdPartyItemKind,
        source_id: &str,
        user_id: Option<UserId>,
    ) -> Result<Vec<ThirdPartyItem>, IntegrationError>;

    /// Saves an item, and its source item first when it has one.
    async fn create_or_update_third_party_item(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: Box<ThirdPartyItem>,
    ) -> Result<UpsertStatus<Box<ThirdPartyItem>>, IntegrationError>;

    /// The user's notification about the item a provider knows as `source_id`.
    async fn get_notification_for_source_id(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        source_id: &str,
        for_user_id: UserId,
    ) -> Result<Option<Notification>, IntegrationError>;

    /// Saves the item built from a provider event, then its user's notification about it when the
    /// item changed. Only the Slack items are supported: the others are saved, without a
    /// notification, and give [`NotificationEventOutcome::Skipped`].
    ///
    /// The item is saved as given. What must survive from the saved item is up to the caller, eg. a
    /// Slack thread the user unsubscribed from stays so only with one-way sync.
    async fn save_notification_from_event(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        third_party_item: Box<ThirdPartyItem>,
    ) -> Result<NotificationEventOutcome, IntegrationError>;

    /// Tells the user's web app to refetch what changed: the item `id`, or everything of this kind
    /// when `None`. Only recorded here: it is sent once the caller's work succeeds.
    fn record_event(&self, user_id: UserId, kind: RealtimeEventKind, id: Option<Uuid>);
}
