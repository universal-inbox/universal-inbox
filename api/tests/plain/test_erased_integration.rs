use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use pretty_assertions::assert_eq;
use rstest::*;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use universal_inbox::{
    integration_connection::provider::{IntegrationProviderKind, IntegrationProviderSource},
    notification::{Notification, NotificationSource, NotificationSourceKind},
    task::{
        CreateOrUpdateTaskRequest, ProjectSummary, TaskCreation, TaskCreationConfig, TaskPriority,
        service::TaskPatch,
    },
    third_party::{
        integrations::todoist::{TodoistItem, TodoistItemPriority},
        item::{ThirdPartyItem, ThirdPartyItemData, ThirdPartyItemKind},
    },
    user::UserId,
};
use universal_inbox_api::{
    configuration::Settings,
    integrations::{
        notification::ThirdPartyNotificationSourceService,
        oauth2::AccessToken,
        task::{ThirdPartyTaskService, ThirdPartyTaskSourceService},
        third_party::ThirdPartyItemSourceService,
    },
    universal_inbox::UniversalInboxError,
};
use universal_inbox_core::{
    error::IntegrationError,
    integration::{Erased, ItemSync, NotificationItemHandler, TaskCreator, TaskItemHandler},
};

use crate::common::{settings, test_db};

struct EchoService;

fn echo<T>(call: String) -> Result<T, UniversalInboxError> {
    Err(UniversalInboxError::ItemNotFound(call))
}

#[track_caller]
fn assert_called<T>(result: Result<T, IntegrationError>, expected_call: &str) {
    let Err(IntegrationError::ItemNotFound(call)) = result else {
        panic!("expected the service to answer with the call it received");
    };
    assert_eq!(call, expected_call);
}

impl IntegrationProviderSource for EchoService {
    fn get_integration_provider_kind(&self) -> IntegrationProviderKind {
        IntegrationProviderKind::Todoist
    }
}

impl NotificationSource for EchoService {
    fn get_notification_source_kind(&self) -> NotificationSourceKind {
        NotificationSourceKind::Todoist
    }

    fn is_supporting_snoozed_notifications(&self) -> bool {
        false
    }
}

#[async_trait]
impl ThirdPartyItemSourceService<TodoistItem> for EchoService {
    type Error = UniversalInboxError;

    async fn fetch_items(
        &self,
        _executor: &mut Transaction<'_, Postgres>,
        user_id: UserId,
        last_sync_completed_at: Option<DateTime<Utc>>,
    ) -> Result<Vec<ThirdPartyItem>, UniversalInboxError> {
        echo(format!("fetch {user_id} {last_sync_completed_at:?}"))
    }

    fn is_sync_incremental(&self) -> bool {
        false
    }

    fn get_third_party_item_source_kind(&self) -> ThirdPartyItemKind {
        ThirdPartyItemKind::TodoistItem
    }
}

#[async_trait]
impl ThirdPartyNotificationSourceService<TodoistItem> for EchoService {
    type Error = UniversalInboxError;

    async fn third_party_item_into_notification(
        &self,
        source: &TodoistItem,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<Box<Notification>, UniversalInboxError> {
        echo(format!(
            "build_notification {} {} {user_id}",
            source.content, item.source_id
        ))
    }

    async fn delete_notification_from_source(
        &self,
        _executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), UniversalInboxError> {
        echo(format!("delete_notification {} {user_id}", item.source_id))
    }

    async fn unsubscribe_notification_from_source(
        &self,
        _executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), UniversalInboxError> {
        echo(format!("unsubscribe {} {user_id}", item.source_id))
    }

    async fn snooze_notification_from_source(
        &self,
        _executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        snoozed_until_at: DateTime<Utc>,
        user_id: UserId,
    ) -> Result<(), UniversalInboxError> {
        echo(format!(
            "snooze {} {snoozed_until_at:?} {user_id}",
            item.source_id
        ))
    }
}

#[async_trait]
impl ThirdPartyTaskService<TodoistItem> for EchoService {
    type Error = UniversalInboxError;

