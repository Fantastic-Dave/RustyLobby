//! Voice for networks a plugin speaks to. The plugin only moves packets; the microphone, the noise
//! filter, Opus, evening out the network's delays and playing it all happen here.

use crate::{media, mic, Cmd, Event, Noise, Options};
use std::{collections::{BTreeMap, HashMap, HashSet, VecDeque}, sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc, Mutex}, time::{Duration, Instant}};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use webrtc_sys::capture_filter::{self as lib, opus::{length, Decoder, Encoder}};

/// Samples in 10 ms, which is also what packets count in.
const TEN: usize = 480;
/// As many as can be told apart anyway.
const PEOPLE: usize = 64;

/// Something said, in either direction.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Packet {
    /// Who, by the network's number for them. 0 for ourselves.
    pub who: u32,
    /// Where it starts, in steps of 10 ms.
    pub at: u32,
    /// They stopped talking after this.
    pub last: bool,
    pub opus: Vec<u8>,
}

pub type Send = Box<dyn Fn(Packet) + std::marker::Send + Sync>;

/// How a call reaches the others.
pub struct Line {
    /// What to do with our own voice.
    pub send: Send,
    pub ear: Ear,
    /// The most the network takes, in bits a second.
    pub bitrate: u32,
}

/// Takes what the others say, from any thread.
#[derive(Clone, Default)]
pub struct Ear(Arc<Mutex<Hearing>>);

#[derive(Default)]
struct Hearing { deaf: bool, levels: crate::Levels, silenced: HashSet<u32>, people: HashMap<u32, Person> }

impl Ear {
    pub fn hear(&self, p: Packet) {
        let mut h = self.0.lock().unwrap();
        if h.deaf || h.silenced.contains(&p.who) || (h.people.len() >= PEOPLE && !h.people.contains_key(&p.who)) { return }
        h.people.entry(p.who).or_default().take(p, Instant::now());
    }
    fn mix(&self, out: &mut [i16]) {
        let mut sum = [0i32; TEN];
        let mut any = false;
        let mut g = self.0.lock().unwrap();
        let h = &mut *g;
        for (who, p) in &mut h.people {
            let Some(x) = p.next() else { continue };
            any = true;
            // Most people are left as they are, and then nothing has to be looked up or worked out.
            let v = if h.levels.each.is_empty() { h.levels.all } else { h.levels.of(&who.to_string(), false) };
            if v == 1.0 { for (s, x) in sum.iter_mut().zip(x) { *s += x as i32 } } else { for (s, x) in sum.iter_mut().zip(x) { *s += (x as f32 * v) as i32 } }
        }
        // Someone who left mustn't keep a decoder.
        h.people.retain(|_, p| p.heard.elapsed() < Duration::from_secs(60));
        drop(g);
        if any { for (o, s) in out.iter_mut().zip(sum) { *o = soft(s) } }
    }
    fn talking(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.0.lock().unwrap().people.iter().filter(|(_, p)| p.playing.is_some()).map(|(k, _)| *k).collect();
        v.sort_unstable();
        v
    }
}

/// Several loud people at once bend instead of crackling.
fn soft(s: i32) -> i16 {
    const KNEE: i32 = 26_000;
    if s.abs() <= KNEE { return s as i16 }
    let (over, room) = ((s.abs() - KNEE) as f32, (32_767 - KNEE) as f32);
    let y = KNEE as f32 + room * (over / (over + room));
    (y as i32 * s.signum()).clamp(-32_767, 32_767) as i16
}

/// One person's sound on its way to the speakers.
struct Person {
    packets: BTreeMap<u32, (Vec<u8>, usize)>,
    decoder: Option<Decoder>,
    ready: VecDeque<i16>,
    /// The next 10 ms to decode, while they talk.
    playing: Option<u32>,
    /// When the first packet of what they're saying now came.
    began: Instant,
    heard: Instant,
    /// The step after their last packet, once that's known.
    end: Option<u32>,
    /// Steps of 10 ms in the latest packet.
    step: u32,
    missing: u32,
    /// How late packets come compared with the quickest one, in ms. Falls slowly.
    late: f32,
    quickest: Option<(Instant, u32)>,
}

impl Default for Person {
    fn default() -> Self {
        let now = Instant::now();
        Person { packets: BTreeMap::new(), decoder: None, ready: VecDeque::new(), playing: None, began: now, heard: now, end: None, step: 2, missing: 0, late: 0.0, quickest: None }
    }
}

