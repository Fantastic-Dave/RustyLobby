//! The sandbox. One of these runs one copy of a plugin, on a thread of its own.

use super::{api::*, session::Inner, Plugin};
use crate::Event;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use std::{collections::HashMap, sync::{mpsc::{Receiver, RecvTimeoutError, Sender}, Arc, OnceLock}, time::{Duration, Instant}};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, sync::{mpsc, Semaphore}};
use wasmi::{Caller, Config, Engine, Error, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, TypedFunc};

/// Steps for one thing it's told. A second or two on a slow phone, and then it's stopped.
const FUEL: u64 = 1_500_000_000;
const MEMORY: usize = 96 << 20;
/// A full network holds every server's people.
const MORE: usize = 256 << 20;
const CONNECTIONS: usize = 4;
/// Far beyond any real answer; stops a hostile server from filling memory.
const ANSWER: usize = 32 << 20;

fn engine() -> &'static Engine {
    static E: OnceLock<Engine> = OnceLock::new();
    E.get_or_init(|| { let mut c = Config::default(); c.consume_fuel(true); Engine::new(&c) })
}

pub fn prepare(code: &[u8]) -> Result<Module, String> {
    Module::new(engine(), code).map_err(|e| format!("The plugin is damaged: {e}"))
}

/// What the thread wakes up for.
pub enum Wake {
    Tell(In),
    /// Holds a place in the connection's queue until it has been dealt with.
    Data(u32, u32, Vec<u8>, tokio::sync::OwnedSemaphorePermit),
    Opened(u32, u32),
    Closed(u32, u32, String),
    /// Closed over the certificate, whose fingerprint comes last.
    Untrusted(u32, u32, String, String),
    /// Our own voice. Counts how far the plugin is behind.
    Said(Vec<u8>, tokio::sync::OwnedSemaphorePermit),
    /// An answer to a request, as the plugin gets it.
    Raw(Vec<u8>),
}

struct Conn { serial: u32, out: mpsc::UnboundedSender<Vec<u8>>, waiting: Arc<std::sync::atomic::AtomicUsize> }

struct Host {
    plugin: Arc<Plugin>,
    session: std::sync::Weak<Inner>,
    /// Tells this copy's memory from another account's.
    who: String,
    account: Option<Values>,
    events: mpsc::UnboundedSender<Event>,
    wake: Sender<Wake>,
    conns: HashMap<u32, Conn>,
    serial: u32,
    timers: HashMap<u32, Instant>,
    limits: StoreLimits,
    reply: Vec<u8>,
    translate: super::session::Translate,
    http: Option<reqwest::Client>,
    /// Servers the person's own one says it's made of.
    named: Named,
    places: Arc<Semaphore>,
}

type Named = Arc<std::sync::Mutex<std::collections::HashSet<(String, u16)>>>;

pub struct Setup {
    pub plugin: Arc<Plugin>,
    pub session: std::sync::Weak<Inner>,
    pub account: Option<Values>,
    pub events: mpsc::UnboundedSender<Event>,
    pub wake: Sender<Wake>,
}

/// Runs until it's told to stop. A plugin that crashes starts again, a little later each time.
pub fn run(s: Setup, rx: Receiver<Wake>) {
    let name = s.plugin.manifest.name.clone();
    let mut account = s.account.clone();
    for go in 0u32.. {
        let started = Instant::now();
        let why = match life(&s, &mut account, &rx) { Ok(()) => return, Err(e) => e };
        log::error!("plugin {name}: {why}");
        if let Some(i) = s.session.upgrade() { i.fail("The plugin stopped working") }
        // One that ran for a while gets another chance soon. One that keeps falling over doesn't.
        if go >= 4 && started.elapsed() < Duration::from_secs(600) { let _ = s.events.send(Event::Disconnected(format!("{name} keeps failing and was stopped: {why}"))); return drain(&rx) }
        if s.events.send(Event::Disconnected(format!("{name} failed and is starting again: {why}"))).is_err() { return }
        let until = Instant::now() + Duration::from_secs(5 * (go as u64 + 1));
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) { Ok(Wake::Tell(In::Stop { .. })) | Err(RecvTimeoutError::Disconnected) => return, _ => {} }
        }
    }
}

