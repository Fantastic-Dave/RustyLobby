//! What goes over the line: Mumble's messages, which are Protocol Buffers with a small header, and its
//! voice packets.

/// The kinds of message, by their number on the line.
pub mod kind {
    pub const VERSION: u16 = 0;
    pub const TUNNEL: u16 = 1;
    pub const AUTHENTICATE: u16 = 2;
    pub const PING: u16 = 3;
    pub const REJECT: u16 = 4;
    pub const SERVER_SYNC: u16 = 5;
    pub const CHANNEL_REMOVE: u16 = 6;
    pub const CHANNEL_STATE: u16 = 7;
    pub const USER_REMOVE: u16 = 8;
    pub const USER_STATE: u16 = 9;
    pub const TEXT_MESSAGE: u16 = 11;
    pub const PERMISSION_DENIED: u16 = 12;
    pub const CRYPT_SETUP: u16 = 15;
    pub const REQUEST_BLOB: u16 = 23;
    pub const SERVER_CONFIG: u16 = 24;
}

/// Nothing a server sends for a good reason is bigger. Pictures in messages stay well below it.
pub const MAX: usize = 8 << 20;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Put(pub Vec<u8>);

impl Put {
    pub fn new() -> Put { Put::default() }
    fn var(&mut self, mut n: u64) { while n >= 0x80 { self.0.push(n as u8 | 0x80); n >>= 7 } self.0.push(n as u8) }
    pub fn num(mut self, field: u32, n: u64) -> Put { self.var((field as u64) << 3); self.var(n); self }
    pub fn flag(self, field: u32, on: bool) -> Put { self.num(field, on as u64) }
    pub fn bytes(mut self, field: u32, b: &[u8]) -> Put { self.var((field as u64) << 3 | 2); self.var(b.len() as u64); self.0.extend(b); self }
    pub fn text(self, field: u32, s: &str) -> Put { self.bytes(field, s.as_bytes()) }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Is<'a> { Num(u64), Bytes(&'a [u8]) }

/// A message taken apart. Whatever is damaged ends it early.
pub struct Got<'a>(Vec<(u32, Is<'a>)>);