impl Person {
    /// Kept back so that an uneven network can't be heard, in steps of 10 ms.
    fn delay(&self) -> u32 { (2 + (self.late / 10.0).ceil() as u32).clamp(3, 25) }

    fn take(&mut self, p: Packet, now: Instant) {
        self.heard = now;
        let len = length(&p.opus);
        if p.last { self.end = Some(p.at.wrapping_add(len.map_or(0, |l| (l / TEN) as u32))) }
        let Some(len) = len.filter(|l| *l >= TEN && p.at < u32::MAX - 1000) else { return };
        // Counting started again, as it does when someone reconnects.
        if let Some(n) = self.playing { if n.abs_diff(p.at) > 500 { self.quiet() } }
        if self.playing.is_none() && self.packets.is_empty() {
            self.began = now;
            self.quickest = None;
            if !p.last { self.end = None }
        }
        match self.quickest {
            Some((t, at)) => {
                let gone = now.duration_since(t).as_secs_f32() * 1000.0;
                let late = gone - (p.at as f32 - at as f32) * 10.0;
                if late < 0.0 { self.quickest = Some((now, p.at)) }
                self.late = (self.late * 0.998).max(late.min(300.0));
            }
            None => self.quickest = Some((now, p.at)),
        }
        // Too late to be of use.
        if self.playing.is_some_and(|n| p.at < n) { return }
        if self.packets.len() < 200 { self.packets.insert(p.at, (p.opus, len)); }
    }

    fn quiet(&mut self) {
        self.packets.clear();
        self.ready.clear();
        self.playing = None;
        self.missing = 0;
        self.end = None;
    }

    /// The next 10 ms, or nothing while they're silent.
    fn next(&mut self) -> Option<[i16; TEN]> {
        if self.playing.is_none() {
            let (&from, _) = self.packets.first_key_value()?;
            let (&to, _) = self.packets.last_key_value()?;
            let wait = self.delay();
            if self.end.is_none() && to - from < wait && self.began.elapsed() < Duration::from_millis(wait as u64 * 10) { return None }
            self.playing = Some(from);
            self.missing = 0;
        }
        while self.ready.len() < TEN {
            if !self.decode() { if self.ready.is_empty() { self.quiet(); return None } self.ready.resize(TEN, 0) }
        }
        let mut out = [0; TEN];
        for (o, s) in out.iter_mut().zip(self.ready.drain(..TEN)) { *o = s }
        Some(out)
    }

    fn decode(&mut self) -> bool {
        let Some(at) = self.playing else { return false };
        if self.end.is_some_and(|e| at >= e) && self.packets.is_empty() { return false }
        if self.decoder.is_none() { self.decoder = Decoder::new() }
        let Some(d) = &mut self.decoder else { return false };
        // Packets that overlap don't come from an honest client.
        while self.packets.first_key_value().is_some_and(|(k, _)| *k < at) { self.packets.pop_first(); }
        // Too much waiting, after the network caught up: skip a little until it's back to normal.
        let held = self.packets.last_key_value().map_or(0, |(k, _)| k.saturating_sub(at));
        let mut buf = [0i16; 5760];
        if let Some((p, len)) = self.packets.remove(&at) {
            self.step = (len / TEN) as u32;
            self.missing = 0;
            self.playing = Some(at.wrapping_add(self.step));
            match d.decode(Some(&p), false, &mut buf) {
                Some(n) if held > (2 + (self.late / 10.0).ceil() as u32).clamp(3, 25) + 15 => {
                    let quiet = buf[..n].iter().all(|s| s.unsigned_abs() < 600);
                    if !quiet && held < 60 { self.ready.extend(&buf[..n]) }
                }
                Some(n) => self.ready.extend(&buf[..n]),
                None => self.ready.extend(std::iter::repeat_n(0, len)),
            }
            return true;
        }
        let more = self.packets.first_key_value().map(|(k, v)| (*k, v.0.clone()));
        // Nobody says they stopped when their connection drops.
        if more.is_none() && self.missing >= 10 { return false }
        let gap = more.as_ref().map_or(self.step, |m| (m.0 - at).min(self.step)).max(1);
        let n = gap as usize * TEN;
        let copy = more.filter(|m| m.0 == at + gap).map(|m| m.1);
        let r = d.decode(copy.as_deref(), copy.is_some(), &mut buf[..n]).unwrap_or(0);
        self.ready.extend(&buf[..r]);
        self.ready.extend(std::iter::repeat_n(0, n - r));
        self.missing += gap;
        self.playing = Some(at.wrapping_add(gap));
        true
    }
}

