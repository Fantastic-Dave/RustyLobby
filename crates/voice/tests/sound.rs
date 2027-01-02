//! Direct calls with real sound devices. Run them with `tests/sound.sh`, which sets up virtual ones.

use rl_voice::{Direct, Event, Feed, Noise, Options, Source, SourceKind, Voice};
use std::{collections::HashMap, time::Duration};
use tokio::{sync::mpsc::UnboundedReceiver, time::{sleep, Instant}};

/// Something for the microphone to hear, until dropped. It claims to come from this app, so that sharing the
/// screen's sound leaves it out: then it can only get there through the microphone.
struct Tone(std::process::Child);
impl Tone {
    fn start() -> Tone {
        use std::{io::Write, process::{Command, Stdio}};
        let me = format!("--property=application.process.id={}", std::process::id());
        let mut p = Command::new("pacat").args(["--device=mic", "--format=s16le", "--rate=48000", "--channels=1", &me]).stdin(Stdio::piped()).spawn().expect("pacat");
        let mut to = p.stdin.take().unwrap();
        std::thread::spawn(move || {
            let second: Vec<u8> = (0..48_000).flat_map(|i| (((i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 12_000.0) as i16).to_le_bytes()).collect();
            while to.write_all(&second).is_ok() {}
        });
        Tone(p)
    }
}
impl Drop for Tone { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }

type Side = (Voice, UnboundedReceiver<Event>);

fn join(me: &str) -> Side {
    Voice::direct(Direct { connection: me.into(), stun: vec![] }, Options { noise: Noise::Off, echo_cancellation: false, auto_gain: false, ..Default::default() })
}

/// Carries messages both ways for a while. Returns who each side last heard.
async fn talk(s: &mut [Side; 2], time: Duration) -> HashMap<usize, Vec<String>> {
    let end = Instant::now() + time;
    let mut heard = HashMap::new();
    while Instant::now() < end {
        for i in 0..2 {
            while let Ok(e) = s[i].1.try_recv() {
                match e {
                    Event::Signal { data, .. } => s[1 - i].0.signal(format!("c{i}"), format!("u{i}"), data),
                    Event::Ended(Some(e)) | Event::Problem(e) => panic!("{e}"),
                    Event::Speaking(who) => { heard.insert(i, who); }
                    _ => {}
                }
            }
        }
        sleep(Duration::from_millis(10)).await;
    }
    heard
}

/// WebRTC remembers what kind of sound a slot first held. Mixing kinds once left whoever answered without a
/// microphone, and sent the microphone along with the screen's sound.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn both_sides_are_heard_until_they_mute() {
    let _tone = Tone::start();
    let mut s = [join("c0"), join("c1")];
    s[0].0.roster(vec![("c1".into(), "u1".into())]);
    s[1].0.roster(vec![("c0".into(), "u0".into())]);
    let heard = talk(&mut s, Duration::from_secs(6)).await;
    assert!(heard[&0].contains(&"u1".into()), "the one who called hears nothing: {heard:?}");
    assert!(heard[&1].contains(&"u0".into()), "the one who answered hears nothing: {heard:?}");
    s.iter().for_each(|x| x.0.mute(true));
    let heard = talk(&mut s, Duration::from_secs(4)).await;
    assert!(heard.values().all(|v| v.is_empty()), "still heard after muting: {heard:?}");
}

/// How loud the speakers are. They play into a virtual device that can be listened to.
fn speakers(ms: u64) -> f32 {
    use std::{io::Read, process::{Command, Stdio}};
    let mut p = Command::new("parec").args(["--device=out.monitor", "--format=s16le", "--channels=1", "--rate=48000", "--latency-msec=20"]).stdout(Stdio::piped()).spawn().expect("parec");
    let mut b = vec![0u8; 96 * ms as usize];
    p.stdout.take().unwrap().read_exact(&mut b).unwrap();
    let _ = p.kill();
    let _ = p.wait();
    let x: Vec<f32> = b.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32).collect();
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

