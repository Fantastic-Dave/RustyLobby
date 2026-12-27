//! Asking a proxy to connect onwards.

use crate::{err, tls, Kind, Proxy, Stream};
use base64::Engine;
use std::{io, net::IpAddr};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub async fn through(s: Stream, p: &Proxy, host: &str, port: u16, ip: Option<Vec<IpAddr>>, tag: &str) -> io::Result<Stream> {
    // Names travel as text in every protocol here, and a line break in one would forge a header.
    if host.is_empty() || host.len() > 255 || host.bytes().any(|b| b <= b' ' || b == 0x7f) { return Err(err("that isn't a server address")) }
    match p.kind {
        Kind::Http => http(s, p, host, port).await,
        Kind::Https => http(tls::wrap(s, &p.host, None).await.map_err(|e| err(format!("The proxy's certificate wasn't accepted: {e}")))?, p, host, port).await,
        Kind::Socks4 | Kind::Socks4a => socks4(s, p, host, port, ip).await,
        Kind::Socks5 | Kind::Socks5h | Kind::Tor => socks5(s, p, host, port, ip, tag).await,
    }
}

async fn http(mut s: Stream, p: &Proxy, host: &str, port: u16) -> io::Result<Stream> {
    let at = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let mut q = format!("CONNECT {at} HTTP/1.1\r\nHost: {at}\r\n");
    if !p.user.is_empty() { q += &format!("Proxy-Authorization: Basic {}\r\n", base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", p.user, p.pass))) }
    q += "\r\n";
    s.write_all(q.as_bytes()).await?;
    s.flush().await?;
    // One byte at a time: anything past the blank line already belongs to the server.
    let mut head = Vec::with_capacity(256);
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16_384 { return Err(err("The proxy's answer made no sense")) }
        head.push(s.read_u8().await.map_err(|_| err("The proxy closed the connection"))?);
    }
    let line = String::from_utf8_lossy(&head);
    match line.split(' ').nth(1).and_then(|c| c.parse::<u16>().ok()) {
        Some(200..=299) => Ok(s),
        Some(407) => Err(err(if p.user.is_empty() { "The proxy needs a username and password" } else { "The proxy didn't accept the username and password" })),
        Some(403 | 405) => Err(err("The proxy doesn't allow this connection")),
        Some(c) => Err(err(format!("The proxy couldn't connect ({c})"))),
        None => Err(err("That isn't an HTTP proxy")),
    }
}

async fn socks4(mut s: Stream, p: &Proxy, host: &str, port: u16, ip: Option<Vec<IpAddr>>) -> io::Result<Stream> {
    let four = match &ip { Some(l) => l.iter().find_map(|i| if let IpAddr::V4(a) = i { Some(*a) } else { None }), None => host.parse().ok() };
    let mut q = vec![4, 1];
    q.extend(port.to_be_bytes());
    match four { Some(a) => q.extend(a.octets()), None if p.kind == Kind::Socks4a => q.extend([0, 0, 0, 1]), None => return Err(err("SOCKS4 can't reach this server, which only has an IPv6 address")) }
    q.extend(p.user.bytes().filter(|b| *b != 0));
    q.push(0);
    if four.is_none() { q.extend(host.bytes()); q.push(0) }
    s.write_all(&q).await?;
    s.flush().await?;
    let mut a = [0; 8];
    s.read_exact(&mut a).await.map_err(|_| err("The proxy closed the connection"))?;
    match (a[0], a[1]) {
        (0, 90) => Ok(s),
        (0, 92 | 93) => Err(err("The proxy didn't accept the username")),
        (0, _) => Err(err("The proxy couldn't connect")),
        _ => Err(err("That isn't a SOCKS4 proxy")),
    }
}

async fn socks5(mut s: Stream, p: &Proxy, host: &str, port: u16, ip: Option<Vec<IpAddr>>, tag: &str) -> io::Result<Stream> {
    // Tor puts each username on its own circuit, so two accounts can't be linked by their exit.
    let (user, pass) = if p.kind == Kind::Tor && p.user.is_empty() { (format!("rusty-lobby-{tag}"), "0".to_string()) } else { (p.user.clone(), p.pass.clone()) };
    if user.len() > 255 || pass.len() > 255 { return Err(err("The proxy's username or password is too long")) }
    s.write_all(if user.is_empty() { &[5, 1, 0] } else { &[5, 2, 0, 2] }).await?;
    s.flush().await?;
    let gone = |_| err("The proxy closed the connection");
    let mut a = [0; 2];
    s.read_exact(&mut a).await.map_err(gone)?;
    if a[0] != 5 { return Err(err("That isn't a SOCKS5 proxy")) }
    match a[1] {
        0 => {}
        2 if !user.is_empty() => {
            let mut q = vec![1, user.len() as u8];
            q.extend(user.bytes()); q.push(pass.len() as u8); q.extend(pass.bytes());
            s.write_all(&q).await?;
            s.flush().await?;
            s.read_exact(&mut a).await.map_err(gone)?;
            if a[1] != 0 { return Err(err("The proxy didn't accept the username and password")) }
        }
        _ => return Err(err("The proxy needs a username and password")),
    }
    let mut q = vec![5, 1, 0];
    match ip.and_then(|l| l.first().copied()).or_else(|| host.parse().ok()) {
        Some(IpAddr::V4(a)) => { q.push(1); q.extend(a.octets()) }
        Some(IpAddr::V6(a)) => { q.push(4); q.extend(a.octets()) }
        None => { q.push(3); q.push(host.len() as u8); q.extend(host.bytes()) }
    }
    q.extend(port.to_be_bytes());
    s.write_all(&q).await?;
    s.flush().await?;
    let mut h = [0; 4];
    s.read_exact(&mut h).await.map_err(gone)?;
    if h[1] != 0 {
        let what = if p.kind == Kind::Tor { "Tor" } else { "The proxy" };
        return Err(err(match h[1] { 2 => format!("{what} doesn't allow this connection"), 3 | 4 => format!("{what} couldn't reach the server"), 5 => "The server refused the connection".into(), 6 => format!("{what} gave up waiting for the server"), 0xf0..=0xf7 => "Tor couldn't find that .onion address".into(), n => format!("{what} couldn't connect ({n})") }));
    }
    let rest = match h[3] { 1 => 4, 4 => 16, 3 => s.read_u8().await? as usize, _ => return Err(err("The proxy's answer made no sense")) };
    s.read_exact(&mut vec![0; rest + 2]).await.map_err(gone)?;
    Ok(s)
}
