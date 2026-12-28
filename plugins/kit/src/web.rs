//! Web requests, live connections and waiting, as ordinary `async` code.
//!
//! [`spawn`] starts something that goes on while the plugin does other things. Everything runs on the
//! plugin's one thread, a step at a time, each time the app has something for it.

use crate::{host, Body, In, RAW_DATA, RAW_HTTP};
use serde_json::Value;
use std::{cell::{Cell, RefCell}, collections::{HashMap, VecDeque}, fmt, future::{poll_fn, Future}, pin::Pin, rc::Rc, task::{Context, Poll, Waker}};

type Task = Pin<Box<dyn Future<Output = ()>>>;

/// From here on up, numbers belong to this module. A plugin's own timers and connections stay below.
const OURS: u32 = 1 << 30;
pub(crate) fn ours(conn: u32) -> bool { conn >= OURS }

thread_local! {
    static TASKS: RefCell<Vec<Task>> = const { RefCell::new(vec![]) };
    static NEW: RefCell<Vec<Task>> = const { RefCell::new(vec![]) };
    static MOVED: Cell<bool> = const { Cell::new(false) };
    static NEXT: Cell<u32> = const { Cell::new(OURS) };
    static ANSWERS: RefCell<HashMap<u32, Option<Response>>> = RefCell::default();
    static SOLVED: RefCell<HashMap<u32, Option<Option<String>>>> = RefCell::default();
    static TIMERS: RefCell<HashMap<u32, bool>> = RefCell::default();
    static LIVE: RefCell<HashMap<u32, VecDeque<Live>>> = RefCell::default();
}

fn number() -> u32 { NEXT.with(|n| { let x = n.get(); n.set(if x == u32::MAX { OURS } else { x + 1 }); x }) }

