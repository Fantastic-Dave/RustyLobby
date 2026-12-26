//! What we send: microphone, camera and screen, into a LiveKit room or a direct call.

use crate::{camera, mesh, mic, share, Cmd, Event, Noise, Options};
use livekit::{
    options::{AudioEncoding, TrackPublishOptions},
    prelude::*,
    webrtc::{audio_source::RtcAudioSource, video_source::{native::NativeVideoSource, RtcVideoSource}},
};
use std::{sync::{atomic::{AtomicBool, Ordering}, Arc}, time::Duration};
use tokio::sync::mpsc::UnboundedSender;

/// Where tracks go.
#[derive(Clone)]
pub(crate) enum Out {
    Room(LocalParticipant),
    Mesh(mesh::Local),
}

pub(crate) enum Sent {
    Room(TrackSid),
    Mesh(TrackSource),
}

impl Out {
    pub async fn video(&self, source: NativeVideoSource, o: TrackPublishOptions) -> Result<Sent, String> {
        match self {
            Out::Room(me) => {
                let t = LocalVideoTrack::create_video_track(if o.source == TrackSource::Camera { "camera" } else { "screen" }, RtcVideoSource::Native(source));
                me.publish_track(LocalTrack::Video(t), o).await.map(|p| Sent::Room(p.sid())).map_err(|e| e.to_string())
            }
            Out::Mesh(l) => { l.video(source, &o); Ok(Sent::Mesh(o.source)) }
        }
    }

    pub async fn audio(&self, source: RtcAudioSource, muted: bool, o: TrackPublishOptions) -> Result<(Sent, Option<LocalAudioTrack>), String> {
        match self {
            Out::Room(me) => {
                let t = LocalAudioTrack::create_audio_track(if o.source == TrackSource::Microphone { "microphone" } else { "screen-audio" }, source);
                if muted { t.mute() }
                me.publish_track(LocalTrack::Audio(t.clone()), o).await.map(|p| (Sent::Room(p.sid()), Some(t))).map_err(|e| e.to_string())
            }
            Out::Mesh(l) => { l.audio(source, o.source, muted); Ok((Sent::Mesh(o.source), None)) }
        }
    }

    pub async fn drop(&self, s: Sent) {
        match (self, s) {
            (Out::Room(me), Sent::Room(sid)) => { let _ = me.unpublish_track(&sid).await; }
            (Out::Mesh(l), Sent::Mesh(s)) => l.remove(s),
            _ => {}
        }
    }
}

pub(crate) struct Media {
    out: Out,
    opts: Options,
    tx: UnboundedSender<Event>,
    /// Held for the whole call: dropping it closes the microphone and speakers.
    audio: Option<PlatformAudio>,
    mic: Option<(Sent, Option<LocalAudioTrack>)>,
    muted: bool,
    noise: Noise,
    sharing: Option<share::Sharing>,
    filming: Option<camera::Filming>,
    preview: Arc<AtomicBool>,
}

/// Something of ours ended without being asked to.
pub(crate) enum Stopped {
    Share,
    Camera(String),
    TooSlow,
}

/// Opens the sound hardware with the person's choices.
pub(crate) fn open_audio(opts: &Options) -> Result<Option<PlatformAudio>, String> {
    if !opts.devices { return Ok(None) }
    let a = PlatformAudio::new().map_err(|e| format!("Couldn't open the sound system: {e}"))?;
    webrtc_sys::capture_filter::set_options(opts.echo_cancellation, opts.auto_gain, opts.noise == Noise::Basic);
    mic::set(opts.noise);
    // Sound chips' own processing varies too much between devices, so it's kept off.
    let _ = a.configure_audio_processing(AudioProcessingOptions { echo_cancellation: false, noise_suppression: false, auto_gain_control: false, prefer_hardware_processing: false });
    if let Some(d) = a.recording_devices().find(|d| !opts.mic.is_empty() && d.name == opts.mic) { let _ = a.set_recording_device(&d.id); }
    if let Some(d) = a.playout_devices().find(|d| !opts.speaker.is_empty() && d.name == opts.speaker) { let _ = a.set_playout_device(&d.id); }
    Ok(Some(a))
}

impl Media {
    /// Listening still works when speaking doesn't, so that error comes back separately.
    pub async fn new(out: Out, audio: Option<PlatformAudio>, opts: Options, tx: UnboundedSender<Event>) -> (Self, Result<(), String>) {
        let mut m = Media { out, muted: opts.mute || opts.deaf, noise: opts.noise, opts, tx, audio, mic: None, sharing: None, filming: None, preview: Arc::new(AtomicBool::new(true)) };
        let r = if m.opts.listen_only { Ok(()) } else { m.speak().await };
        (m, r)
    }

