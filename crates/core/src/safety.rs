//! Checks against the tricks that go round gaming servers: disguised links, disguised files, and
//! servers that point the app somewhere unprotected.

use crate::{ApiError, Result};
use url::Url;

/// Characters that reorder or hide text, so a file called `photo[flip]gpj.exe` shows as `photoexe.jpg`.
pub fn sneaky(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{200b}' | '\u{2060}' | '\u{feff}' | '\u{00ad}')
}

pub fn plain(s: &str) -> String {
    s.chars().filter(|c| !sneaky(*c) && !c.is_control()).collect()
}

fn local(u: &Url) -> bool {
    match u.host() {
        Some(url::Host::Domain(d)) => d == "localhost" || d.ends_with(".local"),
        Some(url::Host::Ipv4(i)) => i.is_loopback() || i.is_private(),
        Some(url::Host::Ipv6(i)) => i.is_loopback(),
        None => false,
    }
}

/// An address a server told us to use. Must be encrypted, unless the server itself is on this network.
pub fn endpoint(u: &str, origin: &str) -> Result<()> {
    if u.is_empty() { return Ok(()) }
    let bad = || ApiError::local("That server gave an address that isn't encrypted, so signing in isn't safe");
    let p = Url::parse(u).map_err(|_| bad())?;
    match p.scheme() {
        "https" | "wss" => Ok(()),
        "http" | "ws" if local(&p) && Url::parse(origin).is_ok_and(|o| local(&o)) => Ok(()),
        _ => Err(bad()),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LinkCheck {
    /// The real destination, in the form that shows look-alike letters.
    pub host: String,
    pub warnings: Vec<&'static str>,
}

const RUNS: &[&str] = &["exe", "msi", "msix", "appx", "scr", "bat", "cmd", "com", "pif", "ps1", "vbs", "vbe", "js", "jse", "wsf", "hta", "lnk", "url", "reg", "jar", "apk", "dll", "cpl", "chm", "iso", "img", "vhd", "vhdx", "xll", "deb", "rpm", "appimage", "run", "sh", "desktop"];
const ARCHIVES: &[&str] = &["zip", "rar", "7z", "gz", "xz", "tar", "cab"];

fn ext(name: &str) -> String {
    name.trim_end_matches(['.', ' ']).rsplit_once('.').map(|x| x.1.to_lowercase()).unwrap_or_default()
}

/// What to say before opening a file someone sent, if anything.
pub fn file_warning(name: &str) -> Option<&'static str> {
    let e = ext(name);
    if RUNS.contains(&e.as_str()) { Some("This file is a program. Game cheats, \"try my game\" builds and free-gift tools are how most accounts get stolen, even when a friend's account sends them.") }
    else if ARCHIVES.contains(&e.as_str()) { Some("Archives can hide programs. Don't run anything inside unless you were expecting it.") }
    else { None }
}

/// `None` if it isn't a web address at all.
pub fn link(url: &str) -> Option<LinkCheck> {
    let u = Url::parse(url).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
    let host = u.host_str()?.to_lowercase();
    let mut w = vec![];
    if host.split('.').any(|p| p.starts_with("xn--")) { w.push("The address uses unusual letters that can pass for another site.") }
    if !u.username().is_empty() || u.password().is_some() { w.push("The part before the @ is a disguise. The real site is the one shown above.") }
    if matches!(u.host(), Some(url::Host::Ipv4(_) | url::Host::Ipv6(_))) { w.push("It's a bare number, not a named site.") }
    if u.scheme() == "http" { w.push("The connection isn't encrypted.") }
    if let Some(f) = file_warning(u.path().rsplit('/').next().unwrap_or_default()) { w.push(f) }
    let words: Vec<&str> = host.split(['.', '-']).collect();
    let real = |d: &[&str]| d.iter().any(|d| host == *d || host.ends_with(&format!(".{d}")));
    for (name, sites) in [("fluxer", &["fluxer.com", "fluxer.app"][..]), ("stoat", &["stoat.chat"]), ("revolt", &["revolt.chat"]), ("discord", &["discord.com", "discord.gg", "discordapp.com"]), ("steam", &["steampowered.com", "steamcommunity.com"])] {
        if !real(sites) && words.iter().any(|x| x.starts_with(name) || x.ends_with(name) && name != "steam" || close(x, name)) { w.push("The name looks like a well-known site, but this isn't it."); break }
    }
    Some(LinkCheck { host, warnings: w })
}

/// One letter wrong, missing or extra, counting look-alikes such as `0` for `o`.
fn close(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.chars().map(|c| match c { '0' => 'o', '1' | '!' => 'l', '3' => 'e', '5' => 's', c => c }).collect();
    let b: Vec<char> = b.chars().collect();
    if a == b { return true }
    if a.len().abs_diff(b.len()) > 1 || b.len() < 6 { return false }
    let i = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    a[(i + 1).min(a.len())..] == b[(i + 1).min(b.len())..] || a[i..] == b[(i + 1).min(b.len())..] || a[(i + 1).min(a.len())..] == b[i..]
}

#[cfg(test)]
mod tests {
    use super::*;
    fn n(u: &str) -> usize { link(u).unwrap().warnings.len() }

    #[test]
    fn links() {
        for ok in ["https://example.com/a", "https://web.fluxer.com/x", "https://stoat.chat", "https://store.steampowered.com/app/1", "https://upstream.example.org"] { assert_eq!(n(ok), 0, "{ok}") }
        assert!(n("https://fluxer-gifts.com") > 0);
        assert!(n("https://f1uxer.com") > 0);
        assert!(n("https://steamcornmunity.com") > 0);
        assert!(n("https://bank.com@evil.net/") > 0);
        assert_eq!(link("https://bank.com@evil.net/").unwrap().host, "evil.net");
        assert!(n("https://fluхer.com") > 0, "a Cyrillic letter");
        assert!(n("https://a.com/free/Setup.EXE") > 0);
        assert!(link("javascript:alert(1)").is_none() && link("file:///etc/passwd").is_none());
    }
    #[test]
    fn files() {
        assert_eq!(plain("photo\u{202e}gpj.exe"), "photogpj.exe");
        assert!(file_warning("photogpj.exe").is_some() && file_warning("a.exe .").is_some() && file_warning("mods.ZIP").is_some());
        assert!(file_warning("win.png").is_none());
    }
    #[test]
    fn endpoints() {
        assert!(endpoint("wss://a.com/gw", "https://a.com").is_ok());
        assert!(endpoint("ws://a.com/gw", "https://a.com").is_err());
        assert!(endpoint("ws://127.0.0.1/gw", "https://a.com").is_err());
        assert!(endpoint("ws://127.0.0.1/gw", "http://192.168.1.2").is_ok());
    }
}
