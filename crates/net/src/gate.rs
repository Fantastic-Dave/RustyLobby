//! Local doors for libraries that open their own connections. Both listen on this device only.

use crate::{connect, tls};
use std::{io, net::SocketAddr, sync::Mutex, time::Duration};
use tokio::{io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt}, net::{TcpListener, TcpStream}, runtime::Handle};

/// A small SOCKS5 server for the HTTP library, open for as long as the app runs. Other programs on
/// this device can see the port, so it wants a password that only exists in memory.
/// Returns its address and password.
pub fn gate(rt: &Handle) -> io::Result<(SocketAddr, String)> {
    static OPEN: Mutex<Option<(SocketAddr, String)>> = Mutex::new(None);
    let mut o = OPEN.lock().unwrap();
    if let Some(o) = &*o { return Ok(o.clone()) }
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    l.set_nonblocking(true)?;
    let at = l.local_addr()?;
    let pass: String = crate::random::<24>().iter().map(|b| format!("{b:02x}")).collect();
    let _in = rt.enter();
    let l = TcpListener::from_std(l)?;
    let p = pass.clone();
    rt.spawn(async move {
        loop {
            match l.accept().await {
                Ok((s, _)) => { let p = p.clone(); tokio::spawn(async move { let _ = serve(s, &p).await; }); }
                Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    });
    *o = Some((at, pass.clone()));
    Ok((at, pass))
}

async fn serve(mut s: TcpStream, pass: &str) -> io::Result<()> {
    let _ = s.set_nodelay(true);
    let ask = async {
        let mut h = [0; 2];
        s.read_exact(&mut h).await?;
        let mut m = vec![0; h[1] as usize];
        s.read_exact(&mut m).await?;
        if h[0] != 5 || !m.contains(&2) { s.write_all(&[5, 0xff]).await?; return Ok(None) }
        s.write_all(&[5, 2]).await?;
        s.read_exact(&mut h).await?;
        let mut user = vec![0; h[1] as usize];
        s.read_exact(&mut user).await?;
        let mut given = vec![0; s.read_u8().await? as usize];
        s.read_exact(&mut given).await?;
        // Compared in full each time, so the answer's speed gives nothing away.
        let same = given.len() == pass.len() && given.iter().zip(pass.bytes()).fold(0, |a, (x, y)| a | (x ^ y)) == 0;
        s.write_all(&[1, !same as u8]).await?;
        if !same { return Ok(None) }
        let mut q = [0; 4];
        s.read_exact(&mut q).await?;
        let host = match q[3] {
            1 => { let mut a = [0; 4]; s.read_exact(&mut a).await?; std::net::Ipv4Addr::from(a).to_string() }
            4 => { let mut a = [0; 16]; s.read_exact(&mut a).await?; std::net::Ipv6Addr::from(a).to_string() }
            _ => { let mut a = vec![0; s.read_u8().await? as usize]; s.read_exact(&mut a).await?; String::from_utf8_lossy(&a).into_owned() }
        };
        let port = s.read_u16().await?;
        Ok::<_, io::Error>(Some((host, port, String::from_utf8_lossy(&user).into_owned())))
    };
    let Some((host, port, tag)) = tokio::time::timeout(Duration::from_secs(10), ask).await.map_err(|_| crate::err("slow"))?? else { return Ok(()) };
    match connect(&host, port, &tag).await {
        Ok(mut out) => {
            s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            let _ = copy_bidirectional(&mut s, &mut out).await;
        }
        Err(_) => s.write_all(&[5, 4, 0, 1, 0, 0, 0, 0, 0, 0]).await?,
    }
    Ok(())
}

/// A plain address on this device that leads to one server, for the call library. It speaks to us
/// unencrypted within the device, and we speak TLS to the server. Closes when the guard is dropped.
/// Takes `wss://host/path`, and gives back what to use instead.
pub async fn tunnel(url: &str, tag: &str) -> io::Result<(String, Tunnel)> {
    let (scheme, rest) = url.split_once("://").ok_or_else(|| crate::err("not an address"))?;
    let secure = matches!(scheme, "wss" | "https");
    let (at, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
    let (host, port) = match at.rsplit_once(':').filter(|(h, _)| !h.contains(':') || h.ends_with(']')) { Some((h, p)) => (h, p.parse().map_err(|_| crate::err("not an address"))?), None => (at, if secure { 443 } else { 80 }) };
    let l = TcpListener::bind("127.0.0.1:0").await?;
    let here = l.local_addr()?;
    let (h, t, name) = (host.to_string(), tag.to_string(), at.to_string());
    let task = tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let (h, t, name) = (h.clone(), t.clone(), name.clone());
            tokio::spawn(async move { if let Err(e) = carry(s, &h, port, secure, &t, &name, here).await { log::warn!("call signalling: {e}") } });
        }
    });
    Ok((format!("ws://{here}{path}"), Tunnel(task)))
}

pub struct Tunnel(tokio::task::JoinHandle<()>);
impl Drop for Tunnel { fn drop(&mut self) { self.0.abort() } }

async fn carry(mut s: TcpStream, host: &str, port: u16, secure: bool, tag: &str, name: &str, here: SocketAddr) -> io::Result<()> {
    let mut head = vec![];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 65_536 { return Err(crate::err("too long")) }
        head.push(tokio::time::timeout(Duration::from_secs(10), s.read_u8()).await.map_err(|_| crate::err("slow"))??);
    }
    // The server decides by this name who the request is for.
    let head = String::from_utf8_lossy(&head).replace(&here.to_string(), name);
    let mut out = connect(host, port, tag).await?;
    if secure { out = tls::wrap(out, host, None).await? }
    out.write_all(head.as_bytes()).await?;
    out.flush().await?;
    let _ = copy_bidirectional(&mut s, &mut out).await;
    Ok(())
}