fn drain(rx: &Receiver<Wake>) { while let Ok(w) = rx.recv() { if let Wake::Tell(In::Stop { .. }) = w { return } } }

fn life(s: &Setup, account: &mut Option<Values>, rx: &Receiver<Wake>) -> Result<(), String> {
    let module = s.plugin.module()?;
    let short = |e: Error| match e.as_trap_code() {
        Some(wasmi::TrapCode::OutOfFuel) => "it took too long".to_string(),
        Some(wasmi::TrapCode::UnreachableCodeReached) => "it gave up".into(),
        Some(wasmi::TrapCode::MemoryOutOfBounds) => "it used memory that isn't its own".into(),
        Some(wasmi::TrapCode::StackOverflow) => "it called itself too deeply".into(),
        _ => e.to_string().chars().take(200).collect(),
    };
    let who = account.as_ref().map_or_else(|| "app".to_string(), |a| crate::rest::tag(&["server", "nick", "username", "name", "token"].map(|k| a.get(k).map(String::as_str).unwrap_or_default()).join("|")));
    let host = Host {
        plugin: s.plugin.clone(), session: s.session.clone(), who, account: account.clone(), events: s.events.clone(), wake: s.wake.clone(), conns: HashMap::new(), serial: 0, timers: HashMap::new(),
        limits: StoreLimitsBuilder::new().memory_size(if s.plugin.full() { MORE } else { MEMORY }).memories(1).tables(4).table_elements(100_000).instances(1).trap_on_grow_failure(true).build(),
        reply: vec![], translate: Default::default(), http: None, named: Default::default(), places: Arc::new(Semaphore::new(8)),
    };
    let mut store = Store::new(engine(), host);
    store.limiter(|h| &mut h.limits);
    let mut link = Linker::new(engine());
    link.func_wrap("rusty_lobby", "call", |mut c: Caller<'_, Host>, ptr: u32, len: u32| -> Result<u32, Error> {
        // The work done here isn't free either.
        let fuel = c.get_fuel()?;
        c.set_fuel(fuel.saturating_sub(20_000 + len as u64 * 50))?;
        let raw = { let m = memory(&c)?; m.data(&c).get(ptr as usize..(ptr as usize).saturating_add(len as usize)).ok_or_else(|| Error::new("it pointed outside its memory"))?.to_vec() };
        if raw.first().is_some_and(|b| *b < b' ') { c.data_mut().raw(&raw); return Ok(0) }
        let v = match serde_json::from_slice::<Op>(&raw) {
            Ok(op) => c.data_mut().op(op),
            Err(e) => { log::warn!("plugin {}: {e}", c.data().plugin.manifest.id); serde_json::Value::Null }
        };
        c.data_mut().reply = if v.is_null() { vec![] } else { serde_json::to_vec(&v).unwrap_or_default() };
        Ok(c.data().reply.len() as u32)
    }).map_err(|e| e.to_string())?;
    link.func_wrap("rusty_lobby", "take", |mut c: Caller<'_, Host>, ptr: u32| -> Result<(), Error> {
        let r = std::mem::take(&mut c.data_mut().reply);
        let m = memory(&c)?;
        m.write(&mut c, ptr as usize, &r).map_err(|_| Error::new("it pointed outside its memory"))
    }).map_err(|e| e.to_string())?;
    store.set_fuel(FUEL).map_err(short)?;
    let inst = link.instantiate_and_start(&mut store, &module).map_err(short)?;
    let alloc: TypedFunc<u32, u32> = inst.get_typed_func(&store, "rl_alloc").map_err(|_| "it wasn't made with the plugin kit")?;
    let go: TypedFunc<(u32, u32), ()> = inst.get_typed_func(&store, "rl_run").map_err(|_| "it wasn't made with the plugin kit")?;
    let mem = inst.get_memory(&store, "memory").ok_or("it has no memory")?;

    let send = |store: &mut Store<Host>, raw: &[u8]| -> Result<(), String> {
        // More to read takes longer.
        store.set_fuel(FUEL + raw.len() as u64 * 3000).map_err(short)?;
        let p = alloc.call(&mut *store, raw.len() as u32).map_err(short)?;
        mem.write(&mut *store, p as usize, raw).map_err(|_| "it pointed outside its memory")?;
        go.call(&mut *store, (p, raw.len() as u32)).map_err(short)
    };
    let tell = |store: &mut Store<Host>, i: &In| -> Result<(), String> { send(store, &serde_json::to_vec(i).map_err(|e| e.to_string())?) };
    tell(&mut store, &In::Start { settings: s.plugin.settings(), account: account.clone().map(shown) })?;
    loop {
        let due = store.data().timers.iter().min_by_key(|t| t.1).map(|(id, at)| (*id, *at));
        let mut wait = due.map_or(Duration::from_secs(3600), |d| d.1.saturating_duration_since(Instant::now()));
        if let Some(left) = s.plugin.folder.tick() { wait = wait.min(left + Duration::from_millis(50)) }
        let w = match rx.recv_timeout(wait) {
            Ok(w) => w,
            Err(RecvTimeoutError::Disconnected) => Wake::Tell(In::Stop { reason: String::new() }),
            Err(RecvTimeoutError::Timeout) => {
                if let Some((id, at)) = due { if at <= Instant::now() { store.data_mut().timers.remove(&id); tell(&mut store, &In::Timer { id })? } }
                continue;
            }
        };
        // What a closed connection still had to say comes too late.
        let mine = |h: &Host, conn: u32, serial: u32| h.conns.get(&conn).is_some_and(|c| c.serial == serial);
        match w {
            Wake::Tell(In::Stop { reason }) => { let r = tell(&mut store, &In::Stop { reason }); if let Err(e) = r { log::warn!("plugin while stopping: {e}") } return Ok(()) }
            Wake::Tell(i) => tell(&mut store, &i)?,
            Wake::Opened(c, n) => if mine(store.data(), c, n) { tell(&mut store, &In::Opened { conn: c })? },
            Wake::Raw(d) => send(&mut store, &d)?,
            Wake::Said(d, _place) => send(&mut store, &d)?,
            Wake::Data(c, n, d, _place) => if mine(store.data(), c, n) { let mut b = vec![RAW_DATA]; b.extend(c.to_le_bytes()); b.extend(d); send(&mut store, &b)? },
            Wake::Closed(c, n, why) => if mine(store.data(), c, n) { store.data_mut().conns.remove(&c); tell(&mut store, &In::Closed { conn: c, why, cert: String::new() })? },
            Wake::Untrusted(c, n, why, cert) => if mine(store.data(), c, n) { store.data_mut().conns.remove(&c); tell(&mut store, &In::Closed { conn: c, why, cert })? },
        }
        if let Some(a) = &store.data().account { if account.as_ref() != Some(a) { *account = Some(a.clone()) } }
    }
}