    async fn speak(&mut self) -> Result<(), String> {
        let Some(a) = &self.audio else { return Ok(()) };
        let o = TrackPublishOptions { source: TrackSource::Microphone, audio_encoding: Some(AudioEncoding { max_bitrate: 64_000 }), ..Default::default() };
        self.mic = Some(self.out.audio(a.rtc_source(), self.muted, o).await?);
        Ok(())
    }

    fn say(&self, e: Event) { let _ = self.tx.send(e); }

    pub fn muted(&self) -> bool { self.muted || self.mic.is_none() }

    /// Gives back commands that aren't about what we send.
    pub async fn handle(&mut self, c: Cmd) -> Option<Cmd> {
        match c {
            Cmd::Mute(on) => {
                self.muted = on;
                if let Some((_, Some(m))) = &self.mic { if on { m.mute() } else { m.unmute() } }
                if let Out::Mesh(l) = &self.out { l.mute(on) }
            }
            // From listening to speaking on a stage, or back.
            Cmd::Talk(on) => match (on, self.mic.take()) {
                (true, None) => if let Err(e) = self.speak().await { self.say(Event::Problem(format!("The others can't hear you: {e}"))) },
                (false, Some((s, _))) => { self.out.drop(s).await; self.stop_pictures().await }
                (_, m) => self.mic = m,
            },
            Cmd::Noise(n) => {
                mic::set(n);
                // WebRTC's own filter is fixed when the track is made.
                if (n == Noise::Basic) != (self.noise == Noise::Basic) {
                    webrtc_sys::capture_filter::set_options(self.opts.echo_cancellation, self.opts.auto_gain, n == Noise::Basic);
                    if let Some((s, _)) = self.mic.take() {
                        self.out.drop(s).await;
                        if let Err(e) = self.speak().await { self.say(Event::Problem(e)) }
                    }
                }
                self.noise = n;
            }
            Cmd::Camera(id) => {
                if let Some(f) = self.filming.take() { f.stop(&self.out).await }
                let r = match id { Some(id) => camera::Filming::start(&self.out, id, self.preview.clone(), self.tx.clone()).await.map(Some), None => Ok(None) };
                match r {
                    Ok(f) => { self.filming = f; self.say(Event::Filming(self.filming.is_some())) }
                    Err(e) => { self.say(Event::Filming(false)); self.say(Event::Problem(e)) }
                }
            }
            Cmd::Share(None) => if let Some(s) = self.sharing.take() { s.stop(&self.out).await; self.say(Event::Sharing(false)) },
            Cmd::Share(Some(src)) => {
                if let Some(s) = self.sharing.take() { s.stop(&self.out).await }
                match share::Sharing::start(&self.out, src, &self.opts).await {
                    Ok(s) => { self.sharing = Some(s); self.say(Event::Sharing(true)) }
                    Err(e) => { self.say(Event::Sharing(false)); self.say(Event::Problem(e)) }
                }
            }
            Cmd::Video(on) => { self.preview.store(on, Ordering::Relaxed); return Some(c) }
            c => return Some(c),
        }
        None
    }

    /// Waits for something to end by itself. Safe to cancel.
    pub async fn stopped(&mut self) -> Stopped {
        let slow = self.noise == Noise::Strong;
        tokio::select! {
            // The shared window closed, or Android's own Stop button was pressed.
            _ = share::ended(&mut self.sharing) => Stopped::Share,
            why = camera::ended(&mut self.filming) => Stopped::Camera(why),
            _ = async { loop { tokio::time::sleep(Duration::from_secs(5)).await; if mic::too_slow() { break } } }, if slow => Stopped::TooSlow,
        }
    }

    pub async fn react(&mut self, s: Stopped) {
        match s {
            Stopped::Share => { if let Some(s) = self.sharing.take() { s.stop(&self.out).await } self.say(Event::Sharing(false)) }
            Stopped::Camera(why) => {
                if let Some(f) = self.filming.take() { f.stop(&self.out).await }
                self.say(Event::Filming(false));
                if !why.is_empty() { self.say(Event::Problem(why)) }
            }
            Stopped::TooSlow => { self.noise = Noise::Light; self.say(Event::Problem("Strong noise cancelling is too much for this device, so Light is on".into())) }
        }
    }

    async fn stop_pictures(&mut self) {
        if let Some(s) = self.sharing.take() { s.stop(&self.out).await; self.say(Event::Sharing(false)) }
        if let Some(f) = self.filming.take() { f.stop(&self.out).await; self.say(Event::Filming(false)) }
    }

    pub async fn close(mut self) -> Option<PlatformAudio> {
        self.stop_pictures().await;
        if self.audio.is_some() { mic::stop() }
        self.audio
    }
}
