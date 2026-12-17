//! Thin HTTP client for the daemon's `/api/life/*` endpoints.
//!
//! Reads `LIBERADO_SERVER` (default `http://127.0.0.1:4201`) and `LIBERADO_API_TOKEN` once at
//! construction. Rejects origins with embedded userinfo and never follows redirects.

use std::time::Duration;

use serde_json::Value;

pub const API_BASE_ENV: &str = "LIBERADO_SERVER";
pub const API_TOKEN_ENV: &str = "LIBERADO_API_TOKEN";
pub const DEFAULT_API_BASE: &str = "http://127.0.0.1:4201";
const USER_AGENT: &str = "liberado-life-mcp/0.1.0";

#[derive(Debug)]
pub enum ClientError {
    Invalid(String),
    Http(u16, String),
    Transport(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(msg) => write!(f, "{msg}"),
            Self::Http(status, msg) => write!(f, "daemon HTTP {status}: {msg}"),
            Self::Transport(msg) => write!(f, "daemon transport error: {msg}"),
        }
    }
}

impl std::error::Error for ClientError {}

/// Validate and normalize the daemon origin URL. Rejects userinfo, paths, and queries.
pub fn resolve_api_base(from_env: Option<&str>) -> Result<String, ClientError> {
    let raw = from_env
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_API_BASE);
    let url = reqwest::Url::parse(raw).map_err(|err| {
        ClientError::Invalid(format!("invalid {API_BASE_ENV} URL '{raw}': {err}"))
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ClientError::Invalid(format!(
            "{API_BASE_ENV} scheme must be http or https, got '{}'",
            url.scheme()
        )));
    }
    if url.host_str().is_none() {
        return Err(ClientError::Invalid(format!(
            "{API_BASE_ENV} is missing a host"
        )));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ClientError::Invalid(format!(
            "{API_BASE_ENV} must not include userinfo; pass {API_TOKEN_ENV} instead"
        )));
    }
    if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
        return Err(ClientError::Invalid(format!(
            "{API_BASE_ENV} must be a bare origin with no path or query"
        )));
    }
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => Ok(format!("{}://{host}:{port}", url.scheme())),
        None => Ok(format!("{}://{host}", url.scheme())),
    }
}

#[derive(Clone)]
pub struct LifeClient {
    http: reqwest::Client,
    base: String,
    token: Option<String>,
}

impl LifeClient {
    pub fn new(base: String, token: Option<String>) -> Result<Self, ClientError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(USER_AGENT)
            .build()
            .map_err(|err| ClientError::Transport(err.to_string()))?;
        Ok(Self { http, base, token })
    }

    pub fn from_process_env() -> Result<Self, ClientError> {
        let base = resolve_api_base(std::env::var(API_BASE_ENV).ok().as_deref())?;
        let token = std::env::var(API_TOKEN_ENV)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        Self::new(base, token)
    }

    pub async fn get_json(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Value, ClientError> {
        let url = format!("{}{path}", self.base);
        let mut req = self.http.get(&url);
        if !query.is_empty() {
            req = req.query(query);
        }
        self.send(req).await
    }

    pub async fn post_json(&self, path: &str, body: &Value) -> Result<Value, ClientError> {
        let url = format!("{}{path}", self.base);
        let req = self.http.post(&url).json(body);
        self.send(req).await
    }

    pub async fn put_json(&self, path: &str, body: &Value) -> Result<Value, ClientError> {
        let url = format!("{}{path}", self.base);
        let req = self.http.put(&url).json(body);
        self.send(req).await
    }

    pub async fn patch_json(&self, path: &str, body: &Value) -> Result<Value, ClientError> {
        let url = format!("{}{path}", self.base);
        let req = self.http.patch(&url).json(body);
        self.send(req).await
    }

    pub async fn delete_json(&self, path: &str, body: &Value) -> Result<Value, ClientError> {
        let url = format!("{}{path}", self.base);
        let req = self.http.delete(&url).json(body);
        self.send(req).await
    }

    async fn send(&self, mut req: reqwest::RequestBuilder) -> Result<Value, ClientError> {
        if let Some(tok) = &self.token {
            req = req.header("Authorization", format!("Bearer {tok}"));
        }
        let resp = req
            .send()
            .await
            .map_err(|err| ClientError::Transport(err.to_string()))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|err| ClientError::Transport(err.to_string()))?;
        if !status.is_success() {
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
                .unwrap_or(text);
            return Err(ClientError::Http(status.as_u16(), msg));
        }
        serde_json::from_str(&text)
            .map_err(|err| ClientError::Transport(format!("invalid JSON from daemon: {err}")))
    }
}
