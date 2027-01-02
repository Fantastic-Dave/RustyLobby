//! Fluxer's and Stoat's plugins, compiled and in their sandbox, against `tests/mock/mock.py`.
//! `RL_PLUGINS` is the folder with the `.wasm` files. `tests/networks.sh` sets that up.

use rl_core::{plugin, Call, Client, Event, FilePart, Login, Net, OutMessage, Outcome, Presence, StageChange, State};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

fn load() {
    let dir = PathBuf::from(std::env::var("RL_PLUGINS").expect("RL_PLUGINS"));
    for n in ["fluxer", "stoat"] { if plugin::get(n).is_none() { plugin::load(std::fs::read(dir.join(format!("{n}.wasm"))).unwrap().into(), true, &std::env::temp_dir().join(format!("rl-networks-{}", std::process::id())), Default::default()).unwrap(); } }
}

fn run(f: impl std::future::Future<Output = ()>) {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    let rt = RT.get_or_init(|| tokio::runtime::Runtime::new().unwrap());
    rl_core::use_runtime(rt.handle().clone());
    load();
    rt.block_on(f)
}

async fn log() -> Vec<Value> { reqwest::get("http://127.0.0.1:9100/log").await.unwrap().json().await.unwrap() }

struct Me { c: Client, rx: UnboundedReceiver<Event>, st: State, last: Vec<Event> }
impl Me {
    fn new(net: Net, port: u16, token: &str) -> Me {
        let (tx, rx) = unbounded_channel();
        Me { c: Client::connect(net, &format!("http://127.0.0.1:{port}"), token, tx).unwrap(), rx, st: State::default(), last: vec![] }
    }
    async fn until(&mut self, what: &str, f: impl Fn(&Me) -> bool) {
        let end = tokio::time::Instant::now() + Duration::from_secs(20);
        while !f(self) {
            let e = tokio::time::timeout_at(end, self.rx.recv()).await.unwrap_or_else(|_| panic!("timed out waiting for {what}: {:?}", self.last)).expect("events");
            self.last.push(e.clone());
            self.st.apply(e);
        }
    }
}

fn message(t: &str, files: Vec<FilePart>) -> OutMessage { OutMessage { content: t.into(), nonce: format!("n-{t}"), replies: vec!["1".into()], ping_reply: false, files } }
fn file(n: &str) -> FilePart { FilePart { name: n.into(), mime: "text/plain".into(), data: vec![7; 300_000].into(), spoiler: n.starts_with('s'), ..Default::default() } }

/// Every kind of request, and exactly what the network got.
async fn check(have: &[Value], want: &[(&str, &str, &str, Value)]) {
    for (side, method, path, body) in want {
        let path_ok = |v: &Value| v.as_str().is_some_and(|p| p == *path);
        let found: Vec<&Value> = have.iter().filter(|l| l[0] == *side && l[1] == *method && path_ok(&l[2])).collect();
        assert!(!found.is_empty(), "{side} never got {method} {path}");
        assert!(found.iter().any(|l| body.is_null() || body.as_object().map_or(l[3] == *body, |o| o.iter().all(|(k, v)| l[3][k] == *v))), "{side} {method} {path}: wanted {body}, got {found:?}");
    }
}

