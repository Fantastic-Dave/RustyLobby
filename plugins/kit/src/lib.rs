//! Write a plugin by implementing [`Plugin`] and handing it to [`plugin!`]. See `docs/PLUGINS.md`.
//!
//! A plugin only runs while it's being told something, one thing at a time, and gets a few seconds for
//! it. It has no clock, network or files of its own: everything goes through [`host`].

pub use rl_plugin_api as api;
pub use rl_plugin_api::*;
pub use serde_json::{from_str, json, Value};

pub mod web;

pub trait Plugin {
    fn start(settings: Values, account: Option<Values>) -> Self where Self: Sized;
    fn settings(&mut self, _settings: Values) {}
    fn timer(&mut self, _id: u32) {}
    fn opened(&mut self, _conn: u32) {}
    fn data(&mut self, _conn: u32, _data: Vec<u8>) {}
    fn closed(&mut self, _conn: u32, _why: String) {}
    /// Closed because nobody vouches for the server's certificate, or it isn't the one that was asked for.
    fn untrusted(&mut self, conn: u32, why: String, _fingerprint: String) { self.closed(conn, why) }
    /// Something the person said, during a call. `at` counts in steps of 10 ms.
    fn said(&mut self, _at: u32, _last: bool, _opus: &[u8]) {}
    /// Return `None` to answer later with [`host::answer`].
    fn ask(&mut self, _id: u64, _req: Req) -> Option<Result<Answer, String>> { Some(Err("This plugin can't do that".into())) }
    fn seen(&mut self, _what: Seen) {}
    fn stop(&mut self, _reason: &str) {}
}

/// What a plugin may ask of the app. Anything its permissions don't cover does nothing.
pub mod host {
    use super::*;
    use base64::{engine::general_purpose::STANDARD as B64, Engine};

    #[cfg(target_arch = "wasm32")]
    #[link(wasm_import_module = "rusty_lobby")]
    extern "C" {
        /// Gives the length of the reply, which waits until `take` copies it.
        #[link_name = "call"]
        fn ask(ptr: *const u8, len: usize) -> usize;
        fn take(ptr: *mut u8);
    }

    #[cfg(target_arch = "wasm32")]
    fn call(op: &Op) -> serde_json::Value {
        let q = serde_json::to_vec(op).unwrap_or_default();
        // SAFETY: the app reads `q` before returning, and writes exactly the length it gave.
        unsafe {
            let n = ask(q.as_ptr(), q.len());
            if n == 0 { return serde_json::Value::Null }
            let mut out = vec![0u8; n];
            take(out.as_mut_ptr());
            serde_json::from_slice(&out).unwrap_or_default()
        }
    }
    /// Starts with one of the `RAW_` numbers instead of JSON.
    #[cfg(target_arch = "wasm32")]
    fn raw(b: &[u8]) { unsafe { ask(b.as_ptr(), b.len()); } }
    #[cfg(not(target_arch = "wasm32"))]
    fn raw(b: &[u8]) { test::raw(b) }

    /// Outside the app, tests see what a plugin asked for.
    #[cfg(not(target_arch = "wasm32"))]
    fn call(op: &Op) -> serde_json::Value { test::call(op) }

