use pretty_assertions::assert_eq;
use rstest::*;

use universal_inbox_api::configuration::Settings;

use crate::common::{settings, test_db};

#[rstest]
#[tokio::test]
async fn test_pool_connections_carry_the_configured_session_settings(mut settings: Settings) {
    settings.database.lock_timeout_in_milliseconds = 1_234;
    settings.database.statement_timeout_in_milliseconds = 56_789;
    let db = test_db::acquire(&mut settings.database).await;

    let session_settings: Vec<(String, String)> = sqlx::query_as(
        "SELECT name, setting FROM pg_settings WHERE name IN ('default_transaction_isolation', 'lock_timeout', 'statement_timeout') ORDER BY name",
    )
    .fetch_all(&*db.pool)
    .await
    .unwrap();

    assert_eq!(
        session_settings,
        [
            ("default_transaction_isolation", "read committed"),
            ("lock_timeout", "1234"),
            ("statement_timeout", "56789"),
        ]
        .map(|(name, setting)| (name.to_string(), setting.to_string()))
    );
}