pub fn spawn(f: impl Future<Output = ()> + 'static) { NEW.with_borrow_mut(|n| n.push(Box::pin(f))); MOVED.set(true) }

/// Runs everything that can go on, until it's all waiting for the app again.
#[doc(hidden)]
pub fn turn() {
    let mut c = Context::from_waker(Waker::noop());
    while MOVED.replace(false) {
        let mut all = TASKS.with_borrow_mut(std::mem::take);
        all.append(&mut NEW.with_borrow_mut(std::mem::take));
        all.retain_mut(|t| t.as_mut().poll(&mut c).is_pending());
        TASKS.with_borrow_mut(|t| { all.append(t); *t = all });
    }
}

#[doc(hidden)]
pub fn raw(b: &[u8]) {
    let Some(n) = b.get(1..5).map(|n| u32::from_le_bytes([n[0], n[1], n[2], n[3]])) else { return };
    match b[0] {
        RAW_DATA => live(n, Live::Text(String::from_utf8_lossy(&b[5..]).into_owned())),
        RAW_HTTP if b.len() >= 7 => {
            let (status, rest) = (u16::from_le_bytes([b[5], b[6]]), &b[7..]);
            ANSWERS.with_borrow_mut(|a| if let Some(x) = a.get_mut(&n) { *x = Some(Response { status, body: rest.to_vec() }) });
            MOVED.set(true)
        }
        _ => {}
    }
}

/// Whether it was for this module and not the plugin itself.
#[doc(hidden)]
pub fn takes(i: &In) -> bool {
    MOVED.set(true);
    match i {
        In::Timer { id } if *id >= OURS => TIMERS.with_borrow_mut(|t| if let Some(x) = t.get_mut(id) { *x = true }),
        In::Opened { conn } if *conn >= OURS => live(*conn, Live::Open),
        In::Closed { conn, why, .. } if *conn >= OURS => live(*conn, Live::Closed(why.clone())),
        In::Solved { id, answer } => SOLVED.with_borrow_mut(|s| if let Some(x) = s.get_mut(id) { *x = Some(answer.clone()) }),
        _ => return false,
    }
    true
}

fn live(n: u32, l: Live) { LIVE.with_borrow_mut(|m| if let Some(q) = m.get_mut(&n) { q.push_back(l) }); MOVED.set(true) }

// ---------------------------------------------------------------- waiting

/// Done after `ms` milliseconds.
pub fn sleep(ms: u64) -> Sleep { let id = number(); TIMERS.with_borrow_mut(|t| t.insert(id, false)); host::timer(id, ms.max(20)); Sleep(id) }

pub struct Sleep(u32);
impl Sleep { pub fn over(&self) -> bool { TIMERS.with_borrow(|t| t.get(&self.0).copied().unwrap_or(true)) } }
impl Future for Sleep {
    type Output = ();
    fn poll(self: Pin<&mut Self>, _: &mut Context) -> Poll<()> { if self.over() { Poll::Ready(()) } else { Poll::Pending } }
}
impl Drop for Sleep { fn drop(&mut self) { if TIMERS.with_borrow_mut(|t| t.remove(&self.0)) == Some(false) { host::timer(self.0, 0) } } }

/// Hands things from one task to another.
pub struct Queue<T>(Rc<RefCell<VecDeque<T>>>);
impl<T> Clone for Queue<T> { fn clone(&self) -> Self { Queue(self.0.clone()) } }
impl<T> Default for Queue<T> { fn default() -> Self { Queue(Rc::default()) } }
impl<T> Queue<T> {
    pub fn push(&self, x: T) { self.0.borrow_mut().push_back(x); MOVED.set(true) }
    pub fn take(&self) -> Option<T> { self.0.borrow_mut().pop_front() }
    pub fn clear(&self) { self.0.borrow_mut().clear() }
}

// ---------------------------------------------------------------- requests

pub struct Response { pub status: u16, pub body: Vec<u8> }

struct Asked(u32);
impl Drop for Asked { fn drop(&mut self) { ANSWERS.with_borrow_mut(|a| { a.remove(&self.0); }) } }

pub async fn http(method: &str, url: &str, headers: &[(String, String)], body: Option<Body>) -> Response {
    let id = Asked(number());
    ANSWERS.with_borrow_mut(|a| a.insert(id.0, None));
    host::http(id.0, method, url, headers, body);
    poll_fn(|_| match ANSWERS.with_borrow_mut(|a| a.get_mut(&id.0).and_then(Option::take)) { Some(r) => Poll::Ready(r), None => Poll::Pending }).await
}

/// `None` when the app can't solve it either.
pub async fn solve(challenge: &Value) -> Option<String> {
    let id = number();
    SOLVED.with_borrow_mut(|s| s.insert(id, None));
    host::solve(id, challenge);
    let r = poll_fn(|_| match SOLVED.with_borrow_mut(|s| s.get_mut(&id).and_then(Option::take)) { Some(r) => Poll::Ready(r), None => Poll::Pending }).await;
    SOLVED.with_borrow_mut(|s| s.remove(&id));
    r
}

#[derive(Clone, Debug, Default)]
pub struct Error { pub status: u16, pub code: String, pub message: String, pub body: Value }
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(message: impl Into<String>) -> Self { Error { message: message.into(), ..Default::default() } }
    /// With everything the server said, for people looking into an API.
    pub fn whole(self) -> Self { if self.body.is_null() { self } else { Error::new(format!("Error {}: {self}\n\n{}", self.status, serde_json::to_string_pretty(&self.body).unwrap_or_default())) } }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.message.is_empty() { f.write_str(&self.message) } else if !self.code.is_empty() { f.write_str(&words(&self.code)) } else { write!(f, "The server answered with error {}", self.status) }
    }
}
impl From<Error> for String { fn from(e: Error) -> String { e.to_string() } }

/// `MISSING_PERMISSIONS` or `MissingPermission` to "Missing permission(s)".
fn words(code: &str) -> String {
    let mut out = String::new();
    let snake = code.contains('_');
    for (i, c) in code.chars().enumerate() {
        if c == '_' || i > 0 && !snake && c.is_uppercase() { out.push(' ') }
        if c != '_' { if i > 0 { out.extend(c.to_lowercase()) } else { out.push(c) } }
    }
    out
}

/// One service, with what every request to it carries.
#[derive(Clone, Default)]
pub struct Rest { pub base: String, pub headers: Vec<(String, String)> }

impl Rest {
    pub fn new(base: &str, headers: &[(&str, &str)]) -> Self { Rest { base: base.trim_end_matches('/').into(), headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() } }