impl<'a> Got<'a> {
    pub fn new(mut b: &'a [u8]) -> Got<'a> {
        let mut v = vec![];
        while !b.is_empty() && v.len() < 10_000 {
            let Some((key, r)) = var(b) else { break };
            let field = (key >> 3) as u32;
            b = match key & 7 {
                0 => { let Some((n, r)) = var(r) else { break }; v.push((field, Is::Num(n))); r }
                2 => {
                    let Some((n, r)) = var(r) else { break };
                    if n > r.len() as u64 { break }
                    let (x, r) = r.split_at(n as usize);
                    v.push((field, Is::Bytes(x)));
                    r
                }
                1 if r.len() >= 8 => &r[8..],
                5 if r.len() >= 4 => &r[4..],
                _ => break,
            }
        }
        Got(v)
    }
    pub fn num(&self, field: u32) -> Option<u64> { self.0.iter().rev().find_map(|(f, x)| match x { Is::Num(n) if *f == field => Some(*n), _ => None }) }
    pub fn id(&self, field: u32) -> Option<u32> { self.num(field).map(|n| n as u32) }
    pub fn flag(&self, field: u32) -> Option<bool> { self.num(field).map(|n| n != 0) }
    pub fn bytes(&self, field: u32) -> Option<&'a [u8]> { self.0.iter().rev().find_map(|(f, x)| match x { Is::Bytes(b) if *f == field => Some(*b), _ => None }) }
    pub fn text(&self, field: u32) -> Option<String> { self.bytes(field).map(|b| String::from_utf8_lossy(b).into_owned()) }
    /// Numbers can come one by one or packed together.
    pub fn ids(&self, field: u32) -> Vec<u32> {
        let mut v = vec![];
        for (_, x) in self.0.iter().filter(|(f, _)| *f == field) {
            match x { Is::Num(n) => v.push(*n as u32), Is::Bytes(mut b) => while let Some((n, r)) = var(b) { v.push(n as u32); b = r } }
        }
        v
    }
}

fn var(b: &[u8]) -> Option<(u64, &[u8])> {
    let mut n = 0u64;
    for (i, x) in b.iter().enumerate().take(10) {
        n |= ((x & 0x7f) as u64) << (7 * i);
        if x & 0x80 == 0 { return Some((n, &b[i + 1..])) }
    }
    None
}

pub fn frame(kind: u16, body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(body.len() + 6);
    v.extend(kind.to_be_bytes());
    v.extend((body.len() as u32).to_be_bytes());
    v.extend(body);
    v
}

/// Takes the first whole message out of what has arrived. `Err` when it can't be Mumble.
pub fn unframe(buf: &mut Vec<u8>) -> Result<Option<(u16, Vec<u8>)>, ()> {
    if buf.len() < 6 { return Ok(None) }
    let kind = u16::from_be_bytes([buf[0], buf[1]]);
    let len = u32::from_be_bytes([buf[2], buf[3], buf[4], buf[5]]) as usize;
    if kind > 200 || len > MAX { return Err(()) }
    if buf.len() < 6 + len { return Ok(None) }
    let body = buf[6..6 + len].to_vec();
    buf.drain(..6 + len);
    Ok(Some((kind, body)))
}

// ---------------------------------------------------------------- voice

const OPUS: u8 = 4;
const PING: u8 = 1;
const LAST: u64 = 0x2000;

/// Mumble's own way of writing numbers in voice packets.
pub fn put(v: &mut Vec<u8>, n: u64) {
    match n {
        0..=0x7f => v.push(n as u8),
        0x80..=0x3fff => v.extend([(n >> 8) as u8 | 0x80, n as u8]),
        0x4000..=0x1f_ffff => v.extend([(n >> 16) as u8 | 0xc0, (n >> 8) as u8, n as u8]),
        0x20_0000..=0xfff_ffff => v.extend([(n >> 24) as u8 | 0xe0, (n >> 16) as u8, (n >> 8) as u8, n as u8]),
        0x1000_0000..=0xffff_ffff => { v.push(0xf0); v.extend((n as u32).to_be_bytes()) }
        _ => { v.push(0xf4); v.extend(n.to_be_bytes()) }
    }
}

pub fn get(b: &[u8]) -> Option<(u64, &[u8])> {
    let f = *b.first()? as u64;
    let more = |n: usize, top: u64| -> Option<(u64, &[u8])> { Some((b.get(1..1 + n)?.iter().fold(top, |a, x| a << 8 | *x as u64), &b[1 + n..])) };
    match f {
        0..=0x7f => more(0, f),
        0x80..=0xbf => more(1, f & 0x3f),
        0xc0..=0xdf => more(2, f & 0x1f),
        0xe0..=0xef => more(3, f & 0x0f),
        0xf0..=0xf3 => more(4, 0),
        0xf4..=0xf7 => more(8, 0),
        // Negative numbers, which nothing here has a use for.
        _ => None,
    }
}

#[derive(Debug, PartialEq)]
pub enum Voice<'a> { Ping(u64), Said { who: u32, at: u32, last: bool, opus: &'a [u8] } }

/// What the server passes on.
pub fn voice(b: &[u8]) -> Option<Voice<'_>> {
    let (head, r) = b.split_first()?;
    match head >> 5 {
        PING => get(r).map(|x| Voice::Ping(x.0)),
        OPUS => {
            let (who, r) = get(r)?;
            let (at, r) = get(r)?;
            let (len, r) = get(r)?;
            Some(Voice::Said { who: who as u32, at: at as u32, last: len & LAST != 0, opus: r.get(..(len & 0x1fff) as usize)? })
        }
        // Codecs from before 2012.
        _ => None,
    }
}

pub fn say(at: u32, last: bool, opus: &[u8]) -> Vec<u8> {
    let mut v = vec![OPUS << 5];
    put(&mut v, at as u64);
    put(&mut v, opus.len().min(0x1fff) as u64 | if last { LAST } else { 0 });
    v.extend(&opus[..opus.len().min(0x1fff)]);
    v
}

pub fn ping(time: u64) -> Vec<u8> { let mut v = vec![PING << 5]; put(&mut v, time); v }
