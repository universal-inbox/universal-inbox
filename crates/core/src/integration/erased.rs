use std::{marker::PhantomData, sync::Arc};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};

use universal_inbox::{
    notification::{Notification, NotificationSourceKind},
    task::{
        CreateOrUpdateTaskRequest, ProjectSummary, TaskCreation, TaskCreationConfig,
        service::TaskPatch,
    },
    third_party::item::{ThirdPartyItem, ThirdPartyItemData, ThirdPartyItemKind},
    user::UserId,
};

use crate::{error::IntegrationError, oauth2::AccessToken};

use super::{
    ItemSync, NotificationItemHandler, TaskCreator, TaskItemHandler,
    source::{
        ThirdPartyItemSourceService, ThirdPartyNotificationSourceService, ThirdPartyTaskService,
        ThirdPartyTaskSourceService,
    },
};

/// The service `S` of an integration, seen through its items of type `T`.
///
/// It implements the object-safe trait matching each typed trait that `S` implements for `T`.
pub struct Erased<S, T>(Arc<S>, PhantomData<fn() -> T>);

impl<S, T> Erased<S, T> {
    /// Hides the type `T` of the items of `service`.
    pub fn new(service: Arc<S>) -> Self {
        Self(service, PhantomData)
    }
}

fn typed_source<T>(item: &ThirdPartyItem) -> Result<T, IntegrationError>
where
    T: TryFrom<ThirdPartyItem>,
    T::Error: Into<anyhow::Error>,
{
    T::try_from(item.clone()).map_err(|error| IntegrationError::Unexpected(error.into()))
}

#[async_trait]
impl<S, T> ItemSync for Erased<S, T>
where
    S: ThirdPartyItemSourceService<T> + Send + Sync,
{
    fn item_kind(&self) -> ThirdPartyItemKind {
        self.0.get_third_party_item_source_kind()
    }

    fn is_incremental(&self) -> bool {
        self.0.is_sync_incremental()
    }

    async fn fetch_items(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        last_sync_completed_at: Option<DateTime<Utc>>,
    ) -> Result<Vec<ThirdPartyItem>, IntegrationError> {
        self.0
            .fetch_items(executor, user_id, last_sync_completed_at)
            .await
            .map_err(Into::into)
    }
}

#[async_trait]
impl<S, T> NotificationItemHandler for Erased<S, T>
where
    S: ThirdPartyNotificationSourceService<T> + Send + Sync,
    T: TryFrom<ThirdPartyItem> + Send + Sync,
    T::Error: Into<anyhow::Error>,
{
    fn source_kind(&self) -> NotificationSourceKind {
        self.0.get_notification_source_kind()
    }

    fn supports_snooze(&self) -> bool {
        self.0.is_supporting_snoozed_notifications()
    }

    async fn build_notification(
        &self,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<Box<Notification>, IntegrationError> {
        let source = typed_source(item)?;
        self.0
            .third_party_item_into_notification(&source, item, user_id)
            .await
            .map_err(Into::into)
    }

    async fn delete(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), IntegrationError> {
        self.0
            .delete_notification_from_source(executor, item, user_id)
            .await
            .map_err(Into::into)
    }

    async fn unsubscribe(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), IntegrationError> {
        self.0
            .unsubscribe_notification_from_source(executor, item, user_id)
            .await
            .map_err(Into::into)
    }

    async fn snooze(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        snoozed_until_at: DateTime<Utc>,
        user_id: UserId,
    ) -> Result<(), IntegrationError> {
        self.0
            .snooze_notification_from_source(executor, item, snoozed_until_at, user_id)
            .await
            .map_err(Into::into)
    }
}

#[async_trait]
impl<S, T> TaskItemHandler for Erased<S, T>
where
    S: ThirdPartyTaskService<T> + Send + Sync,
    T: TryFrom<ThirdPartyItem> + Send + Sync,
    T::Error: Into<anyhow::Error>,
{
    async fn build_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        task_creation_config: Option<TaskCreationConfig>,
        user_id: UserId,
    ) -> Result<Box<CreateOrUpdateTaskRequest>, IntegrationError> {
        let source = typed_source(item)?;
        self.0
            .third_party_item_into_task(executor, &source, item, task_creation_config, user_id)
            .await
            .map_err(Into::into)
    }

    async fn delete(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), IntegrationError> {
        self.0
            .delete_task(executor, item, user_id)
            .await
            .map_err(Into::into)
    }

    async fn complete(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), IntegrationError> {
        self.0
            .complete_task(executor, item, user_id)
            .await
            .map_err(Into::into)
    }

    async fn uncomplete(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), IntegrationError> {
        self.0
            .uncomplete_task(executor, item, user_id)
            .await
            .map_err(Into::into)
    }

    async fn update(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        patch: &TaskPatch,
        user_id: UserId,
    ) -> Result<(), IntegrationError> {
        self.0
            .update_task(executor, item, patch, user_id)
            .await
            .map_err(Into::into)
    }
}

