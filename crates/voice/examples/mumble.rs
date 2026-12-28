//! Someone to talk to on a Mumble server, for trying the app: hums on and off, answers what's written, and
//! says how much it hears. `RL_PLUGINS=folder cargo run -p rl-voice --example mumble -- HOST PORT NAME CHANNEL`

use rl_core::{plugin, Client, Event, Net, OutMessage, State};
use std::{sync::{atomic::{AtomicU32, Ordering::Relaxed}, Arc}, time::Duration};
use webrtc_sys::capture_filter::opus::{Decoder, Encoder};

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let code = std::fs::read(std::path::Path::new(&std::env::var("RL_PLUGINS").expect("RL_PLUGINS")).join("mumble.wasm")).unwrap();
    rl_core::use_runtime(tokio::runtime::Handle::current());
    plugin::load(code.into(), true, &std::env::temp_dir().join(format!("rl-hum-{}", std::process::id())), Default::default()).unwrap();
    let mut pin = String::new();
    loop {
        let account = serde_json::json!({"server": a[0], "port": a[1], "nick": a[2], "pin": pin}).to_string();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let c = Client::connect(Net::plugin("mumble"), "", &account, tx).unwrap();
        let mut st = State::default();
        while let Some(e) = rx.recv().await {
            if let Event::Trust { fingerprint, .. } = &e { pin = fingerprint.clone(); break }
            if let Event::Disconnected(m) = &e { println!("{m}") }
            st.apply(e);
            // All channels come in one go.
            if st.online && st.channels.values().any(|c| c.name == a[3]) { break }
        }
        if st.online { stay(c, rx, st, &a[3]).await; return }
    }
}

async fn stay(c: Client, mut rx: tokio::sync::mpsc::UnboundedReceiver<Event>, mut st: State, channel: &str) {
    let ch = st.channels.values().find(|c| c.name == channel).expect("the channel").id.clone();
    let (count, loud) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
    let (n, l, d) = (count.clone(), loud.clone(), std::sync::Mutex::new(Decoder::new().unwrap()));
    c.hear(Some(Box::new(move |_, _, _, p| {
        n.fetch_add(1, Relaxed);
        let mut pcm = [0i16; 5760];
        if let Some(k) = d.lock().unwrap().decode(Some(p), false, &mut pcm) { l.fetch_max(pcm[..k].iter().map(|s| s.unsigned_abs() as u32).max().unwrap_or(0), Relaxed); }
    })));
    c.voice_join(None, &ch, &[], false, false, false).await.unwrap();
    println!("in {channel}");
    let c2 = c.clone();
    tokio::spawn(async move {
        let mut e = Encoder::new(40_000, 10, 5).unwrap();
        let mut t = tokio::time::interval(Duration::from_millis(20));
        for i in 0u32.. {
            t.tick().await;
            let beat = i % 150;
            if beat >= 75 { continue }
            let pcm: Vec<i16> = (0..960).map(|s| (((i as u64 * 960 + s) as f64 * 330.0 * std::f64::consts::TAU / 48_000.0).sin() * 9000.0) as i16).collect();
            let mut out = [0; 1500];
            if let Some(k) = e.encode(&pcm, &mut out) { c2.say(i * 2, beat == 74, &out[..k]) }
        }
    });
    let mut second = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = second.tick() => { let (n, l) = (count.swap(0, Relaxed), loud.swap(0, Relaxed)); if n > 0 { println!("heard {n} loud {l}") } }
            e = rx.recv() => {
                let Some(e) = e else { return };
                let said = if let Event::Message { msg, .. } = &e { Some((msg.channel.clone(), msg.content.clone())) } else { None };
                if let Event::Disconnected(m) = &e { println!("{m}") }
                st.apply(e);
                if let Some((ch, t)) = said { println!("said {t}"); let _ = c.send(&ch, OutMessage { content: format!("You said **{t}**"), nonce: "n".into(), ..Default::default() }).await; }
            }
        }
    }
}
