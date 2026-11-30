use crate::helpers::migration::PreMigrationDatabase;

#[derive(Debug, Default)]
pub struct TaskMigration {
    pub database: Option<PreMigrationDatabase>,
    pub outcome: Option<Result<(), String>>,
    pub refusal: Option<String>,
}