    async fn third_party_item_into_task(
        &self,
        _executor: &mut Transaction<'_, Postgres>,
        source: &TodoistItem,
        item: &ThirdPartyItem,
        task_creation_config: Option<TaskCreationConfig>,
        user_id: UserId,
    ) -> Result<Box<CreateOrUpdateTaskRequest>, UniversalInboxError> {
        echo(format!(
            "build_task {} {} {:?} {user_id}",
            source.content,
            item.source_id,
            task_creation_config.map(|config| config.project_name)
        ))
    }

    async fn delete_task(
        &self,
        _executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), UniversalInboxError> {
        echo(format!("delete_task {} {user_id}", item.source_id))
    }

    async fn complete_task(
        &self,
        _executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), UniversalInboxError> {
        echo(format!("complete {} {user_id}", item.source_id))
    }

    async fn uncomplete_task(
        &self,
        _executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        user_id: UserId,
    ) -> Result<(), UniversalInboxError> {
        echo(format!("uncomplete {} {user_id}", item.source_id))
    }

    async fn update_task(
        &self,
        _executor: &mut Transaction<'_, Postgres>,
        item: &ThirdPartyItem,
        patch: &TaskPatch,
        user_id: UserId,
    ) -> Result<(), UniversalInboxError> {
        echo(format!(
            "update {} {:?} {user_id}",
            item.source_id, patch.project_name
        ))
    }
}

#[async_trait]
impl ThirdPartyTaskSourceService<TodoistItem> for EchoService {
    type Error = UniversalInboxError;

    async fn create_task(
        &self,
        _executor: &mut Transaction<'_, Postgres>,
        task: &TaskCreation,
        user_id: UserId,
    ) -> Result<TodoistItem, UniversalInboxError> {
        Ok(todoist_item(&format!("{} {user_id}", task.title)))
    }

    async fn search_projects(
        &self,
        _executor: &mut Transaction<'_, Postgres>,
        matches: &str,
        user_id: UserId,
    ) -> Result<Vec<ProjectSummary>, UniversalInboxError> {
        echo(format!("search_projects {matches} {user_id}"))
    }

    async fn get_or_create_project(
        &self,
        _executor: &mut Transaction<'_, Postgres>,
        project_name: &str,
        user_id: UserId,
        access_token: Option<&AccessToken>,
    ) -> Result<ProjectSummary, UniversalInboxError> {
        echo(format!(
            "get_or_create_project {project_name} {user_id} {}",
            access_token.unwrap().as_str()
        ))
    }
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2027, 1, 2, 9, 0, 0).unwrap()
}

fn todoist_item(content: &str) -> TodoistItem {
    TodoistItem {
        id: "item-1".to_string(),
        parent_id: None,
        project_id: "project-1".to_string(),
        sync_id: None,
        section_id: None,
        content: content.to_string(),
        description: String::new(),
        labels: vec![],
        child_order: 0,
        day_order: None,
        priority: TodoistItemPriority::P1,
        checked: false,
        is_deleted: false,
        collapsed: false,
        completed_at: None,
        added_at: now(),
        due: None,
        user_id: "user-1".to_string(),
        added_by_uid: None,
        assigned_by_uid: None,
        responsible_uid: None,
    }
}

#[fixture]
fn item() -> ThirdPartyItem {
    ThirdPartyItem {
        id: Uuid::nil().into(),
        source_id: "item-1".to_string(),
        data: todoist_item("Buy milk").into(),
        created_at: now(),
        updated_at: now(),
        user_id: Uuid::nil().into(),
        integration_connection_id: Uuid::nil().into(),
        source_item: None,
    }
}

#[fixture]
fn user_id() -> UserId {
    Uuid::nil().into()
}

const USER: &str = "00000000-0000-0000-0000-000000000000";

fn erased() -> Arc<Erased<EchoService, TodoistItem>> {
    Arc::new(Erased::new(Arc::new(EchoService)))
}

#[rstest]
#[tokio::test]
async fn test_erased_item_sync_forwards_to_the_typed_service(
    mut settings: Settings,
    user_id: UserId,
) {
    let db = test_db::acquire(&mut settings.database).await;
    let mut transaction = db.pool.begin().await.unwrap();
    let sync: Arc<dyn ItemSync> = erased();

    assert_eq!(
        sync.item_kind(),
        EchoService.get_third_party_item_source_kind()
    );
    assert!(!sync.is_incremental());
    assert_called(
        sync.fetch_items(&mut transaction, user_id, Some(now()))
            .await,
        &format!("fetch {USER} Some(2027-01-02T09:00:00Z)"),
    );
}

