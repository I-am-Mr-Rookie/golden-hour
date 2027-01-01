use std::time::Duration;

use reqwest::{Client, Response, Url, header::HeaderValue};
use serde_json::Value;

use super::{AiError, env_text};

const OPENAI: &str = "https://api.openai.com/v1/responses";
const META: &str = "https://api.meta.ai/v1/responses";
const MAX_RESPONSE: usize = 96 * 1024;

#[derive(Clone)]
pub(super) struct Provider {
    pub(super) name: &'static str,
    pub(super) url: Url,
    pub(super) key: HeaderValue,
    pub(super) timeout: Duration,
    pub(super) benchmark: Option<HeaderValue>,
}

pub(super) fn http(https_only: bool) -> Result<Client, AiError> {
    Client::builder()
        .https_only(https_only)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(3))
        .build()
        .map_err(|_| AiError::new("AI HTTP client unavailable"))
}

impl Provider {
    pub(super) fn primary() -> Result<Self, AiError> {
        let base = env_text("OPENAI_BASE_URL")?;
        let marker = env_text("AI_BENCHMARK_RUN")?;
        let isolated_key = env_text("OPENAI_BENCHMARK_API_KEY")?;
        let paid_key = env_text("OPENAI_API_KEY")?;
        match (base, marker, isolated_key, paid_key) {
            (None, None, None, key) => Self::official("openai", key, OPENAI, 10),
            (Some(base), Some(marker), Some(key), None) => {
                if env_text("META_API_KEY")?.is_some() || env_text("META_MODEL")?.is_some() {
                    return Err(AiError::new("Benchmark mode cannot use paid providers"));
                }
                let url = benchmark_url(&base)?;
                if !(super::BudgetScope {
                    caller: &marker,
                    run: &marker,
                })
                .is_valid()
                {
                    return Err(AiError::new("Invalid benchmark run setting"));
                }
                let mut header = HeaderValue::from_str(&marker)
                    .map_err(|_| AiError::new("Invalid benchmark run setting"))?;
                header.set_sensitive(true);
                Ok(Self {
                    name: "openai",
                    url,
                    key: bearer(Some(key))?,
                    timeout: Duration::from_secs(10),
                    benchmark: Some(header),
                })
            }
            _ => Err(AiError::new("Invalid isolated benchmark configuration")),
        }
    }

    pub(super) fn meta(key: String) -> Result<Self, AiError> {
        Self::official("meta", Some(key), META, 15)
    }

    fn official(
        name: &'static str,
        key: Option<String>,
        url: &str,
        seconds: u64,
    ) -> Result<Self, AiError> {
        Ok(Self {
            name,
            url: url
                .parse()
                .map_err(|_| AiError::new("Invalid AI provider URL"))?,
            key: bearer(key)?,
            timeout: Duration::from_secs(seconds),
            benchmark: None,
        })
    }

    pub(super) async fn send(
        &self,
        http: &Client,
        body: &Value,
        count: bool,
        generation_timeout: Option<Duration>,
    ) -> Result<Value, Failure> {
        let mut url = self.url.clone();
        if count {
            url.set_path("/v1/responses/input_tokens");
        }
        let mut request = http
            .post(url)
            .header(reqwest::header::AUTHORIZATION, self.key.clone())
            .timeout(if count {
                Duration::from_secs(4)
            } else {
                generation_timeout.unwrap_or(self.timeout)
            })
            .json(body);
        if let Some(marker) = &self.benchmark {
            request = request.header("X-Benchmark-Run", marker.clone());
        }
        let response = request.send().await.map_err(network_failure)?;
        if self.benchmark.is_some()
            && response
                .headers()
                .get("X-Proxy-Source")
                .and_then(|value| value.to_str().ok())
                != Some("plan")
        {
            return Err(Failure::terminal(
                "AI benchmark did not use the subscription",
            ));
        }
        match response.status().as_u16() {
            200..=299 => bounded_json(response).await,
            402 | 429 => {
                let status = response.status().as_u16();
                let value = bounded_json(response).await.unwrap_or(Value::Null);
                let code = value["error"]["code"]
                    .as_str()
                    .or(value["error"]["type"].as_str());
                let cause = match (status, code) {
                    (_, Some("insufficient_quota" | "billing_hard_limit_reached"))
                    | (402, None) => RetryCause::NoCredit,
                    (429, Some("rate_limit_exceeded" | "rate_limit_error")) | (429, None) => {
                        RetryCause::RateLimit
                    }
                    _ => return Err(Failure::terminal("AI provider declined the request")),
                };
                // Reprice only a confirmed quota or rate rejection; an opaque 429 may be billable.
                Err(Failure {
                    message: "AI provider quota or rate limit",
                    cause: Some(cause),
                    unbilled: code.is_some() || status == 402,
                })
            }
            408 => Err(Failure::retry("AI timed out", RetryCause::Timeout)),
            500 | 502 | 503 | 504 => Err(Failure::retry(
                "AI provider unavailable",
                RetryCause::Unavailable,
            )),
            _ => Err(Failure::terminal("AI provider declined the request")),
        }
    }
}

