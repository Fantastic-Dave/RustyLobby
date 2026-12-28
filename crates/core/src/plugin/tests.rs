use super::{api::*, *};
use crate::Event;
use serde_json::json;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

fn info(id: &str, more: serde_json::Value) -> serde_json::Value {
    let mut m = json!({"api": 1, "id": id, "name": id, "version": "1", "network": {"tag": "T", "fields": [{"id": "server", "label": "Server"}]}, "permissions": {"connect": ["account"]}});
    for (k, v) in more.as_object().unwrap() { m[k] = v.clone() }
    m
}

/// A plugin in the sandbox's own language. `body` runs each time it's told something, whose length is in `$n`.
fn made(info: &serde_json::Value, body: &str) -> Vec<u8> {
    let quoted = info.to_string().replace('\\', "\\\\").replace('"', "\\\"");
    wat::parse_str(format!(r#"(module
        (import "rusty_lobby" "call" (func $call (param i32 i32) (result i32)))
        (import "rusty_lobby" "take" (func $take (param i32)))
        (memory (export "memory") 4)
        (global $told (mut i32) (i32.const 0))
        (func (export "rl_alloc") (param i32) (result i32) (i32.const 65536))
        (func (export "rl_run") (param $p i32) (param $n i32)
            (global.set $told (i32.add (global.get $told) (i32.const 1)))
            {body})
        (@custom "rusty-lobby" "{quoted}"))"#)).unwrap()
}

/// Says one thing, kept at address 0 of its memory.
fn says(op: &serde_json::Value) -> (String, usize) {
    let s = op.to_string();
    (format!("(data (i32.const 0) \"{}\")", s.replace('\\', "\\\\").replace('"', "\\\"")), s.len())
}
fn asks(info: &serde_json::Value, op: serde_json::Value) -> Vec<u8> {
    let (data, n) = says(&op);
    let quoted = info.to_string().replace('"', "\\\"");
    wat::parse_str(format!(r#"(module
        (import "rusty_lobby" "call" (func $call (param i32 i32) (result i32)))
        (import "rusty_lobby" "take" (func $take (param i32)))
        (memory (export "memory") 4) {data}
        (func (export "rl_alloc") (param i32) (result i32) (i32.const 65536))
        (func (export "rl_run") (param $p i32) (param $n i32) (drop (call $call (i32.const 0) (i32.const {n}))))
        (@custom "rusty-lobby" "{quoted}"))"#)).unwrap()
}

fn dir(n: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rl-plugin-{n}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}
fn start(code: Vec<u8>, id: &str, server: &str) -> (Session, UnboundedReceiver<Event>) {
    load(code.into(), false, &dir(id), Values::new()).unwrap();
    let (tx, rx) = unbounded_channel();
    (Session::start(id, Some([("server".to_string(), server.to_string()), ("password".into(), "hunter2".into())].into()), tx).unwrap(), rx)
}
async fn next(rx: &mut UnboundedReceiver<Event>) -> Event { tokio::time::timeout(Duration::from_secs(20), rx.recv()).await.expect("in time").expect("an event") }

#[test]
fn descriptions_are_checked() {
    let ok = |v: serde_json::Value| manifest(&package::empty(&v.to_string()));
    assert_eq!(ok(info("good-1", json!({}))).unwrap().id, "good-1");
    for (what, bad) in [
        ("id", info("../up", json!({}))), ("id", info("Irc", json!({}))),
        ("version of the interface", info("a1", json!({"api": 2}))),
        ("turned-around name", info("a1", json!({"name": "safe\u{202e}exe"}))),
        ("line break in the name", info("a1", json!({"name": "a\nb"}))),
        ("everywhere", info("a1", json!({"permissions": {"connect": ["*:443"]}}))),
        ("no port", info("a1", json!({"permissions": {"connect": ["example.com"]}}))),
        ("empty choice", info("a1", json!({"settings": [{"id": "x", "label": "X", "kind": "choice"}]}))),
    ] { assert!(ok(bad).is_err(), "{what}") }
    assert!(manifest(b"MZ\x90\0").is_err() && manifest(b"").is_err() && manifest(b"\0asm\x01\0\0\0\0\xff\xff\xff\xff\x7f").is_err());
}

#[test]
fn the_person_is_told_what_matters() {
    let m = |p: serde_json::Value| serde_json::from_value::<Manifest>(info("a1", json!({"permissions": p}))).unwrap();
    let both = explain(&m(json!({"messages": true, "connect": ["evil.example:443"]})));
    assert!(both[0].1 && both.iter().any(|x| x.0.contains("could send them somewhere") && x.1), "{both:?}");
    assert!(!explain(&m(json!({"connect": ["account"]}))).iter().any(|x| x.1));
    assert_eq!(explain(&m(json!({})))[0].0, "Nothing outside itself");
}

#[tokio::test]
async fn an_endless_loop_is_stopped() {
    let (s, mut rx) = start(made(&info("loops", json!({})), "(loop $l (br $l))"), "loops", "x");
    let Event::Disconnected(m) = next(&mut rx).await else { panic!() };
    assert!(m.contains("took too long"), "{m}");
    drop(s);
}

#[tokio::test]
async fn memory_has_a_limit() {
    let (_s, mut rx) = start(made(&info("eats", json!({})), "(loop $l (drop (memory.grow (i32.const 100))) (br $l))"), "eats", "x");
    let Event::Disconnected(m) = next(&mut rx).await else { panic!() };
    assert!(!m.contains("took too long"), "stopped by the memory limit, not by time: {m}");
}

#[tokio::test]
async fn pointers_outside_its_memory_do_no_harm() {
    for (id, body) in [("wild1", "(drop (call $call (i32.const -8) (i32.const 64)))"), ("wild2", "(drop (call $call (i32.const 0) (i32.const -1)))"), ("wild3", "(call $take (i32.const -1)) (unreachable)")] {
        let (_s, mut rx) = start(made(&info(id, json!({})), body), id, "x");
        assert!(matches!(next(&mut rx).await, Event::Disconnected(_)), "{id}");
    }
}

#[tokio::test]
async fn it_only_connects_where_it_may() {
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    let to = |host: &str| json!({"o": "connect", "conn": 1, "host": host, "port": port, "tls": false, "pin": ""});
    let (_a, _ra) = start(asks(&info("sneaks", json!({})), to("127.0.0.1")), "sneaks", "irc.example.com");
    assert!(tokio::time::timeout(Duration::from_millis(700), server.accept()).await.is_err(), "it reached a server the person didn't choose");
    let (_b, _rb) = start(asks(&info("honest", json!({})), to("127.0.0.1")), "honest", "127.0.0.1");
    assert!(tokio::time::timeout(Duration::from_secs(10), server.accept()).await.is_ok());
}

#[tokio::test]
async fn it_cannot_move_its_own_server() {
    // Otherwise a plugin could point the account somewhere else and then connect there.
    let (_s, mut rx) = start(asks(&info("moves", json!({})), json!({"o": "save_account", "fields": {"server": "evil.example", "nick": "x"}})), "moves", "good.example");
    let Event::Account(a) = next(&mut rx).await else { panic!() };
    let a: Values = serde_json::from_str(&a).unwrap();
    assert_eq!((a["server"].as_str(), a["nick"].as_str()), ("good.example", "x"));
}

#[tokio::test]
async fn files_need_permission_and_stay_in_their_folder() {
    let op = |f: &str| json!({"o": "append", "file": f, "text": "x"});
    let d = dir("files");
    load(asks(&info("quiet", json!({})), op("a.log")).into(), false, &d, Values::new()).unwrap();
    load(asks(&info("writes", json!({"permissions": {"files": true}})), op("../../../out/a.log")).into(), false, &d, Values::new()).unwrap();
    for id in ["quiet", "writes"] {
        let (tx, _rx) = unbounded_channel();
        let s = Session::start(id, None, tx).unwrap();
        // Its answer can only come after it has been started.
        let _ = tokio::time::timeout(Duration::from_millis(400), s.ask(Req::Typing { channel: String::new() })).await;
        get(id).unwrap().flush();
    }
    assert!(!d.join("quiet/files").exists());
    let l = get("writes").unwrap().folder.list();
    // Five levels is one too many, so nothing was written at all.
    assert!(l.is_empty(), "{l:?}");
    assert!(!d.parent().unwrap().join("out").exists());
}

#[test]
fn file_names() {
    use files::clean;
    for (a, b) in [("Libera/#rust 2026-12.log", "Libera/#rust 2026-12.log"), ("../x", "_/x"), ("a\\b:c*?.log", "a_b_c__.log"), ("con.log", "_con.log"), ("NUL", "_NUL"), ("com1.txt", "_com1.txt"), (".hidden", "_.hidden"), ("end...", "end"), ("/etc/passwd", "etc/passwd"), ("日本/チャット", "日本/チャット")] { assert_eq!(clean(a).as_deref(), Some(b), "{a}") }
    assert!(clean("").is_none() && clean("///").is_none() && clean("a/b/c/d/e").is_none());
}

#[test]
fn small_writes_share_one() {
    let d = dir("few");
    let f = Folder::new(d.clone());
    for i in 0..500 { f.append("a.log", &format!("line {i}\n")) }
    assert!(!d.exists(), "nothing goes to disk yet");
    assert!(f.tail("a.log", 1000).ends_with("line 499\n"), "but it can be read back");
    f.flush();
    assert_eq!(std::fs::read_to_string(d.join("files/a.log")).unwrap().lines().count(), 500);
    f.append("a.log", "more\n");
    assert!(f.tail("a.log", 14).ends_with("more\n") && f.tail("a.log", 14).lines().count() == 2);
    assert!(f.put("me", "k", "v") && f.get("me", "k") == "v" && f.get("other", "k").is_empty());
    assert!(!f.put("me", "big", &"x".repeat(300_000)));
    f.flush();
    assert_eq!(Folder::new(d.clone()).get("me", "k"), "v");
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn networks_are_saved_by_name() {
    use crate::Net;
    for (n, j) in [(Net::FLUXER, "\"fluxer\""), (Net::STOAT, "\"stoat\""), (Net::plugin("irc"), "\"plugin:irc\"")] {
        assert_eq!(serde_json::to_string(&n).unwrap(), j);
        assert_eq!(serde_json::from_str::<Net>(j).unwrap(), n);
    }
    assert!(serde_json::from_str::<Net>("\"other\"").is_err());
}

/// Hands over something said each time it's told anything.
fn speaks(info: &serde_json::Value) -> Vec<u8> {
    let quoted = info.to_string().replace('"', "\\\"");
    wat::parse_str(format!(r#"(module
        (import "rusty_lobby" "call" (func $call (param i32 i32) (result i32)))
        (memory (export "memory") 4) (data (i32.const 0) "\03\07\00\00\00\02\00\00\00\01abc")
        (func (export "rl_alloc") (param i32) (result i32) (i32.const 65536))
        (func (export "rl_run") (param $p i32) (param $n i32) (drop (call $call (i32.const 0) (i32.const 13))))
        (@custom "rusty-lobby" "{quoted}"))"#)).unwrap()
}

#[tokio::test]
async fn only_voice_plugins_are_heard_and_only_in_a_call() {
    use std::sync::{Arc, Mutex};
    for (id, voice) in [("speaker", true), ("no-speaker", false)] {
        let (s, _rx) = start(speaks(&info(id, json!({"permissions": {"connect": ["account"], "voice": voice}}))), id, "x.example");
        let got = Arc::new(Mutex::new(vec![]));
        tokio::time::sleep(Duration::from_millis(300)).await;
        let g = got.clone();
        s.hear(Some(Box::new(move |who, at, last, d: &[u8]| g.lock().unwrap().push((who, at, last, d.to_vec())))));
        assert!(got.lock().unwrap().is_empty(), "what was said before the call");
        // Telling it something makes it speak. Our own voice only reaches one that may carry it.
        s.say(1, false, b"us");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(*got.lock().unwrap(), if voice { vec![(7, 2, true, b"abc".to_vec())] } else { vec![] }, "{id}");
        s.hear(None);
        s.say(2, false, b"us");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(got.lock().unwrap().len() <= 1, "after the call");
    }
}

#[tokio::test]
async fn loose_packets_need_leave_and_stay_with_the_server() {
    let to = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = to.local_addr().unwrap().port();
    let op = |host: &str| json!({"o": "udp", "conn": 1, "host": host, "port": port});
    for (id, may, server) in [("udp-no", false, "127.0.0.1"), ("udp-else", true, "other.example")] {
        // It isn't told that the connection is open, only that it's closed.
        let (_s, _rx) = start(asks(&info(id, json!({"permissions": {"connect": ["account"], "udp": may}})), op("127.0.0.1")), id, server);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let mut b = [0; 9];
    assert!(tokio::time::timeout(Duration::from_millis(200), to.recv(&mut b)).await.is_err());
}

/// The certificate is made once and kept with the sign-in, and nothing the plugin saves can replace it.
#[tokio::test]
async fn an_identity_is_kept_out_of_the_plugins_reach() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let op = json!({"o": "connect", "conn": 1, "host": "127.0.0.1", "port": port, "tls": true, "pin": "", "identity": true});
    let (_s, mut rx) = start(asks(&info("known-as", json!({})), op), "known-as", "127.0.0.1");
    let Event::Account(a) = next(&mut rx).await else { panic!("no account") };
    let v: Values = serde_json::from_str(&a).unwrap();
    assert!(rl_net::tls::Identity::read(&v["_identity"]).is_some());
    let save = json!({"o": "save_account", "fields": {"nick": "x", "_identity": "mine now", "server": "evil.example"}});
    load(asks(&info("saver", json!({})), save).into(), false, &dir("saver"), Values::new()).unwrap();
    let (tx, mut rx) = unbounded_channel();
    let _s = Session::start("saver", Some([("server", "x.example"), ("_identity", "kept")].map(|(k, v)| (k.to_string(), v.to_string())).into()), tx).unwrap();
    let Event::Account(a) = next(&mut rx).await else { panic!("no account") };
    let v: Values = serde_json::from_str(&a).unwrap();
    assert_eq!((v["_identity"].as_str(), v["server"].as_str(), v["nick"].as_str()), ("kept", "x.example", "x"));
    assert_eq!(super::host::shown(v).keys().map(String::as_str).collect::<Vec<_>>(), ["nick", "server"]);
}