/// Kept with an account's sign-in, but not for the plugin.
const IDENTITY: &str = "_identity";
fn hidden(field: &str) -> bool { field.starts_with('_') }
pub(super) fn shown(mut v: Values) -> Values { v.retain(|k, _| !hidden(k)); v }

fn memory(c: &Caller<'_, Host>) -> Result<wasmi::Memory, Error> {
    match c.get_export("memory") { Some(wasmi::Extern::Memory(m)) => Ok(m), _ => Err(Error::new("it has no memory")) }
}

impl Host {
    fn op(&mut self, op: Op) -> serde_json::Value {
        let may = self.plugin.manifest.permissions.clone();
        let refused = |what: &str| log::warn!("plugin {} isn't allowed to {what}", self.plugin.manifest.id);
        match op {
            Op::Answer { id, ok, err } => if let Some(s) = self.session.upgrade() { s.answered(id, match (ok, err) { (Some(a), None) => Ok(a), (_, e) => Err(e.unwrap_or_else(|| "The plugin gave no answer".into())) }) },
            Op::Tell { events } => {
                // Only a copy that runs an account speaks for a network.
                let network = self.account.is_some();
                for e in events {
                    if !network && !matches!(e, Ev::Toast { .. } | Ev::Show { .. }) { continue }
                    for e in self.translate.event(e) { let _ = self.events.send(e); }
                }
            }
            Op::Timer { id, ms } => { if ms == 0 { self.timers.remove(&id); } else if self.timers.len() < 100 || self.timers.contains_key(&id) { self.timers.insert(id, Instant::now() + Duration::from_millis(ms.clamp(20, 86_400_000 * 7))); } }
            Op::Connect { conn, host, port, tls, pin, identity } => self.connect(conn, host, port, tls, pin, identity),
            Op::Udp { conn, host, port } => self.udp(conn, host, port),
            Op::Http { id, method, url, headers, body } => self.http(id, method, url, headers, body),
            Op::Socket { conn, url } => self.socket(conn, url),
            Op::Solve { id, challenge } => {
                let wake = self.wake.clone();
                crate::runtime().spawn_blocking(move || { let _ = wake.send(Wake::Tell(In::Solved { id, answer: crate::altcha::solve(&challenge) })); });
            }
            Op::Device => return serde_json::json!({"os": match std::env::consts::OS { "android" => "Android", "windows" => "Windows", "macos" => "macOS", _ => "Linux" }, "mobile": cfg!(target_os = "android")}),
            Op::Write { conn, data } => self.write(conn, B64.decode(data).unwrap_or_default()),
            Op::WriteText { conn, text } => self.write(conn, text.into_bytes()),
            Op::Close { conn } => { self.conns.remove(&conn); }
            Op::Log { text } => log::info!("plugin {}: {}", self.plugin.manifest.id, text.chars().filter(|c| !c.is_control()).take(500).collect::<String>()),
            Op::Notify { title, text } => { if may.notify { let _ = self.events.send(Event::Notify { title: title.chars().take(100).collect(), text: text.chars().take(400).collect() }); } else { refused("show notifications") } }
            Op::SaveAccount { fields } => if let Some(a) = &mut self.account {
                // The server decides where it may connect, so only the person changes that.
                let mut f = fields;
                // What's hidden from the plugin stays as it is.
                f.retain(|k, _| !hidden(k));
                for (k, v) in a.iter().filter(|(k, _)| *k == "server" || hidden(k)) { f.insert(k.clone(), v.clone()); }
                if f != *a && f.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>() < 64 << 10 { *a = f.clone(); let _ = self.events.send(Event::Account(if self.plugin.full() { f.remove("token").unwrap_or_default() } else { serde_json::to_string(&f).unwrap_or_default() })); }
            },
            Op::Put { key, value } => { if !self.plugin.folder.put(&self.who, &key, &value) { log::warn!("plugin {}: no room left to remember things", self.plugin.manifest.id) } }
            Op::Get { key } => return self.plugin.folder.get(&self.who, &key).into(),
            Op::Now => return crate::now_ms().into(),
            Op::Random { bytes } => { use chacha20poly1305::aead::{rand_core::RngCore, OsRng}; let mut b = vec![0; bytes.min(1024) as usize]; OsRng.fill_bytes(&mut b); return B64.encode(b).into() }
            Op::Offset { time } => return chrono::DateTime::from_timestamp_millis(time).map_or(0, |t| t.with_timezone(&chrono::Local).offset().local_minus_utc() / 60).into(),
            Op::Append { .. } | Op::FlushEvery { .. } | Op::DeleteFile { .. } | Op::Files | Op::Tail { .. } if !may.files => refused("keep files"),
            Op::Append { file, text } => self.plugin.folder.append(&file, &text),
            Op::FlushEvery { secs } => self.plugin.folder.every(secs),
            Op::DeleteFile { file } => self.plugin.folder.delete(&file),
            Op::Files => return serde_json::to_value(self.plugin.folder.list()).unwrap_or_default(),
            Op::Tail { file, max } => return self.plugin.folder.tail(&file, max).into(),
        }
        serde_json::Value::Null
    }

