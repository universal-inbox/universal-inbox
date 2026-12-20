use chrono::Utc;
use cucumber::{given, then};
use pretty_assertions::assert_eq;
use secrecy::SecretBox;
use serde_json::{Value, json};

use universal_inbox::billing::{
    FREE_PLAN_CONTEXT_LIMIT_CODE, Plan, StripePriceId, SubscriptionStatus, UserSubscription,
};
use universal_inbox_api::{
    billing::repository::BillingRepository,
    configuration::{
        BillingSettings, FreePlanSettings, StripeApiKey, StripePublishableKey, StripeWebhookSecret,
    },
};

use crate::world::ApiWorld;

#[given("the Free plan limits the contexts")]
fn the_free_plan_limits_the_contexts(world: &mut ApiWorld) {
    world.app.configure().settings.application.billing = Some(BillingSettings {
        stripe_secret_key: SecretBox::new(Box::new(StripeApiKey("sk_test_unused".to_string()))),
        stripe_publishable_key: StripePublishableKey("pk_test_unused".to_string()),
        stripe_webhook_signing_secret: SecretBox::new(Box::new(StripeWebhookSecret(
            "whsec_unused".to_string(),
        ))),
        stripe_price_id: StripePriceId("price_test".to_string()),
        free_plan: FreePlanSettings::default(),
    });
}

#[given("I am on the Paid plan")]
async fn i_am_on_the_paid_plan(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let subscription = UserSubscription {
        plan: Plan::Paid,
        status: SubscriptionStatus::Active,
        ..UserSubscription::carry_forward(user_id, None, Utc::now())
    };
    let mut transaction = app.repository.begin().await.unwrap();
    app.repository
        .upsert_user_subscription(&mut transaction, &subscription)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
}

#[then(expr = "the app answers 402, asking to upgrade past {int} active contexts")]
fn the_app_asks_to_upgrade(world: &mut ApiWorld, limit: u32) {
    let response = world.http.last();
    assert_eq!(response.status.as_u16(), 402);
    let body = response.json::<Value>();
    assert_eq!(body["code"], FREE_PLAN_CONTEXT_LIMIT_CODE);
    assert_eq!(
        body["details"],
        json!({ "current_plan": "free", "limit": limit, "usage": limit })
    );
}
