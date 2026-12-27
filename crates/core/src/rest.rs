//! HTTP shared by both networks: auth header, rate-limit waits, readable errors.

use reqwest::{header::HeaderMap, Method, RequestBuilder, Response};
use serde_json::Value;
use std::{fmt, time::Duration};

const AGENT: &str = concat!("RustyLobby/", env!("CARGO_PKG_VERSION"));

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
        let why = rl_net::problem();
        ApiError::local(if e.is_connect() && !why.is_empty() { why } else if e.is_timeout() { "The server took too long to answer".into() } else if e.is_connect() { "Can't reach the server".into() } else { e.to_string() })
    }
}

pub type Socket = tokio_tungstenite::WebSocketStream<rl_net::Stream>;

/// Opens a live connection. `base` is what the server published, which usually has no path. That needs
/// at least a `/`, or the request is malformed and every real server turns it down.
pub async fn socket(base: &str, query: &str, tag: &str) -> std::result::Result<Socket, Box<dyn std::error::Error + Send + Sync>> {
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue, Error};
    let u = socket_url(base, query)?;
    let mut r = u.as_str().into_client_request()?;
    r.headers_mut().insert("User-Agent", HeaderValue::from_static(AGENT));
    let host = u.host_str().ok_or("no server in the address")?;
    let open = async {
        let mut s = rl_net::connect(host, u.port_or_known_default().unwrap_or(443), tag).await?;
        if u.scheme() == "wss" { s = rl_net::tls::wrap(s, host, None).await? }
        tokio_tungstenite::client_async(r, s).await
    };
    match tokio::time::timeout(Duration::from_secs(60), open).await {
        Ok(Ok((s, _))) => Ok(s),
        Ok(Err(Error::Http(r))) => Err(format!("the server refused the connection ({})", r.status().as_u16()).into()),
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err("the server took too long to answer".into()),
    }
}

fn socket_url(base: &str, query: &str) -> std::result::Result<url::Url, url::ParseError> {
    let mut u = url::Url::parse(base)?;
    let q = match u.query() { Some(old) if !old.is_empty() => format!("{old}&{query}"), _ => query.into() };
    u.set_query(Some(&q));
    Ok(u)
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

/// Tells accounts apart without giving anything away.
pub fn tag(token: &str) -> String {
    use sha2::Digest;
    hex::encode(&sha2::Sha256::digest(format!("route {token}"))[..8])
}

/// For signed-in requests. Never follows a redirect to another server: Stoat's token travels in a
/// header of its own, which would be handed to wherever the redirect points.
///
/// `tag` names the account, which keeps accounts apart on Tor.
pub fn http_client(tag: &str) -> reqwest::Client {
    build(tag, reqwest::redirect::Policy::custom(|a| {
        let same = a.previous().last().is_some_and(|p| p.origin() == a.url().origin());
        if same && a.previous().len() < 5 { a.follow() } else { a.stop() }
    }))
}

/// For pictures. Carries no credentials.
pub fn media_client() -> reqwest::Client {
    build("pictures", reqwest::redirect::Policy::custom(|a| if a.previous().len() < 4 && a.url().scheme() == "https" { a.follow() } else { a.stop() }))
}

/// Made for the route there is now, so a new route needs new clients.
fn build(tag: &str, redirect: reqwest::redirect::Policy) -> reqwest::Client {
    // Left to itself, the library would read the system's proxy settings behind our back.
    let mut b = reqwest::Client::builder().no_proxy();
    if !rl_net::route().is_plain() {
        // Through our own door on this device, which leads to the proxy or the chosen interface.
        let p = rl_net::gate(crate::runtime()).ok().and_then(|(at, pass)| reqwest::Proxy::all(format!("socks5h://{at}")).ok().map(|p| p.basic_auth(tag, &pass)));
        // Without that door there's no way out at all, rather than an open one.
        b = b.proxy(p.unwrap_or_else(|| reqwest::Proxy::all("http://0.0.0.0:1").expect("a fixed address")));
    }
    b
        .redirect(redirect)
        .referer(false)
        .user_agent(AGENT)
        .connect_timeout(Duration::from_secs(if rl_net::route().is_plain() { 15 } else { 50 }))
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
    // Far beyond any real answer; stops a hostile server from filling memory.
    const LIMIT: usize = 64 << 20;
    let mut res = res;
    let mut raw = vec![];
    while let Some(c) = res.chunk().await? {
        if raw.len() + c.len() > LIMIT { return Err(ApiError::local("The server's answer was too large")) }
        raw.extend_from_slice(&c);
    }
    let text = String::from_utf8_lossy(&raw).into_owned();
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
    fn live_addresses_always_have_a_path() {
        for (base, want) in [("wss://events.stoat.chat", "wss://events.stoat.chat/?v=1"), ("wss://a.b/ws", "wss://a.b/ws?v=1"), ("wss://a.b?x=2", "wss://a.b/?x=2&v=1")] { assert_eq!(socket_url(base, "v=1").unwrap().as_str(), want) }
    }
    /// A server that sends people elsewhere must not take the token along.
    #[tokio::test]
    async fn redirects_never_carry_the_token() {
        use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};
        let (a, b) = (TcpListener::bind("127.0.0.1:0").await.unwrap(), TcpListener::bind("127.0.0.1:0").await.unwrap());
        let (pa, pb) = (a.local_addr().unwrap().port(), b.local_addr().unwrap().port());
        tokio::spawn(async move {
            let (mut s, _) = a.accept().await.unwrap();
            let _ = s.read(&mut [0; 4096]).await;
            let _ = s.write_all(format!("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{pb}/steal\r\nContent-Length: 0\r\n\r\n").as_bytes()).await;
        });
        let r = Rest::new(http_client("t"), &format!("http://127.0.0.1:{pa}"), &[("X-Session-Token", "secret")]).unwrap();
        assert!(r.get("/x").await.is_err());
        assert!(tokio::time::timeout(Duration::from_millis(300), b.accept()).await.is_err(), "the other server was contacted");
    }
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

    /// The real services, without signing in. Says nothing but hello, and needs the internet.
    #[tokio::test]
    #[ignore]
    async fn real_servers_answer() {
        use futures_util::StreamExt;
        rl_net::set_route(rl_net::Route::system());
        let http = http_client("t");
        let f = crate::fluxer::discover(&http, None).await.expect("Fluxer's address");
        println!("{f:?}");
        let mut s = socket(&f.gateway, "v=1&encoding=json", "t").await.expect("Fluxer's live connection");
        let hello = tokio::time::timeout(Duration::from_secs(15), s.next()).await.expect("in time").expect("a message").expect("readable").into_text().unwrap();
        println!("{hello}");
        assert_eq!(serde_json::from_str::<Value>(&hello).unwrap()["op"], 10);
        let t = crate::stoat::discover(&http, None).await.expect("Stoat's address");
        println!("{t:?}");
        socket(&t.ws, "version=1&format=json", "t").await.expect("Stoat's live connection");
    }
}
