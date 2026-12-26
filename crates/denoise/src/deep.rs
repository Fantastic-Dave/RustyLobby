//! DeepFilterNet 3 for one channel at 48 kHz, a frame at a time.
//!
//! The network is by Hendrik Schröter (https://github.com/Rikorose/DeepFilterNet, MIT or Apache-2.0),
//! and the signal code around it follows his libDF. Sizes are fixed by the published weights.

use crate::net::*;
use realfft::{num_complex::Complex32 as C, ComplexToReal, RealFftPlanner, RealToComplex};
use std::{collections::VecDeque, sync::Arc};

const HOP: usize = crate::FRAME;
const FFT: usize = 960;
const BINS: usize = FFT / 2 + 1;
const ERB: usize = 32;
/// The lowest bins, where voices are, get the finer second stage.
const FINE: usize = 96;
const ORDER: usize = 5;
const LOOKAHEAD: usize = 2;
const EMB: usize = 512;
/// Forgetting factor of the running averages, for one second.
const ALPHA: f32 = 0.99;

/// Below this estimated speech-to-noise ratio in dB there's no voice, and the frame is silenced. Any other
/// frame goes through both stages: skipping them on clean ones was tried and cost 13 dB on the next noisy one.
const ONLY_NOISE: f32 = -10.0;

type Spectrum = [C; BINS];

/// Describes the sound: what kind of noise, and where the voice is.
struct Encoder {
    erb_in: Vec<f32>,
    erb_bias: Vec<f32>,
    e1: Conv,
    e2: Conv,
    e3: Conv,
    fine_in: Vec<f32>,
    fine_mix: Vec<f32>,
    fine_bias: Vec<f32>,
    c1: Conv,
    fine_emb: Grouped,
    gru_in: Grouped,
    gru: Gru,
    gru_out: Grouped,
    snr: Vec<f32>,
    /// The last three frames of both inputs, oldest first, with a zero either side.
    erb: [[f32; ERB + 2]; 3],
    fine: [[[f32; FINE + 2]; 2]; 3],
}

/// The encoder's output for one frame.
struct Code {
    e0: [f32; ERB * CH],
    e1: [f32; ERB / 2 * CH],
    e2: [f32; ERB / 4 * CH],
    e3: [f32; ERB / 4 * CH],
    c0: [f32; FINE * CH],
    emb: [f32; EMB],
    snr: f32,
}

impl Encoder {
    fn new(w: &mut Weights) -> Self {
        Encoder {
            erb_in: w.take(9 * CH), erb_bias: w.take(CH),
            e1: Conv::new(w, Step::Halve), e2: Conv::new(w, Step::Halve), e3: Conv::new(w, Step::Same),
            fine_in: w.take(9 * CH), fine_mix: w.take(CH * CH), fine_bias: w.take(CH),
            c1: Conv::new(w, Step::Halve),
            fine_emb: Grouped::new(w, 32, 96, 16), gru_in: Grouped::new(w, 16, 32, 16), gru: Gru::new(w), gru_out: Grouped::new(w, 16, 16, 32),
            snr: w.take(EMB + 1),
            erb: [[0.0; ERB + 2]; 3], fine: [[[0.0; FINE + 2]; 2]; 3],
        }
    }

    fn run(&mut self, erb: &[f32; ERB], fine: &[[f32; FINE]; 2], o: &mut Code) {
        self.erb.rotate_left(1);
        self.erb[2][1..=ERB].copy_from_slice(erb);
        self.fine.rotate_left(1);
        for (h, f) in self.fine[2].iter_mut().zip(fine) { h[1..=FINE].copy_from_slice(f) }

        let mut near = [0f32; 9];
        for (f, y) in o.e0.chunks_exact_mut(CH).enumerate() {
            for t in 0..3 { near[t * 3..][..3].copy_from_slice(&self.erb[t][f..f + 3]) }
            y.copy_from_slice(&self.erb_bias);
            mul(&self.erb_in, &near, y);
            relu(y);
        }
        self.e1.run(&o.e0, &mut o.e1);
        self.e2.run(&o.e1, &mut o.e2);
        self.e3.run(&o.e2, &mut o.e3);

        for (f, y) in o.c0.chunks_exact_mut(CH).enumerate() {
            let mut t = [0f32; CH];
            for part in 0..2 {
                for k in 0..3 { near[k * 3..][..3].copy_from_slice(&self.fine[k][part][f..f + 3]) }
                mul(&self.fine_in[part * 9 * CH / 2..][..9 * CH / 2], &near, &mut t[part * CH / 2..][..CH / 2]);
            }
            y.copy_from_slice(&self.fine_bias);
            mul(&self.fine_mix, &t, y);
            relu(y);
        }
        let mut c1 = [0f32; FINE / 2 * CH];
        self.c1.run(&o.c0, &mut c1);
        self.fine_emb.run(&c1, &mut o.emb);
        relu(&mut o.emb);
        for (a, b) in o.emb.iter_mut().zip(&o.e3) { *a += b }
        let mut x = [0f32; HIDDEN];
        self.gru_in.run(&o.emb, &mut x);
        relu(&mut x);
        self.gru.run(&x);
        self.gru_out.run(&self.gru.h, &mut o.emb);
        relu(&mut o.emb);
        // The network's own range: 50 dB, from -15.
        o.snr = sigmoid(dot(&self.snr[..EMB], &o.emb) + self.snr[EMB]) * 50.0 - 15.0;
    }
}

