//! Records a few seconds of the microphone and plays them back through any of the noise filters, so they can be
//! compared. The sound goes through a call from this app to itself: what comes out is what others would hear.
//! It's only ever in memory.

use crate::{media::open_audio, mic, Noise, Options};
use livekit::{
    rtc_engine::lk_runtime::LkRuntime,
    webrtc::{
        audio_frame::AudioFrame,
        audio_source::{native::NativeAudioSource, AudioSourceOptions},
        ice_candidate::IceCandidate,
        media_stream_track::MediaStreamTrack,
        native::apm::AudioProcessingModule,
        peer_connection::{AnswerOptions, OfferOptions, PeerConnection},
        peer_connection_factory::{native::PeerConnectionFactoryExt, RtcConfiguration},
        rtp_transceiver::{RtpTransceiver, RtpTransceiverDirection, RtpTransceiverInit},
        MediaType,
    },
};
use std::{borrow::Cow, sync::Arc, time::{Duration, Instant}};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

pub const SECONDS: u32 = 6;

#[derive(Clone, Debug, PartialEq)]
pub enum CheckEvent {
    /// How loud it is, from 0 to 1, and seconds to go.
    Recording(f32, u32),
    /// There's something to play. `false` when it was all but silent.
    Recorded(bool),
    /// `false` when this device is too slow to use that filter in a call.
    Playing(Noise, bool),
    Stopped,
    Failed(String),
}

enum Cmd {
    Record,
    /// Only how loud it is, until told otherwise. Nothing is kept.
    Listen(Noise),
    Play(Noise),
    Stop,
}

/// Dropping it closes the microphone and forgets the recording.
pub struct Check {
    cmd: UnboundedSender<Cmd>,
}

impl Check {
    /// Needs a Tokio runtime. Not for use during a call: there's one microphone for both.
    pub fn new(opts: Options) -> (Check, UnboundedReceiver<CheckEvent>) {
        let (cmd, rx) = unbounded_channel();
        let (tx, events) = unbounded_channel();
        tokio::spawn(async move { if let Err(e) = run(opts, rx, &tx).await { let _ = tx.send(CheckEvent::Failed(e)); } });
        (Check { cmd }, events)
    }
    pub fn record(&self) { let _ = self.cmd.send(Cmd::Record); }
    pub fn listen(&self, n: Noise) { let _ = self.cmd.send(Cmd::Listen(n)); }
    pub fn play(&self, n: Noise) { let _ = self.cmd.send(Cmd::Play(n)); }
    pub fn stop(&self) { let _ = self.cmd.send(Cmd::Stop); }
}

/// Both ends of the call.
struct Ends(PeerConnection, PeerConnection);
impl Drop for Ends { fn drop(&mut self) { self.0.close(); self.1.close() } }

fn text(e: impl std::fmt::Display) -> String { e.to_string() }

/// Two sound lines from one end to the other: the microphone, never heard, and the playback.
async fn connect(rt: &LkRuntime) -> Result<(Ends, RtpTransceiver, RtpTransceiver, UnboundedReceiver<(bool, IceCandidate)>), String> {
    let f = rt.pc_factory();
    let ends = Ends(f.create_peer_connection(RtcConfiguration::default()).map_err(text)?, f.create_peer_connection(RtcConfiguration::default()).map_err(text)?);
    let (tx, ice) = unbounded_channel();
    for (first, pc) in [(true, &ends.0), (false, &ends.1)] {
        let tx = tx.clone();
        pc.on_ice_candidate(Some(Box::new(move |c| { let _ = tx.send((first, c)); })));
    }
    let line = || ends.0.add_transceiver_for_media(MediaType::Audio, RtpTransceiverInit { direction: RtpTransceiverDirection::SendOnly, stream_ids: vec!["check".into()], send_encodings: vec![] }).map_err(text);
    let (mic, play) = (line()?, line()?);
    // A sound line that starts out empty would carry the microphone from then on.
    play.sender().set_track(Some(f.create_audio_track("check-hush", NativeAudioSource::new(AudioSourceOptions::default(), 48_000, 1, 0)).into())).map_err(text)?;
    let offer = ends.0.create_offer(OfferOptions { ice_restart: false, offer_to_receive_audio: None, offer_to_receive_video: None }).await.map_err(text)?;
    ends.0.set_local_description(offer.clone()).await.map_err(text)?;
    ends.1.set_remote_description(offer).await.map_err(text)?;
    let answer = ends.1.create_answer(AnswerOptions::default()).await.map_err(text)?;
    ends.1.set_local_description(answer.clone()).await.map_err(text)?;
    ends.0.set_remote_description(answer).await.map_err(text)?;
    if let Some(MediaStreamTrack::Audio(t)) = ends.1.transceivers().first().and_then(|t| t.receiver().track()) { t.set_enabled(false); }
    Ok((ends, mic, play, ice))
}

/// The recording through one filter, and how much of real time that took.
fn clean(t: &mic::Take, n: Noise) -> (Vec<i16>, f32) {
    let start = Instant::now();
    let step = t.rate as usize / 100;
    let mut x = t.sound.clone();
    if let Noise::With(k) = n { if let Some(mut d) = rl_denoise::Denoiser::new(k, t.rate) { x.chunks_exact_mut(step).for_each(|c| d.process(c)) } }
    let mut out: Vec<i16> = x.iter().map(|v| v.clamp(-32768.0, 32767.0) as i16).collect();
    out.truncate(out.len() / step * step);
    if n == Noise::Basic && !out.is_empty() { let _ = AudioProcessingModule::new(false, false, false, true).process_stream(&mut out, t.rate as i32, 1); }
    let took = start.elapsed().as_secs_f32() / (out.len() as f32 / t.rate as f32).max(0.01);
    (out, took)
}

