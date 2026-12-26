//! Noise removal without a network: learns what the steady background sounds like and subtracts it.
//! It can't tell voices from other sounds, so anything that comes and goes is kept, music included.

use realfft::{num_complex::Complex32 as C, ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::Arc;

const HOP: usize = crate::FRAME;
const FFT: usize = HOP * 2;
const BINS: usize = FFT / 2 + 1;
/// The background is the quietest each frequency has been over the last `SPANS` times `SPAN` frames: 1.6 s.
const SPAN: u32 = 20;
const SPANS: usize = 8;
/// The quietest moment is below the average, by about this much.
const BIAS: f32 = 2.2;
/// Never removes more than 18 dB. Going further makes what's left warble.
const FLOOR: f32 = 0.126;

pub struct Classic {
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<C>,
    window: Vec<f32>,
    last_in: [f32; HOP],
    last_out: [f32; HOP],
    smooth: [f32; BINS],
    lows: Vec<[f32; BINS]>,
    /// Speech over noise in the last frame, after cleaning.
    before: [f32; BINS],
    frames: u32,
}

impl Classic {
    pub fn new() -> Self {
        let mut plan = RealFftPlanner::new();
        let (forward, inverse) = (plan.plan_fft_forward(FFT), plan.plan_fft_inverse(FFT));
        let scratch = forward.get_scratch_len().max(inverse.get_scratch_len());
        Classic {
            forward, inverse, scratch: vec![C::default(); scratch],
            window: (0..FFT).map(|i| (std::f32::consts::PI * (i as f32 + 0.5) / FFT as f32).sin()).collect(),
            last_in: [0.0; HOP], last_out: [0.0; HOP], smooth: [0.0; BINS], lows: vec![[f32::MAX; BINS]; SPANS], before: [1.0; BINS], frames: 0,
        }
    }

    pub fn run(&mut self, x: &mut [f32]) {
        let mut buf = [0f32; FFT];
        buf[..HOP].copy_from_slice(&self.last_in);
        buf[HOP..].copy_from_slice(x);
        self.last_in.copy_from_slice(x);
        buf.iter_mut().zip(&self.window).for_each(|(b, w)| *b *= w);
        let mut s = [C::default(); BINS];
        let _ = self.forward.process_with_scratch(&mut buf, &mut s, &mut self.scratch);

        if self.frames.is_multiple_of(SPAN) { self.lows.rotate_left(1); self.lows[SPANS - 1] = [f32::MAX; BINS]; }
        // The first frame is half silence, and would pass for the background.
        let first = self.frames < 2;
        self.frames = self.frames.wrapping_add(1);
        let mut gain = [0f32; BINS];
        for i in 0..BINS {
            let p = s[i].norm_sqr() + 1.0;
            self.smooth[i] = if first { p } else { self.smooth[i] * 0.8 + p * 0.2 };
            if !first { self.lows[SPANS - 1][i] = self.lows[SPANS - 1][i].min(self.smooth[i]) }
            let noise = self.lows.iter().map(|l| l[i]).fold(f32::MAX, f32::min).min(self.smooth[i]) * BIAS;
            let over = (p / noise - 1.0).max(0.0);
            // Leaning on the last frame keeps single spikes of noise from ringing.
            let speech = 0.96 * self.before[i] + 0.04 * over;
            let g = speech / (1.0 + speech);
            self.before[i] = g * g * p / noise;
            gain[i] = g.max(FLOOR);
        }
        for i in 0..BINS {
            let near = &gain[i.saturating_sub(1)..(i + 2).min(BINS)];
            s[i] *= near.iter().sum::<f32>() / near.len() as f32 / FFT as f32;
        }
        s[0].im = 0.0;
        s[BINS - 1].im = 0.0;
        let _ = self.inverse.process_with_scratch(&mut s, &mut buf, &mut self.scratch);
        buf.iter_mut().zip(&self.window).for_each(|(b, w)| *b *= w);
        for i in 0..HOP { x[i] = buf[i] + self.last_out[i] }
        self.last_out.copy_from_slice(&buf[HOP..]);
    }
}