    /// What isn't wrapped in JSON, because there's a lot of it.
    fn raw(&mut self, b: &[u8]) {
        let four = |at: usize| b.get(at..at + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
        match (b[0], four(1), four(5)) {
            (RAW_WRITE, Some(conn), _) => self.write(conn, b[5..].to_vec()),
            (RAW_VOICE, Some(who), Some(at)) if b.len() >= 10 && b.len() < 5000 && self.plugin.manifest.permissions.voice && self.account.is_some() => if let Some(s) = self.session.upgrade() { s.heard(who, at, b[9] == 1, &b[10..]) },
            _ => {}
        }
    }

    fn write(&mut self, conn: u32, d: Vec<u8>) {
        use std::sync::atomic::Ordering::Relaxed;
        let Some(c) = self.conns.get(&conn) else { return };
        // A server that has stopped reading mustn't fill our memory.
        if c.waiting.fetch_add(d.len(), Relaxed) > 4 << 20 { let _ = self.wake.send(Wake::Closed(conn, c.serial, "The server stopped reading".into())); } else { let _ = c.out.send(d); }
    }

    fn may_connect(&self, host: &str, port: u16) -> bool {
        port != 0 && self.plugin.manifest.permissions.connect.iter().any(|c| match c.as_str() { "account" => self.account.as_ref().and_then(|a| a.get("server")).is_some_and(|s| s.trim().eq_ignore_ascii_case(host)), c => c.eq_ignore_ascii_case(&format!("{host}:{port}")) })
    }

    /// The certificate servers know this account by. Made the first time, and kept with the sign-in, out
    /// of the plugin's sight.
    fn identity(&mut self) -> Option<rl_net::tls::Identity> {
        let a = self.account.as_mut()?;
        if let Some(i) = a.get(IDENTITY).and_then(|s| rl_net::tls::Identity::read(s)) { return Some(i) }
        let i = rl_net::tls::Identity::new().map_err(|e| log::error!("{e}")).ok()?;
        a.insert(IDENTITY.into(), i.write());
        let _ = self.events.send(Event::Account(serde_json::to_string(&a).unwrap_or_default()));
        Some(i)
    }

    fn udp(&mut self, conn: u32, host: String, port: u16) {
        self.serial += 1;
        let n = self.serial;
        let (out, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let waiting = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let full = self.conns.len() >= CONNECTIONS && !self.conns.contains_key(&conn);
        self.conns.insert(conn, Conn { serial: n, out, waiting: waiting.clone() });
        let wake = self.wake.clone();
        if full || !self.plugin.manifest.permissions.udp || !self.may_connect(&host, port) { let _ = wake.send(Wake::Closed(conn, n, "The plugin isn't allowed to connect there".into())); return }
        crate::runtime().spawn(async move {
            let s = match rl_net::udp(&host, port).await { Ok(s) => s, Err(e) => { let _ = wake.send(Wake::Closed(conn, n, e.to_string())); return } };
            if wake.send(Wake::Opened(conn, n)).is_err() { return }
            let places = Arc::new(Semaphore::new(200));
            let mut b = [0; 2048];
            loop {
                tokio::select! {
                    d = rx.recv() => {
                        let Some(d) = d else { return };
                        waiting.fetch_sub(d.len(), std::sync::atomic::Ordering::Relaxed);
                        // Lost packets are part of the deal, also when the network is away for a moment.
                        if d.len() <= 1400 { let _ = s.send(&d).await; }
                    }
                    r = s.recv(&mut b) => match r {
                        // When the plugin can't keep up, old packets are no use to it.
                        Ok(k) => if let Ok(place) = places.clone().try_acquire_owned() { if wake.send(Wake::Data(conn, n, b[..k].to_vec(), place)).is_err() { return } },
                        // Such as nobody listening there.
                        Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
                    },
                }
            }
        });
    }

    fn connect(&mut self, conn: u32, host: String, port: u16, tls: bool, pin: String, identity: bool) {
        let ok = self.may_connect(&host, port);
        let me = if ok && tls && identity { self.identity() } else { None };
        self.serial += 1;
        let n = self.serial;
        let (out, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let waiting = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let full = self.conns.len() >= CONNECTIONS && !self.conns.contains_key(&conn);
        self.conns.insert(conn, Conn { serial: n, out, waiting: waiting.clone() });
        let wake = self.wake.clone();
        let m = &self.plugin.manifest;
        if !ok || full {
            log::warn!("plugin {} isn't allowed to connect to {}", m.id, host.chars().filter(|c| !c.is_control()).take(80).collect::<String>());
            let _ = wake.send(Wake::Closed(conn, n, if full { "Too many connections".into() } else { "The plugin isn't allowed to connect there".into() }));
            return;
        }
        let tag = format!("{}-{}", m.id, self.who);
        crate::runtime().spawn(async move {
            let open = async {
                let s = rl_net::connect(&host, port, &tag).await.map_err(|e| (e.to_string(), String::new()))?;
                if tls { rl_net::tls::open(s, &host, Some(&pin), me.as_ref()).await.map_err(|e| (format!("No secure connection: {}", e.why), e.fingerprint)) } else { Ok(s) }
            };
            let s = match tokio::time::timeout(Duration::from_secs(60), open).await {
                Ok(Ok(s)) => s,
                Ok(Err((why, cert))) => { let _ = wake.send(if cert.is_empty() { Wake::Closed(conn, n, why) } else { Wake::Untrusted(conn, n, why, cert) }); return }
                Err(_) => { let _ = wake.send(Wake::Closed(conn, n, "The server took too long to answer".into())); return }
            };
            let (mut r, mut w) = tokio::io::split(s);
            if wake.send(Wake::Opened(conn, n)).is_err() { return }
            let places = Arc::new(Semaphore::new(16));
            let read = async {
                loop {
                    let Ok(place) = places.clone().acquire_owned().await else { return String::new() };
                    let mut b = vec![0; 16 << 10];
                    match r.read(&mut b).await {
                        Ok(0) => return "The server closed the connection".to_string(),
                        Ok(k) => { b.truncate(k); if wake.send(Wake::Data(conn, n, b, place)).is_err() { return String::new() } }
                        // Common with servers that just hang up without ending TLS properly.
                        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return "The server closed the connection".into(),
                        Err(e) => return format!("The connection broke: {e}"),
                    }
                }
            };
            let write = async {
                while let Some(d) = rx.recv().await {
                    let k = d.len();
                    if let Err(e) = async { w.write_all(&d).await?; w.flush().await }.await { return format!("The connection broke: {e}") }
                    waiting.fetch_sub(k, std::sync::atomic::Ordering::Relaxed);
                }
                // Dropped by our side: everything it wrote has gone out by now.
                let _ = w.shutdown().await;
                String::new()
            };
            let why = tokio::select! { a = read => a, b = write => b };
            let _ = wake.send(Wake::Closed(conn, n, why));
        });
    }

    fn may_reach(&self, url: &str) -> Option<url::Url> {
        reach(&self.plugin.manifest.permissions.web, self.account.as_ref().and_then(|a| a.get("server")).map(String::as_str), &self.named.lock().unwrap(), url)
    }

    fn http(&mut self, id: u32, method: String, url: String, headers: Vec<(String, String)>, body: Option<Body>) {
        let wake = self.wake.clone();
        let done = move |status: u16, body: &[u8]| { let mut b = vec![RAW_HTTP]; b.extend(id.to_le_bytes()); b.extend(status.to_le_bytes()); b.extend(body); let _ = wake.send(Wake::Raw(b)); };
        let Some(u) = self.may_reach(&url) else {
            log::warn!("plugin {} isn't allowed to ask {}", self.plugin.manifest.id, url.chars().filter(|c| !c.is_control()).take(80).collect::<String>());
            return done(0, b"The plugin isn't allowed to connect there");
        };
        let http = self.http.get_or_insert_with(|| crate::rest::http_client(&self.who)).clone();
        let mut r = http.request(reqwest::Method::from_bytes(method.as_bytes()).unwrap_or_default(), u.clone());
        for (k, v) in headers {
            let Ok(mut v) = reqwest::header::HeaderValue::from_str(&v) else { return done(0, b"The session token has characters that can't be sent") };
            v.set_sensitive(true);
            r = r.header(k, v);
        }
        match body {
            None => {}
            Some(Body::Json(v)) => r = r.json(&v),
            Some(Body::Form { fields, files }) => {
                let mut form = reqwest::multipart::Form::new();
                for (k, v) in fields { form = form.text(k, v) }
                for (k, n) in files {
                    let Some(f) = self.session.upgrade().and_then(|s| s.files.lock().unwrap().remove(&n)) else { return done(0, b"That file isn't there any more") };
                    match crate::rest::part(f) { Ok(p) => form = form.part(k, p), Err(e) => return done(0, e.to_string().as_bytes()) }
                }
                // A big file on a slow line takes longer than any answer should.
                r = r.multipart(form).timeout(std::time::Duration::from_secs(1800))
            }
        }
        // What the person's own server says it's made of, it may be asked for as well. The included
        // plugins also follow their service when it moves to other names.
        let names = self.plugin.manifest.network.as_ref().is_some_and(|n| n.discover.iter().any(|d| d == u.path())) && (self.named_by(&u) || self.plugin.included);
        let (named, own, places) = (self.named.clone(), url, self.places.clone());
        crate::runtime().spawn(async move {
            let _place = places.acquire_owned().await;
            match crate::rest::send(r, ANSWER).await {
                Ok((status, body)) => {
                    if names && status == 200 { if let Ok(v) = serde_json::from_slice(&body) { let mut n = named.lock().unwrap(); addresses(&v, &mut |a| { if n.len() < 50 && crate::safety::endpoint(a, &own).is_ok() { if let Some(at) = url::Url::parse(a).ok().and_then(|u| Some((u.host_str()?.to_ascii_lowercase(), u.port_or_known_default()?))) { n.insert(at); } } }) } }
                    done(status, &body)
                }
                Err(e) => done(0, e.to_string().as_bytes()),
            }
        });
    }

    fn named_by(&self, u: &url::Url) -> bool {
        self.plugin.manifest.permissions.web.iter().any(|w| w == "account") && self.account.as_ref().and_then(|a| url::Url::parse(a.get("server")?).ok()).is_some_and(|o| o.origin() == u.origin())
    }

    fn socket(&mut self, conn: u32, url: String) {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message as Ws;
        self.serial += 1;
        let n = self.serial;
        let (out, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let waiting = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let full = self.conns.len() >= CONNECTIONS && !self.conns.contains_key(&conn);
        self.conns.insert(conn, Conn { serial: n, out, waiting: waiting.clone() });
        let wake = self.wake.clone();
        if full || self.may_reach(&url).is_none() {
            log::warn!("plugin {} isn't allowed to connect to {}", self.plugin.manifest.id, url.chars().filter(|c| !c.is_control()).take(80).collect::<String>());
            let _ = wake.send(Wake::Closed(conn, n, if full { "Too many connections".into() } else { "The plugin isn't allowed to connect there".into() }));
            return;
        }
        let who = self.who.clone();
        crate::runtime().spawn(async move {
            let s = match crate::rest::socket(&url, &who).await { Ok(s) => s, Err(e) => { let _ = wake.send(Wake::Closed(conn, n, e.to_string())); return } };
            let (mut w, mut r) = s.split();
            if wake.send(Wake::Opened(conn, n)).is_err() { return }
            let places = Arc::new(Semaphore::new(64));
            let read = async {
                loop {
                    let Ok(place) = places.clone().acquire_owned().await else { return String::new() };
                    match r.next().await {
                        Some(Ok(Ws::Text(t))) => if wake.send(Wake::Data(conn, n, t.as_bytes().to_vec(), place)).is_err() { return String::new() },
                        Some(Ok(Ws::Close(f))) => return f.map(|f| format!("{} {}", u16::from(f.code), f.reason)).unwrap_or_default(),
                        Some(Ok(_)) => {}
                        Some(Err(e)) => return format!("The connection broke: {e}"),
                        None => return String::new(),
                    }
                }
            };
            let write = async {
                while let Some(d) = rx.recv().await {
                    let k = d.len();
                    if let Err(e) = w.send(Ws::text(String::from_utf8_lossy(&d).into_owned())).await { return format!("The connection broke: {e}") }
                    waiting.fetch_sub(k, std::sync::atomic::Ordering::Relaxed);
                }
                // Dropped by our side: everything it wrote has gone out by now.
                let _ = w.close().await;
                String::new()
            };
            let why = tokio::select! { a = read => a, b = write => b };
            let _ = wake.send(Wake::Closed(conn, n, why));
        });
    }
}

/// Every web address in a piece of JSON.
fn addresses(v: &serde_json::Value, f: &mut impl FnMut(&str)) {
    match v {
        serde_json::Value::String(s) if s.contains("://") => f(s),
        serde_json::Value::Array(l) => l.iter().for_each(|x| addresses(x, f)),
        serde_json::Value::Object(o) => o.values().for_each(|x| addresses(x, f)),
        _ => {}
    }
}

/// The address, if the plugin may talk to it. Only ever encrypted, except to a server at home.
fn reach(web: &[String], server: Option<&str>, named: &std::collections::HashSet<(String, u16)>, url: &str) -> Option<url::Url> {
    let u = url::Url::parse(url).ok()?;
    let at = (u.host_str()?.to_ascii_lowercase(), u.port_or_known_default()?);
    let own = if web.iter().any(|w| w == "account") { server.and_then(|s| url::Url::parse(s).ok()) } else { None };
    let mine = own.as_ref().is_some_and(|o| o.host_str().is_some_and(|h| h.eq_ignore_ascii_case(&at.0)) && o.port_or_known_default() == Some(at.1));
    let listed = web.iter().any(|w| match w.strip_prefix("*.") { Some(end) => at.0 == end || at.0.strip_suffix(end).is_some_and(|x| x.ends_with('.')), None => at.0 == *w });
    let safe = match u.scheme() { "https" | "wss" => true, "http" | "ws" => crate::safety::endpoint(url, own.as_ref().map_or("", |o| o.as_str())).is_ok(), _ => false };
    // A name and password in the address would only be there to mislead.
    (safe && u.username().is_empty() && u.password().is_none() && (mine || listed && u.port().is_none() || named.contains(&at))).then_some(u)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugins_only_reach_what_was_agreed_to() {
        let web: Vec<String> = ["account", "*.fluxer.app", "one.example"].map(String::from).to_vec();
        let named = [("media.home.example".to_string(), 443)].into();
        let may = |server: &str, url: &str| reach(&web, Some(server), &named, url).is_some();
        for ok in ["https://fluxer.app/x", "wss://gateway.fluxer.app/", "https://API.FLUXER.APP/v1", "https://one.example/", "https://media.home.example/a", "https://chat.home.example:8443/api"] { assert!(may("https://chat.home.example:8443", ok), "{ok}") }
        for bad in [
            "https://notfluxer.app/", "https://fluxer.app.evil.example/", "https://evil.example/?https://fluxer.app", "https://fluxer.app@evil.example/", "https://a:b@fluxer.app/", "https://two.one.example/",
            "http://fluxer.app/", "ws://gateway.fluxer.app/", "https://fluxer.app:8443/", "https://chat.home.example/", "https://chat.home.example:9/", "https://127.0.0.1/", "http://127.0.0.1:9100/", "http://192.168.1.1/", "file:///etc/passwd", "ftp://fluxer.app/", "", "fluxer.app",
        ] { assert!(!may("https://chat.home.example:8443", bad), "{bad}") }
        // Without encryption only at home, and only to the server that was entered.
        assert!(may("http://127.0.0.1:9100", "http://127.0.0.1:9100/v1") && !may("http://127.0.0.1:9100", "http://127.0.0.1:22/"));
        // Without leave to use it, the account's server is as foreign as any.
        assert!(reach(&web[1..], Some("https://chat.home.example"), &named, "https://chat.home.example/").is_none());
        assert!(reach(&[], None, &Default::default(), "https://fluxer.app/").is_none());
    }

    /// As the real services gave them in December 2026.
    #[test]
    fn the_real_services_are_within_reach() {
        for (m, l) in [
            (include_str!("../../../../plugins/fluxer/plugin.json"), &["https://web.fluxer.com/.well-known/fluxer", "https://fluxer.com/api/v1/x", "wss://gateway.fluxer.com/?v=1", "https://web.fluxer.app/.well-known/fluxer"][..]),
            (include_str!("../../../../plugins/stoat/plugin.json"), &["https://api.stoat.chat/", "wss://events.stoat.chat/?version=1", "https://cdn.stoatusercontent.com/attachments"][..]),
        ] {
            let m: Manifest = serde_json::from_str(m).unwrap();
            for u in l { assert!(reach(&m.permissions.web, Some(""), &Default::default(), u).is_some(), "{} can't reach {u}", m.name) }
        }
    }

    #[test]
    fn finds_the_servers_a_server_names() {
        let mut l = vec![];
        addresses(&serde_json::json!({"ws": "wss://a.b", "f": [{"url": "https://c.d/x"}, 3, null, "no"]}), &mut |a| l.push(a.to_string()));
        l.sort();
        assert_eq!(l, ["https://c.d/x", "wss://a.b"]);
    }
}
