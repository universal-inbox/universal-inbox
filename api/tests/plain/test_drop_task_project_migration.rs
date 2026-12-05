use pretty_assertions::assert_eq;
use rstest::*;
use sqlx::{
    Connection, Executor, PgConnection, PgPool, Postgres, Row, Transaction, migrate::Migrator,
};
use uuid::Uuid;

use universal_inbox::audit::{AuditActor, AuditUserChannel};
use universal_inbox_api::configuration::Settings;

use crate::helpers::{set_audit_actor, settings};

static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
const BEFORE_DROP_TASK_PROJECT: i64 = 20261111120000;

/// A database of its own, migrated up to the migration under test: the migrations of a shared test
/// database are never undone
struct ScratchDb {
    pool: PgPool,
    name: String,
    admin_url: String,
}

impl ScratchDb {
    async fn before_the_migration(settings: Settings) -> Self {
        let mut database = settings.database;
        let name = format!("ui_test_migration_{}", Uuid::new_v4().simple());
        let admin_url = database.connection_string_without_db();
        let mut admin = PgConnection::connect(&admin_url).await.unwrap();
        admin
            .execute(sqlx::AssertSqlSafe(format!(r#"CREATE DATABASE "{name}""#)))
            .await
            .unwrap();
        database.database_name = name.clone();
        let pool = database.connect_pool(log::LevelFilter::Info).await.unwrap();
        MIGRATOR
            .run_to(BEFORE_DROP_TASK_PROJECT, &pool)
            .await
            .unwrap();
        Self {
            pool,
            name,
            admin_url,
        }
    }
}

impl Drop for ScratchDb {
    fn drop(&mut self) {
        let (name, admin_url) = (self.name.clone(), self.admin_url.clone());
        let drop_database = async move {
            let mut admin = PgConnection::connect(&admin_url).await.unwrap();
            admin
                .execute(sqlx::AssertSqlSafe(format!(
                    r#"DROP DATABASE IF EXISTS "{name}" WITH (FORCE)"#
                )))
                .await
                .unwrap();
        };
        std::thread::scope(|scope| {
            scope.spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(drop_database)
            });
        });
    }
}

struct Seed {
    user_id: Uuid,
    inbox_id: Uuid,
    project_id: Uuid,
    bound_task_id: Uuid,
    unbound_task_id: Uuid,
}

async fn begin(pool: &PgPool) -> Transaction<'_, Postgres> {
    let mut transaction = pool.begin().await.unwrap();
    set_audit_actor(
        &mut transaction,
        &AuditActor::User {
            via: AuditUserChannel::Web,
        },
    )
    .await;
    transaction
}

async fn insert_context(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
    name: &str,
    source_id: &str,
    is_inbox: bool,
) -> Uuid {
    let id = Uuid::new_v4();
    let note_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO context
           (id, user_id, name, note_id, created_at, updated_at,
            binding_provider, binding_source_id, binding_mirrored, is_inbox)
         VALUES ($1, $2, $3, $4, now(), now(), 'Todoist', $5, true, $6)",
    )
    .bind(id)
    .bind(user_id)
    .bind(name)
    .bind(note_id)
    .bind(source_id)
    .bind(is_inbox)
    .execute(&mut **transaction)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO note (id, context_id, body_enc, created_at, updated_at)
         VALUES ($1, $2, '\\x00', now(), now())",
    )
    .bind(note_id)
    .bind(id)
    .execute(&mut **transaction)
    .await
    .unwrap();
    id
}

async fn insert_user_and_connection(transaction: &mut Transaction<'_, Postgres>) -> (Uuid, Uuid) {
    let user_id = Uuid::new_v4();
    let connection_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "user" (id) VALUES ($1)"#)
        .bind(user_id)
        .execute(&mut **transaction)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO integration_connection
           (id, user_id, provider_kind, status, created_at, updated_at)
         VALUES ($1, $2, 'Todoist', 'Validated', now(), now())",
    )
    .bind(connection_id)
    .bind(user_id)
    .execute(&mut **transaction)
    .await
    .unwrap();
    (user_id, connection_id)
}

