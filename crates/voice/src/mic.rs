//! What happens to the microphone between echo cancelling and sending: noise cancelling and a level meter.

use rl_denoise::Denoiser;
pub use rl_denoise::Kind;
use std::{sync::{atomic::{AtomicU32, Ordering::Relaxed}, Mutex}, time::{Duration, Instant}};
use webrtc_sys::capture_filter;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Noise {
    Off,
    /// WebRTC's own filter.
    Basic,
    /// One of ours.
    With(Kind),
}

impl Default for Noise {
    fn default() -> Self { Noise::With(Kind::Light) }
}

impl Noise {
    /// What to try next when a device can't keep up. The small ones are never too much.
    fn easier(self) -> Option<Noise> {
        match self {
            Noise::With(Kind::Maximum | Kind::Strong) => Some(Noise::With(Kind::Balanced)),
            Noise::With(Kind::Balanced) => Some(Noise::With(Kind::Light)),
            _ => None,
        }
    }
    pub(crate) fn heavy(self) -> bool { self.easier().is_some() }
}

struct Filter {
    want: Noise,
    engine: Option<(Noise, Denoiser)>,
    /// Being made on another thread.
    making: bool,
    frames: u32,
    spent: Duration,
}

static FILTER: Mutex<Filter> = Mutex::new(Filter { want: Noise::Off, engine: None, making: false, frames: 0, spent: Duration::ZERO });
/// The loudest sample since it was last read.
static LEVEL: AtomicU32 = AtomicU32::new(0);
/// The same before anything was held back, for showing.
static METER: AtomicU32 = AtomicU32::new(0);
/// With a key for talking: whether it's down. Without one: 0 is down, as nobody has to press anything.
static KEY: AtomicU32 = AtomicU32::new(FREE);
const FREE: u32 = 0;
const DOWN: u32 = 1;
const UP: u32 = 2;
/// How loud it has to be to go out, as the bits of a float from 0 to 1.
static LEAST: AtomicU32 = AtomicU32::new(0);
/// Lets words end, in steps of 10 ms: after the key comes up, and after it got quieter.
const TAIL: u32 = 15;
const PAUSE: u32 = 35;
struct Door { left: u32, gain: f32 }
static DOOR: Mutex<Door> = Mutex::new(Door { left: 0, gain: 0.0 });

/// What goes out. `key`: only while [`press`] says so. `least`: only what's at least this loud, from 0 to 1.
/// Counts for every call from now on, and right away in one that's going on.
pub fn door(key: bool, least: f32) {
    LEAST.store(if key { 0.0 } else { least.clamp(0.0, 1.0) }.to_bits(), Relaxed);
    if !key { KEY.store(FREE, Relaxed) } else if KEY.load(Relaxed) == FREE { KEY.store(UP, Relaxed) }
}
/// The key for talking went down or came up.
pub fn press(down: bool) { if KEY.load(Relaxed) != FREE { KEY.store(if down { DOWN } else { UP }, Relaxed) } }

/// Holds the sound back, with a short fade so that it doesn't click.
fn guard(x: &mut [f32], peak: f32) {
    let (key, least) = (KEY.load(Relaxed), f32::from_bits(LEAST.load(Relaxed)));
    // Only the sound thread is ever in here. If that were to change, silence is the safe answer.
    let Ok(mut d) = DOOR.try_lock() else { return x.fill(0.0) };
    let wanted = match key { FREE => least <= 0.0 || peak >= least, k => k == DOWN };
    if wanted { d.left = if key == FREE { PAUSE } else { TAIL } } else { d.left = d.left.saturating_sub(1) }
    let to = if d.left > 0 { 1.0 } else { 0.0 };
    if d.gain == to { if to == 0.0 { x.fill(0.0) } return }
    let (from, n) = (d.gain, x.len() as f32);
    for (i, v) in x.iter_mut().enumerate() { *v *= from + (to - from) * (i as f32 + 1.0) / n }
    d.gain = to;
}