/// `who` shares and the other one watches.
async fn muted_while_sharing(mut s: [Side; 2], who: usize) {
    s.iter().for_each(|x| x.0.mute(true));
    talk(&mut s, Duration::from_secs(3)).await;
    // Off and on again: every change of what's in a slot matters.
    for on in [true, false, true] {
        s[who].0.share(on.then(|| Source { kind: SourceKind::Pattern, id: 0, title: String::new() }));
        talk(&mut s, Duration::from_secs(2)).await;
        if on { s[1 - who].0.watch(&format!("u{who}"), Feed::Screen, true) }
        talk(&mut s, Duration::from_secs(2)).await;
        let l = tokio::task::spawn_blocking(|| speakers(1500));
        talk(&mut s, Duration::from_secs(2)).await;
        let l = l.await.unwrap();
        assert!(l < 30.0, "the microphone can be heard: {l}");
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_muted_microphone_stays_out_of_the_screens_sound() {
    let _tone = Tone::start();
    for who in [0, 1] {
        let s = [join("c0"), join("c1")];
        s[0].0.roster(vec![("c1".into(), "u1".into())]);
        s[1].0.roster(vec![("c0".into(), "u0".into())]);
        muted_while_sharing(s, who).await
    }
}

/// The same through `livekit-server --dev`.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn a_muted_microphone_stays_out_of_the_screens_sound_on_a_server() {
    let _tone = Tone::start();
    let token = |who: &str| livekit_api::access_token::AccessToken::with_api_key("devkey", "secret").with_identity(who)
        .with_grants(livekit_api::access_token::VideoGrants { room_join: true, room: "sound".into(), ..Default::default() }).to_jwt().unwrap();
    let go = |who: &str| Voice::join("ws://127.0.0.1:7880".into(), token(who), None, Options { noise: Noise::Off, echo_cancellation: false, auto_gain: false, ..Default::default() });
    muted_while_sharing([go("u0"), go("u1")], 0).await
}

/// Records, plays through two filters and stops. The microphone is only open while recording.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn comparing_filters() {
    let _tone = Tone::start();
    use rl_voice::{Check, CheckEvent, Kind};
    let open = || String::from_utf8(std::process::Command::new("pactl").args(["list", "short", "source-outputs"]).output().unwrap().stdout).unwrap().lines().count();
    let (c, mut rx) = Check::new(Options { auto_gain: false, ..Default::default() });
    c.record();
    let mut seen = vec![];
    let mut during = 0;
    tokio::time::timeout(Duration::from_secs(40), async {
        while let Some(e) = rx.recv().await {
            match e {
                CheckEvent::Recording(_, 3) => during = open(),
                CheckEvent::Recording(..) => {}
                CheckEvent::Recorded(loud) => { assert!(loud); sleep(Duration::from_millis(500)).await; assert_eq!(open(), 0, "the microphone is still open"); c.play(Noise::Off) }
                CheckEvent::Playing(n, _) => {
                    // The tone is all there with no filter. The gate mutes it, since nobody speaks.
                    let l = tokio::task::spawn_blocking(|| { std::thread::sleep(Duration::from_secs(1)); speakers(1000) }).await.unwrap();
                    seen.push((n, l));
                    if seen.len() == 1 { c.play(Noise::With(Kind::Gate)) } else { c.stop(); break }
                }
                CheckEvent::Stopped => {}
                CheckEvent::Failed(e) => panic!("{e}"),
            }
        }
    }).await.expect("in time");
    assert_eq!(during, 1);
    assert!(seen[0].1 > 1000.0 && seen[1].1 < 100.0, "{seen:?}");
}

