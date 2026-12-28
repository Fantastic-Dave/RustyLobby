//! Without a server. `tests/mumble.sh` has a real one.

use crate::{wire::*, *};
use host::test::{events, played, said, set_clock};

fn account() -> Values { [("server", "voice.example"), ("nick", "dave"), ("tokens", "one, two")].map(|(k, v)| (k.to_string(), v.to_string())).into() }

/// What we sent, as kinds and bodies.
fn sent(l: &[Op]) -> Vec<(u16, Vec<u8>)> {
    let mut b: Vec<u8> = l.iter().filter_map(|o| if let Op::Write { conn: CONN, data } = o { Some(host::decode(data)) } else { None }).flatten().collect();
    std::iter::from_fn(|| unframe(&mut b).unwrap()).collect()
}
fn give(m: &mut Mumble, k: u16, p: Put) { m.data(CONN, frame(k, &p.0)) }
fn chan(id: u64, parent: Option<u64>, name: &str) -> Put { let p = Put::new().num(1, id).text(3, name); match parent { Some(x) => p.num(2, x), None => p } }
fn user(s: u64, name: &str, c: u64) -> Put { Put::new().num(1, s).text(3, name).num(5, c) }

fn on() -> Mumble {
    let mut m = Mumble::start(Values::new(), Some(account()));
    m.opened(CONN);
    give(&mut m, kind::CRYPT_SETUP, Put::new().bytes(1, &[1; 16]).bytes(2, &[2; 16]).bytes(3, &[3; 16]));
    for p in [chan(0, None, "Root"), chan(1, Some(0), "B"), chan(2, Some(0), "a"), chan(3, Some(1), "deep")] { give(&mut m, kind::CHANNEL_STATE, p) }
    for p in [user(7, "dave", 0), user(8, "Mira", 1)] { give(&mut m, kind::USER_STATE, p) }
    give(&mut m, kind::SERVER_SYNC, Put::new().num(1, 7).num(2, 30_000).text(3, "<b>Hi</b>"));
    m
}

#[test]
fn signs_in_and_shows_the_channels() {
    let mut m = on();
    let s = said();
    assert!(s.iter().any(|o| matches!(o, Op::Connect { host, port: 64738, tls: true, identity: true, .. } if host == "voice.example")));
    let out = sent(&s);
    let auth = &out.iter().find(|x| x.0 == kind::AUTHENTICATE).unwrap().1;
    let g = Got::new(auth);
    assert_eq!((g.text(1).as_deref(), g.text(2), g.flag(5)), (Some("dave"), None, Some(true)));
    // Muted and deafened until there's a call.
    let (k, b) = out.last().unwrap();
    assert!(*k == kind::USER_STATE && Got::new(b).flag(9) == Some(true) && Got::new(b).flag(10) == Some(true));
    let ev: Vec<Ev> = s.into_iter().flat_map(|o| if let Op::Tell { events } = o { events } else { vec![] }).collect();
    let mut l: Vec<(i64, u8, String)> = ev.iter().filter_map(|e| if let Ev::Channel { channel: c } = e { Some((c.position, c.depth, c.name.clone())) } else { None }).collect();
    l.sort();
    assert_eq!(l.iter().map(|x| (x.1, x.2.as_str())).collect::<Vec<_>>(), [(0, "Root"), (1, "a"), (1, "B"), (2, "deep")]);
    assert!(ev.iter().any(|e| matches!(e, Ev::Voice { user, channel, .. } if user == "2" && channel == "c1")));
    assert!(!ev.iter().any(|e| matches!(e, Ev::Voice { user, .. } if user == ME)));
    // Saying the same again is no news.
    give(&mut m, kind::CHANNEL_STATE, chan(1, Some(0), "B"));
    assert!(events().is_empty());
}

fn call(m: &mut Mumble) {
    said();
    assert!(m.ask(5, Req::VoiceJoin { channel: "c1".into(), mute: false, deaf: false }).is_none());
    let s = said();
    let out = sent(&s);
    let g = Got::new(&out[0].1);
    assert_eq!((g.num(5), g.flag(9), g.flag(10)), (Some(1), Some(false), Some(false)));
    give(m, kind::USER_STATE, Put::new().num(1, 7).num(5, 1).flag(9, false).flag(10, false));
}

