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