async fn insert_task(
    transaction: &mut Transaction<'_, Postgres>,
    user_id: Uuid,
    connection_id: Uuid,
    title: &str,
    context_id: Option<Uuid>,
    with_project: bool,
) -> Uuid {
    let item_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO third_party_item
           (id, source_id, kind, data_enc, created_at, updated_at, user_id,
            integration_connection_id)
         VALUES ($1, $2, 'TodoistItem', '\\x00', now(), now(), $3, $4)",
    )
    .bind(item_id)
    .bind(item_id.to_string())
    .bind(user_id)
    .bind(connection_id)
    .execute(&mut **transaction)
    .await
    .unwrap();
    let id = Uuid::new_v4();
    let insert = if with_project {
        "INSERT INTO task
           (id, title, status, priority, tags, is_recurring, created_at, due_at, user_id,
            source_item_id, sink_item_id, body_enc, context_id, kind, project)
         VALUES ($1, $2, 'Active', 4, '{}', false, now(), 'null', $3, $4, $4, '\\x00', $5,
                 'Todoist', 'Old name')"
    } else {
        "INSERT INTO task
           (id, title, status, priority, tags, is_recurring, created_at, due_at, user_id,
            source_item_id, sink_item_id, body_enc, context_id, kind)
         VALUES ($1, $2, 'Active', 4, '{}', false, now(), 'null', $3, $4, $4, '\\x00', $5,
                 'Todoist')"
    };
    sqlx::query(insert)
        .bind(id)
        .bind(title)
        .bind(user_id)
        .bind(item_id)
        .bind(context_id)
        .execute(&mut **transaction)
        .await
        .unwrap();
    id
}

async fn seed_before_the_migration(pool: &PgPool, with_inbox: bool) -> Seed {
    let mut transaction = begin(pool).await;
    let (user_id, connection_id) = insert_user_and_connection(&mut transaction).await;
    let inbox_id = insert_context(&mut transaction, user_id, "Inbox", "1111", with_inbox).await;
    let project_id = insert_context(&mut transaction, user_id, "Project2", "2222", false).await;
    let bound_task_id = insert_task(
        &mut transaction,
        user_id,
        connection_id,
        "Bound task",
        Some(project_id),
        true,
    )
    .await;
    let unbound_task_id = insert_task(
        &mut transaction,
        user_id,
        connection_id,
        "Unbound task",
        None,
        true,
    )
    .await;
    transaction.commit().await.unwrap();
    Seed {
        user_id,
        inbox_id,
        project_id,
        bound_task_id,
        unbound_task_id,
    }
}