/// First stage: how much of each band to keep.
struct Gains {
    gru_in: Grouped,
    gru: [Gru; 2],
    gru_out: Grouped,
    s3: Skip,
    u3: Conv,
    s2: Skip,
    u2: Conv,
    s1: Skip,
    u1: Conv,
    s0: Skip,
    out: Vec<f32>,
}

impl Gains {
    fn new(w: &mut Weights) -> Self {
        Gains {
            gru_in: Grouped::new(w, 16, 32, 16), gru: [Gru::new(w), Gru::new(w)], gru_out: Grouped::new(w, 16, 16, 32),
            s3: Skip::new(w), u3: Conv::new(w, Step::Same), s2: Skip::new(w), u2: Conv::new(w, Step::Double), s1: Skip::new(w), u1: Conv::new(w, Step::Double),
            s0: Skip::new(w), out: w.take(3 * CH + 1),
        }
    }

    fn run(&mut self, c: &Code) -> [f32; ERB] {
        let mut x = [0f32; HIDDEN];
        self.gru_in.run(&c.emb, &mut x);
        relu(&mut x);
        self.gru[0].run(&x);
        let h = self.gru[0].h;
        self.gru[1].run(&h);
        let (mut a, mut b) = ([0f32; ERB / 4 * CH], [0f32; ERB / 4 * CH]);
        self.gru_out.run(&self.gru[1].h, &mut a);
        relu(&mut a);
        self.s3.add(&c.e3, &mut a);
        self.u3.run(&a, &mut b);
        self.s2.add(&c.e2, &mut b);
        let mut y = [0f32; ERB / 2 * CH];
        self.u2.run(&b, &mut y);
        self.s1.add(&c.e1, &mut y);
        let mut z = [0f32; (ERB + 2) * CH];
        self.u1.run(&y, &mut z[CH..][..ERB * CH]);
        self.s0.add(&c.e0, &mut z[CH..][..ERB * CH]);
        std::array::from_fn(|f| sigmoid(dot(&self.out[..3 * CH], &z[f * CH..][..3 * CH]) + self.out[3 * CH]))
    }
}

/// Second stage: a small filter over the last frames for each low bin, which puts back the voice's detail.
struct Fine {
    gru_in: Grouped,
    gru: [Gru; 2],
    skip: Grouped,
    path: Vec<f32>,
    path_mix: Vec<f32>,
    path_bias: Vec<f32>,
    out: Grouped,
    past: VecDeque<Box<[f32; FINE * CH]>>,
}

impl Fine {
    fn new(w: &mut Weights) -> Self {
        Fine {
            gru_in: Grouped::new(w, 8, 64, 32), gru: [Gru::new(w), Gru::new(w)], skip: Grouped::new(w, 16, 32, 16),
            path: w.take(ORDER * 2 * 5 * CH / 2), path_mix: w.take(ORDER * 2 * ORDER * 2), path_bias: w.take(ORDER * 2),
            out: Grouped::new(w, 16, 16, 60),
            past: (0..5).map(|_| Box::new([0.0; FINE * CH])).collect(),
        }
    }

    fn remember(&mut self, c0: &[f32; FINE * CH]) {
        let mut b = self.past.pop_front().unwrap();
        b.copy_from_slice(c0);
        self.past.push_back(b);
    }

    fn run(&mut self, emb: &[f32; EMB]) -> [[C; ORDER]; FINE] {
        let mut x = [0f32; HIDDEN];
        self.gru_in.run(emb, &mut x);
        relu(&mut x);
        self.gru[0].run(&x);
        let h = self.gru[0].h;
        self.gru[1].run(&h);
        self.skip.run(emb, &mut x);
        for (x, h) in x.iter_mut().zip(&self.gru[1].h) { *x += h }
        let mut o = [0f32; FINE * ORDER * 2];
        self.out.run(&x, &mut o);
        std::array::from_fn(|f| {
            let (mut p, mut q) = ([0f32; ORDER * 2], [0f32; ORDER * 2]);
            for (o, p) in p.iter_mut().enumerate() {
                let half = o / ORDER * CH / 2;
                for (t, c) in self.past.iter().enumerate() { *p += dot(&self.path[(o * 5 + t) * CH / 2..][..CH / 2], &c[f * CH + half..][..CH / 2]) }
            }
            q.copy_from_slice(&self.path_bias);
            mul(&self.path_mix, &p, &mut q);
            std::array::from_fn(|t| {
                let k = |i: usize| o[f * ORDER * 2 + t * 2 + i].tanh() + q[t * 2 + i].max(0.0);
                C::new(k(0), k(1))
            })
        })
    }
}

