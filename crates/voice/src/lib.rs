//! Voice, video and screen sharing over LiveKit, which both networks use.

mod camera;
mod check;
mod formats;
mod media;
mod mesh;
mod mic;
mod packets;
mod share;
#[cfg(target_os = "linux")]
mod sound_linux;

#[cfg(target_os = "android")]
pub use share::android;
#[cfg(target_os = "android")]
pub use camera::{android_frame, android_lost};
pub use camera::{cameras, Camera, PATTERN};
pub use mesh::Direct;
pub use packets::{Ear, Line, Packet};
pub use check::{Check, CheckEvent};
pub use mic::{door, meter as mic_meter, press, Kind, Noise};
pub use share::{sources, Source, SourceKind};

use futures_util::StreamExt;
use livekit::{
    e2ee::{key_provider::{KeyProvider, KeyProviderOptions}, E2eeOptions, EncryptionType},
    options::VideoEncoding,
    DisconnectReason,
    prelude::*,
    webrtc::{native::yuv_helper, video_frame::VideoRotation, video_track::RtcVideoTrack, video_stream::native::NativeVideoStream},
};
use media::{Media, Out};
use std::{collections::{HashMap, HashSet, VecDeque}, sync::{Arc, Mutex}, time::{Duration, Instant}};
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
    /// The most pixels a picture may have, screen or camera. 0 is no limit.
    pub max_pixels: u32,
    /// In the audience of a stage, where nothing may be sent.
    pub listen_only: bool,
    /// Off in tests, where there is no sound hardware.
    pub devices: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options { mute: false, deaf: false, noise: Noise::default(), echo_cancellation: true, auto_gain: true, mic: String::new(), speaker: String::new(), share_fps: 30, share_height: 1080, share_audio: true, max_pixels: 0, listen_only: false, devices: true }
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
    /// The noise filter was too much for this device, so an easier one took over.
    Eased(Noise),
    Problem(String),
    /// Direct calls only: pass this to the other person's connection.
    Signal { to: String, data: serde_json::Value },
}

enum Cmd {
    Mute(bool),
    Deaf(bool),
    Watch(String, Feed, bool),
    Silence(String, bool),
    /// Someone's voice, or the sound of their screen.
    Volume(String, bool, f32),
    Loud(f32),
    Video(bool),
    Noise(Noise),
    Share(Option<Source>),
    Camera(Option<String>),
    Talk(bool),
    Roster(Vec<(String, String)>),
    Signal { from: String, user: String, data: serde_json::Value },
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
    /// Connects straight to each person instead of through a server.
    pub fn direct(d: Direct, opts: Options) -> (Voice, UnboundedReceiver<Event>) {
        let (cmd, rx) = unbounded_channel();
        let (tx, events) = unbounded_channel();
        tokio::spawn(async move {
            let end = mesh::run(d, opts, rx, tx.clone()).await;
            let _ = tx.send(Event::Ended(end.err()));
        });
        (Voice { cmd }, events)
    }
    /// For networks whose plugin carries the sound itself.
    pub fn packets(line: Line, opts: Options) -> (Voice, UnboundedReceiver<Event>) {
        let (cmd, rx) = unbounded_channel();
        let (tx, events) = unbounded_channel();
        tokio::spawn(async move {
            let end = packets::run(line, opts, rx, tx.clone()).await;
            let _ = tx.send(Event::Ended(end.err()));
        });
        (Voice { cmd }, events)
    }
    /// Everyone else in a direct call, as `(connection, user)`.
    pub fn roster(&self, r: Vec<(String, String)>) { let _ = self.cmd.send(Cmd::Roster(r)); }
    pub fn signal(&self, from: String, user: String, data: serde_json::Value) { let _ = self.cmd.send(Cmd::Signal { from, user, data }); }
    /// Whether we may speak, on a stage.
    pub fn talk(&self, on: bool) { let _ = self.cmd.send(Cmd::Talk(on)); }
    pub fn mute(&self, on: bool) { let _ = self.cmd.send(Cmd::Mute(on)); }
    pub fn deaf(&self, on: bool) { let _ = self.cmd.send(Cmd::Deaf(on)); }
    pub fn watch(&self, user: &str, feed: Feed, on: bool) { let _ = self.cmd.send(Cmd::Watch(user.into(), feed, on)); }
    /// Mutes one person for us only.
    pub fn silence(&self, user: &str, on: bool) { let _ = self.cmd.send(Cmd::Silence(user.into(), on)); }
    /// How loud someone's voice is for us, or their screen: 1 is as it comes.
    pub fn volume(&self, user: &str, screen: bool, v: f32) { let _ = self.cmd.send(Cmd::Volume(user.into(), screen, v)); }
    /// The same for everyone together, on top of that.
    pub fn loud(&self, v: f32) { let _ = self.cmd.send(Cmd::Loud(v)); }
    /// Off while no video is on screen: the server stops sending it.
    pub fn show_video(&self, on: bool) { let _ = self.cmd.send(Cmd::Video(on)); }
    pub fn noise(&self, n: Noise) { let _ = self.cmd.send(Cmd::Noise(n)); }
    pub fn share(&self, what: Option<Source>) { let _ = self.cmd.send(Cmd::Share(what)); }
    /// A camera's ID, empty for the first one, or `None` to turn it off.
    pub fn camera(&self, id: Option<String>) { let _ = self.cmd.send(Cmd::Camera(id)); }
    pub fn leave(&self) { let _ = self.cmd.send(Cmd::Leave); }
}

