//! The one door out. Fluxer, Stoat, pictures, calls' signalling and plugins all connect with
//! [`connect`], which follows the proxy and the network interface the person chose. When either
//! isn't there the connection fails. It never quietly goes out another way.

mod dns;
mod faces;
mod gate;
mod handshake;
mod system;
pub mod tls;

pub use faces::{interfaces, Interface};
#[cfg(target_os = "android")]
pub use faces::set_android;
pub use gate::{gate, tunnel};

use std::{fmt, io, net::{IpAddr, SocketAddr}, sync::{Arc, Mutex, RwLock}, time::Duration};
use tokio::{io::{AsyncRead, AsyncWrite}, net::TcpStream};

pub trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}
pub type Stream = Box<dyn Io>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Http,
    /// HTTP CONNECT with the proxy itself reached over TLS.
    Https,
    Socks4,
    Socks4a,
    Socks5,
    /// The proxy looks names up, so they never show on the local network.
    Socks5h,
    /// SOCKS5h, with every account on a circuit of its own.
    Tor,
}

impl Kind {
    pub const ALL: [(Kind, &'static str, &'static str, u16); 7] = [
        (Kind::Tor, "tor", "Tor", 9050),
        (Kind::Socks5h, "socks5h", "SOCKS5", 1080),
        (Kind::Socks5, "socks5", "SOCKS5, names looked up here", 1080),
        (Kind::Socks4a, "socks4a", "SOCKS4a", 1080),
        (Kind::Socks4, "socks4", "SOCKS4", 1080),
        (Kind::Http, "http", "HTTP", 8080),
        (Kind::Https, "https", "HTTPS", 443),
    ];
    pub fn from_id(id: &str) -> Option<Kind> { Self::ALL.iter().find(|k| k.1 == id).map(|k| k.0) }
    pub fn port(self) -> u16 { Self::ALL.iter().find(|k| k.0 == self).map_or(1080, |k| k.3) }
    /// Whether the proxy is given names instead of addresses.
    pub fn takes_names(self) -> bool { !matches!(self, Kind::Socks4 | Kind::Socks5) }
}

#[derive(Clone, Default, PartialEq)]
pub struct Proxy {
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub pass: String,
}

/// Without the password, so it can't end up in a log.
impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{:?} {}:{}", self.kind, self.host, self.port) }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Route {
    pub proxy: Option<Proxy>,
    /// Hosts the system's own proxy settings leave out.
    pub skip: Vec<String>,
    /// Addresses at home skip the proxy.
    pub local_direct: bool,
    /// The only network interface to use, by name. Empty for whatever the system picks.
    pub interface: String,
    /// Calls can't go through a proxy. This lets them go without it, which shows the real address.
    pub calls_outside: bool,
}

impl Route {
    pub fn is_plain(&self) -> bool { self.proxy.is_none() && self.interface.is_empty() }
    /// What the system is set up with: `HTTPS_PROXY` and the like, or Windows' own settings.
    pub fn system() -> Route { system::route() }
}

static ROUTE: RwLock<Option<Arc<Route>>> = RwLock::new(None);
static PROBLEM: Mutex<String> = Mutex::new(String::new());

pub fn route() -> Arc<Route> { ROUTE.read().unwrap().clone().unwrap_or_default() }

/// Connections already open keep going the old way, so whoever calls this drops them first.
pub fn set_route(r: Route) {
    dns::forget();
    *ROUTE.write().unwrap() = Some(Arc::new(r));
    PROBLEM.lock().unwrap().clear();
}

/// Why the last connection through a proxy or a chosen interface failed. Empty once one works.
pub fn problem() -> String { PROBLEM.lock().unwrap().clone() }

fn err(m: impl Into<String>) -> io::Error { io::Error::other(m.into()) }

pub fn is_local(host: &str) -> bool {
    let h = host.trim_matches(['[', ']']);
    match h.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => a.is_loopback() || a.is_private() || a.is_link_local(),
        Ok(IpAddr::V6(a)) => a.is_loopback() || (a.segments()[0] & 0xfe00) == 0xfc00 || (a.segments()[0] & 0xffc0) == 0xfe80,
        Err(_) => h.eq_ignore_ascii_case("localhost") || h.to_ascii_lowercase().ends_with(".local"),
    }
}

fn is_loopback(host: &str) -> bool { host.eq_ignore_ascii_case("localhost") || host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok_and(|a| a.is_loopback()) }

/// `tag` names who is asking, such as one account. Tor keeps different tags on different circuits.
pub async fn connect(host: &str, port: u16, tag: &str) -> io::Result<Stream> {
    let r = route();
    let out = tokio::time::timeout(Duration::from_secs(45), open(&r, host, port, tag)).await.unwrap_or_else(|_| Err(err("it took too long to answer")));
    if !r.is_plain() { *PROBLEM.lock().unwrap() = out.as_ref().err().map(|e| e.to_string()).unwrap_or_default() }
    out
}