#[rstest]
#[tokio::test]
async fn test_erased_notification_handler_forwards_to_the_typed_service(
    mut settings: Settings,
    item: ThirdPartyItem,
    user_id: UserId,
) {
    let db = test_db::acquire(&mut settings.database).await;
    let mut transaction = db.pool.begin().await.unwrap();
    let handler: Arc<dyn NotificationItemHandler> = erased();

    assert_eq!(
        handler.source_kind(),
        EchoService.get_notification_source_kind()
    );
    assert!(!handler.supports_snooze());
    assert_called(
        handler.build_notification(&item, user_id).await,
        &format!("build_notification Buy milk item-1 {USER}"),
    );
    assert_called(
        handler.delete(&mut transaction, &item, user_id).await,
        &format!("delete_notification item-1 {USER}"),
    );
    assert_called(
        handler.unsubscribe(&mut transaction, &item, user_id).await,
        &format!("unsubscribe item-1 {USER}"),
    );
    assert_called(
        handler
            .snooze(&mut transaction, &item, now(), user_id)
            .await,
        &format!("snooze item-1 2027-01-02T09:00:00Z {USER}"),
    );
}

#[rstest]
#[tokio::test]
async fn test_erased_task_handler_forwards_to_the_typed_service(
    mut settings: Settings,
    item: ThirdPartyItem,
    user_id: UserId,
) {
    let db = test_db::acquire(&mut settings.database).await;
    let mut transaction = db.pool.begin().await.unwrap();
    let handler: Arc<dyn TaskItemHandler> = erased();
    let config = TaskCreationConfig {
        project_name: Some("Home".to_string()),
        due_at: None,
        priority: TaskPriority::P1,
        task_manager_provider_kind: None,
        time_config: None,
    };
    let patch = TaskPatch {
        project_name: Some("Work".to_string()),
        ..Default::default()
    };

    assert_called(
        handler
            .build_task(&mut transaction, &item, Some(config), user_id)
            .await,
        &format!(r#"build_task Buy milk item-1 Some(Some("Home")) {USER}"#),
    );
    assert_called(
        handler.delete(&mut transaction, &item, user_id).await,
        &format!("delete_task item-1 {USER}"),
    );
    assert_called(
        handler.complete(&mut transaction, &item, user_id).await,
        &format!("complete item-1 {USER}"),
    );
    assert_called(
        handler.uncomplete(&mut transaction, &item, user_id).await,
        &format!("uncomplete item-1 {USER}"),
    );
    assert_called(
        handler
            .update(&mut transaction, &item, &patch, user_id)
            .await,
        &format!(r#"update item-1 Some("Work") {USER}"#),
    );
}

#[rstest]
#[tokio::test]
async fn test_erased_task_creator_forwards_to_the_typed_service(
    mut settings: Settings,
    user_id: UserId,
) {
    let db = test_db::acquire(&mut settings.database).await;
    let mut transaction = db.pool.begin().await.unwrap();
    let creator: Arc<dyn TaskCreator> = erased();
    let task = TaskCreation {
        title: "Buy milk".to_string(),
        body: None,
        project_name: None,
        due_at: None,
        priority: TaskPriority::P1,
        task_provider_kind: None,
        time_config: None,
    };

    assert_eq!(
        creator
            .create_task(&mut transaction, &task, user_id)
            .await
            .unwrap(),
        ThirdPartyItemData::TodoistItem(Box::new(todoist_item(&format!("Buy milk {USER}"))))
    );
    assert_called(
        creator
            .search_projects(&mut transaction, "Ho", user_id)
            .await,
        &format!("search_projects Ho {USER}"),
    );
    assert_called(
        creator
            .get_or_create_project(
                &mut transaction,
                "Home",
                user_id,
                Some(&AccessToken("token-1".to_string())),
            )
            .await,
        &format!("get_or_create_project Home {USER} token-1"),
    );
}
