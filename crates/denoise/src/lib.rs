//! Background noise removal for one microphone, done on the device.
//!
//! `Light` is RNNoise: tiny, and good with steady noise such as fans. `Strong` is DeepFilterNet 3,
//! which also removes keyboards, dogs and traffic, and costs more CPU.

mod deep;
mod net;
mod rate;

use rate::Resampler;

/// 10 ms at 48 kHz, which is what both networks were trained on.
pub const FRAME: usize = 480;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strength {
    Light,
    Strong,
}

enum Engine {
    Light(Box<nnnoiseless::DenoiseState<'static>>),
    Strong(Box<deep::Deep>),
}

impl Engine {
    fn run(&mut self, x: &mut [f32]) {
        match self {
            Engine::Light(e) => {
                let mut out = [0f32; FRAME];
                e.process_frame(&mut out, x);
                x.copy_from_slice(&out);
            }
            Engine::Strong(e) => e.run(x),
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
    /// `Strong` takes a moment to load, so call this away from the audio thread.
    /// `None` when the sample rate isn't supported.
    pub fn new(s: Strength, rate: u32) -> Option<Self> {
        let convert = match rate {
            48_000 => None,
            16_000 => Some((Resampler::new(3, 1), Resampler::new(1, 3))),
            32_000 => Some((Resampler::new(3, 2), Resampler::new(2, 3))),
            _ => return None,
        };
        let engine = match s {
            Strength::Light => Engine::Light(nnnoiseless::DenoiseState::new()),
            Strength::Strong => Engine::Strong(Box::new(deep::Deep::new())),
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