fn benchmark_url(base: &str) -> Result<Url, AiError> {
    let invalid = || AiError::new("Invalid private benchmark base URL");
    let mut url: Url = base.parse().map_err(|_| invalid())?;
    if url.scheme() != "https"
        || matches!(
            url.host_str(),
            None | Some("api.openai.com" | "api.meta.ai")
        )
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path().trim_end_matches('/') != "/v1"
    {
        return Err(invalid());
    }
    url.set_path("/v1/responses");
    Ok(url)
}

fn bearer(raw: Option<String>) -> Result<HeaderValue, AiError> {
    let raw = raw.ok_or_else(|| AiError::new("AI is disabled: no server key"))?;
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(AiError::new("Invalid AI server key"));
    }
    let mut value = HeaderValue::from_str(&format!("Bearer {raw}"))
        .map_err(|_| AiError::new("Invalid AI server key"))?;
    value.set_sensitive(true);
    Ok(value)
}

pub(super) struct Failure {
    pub(super) message: &'static str,
    pub(super) cause: Option<RetryCause>,
    pub(super) unbilled: bool,
}

#[derive(Clone, Copy)]
pub(super) enum RetryCause {
    Timeout,
    Connection,
    Unavailable,
    RateLimit,
    NoCredit,
    OpenAiCap,
}

impl RetryCause {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Connection => "connection",
            Self::Unavailable => "unavailable",
            Self::RateLimit => "rate_limit",
            Self::NoCredit => "no_credit",
            Self::OpenAiCap => "openai_cap",
        }
    }
}

impl Failure {
    fn terminal(message: &'static str) -> Self {
        Self {
            message,
            cause: None,
            unbilled: false,
        }
    }

    fn retry(message: &'static str, cause: RetryCause) -> Self {
        Self {
            message,
            cause: Some(cause),
            unbilled: false,
        }
    }
}

fn network_failure(err: reqwest::Error) -> Failure {
    if err.is_timeout() {
        Failure::retry("AI timed out", RetryCause::Timeout)
    } else if err.is_connect() || err.is_body() || err.is_request() {
        Failure::retry("AI connection failed", RetryCause::Connection)
    } else {
        Failure::terminal("AI transport failed")
    }
}

async fn bounded_json(mut response: Response) -> Result<Value, Failure> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network_failure)? {
        if bytes.len() + chunk.len() > MAX_RESPONSE {
            return Err(Failure::terminal("AI response too large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| Failure::terminal("AI response was not JSON"))
}

#[cfg(test)]
mod tests {
    use axum::{Json, Router, http::HeaderMap, routing::post};
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn benchmark_sends_marker_and_requires_subscription_source() {
        assert!(benchmark_url("http://fixture.invalid/v1").is_err());
        assert!(benchmark_url("https://user@fixture.invalid/v1").is_err());
        assert!(benchmark_url("https://fixture.invalid/v1?token=fixture").is_err());
        assert!(benchmark_url("https://api.openai.com/v1").is_err());
        assert_eq!(
            benchmark_url("https://fixture.invalid/v1/").unwrap().path(),
            "/v1/responses"
        );
        let app = Router::new().route(
            "/v1/responses",
            post(|headers: HeaderMap| async move {
                assert_eq!(headers["X-Benchmark-Run"], "synthetic");
                assert_eq!(headers["Authorization"], "Bearer synthetic-key");
                ([("X-Proxy-Source", "paid")], Json(json!({})))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let provider = Provider {
            name: "openai",
            url: format!("http://{}/v1/responses", listener.local_addr().unwrap())
                .parse()
                .unwrap(),
            key: bearer(Some("synthetic-key".into())).unwrap(),
            timeout: Duration::from_secs(2),
            benchmark: Some(HeaderValue::from_static("synthetic")),
        };
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let failure = provider
            .send(&http(false).unwrap(), &Value::Null, false, None)
            .await
            .expect_err("reject non-subscription response");
        assert_eq!(failure.message, "AI benchmark did not use the subscription");
        assert!(failure.cause.is_none());
    }
}
