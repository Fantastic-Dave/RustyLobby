//! Background noise removal for one microphone, done on the device. See [`Kind`] for the choices.

mod classic;
mod deep;
mod dual;
mod gate;
mod net;
mod rate;

use nnnoiseless::{DenoiseState, RnnModel};
use rate::Resampler;

/// 10 ms at 48 kHz, which is what most of these work in.
pub const FRAME: usize = 480;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// DeepFilterNet 3, then RNNoise on what's left.
    Maximum,
    /// DeepFilterNet 3: also removes keyboards, dogs and traffic.
    Strong,
    /// DTLN: between `Light` and `Strong`, in cost too.
    Balanced,
    /// RNNoise: tiny, and good with steady noise such as fans.
    Light,
    /// RNNoise with weights trained to keep laughing, coughing and shouting.
    Laughs,
    /// Mutes the pauses and leaves speech exactly as it was.
    Gate,
    /// No network: takes away steady hiss and hum.
    Classic,
}

impl Kind {
    pub const ALL: [Kind; 7] = [Kind::Maximum, Kind::Strong, Kind::Balanced, Kind::Light, Kind::Laughs, Kind::Gate, Kind::Classic];
}

enum Engine {
    Light(Box<DenoiseState<'static>>),
    Strong(Box<deep::Deep>),
    Maximum(Box<deep::Deep>, Box<DenoiseState<'static>>),
    Balanced(Box<dual::Dual>),
    Gate(gate::Gate),
    Classic(Box<classic::Classic>),
}

fn light(e: &mut DenoiseState, x: &mut [f32]) {
    let mut out = [0f32; FRAME];
    e.process_frame(&mut out, x);
    x.copy_from_slice(&out);
}

impl Engine {
    fn run(&mut self, x: &mut [f32]) {
        match self {
            Engine::Light(e) => light(e, x),
            Engine::Strong(e) => e.run(x),
            Engine::Maximum(a, b) => { a.run(x); light(b, x) }
            Engine::Balanced(e) => e.run(x),
            Engine::Gate(e) => e.run(x),
            Engine::Classic(e) => e.run(x),
        }
    }
}

/// Feed it 10 ms at a time, in the scale of 16-bit samples.
pub struct Denoiser {
    engine: Engine,
    rate: u32,
    /// Bluetooth headsets often record at 16 kHz.
    convert: Option<(Resampler, Resampler)>,
    buf: Vec<f32>,
}

impl Denoiser {
    /// Some take a moment to load, so call this away from the audio thread.
    /// `None` when the sample rate isn't supported.
    pub fn new(k: Kind, rate: u32) -> Option<Self> {
        let convert = match rate {
            48_000 => None,
            16_000 => Some((Resampler::new(3, 1), Resampler::new(1, 3))),
            32_000 => Some((Resampler::new(3, 2), Resampler::new(2, 3))),
            _ => return None,
        };
        let engine = match k {
            Kind::Maximum => Engine::Maximum(Box::new(deep::Deep::new()), DenoiseState::new()),
            Kind::Strong => Engine::Strong(Box::new(deep::Deep::new())),
            Kind::Balanced => Engine::Balanced(Box::new(dual::Dual::new())),
            Kind::Light => Engine::Light(DenoiseState::new()),
            Kind::Laughs => Engine::Light(DenoiseState::from_model(RnnModel::from_static_bytes(include_bytes!("../model/laughs.rnn"))?)),
            Kind::Gate => Engine::Gate(gate::Gate::new()),
            Kind::Classic => Engine::Classic(Box::new(classic::Classic::new())),
        };
        Some(Denoiser { engine, rate, convert, buf: Vec::with_capacity(FRAME) })
    }

    pub fn rate(&self) -> u32 { self.rate }

    /// Other lengths than 10 ms are left as they are.
    pub fn process(&mut self, x: &mut [f32]) {
        if x.len() != self.rate as usize / 100 { return }
        match &mut self.convert {
            None => self.engine.run(x),
            Some((up, down)) => {
                up.run(x, &mut self.buf);
                self.engine.run(&mut self.buf);
                let mut out = std::mem::take(&mut self.buf);
                down.run(&out.clone(), &mut out);
                x.copy_from_slice(&out);
                self.buf = out;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn power(x: &[f32]) -> f32 { x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32 }

    fn run(k: Kind, x: &mut [f32]) {
        let mut d = Denoiser::new(k, 48_000).unwrap();
        x.chunks_exact_mut(FRAME).for_each(|c| d.process(c));
    }

    /// A hum and a hiss, with short notes on top as an instrument would play them.
    #[test]
    fn classic_takes_the_steady_part_and_keeps_the_notes() {
        let mut seed = 5u32;
        let mut hiss = || { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 16) as f32 / 65_536.0 * 400.0 - 200.0 };
        let wave = |i: usize, f: f32| (i as f32 * f * std::f32::consts::TAU / 48_000.0).sin();
        let note = |i: usize| i % 48_000 >= 24_000;
        let mut x: Vec<f32> = (0..48_000 * 6).map(|i| hiss() + 300.0 * wave(i, 50.0) + if note(i) { 4000.0 * wave(i, 660.0) } else { 0.0 }).collect();
        run(Kind::Classic, &mut x);
        let (quiet, loud) = (power(&x[4 * 48_000 + 5_000..4 * 48_000 + 23_000]).sqrt(), power(&x[4 * 48_000 + 26_000..4 * 48_000 + 47_000]).sqrt());
        // 242 before, and the note's own 2828.
        assert!(quiet < 80.0, "{quiet}");
        assert!((2500.0..3000.0).contains(&loud), "{loud}");
    }

    #[test]
    fn silence_stays_silent() {
        for k in Kind::ALL {
            let mut x = vec![0f32; 48_000];
            run(k, &mut x);
            assert!(x.iter().all(|v| v.abs() < 2.0), "{k:?}");
        }
    }
}