pub struct Deep {
    enc: Encoder,
    gains: Gains,
    second: Fine,
    code: Box<Code>,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    fft_scratch: Vec<C>,
    window: Vec<f32>,
    bands: [usize; ERB],
    last_in: [f32; HOP],
    last_out: [f32; HOP],
    mean: [f32; ERB],
    unit: [f32; FINE],
    /// The last spectra, oldest first.
    noisy: VecDeque<Box<Spectrum>>,
    quiet: u32,
}

impl Deep {
    pub fn new() -> Self {
        let mut w = Weights(include_bytes!("../model/dfn3.bin"));
        let (enc, gains, second) = (Encoder::new(&mut w), Gains::new(&mut w), Fine::new(&mut w));
        assert!(w.0.is_empty());
        let mut plan = RealFftPlanner::new();
        let (forward, inverse) = (plan.plan_fft_forward(FFT), plan.plan_fft_inverse(FFT));
        let scratch = forward.get_scratch_len().max(inverse.get_scratch_len());
        let half_pi = std::f64::consts::FRAC_PI_2;
        let ramp = |i: usize, n: usize, a: f32, b: f32| a + i as f32 * (b - a) / (n - 1) as f32;
        let blank = || Box::new([C::default(); BINS]);
        Deep {
            enc, gains, second, forward, inverse,
            code: Box::new(Code { e0: [0.0; ERB * CH], e1: [0.0; ERB / 2 * CH], e2: [0.0; ERB / 4 * CH], e3: [0.0; ERB / 4 * CH], c0: [0.0; FINE * CH], emb: [0.0; EMB], snr: 0.0 }),
            fft_scratch: vec![C::default(); scratch],
            // Vorbis window.
            window: (0..FFT).map(|i| { let s = (half_pi * (i as f64 + 0.5) / HOP as f64).sin(); (half_pi * s * s).sin() as f32 }).collect(),
            bands: bands(),
            last_in: [0.0; HOP],
            last_out: [0.0; HOP],
            mean: std::array::from_fn(|i| ramp(i, ERB, -60.0, -90.0)),
            unit: std::array::from_fn(|i| ramp(i, FINE, 0.001, 0.0001)),
            noisy: (0..ORDER).map(|_| blank()).collect(),
            quiet: 0,
        }
    }

    pub fn run(&mut self, x: &mut [f32]) {
        x.iter_mut().for_each(|v| *v /= 32768.0);
        let power = x.iter().map(|v| v * v).sum::<f32>() / HOP as f32;
        self.quiet = if power < 1e-7 { self.quiet + 1 } else { 0 };
        // A muted or silent microphone costs nothing.
        if self.quiet > 5 { return x.fill(0.0) }
        self.enhance(x);
        x.iter_mut().for_each(|v| *v *= 32768.0);
    }

    fn enhance(&mut self, x: &mut [f32]) {
        let mut now = self.noisy.pop_front().unwrap();
        self.analyse(x, &mut now);
        let (erb, fine) = self.features(&now);
        self.noisy.push_back(now);

        self.enc.run(&erb, &fine, &mut self.code);
        self.second.remember(&self.code.c0);
        // The frame being finished is a little older than the newest one: that's the added delay.
        let mut out = [C::default(); BINS];
        if self.code.snr >= ONLY_NOISE {
            let mut old = *self.noisy[ORDER - 1 - LOOKAHEAD];
            let mut bin = 0;
            for (n, g) in self.bands.iter().zip(self.gains.run(&self.code)) {
                old[bin..bin + n].iter_mut().for_each(|c| *c *= g);
                bin += n;
            }
            out = old;
            for (bin, k) in self.second.run(&self.code.emb).iter().enumerate() { out[bin] = (0..ORDER).map(|t| self.noisy[t][bin] * k[t]).sum() }
        }
        self.synthesise(&mut out, x);
    }