    pub fn answer(id: u64, r: Result<Answer, String>) { let (ok, err) = match r { Ok(a) => (Some(a), None), Err(e) => (None, Some(e)) }; call(&Op::Answer { id, ok, err }); }
    pub fn tell(events: Vec<Ev>) { if !events.is_empty() { call(&Op::Tell { events }); } }
    pub fn timer(id: u32, ms: u64) { call(&Op::Timer { id, ms }); }
    pub fn connect(conn: u32, host: &str, port: u16, tls: bool, pin: &str) { call(&Op::Connect { conn, host: host.into(), port, tls, pin: pin.into(), identity: false }); }
    /// The same over TLS, and the server is shown a certificate that is this account's own.
    pub fn connect_as_me(conn: u32, host: &str, port: u16, pin: &str) { call(&Op::Connect { conn, host: host.into(), port, tls: true, pin: pin.into(), identity: true }); }
    /// Loose packets, which come as `data` one at a time. Needs the `udp` permission.
    pub fn udp(conn: u32, host: &str, port: u16) { call(&Op::Udp { conn, host: host.into(), port }); }
    /// Something `who` said, for the speakers. Their user ID is that number.
    pub fn play(who: u32, at: u32, last: bool, opus: &[u8]) { let mut b = Vec::with_capacity(opus.len() + 10); b.push(RAW_VOICE); b.extend(who.to_le_bytes()); b.extend(at.to_le_bytes()); b.push(last as u8); b.extend(opus); raw(&b) }
    pub fn write(conn: u32, data: &[u8]) { let mut b = Vec::with_capacity(data.len() + 5); b.push(RAW_WRITE); b.extend(conn.to_le_bytes()); b.extend(data); raw(&b) }
    pub fn write_text(conn: u32, text: &str) { call(&Op::WriteText { conn, text: text.into() }); }
    /// Easier through [`crate::web`].
    pub fn http(id: u32, method: &str, url: &str, headers: &[(String, String)], body: Option<Body>) { call(&Op::Http { id, method: method.into(), url: url.into(), headers: headers.to_vec(), body }); }
    pub fn socket(conn: u32, url: &str) { call(&Op::Socket { conn, url: url.into() }); }
    pub fn solve(id: u32, challenge: &serde_json::Value) { call(&Op::Solve { id, challenge: challenge.clone() }); }
    pub fn close(conn: u32) { call(&Op::Close { conn }); }
    pub fn log(text: &str) { call(&Op::Log { text: text.into() }); }
    pub fn notify(title: &str, text: &str) { call(&Op::Notify { title: title.into(), text: text.into() }); }
    pub fn save_account(fields: &Values) { call(&Op::SaveAccount { fields: fields.clone() }); }
    pub fn put(key: &str, value: &str) { call(&Op::Put { key: key.into(), value: value.into() }); }
    pub fn get(key: &str) -> String { call(&Op::Get { key: key.into() }).as_str().unwrap_or_default().into() }
    pub fn append(file: &str, text: &str) { call(&Op::Append { file: file.into(), text: text.into() }); }
    pub fn flush_every(secs: u32) { call(&Op::FlushEvery { secs }); }
    pub fn delete_file(file: &str) { call(&Op::DeleteFile { file: file.into() }); }
    /// Names and sizes.
    pub fn files() -> Vec<(String, u64)> { serde_json::from_value(call(&Op::Files)).unwrap_or_default() }
    pub fn tail(file: &str, max: u32) -> String { call(&Op::Tail { file: file.into(), max }).as_str().unwrap_or_default().into() }
    /// Unix milliseconds.
    pub fn now() -> i64 { call(&Op::Now).as_i64().unwrap_or_default() }
    /// The system's name, and whether it's a phone.
    pub fn device() -> (String, bool) { let d = call(&Op::Device); (d["os"].as_str().unwrap_or("Linux").into(), d["mobile"] == true) }
    pub fn offset(time: i64) -> i64 { call(&Op::Offset { time }).as_i64().unwrap_or_default() }
    pub fn random(bytes: u32) -> Vec<u8> { decode(call(&Op::Random { bytes }).as_str().unwrap_or_default()) }

    pub(crate) fn decode(s: &str) -> Vec<u8> { B64.decode(s).unwrap_or_default() }