#[test]
#[ignore]
fn fluxer() { run(async {
    let mut a = Me::new(Net::FLUXER, 9100, "flx_good");
    a.until("Fluxer's world", |m| m.st.online && m.st.servers.contains_key("500")).await;
    assert_eq!((a.st.me.as_str(), a.st.servers["500"].name.as_str(), a.st.server_order.as_slice()), ("101", "Night Shift", &["500".to_string()][..]));
    assert!(a.st.emoji_url.contains("{id}"));
    let c = a.c.clone();
    let ((msgs, users, _), end) = c.history("601", None, 3).await.unwrap();
    assert!(msgs.len() == 3 && !users.is_empty() && !end);
    let first = msgs.last().unwrap().id.clone();
    assert!(c.history("601", Some(&first), 1000).await.unwrap().1);
    a.st.add_history("601", vec![], vec![], vec![], true);
    // Around a message from long before what's loaded.
    let old = c.history("601", Some(&c.history("601", None, 50).await.unwrap().0.0.iter().map(|m| m.id.clone()).min().unwrap()), 50).await.unwrap().0.0.into_iter().map(|m| m.id).min().unwrap();
    let near: Vec<String> = c.around("601", &old, 20).await.unwrap().0.into_iter().map(|m| m.id).collect();
    assert!(near.contains(&old) && near.iter().any(|i| *i < old) && near.iter().any(|i| *i > old), "{old} {near:?}");
    let (f, g) = (file("a.txt"), file("s.txt"));
    let gone = f.sent.clone();
    let (sent, _) = c.send("601", message("with files", vec![f, g])).await.unwrap();
    assert_eq!(gone.load(std::sync::atomic::Ordering::Relaxed), 300_000);
    let id = sent.unwrap().id;
    a.until("our own message", |m| m.st.messages["601"].values().any(|x| x.content == "with files")).await;
    assert_eq!(c.send("601", message("fail", vec![])).await.unwrap_err().to_string(), "You can't talk here.");
    c.send("601", message("slow", vec![])).await.unwrap();
    c.edit("601", &id, "edited").await.unwrap(); c.delete("601", &id).await.unwrap(); c.react("601", &id, "gg:900", true).await.unwrap();
    c.pin("601", &id, true).await.unwrap(); c.typing("601").await.unwrap(); c.ack("601", &id).await.unwrap(); c.unread("601", &id).await.unwrap();
    c.vote("601", &id, &[2]).await.unwrap(); c.create_poll("601", "q", &["a".into(), "b".into()], 24, false).await.unwrap();
    c.keep("601", &id).await.unwrap(); c.thread("601", &id, "t").await.unwrap(); c.report("601", &id, "spam").await.unwrap();
    assert!(!c.pins("601").await.unwrap().0.is_empty() && !c.search("601", "screenshot").await.unwrap().0.is_empty());
    c.add_friend("@kim#1234").await.unwrap(); c.accept_friend("105").await.unwrap(); c.drop_friend("105").await.unwrap(); c.block("105", true).await.unwrap(); c.block("105", false).await.unwrap();
    c.join("https://fluxer.gg/abc?x=1").await.unwrap(); c.create_server("S").await.unwrap(); c.rename_server("500", "T").await.unwrap(); c.create_channel("500", "v", true).await.unwrap();
    c.edit_channel("601", "n", "t").await.unwrap(); c.create_role("500", "r").await.unwrap(); c.set_roles("500", "102", &["801".into()]).await.unwrap(); c.kick("500", "", "102", "").await.unwrap(); c.ban("500", "", "102", "why").await.unwrap(); c.timeout("500", "102", 10).await.unwrap();
    c.set_status(Presence::Dnd, "busy").await.unwrap(); c.set_display_name("D").await.unwrap(); c.profile("102", Some("500")).await.unwrap(); c.focus("500", "601").await.unwrap();
    c.stage("500", "613", None, StageChange::RaiseHand).await.unwrap();
    assert!(c.voice_join(Some("500"), "611", &[], true, false, false).await.unwrap().is_none());
    a.until("a voice grant", |m| m.last.iter().any(|e| matches!(e, Event::VoiceGrant(g) if g.channel == "611" && !g.token.is_empty()))).await;
    c.voice_update(false, true, false, true); c.voice_leave();
    c.voice_join(Some("500"), "614", &[], true, false, false).await.unwrap();
    a.until("being asked first", |m| m.last.iter().any(|e| matches!(e, Event::VoiceDirectOnly))).await;
    assert!(c.raw("GET", "/users/@me", None).await.unwrap()["id"] == "101");
    assert!(c.raw("GET", "/../x", None).await.is_err());
    assert!(c.catalogue().await.unwrap().len() > 400);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let l = log().await;
    let m = format!("/channels/601/messages/{id}");
    check(&l, &[
        ("fluxer", "POST", "/channels/601/messages", json!({"content": "with files", "nonce": "n-with files", "_files": ["a.txt", "SPOILER_s.txt"], "message_reference": {"message_id": "1", "channel_id": "601"}, "attachments": [{"id": 0, "filename": "a.txt"}, {"id": 1, "filename": "s.txt", "flags": 8}]})),
        ("fluxer", "PATCH", &m, json!({"content": "edited"})), ("fluxer", "DELETE", &m, Value::Null), ("fluxer", "PUT", &format!("{m}/reactions/gg:900/@me"), Value::Null), ("fluxer", "PUT", &format!("/channels/601/pins/{id}"), Value::Null),
        ("fluxer", "POST", "/channels/601/typing", Value::Null), ("fluxer", "POST", &format!("{m}/ack"), json!({"manual": true, "mention_count": 0})), ("fluxer", "PUT", &format!("/channels/601/polls/{id}/answers/@me"), json!({"answer_ids": [2]})),
        ("fluxer", "POST", "/users/@me/saved-messages", json!({"channel_id": "601", "message_id": id})), ("fluxer", "POST", &format!("{m}/threads"), json!({"name": "t"})), ("fluxer", "POST", "/reports/message", json!({"additional_info": "spam"})),
        ("fluxer", "POST", "/users/@me/relationships", json!({"username": "kim", "discriminator": "1234"})), ("fluxer", "PUT", "/users/@me/relationships/105", json!({"type": 2})), ("fluxer", "DELETE", "/users/@me/relationships/105", Value::Null),
        ("fluxer", "POST", "/invites/abc", Value::Null), ("fluxer", "POST", "/guilds", json!({"name": "S"})), ("fluxer", "PATCH", "/guilds/500", json!({"name": "T"})), ("fluxer", "POST", "/guilds/500/channels", json!({"name": "v", "type": 2})),
        ("fluxer", "PATCH", "/channels/601", json!({"name": "n", "topic": "t"})), ("fluxer", "POST", "/guilds/500/roles", json!({"name": "r"})), ("fluxer", "PATCH", "/guilds/500/members/102", json!({"roles": ["801"]})), ("fluxer", "PUT", "/guilds/500/bans/102", json!({"reason": "why"})),
        ("fluxer", "PATCH", "/users/@me/settings", json!({"status": "dnd", "custom_status": {"text": "busy"}})), ("fluxer", "PATCH", "/users/@me", json!({"global_name": "D"})),
    ]).await;
    for op in [3, 4, 14] { assert!(l.iter().any(|x| x[0] == "fluxer-ws" && x[1] == op), "no op {op}") }
    let until = l.iter().find_map(|x| x[3]["communication_disabled_until"].as_str()).expect("a time-out");
    assert!(until.starts_with("20") && until.ends_with('Z'), "{until}");
}) }