    pub async fn send(&self, method: &str, path: &str, more: &[(&str, &str)], body: Option<Body>) -> Result<Value> {
        let mut h = self.headers.clone();
        h.extend(more.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let r = http(method, &format!("{}{path}", self.base), &h, body).await;
        if r.status == 0 { return Err(Error::new(String::from_utf8_lossy(&r.body))) }
        let body = if r.body.is_empty() { Value::Null } else { serde_json::from_slice(&r.body).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&r.body).into_owned())) };
        if (200..300).contains(&r.status) { return Ok(body) }
        if r.status == 429 { return Err(Error { status: 429, code: "RATE_LIMITED".into(), message: "You're doing that too fast. Try again in a moment.".into(), body: Value::Null }) }
        let code = body["code"].as_str().or(body["type"].as_str()).unwrap_or_default().to_string();
        let message = body["errors"][0]["message"].as_str().or(body["message"].as_str()).unwrap_or_default().to_string();
        Err(Error { status: r.status, code, message, body })
    }
    pub async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> { self.send(method, path, &[], body.map(Body::Json)).await }
    pub async fn get(&self, path: &str) -> Result<Value> { self.call("GET", path, None).await }
}

/// Escapes one part of a path, so what's in it can't lead elsewhere.
pub fn seg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() { if b.is_ascii_alphanumeric() || b"-_.~@".contains(&b) { out.push(b as char) } else { out.push_str(&format!("%{b:02X}")) } }
    out
}

// ---------------------------------------------------------------- live connections

pub enum Live {
    Open,
    Text(String),
    /// The last one. `why` starts with the server's own number for it, if it gave one: `4004 reason`.
    Closed(String),
}

/// A WebSocket. Closes when it's dropped.
pub struct Socket(u32);

impl Socket {
    pub fn open(url: &str) -> Self { let id = number(); LIVE.with_borrow_mut(|l| l.insert(id, VecDeque::new())); host::socket(id, url); Socket(id) }
    pub fn send(&self, text: &str) { host::write_text(self.0, text) }
    pub fn take(&self) -> Option<Live> { LIVE.with_borrow_mut(|l| l.get_mut(&self.0).and_then(VecDeque::pop_front)) }
}
impl Drop for Socket { fn drop(&mut self) { LIVE.with_borrow_mut(|l| l.remove(&self.0)); host::close(self.0) } }

/// What a live connection woke up for.
pub enum Next<T> { Beat, Command(T), Live(Live) }

/// Waits for the timer, a command (once `ready`) or the connection, whichever comes first.
pub async fn next<T>(beat: &Sleep, commands: &Queue<T>, ready: bool, s: &Socket) -> Next<T> {
    poll_fn(|_| {
        if beat.over() { return Poll::Ready(Next::Beat) }
        if ready { if let Some(c) = commands.take() { return Poll::Ready(Next::Command(c)) } }
        s.take().map_or(Poll::Pending, |l| Poll::Ready(Next::Live(l)))
    }).await
}

/// Answers a question from the app when `f` is done.
pub fn answer(id: u64, f: impl Future<Output = std::result::Result<crate::Answer, String>> + 'static) { spawn(async move { host::answer(id, f.await) }) }

/// Forgets every task. For tests, which share a thread.
pub fn reset() { TASKS.with_borrow_mut(Vec::clear); NEW.with_borrow_mut(Vec::clear) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_read_as_words() {
        assert_eq!(words("MISSING_PERMISSIONS"), "Missing permissions");
        assert_eq!(words("InvalidCredentials"), "Invalid credentials");
    }
    #[test]
    fn segments_cannot_escape_their_path() {
        assert_eq!(seg("../a?b#c"), "..%2Fa%3Fb%23c");
        assert_eq!(seg("👍"), "%F0%9F%91%8D");
    }
    #[test]
    fn tasks_wait_for_the_app() {
        let got: Queue<String> = Queue::default();
        let q = got.clone();
        spawn(async move {
            sleep(500).await;
            let r = Rest::new("https://x.example/", &[("A", "b")]).call("POST", "/y", Some(serde_json::json!({"n": 1}))).await;
            q.push(format!("{:?}", r.map(|v| v["ok"].clone())));
        });
        turn();
        let said = host::test::said();
        let crate::Op::Timer { id, ms: 500 } = said[0] else { panic!("{said:?}") };
        assert!(takes(&In::Timer { id })); turn();
        let said = host::test::said();
        let crate::Op::Http { id, url, headers, .. } = &said[0] else { panic!("{said:?}") };
        assert_eq!((url.as_str(), headers[0].0.as_str()), ("https://x.example/y", "A"));
        assert!(got.take().is_none());
        let mut b = vec![RAW_HTTP]; b.extend(id.to_le_bytes()); b.extend(200u16.to_le_bytes()); b.extend(br#"{"ok":7}"#);
        raw(&b); turn();
        assert_eq!(got.take().as_deref(), Some("Ok(Number(7))"));
    }
}
