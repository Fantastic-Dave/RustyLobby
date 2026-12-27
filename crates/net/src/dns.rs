//! Names to addresses. Normally the system does it. With a chosen interface it can't be asked,
//! because its question would leave by whatever way the system likes, and show it to that network.

#[cfg(any(test, not(target_os = "android")))]
use crate::tls;
use crate::{err, faces, Route};
use std::{collections::HashMap, io, net::IpAddr, sync::Mutex, time::{Duration, Instant}};

static KNOWN: Mutex<Option<HashMap<String, (Instant, Vec<IpAddr>)>>> = Mutex::new(None);

pub fn forget() { *KNOWN.lock().unwrap() = None }

pub async fn look_up(r: &Route, host: &str) -> io::Result<Vec<IpAddr>> {
    if let Ok(ip) = host.parse() { return Ok(vec![ip]) }
    if host.to_ascii_lowercase().ends_with(".onion") { return Err(err(".onion addresses only work through Tor")) }
    if r.interface.is_empty() {
        let v: Vec<IpAddr> = tokio::net::lookup_host((host, 0)).await.map_err(|_| err(format!("{host} wasn't found")))?.map(|a| a.ip()).collect();
        return if v.is_empty() { Err(err(format!("{host} wasn't found"))) } else { Ok(v) };
    }
    if let Some((at, v)) = KNOWN.lock().unwrap().as_ref().and_then(|k| k.get(host)) { if at.elapsed() < Duration::from_secs(300) { return Ok(v.clone()) } }
    let face = faces::find(&r.interface)?;
    let v = ask(&face, host).await?;
    if v.is_empty() { return Err(err(format!("{host} wasn't found"))) }
    let mut k = KNOWN.lock().unwrap();
    let k = k.get_or_insert_default();
    if k.len() > 500 { k.clear() }
    k.insert(host.into(), (Instant::now(), v.clone()));
    Ok(v)
}

/// Android can put the question to that network's own name servers.
#[cfg(target_os = "android")]
async fn ask(face: &faces::Interface, host: &str) -> io::Result<Vec<IpAddr>> {
    let (net, h) = (face.handle, host.to_string());
    tokio::task::spawn_blocking(move || faces::android_look_up(net, &h)).await.map_err(|e| err(e.to_string()))?
}

/// Encrypted, to Cloudflare or Quad9, and sent through the chosen interface like everything else.
#[cfg(not(target_os = "android"))]
async fn ask(face: &faces::Interface, host: &str) -> io::Result<Vec<IpAddr>> {
    let (a, b) = tokio::join!(both(face, host, "A"), both(face, host, "AAAA"));
    let has = |six: bool| face.ips.iter().any(|i| i.is_ipv6() == six && !matches!(i, IpAddr::V6(v) if (v.segments()[0] & 0xffc0) == 0xfe80));
    let mut out = a?;
    if has(true) { out.extend(b.unwrap_or_default()) }
    Ok(out)
}

#[cfg(not(target_os = "android"))]
async fn both(face: &faces::Interface, host: &str, kind: &str) -> io::Result<Vec<IpAddr>> {
    match json(face, IpAddr::from([1, 1, 1, 1]), 443, "/dns-query", host, kind).await { Ok(v) => Ok(v), Err(_) => json(face, IpAddr::from([9, 9, 9, 9]), 5053, "/dns-query", host, kind).await }
}

#[cfg(not(target_os = "android"))]
async fn json(face: &faces::Interface, at: IpAddr, port: u16, path: &str, host: &str, kind: &str) -> io::Result<Vec<IpAddr>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if !host.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b)) { return Err(err("that isn't a server name")) }
    let go = async {
        let s = crate::dial_ips(&[at], port, Some(face)).await?;
        let mut s = tls::wrap(Box::new(s), &at.to_string(), None).await?;
        s.write_all(format!("GET {path}?name={host}&type={kind} HTTP/1.0\r\nHost: {at}\r\nAccept: application/dns-json\r\n\r\n").as_bytes()).await?;
        s.flush().await?;
        let mut raw = vec![];
        // Some servers end without saying goodbye properly. What arrived still counts.
        let _ = (&mut s).take(65_536).read_to_end(&mut raw).await;
        Ok::<_, io::Error>(answers(&raw))
    };
    tokio::time::timeout(Duration::from_secs(8), go).await.map_err(|_| err("name servers didn't answer"))??.ok_or_else(|| err("name servers didn't answer"))
}

#[cfg(any(test, not(target_os = "android")))]
pub(crate) fn answers(raw: &[u8]) -> Option<Vec<IpAddr>> {
    let t = String::from_utf8_lossy(raw);
    let (head, body) = t.split_once("\r\n\r\n")?;
    if head.split(' ').nth(1) != Some("200") { return None }
    // From the first brace to the last, which also skips the sizes a chunked answer puts between.
    let v: serde_json::Value = serde_json::from_str(body.get(body.find('{')?..=body.rfind('}')?)?).ok()?;
    if v["Status"].as_i64() != Some(0) && v["Status"].as_i64() != Some(3) { return None }
    Some(v["Answer"].as_array().map(|l| l.iter().filter_map(|a| a["data"].as_str()?.parse().ok()).collect()).unwrap_or_default())
}
