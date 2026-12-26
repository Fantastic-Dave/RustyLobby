//! Direct calls between people in this process. Signals go through channels instead of Fluxer.

use rl_voice::{Direct, Event, Feed, Options, Source, SourceKind, Voice};
use std::time::Duration;
use tokio::{sync::mpsc::UnboundedReceiver, time::timeout};

struct Person {
    id: &'static str,
    voice: Voice,
    seen: UnboundedReceiver<Event>,
}

/// Starts everyone and passes signals between them, the way Fluxer does.
fn call(ids: &[&'static str]) -> Vec<Person> {
    let (route, mut routes) = tokio::sync::mpsc::unbounded_channel::<(String, String, serde_json::Value)>();
    let mut out = vec![];
    for id in ids {
        let (voice, mut rx) = Voice::direct(Direct { connection: format!("c{id}"), stun: vec![] }, Options { devices: false, share_height: 720, ..Default::default() });
        let (tx, seen) = tokio::sync::mpsc::unbounded_channel();
        let (r, me) = (route.clone(), format!("c{id}"));
        tokio::spawn(async move {
            while let Some(e) = rx.recv().await {
                match e {
                    Event::Signal { to, data } => { let _ = r.send((me.clone(), to, data)); }
                    e => if tx.send(e).is_err() { break },
                }
            }
        });
        out.push(Person { id, voice, seen });
    }
    let voices: Vec<(String, Voice)> = out.iter().map(|p| (format!("c{}", p.id), p.voice.clone())).collect();
    tokio::spawn(async move {
        while let Some((from, to, data)) = routes.recv().await {
            if let Some((_, v)) = voices.iter().find(|v| v.0 == to) { v.signal(from.clone(), from[1..].into(), data) }
        }
    });
    out
}

async fn until<T>(p: &mut Person, what: &str, mut f: impl FnMut(Event) -> Option<T>) -> T {
    timeout(Duration::from_secs(20), async {
        loop {
            match p.seen.recv().await {
                Some(Event::Problem(e)) => panic!("{what}: {e}"),
                Some(e) => if let Some(v) = f(e) { return v },
                None => panic!("closed waiting for {what}"),
            }
        }
    }).await.unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn three_people() {
    let _ = env_logger::try_init();
    let mut p = call(&["a", "b", "c"]);
    let list = |without: &str| ["a", "b", "c"].iter().filter(|x| **x != without).map(|x| (format!("c{x}"), x.to_string())).collect::<Vec<_>>();
    // `a` learns about the others last, so their messages arrive before it knows them.
    for i in [1, 2, 0] { p[i].voice.roster(list(p[i].id)); tokio::time::sleep(Duration::from_millis(200)).await }
    p[0].voice.share(Some(Source { kind: SourceKind::Pattern, id: 0, title: String::new() }));
    p[2].voice.camera(Some(rl_voice::PATTERN.into()));
    for i in [1, 2] {
        until(&mut p[i], "screen offered", |e| matches!(e, Event::FeedOn(u, Feed::Screen) if u == "a").then_some(())).await;
        // Nothing is sent to people who aren't watching.
        assert!(timeout(Duration::from_secs(1), async { loop { if let Some(Event::Frame(u, ..)) = p[i].seen.recv().await { if u == "a" { break } } } }).await.is_err());
        p[i].voice.watch("a", Feed::Screen, true);
        let mut n = 0;
        let f = until(&mut p[i], "screen", |e| match e { Event::Frame(u, Feed::Screen, f) if u == "a" => { n += 1; (n > 15).then_some(f) } _ => None }).await;
        assert_eq!(f.width * 9, f.height * 16);
    }
    p[0].voice.watch("c", Feed::Camera, true);
    let f = until(&mut p[0], "camera", |e| match e { Event::Frame(u, Feed::Camera, f) if u == "c" => Some(f), _ => None }).await;
    assert!(f.height > f.width);
    p[0].voice.share(None);
    until(&mut p[1], "screen gone", |e| matches!(e, Event::FeedOff(u, Feed::Screen) if u == "a").then_some(())).await;
    // Someone leaving takes their picture along.
    p[0].voice.roster(vec![("cb".into(), "b".into())]);
    until(&mut p[0], "camera gone", |e| matches!(e, Event::FeedOff(u, Feed::Camera) if u == "c").then_some(())).await;
    for x in &p { x.voice.leave() }
    until(&mut p[1], "end", |e| matches!(e, Event::Ended(None)).then_some(())).await;
}

/// Nonsense and forged messages change nothing and don't crash.
#[tokio::test(flavor = "multi_thread")]
async fn rubbish_is_ignored() {
    let mut p = call(&["a", "b"]);
    for x in [serde_json::json!(null), serde_json::json!({"t": "offer", "g": 5, "sdp": "x"}), serde_json::json!({"t": "tracks", "v": 9_999_999_999_999u64, "tracks": [{"src": "camera", "sid": "TR_cz_camera"}, 7]}), serde_json::json!({"t": "ice", "g": -1, "c": 3})] {
        p[0].voice.signal("cz".into(), "z".into(), x.clone());
        // From someone in the call, but claiming to be another user.
        p[0].voice.signal("cb".into(), "z".into(), x);
    }
    p[0].voice.roster(vec![("cb".into(), "b".into())]);
    p[1].voice.roster(vec![("ca".into(), "a".into())]);
    p[1].voice.share(Some(Source { kind: SourceKind::Pattern, id: 0, title: String::new() }));
    until(&mut p[0], "screen offered", |e| matches!(e, Event::FeedOn(u, Feed::Screen) if u == "b").then_some(())).await;
    p[0].voice.watch("b", Feed::Screen, true);
    until(&mut p[0], "screen", |e| matches!(e, Event::Frame(..)).then_some(())).await;
}