#[test]
fn a_call_from_start_to_end() {
    let mut m = on();
    call(&mut m);
    let s = said();
    // The server's limit counts what's around the sound as well.
    assert!(s.iter().any(|o| matches!(o, Op::Answer { id: 5, ok: Some(Answer::Voice { bitrate: 13_000 }), .. })));
    assert!(s.iter().any(|o| matches!(o, Op::Udp { port: 64738, .. })));
    // Over the main connection until the loose packets are known to arrive.
    m.said(10, false, &[9; 30]);
    assert_eq!(sent(&said()), [(kind::TUNNEL, wire::say(10, false, &[9; 30]))]);
    m.opened(UDP);
    said();
    let mut server = Crypt::new(&[1; 16], &[3; 16], &[2; 16]).unwrap();
    m.data(UDP, server.seal(&wire::ping(1)));
    m.said(12, true, &[9; 30]);
    let s = said();
    let Some(Op::Write { conn: UDP, data }) = s.iter().find(|o| matches!(o, Op::Write { .. })) else { panic!("{s:?}") };
    assert_eq!(server.open(&host::decode(data)), Some(wire::say(12, true, &[9; 30])));
    // Someone talks, someone unknown talks, and a packet that was changed on the way.
    let voice = |who: u64| { let mut v = vec![4 << 5]; put(&mut v, who); put(&mut v, 40); put(&mut v, 3 | 0x2000); v.extend([1, 2, 3]); v };
    m.data(UDP, server.seal(&voice(8)));
    m.data(UDP, server.seal(&voice(99)));
    let mut bad = server.seal(&voice(8));
    bad[6] ^= 1;
    m.data(UDP, bad);
    assert_eq!(played(), [(2, 40, true, vec![1, 2, 3])]);
    // An hour later the way is blocked, and the voice goes the other way again.
    set_clock(1_700_003_600_000);
    m.timer(T_UDP);
    said();
    m.said(14, false, &[9; 30]);
    assert_eq!(sent(&said())[0].0, kind::TUNNEL);
    // Deafened, nothing is played even when it comes.
    m.ask(6, Req::VoiceUpdate { mute: true, deaf: true });
    m.data(CONN, frame(kind::TUNNEL, &voice(8)));
    assert!(played().is_empty());
    m.ask(7, Req::VoiceLeave);
    let s = said();
    assert!(s.iter().any(|o| matches!(o, Op::Close { conn: UDP })));
    assert!(s.iter().any(|o| matches!(o, Op::Tell { events } if events.iter().any(|e| matches!(e, Ev::VoiceGone { user } if user == ME)))));
    m.said(16, false, &[9; 30]);
    assert!(sent(&said()).is_empty(), "nothing is sent after the end");
}

#[test]
fn being_refused_and_losing_the_line() {
    let mut m = on();
    said();
    assert!(m.ask(5, Req::VoiceJoin { channel: "c1".into(), mute: false, deaf: false }).is_none());
    give(&mut m, kind::PERMISSION_DENIED, Put::new().num(5, 1).num(1, 4));
    assert!(said().iter().any(|o| matches!(o, Op::Answer { id: 5, err: Some(e), .. } if e.contains("enter"))));
    call(&mut m);
    said();
    m.closed(CONN, "gone".into());
    let s = said();
    assert!(s.iter().any(|o| matches!(o, Op::Timer { id: T_AGAIN, ms } if *ms > 0)));
    let ev: Vec<Ev> = s.into_iter().flat_map(|o| if let Op::Tell { events } = o { events } else { vec![] }).collect();
    assert!(ev.iter().any(|e| matches!(e, Ev::VoiceGone { user } if user == "2")));
    assert!(!ev.iter().any(|e| matches!(e, Ev::VoiceGone { user } if user == ME)), "the app joins again, so the call isn't over");
    // Thrown out is for good.
    let mut m = on();
    call(&mut m);
    said();
    give(&mut m, kind::USER_REMOVE, Put::new().num(1, 7).num(2, 8).text(3, "bye"));
    let s = said();
    assert!(!s.iter().any(|o| matches!(o, Op::Timer { id: T_AGAIN, ms } if *ms > 0)));
    assert!(s.iter().any(|o| matches!(o, Op::Tell { events } if events.iter().any(|e| matches!(e, Ev::SignedOut { why } if why == "You were kicked by Mira: bye")))));
}