async fn context_of(pool: &PgPool, task_id: Uuid) -> Uuid {
    sqlx::query_scalar("SELECT context_id FROM task WHERE id = $1")
        .bind(task_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn matching_tasks(pool: &PgPool, words: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM task
         WHERE title_project_tags_tsv @@ plainto_tsquery('english', $1)",
    )
    .bind(words)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[rstest]
#[tokio::test]
async fn test_the_migration_binds_the_unbound_tasks_to_the_inbox(settings: Settings) {
    let db = ScratchDb::before_the_migration(settings).await;
    let pool = &db.pool;
    let seed = seed_before_the_migration(pool, true).await;

    MIGRATOR.run(pool).await.unwrap();

    assert_eq!(context_of(pool, seed.unbound_task_id).await, seed.inbox_id);
    assert_eq!(context_of(pool, seed.bound_task_id).await, seed.project_id);
    let project_column: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.columns
         WHERE table_name = 'task' AND column_name = 'project'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(project_column, 0);
    let nullable: String = sqlx::query_scalar(
        "SELECT is_nullable FROM information_schema.columns
         WHERE table_name = 'task' AND column_name = 'context_id'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(nullable, "NO");
}

#[rstest]
#[tokio::test]
async fn test_the_migration_fails_when_a_task_has_no_inbox_to_fall_back_to(settings: Settings) {
    let db = ScratchDb::before_the_migration(settings).await;
    let pool = &db.pool;
    seed_before_the_migration(pool, false).await;

    let error = MIGRATOR.run(pool).await.unwrap_err().to_string();

    assert!(error.contains("context_id"), "{error}");
}

#[rstest]
#[tokio::test]
async fn test_the_migration_is_reversible_and_restores_the_project_names(settings: Settings) {
    let db = ScratchDb::before_the_migration(settings).await;
    let pool = &db.pool;
    let seed = seed_before_the_migration(pool, true).await;
    MIGRATOR.run(pool).await.unwrap();

    MIGRATOR.undo(pool, BEFORE_DROP_TASK_PROJECT).await.unwrap();

    let rows = sqlx::query("SELECT id, project FROM task WHERE user_id = $1 ORDER BY title")
        .bind(seed.user_id)
        .fetch_all(pool)
        .await
        .unwrap();
    let projects: Vec<(Uuid, String)> = rows
        .iter()
        .map(|row| (row.get("id"), row.get("project")))
        .collect();
    assert_eq!(
        projects,
        vec![
            (seed.bound_task_id, "Project2".to_string()),
            (seed.unbound_task_id, "Inbox".to_string())
        ]
    );
    MIGRATOR.run(pool).await.unwrap();
}

#[rstest]
#[tokio::test]
async fn test_a_task_is_searched_by_the_current_name_of_its_context(settings: Settings) {
    let db = ScratchDb::before_the_migration(settings).await;
    let pool = &db.pool;
    let seed = seed_before_the_migration(pool, true).await;
    MIGRATOR.run(pool).await.unwrap();
    assert_eq!(matching_tasks(pool, "Project2").await, 1);

    sqlx::query("UPDATE context SET name = 'Renamed' WHERE id = $1")
        .bind(seed.project_id)
        .execute(pool)
        .await
        .unwrap();

    assert_eq!(matching_tasks(pool, "Renamed").await, 1);
    assert_eq!(matching_tasks(pool, "Project2").await, 0);

    sqlx::query("UPDATE task SET context_id = $1 WHERE id = $2")
        .bind(seed.inbox_id)
        .bind(seed.bound_task_id)
        .execute(pool)
        .await
        .unwrap();

    assert_eq!(matching_tasks(pool, "Renamed").await, 0);
    assert_eq!(matching_tasks(pool, "Inbox").await, 2);
}

#[rstest]
#[tokio::test]
async fn test_a_created_task_is_audited_with_its_context(settings: Settings) {
    let db = ScratchDb::before_the_migration(settings).await;
    let pool = &db.pool;
    let seed = seed_before_the_migration(pool, true).await;
    MIGRATOR.run(pool).await.unwrap();
    let connection_id: Uuid =
        sqlx::query_scalar("SELECT id FROM integration_connection WHERE user_id = $1")
            .bind(seed.user_id)
            .fetch_one(pool)
            .await
            .unwrap();

    let mut transaction = begin(pool).await;
    let task_id = insert_task(
        &mut transaction,
        seed.user_id,
        connection_id,
        "Audited task",
        Some(seed.project_id),
        false,
    )
    .await;
    transaction.commit().await.unwrap();

    let params: serde_json::Value = sqlx::query_scalar(
        "SELECT params FROM audit_event
         WHERE entity_kind = 'Task' AND entity_id = $1 AND action = 'Created'",
    )
    .bind(task_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(params["context_id"], seed.project_id.to_string());
    assert_eq!(params["context_name"], "Project2");
    assert!(params.get("project").is_none());
}

#[rstest]
#[tokio::test]
async fn test_deleting_a_user_deletes_their_tasks_and_contexts(settings: Settings) {
    let db = ScratchDb::before_the_migration(settings).await;
    let pool = &db.pool;
    let seed = seed_before_the_migration(pool, true).await;
    MIGRATOR.run(pool).await.unwrap();

    let mut transaction = begin(pool).await;
    sqlx::query(r#"DELETE FROM "user" WHERE id = $1"#)
        .bind(seed.user_id)
        .execute(&mut *transaction)
        .await
        .unwrap();
    transaction.commit().await.unwrap();

    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM task")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
}

#[rstest]
#[tokio::test]
async fn test_a_context_still_bound_by_a_task_cannot_be_deleted(settings: Settings) {
    let db = ScratchDb::before_the_migration(settings).await;
    let pool = &db.pool;
    let seed = seed_before_the_migration(pool, true).await;
    MIGRATOR.run(pool).await.unwrap();

    let deleted = sqlx::query("DELETE FROM context WHERE id = $1")
        .bind(seed.project_id)
        .execute(pool)
        .await;

    assert!(deleted.is_err());
}