/// Why a call can't start with the proxy or network interface chosen now.
pub fn blocked() -> Option<String> {
    let r = rl_net::route();
    if r.proxy.is_some() && !r.calls_outside { return Some("Calls can't go through a proxy, so they're off while one is in use. You can allow them outside it in Settings, Proxy, Tor and VPN.".into()) }
    if !r.interface.is_empty() && !rl_net::interfaces().iter().any(|i| i.name == r.interface && !i.ips.is_empty()) { return Some(format!("{} isn't connected, so calls are off", r.interface)) }
    None
}

/// Keeps the call's sockets on the chosen interface for as long as this lives.
pub(crate) struct Confined(tokio::task::JoinHandle<()>);
impl Drop for Confined { fn drop(&mut self) { self.0.abort() } }

pub(crate) fn confine() -> Result<Confined, String> {
    if let Some(m) = blocked() { return Err(m) }
    let set = || {
        let name = rl_net::route().interface.clone();
        if name.is_empty() { return webrtc_sys::capture_filter::set_interface(None) }
        // Gone means no addresses, and then no network at all.
        let f = rl_net::interfaces().into_iter().find(|i| i.name == name).unwrap_or_default();
        webrtc_sys::capture_filter::set_interface(Some((&name, &f.ips, f.handle)));
    };
    set();
    // A VPN can come back with another address.
    Ok(Confined(tokio::spawn(async move { loop { tokio::time::sleep(Duration::from_secs(3)).await; set() } })))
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

/// How loud everyone should be.
pub(crate) struct Levels { all: f32, each: HashMap<(String, bool), f32> }
impl Default for Levels { fn default() -> Self { Levels { all: 1.0, each: HashMap::new() } } }
impl Levels {
    fn set(&mut self, user: String, screen: bool, v: f32) { if v == 1.0 { self.each.remove(&(user, screen)); } else { self.each.insert((user, screen), v); } }
    fn of(&self, user: &str, screen: bool) -> f32 { self.all * self.each.get(&(user.to_string(), screen)).copied().unwrap_or(1.0) }
}

/// Switches someone's sound on or off, and sets how loud it is.
fn play(t: &livekit::webrtc::audio_track::RtcAudioTrack, on: bool, volume: f32) {
    webrtc_sys::capture_filter::next_volume(volume);
    t.set_enabled(on);
}

struct Shared {
    levels: Levels,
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

async fn run(url: String, token: String, key: Option<String>, mut opts: Options, mut cmds: UnboundedReceiver<Cmd>, tx: UnboundedSender<Event>) -> Result<(), String> {
    let mut ro = RoomOptions::default();
    // Screens are only downloaded when someone opens them.
    ro.auto_subscribe = false;
    ro.adaptive_stream = false;
    ro.dynacast = true;
    if let Some(k) = key {
        ro.encryption = Some(E2eeOptions { encryption_type: EncryptionType::Gcm, key_provider: KeyProvider::with_shared_key(KeyProviderOptions::default(), k.into_bytes()) });
    }
    let audio = media::open_audio(&opts)?;
    let _confined = confine()?;
    // The call library opens its own connection to the server, and reads proxy settings of its own.
    let (url, _tunnel) = rl_net::tunnel(&url, "call").await.map_err(|e| e.to_string())?;
    let connect = Room::connect(&url, &token, ro);
    tokio::pin!(connect);
    // Buttons work while connecting. Muting has to count before the microphone is first sent.
    let mut early = VecDeque::new();
    let (room, mut events) = loop {
        tokio::select! {
            r = &mut connect => break r.map_err(|e| format!("Couldn't connect to voice: {e}"))?,
            c = cmds.recv() => match c {
                Some(Cmd::Leave) | None => return Ok(()),
                Some(Cmd::Mute(on)) => opts.mute = on,
                Some(Cmd::Deaf(on)) => { opts.deaf = on; early.push_back(Cmd::Deaf(on)) }
                Some(c) => early.push_back(c),
            },
        }
    };
    let deaf = opts.deaf;
    let (mut media, mic) = Media::new(Out::Room(room.local_participant()), audio, opts, tx.clone()).await;
    let _ = tx.send(Event::Connected { mic });

    let st = Arc::new(Mutex::new(Shared { levels: Levels::default(), deaf, silenced: HashSet::new(), watching: HashSet::new(), video: true }));
    let mut readers: HashMap<TrackSid, tokio::task::JoinHandle<()>> = HashMap::new();
    let mut speaking: Vec<String> = vec![];

    let asked = Mutex::new(HashSet::new());
    let consider = |user: &str, p: &RemoteTrackPublication, tx: &UnboundedSender<Event>| {
        if let Some(f) = feed_of(p.source()) { let _ = tx.send(Event::FeedOn(user.into(), f)); }
        let want = st.lock().unwrap().wants(user, p);
        ask(&asked, p, want);
    };
    for p in room.remote_participants().values() {
        for t in p.track_publications().values() { consider(user_of(p.identity().as_str()), t, &tx) }
    }

    formats::announce(&room);
    let result = loop {
        tokio::select! {
            c = async { match early.pop_front() { Some(c) => Some(c), None => cmds.recv().await } } => match match c { Some(c) => media.handle(c).await, None => Some(Cmd::Leave) } {
                Some(Cmd::Leave) => break Ok(()),
                Some(Cmd::Deaf(on)) => { st.lock().unwrap().deaf = on; hearing(&room, &st) }
                Some(Cmd::Silence(u, on)) => {
                    { let mut s = st.lock().unwrap(); if on { s.silenced.insert(u) } else { s.silenced.remove(&u) }; }
                    hearing(&room, &st)
                }
                Some(Cmd::Volume(u, screen, v)) => { st.lock().unwrap().levels.set(u, screen, v); hearing(&room, &st) }
                Some(Cmd::Loud(v)) => { st.lock().unwrap().levels.all = v; hearing(&room, &st) }
                Some(Cmd::Watch(u, f, on)) => {
                    { let mut s = st.lock().unwrap(); let k = (u.clone(), f); if on { s.watching.insert(k) } else { s.watching.remove(&k) }; }
                    for p in room.remote_participants().values().filter(|p| user_of(p.identity().as_str()) == u) {
                        for t in p.track_publications().values() { let want = st.lock().unwrap().wants(&u, t); ask(&asked, t, want) }
                    }
                }
                Some(Cmd::Video(on)) => {
                    st.lock().unwrap().video = on;
                    for p in room.remote_participants().values() {
                        for t in p.track_publications().values().filter(|t| feed_of(t.source()).is_some() && t.is_subscribed()) { t.set_enabled(on) }
                    }
                }
                // Already done by `media`, or only for direct calls.
                _ => {}
            },
            e = media.stopped() => media.react(e).await,
            e = events.recv() => match e {
                None => break Err("The voice connection closed".into()),
                Some(RoomEvent::TrackPublished { publication, participant }) => consider(user_of(participant.identity().as_str()), &publication, &tx),
                Some(RoomEvent::TrackUnpublished { publication, participant }) => { asked.lock().unwrap().remove(&publication.sid()); gone(user_of(participant.identity().as_str()), publication.source(), &tx, &st) }
                Some(RoomEvent::ParticipantDisconnected(p)) => {
                    let u = user_of(p.identity().as_str()).to_string();
                    for f in [TrackSource::Camera, TrackSource::Screenshare] { gone(&u, f, &tx, &st) }
                }
                Some(RoomEvent::TrackSubscribed { track, publication, participant }) => {
                    let user = user_of(participant.identity().as_str()).to_string();
                    match track {
                        RemoteTrack::Audio(a) => { let s = st.lock().unwrap(); play(&a.rtc_track(), s.hears(&user), s.levels.of(&user, publication.source() == TrackSource::ScreenshareAudio)) }
                        RemoteTrack::Video(v) => if let Some(f) = feed_of(publication.source()) {
                            if !st.lock().unwrap().video { publication.set_enabled(false) }
                            readers.insert(publication.sid(), tokio::spawn(read(v.rtc_track(), user, f, tx.clone())));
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
                // Newcomers haven't heard it yet.
                Some(RoomEvent::ParticipantConnected(_)) => formats::announce(&room),
                Some(RoomEvent::Reconnected) => { formats::announce(&room); let _ = tx.send(Event::Connected { mic: Ok(()) }); }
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
    let audio = media.close().await;
    readers.into_values().for_each(|r| r.abort());
    let _ = room.close().await;
    drop(audio);
    result
}

/// Asks for a track, or stops it, only when that changes something. Requests are sent side by side, so a
/// needless "no" can overtake the "yes" after it, and the picture never comes.
fn ask(asked: &Mutex<HashSet<TrackSid>>, p: &RemoteTrackPublication, want: bool) {
    let mut a = asked.lock().unwrap();
    let changed = if want { a.insert(p.sid()) } else { a.remove(&p.sid()) };
    if changed { p.set_subscribed(want) }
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
        let id = p.identity();
        let user = user_of(id.as_str());
        let on = s.hears(user);
        for t in p.track_publications().values() {
            if let Some(RemoteTrack::Audio(a)) = t.track() { play(&a.rtc_track(), on, s.levels.of(user, t.source() == TrackSource::ScreenshareAudio)) }
        }
    }
}

/// Decodes to RGBA for the UI. Frames beyond what a screen needs are dropped before converting.
async fn read(track: RtcVideoTrack, user: String, feed: Feed, tx: UnboundedSender<Event>) {
    let mut s = NativeVideoStream::new(track);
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