/// What a filter was swapped for, because this device can't keep up with it.
static SWAPPED: Mutex<Option<Noise>> = Mutex::new(None);
/// The microphone before any filter, while the filters are being compared.
static TAKE: Mutex<Option<Take>> = Mutex::new(None);

#[derive(Default)]
pub(crate) struct Take {
    pub rate: u32,
    pub sound: Vec<f32>,
}

/// Starts keeping the sound, in memory only.
pub(crate) fn keep() { *TAKE.lock().unwrap() = Some(Take::default()) }
pub(crate) fn kept() -> Option<Take> { TAKE.lock().unwrap().take() }

/// More than this much of each 10 ms, on average over three seconds, and the call would start to stutter.
const BUDGET: Duration = Duration::from_micros(4500);
const TRIAL: u32 = 300;

/// Takes effect within a few frames, also during a call.
pub(crate) fn set(n: Noise) {
    let mut f = FILTER.lock().unwrap();
    f.want = n;
    if f.engine.as_ref().is_some_and(|e| e.0 != n) { f.engine = None }
    (f.frames, f.spent) = (0, Duration::ZERO);
    *SWAPPED.lock().unwrap() = None;
    capture_filter::set(Some(run));
}

/// Frees the network's memory between calls.
pub(crate) fn stop() {
    capture_filter::set(None);
    let mut f = FILTER.lock().unwrap();
    f.want = Noise::Off;
    f.engine = None;
    LEVEL.store(0, Relaxed);
    METER.store(0, Relaxed);
    press(false);
    *DOOR.lock().unwrap() = Door { left: 0, gain: 0.0 };
}

/// From 0 to 1, since the last time this was called.
pub fn level() -> f32 { f32::from_bits(LEVEL.swap(0, Relaxed)) }

/// The same as it comes in, also while it isn't loud enough to go out.
pub fn meter() -> f32 { f32::from_bits(METER.swap(0, Relaxed)) }

/// Once, when a filter was swapped for an easier one.
pub(crate) fn swapped() -> Option<Noise> { SWAPPED.lock().unwrap().take() }

unsafe extern "C" fn run(ch: *const *mut f32, n: usize, len: usize, rate: i32) {
    if ch.is_null() || n == 0 || len == 0 || len > 4800 { return }
    // SAFETY: WebRTC owns `n` separate buffers of `len` samples and waits for this to return.
    let first = unsafe { std::slice::from_raw_parts_mut(*ch, len) };
    filter(first, rate as u32);
    for i in 1..n { unsafe { std::ptr::copy_nonoverlapping(*ch, *ch.add(i), len) } }
}