#[test]
#[ignore]
fn stoat() { run(async {
    let (sv, ch) = ("01HBBBBBBBBBBBBBBBBBBBBBB1", "01HCCCCCCCCCCCCCCCCCCCCCC1");
    let mut a = Me::new(Net::STOAT, 9200, "st_good");
    a.until("Stoat's world", |m| m.st.online && m.st.servers.contains_key(sv)).await;
    assert_eq!(a.st.servers[sv].name, "Pixel Forge");
    let c = a.c.clone();
    let ((msgs, users, _), _) = c.history(ch, None, 50).await.unwrap();
    assert!(msgs.iter().any(|m| m.reactions.iter().any(|r| r.me)) && !users.is_empty(), "our own reactions are marked");
    let one = msgs[msgs.len() / 2].id.clone();
    assert!(c.around(ch, &one, 10).await.unwrap().0.iter().any(|m| m.id == one));
    a.st.add_history(ch, msgs, users, vec![], true);
    let id = c.send(ch, message("with files", vec![file("a.txt"), file("s.txt")])).await.unwrap().0.unwrap().id;
    a.until("our own message", |m| m.st.messages[ch].values().any(|x| x.content == "with files")).await;
    c.edit(ch, &id, "edited").await.unwrap(); c.delete(ch, &id).await.unwrap(); c.react(ch, &id, "👍", false).await.unwrap(); c.pin(ch, &id, true).await.unwrap(); c.pin(ch, &id, false).await.unwrap();
    c.typing(ch).await.unwrap(); c.ack(ch, &id).await.unwrap(); c.report(ch, &id, "spam").await.unwrap();
    c.pins(ch).await.unwrap(); assert!(!c.search(ch, "server").await.unwrap().0.is_empty());
    assert!(c.vote(ch, &id, &[1]).await.unwrap_err().to_string().contains("no polls"));
    c.add_friend("kim#1234").await.unwrap(); c.accept_friend("u").await.unwrap(); c.drop_friend("u").await.unwrap(); c.block("u", false).await.unwrap();
    c.join("abc").await.unwrap(); c.create_server("S").await.unwrap(); c.rename_server(sv, "T").await.unwrap(); c.create_channel(sv, "v", true).await.unwrap(); c.edit_channel(ch, "n", "t").await.unwrap();
    c.set_roles(sv, "u", &["r".into()]).await.unwrap(); c.ban(sv, "", "u", "").await.unwrap(); c.timeout(sv, "u", 10).await.unwrap(); c.set_status(Presence::Focus, "").await.unwrap(); c.set_display_name("D").await.unwrap();
    let Some(Event::Members { members, .. }) = c.focus(sv, ch).await.unwrap() else { panic!("no people") };
    assert_eq!(members.len(), 3);
    let g = c.voice_join(Some(sv), ch, &[], true, false, false).await.unwrap().expect("a grant");
    assert!(!g.token.is_empty() && g.max_pixels > 0, "{g:?}");
    assert!(c.catalogue().await.unwrap().len() > 120);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let l = log().await;
    let m = format!("/channels/{ch}/messages/{id}");
    assert_eq!(l.iter().filter(|x| x[0] == "stoat-upload").map(|x| x[1].as_str().unwrap()).collect::<Vec<_>>(), ["a.txt", "SPOILER_s.txt"]);
    check(&l, &[
        ("stoat", "POST", &format!("/channels/{ch}/messages"), json!({"content": "with files", "attachments": ["file1", "file1"], "replies": [{"id": "1", "mention": false, "fail_if_not_exists": false}]})),
        ("stoat", "PATCH", &m, json!({"content": "edited"})), ("stoat", "DELETE", &format!("{m}/reactions/👍"), Value::Null), ("stoat", "POST", &format!("{m}/pin"), Value::Null), ("stoat", "DELETE", &format!("{m}/pin"), Value::Null),
        ("stoat", "PUT", &format!("/channels/{ch}/ack/{id}"), Value::Null), ("stoat", "POST", "/safety/report", json!({"additional_context": "spam"})), ("stoat", "POST", "/users/friend", json!({"username": "kim#1234"})),
        ("stoat", "PUT", "/users/u/friend", Value::Null), ("stoat", "DELETE", "/users/u/block", Value::Null), ("stoat", "POST", "/servers/create", json!({"name": "S"})), ("stoat", "PATCH", &format!("/servers/{sv}"), json!({"name": "T"})),
        ("stoat", "POST", &format!("/servers/{sv}/channels"), json!({"type": "Voice", "name": "v"})), ("stoat", "PATCH", &format!("/channels/{ch}"), json!({"name": "n", "description": "t"})), ("stoat", "PATCH", &format!("/servers/{sv}/members/u"), json!({"roles": ["r"]})),
        ("stoat", "PATCH", "/users/@me", json!({"status": {"presence": "Focus"}, "remove": ["StatusText"]})), ("stoat", "PATCH", "/users/@me", json!({"display_name": "D"})),
    ]).await;
    for t in ["BeginTyping", "Subscribe"] { assert!(l.iter().any(|x| x[0] == "stoat-ws" && x[1] == t), "no {t}") }
}) }

