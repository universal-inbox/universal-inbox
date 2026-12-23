use uuid::Uuid;

use universal_inbox::{task::TaskId, third_party::item::ThirdPartyItemId, user::UserId};

use crate::helpers::TestedApp;

pub async fn set_stored_access_token(
    app: &TestedApp,
    integration_connection_id: Uuid,
    encrypted_access_token: Vec<u8>,
) {
    sqlx::query(
        "UPDATE oauth_credential SET encrypted_access_token = $1 WHERE integration_connection_id = $2",
    )
    .bind(encrypted_access_token)
    .bind(integration_connection_id)
    .execute(&*app.repository.pool)
    .await
    .unwrap();
}

pub async fn stored_access_token(app: &TestedApp, integration_connection_id: Uuid) -> Vec<u8> {
    sqlx::query_scalar(
        "SELECT encrypted_access_token FROM oauth_credential WHERE integration_connection_id = $1",
    )
    .bind(integration_connection_id)
    .fetch_one(&*app.repository.pool)
    .await
    .unwrap()
}

pub async fn stored_raw_token_response(
    app: &TestedApp,
    integration_connection_id: Uuid,
) -> Vec<u8> {
    sqlx::query_scalar(
        "SELECT raw_token_response_enc FROM oauth_credential WHERE integration_connection_id = $1",
    )
    .bind(integration_connection_id)
    .fetch_one(&*app.repository.pool)
    .await
    .unwrap()
}

pub async fn stored_third_party_item_data(app: &TestedApp, id: ThirdPartyItemId) -> Vec<u8> {
    sqlx::query_scalar("SELECT data_enc FROM third_party_item WHERE id = $1")
        .bind(id.0)
        .fetch_one(&*app.repository.pool)
        .await
        .unwrap()
}

pub async fn stored_task_body_and_search_vector(
    app: &TestedApp,
    task_id: TaskId,
) -> (Vec<u8>, String) {
    sqlx::query_as("SELECT body_enc, title_project_tags_tsv::TEXT AS tsv FROM task WHERE id = $1")
        .bind(task_id.0)
        .fetch_one(&*app.repository.pool)
        .await
        .unwrap()
}

pub async fn stored_email(app: &TestedApp, user_id: UserId) -> (Vec<u8>, String) {
    sqlx::query_as(r#"SELECT email_enc, email_hash FROM "user" WHERE id = $1"#)
        .bind(user_id.0)
        .fetch_one(&*app.repository.pool)
        .await
        .unwrap()
}
