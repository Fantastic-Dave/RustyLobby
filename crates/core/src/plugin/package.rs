//! A plugin is one `.wasm` file with its manifest inside, in a section called `rusty-lobby`.

use super::api::{FieldKind, Manifest, API};
use sha2::{Digest, Sha256};

pub const MAX: usize = 16 << 20;

pub fn hash(code: &[u8]) -> String { hex::encode(Sha256::digest(code)) }

pub fn manifest(code: &[u8]) -> Result<Manifest, String> {
    if code.len() > MAX { return Err("The plugin is too big".into()) }
    let raw = section(code).ok_or("That isn't a Rusty Lobby plugin")?;
    let m: Manifest = serde_json::from_slice(raw).map_err(|e| format!("The plugin's description has a mistake: {e}"))?;
    check(&m)?;
    Ok(m)
}

fn number(b: &[u8], at: &mut usize) -> Option<usize> {
    let mut n = 0usize;
    for shift in (0..35).step_by(7) {
        let x = *b.get(*at)?;
        *at += 1;
        n |= ((x & 0x7f) as usize).checked_shl(shift)?;
        if x & 0x80 == 0 { return Some(n) }
    }
    None
}

/// Finds the section without running or even preparing any of the code.
fn section(b: &[u8]) -> Option<&[u8]> {
    if b.get(..8)? != b"\0asm\x01\0\0\0" { return None }
    let mut at = 8;
    while at < b.len() {
        let id = b[at];
        at += 1;
        let len = number(b, &mut at)?;
        let body = b.get(at..at.checked_add(len)?)?;
        at += len;
        if id != 0 { continue }
        let mut i = 0;
        let n = number(body, &mut i)?;
        if body.get(i..i.checked_add(n)?)? == b"rusty-lobby" { return Some(&body[i + n..]) }
    }
    None
}

fn check(m: &Manifest) -> Result<(), String> {
    if m.api != API { return Err(format!("This plugin was made for {} version of Rusty Lobby", if m.api > API { "a newer" } else { "an older" })) }
    let id = |s: &str| (2..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !s.starts_with('-');
    if !id(&m.id) { return Err("The plugin's id may only have lower-case letters, digits and dashes".into()) }
    // These appear in questions about trust, where a hidden or turned-around letter could mislead.
    let shown = |s: &str, max: usize| s.chars().count() <= max && !s.chars().any(|c| c.is_control() || crate::safety::sneaky(c));
    if m.name.trim().is_empty() || ![(&m.name, 40), (&m.version, 20), (&m.author, 60), (&m.about, 400)].iter().all(|(s, n)| shown(s, *n)) { return Err("The plugin's name or description can't be shown".into()) }
    for c in &m.permissions.connect {
        let ok = c == "account" || c.rsplit_once(':').is_some_and(|(h, p)| p.parse::<u16>().is_ok_and(|p| p > 0) && h.contains('.') && h.bytes().all(|b| b.is_ascii_alphanumeric() || b"-.".contains(&b)));
        if !ok { return Err(format!("The plugin asks to connect to \"{}\", which isn't a server", c.chars().take(40).collect::<String>())) }
    }
    if m.permissions.connect.len() > 20 { return Err("The plugin asks to connect to too many servers".into()) }
    let mut fields: Vec<_> = m.settings.iter().collect();
    if let Some(n) = &m.network {
        if !(1..=2).contains(&n.tag.chars().count()) || !shown(&n.about, 400) { return Err("The plugin's network needs a tag of one or two letters".into()) }
        if m.permissions.connect.iter().any(|c| c == "account") && !n.fields.iter().any(|f| f.id == "server") { return Err("The plugin's network has no server field".into()) }
        if !n.full && !m.permissions.voice && n.can.contains(&super::api::Can::Voice) { return Err("The plugin's network has voice, but it doesn't ask for the permission".into()) }
        if n.fields.iter().any(|f| f.id.starts_with('_')) { return Err("The plugin uses a name the app keeps for itself".into()) }
        fields.extend(&n.fields);
    }
    fields.extend(m.menus.iter().flat_map(|x| &x.form));
    if fields.len() > 80 || m.menus.len() > 60 { return Err("The plugin has too many settings".into()) }
    for f in fields {
        if f.id.is_empty() || !shown(&f.label, 80) || !shown(&f.note, 300) { return Err("One of the plugin's settings can't be shown".into()) }
        if f.kind == FieldKind::Choice && f.choices.is_empty() { return Err(format!("\"{}\" has nothing to choose from", f.label)) }
    }
    if m.menus.iter().any(|x| x.label.trim().is_empty() || !shown(&x.label, 60) || !shown(&x.note, 300)) { return Err("One of the plugin's menu entries can't be shown".into()) }
    Ok(())
}

/// Wraps a manifest as a file with no code in it.
#[cfg(test)]
pub fn empty(json: &str) -> Vec<u8> {
    let mut b = b"\0asm\x01\0\0\0".to_vec();
    b.push(0);
    let len = |mut n: usize| { let mut v = vec![]; loop { let x = (n & 0x7f) as u8; n >>= 7; if n == 0 { v.push(x); return v } v.push(x | 0x80) } };
    b.extend(len(json.len() + 12));
    b.push(11);
    b.extend(b"rusty-lobby");
    b.extend(json.as_bytes());
    b
}
