//! HTTP shared by both networks: auth header, rate-limit waits, readable errors.

use reqwest::{RequestBuilder, Response};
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
            f.write_str(&self.code)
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

/// Opens a live connection.
pub async fn socket(address: &str, tag: &str) -> std::result::Result<Socket, Box<dyn std::error::Error + Send + Sync>> {
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue, Error};
    let u = url::Url::parse(address)?;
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

pub type Result<T> = std::result::Result<T, ApiError>;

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

pub(crate) fn part(f: crate::FilePart) -> Result<reqwest::multipart::Part> {
    let (size, data, sent) = (f.data.len() as u64, f.data, f.sent);
    sent.store(0, std::sync::atomic::Ordering::Relaxed);
    // In pieces, so there's progress to show.
    let pieces = futures_util::stream::iter((0..size as usize).step_by(64 << 10).map(move |at| {
        let p = data.slice(at..(at + (64 << 10)).min(data.len()));
        sent.fetch_add(p.len() as u64, std::sync::atomic::Ordering::Relaxed);
        Ok::<_, std::convert::Infallible>(p)
    }));
    let name = if f.spoiler { format!("SPOILER_{}", f.name) } else { f.name };
    reqwest::multipart::Part::stream_with_length(reqwest::Body::wrap_stream(pieces), size).file_name(name).mime_str(&f.mime).map_err(ApiError::from)
}

/// Sends, waiting out rate limits. Forms with files can't be repeated and are tried once.
pub(crate) async fn send(mut req: RequestBuilder, most: usize) -> Result<(u16, Vec<u8>)> {
    let mut tries = 0;
    loop {
        let again = req.try_clone();
        let mut res = req.send().await?;
        let status = res.status().as_u16();
        if status == 429 && tries < 3 {
            if let Some(next) = again {
                let wait = retry_after(res).await;
                if wait > 30.0 { return Ok((429, vec![])) }
                tokio::time::sleep(Duration::from_secs_f64(wait)).await;
                tries += 1;
                req = next;
                continue;
            }
        }
        let mut raw = vec![];
        while let Some(c) = res.chunk().await? {
            if raw.len() + c.len() > most { return Err(ApiError::local("The server's answer was too large")) }
            raw.extend_from_slice(&c);
        }
        return Ok((status, raw));
    }
}

async fn retry_after(res: Response) -> f64 {
    let head = res.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<f64>().ok());
    let body: Value = res.json().await.unwrap_or_default();
    // Fluxer sends seconds, Stoat milliseconds under the same name.
    let secs = head.or_else(|| body["retry_after"].as_f64().map(|v| if v > 120.0 { v / 1000.0 } else { v })).unwrap_or(1.0);
    secs.max(0.25) + 0.05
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
        let r = send(http_client("t").get(format!("http://127.0.0.1:{pa}/x")).header("X-Session-Token", "secret"), 1000).await.unwrap();
        assert_eq!(r.0, 302);
        assert!(tokio::time::timeout(Duration::from_millis(300), b.accept()).await.is_err(), "the other server was contacted");
    }
    #[test]
    fn segments_cannot_escape_their_path() {
        assert_eq!(seg("../a?b#c"), "..%2Fa%3Fb%23c");
        assert_eq!(seg("👍"), "%F0%9F%91%8D");
    }

    /// The real services' live connections, without signing in. Says nothing but hello, and needs the internet.
    #[tokio::test]
    #[ignore]
    async fn real_servers_answer() {
        use futures_util::StreamExt;
        rl_net::set_route(rl_net::Route::system());
        let mut s = socket("wss://gateway.fluxer.com/?v=1&encoding=json", "t").await.expect("Fluxer's live connection");
        let hello = tokio::time::timeout(Duration::from_secs(15), s.next()).await.expect("in time").expect("a message").expect("readable").into_text().unwrap();
        assert_eq!(serde_json::from_str::<Value>(&hello).unwrap()["op"], 10);
        socket("wss://events.stoat.chat/?version=1&format=json", "t").await.expect("Stoat's live connection");
    }
}
