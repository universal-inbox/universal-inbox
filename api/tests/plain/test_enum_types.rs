use std::collections::BTreeSet;

use pretty_assertions::assert_eq;
use rstest::*;
use strum::IntoEnumIterator;

use universal_inbox::{
    integration_connection::provider::IntegrationProviderKind,
    notification::NotificationSourceKind, task::TaskSourceKind,
    third_party::item::ThirdPartyItemKind,
};

use crate::common::{db_connection, test_db::TestDb};

#[derive(Debug, PartialEq)]
struct LabelDifference {
    missing_in_postgres: BTreeSet<String>,
    missing_in_rust: BTreeSet<String>,
}

fn labels<T: IntoEnumIterator + ToString>() -> BTreeSet<String> {
    T::iter().map(|value| value.to_string()).collect()
}

fn integration_connection_config_labels() -> BTreeSet<String> {
    IntegrationProviderKind::iter()
        .map(|kind| {
            serde_json::to_value(kind.default_integration_connection_config()).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

#[rstest]
#[case::third_party_item_kind("third_party_item_kind", labels::<ThirdPartyItemKind>())]
#[case::integration_provider_kind("integration_provider_kind", labels::<IntegrationProviderKind>())]
#[case::integration_connection_config_kind(
    "integration_connection_config_kind",
    integration_connection_config_labels()
)]
#[case::notification_source_kind("notification_source_kind", labels::<NotificationSourceKind>())]
#[case::task_kind("task_kind", labels::<TaskSourceKind>())]
#[tokio::test]
async fn test_rust_enum_matches_postgres_enum_type(
    #[case] postgres_type: &str,
    #[case] rust_labels: BTreeSet<String>,
    #[future] db_connection: TestDb,
) {
    let db = db_connection.await;
    let postgres_labels: BTreeSet<String> = sqlx::query_scalar(
        "SELECT enumlabel::text FROM pg_enum JOIN pg_type ON pg_type.oid = pg_enum.enumtypid WHERE pg_type.typname = $1",
    )
    .bind(postgres_type)
    .fetch_all(&*db.pool)
    .await
    .unwrap()
    .into_iter()
    .collect();

    assert_eq!(
        LabelDifference {
            missing_in_postgres: rust_labels.difference(&postgres_labels).cloned().collect(),
            missing_in_rust: postgres_labels.difference(&rust_labels).cloned().collect(),
        },
        LabelDifference {
            missing_in_postgres: BTreeSet::new(),
            missing_in_rust: BTreeSet::new(),
        },
        "Rust labels and the Postgres enum type {postgres_type} differ"
    );
}