#[async_trait]
impl<S, T> TaskCreator for Erased<S, T>
where
    S: ThirdPartyTaskSourceService<T> + Send + Sync,
    T: Into<ThirdPartyItemData>,
{
    async fn create_task(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        task: &TaskCreation,
        user_id: UserId,
    ) -> Result<ThirdPartyItemData, IntegrationError> {
        self.0
            .create_task(executor, task, user_id)
            .await
            .map(Into::into)
            .map_err(Into::into)
    }

    async fn search_projects(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        matches: &str,
        user_id: UserId,
    ) -> Result<Vec<ProjectSummary>, IntegrationError> {
        self.0
            .search_projects(executor, matches, user_id)
            .await
            .map_err(Into::into)
    }

    async fn get_or_create_project(
        &self,
        executor: &mut Transaction<'_, Postgres>,
        project_name: &str,
        user_id: UserId,
        access_token: Option<&AccessToken>,
    ) -> Result<ProjectSummary, IntegrationError> {
        self.0
            .get_or_create_project(executor, project_name, user_id, access_token)
            .await
            .map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use pretty_assertions::assert_eq;
    use rstest::{fixture, rstest};
    use uuid::Uuid;

    use universal_inbox::{
        integration_connection::provider::{IntegrationProviderKind, IntegrationProviderSource},
        notification::{NotificationSource, NotificationStatus},
        third_party::integrations::{
            api::{APISource, WebPage},
            todoist::{TodoistItem, TodoistItemPriority},
        },
    };

    use super::*;
    use crate::integration::{Capabilities, Integration, ItemHandlers};

    struct WebPages;

    impl IntegrationProviderSource for WebPages {
        fn get_integration_provider_kind(&self) -> IntegrationProviderKind {
            IntegrationProviderKind::API
        }
    }

    impl NotificationSource for WebPages {
        fn get_notification_source_kind(&self) -> NotificationSourceKind {
            NotificationSourceKind::API
        }

        fn is_supporting_snoozed_notifications(&self) -> bool {
            true
        }
    }

    #[async_trait]
    impl ThirdPartyItemSourceService<WebPage> for WebPages {
        type Error = IntegrationError;

        async fn fetch_items(
            &self,
            _executor: &mut Transaction<'_, Postgres>,
            _user_id: UserId,
            _last_sync_completed_at: Option<DateTime<Utc>>,
        ) -> Result<Vec<ThirdPartyItem>, IntegrationError> {
            Ok(vec![])
        }

        fn is_sync_incremental(&self) -> bool {
            true
        }

        fn get_third_party_item_source_kind(&self) -> ThirdPartyItemKind {
            ThirdPartyItemKind::WebPage
        }
    }

    #[async_trait]
    impl ThirdPartyNotificationSourceService<WebPage> for WebPages {
        type Error = IntegrationError;

        async fn third_party_item_into_notification(
            &self,
            source: &WebPage,
            source_third_party_item: &ThirdPartyItem,
            user_id: UserId,
        ) -> Result<Box<Notification>, IntegrationError> {
            Ok(Box::new(Notification {
                id: Uuid::nil().into(),
                title: source.title.clone(),
                status: NotificationStatus::Unread,
                created_at: source.timestamp,
                updated_at: source.timestamp,
                last_read_at: None,
                snoozed_until: None,
                user_id,
                kind: NotificationSourceKind::API,
                source_item: source_third_party_item.clone(),
                task_id: None,
            }))
        }

        async fn delete_notification_from_source(
            &self,
            _executor: &mut Transaction<'_, Postgres>,
            _source_item: &ThirdPartyItem,
            _user_id: UserId,
        ) -> Result<(), IntegrationError> {
            Ok(())
        }

        async fn unsubscribe_notification_from_source(
            &self,
            _executor: &mut Transaction<'_, Postgres>,
            _source_item: &ThirdPartyItem,
            _user_id: UserId,
        ) -> Result<(), IntegrationError> {
            Ok(())
        }

        async fn snooze_notification_from_source(
            &self,
            _executor: &mut Transaction<'_, Postgres>,
            _source_item: &ThirdPartyItem,
            _snoozed_until_at: DateTime<Utc>,
            _user_id: UserId,
        ) -> Result<(), IntegrationError> {
            Ok(())
        }
    }

    struct WebPageIntegration(Arc<WebPages>);

    impl Integration for WebPageIntegration {
        fn kind(&self) -> IntegrationProviderKind {
            self.0.get_integration_provider_kind()
        }

        fn settings_key(&self) -> &'static str {
            "web_pages"
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities {
                oauth2: None,
                notification_sync: Some(Arc::new(Erased::<_, WebPage>::new(self.0.clone()))),
                task_sync: None,
                items: vec![ItemHandlers {
                    kind: ThirdPartyItemKind::WebPage,
                    notification: Some(Arc::new(Erased::<_, WebPage>::new(self.0.clone()))),
                    task: None,
                }],
                task_creator: None,
                webhook: None,
            }
        }
    }

    #[fixture]
    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2027, 1, 2, 9, 0, 0).unwrap()
    }

    #[fixture]
    fn handler() -> Arc<dyn NotificationItemHandler> {
        Arc::new(Erased::<_, WebPage>::new(Arc::new(WebPages)))
    }

    fn item(data: ThirdPartyItemData, now: DateTime<Utc>) -> ThirdPartyItem {
        ThirdPartyItem {
            id: Uuid::nil().into(),
            source_id: "item-1".to_string(),
            data,
            created_at: now,
            updated_at: now,
            user_id: Uuid::nil().into(),
            integration_connection_id: Uuid::nil().into(),
            source_item: None,
        }
    }

    #[rstest]
    #[tokio::test]
    async fn an_erased_handler_gives_the_service_the_typed_item(
        handler: Arc<dyn NotificationItemHandler>,
        now: DateTime<Utc>,
    ) {
        let user_id = Uuid::from_u128(1).into();
        let web_page_item = item(
            ThirdPartyItemData::WebPage(Box::new(WebPage {
                url: "https://example.com".parse().unwrap(),
                title: "Example".to_string(),
                timestamp: now,
                source: APISource::UniversalInboxExtension,
                favicon: None,
            })),
            now,
        );

        let notification = handler
            .build_notification(&web_page_item, user_id)
            .await
            .unwrap();

        assert_eq!(notification.title, "Example");
        assert_eq!(notification.source_item, web_page_item);
        assert_eq!(notification.user_id, user_id);
    }

    #[rstest]
    #[tokio::test]
    async fn an_erased_handler_refuses_an_item_of_another_type(
        handler: Arc<dyn NotificationItemHandler>,
        now: DateTime<Utc>,
    ) {
        let todoist_item = item(
            TodoistItem {
                id: "task-1".to_string(),
                parent_id: None,
                project_id: "project-1".to_string(),
                sync_id: None,
                section_id: None,
                content: "Task 1".to_string(),
                description: String::new(),
                labels: vec![],
                child_order: 0,
                day_order: None,
                priority: TodoistItemPriority::P1,
                checked: false,
                is_deleted: false,
                collapsed: false,
                completed_at: None,
                added_at: now,
                due: None,
                user_id: "user-1".to_string(),
                added_by_uid: None,
                assigned_by_uid: None,
                responsible_uid: None,
            }
            .into(),
            now,
        );

        let error = handler
            .build_notification(&todoist_item, Uuid::nil().into())
            .await
            .unwrap_err();

        assert!(matches!(error, IntegrationError::Unexpected(_)));
        assert_eq!(
            error.to_string(),
            "Unable to convert ThirdPartyItem 00000000-0000-0000-0000-000000000000 into WebPage"
        );
    }

    #[test]
    fn an_integration_exposes_its_erased_services() {
        let integration: Arc<dyn Integration> = Arc::new(WebPageIntegration(Arc::new(WebPages)));

        let capabilities = integration.capabilities();

        let sync = capabilities.notification_sync.unwrap();
        assert!(sync.is_incremental());
        let [item_handlers] = &capabilities.items[..] else {
            panic!("expected one kind of item");
        };
        assert_eq!(sync.item_kind(), item_handlers.kind);
        let handler = item_handlers.notification.as_ref().unwrap();
        assert!(handler.supports_snooze());
        assert_eq!(
            handler.source_kind(),
            WebPages.get_notification_source_kind()
        );
    }
}