fn filter(x: &mut [f32], rate: u32) {
    if let Ok(mut t) = TAKE.try_lock() {
        if let Some(t) = &mut *t {
            // The device changed halfway.
            if t.rate != rate { t.rate = rate; t.sound.clear() }
            // Ten seconds, in case nobody comes to collect it.
            if t.sound.len() < rate as usize * 10 { t.sound.extend_from_slice(x) }
        }
    }
    // Never waits: a missed frame is better than a stalled microphone.
    if let Ok(mut g) = FILTER.try_lock() {
        let f = &mut *g;
        let kind = match f.want { Noise::With(k) => Some(k), _ => None };
        match (&mut f.engine, kind) {
            (Some((_, e)), Some(_)) if e.rate() == rate => {
                let t = Instant::now();
                e.process(x);
                f.spent += t.elapsed();
                f.frames += 1;
                if f.frames == TRIAL {
                    if let Some(next) = f.want.easier().filter(|_| f.spent > BUDGET * TRIAL) {
                        log::warn!("{:?} takes {:?} of every 10 ms here", f.want, f.spent / TRIAL);
                        f.want = next;
                        f.engine = None;
                        if let Ok(mut s) = SWAPPED.try_lock() { *s = Some(next) }
                    }
                    (f.frames, f.spent) = (0, Duration::ZERO);
                }
            }
            (_, Some(k)) if !f.making => {
                f.making = true;
                let want = f.want;
                std::thread::spawn(move || {
                    let e = Denoiser::new(k, rate);
                    let mut f = FILTER.lock().unwrap();
                    f.making = false;
                    match e {
                        Some(e) if f.want == want => f.engine = Some((want, e)),
                        Some(_) => {}
                        None => { log::warn!("no noise cancelling at {rate} Hz"); f.want = Noise::Off }
                    }
                });
            }
            _ => {}
        }
    }
    let peak = (x.iter().fold(0f32, |m, v| m.max(v.abs())) / 32768.0).min(1.0);
    METER.fetch_max(peak.to_bits(), Relaxed);
    guard(x, peak);
    let peak = x.iter().fold(0f32, |m, v| m.max(v.abs())) / 32768.0;
    // Bits of positive floats sort like the floats themselves.
    LEVEL.fetch_max(peak.min(1.0).to_bits(), Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both tests use the one microphone there is.
    static ONE: Mutex<()> = Mutex::new(());

    #[test]
    fn nothing_goes_out_unasked() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        stop();
        let run = |level: f32, n: u32| { let mut out = vec![]; for _ in 0..n { let mut x: Vec<f32> = (0..480).map(|i| if i % 48 < 24 { level } else { -level }).collect(); filter(&mut x, 48_000); out.push(x.iter().fold(0f32, |m, v| m.max(v.abs()))) } out };
        set(Noise::Off);
        door(false, 0.0);
        assert_eq!(run(300.0, 3)[2], 300.0);
        // A key: nothing, then all of it, then a little more so the word can end.
        door(true, 0.0);
        run(9000.0, 50);
        assert!(run(9000.0, 50).iter().all(|v| *v == 0.0));
        assert!(level() > 0.2 && meter() > 0.2);
        run(9000.0, 5);
        assert_eq!(level(), 0.0);
        press(true);
        let x = run(9000.0, 3);
        assert!(x[1] == 9000.0 && x[2] == 9000.0);
        press(false);
        let x = run(9000.0, 40);
        let n = x.iter().filter(|v| **v > 0.0).count() as u32;
        assert!((TAIL - 1..=TAIL + 1).contains(&n), "{n}");
        // Loud enough, or not.
        door(false, 0.1);
        run(9000.0, 2);
        assert!(run(2000.0, 60)[59] == 0.0 && run(9000.0, 2)[1] == 9000.0);
        assert!(run(2000.0, 20).iter().all(|v| *v == 2000.0), "a word's quiet end was cut off");
        door(false, 0.0);
        stop();
    }

    #[test]
    fn switches_and_meters() {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        door(false, 0.0);
        let mut seed = 7u32;
        let mut noise = move |n: usize| -> Vec<f32> { (0..n).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 16) as f32 / 65_536.0 * 4000.0 - 2000.0 }).collect() };
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let with = Noise::With;
        for (n, rate) in Kind::ALL.iter().map(|k| (with(*k), 48_000)).chain([(with(Kind::Strong), 16_000), (with(Kind::Balanced), 32_000), (Noise::Off, 48_000)]) {
            set(n);
            let mut last = 0.0;
            for _ in 0..400 {
                let mut x = noise(rate as usize / 100);
                filter(&mut x, rate);
                last = rms(&x);
                if FILTER.lock().unwrap().making { std::thread::sleep(Duration::from_millis(5)) }
            }
            let limit = match n { Noise::With(Kind::Maximum | Kind::Strong | Kind::Balanced | Kind::Gate) => 0.0..100.0, Noise::With(_) => 0.0..700.0, _ => 1000.0..1300.0 };
            assert!(limit.contains(&last), "{n:?} at {rate}: {last}");
            assert!(level() > 0.03);
        }
        stop();
        assert_eq!(level(), 0.0);
    }
}