async fn open(r: &Route, host: &str, port: u16, tag: &str) -> io::Result<Stream> {
    let host = host.trim_matches(['[', ']']);
    let direct = goes_direct(r, host);
    let onion = host.to_ascii_lowercase().ends_with(".onion");
    let Some(p) = r.proxy.as_ref().filter(|_| !direct) else {
        // Asking a normal name server about an .onion address would tell it what we're after.
        if onion { return Err(err(".onion addresses only work through Tor")) }
        return Ok(Box::new(dial(r, host, port).await?));
    };
    if onion && !p.kind.takes_names() { return Err(err(".onion addresses only work through Tor")) }
    // Only for a proxy that needs an address.
    let ip = if p.kind.takes_names() { None } else { Some(dns::look_up(r, host).await?) };
    let s = dial(r, &p.host, p.port).await.map_err(|e| {
        if p.kind == Kind::Tor && is_loopback(&p.host) { err(format!("Tor isn't running on this device (port {})", p.port)) } else { err(format!("The proxy {}:{} can't be reached: {e}", p.host, p.port)) }
    })?;
    handshake::through(Box::new(s), p, host, port, ip, tag).await
}

/// Straight to an address, on the chosen interface.
async fn dial(r: &Route, host: &str, port: u16) -> io::Result<TcpStream> {
    // A proxy or server on this very device can't be reached through a network card.
    let face = Some(r.interface.as_str()).filter(|i| !i.is_empty() && !is_loopback(host)).map(faces::find).transpose()?;
    let ips = match host.parse::<IpAddr>() {
        Ok(ip) => vec![ip],
        Err(_) if is_loopback(host) => vec![IpAddr::from([127, 0, 0, 1]), IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1])],
        Err(_) => dns::look_up(r, host).await?,
    };
    dial_ips(&ips, port, face.as_ref()).await
}

/// A connection of loose packets (UDP) to one server, for voice. Proxies can't carry these, so behind one
/// there are none unless the person lets calls go around it.
pub async fn udp(host: &str, port: u16) -> io::Result<tokio::net::UdpSocket> {
    let r = route();
    let host = host.trim_matches(['[', ']']);
    if r.proxy.is_some() && !goes_direct(&r, host) && !r.calls_outside { return Err(err("a proxy is in use")) }
    if host.to_ascii_lowercase().ends_with(".onion") { return Err(err("Tor doesn't carry it")) }
    let face = Some(r.interface.as_str()).filter(|i| !i.is_empty() && !is_loopback(host)).map(faces::find).transpose()?;
    let ips = match host.parse::<IpAddr>() {
        Ok(ip) => vec![ip],
        Err(_) if is_loopback(host) => vec![IpAddr::from([127, 0, 0, 1])],
        Err(_) => dns::look_up(&r, host).await?,
    };
    let mut last = err("the address wasn't found");
    for ip in ips {
        let to = SocketAddr::new(ip, port);
        let go = || -> io::Result<tokio::net::UdpSocket> {
            let s = socket2::Socket::new(socket2::Domain::for_address(to), socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
            s.set_nonblocking(true)?;
            if let Some(f) = &face { faces::bind(&s, f, to.is_ipv6())? }
            // Only this server's answers get through after this.
            s.connect(&to.into())?;
            tokio::net::UdpSocket::from_std(s.into())
        };
        match go() { Ok(s) => return Ok(s), Err(e) => last = e }
    }
    Err(last)
}

/// Whether a server is left out of the proxy.
fn goes_direct(r: &Route, host: &str) -> bool { (r.local_direct && is_local(host)) || r.skip.iter().any(|s| { let s = s.trim_start_matches(['*', '.']); host == s || (!s.is_empty() && host.ends_with(s) && host[..host.len() - s.len()].ends_with('.')) }) }

/// Tries each address, starting the next when one is slow, so a broken IPv6 doesn't hold things up.
pub(crate) async fn dial_ips(ips: &[IpAddr], port: u16, face: Option<&Interface>) -> io::Result<TcpStream> {
    let mut order: Vec<IpAddr> = vec![];
    let (six, four): (Vec<IpAddr>, Vec<IpAddr>) = ips.iter().partition(|i| i.is_ipv6());
    for i in 0..six.len().max(four.len()) { order.extend(six.get(i)); order.extend(four.get(i)) }
    order.truncate(6);
    let mut last = err("the address wasn't found");
    let mut going = tokio::task::JoinSet::new();
    let mut next = order.into_iter();
    let mut more = true;
    loop {
        if more {
            match next.next() {
                Some(ip) => { let f = face.cloned(); going.spawn(async move { one(SocketAddr::new(ip, port), f.as_ref()).await }); }
                None => more = false,
            }
        }
        if going.is_empty() { if more { continue } return Err(last) }
        tokio::select! {
            Some(r) = going.join_next() => match r { Ok(Ok(s)) => return Ok(s), Ok(Err(e)) => last = e, Err(_) => {} },
            _ = tokio::time::sleep(Duration::from_millis(300)), if more => {}
        }
    }
}

async fn one(to: SocketAddr, face: Option<&Interface>) -> io::Result<TcpStream> {
    let s = socket2::Socket::new(socket2::Domain::for_address(to), socket2::Type::STREAM, Some(socket2::Protocol::TCP))?;
    s.set_nonblocking(true)?;
    if let Some(f) = face { faces::bind(&s, f, to.is_ipv6())? }
    let s = tokio::net::TcpSocket::from_std_stream(s.into());
    let s = tokio::time::timeout(Duration::from_secs(15), s.connect(to)).await.map_err(|_| err("it took too long to answer"))??;
    let _ = s.set_nodelay(true);
    Ok(s)
}

/// Cryptographically random.
pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0; N];
    getrandom::fill(&mut b).expect("the system has no random numbers");
    b
}

#[cfg(test)]
mod tests;
