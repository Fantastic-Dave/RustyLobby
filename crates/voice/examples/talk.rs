//! Joins a room on `livekit-server --dev` with real sound devices, to try the microphone:
//! `talk room name off|basic|light|strong|...|listen|share seconds`, with a speaker name in TALK_SPEAKER.
use rl_voice::{mic_meter, Event, Feed, Kind, Noise, Options, Source, SourceKind, Voice};
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() {
    env_logger::init();
    let a: Vec<String> = std::env::args().collect();
    let noise = match a[3].as_str() { "off" => Noise::Off, "basic" => Noise::Basic, n => Kind::ALL.iter().find(|k| format!("{k:?}").eq_ignore_ascii_case(n)).map_or_else(Noise::default, |k| Noise::With(*k)) };
    let t = livekit_api::access_token::AccessToken::with_api_key("devkey", "secret").with_identity(&a[2])
        .with_grants(livekit_api::access_token::VideoGrants { room_join: true, room: a[1].clone(), ..Default::default() }).to_jwt().unwrap();
    let (v, mut rx) = Voice::join("ws://127.0.0.1:7880".into(), t, None, Options { mute: a[3] == "listen" || a[3] == "share", speaker: std::env::var("TALK_SPEAKER").unwrap_or_default(), noise, auto_gain: false, ..Default::default() });
    let end = Instant::now() + Duration::from_secs(a[4].parse().unwrap());
    while Instant::now() < end {
        match tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
            Ok(Some(Event::Connected { mic })) => {
                println!("{} connected, microphone {mic:?}", a[2]);
                if a[3] == "share" { v.share(Some(Source { kind: SourceKind::Pattern, id: 0, title: String::new() })) }
            }
            Ok(Some(Event::FeedOn(u, Feed::Screen))) => v.watch(&u, Feed::Screen, true),
            Ok(Some(Event::Frame(..))) => continue,
            Ok(Some(Event::Speaking(s))) => println!("{} hears {s:?}", a[2]),
            Ok(Some(Event::Ended(e))) => return println!("ended {e:?}"),
            Ok(Some(Event::Problem(e))) => println!("problem {e}"),
            Ok(None) => return,
            _ => {}
        }
        println!("{} level {:.2}", a[2], mic_meter());
    }
    v.leave();
}