#[test]
fn asks_before_trusting() {
    let mut m = Mumble::start(Values::new(), Some(account()));
    said();
    m.untrusted(CONN, "no".into(), "ab".repeat(32));
    let s = said();
    assert!(s.iter().any(|o| matches!(o, Op::Tell { events } if events.iter().any(|e| matches!(e, Ev::Trust { changed: false, .. })))));
    assert!(!s.iter().any(|o| matches!(o, Op::Timer { id: T_AGAIN, ms } if *ms > 0)));
    m.timer(T_AGAIN);
    assert!(said().is_empty());
}

#[test]
fn messages_get_to_the_right_place() {
    let mut m = on();
    said();
    give(&mut m, kind::TEXT_MESSAGE, Put::new().num(1, 8).num(2, 7).text(5, "psst"));
    give(&mut m, kind::TEXT_MESSAGE, Put::new().num(1, 8).num(3, 1).text(5, "<b>Dave</b>, look"));
    give(&mut m, kind::TEXT_MESSAGE, Put::new().text(5, "restarting soon"));
    let l: Vec<Message> = events().into_iter().filter_map(|e| if let Ev::Message { message } = e { Some(*message) } else { None }).collect();
    assert_eq!(l.iter().map(|m| (m.channel.as_str(), m.author.as_str(), m.text.as_str(), m.mentions_me)).collect::<Vec<_>>(), [("dm-2", "2", "psst", false), ("c1", "2", "Dave, look", true), ("c0", "server", "restarting soon", false)]);
    assert!(l[0].id < l[1].id && l[1].id < l[2].id);
    let Some(Ok(Answer::Page { messages, end: true, .. })) = m.ask(1, Req::History { channel: "c1".into(), before: None, limit: 50 }) else { panic!() };
    assert_eq!(messages.len(), 1);
}

#[test]
fn a_hostile_server_gets_nowhere() {
    let mut m = on();
    // Channels in a circle, and one that is its own parent.
    for p in [chan(5, Some(6), "x"), chan(6, Some(5), "y"), chan(9, Some(9), "self"), chan(10, Some(4_000_000), "orphan")] { give(&mut m, kind::CHANNEL_STATE, p) }
    assert!(m.tree().len() <= m.chans.len());
    give(&mut m, kind::USER_STATE, Put::new().num(1, 20).text(3, "\u{202e}evil\n\u{200b}name"));
    assert_eq!(m.people[&20].name, "evilname");
    let mut seed = 3u32;
    let mut r = move || { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); seed >> 8 };
    for _ in 0..30_000 {
        let k = (r() % 27) as u16;
        if matches!(k, kind::REJECT | kind::USER_REMOVE) { continue }
        let mut b: Vec<u8> = vec![];
        for _ in 0..r() % 6 { b.push((r() % 20 << 3 | [0, 2, 5, 1][r() as usize % 4]) as u8); if r() % 2 == 0 { b.push((r() % 30) as u8) } for _ in 0..r() % 30 { b.push(r() as u8) } }
        m.data(CONN, frame(k, &b));
        said();
        if m.phase != Phase::On { m = on() }
    }
    for _ in 0..3000 { let b: Vec<u8> = (0..r() % 60).map(|_| r() as u8).collect(); m.data(UDP, b.clone()); wire::voice(&b); }
    m.data(CONN, vec![0xff; 40]);
    assert!(events().iter().any(|e| matches!(e, Ev::SignedOut { why } if why.contains("doesn't speak Mumble"))));
}

#[test]
fn numbers_in_voice_packets() {
    for n in [0u64, 1, 0x7f, 0x80, 0x3fff, 0x4000, 0x1f_ffff, 0x20_0000, 0xfff_ffff, 0x1000_0000, 0xffff_ffff, 0x1_0000_0000, u64::MAX] {
        let mut v = vec![];
        put(&mut v, n);
        assert_eq!(get(&v), Some((n, &[][..])), "{n:x}");
        for i in 0..v.len() { assert_eq!(get(&v[..i]), None) }
    }
}
