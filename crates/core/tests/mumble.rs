//! The compiled Mumble plugin on a real Mumble server, which `tests/mumble.sh` sets up.

use rl_core::{plugin::{self, api::*}, Client, Event, Net, OutMessage, State};
use std::{collections::BTreeMap, path::PathBuf, sync::{Arc, Mutex}, time::Duration};
use tokio::{sync::mpsc::{unbounded_channel, UnboundedReceiver}, time::{sleep, Instant}};

static LOG: Mutex<Vec<String>> = Mutex::new(vec![]);
struct Log;
impl log::Log for Log {
    fn enabled(&self, _: &log::Metadata) -> bool { true }
    fn log(&self, r: &log::Record) { if r.target().starts_with("rl_core") { LOG.lock().unwrap().push(r.args().to_string()) } }
    fn flush(&self) {}
}
fn logged(s: &str) -> usize { LOG.lock().unwrap().iter().filter(|l| l.contains(s)).count() }

type Heard = Arc<Mutex<Vec<(u32, u32, bool, Vec<u8>, Instant)>>>;

struct Person { c: Client, rx: UnboundedReceiver<Event>, st: State, shown: Vec<String>, account: Values, trust: Option<(String, bool)>, heard: Heard }

fn account(name: &str, more: &[(&str, &str)]) -> Values {
    let mut a: Values = [("server", "127.0.0.1"), ("nick", name), ("port", "64739")].map(|(k, v)| (k.to_string(), v.to_string())).into();
    a.extend(more.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    a
}

impl Person {
    fn new(a: Values) -> Person {
        let (tx, rx) = unbounded_channel();
        let c = Client::connect(Net::plugin("mumble"), "", &serde_json::to_string(&a).unwrap(), tx).unwrap();
        Person { c, rx, st: State::default(), shown: vec![], account: a, trust: None, heard: Heard::default() }
    }
    async fn until(&mut self, what: &str, f: impl Fn(&Person) -> bool) {
        let end = Instant::now() + Duration::from_secs(25);
        while !f(self) {
            let e = tokio::time::timeout_at(end, self.rx.recv()).await.unwrap_or_else(|_| panic!("timed out waiting for {what}. Shown: {:?}\n{:?}", self.shown, self.st.voice)).expect("events");
            if std::env::var_os("RL_SHOW").is_some() { eprintln!("{}", format!("{e:?}").chars().take(200).collect::<String>()) }
            match &e {
                Event::Disconnected(m) => self.shown.push(m.clone()),
                Event::Show(a) => self.shown.push(format!("{a:?}")),
                Event::Account(a) => self.account = serde_json::from_str(a).unwrap(),
                Event::Trust { fingerprint, changed } => self.trust = Some((fingerprint.clone(), *changed)),
                _ => {}
            }
            self.st.apply(e);
        }
    }
    async fn online(a: Values) -> Person { let mut p = Person::new(a); p.until("being online", |p| p.st.online && !p.st.channels.is_empty()).await; p }
    async fn call(&mut self, ch: &str) -> Result<u32, String> {
        let h = self.heard.clone();
        self.c.hear(Some(Box::new(move |who, at, last, d: &[u8]| h.lock().unwrap().push((who, at, last, d.to_vec(), Instant::now())))));
        self.c.voice_join(Some("server"), ch, &[], false, false, false).await.map(|g| { let g = g.unwrap(); assert_eq!(g.channel, ch); g.packets.unwrap() }).map_err(|e| e.to_string())
    }
    fn id_of(&self, name: &str) -> String { self.st.users.values().find(|u| u.name() == name && u.presence != rl_core::Presence::Offline).unwrap_or_else(|| panic!("no {name}: {:?}", self.st.users)).id.clone() }
    fn voices(&self, ch: &str) -> BTreeMap<String, (bool, bool)> { self.st.voice_in(ch).iter().map(|v| (self.st.display_name(None, &v.user), (v.mute, v.deaf))).collect() }
    fn chan(&self, name: &str) -> String { self.st.channels.values().find(|c| c.name == name).unwrap_or_else(|| panic!("no channel {name}")).id.clone() }
    async fn menu(&self, id: &str, channel: &str, user: &str, v: &[(&str, &str)]) -> Result<Answer, String> {
        self.c.ask(Req::Menu { id: id.into(), target: Target { channel: channel.into(), user: user.into(), ..Default::default() }, values: v.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }).await.map_err(|e| e.to_string())
    }
    async fn open(&mut self, ch: &str) { let ((m, u, _), end) = self.c.history(ch, None, 50).await.unwrap(); self.st.add_history(ch, m, u, vec![], end) }
    fn texts(&self, ch: &str) -> Vec<String> { self.st.messages.get(ch).map(|m| m.values().map(|m| m.content.clone()).collect()).unwrap_or_default() }
    fn take(&self) -> Vec<(u32, u32, bool, Vec<u8>, Instant)> { std::mem::take(&mut self.heard.lock().unwrap()) }
}

/// Fifty packets, spread as in a real call. The server doesn't look inside.
async fn speak(p: &Person, from: u32) -> Vec<Instant> {
    let mut sent = vec![];
    for i in 0..50u32 {
        let mut d = vec![0x78u8; 40 + (i as usize * 7) % 60];
        d[1] = i as u8;
        sent.push(Instant::now());
        p.c.say(from + i * 2, i == 49, &d);
        sleep(Duration::from_millis(20)).await;
    }
    sleep(Duration::from_millis(300)).await;
    sent
}

fn check(h: &[(u32, u32, bool, Vec<u8>, Instant)], who: &str, from: u32, sent: &[Instant], how: &str) {
    assert_eq!(h.len(), 50, "{how}: {} of 50 came", h.len());
    let mut late = Duration::ZERO;
    for (i, x) in h.iter().enumerate() {
        assert_eq!((x.0.to_string().as_str(), x.1, x.2, x.3[1], x.3.len()), (who, from + i as u32 * 2, i == 49, i as u8, 40 + (i * 7) % 60), "{how}");
        late = late.max(x.4 - sent[i]);
    }
    println!("{how}: all 50 came, the slowest after {late:?}");
}

#[test]
#[ignore]
fn on_a_real_server() {
    log::set_logger(&Log).unwrap();
    log::set_max_level(log::LevelFilter::Info);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rl_core::use_runtime(rt.handle().clone());
    let code = std::fs::read(PathBuf::from(std::env::var("RL_PLUGINS").expect("RL_PLUGINS")).join("mumble.wasm")).unwrap();
    let to = std::env::temp_dir().join(format!("rl-mumble-{}", std::process::id()));
    plugin::load(code.into(), true, &to, Default::default()).unwrap();
    rt.block_on(all());
    let _ = std::fs::remove_dir_all(to);
}

async fn all() {
    // ---- a server nobody vouches for
    let mut p = Person::new(account("alice", &[]));
    p.until("the question", |p| p.trust.is_some()).await;
    let (pin, changed) = p.trust.clone().unwrap();
    assert!(!changed && !p.st.online);
    drop(p);
    let mut p = Person::new(account("alice", &[("pin", &"ab".repeat(32))]));
    p.until("the warning", |p| p.trust.is_some()).await;
    assert_eq!(p.trust, Some((pin.clone(), true)));
    drop(p);

    // ---- people and channels
    let with = |n: &str, more: &[(&str, &str)]| { let mut l = vec![("pin", pin.as_str())]; l.extend(more); account(n, &l) };
    let mut admin = Person::online(with("SuperUser", &[("password", "Admin1234")])).await;
    for (inside, name) in [("c0", "Games"), ("c0", "Music")] { admin.menu("new", inside, "", &[("name", name), ("temporary", ""), ("about", "About **this**")]).await.unwrap(); }
    admin.until("two channels", |p| p.st.channels.len() == 3).await;
    let games = admin.chan("Games");
    admin.menu("new", &games, "", &[("name", "Chess")]).await.unwrap();
    admin.until("one inside", |p| p.st.channels.len() == 4).await;

    let mut a = Person::online(with("alice", &[])).await;
    a.until("the channels", |p| p.st.channels.len() == 4).await;
    let order: Vec<(String, u8)> = a.st.channel_tree("server")[0].1.iter().map(|c| (c.name.clone(), c.depth)).collect();
    assert_eq!(order.iter().map(|x| (x.0.as_str(), x.1)).collect::<Vec<_>>(), [("Root", 0), ("Games", 1), ("Chess", 2), ("Music", 1)]);
    assert_eq!(a.st.channels[&games].topic, "About this");
    assert_eq!(a.st.servers["server"].name, "127.0.0.1");
    let Answer::Text { text, .. } = a.menu("welcome", "", "", &[]).await.unwrap() else { panic!() };
    assert_eq!(text, "Welcome to the test\nHave fun");
    let mut b = Person::online(with("bob", &[])).await;
    a.until("bob", |p| p.voices("c0").get("bob") == Some(&(true, true))).await;
    assert!(!a.voices("c0").contains_key("alice"), "not in a call yet");
    b.until("alice", |p| p.voices("c0").contains_key("alice")).await;

    // ---- voice
    assert_eq!(a.call(&games).await.unwrap(), 40_000);
    a.until("being there", |p| p.voices(&games).get("alice") == Some(&(false, false))).await;
    b.call(&games).await.unwrap();
    a.until("bob being there", |p| p.voices(&games).get("bob") == Some(&(false, false))).await;
    b.until("alice being there", |p| p.voices(&games).len() == 2).await;
    sleep(Duration::from_millis(700)).await;
    assert_eq!(logged("voice goes over UDP"), 2);
    let sent = speak(&a, 1000).await;
    check(&b.take(), &b.id_of("alice"), 1000, &sent, "over UDP");
    assert!(a.take().is_empty(), "nobody hears themselves");
    b.c.voice_update(true, true, false, false);
    a.until("bob deafened", |p| p.voices(&games).get("bob") == Some(&(true, true))).await;
    speak(&a, 2000).await;
    assert!(b.take().is_empty());
    b.c.voice_update(false, false, false, false);
    a.until("bob back", |p| p.voices(&games).get("bob") == Some(&(false, false))).await;

    // ---- text
    a.open(&games).await;
    b.open(&games).await;
    let (m, _) = a.c.send(&games, OutMessage { content: "hi **bob** <script> & https://a.example/x".into(), nonce: "n1".into(), ..Default::default() }).await.unwrap();
    assert_eq!(m.unwrap().content, "hi bob <script> & https://a.example/x");
    b.until("the message", |p| p.texts(&games).len() == 1).await;
    assert_eq!(b.texts(&games), ["hi bob <script> & https://a.example/x"]);
    let m = b.st.messages[&games].values().next().unwrap();
    assert!(m.mentions.contains(&"me".into()) && m.spans.iter().any(|s| s.bold && s.text == "bob") && m.author == b.id_of("alice"));
    let too_long = a.c.send(&games, OutMessage { content: "x".repeat(401), nonce: "n2".into(), ..Default::default() }).await;
    assert!(too_long.unwrap_err().to_string().contains("at most 400"));
    let dm = a.c.open_dm(&[a.id_of("bob")]).await.unwrap().id;
    a.c.send(&dm, OutMessage { content: "just us".into(), nonce: "n3".into(), ..Default::default() }).await.unwrap();
    b.until("a private message", |p| p.st.channels.values().any(|c| c.kind == rl_core::ChannelKind::Dm)).await;
    let c = b.st.private_channels()[0].id.clone();
    b.open(&c).await;
    assert_eq!(b.texts(&c), ["just us"]);

    // ---- what an admin does, and what others may not
    a.menu("remove", &games, "", &[]).await.unwrap();
    a.until("a refusal", |p| p.shown.iter().any(|s| s.contains("You aren't allowed to change this here"))).await;
    admin.until("bob", |p| p.st.users.values().any(|u| u.name() == "bob")).await;
    let (ab, music) = (admin.id_of("bob"), admin.chan("Music"));
    admin.menu("mute", "", &ab, &[]).await.unwrap();
    b.until("being muted", |p| p.shown.iter().any(|s| s.contains("muted by an admin"))).await;
    speak(&b, 0).await;
    assert!(a.take().is_empty(), "a muted person was heard");
    admin.menu("mute", "", &ab, &[]).await.unwrap();
    admin.menu("to", "", &ab, &[("to", &music[1..])]).await.unwrap();
    b.until("being moved", |p| p.st.voice_in(&music).iter().any(|v| v.user == "me")).await;
    a.until("bob gone", |p| !p.voices(&games).contains_key("bob")).await;
    b.c.voice_leave();
    b.until("the end of the call", |p| !p.st.voice_in(&music).iter().any(|v| v.user == "me")).await;
    a.until("bob silent", |p| p.voices(&music).get("bob") == Some(&(true, true))).await;
    admin.c.kick("server", "", &ab, "be <nice>").await.unwrap();
    b.until("being kicked", |p| p.shown.iter().any(|s| s.contains("You were kicked by SuperUser: be <nice>"))).await;
    drop(b);

    // ---- a name that belongs to a certificate
    a.menu("register", "", "", &[("sure", "1")]).await.unwrap();
    admin.until("alice being registered", |_| true).await;
    sleep(Duration::from_millis(500)).await;
    let mine = a.account.clone();
    assert!(mine["_identity"].len() > 200);
    let Answer::Text { text, .. } = a.c.ask(Req::Profile { user: "me".into() }).await.unwrap() else { panic!() };
    assert!(text.contains("Registered on this server") && text.contains("Certificate "), "{text}");
    drop(a);
    sleep(Duration::from_millis(500)).await;
    let mut thief = Person::new(with("alice", &[]));
    thief.until("a refusal", |p| p.shown.iter().any(|s| s.contains("That name belongs to someone"))).await;
    drop(thief);
    let mut a = Person::online(mine).await;
    a.until("being alice again", |p| p.st.users["me"].name() == "alice").await;

    // ---- the same through a proxy, which can't carry UDP
    let port: u16 = std::env::var("RL_PROXY").unwrap().trim().parse().unwrap();
    rl_net::set_route(rl_net::Route { proxy: Some(rl_net::Proxy { kind: rl_net::Kind::Socks5h, host: "127.0.0.1".into(), port, ..Default::default() }), ..Default::default() });
    let before = logged("voice goes over UDP");
    let mut c = Person::online(with("carol", &[])).await;
    c.call(&games).await.unwrap();
    a.call(&games).await.unwrap();
    a.until("carol", |p| p.voices(&games).contains_key("carol")).await;
    c.until("alice", |p| p.voices(&games).contains_key("alice")).await;
    sleep(Duration::from_millis(1500)).await;
    let sent = speak(&c, 500).await;
    check(&a.take(), &a.id_of("carol"), 500, &sent, "through a proxy");
    let sent = speak(&a, 900).await;
    check(&c.take(), &c.id_of("alice"), 900, &sent, "back through it");
    assert_eq!(logged("voice goes over UDP"), before, "UDP went around the proxy");
    rl_net::set_route(Default::default());

    // ---- what it costs
    let t = std::time::Instant::now();
    for i in 0..45 { a.c.say(i * 2, false, &[0x78; 100]) }
    a.c.ask(Req::Typing { channel: games.clone() }).await.unwrap();
    println!("45 packets out took {:?}", t.elapsed());
}
