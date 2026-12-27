//! The proxy the system is already set up with.

use crate::{Kind, Proxy, Route};

/// `host:port` as Java knows it. Android sets one for each Wi-Fi network.
#[cfg(target_os = "android")]
pub(crate) static ANDROID: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

pub fn route() -> Route {
    let var = |n: &[&str]| n.iter().find_map(|n| std::env::var(n).ok()).filter(|v| !v.trim().is_empty());
    let mut r = Route { local_direct: true, ..Default::default() };
    if let Some(p) = var(&["ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy"]).and_then(|v| parse(&v)) {
        r.proxy = Some(p);
        r.skip = var(&["NO_PROXY", "no_proxy"]).map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
        return r;
    }
    #[cfg(target_os = "android")]
    { r.proxy = parse(&ANDROID.lock().unwrap()); }
    #[cfg(windows)]
    windows(&mut r);
    r
}

#[cfg(windows)]
fn windows(r: &mut Route) {
    let Ok(k) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings") else { return };
    if k.get_value::<u32, _>("ProxyEnable").unwrap_or(0) == 0 { return }
    r.proxy = k.get_value::<String, _>("ProxyServer").ok().and_then(|s| from_windows(&s));
    r.skip = k.get_value::<String, _>("ProxyOverride").map(|s| s.split(';').map(|x| x.trim().to_string()).filter(|x| !x.is_empty() && x != "<local>").collect()).unwrap_or_default();
}

/// `host:port`, or `http=a:1;https=b:2;socks=c:3`.
#[cfg(any(windows, test))]
pub fn from_windows(s: &str) -> Option<Proxy> {
    if !s.contains('=') { return parse(s) }
    let get = |n: &str| s.split(';').find_map(|p| p.trim().strip_prefix(n).map(str::to_string));
    get("https=").and_then(|v| parse(&v)).or_else(|| get("socks=").and_then(|v| parse(&format!("socks4a://{v}")))).or_else(|| get("http=").and_then(|v| parse(&v)))
}

/// `scheme://user:pass@host:port`. Without a scheme it's a plain HTTP proxy.
pub fn parse(s: &str) -> Option<Proxy> {
    let (scheme, rest) = s.trim().split_once("://").unwrap_or(("http", s.trim()));
    let kind = match scheme.to_ascii_lowercase().as_str() { "socks" => Kind::Socks5h, x => Kind::from_id(x)? };
    let rest = rest.split(['/', '?', '#']).next()?;
    let (login, at) = rest.rsplit_once('@').map_or(("", rest), |(l, a)| (l, a));
    let (user, pass) = login.split_once(':').unwrap_or((login, ""));
    let (host, port) = match at.rsplit_once(':').filter(|(h, _)| !h.contains(':') || h.ends_with(']')) { Some((h, p)) => (h, p.parse().ok()?), None => (at, if kind == Kind::Http && s.contains("://") { 80 } else { kind.port() }) };
    if host.is_empty() { return None }
    Some(Proxy { kind, host: host.trim_matches(['[', ']']).into(), port, user: decode(user), pass: decode(pass) })
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        match (b[i], s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())) { (b'%', Some(n)) => { out.push(n); i += 3 } (c, _) => { out.push(c); i += 1 } }
    }
    String::from_utf8_lossy(&out).into_owned()
}
