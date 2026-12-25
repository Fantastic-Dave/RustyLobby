//! A second person for trying calls by hand: `peer ROOM IDENTITY share|watch USER`, against `livekit-server --dev`.
use livekit_api::access_token::{AccessToken, VideoGrants};
use rl_voice::{Event, Feed, Options, Source, SourceKind, Voice};

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().collect();
    let t = AccessToken::with_api_key("devkey", "secret").with_identity(&a[2]).with_grants(VideoGrants { room_join: true, room: a[1].clone(), ..Default::default() }).to_jwt().unwrap();
    let (v, mut rx) = Voice::join("ws://127.0.0.1:7880".into(), t, None, Options { devices: false, share_height: 720, ..Default::default() });
    let mut n = 0u32;
    while let Some(e) = rx.recv().await {
        match e {
            Event::Connected { .. } if a[3] == "share" => v.share(Some(Source { kind: SourceKind::Pattern, id: 0, title: String::new() })),
            Event::FeedOn(u, Feed::Screen) => { println!("screen from {u}"); v.watch(&u, Feed::Screen, true) }
            Event::FeedOff(u, _) => println!("ended {u}"),
            Event::Frame(u, _, f) => { n += 1; if n % 30 == 1 { let avg = f.rgba.iter().map(|b| *b as u64).sum::<u64>() / f.rgba.len() as u64; println!("frame {n} from {u}: {}x{} average {avg}", f.width, f.height) } }
            Event::Ended(e) => { println!("over: {e:?}"); return }
            _ => {}
        }
    }
}