/// Our own side: decides when we're talking, and encodes that.
struct Mouth {
    send: Send,
    encoder: Encoder,
    open: Arc<AtomicBool>,
    talking: Arc<AtomicBool>,
    /// What was said just before it counted as talking, so words keep their start.
    before: VecDeque<i16>,
    sound: Vec<i16>,
    at: u32,
    floor: f32,
    /// Steps left before a pause counts as the end.
    hold: u32,
}

const BEFORE: usize = TEN * 4;
const HOLD: u32 = 35;

impl Mouth {
    fn new(send: Send, bitrate: u32, open: Arc<AtomicBool>, talking: Arc<AtomicBool>) -> Option<Mouth> {
        let encoder = Encoder::new(bitrate.clamp(8_000, 96_000) as i32, 10, if cfg!(target_os = "android") { 5 } else { 9 })?;
        Some(Mouth { send, encoder, open, talking, before: VecDeque::new(), sound: vec![], at: 0, floor: 0.0, hold: 0 })
    }

    fn say(&mut self, x: &[i16]) {
        let peak = x.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0) as f32 / 32_768.0;
        // The quietest it gets, creeping up so a fan that starts doesn't keep the line open. Not far, or music would close it.
        self.floor = if peak < self.floor { peak } else { (self.floor + (peak - self.floor) * 0.002).min(0.03) };
        let open = self.open.load(Relaxed);
        if open && peak > (self.floor * 2.5).max(0.006) { self.hold = HOLD }
        let was = self.talking.load(Relaxed);
        if !open { self.hold = 0; self.before.clear() }
        if self.hold == 0 {
            if was { self.finish() }
            if open { self.before.extend(x); let extra = self.before.len().saturating_sub(BEFORE); self.before.drain(..extra); }
            // The count goes on through a pause, so the others can tell how long it was.
            self.at = self.at.wrapping_add(1);
            return;
        }
        self.hold -= 1;
        if !was { self.talking.store(true, Relaxed); self.sound.clear(); self.sound.extend(self.before.drain(..)); }
        self.sound.extend(x);
        while self.sound.len() >= TEN * 2 { self.packet(false) }
    }

    fn packet(&mut self, last: bool) {
        self.sound.resize(self.sound.len().max(TEN * 2), 0);
        let mut out = [0; 1500];
        let n = self.encoder.encode(&self.sound[..TEN * 2], &mut out);
        self.sound.drain(..TEN * 2);
        if let Some(n) = n { (self.send)(Packet { who: 0, at: self.at, last, opus: out[..n].to_vec() }) }
        self.at = self.at.wrapping_add(2);
    }

    fn finish(&mut self) { self.talking.store(false, Relaxed); self.packet(true); self.sound.clear() }
}

/// The library calls back without saying for whom, and only one call runs at a time.
static NOW: Mutex<Option<Now>> = Mutex::new(None);
struct Now { mouth: Option<Mouth>, ear: Ear }

unsafe extern "C" fn from_mic(x: *const i16, n: usize) {
    if x.is_null() || n != TEN { return }
    // SAFETY: the library gives `n` samples and waits for this to return.
    let x = unsafe { std::slice::from_raw_parts(x, n) };
    // Encoding must not hold up the speakers, so the mouth is taken out while it works.
    let Some(mut m) = NOW.lock().unwrap().as_mut().and_then(|n| n.mouth.take()) else { return };
    m.say(x);
    if let Some(n) = NOW.lock().unwrap().as_mut() { n.mouth = Some(m) }
}

unsafe extern "C" fn to_speakers(x: *mut i16, n: usize) {
    if x.is_null() || n != TEN { return }
    let Some(ear) = NOW.lock().unwrap().as_ref().map(|n| n.ear.clone()) else { return };
    // SAFETY: as above, and it's zeroed.
    ear.mix(unsafe { std::slice::from_raw_parts_mut(x, n) });
}

/// Lets go of the devices however the call ends.
struct Running;
impl Drop for Running { fn drop(&mut self) { lib::sound_stop(); *NOW.lock().unwrap() = None; mic::stop() } }

