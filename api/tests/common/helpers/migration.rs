use std::collections::HashMap;

use sqlx::{
    Connection, Executor, PgConnection, PgPool, Postgres, Row, Transaction,
    migrate::{MigrateError, Migrator},
};
use uuid::Uuid;

use universal_inbox::{
    audit::{AuditActor, AuditUserChannel},
    context::ContextId,
};
use universal_inbox_api::configuration::Settings;

use crate::helpers::{TestedApp, set_audit_actor};

static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
const BEFORE_DROP_TASK_PROJECT: i64 = 20261111120000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextRole {
    Inbox,
    Project,
}

/// A database of its own, stopped before `task.project` is dropped: the shared test databases are
/// never undone. Its rows are written with raw SQL, as the repository cannot write that schema.
#[derive(Debug)]
pub struct PreMigrationDatabase {
    pool: PgPool,
    name: String,
    admin_url: String,
    user_id: Uuid,
    connection_id: Uuid,
    contexts: HashMap<String, Uuid>,
}

impl PreMigrationDatabase {
    pub async fn create(settings: Settings) -> Self {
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

        let user_id = Uuid::new_v4();
        let connection_id = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "user" (id) VALUES ($1)"#)
            .bind(user_id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO integration_connection
               (id, user_id, provider_kind, status, created_at, updated_at)
             VALUES ($1, $2, 'Todoist', 'Validated', now(), now())",
        )
        .bind(connection_id)
        .bind(user_id)
        .execute(&pool)
        .await
        .unwrap();

        Self {
            pool,
            name,
            admin_url,
            user_id,
            connection_id,
            contexts: HashMap::new(),
        }
    }

    async fn begin(&self) -> Transaction<'_, Postgres> {
        let mut transaction = self.pool.begin().await.unwrap();
        set_audit_actor(
            &mut transaction,
            &AuditActor::User {
                via: AuditUserChannel::Web,
            },
        )
        .await;
        transaction
    }

    pub async fn add_context(&mut self, name: &str, source_id: &str, role: ContextRole) {
        let id = Uuid::new_v4();
        let note_id = Uuid::new_v4();
        let mut transaction = self.begin().await;
        sqlx::query(
            "INSERT INTO context
               (id, user_id, name, note_id, created_at, updated_at,
                binding_provider, binding_source_id, binding_mirrored, is_inbox)
             VALUES ($1, $2, $3, $4, now(), now(), 'Todoist', $5, true, $6)",
        )
        .bind(id)
        .bind(self.user_id)
        .bind(name)
        .bind(note_id)
        .bind(source_id)
        .bind(role == ContextRole::Inbox)
        .execute(&mut *transaction)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO note (id, context_id, body_enc, created_at, updated_at)
             VALUES ($1, $2, '\\x00', now(), now())",
        )
        .bind(note_id)
        .bind(id)
        .execute(&mut *transaction)
        .await
        .unwrap();
        transaction.commit().await.unwrap();
        self.contexts.insert(name.to_string(), id);
    }

    /// A Todoist task bound to the context `context`, to none without one
    pub async fn add_task(&self, title: &str, context: Option<&str>) {
        let item_id = Uuid::new_v4();
        let context_id = context.map(|name| self.contexts[name]);
        let mut transaction = self.begin().await;
        sqlx::query(
            "INSERT INTO third_party_item
               (id, source_id, kind, data_enc, created_at, updated_at, user_id,
                integration_connection_id)
             VALUES ($1, $2, 'TodoistItem', '\\x00', now(), now(), $3, $4)",
        )
        .bind(item_id)
        .bind(item_id.to_string())
        .bind(self.user_id)
        .bind(self.connection_id)
        .execute(&mut *transaction)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO task
               (id, title, status, priority, tags, is_recurring, created_at, due_at, user_id,
                source_item_id, sink_item_id, body_enc, context_id, kind, project)
             VALUES ($1, $2, 'Active', 4, '{}', false, now(), 'null', $3, $4, $4, '\\x00', $5,
                     'Todoist', 'Old name')",
        )
        .bind(Uuid::new_v4())
        .bind(title)
        .bind(self.user_id)
        .bind(item_id)
        .bind(context_id)
        .execute(&mut *transaction)
        .await
        .unwrap();
        transaction.commit().await.unwrap();
    }

    pub async fn migrate(&self) -> Result<(), String> {
        MIGRATOR.run(&self.pool).await.map_err(|err| match err {
            MigrateError::ExecuteMigration(err, _) => database_message(err),
            err => err.to_string(),
        })
    }

    pub async fn roll_back(&self) {
        MIGRATOR
            .undo(&self.pool, BEFORE_DROP_TASK_PROJECT)
            .await
            .unwrap();
    }

    pub async fn context_name_of(&self, title: &str) -> String {
        sqlx::query_scalar(
            "SELECT context.name FROM task JOIN context ON context.id = task.context_id
             WHERE task.title = $1",
        )
        .bind(title)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// `(title, project)` of every task, by title
    pub async fn task_projects(&self) -> Vec<(String, String)> {
        sqlx::query("SELECT title, project FROM task ORDER BY title")
            .fetch_all(&self.pool)
            .await
            .unwrap()
            .iter()
            .map(|row| (row.get("title"), row.get("project")))
            .collect()
    }

    /// `is_nullable` of the column `task.<column>`, `None` when there is no such column
    pub async fn task_column_nullability(&self, column: &str) -> Option<String> {
        sqlx::query_scalar(
            "SELECT is_nullable::TEXT FROM information_schema.columns
             WHERE table_name = 'task' AND column_name = $1",
        )
        .bind(column)
        .fetch_optional(&self.pool)
        .await
        .unwrap()
    }

    pub async fn destroy(self) {
        self.pool.close().await;
        let mut admin = PgConnection::connect(&self.admin_url).await.unwrap();
        admin
            .execute(sqlx::AssertSqlSafe(format!(
                r#"DROP DATABASE IF EXISTS "{}" WITH (FORCE)"#,
                self.name
            )))
            .await
            .unwrap();
    }
}

/// The message of the database alone: the rest of the error names a line of the Postgres sources
fn database_message(error: sqlx::Error) -> String {
    match error.as_database_error() {
        Some(error) => error.message().to_string(),
        None => error.to_string(),
    }
}

/// Delete the context row itself, which no user action does, and give the refusal of the database
pub async fn delete_context_row(app: &TestedApp, context_id: ContextId) -> Result<(), String> {
    sqlx::query("DELETE FROM context WHERE id = $1")
        .bind(context_id.0)
        .execute(&*app.repository.pool)
        .await
        .map(|_| ())
        .map_err(database_message)
}
