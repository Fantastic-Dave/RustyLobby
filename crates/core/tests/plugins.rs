//! The plugins that come with the app, compiled and in their sandbox. The IRC tests want a real server:
//! Ergo on this device, plain on 6667 and with TLS on 6697. `tests/irc.sh` sets all that up.

use rl_core::{plugin::{self, api::*}, Client, Event, Net, OutMessage, State};
use serde_json::json;
use std::{path::PathBuf, time::Duration};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

fn load(file: &str) -> std::sync::Arc<plugin::Plugin> {
    let dir = std::env::var("RL_PLUGINS").expect("RL_PLUGINS: where the .wasm files are");
    let code = std::fs::read(PathBuf::from(dir).join(file)).unwrap();
    let to = std::env::temp_dir().join(format!("rl-plugins-{}-{file}", std::process::id()));
    let id = plugin::manifest(&code).unwrap().id;
    plugin::get(&id).unwrap_or_else(|| plugin::load(code.into(), true, &to, Default::default()).unwrap())
}

/// One for the whole run, as in the app, which keeps the first it's given.
fn run(f: impl std::future::Future<Output = ()>) {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    let rt = RT.get_or_init(|| tokio::runtime::Runtime::new().unwrap());
    rl_core::use_runtime(rt.handle().clone());
    rt.block_on(f)
}

struct Person { c: Client, rx: UnboundedReceiver<Event>, st: State, shown: Vec<String>, account: Option<String> }

impl Person {
    async fn new(more: serde_json::Value) -> Person {
        load("irc.wasm");
        let mut a = json!({"server": "127.0.0.1", "nick": "dave", "tls": "", "port": "6667"});
        for (k, v) in more.as_object().unwrap() { a[k] = v.clone() }
        let (tx, rx) = unbounded_channel();
        Person { c: Client::connect(Net::plugin("irc"), None, a.to_string(), tx).await.unwrap(), rx, st: State::default(), shown: vec![], account: None }
    }
    /// Lets things happen until `f` is content.
    async fn until(&mut self, what: &str, f: impl Fn(&Person) -> bool) {
        let end = tokio::time::Instant::now() + Duration::from_secs(25);
        while !f(self) {
            let e = tokio::time::timeout_at(end, self.rx.recv()).await.unwrap_or_else(|_| panic!("timed out waiting for {what}. Shown: {:?}", self.shown)).expect("events");
            if std::env::var_os("RL_SHOW").is_some() { eprintln!("{}", format!("{e:?}").chars().take(200).collect::<String>()) }
            match &e { Event::Disconnected(m) => self.shown.push(m.clone()), Event::Show(a) => self.shown.push(format!("{a:?}")), Event::Account(a) => self.account = Some(a.clone()), _ => {} }
            self.st.apply(e);
        }
    }
    async fn say(&mut self, ch: &str, t: &str) -> Result<(Option<rl_core::Message>, Option<Answer>), String> { self.c.send(ch, OutMessage { content: t.into(), nonce: "n".into(), ..Default::default() }).await.map_err(|e| e.to_string()) }
    /// Opens a channel the way the app does, so messages are kept.
    async fn open(&mut self, ch: &str) { let ((m, u, _), end) = self.c.history(ch, None, 50, "me").await.unwrap(); self.st.add_history(ch, m, u, vec![], end) }
    fn texts(&self, ch: &str) -> Vec<String> { self.st.messages.get(ch).map(|m| m.values().filter(|m| m.system.is_none()).map(|m| m.content.clone()).collect()).unwrap_or_default() }
}

#[test]
#[ignore]
fn two_people_talk() { run(two_people_talk_()) }
async fn two_people_talk_() {
    let mut a = Person::new(json!({"nick": "alice", "channels": "#lobby"})).await;
    a.until("alice in #lobby", |p| p.st.seats.get("#lobby").is_some_and(|s| s.len() == 1)).await;
    assert!(a.st.online && a.st.channels["#lobby"].name == "lobby");
    let mut b = Person::new(json!({"nick": "bob", "channels": "#LOBBY"})).await;
    b.until("bob in #lobby", |p| p.st.seats.get("#lobby").is_some_and(|s| s.len() == 2)).await;
    a.until("alice sees bob", |p| p.st.seats["#lobby"].len() == 2).await;
    a.open("#lobby").await; b.open("#lobby").await;

    let (m, _) = a.say("#lobby", "hi bob, \u{2}bold\u{2} move 🎮").await.unwrap();
    let m = m.expect("the server confirmed it");
    assert_eq!((m.content.as_str(), m.nonce.as_deref()), ("hi bob, bold move 🎮", Some("n")));
    b.until("the message", |p| p.texts("#lobby").len() == 1).await;
    let got = b.st.messages["#lobby"].values().find(|m| m.system.is_none()).unwrap().clone();
    assert!(got.mentions.contains(&b.st.me) && got.spans.iter().any(|s| s.bold && s.text == "bold"));
    assert_eq!(b.st.users[&got.author].name(), "alice");

    // A reaction, if this server passes them on, and a private message.
    b.c.react("#lobby", &got.id, "🎉", true).await.unwrap();
    a.st.apply(Event::Message { msg: Box::new(m.clone()), author: None, member: None });
    a.until("the reaction", |p| p.st.msg("#lobby", &m.id).is_some_and(|m| m.reactions.len() == 1)).await;
    let bob = a.st.users.values().find(|u| u.name() == "bob").unwrap().id.clone();
    let dm = a.c.open_dm(std::slice::from_ref(&bob)).await.unwrap().id;
    a.say(&dm, "psst").await.unwrap();
    b.until("the private message", |p| p.st.channels.values().any(|c| c.kind.is_private() && p.st.mentions(&c.id) == 1)).await;

    // Commands.
    let (_, who) = a.say("#lobby", "/whois bob").await.unwrap();
    assert!(matches!(who, Some(Answer::Text { text, .. }) if text.contains("Address:")));
    assert!(a.say("#lobby", "/nonsense").await.unwrap_err().contains("no /nonsense"));
    a.say("#lobby", "/topic Games tonight").await.unwrap();
    b.until("the topic", |p| p.st.channels["#lobby"].topic == "Games tonight").await;
    b.c.set_display_name("bobby").await.unwrap();
    a.until("the new name", |p| p.st.users.get(&bob).is_some_and(|u| u.name() == "bobby")).await;
    b.until("the new name being kept", |p| p.account.as_ref().is_some_and(|a| a.contains("bobby"))).await;

    // A long message arrives whole, in several parts.
    let long = "All work and no play makes a dull lobby. ".repeat(30);
    a.say("#lobby", long.trim()).await.unwrap();
    b.until("every part", |p| p.texts("#lobby").iter().skip(1).map(|t| t.len()).sum::<usize>() > 1150).await;
    assert_eq!(b.texts("#lobby")[1..].join(" "), long.trim());

    // Alice made the channel, so she can throw bob out.
    a.c.kick("net", "#lobby", &bob, "bye").await.unwrap();
    b.until("being kicked", |p| p.shown.iter().any(|s| s.contains("alice kicked you"))).await;
    drop(b);
    // Someone new still gets what was said before, from the server's history.
    let mut c = Person::new(json!({"nick": "carol", "channels": "#lobby"})).await;
    c.until("carol in #lobby", |p| p.st.seats.get("#lobby").is_some_and(|s| !s.is_empty())).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    c.open("#lobby").await;
    assert!(c.texts("#lobby").first().is_some_and(|t| t.starts_with("hi bob")), "{:?}", c.texts("#lobby"));
}