pub(crate) async fn run(line: Line, opts: Options, mut cmds: UnboundedReceiver<Cmd>, tx: UnboundedSender<Event>) -> Result<(), String> {
    let audio = media::open_audio(&opts)?;
    let (mut mute, mut deaf, mut noise) = (opts.mute, opts.deaf, opts.noise);
    let (open, talking) = (Arc::new(AtomicBool::new(!mute && !deaf)), Arc::new(AtomicBool::new(false)));
    let ear = line.ear.clone();
    ear.0.lock().unwrap().deaf = deaf;
    let mouth = Mouth::new(line.send, line.bitrate, open.clone(), talking.clone()).ok_or("Couldn't start the voice encoder")?;
    *NOW.lock().unwrap() = Some(Now { mouth: Some(mouth), ear: ear.clone() });
    let running = Running;
    let mut mic_ok = Ok(());
    if audio.is_some() {
        // Opening devices can take a while, and other calls' work goes on meanwhile.
        let o = (opts.echo_cancellation, opts.auto_gain, noise == Noise::Basic);
        let (hear, speak) = tokio::task::spawn_blocking(move || lib::sound_start(o.0, o.1, o.2, from_mic, to_speakers)).await.map_err(|e| e.to_string())?;
        if !hear && !speak { return Err("Neither the speakers nor the microphone could be opened".into()) }
        if !speak { mic_ok = Err("the microphone couldn't be opened".into()) }
        if !hear { let _ = tx.send(Event::Problem("You can talk, but the speakers couldn't be opened".into())); }
    }
    let _ = tx.send(Event::Connected { mic: mic_ok });
    let mut said: Vec<String> = vec![];
    let mut tick = tokio::time::interval(Duration::from_millis(120));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            c = cmds.recv() => match c {
                None | Some(Cmd::Leave) => break,
                Some(Cmd::Mute(on)) => { mute = on; open.store(!mute && !deaf, Relaxed) }
                Some(Cmd::Deaf(on)) => {
                    deaf = on;
                    open.store(!mute && !deaf, Relaxed);
                    let mut h = ear.0.lock().unwrap();
                    h.deaf = on;
                    if on { h.people.clear() }
                }
                Some(Cmd::Silence(u, on)) => if let Ok(n) = u.parse::<u32>() {
                    let mut h = ear.0.lock().unwrap();
                    if on { h.silenced.insert(n); h.people.remove(&n); } else { h.silenced.remove(&n); }
                },
                Some(Cmd::Volume(u, _, v)) => ear.0.lock().unwrap().levels.set(u, false, v),
                Some(Cmd::Loud(v)) => ear.0.lock().unwrap().levels.all = v,
                Some(Cmd::Noise(n)) => { mic::set(n); noise = n; lib::sound_options(opts.echo_cancellation, opts.auto_gain, n == Noise::Basic) }
                Some(Cmd::Camera(Some(_))) => { let _ = tx.send(Event::Filming(false)); let _ = tx.send(Event::Problem("This network only has voice".into())); }
                Some(Cmd::Share(Some(_))) => { let _ = tx.send(Event::Sharing(false)); let _ = tx.send(Event::Problem("This network only has voice".into())); }
                _ => {}
            },
            _ = tick.tick() => {
                let mut now: Vec<String> = ear.talking().iter().map(u32::to_string).collect();
                if talking.load(Relaxed) { now.push(String::new()) }
                if now != said { said = now.clone(); let _ = tx.send(Event::Speaking(now)); }
                if noise.heavy() { if let Some(n) = mic::swapped() { noise = n; let _ = tx.send(Event::Eased(n)); } }
            }
        }
    }
    drop(running);
    drop(audio);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, from: usize) -> Vec<i16> { (0..n).map(|i| (((from + i) as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 9000.0) as i16).collect() }
    fn loud(x: &[i16]) -> f32 { (x.iter().map(|s| (*s as f32).powi(2)).sum::<f32>() / x.len() as f32).sqrt() }

    fn talk(ms: usize) -> Vec<Packet> {
        let got = Arc::new(Mutex::new(vec![]));
        let g = got.clone();
        let mut m = Mouth::new(Box::new(move |p| g.lock().unwrap().push(p)), 40_000, Arc::new(AtomicBool::new(true)), Default::default()).unwrap();
        for i in 0..20 { m.say(&[(i % 3) as i16; TEN]) }
        for i in 0..ms / 10 { m.say(&tone(TEN, i * TEN)) }
        for _ in 0..60 { m.say(&[0; TEN]) }
        let r = got.lock().unwrap().clone();
        r
    }

    #[test]
    fn talks_only_when_there_is_something_to_say() {
        let p = talk(600);
        // 600 ms, the pause that still counts, and what came just before.
        let steps = p.len() * 2;
        assert!((95..=102).contains(&steps), "{steps}");
        assert!(p.windows(2).all(|w| w[1].at == w[0].at + 2));
        assert_eq!(p.iter().filter(|p| p.last).count(), 1);
        assert!(p.last().unwrap().last);
        assert!(p.iter().all(|p| p.opus.len() < 400 && length(&p.opus) == Some(960)));
    }

    #[test]
    fn says_nothing_while_muted() {
        let n = Arc::new(Mutex::new(vec![]));
        let (g, open) = (n.clone(), Arc::new(AtomicBool::new(true)));
        let mut m = Mouth::new(Box::new(move |p| g.lock().unwrap().push(p)), 40_000, open.clone(), Default::default()).unwrap();
        for i in 0..20 { m.say(&tone(TEN, i * TEN)) }
        open.store(false, Relaxed);
        m.say(&tone(TEN, 0));
        // The one thing that still goes is word that we stopped.
        let sent = n.lock().unwrap().len();
        assert!(n.lock().unwrap().last().unwrap().last);
        for i in 0..50 { m.say(&tone(TEN, i * TEN)) }
        assert_eq!(n.lock().unwrap().len(), sent);
    }

    #[test]
    fn plays_what_was_said_also_out_of_order_and_with_losses() {
        for (lose, swap) in [(0, false), (7, false), (0, true)] {
            let ear = Ear::default();
            let mut p = talk(1000);
            if swap { for i in (4..p.len() - 3).step_by(6) { p.swap(i, i + 1) } }
            let mut all = vec![];
            let mut play = |n: usize| for _ in 0..n { let mut x = [0; TEN]; ear.mix(&mut x); all.extend(x) };
            for (i, mut x) in p.into_iter().enumerate() {
                if lose == 0 || i % lose != 3 { x.who = 5; ear.hear(x) }
                // The first few come together, as the waiting goes by the clock.
                if i > 4 { play(2) }
            }
            play(60);
            let busy = all.chunks(TEN).filter(|c| loud(c) > 3000.0).count();
            assert!((92..=106).contains(&busy), "{lose} {swap}: {busy}");
            // Nothing is left, and nobody counts as talking.
            assert!(ear.talking().is_empty());
        }
    }

    #[test]
    fn everyone_as_loud_as_wanted() {
        let play = |each: f32, all: f32| {
            let ear = Ear::default();
            { let mut h = ear.0.lock().unwrap(); h.levels.set("1".into(), false, each); h.levels.all = all; }
            for x in talk(400) { ear.hear(Packet { who: 1, ..x }) }
            (0..30).map(|_| { let mut x = [0; TEN]; ear.mix(&mut x); loud(&x) }).fold(0.0, f32::max)
        };
        let usual = play(1.0, 1.0);
        for (each, all, want) in [(0.5, 1.0, 0.5), (1.0, 2.0, 2.0), (2.0, 0.25, 0.5), (0.0, 1.0, 0.0)] { let got = play(each, all) / usual; assert!((got - want).abs() < 0.03, "{each} {all}: {got}") }
    }

    #[test]
    fn someone_cut_off_goes_quiet() {
        let ear = Ear::default();
        for x in talk(400).into_iter().take(10) { ear.hear(Packet { who: 1, ..x }) }
        let mut busy = 0;
        for _ in 0..100 { let mut x = [0; TEN]; ear.mix(&mut x); if !ear.talking().is_empty() { busy += 1 } }
        assert!((20..=36).contains(&busy), "{busy}");
    }

    #[test]
    fn rubbish_does_no_harm() {
        let ear = Ear::default();
        let mut seed = 5u32;
        let mut r = move || { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); seed >> 8 };
        for i in 0..20_000u32 {
            let n = r() % 90;
            ear.hear(Packet { who: r() % 200, at: if r() % 3 == 0 { r().wrapping_mul(4096) } else { i }, last: r() % 9 == 0, opus: (0..n).map(|_| r() as u8).collect() });
            if i % 4 == 0 { let mut x = [0; TEN]; ear.mix(&mut x) }
        }
        ear.hear(Packet { who: 1, at: u32::MAX, last: true, opus: vec![] });
        ear.hear(Packet { who: 1, at: u32::MAX, last: false, opus: talk(100)[0].opus.clone() });
        for _ in 0..500 { let mut x = [0; TEN]; ear.mix(&mut x) }
        assert!(ear.0.lock().unwrap().people.len() <= PEOPLE);
    }

    #[test]
    fn loud_crowds_stay_in_range() {
        assert_eq!(soft(20_000), 20_000);
        assert!(soft(400_000) > 32_000 && soft(-400_000) < -32_000);
        assert!((0..200_000).step_by(100).all(|s| soft(s) <= soft(s + 100)));
    }
}
