//! HTTP client of the integrations.

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use async_trait::async_trait;
use format_serde_error::SerdeError;
use http::{Extensions, HeaderMap};
use reqwest_middleware::{
    ClientBuilder, ClientWithMiddleware, Error as MiddlewareError, Extension, Middleware, Next,
};
// Use the reqwest version re-exported by reqwest-middleware (reqwest 0.13)
// to ensure type compatibility with the middleware client.
// The workspace `reqwest` dep is 0.12, used by openidconnect, opentelemetry, etc.
use reqwest_middleware::reqwest::{IntoUrl, Request, Response, StatusCode};
use reqwest_retry::{
    Jitter, RetryTransientMiddleware, Retryable, RetryableStrategy, default_on_request_failure,
    default_on_request_success, policies::ExponentialBackoff,
};
use reqwest_tracing::{
    DisableOtelPropagation, OtelPathNames, SpanBackendWithUrl, TracingMiddleware,
};
use serde::{Serialize, de::DeserializeOwned};
use thiserror::Error;

use crate::error::IntegrationError;

/// User agent of every outbound request. It names the service, not this crate.
pub static APP_USER_AGENT: &str = concat!("universal-inbox-api/", env!("CARGO_PKG_VERSION"));

/// Why an HTTP call failed.
#[derive(Error, Debug)]
pub enum ApiClientError {
    /// The request could not be sent, or the server answered with an error status.
    #[error("Network error: {0}")]
    NetworkError(#[from] reqwest_middleware::reqwest::Error),

    /// The server asked to slow down.
    #[error("Rate limit exceeded: {message}")]
    RateLimitError {
        /// What the server answered.
        message: String,
    },

    /// A middleware of the client failed.
    #[error("Middleware error: {0}")]
    MiddlewareError(#[from] MiddlewareError),

    /// The response is not the expected JSON.
    #[error("Json parsing error: {0}")]
    JsonParsingError(#[from] SerdeError),

    #[error(
        "Upstream returned non-JSON response ({content_type}, status {status}). \
         The service may be temporarily unavailable. First bytes: {body_preview}"
    )]
    /// The response is not JSON at all, typically an HTML error page.
    NonJsonResponse {
        /// HTTP status of the response.
        status: u16,
        /// Content type of the response, `<missing>` without one.
        content_type: String,
        /// First characters of the body.
        body_preview: String,
    },

    /// Any other failure.
    #[error(transparent)]
    Unexpected(#[from] anyhow::Error),
}

impl ApiClientError {
    /// A [`RateLimitError`](Self::RateLimitError) with this message.
    pub fn rate_limit_error(message: String) -> Self {
        Self::RateLimitError { message }
    }

    /// The error of a response `input` that is not the expected JSON.
    pub fn from_json_serde_error(serde_error: serde_json::Error, input: String) -> Self {
        ApiClientError::JsonParsingError(SerdeError::new(input.clone(), serde_error))
    }
}

/// Detects rate limits from HTTP responses.
pub trait RateLimitDetector: Send + Sync {
    /// Check if the response indicates a rate limit
    fn is_rate_limit_response(&self, response: &Response) -> bool;
}

/// Reads a 429 status as a rate limit.
#[derive(Debug, Clone)]
pub struct DefaultRateLimitDetector;

impl RateLimitDetector for DefaultRateLimitDetector {
    fn is_rate_limit_response(&self, response: &Response) -> bool {
        response.status() == StatusCode::TOO_MANY_REQUESTS
    }
}

struct RateLimitRetryableStrategy {
    rate_limit_detector: Arc<dyn RateLimitDetector>,
}

impl RetryableStrategy for RateLimitRetryableStrategy {
    fn handle(&self, res: &Result<Response, reqwest_middleware::Error>) -> Option<Retryable> {
        match res {
            Ok(success) if self.rate_limit_detector.is_rate_limit_response(success) => {
                Some(Retryable::Transient)
            }
            // otherwise fallback on default retry behavior
            Ok(success) => default_on_request_success(success),
            // but maybe retry a request failure
            Err(error) => default_on_request_failure(error),
        }
    }
}

/// Client whose connections several [`ApiClient`]s can share.
pub type HttpClient = reqwest_middleware::reqwest::Client;

/// Builds a client sending `default_headers` and [`APP_USER_AGENT`] with each request.
pub fn build_http_client(default_headers: HeaderMap) -> Result<HttpClient, IntegrationError> {
    Ok(HttpClient::builder()
        .default_headers(default_headers)
        .user_agent(APP_USER_AGENT)
        .build()
        .context("Cannot build client")?)
}

struct RequestHeadersMiddleware(HeaderMap);

#[async_trait]
impl Middleware for RequestHeadersMiddleware {
    async fn handle(
        &self,
        mut req: Request,
        extensions: &mut Extensions,
        next: Next<'_>,
    ) -> reqwest_middleware::Result<Response> {
        req.headers_mut().extend(self.0.clone());
        next.run(req, extensions).await
    }
}

/// JSON client that traces each call and retries the transient failures.
pub struct ApiClient {
    rate_limit_detector: Arc<dyn RateLimitDetector>,
    client: ClientWithMiddleware,
}

struct JsonBody {
    status: u16,
    content_type: Option<String>,
    body: String,
}

impl JsonBody {
    fn parse_json<R: DeserializeOwned>(self) -> Result<R, ApiClientError> {
        let body = self.body;
        let content_type = self.content_type.as_deref();
        let looks_like_json = content_type
            .map(|ct| ct.contains("json"))
            .unwrap_or_else(|| {
                // No content-type: fall back to sniffing the body, trimming whitespace.
                let trimmed = body.trim_start();
                trimmed.starts_with('{') || trimmed.starts_with('[')
            });

        if !looks_like_json {
            let body_preview: String = body.chars().take(200).collect();
            return Err(ApiClientError::NonJsonResponse {
                status: self.status,
                content_type: content_type.unwrap_or("<missing>").to_string(),
                body_preview,
            });
        }

        serde_json::from_str(&body).map_err(|err| ApiClientError::from_json_serde_error(err, body))
    }
}

impl ApiClient {
    /// Builds a client that reads a 429 status as a rate limit. `known_paths` are the URL templates
    /// naming the spans; retries stop after `max_retry_duration` (none when it is zero).
    pub fn build<Paths, Path>(
        default_headers: HeaderMap,
        known_paths: Paths,
        max_retry_duration: Duration,
    ) -> Result<Self, IntegrationError>
    where
        Paths: IntoIterator<Item = Path>,
        Path: Into<String>,
    {
        ApiClient::with_rate_limit_detector(
            default_headers,
            known_paths,
            max_retry_duration,
            Arc::new(DefaultRateLimitDetector),
        )
    }

    /// Same as [`build`](Self::build), with another way to detect rate limits.
    pub fn with_rate_limit_detector<Paths, Path>(
        default_headers: HeaderMap,
        known_paths: Paths,
        max_retry_duration: Duration,
        rate_limit_detector: Arc<dyn RateLimitDetector>,
    ) -> Result<Self, IntegrationError>
    where
        Paths: IntoIterator<Item = Path>,
        Path: Into<String>,
    {
        Self::from_http_client(
            build_http_client(default_headers)?,
            None,
            known_paths,
            max_retry_duration,
            rate_limit_detector,
        )
    }

    /// Build a client on top of `http_client`, so that its connections are shared with the other
    /// clients built on it. `request_headers` (typically credentials) are added to each request.
    pub fn with_http_client<Paths, Path>(
        http_client: HttpClient,
        request_headers: HeaderMap,
        known_paths: Paths,
        max_retry_duration: Duration,
    ) -> Result<Self, IntegrationError>
    where
        Paths: IntoIterator<Item = Path>,
        Path: Into<String>,
    {
        Self::from_http_client(
            http_client,
            Some(request_headers),
            known_paths,
            max_retry_duration,
            Arc::new(DefaultRateLimitDetector),
        )
    }

    fn from_http_client<Paths, Path>(
        http_client: HttpClient,
        request_headers: Option<HeaderMap>,
        known_paths: Paths,
        max_retry_duration: Duration,
        rate_limit_detector: Arc<dyn RateLimitDetector>,
    ) -> Result<Self, IntegrationError>
    where
        Paths: IntoIterator<Item = Path>,
        Path: Into<String>,
    {
        let mut client_builder = ClientBuilder::new(http_client)
            .with_init(Extension(
                OtelPathNames::known_paths(known_paths).context("Cannot build Otel path names")?,
            ))
            .with_init(Extension(DisableOtelPropagation));

        // Before the retry middleware, so that a retried request keeps the headers
        if let Some(request_headers) = request_headers {
            client_builder = client_builder.with(RequestHeadersMiddleware(request_headers));
        }

        if max_retry_duration.as_secs() > 0 {
            let rate_limit_retry_policy = ExponentialBackoff::builder()
                .retry_bounds(Duration::from_secs(1), Duration::from_secs(60))
                .jitter(Jitter::Bounded)
                .base(2)
                .build_with_total_retry_duration(max_retry_duration);
            let rate_limit_retry_middleware =
                RetryTransientMiddleware::new_with_policy_and_strategy(
                    rate_limit_retry_policy,
                    RateLimitRetryableStrategy {
                        rate_limit_detector: rate_limit_detector.clone(),
                    },
                );

            client_builder = client_builder.with(rate_limit_retry_middleware);
        }

        client_builder = client_builder.with(TracingMiddleware::<SpanBackendWithUrl>::new());

        Ok(Self {
            rate_limit_detector,
            client: client_builder.build(),
        })
    }

    async fn handle_response(
        &self,
        response: Result<Response, reqwest_middleware::Error>,
    ) -> Result<JsonBody, ApiClientError> {
        let response = response.map_err(ApiClientError::MiddlewareError)?;

        if self.rate_limit_detector.is_rate_limit_response(&response) {
            return Err(ApiClientError::rate_limit_error(
                "Too many requests".to_string(),
            ));
        }

        let response = response
            .error_for_status()
            .map_err(ApiClientError::NetworkError)?;

        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get(reqwest_middleware::reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body = response
            .text()
            .await
            .map_err(ApiClientError::NetworkError)?;

        Ok(JsonBody {
            status,
            content_type,
            body,
        })
    }

    /// Sends a GET request and parses the JSON response.
    pub async fn get<R: DeserializeOwned, U: IntoUrl>(&self, url: U) -> Result<R, ApiClientError> {
        let response = self
            .handle_response(self.client.get(url).send().await)
            .await?;
        response.parse_json()
    }

    /// Sends a POST request and parses the JSON response.
    pub async fn post<R: DeserializeOwned, U: IntoUrl, T: Serialize + ?Sized>(
        &self,
        url: U,
        request_body: Option<&T>,
    ) -> Result<R, ApiClientError> {
        let mut response_builder = self.client.post(url);
        if let Some(body) = request_body {
            response_builder = response_builder.json(body);
        }
        let response = response_builder.send().await;
        self.handle_response(response).await?.parse_json()
    }

    /// Sends a POST request and ignores the response body.
    pub async fn post_no_response<U: IntoUrl, T: Serialize + ?Sized>(
        &self,
        url: U,
        request_body: Option<&T>,
    ) -> Result<(), ApiClientError> {
        let mut response_builder = self.client.post(url);
        if let Some(body) = request_body {
            response_builder = response_builder.json(body);
        }
        let response = response_builder.send().await;

        self.handle_response(response).await?;

        Ok(())
    }

    /// Sends a form as a POST request and parses the JSON response.
    pub async fn post_form<R: DeserializeOwned, U: IntoUrl, T: Serialize + ?Sized>(
        &self,
        url: U,
        request_body: &T,
    ) -> Result<R, ApiClientError> {
        self.handle_response(self.client.post(url).form(request_body).send().await)
            .await?
            .parse_json()
    }

    /// Sends a PATCH request and parses the JSON response.
    pub async fn patch<R: DeserializeOwned, U: IntoUrl, T: Serialize + ?Sized>(
        &self,
        url: U,
        request_body: Option<&T>,
    ) -> Result<R, ApiClientError> {
        let mut response_builder = self.client.patch(url);
        if let Some(body) = request_body {
            response_builder = response_builder.json(body);
        }
        let response = response_builder.send().await;
        self.handle_response(response).await?.parse_json()
    }

    /// Sends a PATCH request and ignores the response body.
    pub async fn patch_no_response<U: IntoUrl, T: Serialize + ?Sized>(
        &self,
        url: U,
        request_body: Option<&T>,
    ) -> Result<(), ApiClientError> {
        let mut response_builder = self.client.patch(url);
        if let Some(body) = request_body {
            response_builder = response_builder.json(body);
        }
        let response = response_builder.send().await;

        self.handle_response(response).await?;

        Ok(())
    }

    /// Sends a PUT request and parses the JSON response.
    pub async fn put<R: DeserializeOwned, U: IntoUrl, T: Serialize + ?Sized>(
        &self,
        url: U,
        request_body: Option<&T>,
    ) -> Result<R, ApiClientError> {
        let mut response_builder = self.client.put(url);
        if let Some(body) = request_body {
            response_builder = response_builder.json(body);
        }
        let response = response_builder.send().await;
        self.handle_response(response).await?.parse_json()
    }

    /// Sends a PUT request and ignores the response body.
    pub async fn put_no_response<U: IntoUrl, T: Serialize + ?Sized>(
        &self,
        url: U,
        request_body: Option<&T>,
    ) -> Result<(), ApiClientError> {
        let mut response_builder = self.client.put(url);
        if let Some(body) = request_body {
            response_builder = response_builder.json(body);
        }
        let response = response_builder.send().await;

        self.handle_response(response).await?;

        Ok(())
    }

    /// Sends a DELETE request and ignores the response body.
    pub async fn delete_no_response<U: IntoUrl>(&self, url: U) -> Result<(), ApiClientError> {
        let response = self.client.delete(url).send().await;

        self.handle_response(response).await?;

        Ok(())
    }
}

#[cfg(test)]
mod tests_api_error {
    use super::*;
    use rstest::*;
    use tokio::{io::AsyncReadExt, net::TcpListener};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    // Mock rate limit detector for testing
    #[derive(Debug)]
    struct MockRateLimitDetector {
        should_trigger: bool,
    }

    impl RateLimitDetector for MockRateLimitDetector {
        fn is_rate_limit_response(&self, _response: &Response) -> bool {
            self.should_trigger
        }
    }

    #[fixture]
    async fn mock_server() -> MockServer {
        MockServer::start().await
    }

    async fn mock_api_call(mock_server: &MockServer, response_status: u16) {
        let response = if response_status == 200 {
            ResponseTemplate::new(response_status).set_body_json(serde_json::json!({
                "message": "Success"
            }))
        } else {
            ResponseTemplate::new(response_status).set_body_string("Error")
        };
        Mock::given(method("GET"))
            .and(path("/"))
            .respond_with(response)
            .mount(mock_server)
            .await;
    }

    #[tokio::test]
    async fn test_http_client_speaks_tls() {
        const TLS_HANDSHAKE: u8 = 0x16;
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("https://{}/", server.local_addr().unwrap());
        let client = build_http_client(HeaderMap::new()).unwrap();

        let first_byte = async {
            let (mut connection, _) = server.accept().await.unwrap();
            connection.read_u8().await.unwrap()
        };

        tokio::select! {
            first_byte = first_byte => assert_eq!(first_byte, TLS_HANDSHAKE),
            response = client.get(url).send() => panic!("no TLS handshake: {response:?}"),
        }
    }

    #[rstest]
    #[tokio::test]
    async fn test_api_client_with_default_detector(#[future] mock_server: MockServer) {
        let mock_server = mock_server.await;
        mock_api_call(&mock_server, 200).await;
        let url = format!("{}/", mock_server.uri());
        let api_client =
            ApiClient::build(HeaderMap::new(), vec![url.clone()], Duration::from_secs(1)).unwrap();

        let result: Result<serde_json::Value, ApiClientError> = api_client.get(url).await;
        println!("Result: {:?}", result);
        assert!(result.is_ok());
    }

    #[rstest]
    #[tokio::test]
    async fn test_api_client_rate_limited(#[future] mock_server: MockServer) {
        let mock_server = mock_server.await;
        mock_api_call(&mock_server, 429).await;
        let url = format!("{}/", mock_server.uri());
        let api_client =
            ApiClient::build(HeaderMap::new(), vec![url.clone()], Duration::from_secs(1)).unwrap();

        let result: Result<serde_json::Value, ApiClientError> = api_client.get(url).await;
        assert!(matches!(result, Err(ApiClientError::RateLimitError { .. })));
    }

    #[rstest]
    #[tokio::test]
    async fn test_api_client_network_error(#[future] mock_server: MockServer) {
        let mock_server = mock_server.await;
        mock_api_call(&mock_server, 500).await;
        let url = format!("{}/", mock_server.uri());
        let api_client =
            ApiClient::build(HeaderMap::new(), vec![url.clone()], Duration::from_secs(1)).unwrap();

        let result: Result<serde_json::Value, ApiClientError> = api_client.get(url).await;
        assert!(matches!(result, Err(ApiClientError::NetworkError(_))));
    }

    #[rstest]
    #[tokio::test]
    async fn test_custom_rate_limit_detector(#[future] mock_server: MockServer) {
        // Test with a detector that never triggers
        let non_triggering_detector = MockRateLimitDetector {
            should_trigger: false,
        };
        let mock_server = mock_server.await;
        mock_api_call(&mock_server, 429).await;
        let url = format!("{}/", mock_server.uri());
        let api_client = ApiClient::with_rate_limit_detector(
            HeaderMap::new(),
            vec![url.clone()],
            Duration::from_secs(1),
            Arc::new(non_triggering_detector),
        )
        .unwrap();

        let result: Result<serde_json::Value, ApiClientError> = api_client.get(url).await;
        assert!(matches!(result, Err(ApiClientError::NetworkError(_))));
    }
}
