//! HTTP shared by both networks: auth header, rate-limit waits, readable errors.

use reqwest::{header::HeaderMap, Method, RequestBuilder, Response};
use serde_json::Value;
use std::{fmt, time::Duration};

#[derive(Clone, Debug)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub body: Value,
}

impl ApiError {
    pub fn local(message: impl Into<String>) -> Self {
        ApiError { status: 0, code: String::new(), message: message.into(), body: Value::Null }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.message.is_empty() {
            f.write_str(&self.message)
        } else if !self.code.is_empty() {
            f.write_str(&words(&self.code))
        } else {
            write!(f, "The server answered with error {}", self.status)
        }
    }
}
impl std::error::Error for ApiError {}

impl From<reqwest::Error> for ApiError {
    fn from(e: reqwest::Error) -> Self {
        // `without_url`: addresses can hold tokens (webhooks, uploads) and end up in logs.
        let e = e.without_url();
        ApiError::local(if e.is_timeout() { "The server took too long to answer".into() } else if e.is_connect() { "Can't reach the server".into() } else { e.to_string() })
    }
}

/// `MISSING_PERMISSIONS` or `MissingPermission` to "Missing permission(s)".
fn words(code: &str) -> String {
    let mut out = String::new();
    let snake = code.contains('_');
    for (i, c) in code.chars().enumerate() {
        if c == '_' {
            out.push(' ');
        } else if i > 0 && !snake && c.is_uppercase() {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else if i > 0 {
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

pub type Result<T> = std::result::Result<T, ApiError>;

#[derive(Clone)]
pub struct Rest {
    pub http: reqwest::Client,
    pub base: String,
    pub(crate) headers: HeaderMap,
}

pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("RustyLobby/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(120))
        .build()
        .expect("TLS setup")
}

impl Rest {
    pub fn new(http: reqwest::Client, base: &str, headers: &[(&'static str, &str)]) -> Result<Self> {
        let mut map = HeaderMap::new();
        for (k, v) in headers {
            let mut v = reqwest::header::HeaderValue::from_str(v).map_err(|_| ApiError::local("The session token has characters that can't be sent"))?;
            v.set_sensitive(true);
            map.insert(*k, v);
        }
        Ok(Rest { http, base: base.trim_end_matches('/').to_string(), headers: map })
    }

    pub fn req(&self, method: Method, path: &str) -> RequestBuilder {
        self.http.request(method, format!("{}{path}", self.base)).headers(self.headers.clone())
    }

    /// Sends, waiting out rate limits. Multipart bodies can't be replayed and are tried once.
    pub async fn send(&self, req: RequestBuilder) -> Result<Value> {
        let mut tries = 0;
        let mut req = req;
        loop {
            let again = req.try_clone();
            let res = req.send().await?;
            if res.status().as_u16() == 429 && tries < 3 {
                if let Some(next) = again {
                    let wait = retry_after(res).await;
                    if wait <= 30.0 {
                        tokio::time::sleep(Duration::from_secs_f64(wait)).await;
                        tries += 1;
                        req = next;
                        continue;
                    }
                }
                return Err(ApiError { status: 429, code: "RATE_LIMITED".into(), message: "You're doing that too fast. Try again in a moment.".into(), body: Value::Null });
            }
            return parse(res).await;
        }
    }

    pub async fn get(&self, path: &str) -> Result<Value> {
        self.send(self.req(Method::GET, path)).await
    }

    pub async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let mut r = self.req(method, path);
        if let Some(b) = body {
            r = r.json(&b);
        }
        self.send(r).await
    }
}

async fn retry_after(res: Response) -> f64 {
    let head = res.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<f64>().ok());
    let body: Value = res.json().await.unwrap_or_default();
    // Fluxer sends seconds, Stoat milliseconds under the same name.
    let secs = head.or_else(|| body["retry_after"].as_f64().map(|v| if v > 120.0 { v / 1000.0 } else { v })).unwrap_or(1.0);
    secs.max(0.25) + 0.05
}

async fn parse(res: Response) -> Result<Value> {
    let status = res.status();
    let text = res.text().await?;
    let body: Value = if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::String(text)) };
    if status.is_success() {
        return Ok(body);
    }
    let code = body["code"].as_str().or(body["type"].as_str()).unwrap_or_default().to_string();
    let message = body["errors"][0]["message"].as_str().or(body["message"].as_str()).unwrap_or_default().to_string();
    Err(ApiError { status: status.as_u16(), code, message, body })
}

/// Escapes one path segment.
pub fn seg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~@".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codes_read_as_words() {
        assert_eq!(words("MISSING_PERMISSIONS"), "Missing permissions");
        assert_eq!(words("InvalidCredentials"), "Invalid credentials");
    }
    #[test]
    fn segments_cannot_escape_their_path() {
        assert_eq!(seg("../a?b#c"), "..%2Fa%3Fb%23c");
        assert_eq!(seg("👍"), "%F0%9F%91%8D");
    }
}