    #[cfg(not(target_arch = "wasm32"))]
    pub mod test {
        use super::*;
        use std::cell::RefCell;
        thread_local! {
            static SAID: RefCell<Vec<Op>> = const { RefCell::new(vec![]) };
            static PLAYED: RefCell<Vec<(u32, u32, bool, Vec<u8>)>> = const { RefCell::new(vec![]) };
            static CLOCK: RefCell<i64> = const { RefCell::new(1_700_000_000_000) };
            static KEPT: RefCell<Values> = const { RefCell::new(Values::new()) };
            static FILES: RefCell<Values> = const { RefCell::new(Values::new()) };
        }
        pub(super) fn call(op: &Op) -> serde_json::Value {
            match op {
                Op::Now => return CLOCK.with_borrow_mut(|c| { *c += 1; *c }).into(),
                Op::Random { bytes } => return B64.encode(vec![7u8; *bytes as usize]).into(),
                Op::Get { key } => return KEPT.with_borrow(|k| k.get(key).cloned()).unwrap_or_default().into(),
                Op::Put { key, value } => KEPT.with_borrow_mut(|k| { k.insert(key.clone(), value.clone()); }),
                Op::Offset { .. } => return 0.into(),
                Op::Append { file, text } => FILES.with_borrow_mut(|f| f.entry(file.clone()).or_default().push_str(text)),
                Op::DeleteFile { file } => FILES.with_borrow_mut(|f| { f.remove(file); }),
                Op::Files => return serde_json::to_value(FILES.with_borrow(|f| f.iter().map(|(k, v)| (k.clone(), v.len() as u64)).collect::<Vec<_>>())).unwrap(),
                Op::Tail { file, .. } => return FILES.with_borrow(|f| f.get(file).cloned()).unwrap_or_default().into(),
                _ => {}
            }
            // Through JSON, as in the app, so a type that doesn't survive it shows up here.
            let j = serde_json::to_string(op).unwrap();
            SAID.with_borrow_mut(|s| s.push(serde_json::from_str(&j).unwrap()));
            serde_json::Value::Null
        }
        /// Writes are kept as the JSON kind, and what was played on its own.
        pub(super) fn raw(b: &[u8]) {
            let n = u32::from_le_bytes([b[1], b[2], b[3], b[4]]);
            match b[0] {
                RAW_WRITE => SAID.with_borrow_mut(|s| s.push(Op::Write { conn: n, data: B64.encode(&b[5..]) })),
                RAW_VOICE => PLAYED.with_borrow_mut(|p| p.push((n, u32::from_le_bytes([b[5], b[6], b[7], b[8]]), b[9] == 1, b[10..].to_vec()))),
                _ => panic!("{b:?}"),
            }
        }
        /// Who, when, whether they stopped, and the sound.
        pub fn played() -> Vec<(u32, u32, bool, Vec<u8>)> { PLAYED.with_borrow_mut(std::mem::take) }
        /// Everything asked for since the last time.
        pub fn said() -> Vec<Op> { SAID.with_borrow_mut(std::mem::take) }
        pub fn events() -> Vec<Ev> { said().into_iter().flat_map(|o| if let Op::Tell { events } = o { events } else { vec![] }).collect() }
        /// Text written to connections since the last time, one line each.
        pub fn written() -> Vec<String> { said().into_iter().filter_map(|o| if let Op::Write { data, .. } = o { Some(String::from_utf8_lossy(&decode(&data)).into_owned()) } else { None }).collect::<String>().split("\r\n").filter(|l| !l.is_empty()).map(String::from).collect() }
        pub fn files() -> Values { FILES.with_borrow(Clone::clone) }
        pub fn set_clock(ms: i64) { CLOCK.with_borrow_mut(|c| *c = ms) }
    }
}

/// Message IDs in the order the app needs: 13 digits of time, then 5 to tell apart what shares it.
pub fn message_id(time: i64, n: u32) -> String { format!("{:013}{:05}", time.clamp(0, 9_999_999_999_999), n % 100_000) }

/// Year, month, day, hour, minute and second of Unix milliseconds, in UTC. Add [`host::offset`] first for the person's own time.
pub fn date(ms: i64) -> (i64, i64, i64, i64, i64, i64) {
    let (day, s) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000) / 1000);
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1, s / 3600, s / 60 % 60, s % 60)
}

/// `2026-01-02T03:04:05.678Z` or with `+01:00` at the end, to Unix milliseconds.
pub fn parse_date(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let n = |r: std::ops::Range<usize>| s.get(r).filter(|x| x.bytes().all(|b| b.is_ascii_digit())).and_then(|x| x.parse::<i64>().ok());
    let (y, m, d, h, mi, se) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    let mut i = 19;
    let mut ms = 0;
    if b.get(19) == Some(&b'.') {
        i = 20;
        let mut unit = 100;
        while let Some(c) = b.get(i).filter(|c| c.is_ascii_digit()) { ms += (c - b'0') as i64 * unit; unit /= 10; i += 1 }
    }
    let zone = match b.get(i)? { b'Z' | b'z' => 0, c @ (b'+' | b'-') => (n(i + 1..i + 3)? * 60 + n(i + 4..i + 6)?) * if *c == b'-' { -1 } else { 1 }, _ => return None };
    // Days since 1970, counting years from March.
    let (y, m2) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * m2 + 2) / 5 + d - 1 - 719_468;
    Some(((days * 24 + h) * 60 + mi - zone) * 60_000 + se * 1000 + ms)
}

