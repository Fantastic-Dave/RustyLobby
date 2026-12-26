//! The few operations DeepFilterNet needs, on a frame at a time. Pictures are stored as
//! `[frequency][channel]`, so every loop runs along channels and the compiler can vectorise it.

/// Reads weights in the order `model/export.py` wrote them.
pub struct Weights<'a>(pub &'a [u8]);

impl Weights<'_> {
    pub fn take(&mut self, n: usize) -> Vec<f32> {
        let (a, b) = self.0.split_at(n * 2);
        self.0 = b;
        a.chunks_exact(2).map(|b| half(u16::from_le_bytes([b[0], b[1]]))).collect()
    }
}

fn half(h: u16) -> f32 {
    let (sign, exp, frac) = ((h as u32 & 0x8000) << 16, (h >> 10) as u32 & 31, h as u32 & 0x3ff);
    if exp == 0 { return f32::from_bits(sign | (frac as f32 / 16_777_216.0).to_bits()) }
    f32::from_bits(sign | (exp + 112) << 23 | frac << 13)
}

/// `y += x · w`, where `w` has a row of outputs for each input.
#[inline]
pub fn mul(w: &[f32], x: &[f32], y: &mut [f32]) {
    let n = y.len();
    assert_eq!(w.len(), x.len() * n);
    let mut rows = w.chunks_exact(n * 4);
    let mut xs = x.chunks_exact(4);
    for (r, v) in (&mut rows).zip(&mut xs) {
        // Rectified inputs are often zero.
        if v == [0.0; 4] { continue }
        let (a, r) = r.split_at(n);
        let (b, r) = r.split_at(n);
        let (c, d) = r.split_at(n);
        for i in 0..n { y[i] += a[i] * v[0] + b[i] * v[1] + c[i] * v[2] + d[i] * v[3] }
    }
    for (r, v) in rows.remainder().chunks_exact(n).zip(xs.remainder()) {
        for i in 0..n { y[i] += r[i] * v }
    }
}

pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut s = [0f32; 8];
    let (x, y) = (a.chunks_exact(8), b.chunks_exact(8));
    let tail: f32 = x.remainder().iter().zip(y.remainder()).map(|(a, b)| a * b).sum();
    for (a, b) in x.zip(y) { for i in 0..8 { s[i] += a[i] * b[i] } }
    s.iter().sum::<f32>() + tail
}

pub fn relu(x: &mut [f32]) { x.iter_mut().for_each(|v| *v = v.max(0.0)) }
pub fn sigmoid(x: f32) -> f32 { 1.0 / (1.0 + (-x).exp()) }

/// A fully connected layer split into groups that don't see each other.
pub struct Grouped {
    w: Vec<f32>,
    groups: usize,
}

impl Grouped {
    pub fn new(w: &mut Weights, groups: usize, i: usize, o: usize) -> Self { Grouped { w: w.take(groups * i * o), groups } }
    pub fn run(&self, x: &[f32], y: &mut [f32]) {
        y.fill(0.0);
        let g = self.groups;
        for ((w, x), y) in self.w.chunks_exact(self.w.len() / g).zip(x.chunks_exact(x.len() / g)).zip(y.chunks_exact_mut(y.len() / g)) { mul(w, x, y) }
    }
}

pub const HIDDEN: usize = 256;

/// Remembers what came before.
pub struct Gru {
    w: Vec<f32>,
    r: Vec<f32>,
    b: Vec<f32>,
    rb: Vec<f32>,
    pub h: [f32; HIDDEN],
}

impl Gru {
    pub fn new(w: &mut Weights) -> Self {
        Gru { w: w.take(HIDDEN * HIDDEN * 3), r: w.take(HIDDEN * HIDDEN * 3), b: w.take(HIDDEN * 3), rb: w.take(HIDDEN), h: [0.0; HIDDEN] }
    }
    pub fn run(&mut self, x: &[f32]) {
        let (mut a, mut p) = ([0f32; HIDDEN * 3], [0f32; HIDDEN * 3]);
        a.copy_from_slice(&self.b);
        mul(&self.w, x, &mut a);
        mul(&self.r, &self.h, &mut p);
        for i in 0..HIDDEN {
            let update = sigmoid(a[i] + p[i]);
            let reset = sigmoid(a[HIDDEN + i] + p[HIDDEN + i]);
            let new = (a[HIDDEN * 2 + i] + reset * (p[HIDDEN * 2 + i] + self.rb[i])).tanh();
            self.h[i] = (1.0 - update) * new + update * self.h[i];
        }
    }
}

pub const CH: usize = 64;

/// Looks at three neighbouring frequencies within each channel, then mixes the channels.
pub struct Conv {
    near: Vec<f32>,
    mix: Vec<f32>,
    bias: Vec<f32>,
    step: Step,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Step { Same, Halve, Double }

impl Conv {
    pub fn new(w: &mut Weights, step: Step) -> Self { Conv { near: w.take(3 * CH), mix: w.take(CH * CH), bias: w.take(CH), step } }
    pub fn run(&self, x: &[f32], y: &mut [f32]) {
        let (n, m) = (x.len() / CH, y.len() / CH);
        let mut t = [0f32; CH];
        for f in 0..m {
            t.fill(0.0);
            let mut add = |from: usize, k: usize| {
                let (x, w) = (&x[from * CH..][..CH], &self.near[k * CH..][..CH]);
                for c in 0..CH { t[c] += x[c] * w[c] }
            };
            match self.step {
                Step::Double => for k in 0..3 {
                    // Input `i` lands on outputs 2i-1, 2i and 2i+1.
                    let at = f + 1;
                    if at >= k && (at - k) % 2 == 0 && (at - k) / 2 < n { add((at - k) / 2, k) }
                },
                s => for k in 0..3 {
                    let at = f * if s == Step::Halve { 2 } else { 1 } + k;
                    if at >= 1 && at <= n { add(at - 1, k) }
                },
            }
            let y = &mut y[f * CH..][..CH];
            y.copy_from_slice(&self.bias);
            mul(&self.mix, &t, y);
            relu(y);
        }
    }
}

/// A shortcut from the encoder: each channel is scaled, shifted, rectified and added.
pub struct Skip {
    w: Vec<f32>,
    b: Vec<f32>,
}

impl Skip {
    pub fn new(w: &mut Weights) -> Self { Skip { w: w.take(CH), b: w.take(CH) } }
    pub fn add(&self, x: &[f32], y: &mut [f32]) {
        for (x, y) in x.chunks_exact(CH).zip(y.chunks_exact_mut(CH)) { for c in 0..CH { y[c] += (x[c] * self.w[c] + self.b[c]).max(0.0) } }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn half_floats() {
        for (h, f) in [(0x3c00, 1.0), (0xc000, -2.0), (0x3555, 0.333_251_95), (0x0001, 5.960_464_5e-8), (0x8000, -0.0), (0x7bff, 65504.0)] { assert_eq!(super::half(h), f) }
    }
}