    fn analyse(&mut self, x: &[f32], out: &mut Spectrum) {
        let mut buf = [0f32; FFT];
        buf[..HOP].copy_from_slice(&self.last_in);
        buf[HOP..].copy_from_slice(x);
        self.last_in.copy_from_slice(x);
        buf.iter_mut().zip(&self.window).for_each(|(b, w)| *b *= w);
        let _ = self.forward.process_with_scratch(&mut buf, out, &mut self.fft_scratch);
        out.iter_mut().for_each(|c| *c /= FFT as f32);
    }

    fn synthesise(&mut self, s: &mut Spectrum, out: &mut [f32]) {
        // These two have no imaginary part in a real signal.
        s[0].im = 0.0;
        s[BINS - 1].im = 0.0;
        let mut buf = [0f32; FFT];
        let _ = self.inverse.process_with_scratch(s, &mut buf, &mut self.fft_scratch);
        buf.iter_mut().zip(&self.window).for_each(|(b, w)| *b *= w);
        for i in 0..HOP { out[i] = buf[i] + self.last_out[i] }
        self.last_out.copy_from_slice(&buf[HOP..]);
    }

    /// Loudness per band, and the low bins with their level evened out.
    fn features(&mut self, s: &Spectrum) -> ([f32; ERB], [[f32; FINE]; 2]) {
        let mut erb = [0f32; ERB];
        let mut bin = 0;
        for ((e, n), m) in erb.iter_mut().zip(self.bands).zip(&mut self.mean) {
            let p = s[bin..bin + n].iter().map(|c| c.norm_sqr()).sum::<f32>() / n as f32;
            bin += n;
            let db = (p + 1e-10).log10() * 10.0;
            *m = db * (1.0 - ALPHA) + *m * ALPHA;
            *e = (db - *m) / 40.0;
        }
        let mut fine = [[0f32; FINE]; 2];
        for (i, u) in self.unit.iter_mut().enumerate() {
            *u = s[i].norm() * (1.0 - ALPHA) + *u * ALPHA;
            let c = s[i] / u.sqrt();
            fine[0][i] = c.re;
            fine[1][i] = c.im;
        }
        (erb, fine)
    }
}

/// How many bins each band covers: narrow for low notes, wide for high ones, as ears work.
fn bands() -> [usize; ERB] {
    const Q: f32 = 9.265;
    let top = Q * (24_000.0f32 / (24.7 * Q)).ln_1p();
    let mut out = [0; ERB];
    let (mut prev, mut over) = (0i32, 0i32);
    for (i, b) in out.iter_mut().enumerate() {
        let f = 24.7 * Q * (((i + 1) as f32 * top / ERB as f32 / Q).exp() - 1.0);
        let end = (f / 50.0).round() as i32;
        let n = end - prev - over;
        over = (2 - n).max(0);
        *b = n.max(2) as usize;
        prev = end;
    }
    let sum: usize = out.iter().sum();
    out[ERB - 1] = out[ERB - 1] + BINS - sum;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_cover_every_bin() {
        assert_eq!(bands().iter().sum::<usize>(), BINS);
    }

    /// The values are from the original network, run by ONNX Runtime on the same input. Ours are rounded to half precision.
    #[test]
    fn encoder_matches_the_original() {
        let mut d = Deep::new();
        let mut e = [0f32; ERB];
        let mut f = [[0f32; FINE]; 2];
        let mut snr = vec![];
        for t in 0..4 {
            for (i, e) in e.iter_mut().enumerate() { *e = ((t * 7 + i) as f32 * 0.37).sin() * 0.5 }
            for (c, f) in f.iter_mut().enumerate() { for (i, f) in f.iter_mut().enumerate() { *f = ((t * 5 + i + c * 11) as f32 * 0.21).cos() * 0.3 } }
            d.enc.run(&e, &f, &mut d.code);
            d.second.remember(&d.code.c0);
            snr.push(d.code.snr);
        }
        let m = d.gains.run(&d.code);
        let k = d.second.run(&d.code.emb);
        for (a, b) in snr.iter().chain(&[m[0], m[9], m[31], k[0][4].re, k[50][2].im, k[95][0].re]).zip(EXPECTED) { assert!((a - b).abs() < 0.05, "{a} {b}") }
    }
    const EXPECTED: [f32; 10] = [22.529, 24.2469, 3.4571, -13.9044, 0.3464, 0.5795, 0.7114, 0.0005, -0.0, -0.0];

    #[test]
    fn silences_noise() {
        let mut d = Deep::new();
        let mut seed = 1u32;
        let mut left = 0.0;
        for t in 0..200 {
            let mut x: [f32; HOP] = std::array::from_fn(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 16) as f32 / 65_536.0 * 4000.0 - 2000.0 });
            d.run(&mut x);
            if t >= 100 { left += x.iter().map(|v| v * v).sum::<f32>() }
        }
        assert!((left / 48_000.0).sqrt() < 20.0, "{}", (left / 48_000.0).sqrt());
    }
}