#[test]
#[ignore]
fn signing_in() { run(async {
    let f = Client::visitor(Net::FLUXER, "http://127.0.0.1:9100/").unwrap();
    assert_eq!(f.login("d", "wrong").await.unwrap_err().to_string(), "Wrong email or password.");
    let Login::NeedsCode { ticket } = f.login("d", "correct").await.unwrap() else { panic!() };
    assert_eq!(f.login_code(&ticket, "123456").await.unwrap(), Login::Done { token: "flx_good".into() });
    let Outcome::Handoff { code, secret, page, filled } = f.call(Call::HandoffStart).await.unwrap() else { panic!() };
    assert!(page.ends_with("/login?handoff=1") && filled.ends_with("&code=ABCDEF123456"));
    assert_eq!(f.logged(Call::HandoffPoll { code: code.clone(), secret: secret.clone() }).await.unwrap(), None);
    assert_eq!(f.logged(Call::HandoffPoll { code, secret }).await.unwrap(), Some(Login::Done { token: "flx_good".into() }));

    let s = Client::visitor(Net::STOAT, "http://127.0.0.1:9200").unwrap();
    assert!(s.login("d@x", "wrong").await.is_err());
    let Login::NeedsCode { ticket } = s.login("d@x", "correct").await.unwrap() else { panic!() };
    assert_eq!(s.login_code(&ticket, "123456").await.unwrap(), Login::Done { token: "st_good".into() });

    // A server that isn't one, one that isn't there, and an address without encryption.
    assert!(Client::visitor(Net::FLUXER, "http://127.0.0.1:9200").unwrap().login("d", "x").await.is_err());
    assert!(Client::visitor(Net::STOAT, "http://127.0.0.1:1").unwrap().login("d", "x").await.unwrap_err().to_string().contains("reach"));
    assert!(Client::visitor(Net::STOAT, "http://example.com").is_err());

    // A sign-in that was taken back ends the account instead of trying for ever.
    let mut a = Me::new(Net::STOAT, 9200, "st_bad");
    a.until("being signed out", |m| m.last.iter().any(|e| matches!(e, Event::LoggedOut))).await;
}) }

/// The real services, without signing in. Needs the internet.
#[test]
#[ignore]
fn real_servers_answer() { run(async {
    rl_core::net::set_route(rl_core::net::Route::system());
    // Asks the service what it's made of first.
    for n in [Net::FLUXER, Net::STOAT] { assert!(Client::visitor(n, "").unwrap().catalogue().await.unwrap_or_else(|e| panic!("{}: {e}", n.label())).len() > 100) }
}) }
