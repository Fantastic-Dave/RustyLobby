//! Records and plays back through every filter, with real sound devices: what the settings page does.
use rl_voice::{Check, CheckEvent, Kind, Noise, Options};

#[tokio::main]
async fn main() {
    env_logger::init();
    let (c, mut rx) = Check::new(Options { auto_gain: false, ..Default::default() });
    let mut todo: Vec<Noise> = Kind::ALL.into_iter().map(Noise::With).chain([Noise::Basic, Noise::Off]).collect();
    c.record();
    while let Some(e) = rx.recv().await {
        match e {
            CheckEvent::Recording(l, n) => println!("{n} {l:.2}"),
            CheckEvent::Recorded(_) | CheckEvent::Stopped => { println!("{e:?}"); match todo.pop() { Some(n) => c.play(n), None => break } }
            e => println!("{e:?}"),
        }
    }
}