/// Buttons pressed while connecting used to be forgotten, and the app showed someone as muted who could be heard.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn muting_while_connecting() {
    let _tone = Tone::start();
    for (n, mute) in [false, true, true, true].into_iter().enumerate() {
        let token = |who: &str| livekit_api::access_token::AccessToken::with_api_key("devkey", "secret").with_identity(who)
            .with_grants(livekit_api::access_token::VideoGrants { room_join: true, room: format!("connecting{n}"), ..Default::default() }).to_jwt().unwrap();
        let go = |who: &str| Voice::join("ws://127.0.0.1:7880".into(), token(who), None, Options { noise: Noise::Off, echo_cancellation: false, auto_gain: false, ..Default::default() });
        let mut s = [go("u0"), go("u1")];
        // Long enough for the task to start, and too short to be connected.
        sleep(Duration::from_millis(3)).await;
        if mute { s.iter().for_each(|x| x.0.mute(true)) }
        talk(&mut s, Duration::from_secs(3)).await;
        let l = tokio::task::spawn_blocking(|| speakers(1000)).await.unwrap();
        assert_eq!(l > 1000.0, !mute, "muted: {mute}, heard {l}");
        s.iter().for_each(|x| x.0.leave());
        talk(&mut s, Duration::from_millis(500)).await;
    }
}

/// A network whose plugin carries the sound: the microphone comes out as packets, and packets come out of
/// the speakers, with no call of WebRTC's own. After it, a normal call still has its devices.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn packets_go_out_and_come_back() {
    use rl_voice::{Ear, Line, Packet};
    use std::sync::{atomic::{AtomicU32, Ordering::Relaxed}, Arc};
    let tone = Tone::start();
    let (ear, count) = (Ear::default(), Arc::new(AtomicU32::new(0)));
    let (e, c) = (ear.clone(), count.clone());
    let line = Line { send: Box::new(move |p| { c.fetch_add(1, Relaxed); e.hear(Packet { who: 7, ..p }) }), ear, bitrate: 40_000 };
    let (v, mut rx) = Voice::packets(line, Options { noise: Noise::Off, echo_cancellation: false, auto_gain: false, ..Default::default() });
    let said = |rx: &mut UnboundedReceiver<Event>| {
        let mut last = None;
        while let Ok(e) = rx.try_recv() {
            match e {
                Event::Connected { mic } => mic.unwrap(),
                Event::Speaking(w) => last = Some(w),
                Event::Ended(Some(e)) | Event::Problem(e) => panic!("{e}"),
                _ => {}
            }
        }
        last
    };
    sleep(Duration::from_secs(3)).await;
    assert_eq!(said(&mut rx), Some(vec!["7".into(), String::new()]));
    let n = count.swap(0, Relaxed);
    sleep(Duration::from_secs(2)).await;
    let (first, n) = (n, count.swap(0, Relaxed));
    assert!(first > 0 && (90..110).contains(&n), "{n} packets in two seconds");
    let l = speakers(1000);
    assert!(l > 4000.0, "the speakers are at {l}");
    v.deaf(true);
    sleep(Duration::from_millis(800)).await;
    assert_eq!(said(&mut rx), Some(vec![]));
    count.store(0, Relaxed);
    assert!(speakers(500) < 50.0);
    assert_eq!(count.load(Relaxed), 0, "still sending while deafened");
    v.deaf(false);
    sleep(Duration::from_millis(800)).await;
    assert_eq!(said(&mut rx), Some(vec!["7".into(), String::new()]));
    v.leave();
    sleep(Duration::from_millis(800)).await;
    drop(tone);

    let _tone = Tone::start();
    let mut s = [join("c0"), join("c1")];
    s[0].0.roster(vec![("c1".into(), "u1".into())]);
    s[1].0.roster(vec![("c0".into(), "u0".into())]);
    let heard = talk(&mut s, Duration::from_secs(6)).await;
    assert!(heard[&0].contains(&"u1".into()) && heard[&1].contains(&"u0".into()), "a normal call afterwards has no sound: {heard:?}");
}

