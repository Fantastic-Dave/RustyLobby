//! Leaves the sound alone while someone speaks, and silences it when nobody does.

use crate::{classic::Classic, FRAME};
use nnnoiseless::DenoiseState;
use std::collections::VecDeque;

/// Speech is noticed a little after it starts, so the sound waits this many frames for the verdict.
const AHEAD: usize = 4;
/// Frames to stay open after the last speech, so pauses inside a sentence aren't chopped.
const HOLD: u32 = 25;
/// How sure it must be, twice in a row to open and once to stay open.
const OPEN: f32 = 0.75;
const STAY: f32 = 0.35;

pub struct Gate {
    /// Plain hiss can pass for speech, so it's taken out first.
    hush: Box<Classic>,
    /// Only listens: its cleaned sound is thrown away.
    ears: Box<DenoiseState<'static>>,
    wait: VecDeque<[f32; FRAME]>,
    sure: u32,
    hold: u32,
    gain: f32,
}

impl Gate {
    pub fn new() -> Self { Gate { hush: Box::new(Classic::new()), ears: DenoiseState::new(), wait: std::iter::repeat_n([0.0; FRAME], AHEAD).collect(), sure: 0, hold: 0, gain: 0.0 } }

    pub fn run(&mut self, x: &mut [f32]) {
        let mut spare = [0f32; FRAME];
        let mut heard = [0f32; FRAME];
        heard.copy_from_slice(x);
        self.hush.run(&mut heard);
        let vad = self.ears.process_frame(&mut spare, &heard);
        let power = |x: &[f32]| x.iter().map(|v| v * v).sum::<f32>();
        // Other noise can too, but then little of it survives the cleaning.
        let left = (power(&spare) / (power(x) + 1.0)).sqrt();
        let speech = vad * (left / 0.3).min(1.0);
        self.sure = if speech > OPEN { self.sure + 1 } else { 0 };
        if self.sure >= 2 || self.hold > 0 && speech > STAY { self.hold = HOLD + AHEAD as u32 } else { self.hold = self.hold.saturating_sub(1) }
        let mut now = [0f32; FRAME];
        now.copy_from_slice(x);
        self.wait.push_back(now);
        let old = self.wait.pop_front().unwrap_or([0.0; FRAME]);
        // Opens within 10 ms and closes over 100.
        let to = if self.hold > 0 { 1.0 } else { (self.gain - 0.1).max(0.0) };
        for i in 0..FRAME { x[i] = old[i] * (self.gain + (to - self.gain) * i as f32 / FRAME as f32) }
        self.gain = to;
    }
}
