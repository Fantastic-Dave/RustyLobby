//! Changes the sample rate by a small fraction, `up / down`.

pub struct Resampler {
    up: usize,
    down: usize,
    /// One row of the low-pass filter for each output phase.
    taps: Vec<f32>,
    past: Vec<f32>,
}

/// Filter length per phase, at the lower of the two rates.
const HALF: usize = 16;

impl Resampler {
    pub fn new(up: usize, down: usize) -> Self {
        let wide = up.max(down);
        // Enough input samples to cover the filter at either rate.
        let row = 2 * HALF * wide / up;
        let n = row * up;
        // Just below the lower rate's limit, so nothing folds back.
        let cut = 0.45 / wide as f64;
        let mid = (n - 1) as f64 / 2.0;
        let mut all: Vec<f64> = (0..n).map(|i| {
            let t = i as f64 - mid;
            let sinc = if t == 0.0 { 2.0 * cut } else { (2.0 * std::f64::consts::PI * cut * t).sin() / (std::f64::consts::PI * t) };
            let w = std::f64::consts::TAU * i as f64 / (n - 1) as f64;
            sinc * (0.42 - 0.5 * w.cos() + 0.08 * (2.0 * w).cos())
        }).collect();
        let sum: f64 = all.iter().sum();
        all.iter_mut().for_each(|x| *x *= up as f64 / sum);
        // Reversed, so a row lines up with the oldest sample first.
        let taps = (0..up).flat_map(|p| (0..row).rev().map(move |k| (p, k))).map(|(p, k)| all[k * up + p] as f32).collect();
        Resampler { up, down, taps, past: vec![0.0; row - 1] }
    }

    /// `x` must be a whole number of `down` samples.
    pub fn run(&mut self, x: &[f32], out: &mut Vec<f32>) {
        let row = self.taps.len() / self.up;
        self.past.extend_from_slice(x);
        out.clear();
        for i in 0..x.len() * self.up / self.down {
            let (at, phase) = (i * self.down / self.up, i * self.down % self.up);
            out.push(self.past[at..at + row].iter().zip(&self.taps[phase * row..]).map(|(a, b)| a * b).sum());
        }
        self.past.drain(..x.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_survives_there_and_back() {
        for (rate, up, down) in [(16_000f32, 3, 1), (32_000.0, 3, 2)] {
            let (mut a, mut b) = (Resampler::new(up, down), Resampler::new(down, up));
            let n = rate as usize / 100;
            let tone = |i: usize| (i as f32 * 1000.0 * std::f32::consts::TAU / rate).sin();
            let (mut mid, mut back, mut all) = (vec![], vec![], vec![]);
            for f in 0..20 {
                let x: Vec<f32> = (0..n).map(|i| tone(f * n + i)).collect();
                a.run(&x, &mut mid);
                assert_eq!(mid.len(), 480);
                b.run(&mid, &mut back);
                assert_eq!(back.len(), n);
                all.extend_from_slice(&back);
            }
            let tail = &all[n * 10..];
            let rms = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt();
            assert!((rms - 0.7071).abs() < 0.01, "{rate}: {rms}");
        }
    }
}