#[test]
#[ignore]
fn encrypted_with_an_account() { run(encrypted_with_an_account_()) }
async fn encrypted_with_an_account_() {
    // Its certificate vouches for itself, so without the fingerprint it's refused.
    let mut x = Person::new(json!({"nick": "tess", "tls": "1", "port": "6697"})).await;
    x.until("a refusal", |p| p.shown.iter().any(|s| s.contains("certificate"))).await;
    drop(x);
    let pin = std::env::var("RL_PIN").expect("RL_PIN");
    let mut a = Person::new(json!({"nick": "tess", "tls": "1", "port": "6697", "pin": pin})).await;
    a.until("TLS", |p| p.st.online).await;
    a.until("the server's page", |p| p.st.channels.contains_key("*server*")).await;
    a.say("*server*", "/msg NickServ REGISTER correct-horse-9").await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    drop(a);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let mut b = Person::new(json!({"nick": "tess", "tls": "1", "port": "6697", "pin": pin, "password": "correct-horse-9"})).await;
    b.until("signing in", |p| p.st.online).await;
    let (_, w) = b.say("*server*", "/whois tess").await.unwrap();
    assert!(matches!(&w, Some(Answer::Text { text, .. }) if text.contains("Account: tess")), "{w:?}");
    let mut c = Person::new(json!({"nick": "tess2", "login": "tess", "tls": "1", "port": "6697", "pin": pin, "password": "wrong"})).await;
    c.until("the refusal", |p| p.shown.iter().any(|s| s.contains("didn't accept the account"))).await;
}

#[test]
#[ignore]
fn through_a_proxy() { run(through_a_proxy_()) }
async fn through_a_proxy_() {
    let at = std::env::var("RL_PROXY").expect("RL_PROXY: a SOCKS5 proxy's port").parse().unwrap();
    rl_core::net::set_route(rl_core::net::Route { proxy: Some(rl_core::net::Proxy { kind: rl_core::net::Kind::Socks5h, host: "127.0.0.1".into(), port: at, ..Default::default() }), ..Default::default() });
    let mut a = Person::new(json!({"nick": "proxied", "channels": "#p"})).await;
    a.until("#p", |p| p.st.seats.contains_key("#p")).await;
    let mut dead = rl_core::net::Route::default();
    dead.proxy = Some(rl_core::net::Proxy { kind: rl_core::net::Kind::Tor, host: "127.0.0.1".into(), port: 1, ..Default::default() });
    rl_core::net::set_route(dead);
    let mut b = Person::new(json!({"nick": "leaky"})).await;
    b.until("a refusal", |p| p.shown.iter().any(|s| s.contains("Tor isn't running"))).await;
    assert!(!b.st.online);
    rl_core::net::set_route(Default::default());
}

#[test]
#[ignore]
fn logs_what_it_sees() { run(logs_what_it_sees_()) }
async fn logs_what_it_sees_() {
    let p = load("logger.wasm");
    assert!(plugin::explain(&p.manifest)[0].1);
    let (tx, _rx) = unbounded_channel();
    let s = plugin::Session::start("chat-log", None, tx).unwrap();
    for i in 0..300 { s.seen(Seen { network: "IRC".into(), server: "Libera".into(), channel: "rust".into(), id: i.to_string(), author: "jo".into(), text: format!("line {i}"), time: 1_798_395_363_000, ..Default::default() }) }
    let r = s.ask(Req::Menu { id: "read".into(), target: Target { network: "IRC".into(), server: "net".into(), server_name: "Libera".into(), channel_name: "rust".into(), ..Default::default() }, values: Default::default() }).await.unwrap();
    assert!(matches!(&r, Answer::Text { text, .. } if text.contains("line 299")), "{r:?}");
    p.flush();
    let f = p.files().join("IRC/Libera/#rust 2026-12.log");
    assert_eq!(std::fs::read_to_string(&f).unwrap().lines().count(), 300);
}
