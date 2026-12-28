use cucumber::{given, then, when};
use pretty_assertions::assert_eq;

use crate::{
    common::settings,
    helpers::{
        migration::{ContextRole, PreMigrationDatabase, delete_context_row},
        user::rows_owned_by,
    },
    steps::todoist_project_contexts::context_named,
    world::ApiWorld,
};

fn database(world: &ApiWorld) -> &PreMigrationDatabase {
    world
        .task_migration
        .database
        .as_ref()
        .expect("The scenario has no database from before the migration")
}

#[given("the database is as it was before tasks lost their project name")]
async fn the_database_before_the_migration(world: &mut ApiWorld) {
    world.task_migration.database = Some(PreMigrationDatabase::create(settings()).await);
}

async fn add_context(world: &mut ApiWorld, name: String, source_id: String, role: ContextRole) {
    world
        .task_migration
        .database
        .as_mut()
        .expect("The scenario has no database from before the migration")
        .add_context(&name, &source_id, role)
        .await;
}

#[given(expr = "it holds my inbox {string} of the Todoist project {string}")]
async fn it_holds_my_inbox(world: &mut ApiWorld, name: String, source_id: String) {
    add_context(world, name, source_id, ContextRole::Inbox).await;
}

#[given(expr = "it holds my context {string} of the Todoist project {string}")]
async fn it_holds_my_context(world: &mut ApiWorld, name: String, source_id: String) {
    add_context(world, name, source_id, ContextRole::Project).await;
}

#[given(expr = "it holds my task {string}, bound to the context {string}")]
async fn it_holds_a_bound_task(world: &mut ApiWorld, title: String, context: String) {
    database(world).add_task(&title, Some(&context)).await;
}

#[given(expr = "it holds my task {string}, bound to no context")]
async fn it_holds_an_unbound_task(world: &mut ApiWorld, title: String) {
    database(world).add_task(&title, None).await;
}

#[when("the database is migrated")]
async fn the_database_is_migrated(world: &mut ApiWorld) {
    world.task_migration.outcome = Some(database(world).migrate().await);
}

#[when("the migration is rolled back")]
async fn the_migration_is_rolled_back(world: &mut ApiWorld) {
    assert_eq!(world.task_migration.outcome, Some(Ok(())));
    database(world).roll_back().await;
}

#[then(expr = "the migration fails with {string}")]
fn the_migration_fails(world: &mut ApiWorld, error: String) {
    assert_eq!(world.task_migration.outcome, Some(Err(error)));
}

#[then(expr = "the migrated task {string} is in the context {string}")]
async fn the_migrated_task_is_in(world: &mut ApiWorld, title: String, context: String) {
    assert_eq!(world.task_migration.outcome, Some(Ok(())));
    assert_eq!(database(world).context_name_of(&title).await, context);
}

#[then("tasks have no project column any more, and must have a context")]
async fn tasks_have_no_project_column(world: &mut ApiWorld) {
    let database = database(world);
    assert_eq!(database.task_column_nullability("project").await, None);
    assert_eq!(
        database.task_column_nullability("context_id").await,
        Some("NO".to_string())
    );
}

#[then(
    expr = "the task {string} has the project {string}, and the task {string} the project {string}"
)]
async fn the_tasks_have_their_projects(
    world: &mut ApiWorld,
    first: String,
    first_project: String,
    second: String,
    second_project: String,
) {
    assert_eq!(
        database(world).task_projects().await,
        vec![(first, first_project), (second, second_project)]
    );
}

#[then("the database can be migrated again")]
async fn the_database_can_be_migrated_again(world: &mut ApiWorld) {
    assert_eq!(database(world).migrate().await, Ok(()));
}

#[when(expr = "the context {string} is removed from the database")]
async fn the_context_is_removed(world: &mut ApiWorld, name: String) {
    let context = context_named(world, &name).await;
    let app = world.app.get().await;
    world.task_migration.refusal = delete_context_row(app, context.id).await.err();
}

#[then(expr = "the database refuses it with {string}")]
fn the_database_refuses(world: &mut ApiWorld, error: String) {
    assert_eq!(world.task_migration.refusal, Some(error));
}

#[then("my account owns tasks and contexts")]
async fn my_account_owns_tasks_and_contexts(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let owned = rows_owned_by(app, user_id).await;
    for table in ["task.user_id", "context.user_id"] {
        assert!(owned[table] > 0, "{table} should have been seeded");
    }
}
