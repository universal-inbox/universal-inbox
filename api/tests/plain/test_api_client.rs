use std::time::Duration;

use http::{HeaderMap, HeaderValue};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path},
};

use universal_inbox_api::utils::api::{APP_USER_AGENT, ApiClient, HttpClient, build_http_client};

fn client_of(http_client: &HttpClient, authorization: &str) -> ApiClient {
    let mut headers = HeaderMap::new();
    headers.insert(
        "authorization",
        HeaderValue::from_str(authorization).unwrap(),
    );
    ApiClient::with_http_client(
        http_client.clone(),
        headers,
        Vec::<String>::new(),
        Duration::from_secs(10),
    )
    .unwrap()
}

#[tokio::test]
async fn test_clients_sharing_an_http_client_keep_their_own_headers_on_retries() {
    let server = MockServer::start().await;
    for token in ["token-a", "token-b"] {
        Mock::given(method("GET"))
            .and(path("/object"))
            .and(header("authorization", format!("Bearer {token}").as_str()))
            .and(header("notion-version", "2022-06-28"))
            .respond_with(ResponseTemplate::new(429))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/object"))
            .and(header("authorization", format!("Bearer {token}").as_str()))
            .and(header("notion-version", "2022-06-28"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "token": token })))
            .mount(&server)
            .await;
    }

    let mut default_headers = HeaderMap::new();
    default_headers.insert("notion-version", HeaderValue::from_static("2022-06-28"));
    let http_client = build_http_client(default_headers).unwrap();
    let client_a = client_of(&http_client, "Bearer token-a");
    let client_b = client_of(&http_client, "Bearer token-b");
    let url = format!("{}/object", server.uri());

    let (response_a, response_b): (Value, Value) = (
        client_a.get(url.clone()).await.unwrap(),
        client_b.get(url).await.unwrap(),
    );

    assert_eq!(response_a, json!({ "token": "token-a" }));
    assert_eq!(response_b, json!({ "token": "token-b" }));
}

#[test]
fn test_user_agent_names_the_api() {
    assert_eq!(
        APP_USER_AGENT,
        concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION"))
    );
}