async fn run(opts: Options, mut cmds: UnboundedReceiver<Cmd>, tx: &UnboundedSender<CheckEvent>) -> Result<(), String> {
    let audio = open_audio(&Options { noise: Noise::Off, ..opts })?;
    let open = |on: bool| if let Some(a) = &audio { let _ = if on { a.start_recording() } else { a.stop_recording() }; };
    let r = serve(&mut cmds, tx, open).await;
    let _ = mic::kept();
    mic::stop();
    r
}

/// `open` turns the microphone on and off, so it's only on while recording.
async fn serve(cmds: &mut UnboundedReceiver<Cmd>, tx: &UnboundedSender<CheckEvent>, open: impl Fn(bool)) -> Result<(), String> {
    let rt = LkRuntime::instance();
    let (ends, mic_line, play_line, mut ice) = connect(&rt).await?;
    let say = |e| { let _ = tx.send(e); };
    open(false);
    let mut take: Option<Arc<mic::Take>> = None;
    let mut recording: Option<Instant> = None;
    let mut listening = false;
    let mut playing: Option<tokio::task::JoinHandle<()>> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(80));
    loop {
        tokio::select! {
            Some((first, c)) = ice.recv() => { let _ = if first { &ends.1 } else { &ends.0 }.add_ice_candidate(c).await; }
            c = cmds.recv() => {
                // Whatever is asked for, what was going on ends.
                if let Some(p) = playing.take() { p.abort(); say(CheckEvent::Stopped) }
                let _ = play_line.sender().set_track(None);
                if std::mem::take(&mut listening) | recording.take().is_some() { let _ = mic::kept(); let _ = mic_line.sender().set_track(None); open(false) }
                match c {
                    None => return Ok(()),
                    Some(Cmd::Stop) => {}
                    Some(Cmd::Listen(n)) => {
                        // What the filter leaves is what has to be loud enough.
                        mic::set(n);
                        open(true);
                        mic_line.sender().set_track(Some(rt.pc_factory().create_device_audio_track("check-mic").into())).map_err(text)?;
                        mic::meter();
                        listening = true;
                    }
                    Some(Cmd::Record) => {
                        mic::set(Noise::Off);
                        take = None;
                        open(true);
                        mic_line.sender().set_track(Some(rt.pc_factory().create_device_audio_track("check-mic").into())).map_err(text)?;
                        mic::keep();
                        mic::meter();
                        recording = Some(Instant::now());
                    }
                    Some(Cmd::Play(n)) => if let Some(t) = take.clone() {
                        let rate = t.rate;
                        let source = NativeAudioSource::new(AudioSourceOptions::default(), rate, 1, 200);
                        play_line.sender().set_track(Some(rt.pc_factory().create_audio_track("check-play", source.clone()).into())).map_err(text)?;
                        let tx = tx.clone();
                        playing = Some(tokio::spawn(async move {
                            let Ok((sound, took)) = tokio::task::spawn_blocking(move || clean(&t, n)).await else { return };
                            let _ = tx.send(CheckEvent::Playing(n, took < 0.45));
                            let step = rate as usize / 100;
                            for c in sound.chunks_exact(step) {
                                if source.capture_frame(&AudioFrame { data: Cow::Borrowed(c), sample_rate: rate, num_channels: 1, samples_per_channel: step as u32 }).await.is_err() { break }
                            }
                            // What's still on its way to the speakers.
                            tokio::time::sleep(Duration::from_millis(500)).await;
                        }));
                    },
                }
            }
            _ = async { match &mut playing { Some(p) => { let _ = p.await; } None => std::future::pending().await } } => {
                playing = None;
                let _ = play_line.sender().set_track(None);
                say(CheckEvent::Stopped)
            }
            _ = tick.tick(), if listening || recording.is_some() => {
                if listening { say(CheckEvent::Recording(mic::meter(), 0)); continue }
                let gone = recording.map_or(0, |r| r.elapsed().as_millis() as u32);
                if gone < SECONDS * 1000 { say(CheckEvent::Recording(mic::meter(), SECONDS - gone / 1000)); continue }
                recording = None;
                let _ = mic_line.sender().set_track(None);
                open(false);
                let t = mic::kept().unwrap_or_default();
                // Some microphones start late, but none should lose more than half.
                if t.rate == 0 || t.sound.len() < (t.rate * SECONDS / 2) as usize { return Err("No sound came from the microphone. Check that it's connected and allowed.".into()) }
                let loud = t.sound.iter().any(|v| v.abs() > 200.0);
                take = Some(Arc::new(t));
                say(CheckEvent::Recorded(loud))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WebRTC's own filter runs from here too, and every choice keeps the length.
    #[test]
    fn every_filter_quietens_a_fan() {
        let mut seed = 3u32;
        for rate in [16_000, 48_000] {
            let sound: Vec<f32> = (0..rate * 4).map(|_| { seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (seed >> 16) as f32 / 65_536.0 * 2000.0 - 1000.0 }).collect();
            let t = mic::Take { rate, sound };
            let end = |x: &[i16]| { let x = &x[x.len() / 2..]; (x.iter().map(|v| (*v as f32).powi(2)).sum::<f32>() / x.len() as f32).sqrt() };
            let before = end(&clean(&t, Noise::Off).0);
            for n in mic::Kind::ALL.map(Noise::With).into_iter().chain([Noise::Basic]) {
                let (y, _) = clean(&t, n);
                assert_eq!(y.len(), t.sound.len());
                assert!(end(&y) < before * 0.6, "{n:?} at {rate}: {before} to {}", end(&y));
            }
        }
    }
}
