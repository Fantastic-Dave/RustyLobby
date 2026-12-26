//! What happens to the microphone between echo cancelling and sending: noise cancelling and a level meter.

use rl_denoise::{Denoiser, Strength};
use std::{sync::{atomic::{AtomicBool, AtomicU32, Ordering::Relaxed}, Mutex}, time::{Duration, Instant}};
use webrtc_sys::capture_filter;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Noise {
    Off,
    /// WebRTC's own filter.
    Basic,
    /// RNNoise.
    #[default]
    Light,
    /// DeepFilterNet 3.
    Strong,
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
static TOO_SLOW: AtomicBool = AtomicBool::new(false);

/// More than this much of each 10 ms, on average over three seconds, and the call would start to stutter.
const BUDGET: Duration = Duration::from_micros(4500);
const TRIAL: u32 = 300;

/// Takes effect within a few frames, also during a call.
pub(crate) fn set(n: Noise) {
    let mut f = FILTER.lock().unwrap();
    f.want = n;
    if f.engine.as_ref().is_some_and(|e| e.0 != n) { f.engine = None }
    (f.frames, f.spent) = (0, Duration::ZERO);
    TOO_SLOW.store(false, Relaxed);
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

/// True once, when `Strong` was swapped for `Light` because this device can't keep up.
pub(crate) fn too_slow() -> bool { TOO_SLOW.swap(false, Relaxed) }

unsafe extern "C" fn run(ch: *const *mut f32, n: usize, len: usize, rate: i32) {
    if ch.is_null() || n == 0 || len == 0 || len > 4800 { return }
    // SAFETY: WebRTC owns `n` separate buffers of `len` samples and waits for this to return.
    let first = unsafe { std::slice::from_raw_parts_mut(*ch, len) };
    filter(first, rate as u32);
    for i in 1..n { unsafe { std::ptr::copy_nonoverlapping(*ch, *ch.add(i), len) } }
}

fn filter(x: &mut [f32], rate: u32) {
    // Never waits: a missed frame is better than a stalled microphone.
    if let Ok(mut g) = FILTER.try_lock() {
        let f = &mut *g;
        let s = match f.want { Noise::Light => Some(Strength::Light), Noise::Strong => Some(Strength::Strong), _ => None };
        match (&mut f.engine, s) {
            (Some((_, e)), Some(_)) if e.rate() == rate => {
                let t = Instant::now();
                e.process(x);
                f.spent += t.elapsed();
                f.frames += 1;
                if f.frames == TRIAL {
                    if f.want == Noise::Strong && f.spent > BUDGET * TRIAL {
                        log::warn!("strong noise cancelling takes {:?} of every 10 ms here", f.spent / TRIAL);
                        f.want = Noise::Light;
                        f.engine = None;
                        TOO_SLOW.store(true, Relaxed);
                    }
                    (f.frames, f.spent) = (0, Duration::ZERO);
                }
            }
            (_, Some(s)) if !f.making => {
                f.making = true;
                let want = f.want;
                std::thread::spawn(move || {
                    let e = Denoiser::new(s, rate);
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
        for (n, rate) in [(Noise::Light, 48_000), (Noise::Strong, 48_000), (Noise::Strong, 16_000), (Noise::Off, 48_000)] {
            set(n);
            let mut last = 0.0;
            for _ in 0..400 {
                let mut x = noise(rate as usize / 100);
                filter(&mut x, rate);
                last = rms(&x);
                if FILTER.lock().unwrap().making { std::thread::sleep(Duration::from_millis(5)) }
            }
            let limit = match n { Noise::Strong => 0.0..100.0, Noise::Light => 0.0..700.0, _ => 1000.0..1300.0 };
            assert!(limit.contains(&last), "{n:?} at {rate}: {last}");
            assert!(level() > 0.03);
        }
        stop();
        assert_eq!(level(), 0.0);
    }
}
