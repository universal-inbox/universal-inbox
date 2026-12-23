use cucumber::{then, when};
use pretty_assertions::assert_eq;
use reqwest::Client;

use universal_inbox::SuccessResponse;

use crate::{
    helpers::{
        integration_connection::count_oauth_credentials,
        user::{
            delete_current_user_response, get_current_user, get_current_user_response,
            rows_owned_by,
        },
    },
    world::{ApiWorld, Response},
};

#[then(
    "my account owns data in the tables of audit events, API tokens, integration connections, notifications, Slack bridge actions and third-party items"
)]
async fn my_account_owns_data_in_every_table(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let owned = rows_owned_by(app, user_id).await;
    for table in [
        "audit_event.user_id",
        "authentication_token.user_id",
        "integration_connection.user_id",
        "notification.user_id",
        "slack_bridge_pending_action.user_id",
        "third_party_item.user_id",
    ] {
        assert!(owned[table] > 0, "{table} should have been seeded");
    }
}

#[when("I delete my account, confirming with my email address")]
async fn i_delete_my_account_with_my_email(world: &mut ApiWorld) {
    let email = world.my_email().expose().to_string();
    delete_my_account(world, &email).await;
}

#[when(expr = "I delete my account, confirming with {string}")]
async fn i_delete_my_account_confirming_with(world: &mut ApiWorld, confirmation: String) {
    delete_my_account(world, &confirmation).await;
}

async fn delete_my_account(world: &mut ApiWorld, confirmation: &str) {
    let client = world.client();
    let app = world.app.get().await;
    let response = delete_current_user_response(&client, app, confirmation).await;
    world.http.record(Response::read(response).await);
}

#[when(expr = "a visitor who is not signed in deletes an account, confirming with {string}")]
async fn a_visitor_deletes_an_account(world: &mut ApiWorld, confirmation: String) {
    let app = world.app.get().await;
    let response = delete_current_user_response(&Client::new(), app, &confirmation).await;
    world.http.record(Response::read(response).await);
}

#[then("the app says the deletion succeeded")]
fn the_app_says_the_deletion_succeeded(world: &mut ApiWorld) {
    let body: SuccessResponse = world.http.last().json();
    assert!(body.success);
}

#[then("no data of my account is left, nor any stored credential")]
async fn no_data_of_my_account_is_left(world: &mut ApiWorld) {
    let user_id = world.user().id;
    let app = world.app.get().await;
    let owned = rows_owned_by(app, user_id).await;
    assert!(
        owned.values().all(|count| *count == 0),
        "some user data survived the account deletion: {owned:?}"
    );
    assert_eq!(count_oauth_credentials(app).await, 0);
}

#[then("my session no longer works")]
async fn my_session_no_longer_works(world: &mut ApiWorld) {
    let client = world.client();
    let app = world.app.get().await;
    let response = get_current_user_response(&client, app).await;
    assert_eq!(response.status(), 401);
}

#[then("my account is still there")]
async fn my_account_is_still_there(world: &mut ApiWorld) {
    let client = world.client();
    let expected = world.user().id;
    let app = world.app.get().await;
    assert_eq!(get_current_user(&client, app).await.id, expected);
}
