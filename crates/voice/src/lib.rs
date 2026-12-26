//! Voice, video and screen sharing over LiveKit, which both networks use.

mod camera;
mod mic;
mod share;
#[cfg(target_os = "linux")]
mod sound_linux;

#[cfg(target_os = "android")]
pub use share::android;
#[cfg(target_os = "android")]
pub use camera::{android_frame, android_lost};
pub use camera::{cameras, Camera, PATTERN};
pub use mic::{level as mic_level, Noise};
pub use share::{sources, Source, SourceKind};

use futures_util::StreamExt;
use livekit::{
    e2ee::{key_provider::{KeyProvider, KeyProviderOptions}, E2eeOptions, EncryptionType},
    options::{AudioEncoding, TrackPublishOptions, VideoEncoding},
    DisconnectReason,
    prelude::*,
    webrtc::{native::yuv_helper, video_frame::VideoRotation, video_stream::native::NativeVideoStream},
};
use std::{collections::{HashMap, HashSet}, sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex}, time::{Duration, Instant}};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

#[derive(Clone, Debug)]
pub struct Options {
    pub mute: bool,
    pub deaf: bool,
    pub noise: Noise,
    pub echo_cancellation: bool,
    pub auto_gain: bool,
    /// Device names; empty for the system default.
    pub mic: String,
    pub speaker: String,
    pub share_fps: u32,
    pub share_height: u32,
    pub share_audio: bool,
    /// Off in tests, where there is no sound hardware.
    pub devices: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { mute: false, deaf: false, noise: Noise::Light, echo_cancellation: true, auto_gain: true, mic: String::new(), speaker: String::new(), share_fps: 30, share_height: 1080, share_audio: true, devices: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Feed {
    Camera,
    Screen,
}

/// One picture, RGBA.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub enum Event {
    Connected { mic: Result<(), String> },
    Reconnecting,
    Ended(Option<String>),
    Speaking(Vec<String>),
    /// Someone's camera or screen can be watched.
    FeedOn(String, Feed),
    FeedOff(String, Feed),
    Frame(String, Feed, Frame),
    Sharing(bool),
    /// Your own camera is on. Its picture comes as a `Frame` with an empty user.
    Filming(bool),
    Problem(String),
}

enum Cmd {
    Mute(bool),
    Deaf(bool),
    Watch(String, Feed, bool),
    Silence(String, bool),
    Video(bool),
    Noise(Noise),
    Share(Option<Source>),
    Camera(Option<String>),
    Leave,
}

#[derive(Clone)]
pub struct Voice {
    cmd: UnboundedSender<Cmd>,
}

impl Voice {
    /// Joins in the background. Needs a Tokio runtime.
    pub fn join(url: String, token: String, e2ee_key: Option<String>, opts: Options) -> (Voice, UnboundedReceiver<Event>) {
        let (cmd, rx) = unbounded_channel();
        let (tx, events) = unbounded_channel();
        tokio::spawn(async move {
            let end = run(url, token, e2ee_key, opts, rx, tx.clone()).await;
            let _ = tx.send(Event::Ended(end.err()));
        });
        (Voice { cmd }, events)
    }
    pub fn mute(&self, on: bool) { let _ = self.cmd.send(Cmd::Mute(on)); }
    pub fn deaf(&self, on: bool) { let _ = self.cmd.send(Cmd::Deaf(on)); }
    pub fn watch(&self, user: &str, feed: Feed, on: bool) { let _ = self.cmd.send(Cmd::Watch(user.into(), feed, on)); }
    /// Mutes one person for us only.
    pub fn silence(&self, user: &str, on: bool) { let _ = self.cmd.send(Cmd::Silence(user.into(), on)); }
    /// Off while no video is on screen: the server stops sending it.
    pub fn show_video(&self, on: bool) { let _ = self.cmd.send(Cmd::Video(on)); }
    pub fn noise(&self, n: Noise) { let _ = self.cmd.send(Cmd::Noise(n)); }
    pub fn share(&self, what: Option<Source>) { let _ = self.cmd.send(Cmd::Share(what)); }
    /// A camera's ID, empty for the first one, or `None` to turn it off.
    pub fn camera(&self, id: Option<String>) { let _ = self.cmd.send(Cmd::Camera(id)); }
    pub fn leave(&self) { let _ = self.cmd.send(Cmd::Leave); }
}

/// LiveKit identity to user ID: `user_ID_CONNECTION` and `m:ID` on Fluxer, the bare ID on Stoat.
pub fn user_of(identity: &str) -> &str {
    if let Some(r) = identity.strip_prefix("user_") {
        return r.split('_').next().unwrap_or(r);
    }
    identity.strip_prefix("m:").unwrap_or(identity)
}

fn feed_of(s: TrackSource) -> Option<Feed> {
    match s {
        TrackSource::Camera => Some(Feed::Camera),
        TrackSource::Screenshare => Some(Feed::Screen),
        _ => None,
    }
}

/// Microphone and speaker names, for the settings page.
pub fn devices() -> (Vec<String>, Vec<String>) {
    match PlatformAudio::new() {
        Ok(a) => (a.recording_devices().map(|d| d.name).collect(), a.playout_devices().map(|d| d.name).collect()),
        Err(_) => (vec![], vec![]),
    }
}

struct Shared {
    deaf: bool,
    silenced: HashSet<String>,
    /// Screens someone chose to watch. Their sound comes with them.
    watching: HashSet<(String, Feed)>,
    video: bool,
}

impl Shared {
    fn wants(&self, user: &str, p: &RemoteTrackPublication) -> bool {
        match p.source() {
            TrackSource::ScreenshareAudio => self.watching.contains(&(user.to_string(), Feed::Screen)),
            s => match feed_of(s) { Some(f) => self.watching.contains(&(user.to_string(), f)), None => true },
        }
    }
    fn hears(&self, user: &str) -> bool {
        !self.deaf && !self.silenced.contains(user)
    }
}

async fn run(url: String, token: String, key: Option<String>, opts: Options, mut cmds: UnboundedReceiver<Cmd>, tx: UnboundedSender<Event>) -> Result<(), String> {
    let mut ro = RoomOptions::default();
    // Screens are only downloaded when someone opens them.
    ro.auto_subscribe = false;
    ro.adaptive_stream = false;
    ro.dynacast = true;
    if let Some(k) = key {
        ro.encryption = Some(E2eeOptions { encryption_type: EncryptionType::Gcm, key_provider: KeyProvider::with_shared_key(KeyProviderOptions::default(), k.into_bytes()) });
    }
    // Held for the whole call: dropping it closes the microphone and speakers.
    let audio = if opts.devices { Some(PlatformAudio::new().map_err(|e| format!("Couldn't open the sound system: {e}"))?) } else { None };
    if let Some(a) = &audio {
        webrtc_sys::capture_filter::set_options(opts.echo_cancellation, opts.auto_gain, opts.noise == Noise::Basic);
        mic::set(opts.noise);
        // Sound chips' own processing varies too much between devices, so it's kept off.
        let _ = a.configure_audio_processing(AudioProcessingOptions { echo_cancellation: false, noise_suppression: false, auto_gain_control: false, prefer_hardware_processing: false });
        if let Some(d) = a.recording_devices().find(|d| !opts.mic.is_empty() && d.name == opts.mic) { let _ = a.set_recording_device(&d.id); }
        if let Some(d) = a.playout_devices().find(|d| !opts.speaker.is_empty() && d.name == opts.speaker) { let _ = a.set_playout_device(&d.id); }
    }
    let connect = Room::connect(&url, &token, ro);
    tokio::pin!(connect);
    let (room, mut events) = loop {
        tokio::select! {
            r = &mut connect => break r.map_err(|e| format!("Couldn't connect to voice: {e}"))?,
            c = cmds.recv() => if matches!(c, Some(Cmd::Leave) | None) { return Ok(()) },
        }
    };
    let me = room.local_participant();
    let mut muted = opts.mute || opts.deaf;
    let mut mic: Option<LocalAudioTrack> = None;
    let mic_state = match &audio {
        // Listening still works when speaking doesn't.
        Some(a) => {
            match speak(&me, a, muted).await {
                Ok(t) => { mic = Some(t); Ok(()) }
                Err(e) => Err(e),
            }
        }
        None => Ok(()),
    };
    let _ = tx.send(Event::Connected { mic: mic_state });

    let st = Arc::new(Mutex::new(Shared { deaf: opts.deaf, silenced: HashSet::new(), watching: HashSet::new(), video: true }));
    let mut readers: HashMap<TrackSid, tokio::task::JoinHandle<()>> = HashMap::new();
    let mut sharing: Option<share::Sharing> = None;
    let mut filming: Option<camera::Filming> = None;
    let preview = Arc::new(AtomicBool::new(true));
    let mut speaking: Vec<String> = vec![];
    let mut noise = opts.noise;
    let mut check = tokio::time::interval(Duration::from_secs(5));

    let consider = |user: &str, p: &RemoteTrackPublication, tx: &UnboundedSender<Event>| {
        if let Some(f) = feed_of(p.source()) { let _ = tx.send(Event::FeedOn(user.into(), f)); }
        let want = st.lock().unwrap().wants(user, p);
        p.set_subscribed(want);
    };
    for p in room.remote_participants().values() {
        for t in p.track_publications().values() { consider(user_of(p.identity().as_str()), t, &tx) }
    }

    let result = loop {
        tokio::select! {
            c = cmds.recv() => match c {
                None | Some(Cmd::Leave) => break Ok(()),
                Some(Cmd::Mute(on)) => {
                    muted = on;
                    if let Some(m) = &mic { if muted { m.mute() } else { m.unmute() } }
                }
                Some(Cmd::Deaf(on)) => { st.lock().unwrap().deaf = on; hearing(&room, &st) }
                Some(Cmd::Silence(u, on)) => {
                    { let mut s = st.lock().unwrap(); if on { s.silenced.insert(u) } else { s.silenced.remove(&u) }; }
                    hearing(&room, &st)
                }
                Some(Cmd::Watch(u, f, on)) => {
                    { let mut s = st.lock().unwrap(); let k = (u.clone(), f); if on { s.watching.insert(k) } else { s.watching.remove(&k) }; }
                    for p in room.remote_participants().values().filter(|p| user_of(p.identity().as_str()) == u) {
                        for t in p.track_publications().values() { t.set_subscribed(st.lock().unwrap().wants(&u, t)) }
                    }
                }
                Some(Cmd::Video(on)) => {
                    st.lock().unwrap().video = on;
                    preview.store(on, Ordering::Relaxed);
                    for p in room.remote_participants().values() {
                        for t in p.track_publications().values().filter(|t| feed_of(t.source()).is_some() && t.is_subscribed()) { t.set_enabled(on) }
                    }
                }
                Some(Cmd::Noise(n)) => {
                    mic::set(n);
                    // WebRTC's own filter is fixed when the track is made.
                    if (n == Noise::Basic) != (noise == Noise::Basic) {
                        webrtc_sys::capture_filter::set_options(opts.echo_cancellation, opts.auto_gain, n == Noise::Basic);
                        if let (Some(a), Some(old)) = (&audio, mic.take()) {
                            let _ = me.unpublish_track(&old.sid()).await;
                            match speak(&me, a, muted).await { Ok(t) => mic = Some(t), Err(e) => { let _ = tx.send(Event::Problem(e)); } }
                        }
                    }
                    noise = n;
                }
                Some(Cmd::Camera(id)) => {
                    if let Some(f) = filming.take() { f.stop(&me).await }
                    let r = match id { Some(id) => camera::Filming::start(&me, id, preview.clone(), tx.clone()).await.map(Some), None => Ok(None) };
                    match r {
                        Ok(f) => { filming = f; let _ = tx.send(Event::Filming(filming.is_some())); }
                        Err(e) => { let _ = tx.send(Event::Filming(false)); let _ = tx.send(Event::Problem(e)); }
                    }
                }
                Some(Cmd::Share(None)) => if let Some(s) = sharing.take() { s.stop(&me).await; let _ = tx.send(Event::Sharing(false)); },
                Some(Cmd::Share(Some(src))) => {
                    if let Some(s) = sharing.take() { s.stop(&me).await }
                    match share::Sharing::start(&me, src, &opts).await {
                        Ok(s) => { sharing = Some(s); let _ = tx.send(Event::Sharing(true)); }
                        Err(e) => { let _ = tx.send(Event::Sharing(false)); let _ = tx.send(Event::Problem(e)); }
                    }
                }
            },
            why = camera::ended(&mut filming), if filming.is_some() => {
                if let Some(f) = filming.take() { f.stop(&me).await }
                let _ = tx.send(Event::Filming(false));
                if !why.is_empty() { let _ = tx.send(Event::Problem(why)); }
            }
            _ = check.tick(), if noise == Noise::Strong => if mic::too_slow() {
                noise = Noise::Light;
                let _ = tx.send(Event::Problem("Strong noise cancelling is too much for this device, so Light is on".into()));
            },
            // The shared window closed, or Android's own Stop button was pressed.
            _ = share::ended(&mut sharing), if sharing.is_some() => {
                if let Some(s) = sharing.take() { s.stop(&me).await }
                let _ = tx.send(Event::Sharing(false));
            }
            e = events.recv() => match e {
                None => break Err("The voice connection closed".into()),
                Some(RoomEvent::TrackPublished { publication, participant }) => consider(user_of(participant.identity().as_str()), &publication, &tx),
                Some(RoomEvent::TrackUnpublished { publication, participant }) => gone(user_of(participant.identity().as_str()), publication.source(), &tx, &st),
                Some(RoomEvent::ParticipantDisconnected(p)) => {
                    let u = user_of(p.identity().as_str()).to_string();
                    for f in [TrackSource::Camera, TrackSource::Screenshare] { gone(&u, f, &tx, &st) }
                }
                Some(RoomEvent::TrackSubscribed { track, publication, participant }) => {
                    let user = user_of(participant.identity().as_str()).to_string();
                    match track {
                        RemoteTrack::Audio(a) => if st.lock().unwrap().hears(&user) { a.enable() } else { a.disable() },
                        RemoteTrack::Video(v) => if let Some(f) = feed_of(publication.source()) {
                            if !st.lock().unwrap().video { publication.set_enabled(false) }
                            readers.insert(publication.sid(), tokio::spawn(read(v, user, f, tx.clone())));
                        }
                    }
                }
                Some(RoomEvent::TrackUnsubscribed { publication, .. }) => if let Some(r) = readers.remove(&publication.sid()) { r.abort() },
                Some(RoomEvent::ActiveSpeakersChanged { speakers }) => {
                    let mut now: Vec<String> = speakers.iter().map(|p| user_of(p.identity().as_str()).to_string()).collect();
                    now.sort();
                    now.dedup();
                    if now != speaking { speaking = now.clone(); let _ = tx.send(Event::Speaking(now)); }
                }
                Some(RoomEvent::Reconnecting) => { let _ = tx.send(Event::Reconnecting); }
                Some(RoomEvent::Reconnected) => { let _ = tx.send(Event::Connected { mic: Ok(()) }); }
                Some(RoomEvent::Disconnected { reason }) => break match reason {
                    DisconnectReason::ClientInitiated => Ok(()),
                    DisconnectReason::DuplicateIdentity => Err("You joined this call from another device".into()),
                    DisconnectReason::ParticipantRemoved => Err("You were disconnected from the call".into()),
                    DisconnectReason::RoomDeleted | DisconnectReason::RoomClosed => Err("The call ended".into()),
                    _ => Err("The voice connection was lost".into()),
                },
                _ => {}
            },
        }
    };
    if let Some(s) = sharing.take() { s.stop(&me).await }
    if let Some(f) = filming.take() { f.stop(&me).await }
    readers.into_values().for_each(|r| r.abort());
    let _ = room.close().await;
    if audio.is_some() { mic::stop() }
    drop(audio);
    result
}

async fn speak(me: &LocalParticipant, a: &PlatformAudio, muted: bool) -> Result<LocalAudioTrack, String> {
    let t = LocalAudioTrack::create_audio_track("microphone", a.rtc_source());
    if muted { t.mute() }
    let o = TrackPublishOptions { source: TrackSource::Microphone, audio_encoding: Some(AudioEncoding { max_bitrate: 64_000 }), ..Default::default() };
    me.publish_track(LocalTrack::Audio(t.clone()), o).await.map(|_| t).map_err(|e| e.to_string())
}

fn gone(user: &str, source: TrackSource, tx: &UnboundedSender<Event>, st: &Mutex<Shared>) {
    if let Some(f) = feed_of(source) {
        st.lock().unwrap().watching.remove(&(user.to_string(), f));
        let _ = tx.send(Event::FeedOff(user.into(), f));
    }
}

fn hearing(room: &Room, st: &Mutex<Shared>) {
    let s = st.lock().unwrap();
    for p in room.remote_participants().values() {
        let on = s.hears(user_of(p.identity().as_str()));
        for t in p.track_publications().values() {
            if let Some(RemoteTrack::Audio(a)) = t.track() { if on { a.enable() } else { a.disable() } }
        }
    }
}

/// Decodes to RGBA for the UI. Frames beyond what a screen needs are dropped before converting.
async fn read(track: RemoteVideoTrack, user: String, feed: Feed, tx: UnboundedSender<Event>) {
    let mut s = NativeVideoStream::new(track.rtc_track());
    let mut last = Instant::now() - Duration::from_secs(1);
    while let Some(f) = s.next().await {
        if last.elapsed() < Duration::from_millis(14) { continue }
        last = Instant::now();
        let mut b = f.buffer.to_i420();
        let (mut w, mut h) = (f.buffer.width(), f.buffer.height());
        // 1440p and up is shrunk: the picture is drawn smaller than that and copying it costs memory.
        if h > 1080 {
            w = (w * 1080 / h) & !1;
            h = 1080;
            b = b.scale(w as i32, h as i32);
        }
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        // libyuv names formats by word order, so its ABGR is RGBA in memory.
        let ((y, u, v), (sy, su, sv)) = (b.data(), b.strides());
        yuv_helper::i420_to_abgr(y, sy, u, su, v, sv, &mut rgba, w * 4, w as i32, h as i32);
        if tx.send(Event::Frame(user.clone(), feed, turn(Frame { width: w, height: h, rgba }, f.rotation))).is_err() { return }
    }
}

/// Phones send their camera as the sensor sees it, with a note of how far to turn it.
pub(crate) fn turn(f: Frame, r: VideoRotation) -> Frame {
    let (w, h) = (f.width as usize, f.height as usize);
    let (src, _) = f.rgba.as_chunks::<4>();
    let mut out = vec![0u8; f.rgba.len()];
    let (dst, _) = out.as_chunks_mut::<4>();
    match r {
        VideoRotation::VideoRotation0 => return f,
        VideoRotation::VideoRotation180 => for (a, b) in dst.iter_mut().zip(src.iter().rev()) { *a = *b },
        VideoRotation::VideoRotation90 => for y in 0..h { for x in 0..w { dst[x * h + h - 1 - y] = src[y * w + x] } },
        VideoRotation::VideoRotation270 => for y in 0..h { for x in 0..w { dst[(w - 1 - x) * h + y] = src[y * w + x] } },
    }
    let (width, height) = if r == VideoRotation::VideoRotation180 { (f.width, f.height) } else { (f.height, f.width) };
    Frame { width, height, rgba: out }
}

pub(crate) fn share_encoding(height: u32, fps: u32) -> VideoEncoding {
    let bits = match height { 0..=720 => 2_500_000, 721..=1080 => 5_000_000, _ => 8_000_000 };
    VideoEncoding { max_bitrate: if fps > 30 { bits * 3 / 2 } else { bits }, max_framerate: fps as f64 }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn turning() {
        // 1 2 3 over 4 5 6
        let f = || Frame { width: 3, height: 2, rgba: (1..=6).flat_map(|n| [n; 4]).collect() };
        let t = |r| { let f = turn(f(), r); (f.width, f.rgba.iter().step_by(4).copied().collect::<Vec<_>>()) };
        assert_eq!(t(VideoRotation::VideoRotation90), (2, vec![4, 1, 5, 2, 6, 3]));
        assert_eq!(t(VideoRotation::VideoRotation180), (3, vec![6, 5, 4, 3, 2, 1]));
        assert_eq!(t(VideoRotation::VideoRotation270), (2, vec![3, 6, 2, 5, 1, 4]));
    }
    #[test]
    fn identities() {
        assert_eq!(user_of("user_123_abc"), "123");
        assert_eq!(user_of("m:123"), "123");
        assert_eq!(user_of("01H0000000000000000000000A"), "01H0000000000000000000000A");
    }
}