/// The other person's voice is as loud as chosen, in a direct call and through a server. Before they're switched
/// on again, too, and for everyone together.
async fn volumes(mut s: [Side; 2], who: &str) {
    talk(&mut s, Duration::from_secs(5)).await;
    // One of them is enough to hear.
    s[1].0.mute(true);
    s[0].0.loud(0.0);
    let mut at = vec![];
    for (each, all) in [(1.0, 1.0), (0.25, 1.0), (2.0, 1.0), (2.0, 0.25), (0.0, 1.0), (1.0, 1.0)] {
        s[1].0.volume(who, false, each);
        s[1].0.loud(all);
        talk(&mut s, Duration::from_millis(1200)).await;
        let l = tokio::task::spawn_blocking(|| speakers(600));
        talk(&mut s, Duration::from_millis(900)).await;
        at.push(l.await.unwrap());
    }
    let r: Vec<f32> = at.iter().map(|l| l / at[0]).collect();
    println!("{at:?}");
    assert!(at[0] > 1000.0 && (0.2..0.3).contains(&r[1]) && (1.6..2.2).contains(&r[2]) && (0.4..0.6).contains(&r[3]) && r[4] < 0.02 && (0.9..1.1).contains(&r[5]), "{at:?}");
    // Kept while they're muted for us.
    s[1].0.volume(who, false, 0.25);
    s[1].0.silence(who, true);
    talk(&mut s, Duration::from_millis(600)).await;
    s[1].0.silence(who, false);
    talk(&mut s, Duration::from_millis(900)).await;
    let l = tokio::task::spawn_blocking(|| speakers(600));
    talk(&mut s, Duration::from_millis(900)).await;
    let l = l.await.unwrap() / at[0];
    assert!((0.2..0.3).contains(&l), "{l}");
    s.iter().for_each(|x| x.0.leave());
    talk(&mut s, Duration::from_millis(500)).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn each_person_as_loud_as_chosen() {
    let _tone = Tone::start();
    let s = [join("c0"), join("c1")];
    s[0].0.roster(vec![("c1".into(), "u1".into())]);
    s[1].0.roster(vec![("c0".into(), "u0".into())]);
    volumes(s, "u0").await;
    let token = |who: &str| livekit_api::access_token::AccessToken::with_api_key("devkey", "secret").with_identity(who)
        .with_grants(livekit_api::access_token::VideoGrants { room_join: true, room: "volumes".into(), ..Default::default() }).to_jwt().unwrap();
    let go = |who: &str| Voice::join("ws://127.0.0.1:7880".into(), token(who), None, Options { noise: Noise::Off, echo_cancellation: false, auto_gain: false, ..Default::default() });
    volumes([go("u0"), go("u1")], "u0").await;
}

/// Nothing is heard until the key is down, and nothing that isn't loud enough.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn only_what_was_meant_is_heard() {
    let _tone = Tone::start();
    rl_voice::door(true, 0.0);
    let mut s = [join("c0"), join("c1")];
    s[0].0.roster(vec![("c1".into(), "u1".into())]);
    s[1].0.roster(vec![("c0".into(), "u0".into())]);
    talk(&mut s, Duration::from_secs(5)).await;
    let hear = async |s: &mut [Side; 2]| {
        talk(s, Duration::from_millis(900)).await;
        let l = tokio::task::spawn_blocking(|| speakers(600));
        talk(s, Duration::from_millis(900)).await;
        l.await.unwrap()
    };
    let mut seen = vec![hear(&mut s).await];
    for down in [true, false, true] { rl_voice::press(down); seen.push(hear(&mut s).await) }
    // The tone peaks at a third of what's possible.
    for least in [0.1, 0.9, 0.0] { rl_voice::door(false, least); seen.push(hear(&mut s).await) }
    println!("{seen:?}");
    assert!([0, 2, 5].iter().all(|i| seen[*i] < 30.0) && [1, 3, 4, 6].iter().all(|i| seen[*i] > 1000.0), "{seen:?}");
}
