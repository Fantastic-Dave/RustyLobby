//! Two people in a real LiveKit room. Needs `livekit-server --dev` running: `cargo test -- --ignored`.

use livekit_api::access_token::{AccessToken, VideoGrants};
use rl_voice::{Event, Feed, Options, Source, SourceKind, Voice};
use std::time::Duration;
use tokio::{sync::mpsc::UnboundedReceiver, time::timeout};

fn token(room: &str, identity: &str) -> String {
    AccessToken::with_api_key("devkey", "secret").with_identity(identity).with_grants(VideoGrants { room_join: true, room: room.into(), ..Default::default() }).to_jwt().unwrap()
}

async fn until<T>(rx: &mut UnboundedReceiver<Event>, what: &str, mut f: impl FnMut(Event) -> Option<T>) -> T {
    timeout(Duration::from_secs(20), async {
        loop {
            match rx.recv().await {
                Some(Event::Ended(e)) => panic!("ended early waiting for {what}: {e:?}"),
                Some(e) => if let Some(v) = f(e) { return v },
                None => panic!("closed waiting for {what}"),
            }
        }
    }).await.unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

async fn share_and_watch(key: Option<String>) {
    let _ = env_logger::try_init();
    let url = "ws://127.0.0.1:7880".to_string();
    // A room each: two tests in one room would throw each other's people out.
    let room = if key.is_some() { "locked" } else { "open" };
    let o = Options { devices: false, share_height: 720, ..Default::default() };
    // One Fluxer-style identity, one Stoat-style.
    let (a, mut ra) = Voice::join(url.clone(), token(room, "user_111_conn"), key.clone(), o.clone());
    let (b, mut rb) = Voice::join(url, token(room, "01STOATUSER"), key, o);
    until(&mut ra, "a", |e| matches!(e, Event::Connected { .. }).then_some(())).await;
    until(&mut rb, "b", |e| matches!(e, Event::Connected { .. }).then_some(())).await;

    a.share(Some(Source { kind: SourceKind::Pattern, id: 0, title: String::new() }));
    until(&mut ra, "sharing", |e| matches!(e, Event::Sharing(true)).then_some(())).await;
    until(&mut rb, "feed", |e| matches!(e, Event::FeedOn(u, Feed::Screen) if u == "111").then_some(())).await;
    // Nothing is downloaded until the viewer opens it.
    assert!(timeout(Duration::from_secs(2), async { loop { if let Some(Event::Frame(..)) = rb.recv().await { break } } }).await.is_err());
    b.watch("111", Feed::Screen, true);
    let mut n = 0;
    let f = until(&mut rb, "frames", |e| match e { Event::Frame(_, Feed::Screen, f) => { n += 1; (n > 20).then_some(f) } _ => None }).await;
    assert!(f.width >= 320 && f.width * 9 == f.height * 16, "{}x{}", f.width, f.height);
    // The pattern is red and blue: channels in the wrong order or grey decoding would fail here.
    let (mut red, mut blue) = (0, 0);
    for p in f.rgba.chunks_exact(4) {
        if p[0] > 150 && p[2] < 110 { red += 1 }
        if p[2] > 150 && p[0] < 110 { blue += 1 }
    }
    let all = f.rgba.len() / 4;
    assert!(red > all / 4 && blue > all / 4, "red {red} blue {blue} of {all}");
    a.share(None);
    until(&mut rb, "feed off", |e| matches!(e, Event::FeedOff(u, Feed::Screen) if u == "111").then_some(())).await;
    a.leave();
    b.leave();
    assert!(matches!(timeout(Duration::from_secs(10), async { loop { if let Some(Event::Ended(e)) = ra.recv().await { break e } } }).await, Ok(None)));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn screen_share_reaches_the_other_side() {
    share_and_watch(None).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn encrypted_calls_work_with_the_room_key() {
    share_and_watch(Some("room-key-from-server".into())).await
}

/// White on the left for everyone, and mirrored for the person themself.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn camera() {
    let url = "ws://127.0.0.1:7880".to_string();
    let o = Options { devices: false, ..Default::default() };
    let (a, mut ra) = Voice::join(url.clone(), token("camera", "user_111_conn"), None, o.clone());
    let (b, mut rb) = Voice::join(url, token("camera", "01STOATUSER"), None, o);
    until(&mut ra, "a", |e| matches!(e, Event::Connected { .. }).then_some(())).await;
    until(&mut rb, "b", |e| matches!(e, Event::Connected { .. }).then_some(())).await;
    a.camera(Some(rl_voice::PATTERN.into()));
    let me = until(&mut ra, "own picture", |e| match e { Event::Frame(u, Feed::Camera, f) if u.is_empty() => Some(f), _ => None }).await;
    until(&mut rb, "feed", |e| matches!(e, Event::FeedOn(u, Feed::Camera) if u == "111").then_some(())).await;
    b.watch("111", Feed::Camera, true);
    let mut n = 0;
    let f = until(&mut rb, "frames", |e| match e { Event::Frame(_, Feed::Camera, f) => { n += 1; (n > 10).then_some(f) } _ => None }).await;
    let light = |f: &rl_voice::Frame, x: u32| f.rgba[((f.height / 2 * f.width + x) * 4) as usize] > 128;
    assert!(f.height > f.width && me.height > me.width, "should be upright: {}x{}", f.width, f.height);
    assert!(light(&f, f.width / 8) && !light(&f, f.width * 7 / 8), "turned the wrong way");
    assert!(!light(&me, me.width / 8) && light(&me, me.width * 7 / 8), "your own picture should be mirrored");
    a.camera(None);
    until(&mut ra, "off", |e| matches!(e, Event::Filming(false)).then_some(())).await;
    until(&mut rb, "feed off", |e| matches!(e, Event::FeedOff(u, Feed::Camera) if u == "111").then_some(())).await;
    // This machine has no camera, which has to be said rather than shown as a black picture.
    if rl_voice::cameras().is_empty() {
        a.camera(Some(String::new()));
        assert!(until(&mut ra, "why", |e| match e { Event::Problem(m) => Some(m), _ => None }).await.contains("no camera"));
    }
    a.leave();
    b.leave();
}

/// Fluxer's apps read this from the data channel.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn announces_formats() {
    let url = "ws://127.0.0.1:7880";
    let (_, mut events) = livekit::Room::connect(url, &token("formats", "watcher"), Default::default()).await.unwrap();
    let (a, _ra) = Voice::join(url.into(), token("formats", "user_111_conn"), None, Options { devices: false, ..Default::default() });
    let m = timeout(Duration::from_secs(20), async {
        loop {
            if let Some(livekit::RoomEvent::DataReceived { payload, topic: Some(t), .. }) = events.recv().await { if t == "fluxer.rtc.codec-negotiation.v1" { break serde_json::from_slice::<serde_json::Value>(&payload).unwrap() } }
        }
    }).await.unwrap();
    assert_eq!(m["op"], 1);
    assert!(m["d"]["codecs"].as_array().unwrap().iter().any(|c| c["name"] == "VP8" && c["decode"] == true));
    a.leave();
}

/// Stoat checks the size a picture is announced with, and removes the sender if it's over their account's limit.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn announced_sizes_stay_within_the_limit() {
    let url = "ws://127.0.0.1:7880";
    let (_room, mut events) = livekit::Room::connect(url, &token("sizes", "watcher"), Default::default()).await.unwrap();
    for limit in [1280 * 720, 1080 * 720] {
        let (a, _ra) = Voice::join(url.into(), token("sizes", "01STOATUSER"), None, Options { devices: false, share_height: 1440, max_pixels: limit, ..Default::default() });
        a.share(Some(Source { kind: SourceKind::Pattern, id: 0, title: String::new() }));
        a.camera(Some(rl_voice::PATTERN.into()));
        let mut seen = 0;
        timeout(Duration::from_secs(20), async {
            while seen < 2 {
                if let Some(livekit::RoomEvent::TrackPublished { publication, .. }) = events.recv().await {
                    let d = publication.dimension();
                    println!("{:?} {}x{}", publication.source(), d.0, d.1);
                    assert!(d.0 > 0 && d.0 * d.1 <= limit);
                    seen += 1;
                }
            }
        }).await.unwrap();
        a.leave();
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Needs RL_NET, an interface that leads to a LiveKit server at RL_SERVER.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn works_on_a_chosen_interface() {
    let Ok(name) = std::env::var("RL_NET") else { return };
    let ip = std::env::var("RL_SERVER").expect("RL_SERVER");
    rl_net::set_route(rl_net::Route { interface: name, ..Default::default() });
    let o = Options { devices: false, share_height: 720, ..Default::default() };
    let url = format!("ws://{ip}:7880");
    let (a, mut ra) = Voice::join(url.clone(), token("bound", "user_1_c"), None, o.clone());
    let (b, mut rb) = Voice::join(url, token("bound", "user_2_c"), None, o);
    until(&mut ra, "a", |e| matches!(e, Event::Connected { .. }).then_some(())).await;
    until(&mut rb, "b", |e| matches!(e, Event::Connected { .. }).then_some(())).await;
    a.share(Some(Source { kind: SourceKind::Pattern, id: 0, title: String::new() }));
    until(&mut rb, "feed", |e| matches!(e, Event::FeedOn(_, Feed::Screen)).then_some(())).await;
    b.watch("1", Feed::Screen, true);
    let mut n = 0;
    until(&mut rb, "frames", |e| match e { Event::Frame(..) => { n += 1; (n > 10).then_some(()) } _ => None }).await;
    rl_net::set_route(Default::default());
}
