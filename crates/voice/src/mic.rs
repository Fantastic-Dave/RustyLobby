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
}

/// From 0 to 1, since the last time this was called.
pub fn level() -> f32 { f32::from_bits(LEVEL.swap(0, Relaxed)) }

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
    let peak = x.iter().fold(0f32, |m, v| m.max(v.abs())) / 32768.0;
    // Bits of positive floats sort like the floats themselves.
    LEVEL.fetch_max(peak.min(1.0).to_bits(), Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_and_meters() {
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
