//! DTLN: one small network cleans the spectrum, a second one the sound itself.
//!
//! By Nils L. Westhausen (https://github.com/breizhn/DTLN, MIT). It only hears up to 8 kHz. What's above
//! that is turned up and down along with the top of what it does hear, so voices don't sound like a phone.

use crate::{net::*, rate::Resampler};
use realfft::{num_complex::Complex32 as C, ComplexToReal, RealFftPlanner, RealToComplex};
use std::{collections::VecDeque, sync::Arc};

const BLOCK: usize = 512;
const HOP: usize = 128;
const BINS: usize = BLOCK / 2 + 1;
const UNITS: usize = 128;
const CODE: usize = 256;
/// 10 ms doesn't divide into hops, so this much is held back to never run dry.
const SPARE: usize = 96;
/// Going down to 16 kHz and back takes this many samples at 48 kHz.
const ROUND_TRIP: usize = 95;
/// The bins from 3 to 7.5 kHz.
const TOP: std::ops::Range<usize> = 96..240;

struct Lstm {
    w: Vec<f32>,
    r: Vec<f32>,
    b: Vec<f32>,
    h: [f32; UNITS],
    c: [f32; UNITS],
}

impl Lstm {
    fn new(w: &mut Weights, inputs: usize) -> Self {
        Lstm { w: w.take(inputs * UNITS * 4), r: w.take(UNITS * UNITS * 4), b: w.take(UNITS * 4), h: [0.0; UNITS], c: [0.0; UNITS] }
    }
    fn run(&mut self, x: &[f32]) {
        let mut a = [0f32; UNITS * 4];
        a.copy_from_slice(&self.b);
        mul(&self.w, x, &mut a);
        mul(&self.r, &self.h, &mut a);
        for i in 0..UNITS {
            self.c[i] = sigmoid(a[UNITS + i]) * self.c[i] + sigmoid(a[i]) * a[UNITS * 2 + i].tanh();
            self.h[i] = sigmoid(a[UNITS * 3 + i]) * self.c[i].tanh();
        }
    }
}

struct Nets {
    a: [Lstm; 2],
    mask: Vec<f32>,
    mask_bias: Vec<f32>,
    code: Vec<f32>,
    scale: Vec<f32>,
    shift: Vec<f32>,
    b: [Lstm; 2],
    keep: Vec<f32>,
    keep_bias: Vec<f32>,
    decode: Vec<f32>,
}

impl Nets {
    fn new() -> Self {
        let mut w = Weights(include_bytes!("../model/dtln.bin"));
        let w = &mut w;
        let n = Nets {
            a: [Lstm::new(w, BINS), Lstm::new(w, UNITS)], mask: w.take(UNITS * BINS), mask_bias: w.take(BINS),
            code: w.take(BLOCK * CODE), scale: w.take(CODE), shift: w.take(CODE),
            b: [Lstm::new(w, CODE), Lstm::new(w, UNITS)], keep: w.take(UNITS * CODE), keep_bias: w.take(CODE), decode: w.take(CODE * BLOCK),
        };
        assert!(w.0.is_empty());
        n
    }

    /// How much of each frequency to keep.
    fn first(&mut self, loud: &[f32; BINS]) -> [f32; BINS] {
        self.a[0].run(loud);
        let h = self.a[0].h;
        self.a[1].run(&h);
        let mut m = [0f32; BINS];
        m.copy_from_slice(&self.mask_bias);
        mul(&self.mask, &self.a[1].h, &mut m);
        m.map(sigmoid)
    }

    fn second(&mut self, x: &[f32; BLOCK]) -> [f32; BLOCK] {
        let mut code = [0f32; CODE];
        mul(&self.code, x, &mut code);
        let mean = code.iter().sum::<f32>() / CODE as f32;
        let dev = (code.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / CODE as f32 + 1e-7).sqrt();
        let even: [f32; CODE] = std::array::from_fn(|i| (code[i] - mean) / dev * self.scale[i] + self.shift[i]);
        self.b[0].run(&even);
        let h = self.b[0].h;
        self.b[1].run(&h);
        let mut m = [0f32; CODE];
        m.copy_from_slice(&self.keep_bias);
        mul(&self.keep, &self.b[1].h, &mut m);
        for (c, m) in code.iter_mut().zip(m) { *c *= sigmoid(m) }
        let mut out = [0f32; BLOCK];
        mul(&self.decode, &code, &mut out);
        out
    }
}