/// The other way round.
pub fn write_date(ms: i64) -> String { let (y, m, d, h, mi, s) = date(ms); format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{:03}Z", ms.rem_euclid(1000)) }

/// Takes out invisible characters and those that turn text around, which make a file name look like another.
pub fn plain(s: &str) -> String {
    s.chars().filter(|c| !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{200b}' | '\u{2060}' | '\u{feff}' | '\u{00ad}')).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates_survive_both_ways() {
        use super::*;
        assert_eq!(parse_date("2016-07-30T23:54:10.259Z"), Some(1_469_922_850_259));
        assert_eq!(parse_date("2026-12-27T19:05:00.5+01:00"), parse_date("2026-12-27T18:05:00.500000Z"));
        for t in [0, 951_782_400_123, 1_703_980_800_000, 4_102_444_799_999] { assert_eq!(parse_date(&write_date(t)), Some(t)) }
        for bad in ["", "yesterday", "2026-12-27", "2026-12-27T19:05:00"] { assert_eq!(parse_date(bad), None, "{bad}") }
    }
}

#[doc(hidden)]
pub fn run<P: Plugin>(slot: &mut Option<P>, raw: &[u8]) {
    if raw.first().is_some_and(|b| *b < b' ') {
        let four = |at: usize| raw.get(at..at + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
        match (raw[0], four(1), four(5), slot) {
            (RAW_DATA, Some(conn), _, Some(p)) if !web::ours(conn) => p.data(conn, raw[5..].to_vec()),
            (RAW_VOICE, _, Some(at), Some(p)) if raw.len() >= 10 => p.said(at, raw[9] == 1, &raw[10..]),
            _ => web::raw(raw),
        }
        return web::turn()
    }
    act(slot, raw);
    web::turn()
}

fn act<P: Plugin>(slot: &mut Option<P>, raw: &[u8]) {
    let Ok(i) = serde_json::from_slice::<In>(raw) else { return host::log("a message from the app wasn't understood") };
    if let In::Start { settings, account } = i { *slot = Some(P::start(settings, account)); return }
    if web::takes(&i) { return }
    let Some(p) = slot else { return };
    match i {
        In::Start { .. } | In::Solved { .. } => {}
        In::Settings { settings } => p.settings(settings),
        In::Timer { id } => p.timer(id),
        In::Opened { conn } => p.opened(conn),
        In::Closed { conn, why, cert } => if cert.is_empty() { p.closed(conn, why) } else { p.untrusted(conn, why, cert) },
        In::Ask { id, req } => if let Some(r) = p.ask(id, req) { host::answer(id, r) },
        In::Seen { what } => p.seen(*what),
        In::Stop { reason } => p.stop(&reason),
    }
}

/// `plugin!(MyPlugin, "plugin.json")`: the type, and its manifest next to `Cargo.toml`.
#[macro_export]
macro_rules! plugin {
    ($t:ty, $manifest:literal) => {
        #[cfg(target_arch = "wasm32")]
        const _: () = {
            const RAW: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $manifest));
            #[link_section = "rusty-lobby"]
            #[used]
            static MANIFEST: [u8; RAW.len()] = { let mut a = [0; RAW.len()]; let mut i = 0; while i < a.len() { a[i] = RAW[i]; i += 1 } a };

            static mut SLOT: Option<$t> = None;

            #[no_mangle]
            extern "C" fn rl_alloc(n: usize) -> *mut u8 { Box::leak(vec![0u8; n].into_boxed_slice()).as_mut_ptr() }

            #[no_mangle]
            extern "C" fn rl_run(ptr: *mut u8, n: usize) {
                // SAFETY: `ptr` came from `rl_alloc(n)` just before, and plugins have a single thread.
                unsafe {
                    let raw = Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, n));
                    $crate::run(&mut *std::ptr::addr_of_mut!(SLOT), &raw);
                }
            }
        };
    };
}