pub struct Dual {
    nets: Nets,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    scratch: Vec<C>,
    down: Resampler,
    up: Resampler,
    /// Undoes only the trip down and back, to find what was lost on it.
    up_dry: Resampler,
    low: Vec<f32>,
    wide: Vec<f32>,
    block: [f32; BLOCK],
    filled: usize,
    sum: [f32; BLOCK],
    /// Cleaned samples at 16 kHz, and how much to keep of the high part next to each.
    ready: VecDeque<(f32, f32)>,
    /// The last masks' averages over `TOP`. Every sample out went through four blocks.
    tops: [f32; BLOCK / HOP],
    gain: f32,
    dry: VecDeque<f32>,
    high: VecDeque<f32>,
}

impl Dual {
    pub fn new() -> Self {
        let mut plan = RealFftPlanner::new();
        let (forward, inverse) = (plan.plan_fft_forward(BLOCK), plan.plan_fft_inverse(BLOCK));
        let scratch = forward.get_scratch_len().max(inverse.get_scratch_len());
        Dual {
            nets: Nets::new(), forward, inverse, scratch: vec![C::default(); scratch],
            down: Resampler::new(1, 3), up: Resampler::new(3, 1), up_dry: Resampler::new(3, 1), low: vec![], wide: vec![],
            block: [0.0; BLOCK], filled: 0, sum: [0.0; BLOCK],
            ready: std::iter::repeat_n((0.0, 0.0), SPARE).collect(),
            tops: [0.0; BLOCK / HOP], gain: 0.0,
            dry: std::iter::repeat_n(0.0, ROUND_TRIP).collect(),
            high: std::iter::repeat_n(0.0, (BLOCK - HOP + SPARE) * 3).collect(),
        }
    }

    fn hop(&mut self) {
        let mut x = self.block;
        let mut s = [C::default(); BINS];
        let _ = self.forward.process_with_scratch(&mut x, &mut s, &mut self.scratch);
        let mask = self.nets.first(&std::array::from_fn(|i| s[i].norm()));
        for (c, m) in s.iter_mut().zip(mask) { *c *= m / BLOCK as f32 }
        // These two have no imaginary part in a real signal.
        s[0].im = 0.0;
        s[BINS - 1].im = 0.0;
        let _ = self.inverse.process_with_scratch(&mut s, &mut x, &mut self.scratch);
        for (a, b) in self.sum.iter_mut().zip(self.nets.second(&x)) { *a += b }
        self.tops.rotate_left(1);
        self.tops[BLOCK / HOP - 1] = mask[TOP].iter().sum::<f32>() / TOP.len() as f32;
        let to = self.tops.iter().sum::<f32>() / self.tops.len() as f32;
        for i in 0..HOP { self.ready.push_back((self.sum[i], self.gain + (to - self.gain) * i as f32 / HOP as f32)) }
        self.gain = to;
        self.sum.copy_within(HOP.., 0);
        self.sum[BLOCK - HOP..].fill(0.0);
        self.block.copy_within(HOP.., 0);
    }

    pub fn run(&mut self, x: &mut [f32]) {
        x.iter_mut().for_each(|v| *v /= 32768.0);
        self.down.run(x, &mut self.low);
        self.up_dry.run(&self.low, &mut self.wide);
        self.dry.extend(&*x);
        for w in &self.wide { let d = self.dry.pop_front().unwrap_or(0.0); self.high.push_back(d - w) }
        for i in 0..self.low.len() {
            self.block[BLOCK - HOP + self.filled] = self.low[i];
            self.filled += 1;
            if self.filled == HOP { self.filled = 0; self.hop() }
        }
        let mut keep = [0f32; crate::FRAME / 3];
        for (l, k) in self.low.iter_mut().zip(&mut keep) { (*l, *k) = self.ready.pop_front().unwrap_or_default() }
        self.up.run(&self.low, &mut self.wide);
        for (i, (x, w)) in x.iter_mut().zip(&self.wide).enumerate() { *x = (w + self.high.pop_front().unwrap_or(0.0) * keep[i / 3]) * 32768.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The values are from the original networks, run by ONNX Runtime on the same input.
    #[test]
    fn matches_the_original() {
        let mut n = Nets::new();
        let (mut m, mut y) = ([0f32; BINS], [0f32; BLOCK]);
        for t in 0..5 {
            m = n.first(&std::array::from_fn(|i| ((t * 7 + i) as f32 * 0.37).sin().abs() * 3.0));
            y = n.second(&std::array::from_fn(|i| ((t * 5 + i) as f32 * 0.21).cos() * 0.3));
        }
        for (a, b) in [m[0], m[40], m[130], m[256], y[0], y[100], y[300], y[511]].into_iter().zip([0.8076, 0.0055, 0.0077, 0.0142, -0.0047, 0.0382, -0.0345, -0.0158]) { assert!((a - b).abs() < 0.003, "{a} {b}") }
    }
}
