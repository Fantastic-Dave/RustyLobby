//! Fluxer's direct calls: everyone has a WebRTC connection to everyone else, and no server hears them.
//!
//! The messages are the ones Fluxer's own app sends. Whoever has the lower connection ID offers. Every
//! connection has four slots in a fixed order, filled only with what the other side asks for.

use crate::{media::{open_audio, Media, Out}, mic, read, Cmd, Event, Feed, Options};
use livekit::{
    options::TrackPublishOptions,
    prelude::TrackSource,
    rtc_engine::lk_runtime::LkRuntime,
    webrtc::{
        audio_source::{native::NativeAudioSource, AudioSourceOptions, RtcAudioSource},
        ice_candidate::IceCandidate,
        media_stream_track::MediaStreamTrack,
        peer_connection::{AnswerOptions, OfferOptions, PeerConnection, PeerConnectionState as Link, SignalingState},
        peer_connection_factory::{native::PeerConnectionFactoryExt, IceServer, RtcConfiguration},
        rtp_transceiver::{RtpTransceiver, RtpTransceiverDirection, RtpTransceiverInit},
        session_description::{SdpType, SessionDescription},
        stats::RtcStats,
        video_source::{native::NativeVideoSource, VideoResolution},
        MediaType,
    },
};
use serde_json::{json, Value};
use std::{collections::{HashMap, HashSet, VecDeque}, sync::{Arc, Mutex}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use tokio::sync::{mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender}, Notify};

/// What the network gives us to start with.
#[derive(Clone, Debug)]
pub struct Direct {
    /// Our own connection ID.
    pub connection: String,
    pub stun: Vec<String>,
}

const SLOTS: [(&str, TrackSource, MediaType); 4] = [
    ("microphone", TrackSource::Microphone, MediaType::Audio),
    ("camera", TrackSource::Camera, MediaType::Video),
    ("screen_share", TrackSource::Screenshare, MediaType::Video),
    ("screen_share_audio", TrackSource::ScreenshareAudio, MediaType::Audio),
];
const MIC: usize = 0;
const CAMERA: usize = 1;
const SCREEN: usize = 2;
const SCREEN_SOUND: usize = 3;

const SETUP: Duration = Duration::from_secs(15);
const GRACE: Duration = Duration::from_secs(5);
const RESTART: Duration = Duration::from_secs(10);
/// Upload shared out between everyone watching, in bits per second.
const CAMERA_TOTAL: u64 = 4_000_000;
const SCREEN_TOTAL: u64 = 12_000_000;

struct Mine {
    track: MediaStreamTrack,
    muted: bool,
    bits: Option<u64>,
    fps: Option<f64>,
}

/// What we have to send. Shared with [`Out`], which fills it.
#[derive(Clone)]
pub(crate) struct Local {
    rt: Arc<LkRuntime>,
    slots: Arc<Mutex<[Option<Mine>; 4]>>,
    changed: Arc<Notify>,
}

fn slot(s: TrackSource) -> usize { SLOTS.iter().position(|x| x.1 == s).unwrap_or(MIC) }

impl Local {
    fn new() -> Self { Local { rt: LkRuntime::instance(), slots: Default::default(), changed: Default::default() } }

    fn set(&self, i: usize, m: Option<Mine>) {
        self.slots.lock().unwrap()[i] = m;
        self.changed.notify_one();
    }
    pub fn video(&self, source: NativeVideoSource, o: &TrackPublishOptions) {
        let e = o.video_encoding.as_ref();
        self.set(slot(o.source), Some(Mine { track: self.rt.pc_factory().create_video_track(SLOTS[slot(o.source)].0, source).into(), muted: false, bits: e.map(|e| e.max_bitrate), fps: e.map(|e| e.max_framerate) }));
    }
    pub fn audio(&self, source: RtcAudioSource, kind: TrackSource, muted: bool) {
        let f = self.rt.pc_factory();
        let t = match source { RtcAudioSource::Native(n) => f.create_audio_track(SLOTS[slot(kind)].0, n), _ => f.create_device_audio_track(SLOTS[slot(kind)].0) };
        t.set_enabled(!muted);
        self.set(slot(kind), Some(Mine { track: t.into(), muted, bits: None, fps: None }));
    }
    pub fn mute(&self, on: bool) {
        if let Some(m) = &mut self.slots.lock().unwrap()[MIC] { m.muted = on; m.track.set_enabled(!on); }
        self.changed.notify_one();
    }
    pub fn remove(&self, s: TrackSource) { self.set(slot(s), None) }
}

fn sid(connection: &str, i: usize) -> String { format!("TR_{connection}_{}", SLOTS[i].0) }

enum From {
    Ice(String, u64, Option<IceCandidate>),
    Link(String, u64, Link),
}

struct Pc {
    pc: PeerConnection,
    slots: Vec<RtpTransceiver>,
    /// Sits in the slot for the screen's sound while there is none. An empty sound slot gets the microphone from
    /// WebRTC, even a muted one, and keeps getting it once the screen's sound arrives. This source never says anything.
    hush: MediaStreamTrack,
}

impl Drop for Pc { fn drop(&mut self) { self.pc.close() } }

struct Peer {
    id: String,
    user: String,
    offers: bool,
    pc: Option<Pc>,
    round: u64,
    answered: bool,
    restarting: bool,
    failed: bool,
    up: bool,
    /// What to do when time runs out: give up, or try to recover.
    deadline: Option<(Instant, bool)>,
    has: [bool; 4],
    has_version: u64,
    wanted: HashSet<String>,
    wanted_version: u64,
    want: Vec<String>,
    readers: [Option<tokio::task::JoinHandle<()>>; 4],
}

impl Drop for Peer { fn drop(&mut self) { self.readers.iter().flatten().for_each(|r| r.abort()) } }

struct Mesh {
    me: String,
    config: RtcConfiguration,
    local: Local,
    tx: UnboundedSender<Event>,
    back: UnboundedSender<From>,
    peers: HashMap<String, Peer>,
    /// Signals from people whose arrival hasn't been announced yet.
    early: HashMap<String, VecDeque<(String, Value)>>,
    version: u64,
    tracks: Value,
    deaf: bool,
    video: bool,
    silenced: HashSet<String>,
    levels: crate::Levels,
    watching: HashSet<(String, Feed)>,
}

fn now_ms() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64) }

type Res = Result<(), String>;

pub(crate) async fn run(d: Direct, opts: Options, mut cmds: UnboundedReceiver<Cmd>, tx: UnboundedSender<Event>) -> Result<(), String> {
    let _confined = crate::confine()?;
    let audio = open_audio(&opts)?;
    let local = Local::new();
    let (back, mut news) = unbounded_channel();
    let v = now_ms();
    let mut config = RtcConfiguration::default();
    if !d.stun.is_empty() { config.ice_servers = vec![IceServer { urls: d.stun, username: String::new(), password: String::new() }] }
    let mut m = Mesh {
        me: d.connection, local: local.clone(), tx: tx.clone(), back, peers: HashMap::new(), early: HashMap::new(), version: v, tracks: json!({"t": "tracks", "v": v, "tracks": []}),
        config,
        deaf: opts.deaf, video: true, silenced: HashSet::new(), levels: Default::default(), watching: HashSet::new(),
    };
    let (mut media, mic) = Media::new(Out::Mesh(local.clone()), audio, opts, tx.clone()).await;
    let _ = tx.send(Event::Connected { mic });
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let mut speaking = vec![];
    loop {
        tokio::select! {
            c = cmds.recv() => match match c { Some(c) => media.handle(c).await, None => Some(Cmd::Leave) } {
                Some(Cmd::Leave) => break,
                Some(Cmd::Roster(r)) => m.roster(r).await,
                Some(Cmd::Signal { from, user, data }) => m.signal(from, user, data).await,
                Some(Cmd::Deaf(on)) => { m.deaf = on; m.hearing() }
                Some(Cmd::Silence(u, on)) => { if on { m.silenced.insert(u); } else { m.silenced.remove(&u); } m.hearing() }
                Some(Cmd::Volume(u, screen, v)) => { m.levels.set(u, screen, v); m.hearing() }
                Some(Cmd::Loud(v)) => { m.levels.all = v; m.hearing() }
                Some(Cmd::Watch(u, f, on)) => { if on { m.watching.insert((u, f)); } else { m.watching.remove(&(u, f)); } m.wants() }
                Some(Cmd::Video(on)) => { m.video = on; m.wants() }
                _ => {}
            },
            e = media.stopped() => media.react(e).await,
            _ = local.changed.notified() => m.announce(),
            Some(n) = news.recv() => m.news(n).await,
            _ = tick.tick() => {
                m.clock().await;
                let mut now = m.levels().await;
                if !media.muted() && mic::level() > 0.03 { now.push(String::new()) }
                if now != speaking { speaking = now.clone(); let _ = tx.send(Event::Speaking(now)); }
            }
        }
    }
    m.peers.clear();
    drop(media.close().await);
    Ok(())
}

impl Mesh {
    fn send(&self, to: &str, data: Value) { let _ = self.tx.send(Event::Signal { to: to.into(), data }); }

    async fn roster(&mut self, list: Vec<(String, String)>) {
        let gone: Vec<String> = self.peers.keys().filter(|k| !list.iter().any(|l| l.0 == **k)).cloned().collect();
        for g in &gone {
            if let Some(p) = self.peers.remove(g) {
                for (i, f) in [(CAMERA, Feed::Camera), (SCREEN, Feed::Screen)] { if p.has[i] { self.feed_off(&p.user, f) } }
            }
            self.early.remove(g);
        }
        let mut grew = false;
        for (id, user) in list {
            if id == self.me || self.peers.contains_key(&id) { continue }
            grew = true;
            self.peers.insert(id.clone(), Peer {
                offers: self.me < id, id: id.clone(), user: user.clone(), pc: None, round: 0, answered: false, restarting: false, failed: false, up: false, deadline: Some((Instant::now() + SETUP, true)),
                has: [false; 4], has_version: 0, wanted: HashSet::new(), wanted_version: 0, want: vec![], readers: Default::default(),
            });
            for (u, data) in self.early.remove(&id).unwrap_or_default() { if u == user { self.handle(&id, data).await } }
            let p = &self.peers[&id];
            if p.offers { if p.pc.is_none() { let r = self.offer(&id).await; self.check(&id, r) } } else if p.round == 0 { self.send(&id, json!({"t": "need-offer", "g": 0})) }
        }
        // Everyone's share of our upload changed.
        if grew || !gone.is_empty() { self.senders() }
    }

    async fn signal(&mut self, from: String, user: String, data: Value) {
        match self.peers.get(&from) {
            Some(p) => if p.user == user { self.handle(&from, data).await },
            None if from != self.me => {
                // Limited, so a stranger can't fill our memory.
                if self.early.len() > 16 && !self.early.contains_key(&from) { return }
                let q = self.early.entry(from).or_default();
                if q.len() < 64 { q.push_back((user, data)) }
            }
            None => {}
        }
    }

    async fn handle(&mut self, id: &str, d: Value) {
        let Some(p) = self.peers.get_mut(id).filter(|p| !p.failed) else { return };
        let v = d["v"].as_u64().unwrap_or(0);
        let round = d["g"].as_u64().unwrap_or(0);
        let mine = round == p.round;
        let r = match d["t"].as_str().unwrap_or_default() {
            "tracks" => {
                if v <= p.has_version { return }
                p.has_version = v;
                let list = d["tracks"].as_array().cloned().unwrap_or_default();
                let old = p.has;
                p.has = std::array::from_fn(|i| list.iter().any(|t| t["src"] == SLOTS[i].0 && t["sid"] == sid(id, i)));
                let (new, user) = (p.has, p.user.clone());
                for (i, f) in [(CAMERA, Feed::Camera), (SCREEN, Feed::Screen)] {
                    if new[i] && !old[i] { let _ = self.tx.send(Event::FeedOn(user.clone(), f)); }
                    if old[i] && !new[i] { self.feed_off(&user, f) }
                }
                self.wants();
                Ok(())
            }
            "want" => {
                if v <= p.wanted_version { return }
                p.wanted_version = v;
                p.wanted = d["sids"].as_array().into_iter().flatten().filter_map(|s| s.as_str()).take(8).map(String::from).collect();
                self.senders();
                Ok(())
            }
            "offer" if !p.offers && round >= p.round => self.answer(id, round, d["sdp"].as_str().unwrap_or_default()).await,
            "answer" if p.offers && mine => match &p.pc {
                Some(pc) if pc.pc.signaling_state() == SignalingState::HaveLocalOffer => {
                    let r = set_remote(&pc.pc, SdpType::Answer, d["sdp"].as_str().unwrap_or_default()).await;
                    if r.is_ok() { p.answered = true }
                    r
                }
                _ => Ok(()),
            },
            "ice" if mine => {
                if let (Some(pc), Some(c)) = (&p.pc, d["c"]["candidate"].as_str().filter(|c| !c.is_empty())) {
                    if let Ok(c) = IceCandidate::parse(d["c"]["sdpMid"].as_str().unwrap_or_default(), d["c"]["sdpMLineIndex"].as_i64().unwrap_or(0) as i32, c) { let _ = pc.pc.add_ice_candidate(c).await; }
                }
                Ok(())
            }
            "need-offer" if p.offers => {
                if d["restart"] == true { if mine { self.recover(id).await } else { Ok(()) } } else if mine && p.answered { Ok(()) } else { self.offer(id).await }
            }
            _ => Ok(()),
        };
        self.check(id, r)
    }

    fn check(&mut self, id: &str, r: Res) {
        if let Err(e) = r { log::warn!("direct call: {e}"); self.fail(id) }
    }

    fn fail(&mut self, id: &str) {
        let Some(p) = self.peers.get_mut(id).filter(|p| !p.failed) else { return };
        p.failed = true;
        p.deadline = None;
        p.pc = None;
        let _ = self.tx.send(Event::Problem("Couldn't connect directly to someone in this call. One of your networks may be blocking it.".into()));
    }

    /// A fresh connection. Fills all four slots with stand-ins, so both sides agree on the layout.
    fn open(&mut self, id: &str, round: u64, answering: bool) -> Result<PeerConnection, String> {
        let f = self.local.rt.pc_factory();
        let pc = f.create_peer_connection(self.config.clone()).map_err(|e| e.to_string())?;
        let mut slots = vec![];
        // Without a queue nothing is ever sent.
        let hush: MediaStreamTrack = f.create_audio_track("hush", NativeAudioSource::new(AudioSourceOptions::default(), 48_000, 1, 0)).into();
        for (name, _, kind) in SLOTS {
            if answering {
                // Only slots made this way pair up with the ones in the other side's offer.
                let t: MediaStreamTrack = match kind {
                    _ if name == SLOTS[SCREEN_SOUND].0 => hush.clone(),
                    MediaType::Audio => f.create_audio_track(name, NativeAudioSource::new(AudioSourceOptions::default(), 48_000, 1, 100)).into(),
                    _ => f.create_video_track(name, NativeVideoSource::new(VideoResolution { width: 320, height: 180 }, false)).into(),
                };
                pc.add_track(t, &["mesh"]).map_err(|e| e.to_string())?;
            } else {
                let t = pc.add_transceiver_for_media(kind, RtpTransceiverInit { direction: RtpTransceiverDirection::SendRecv, stream_ids: vec!["mesh".into()], send_encodings: vec![] }).map_err(|e| e.to_string())?;
                if name == SLOTS[SCREEN_SOUND].0 { t.sender().set_track(Some(hush.clone())).map_err(|e| e.to_string())? }
                slots.push(t);
            }
        }
        let (tx, who) = (self.back.clone(), id.to_string());
        pc.on_ice_candidate(Some(Box::new(move |c| { let _ = tx.send(From::Ice(who.clone(), round, Some(c))); })));
        let (tx, who) = (self.back.clone(), id.to_string());
        pc.on_connection_state_change(Some(Box::new(move |s| { let _ = tx.send(From::Link(who.clone(), round, s)); })));
        let p = self.peers.get_mut(id).ok_or("gone")?;
        p.readers = Default::default();
        p.pc = Some(Pc { pc: pc.clone(), slots, hush });
        p.round = round;
        (p.answered, p.restarting, p.up) = (false, false, false);
        p.deadline = Some((Instant::now() + SETUP, true));
        Ok(pc)
    }

    async fn offer(&mut self, id: &str) -> Res {
        let old = self.peers[id].round;
        let round = if old == 0 { now_ms() } else { old + 1 };
        let pc = self.open(id, round, false)?;
        self.ready(id);
        self.send_offer(id, &pc, round, false).await
    }

    async fn send_offer(&self, id: &str, pc: &PeerConnection, round: u64, ice_restart: bool) -> Res {
        // The older options would switch receiving off.
        let o = pc.create_offer(OfferOptions { ice_restart, offer_to_receive_audio: None, offer_to_receive_video: None }).await.map_err(|e| e.to_string())?;
        let sdp = o.to_string();
        pc.set_local_description(o).await.map_err(|e| e.to_string())?;
        self.send(id, json!({"t": "offer", "g": round, "sdp": sdp}));
        Ok(())
    }

    async fn answer(&mut self, id: &str, round: u64, sdp: &str) -> Res {
        let fresh = round > self.peers[id].round;
        let pc = if fresh { self.open(id, round, true)? } else {
            match &self.peers[id].pc { Some(p) => p.pc.clone(), None => return Ok(()) }
        };
        set_remote(&pc, SdpType::Offer, sdp).await?;
        if fresh {
            let t = pc.transceivers();
            if t.len() != 4 || t.iter().any(|t| t.mid().is_none()) { return Err("the other app laid out its call differently".into()) }
            for t in &t[..SCREEN_SOUND] { let _ = t.sender().set_track(None); }
            if let Some(p) = self.peers.get_mut(id).and_then(|p| p.pc.as_mut()) { p.slots = t }
            self.ready(id);
        }
        let a = pc.create_answer(AnswerOptions::default()).await.map_err(|e| e.to_string())?;
        let sdp = a.to_string();
        pc.set_local_description(a).await.map_err(|e| e.to_string())?;
        self.send(id, json!({"t": "answer", "g": round, "sdp": sdp}));
        Ok(())
    }

    /// A new connection is laid out: connect its slots and repeat what we have and want.
    fn ready(&mut self, id: &str) {
        let Some(p) = self.peers.get_mut(id) else { return };
        if let Some(pc) = &p.pc {
            for (i, f) in [(CAMERA, Feed::Camera), (SCREEN, Feed::Screen)] {
                if let Some(MediaStreamTrack::Video(t)) = pc.slots[i].receiver().track() { p.readers[i] = Some(tokio::spawn(read(t, p.user.clone(), f, self.tx.clone()))) }
            }
        }
        self.send(id, self.tracks.clone());
        if !self.peers[id].want.is_empty() { self.version += 1; self.send(id, json!({"t": "want", "v": self.version, "sids": self.peers[id].want})) }
        self.senders();
        self.hearing();
    }

    async fn recover(&mut self, id: &str) -> Res {
        let Some(p) = self.peers.get_mut(id).filter(|p| !p.failed) else { return Ok(()) };
        let Some(pc) = p.pc.as_ref().map(|p| p.pc.clone()) else { return Ok(()) };
        let first = !std::mem::replace(&mut p.restarting, true);
        if first { p.deadline = Some((Instant::now() + RESTART, true)) }
        let (offers, round) = (p.offers, p.round);
        if !offers { self.send(id, json!({"t": "need-offer", "g": round, "restart": true})); return Ok(()) }
        if first { return self.send_offer(id, &pc, round, true).await }
        Ok(())
    }

    async fn news(&mut self, n: From) {
        match n {
            From::Ice(id, g, c) => if self.peers.get(&id).is_some_and(|p| p.round == g) {
                self.send(&id, json!({"t": "ice", "g": g, "c": c.map(|c| json!({"candidate": c.candidate(), "sdpMid": c.sdp_mid(), "sdpMLineIndex": c.sdp_mline_index()}))}))
            },
            From::Link(id, g, s) => {
                let Some(p) = self.peers.get_mut(&id).filter(|p| p.round == g && p.pc.is_some()) else { return };
                match s {
                    Link::Connected => { p.deadline = None; p.restarting = false; p.up = true }
                    Link::Disconnected => if p.deadline.is_none() { p.deadline = Some((Instant::now() + GRACE, false)) },
                    Link::Failed if p.restarting => self.fail(&id),
                    Link::Failed => { let r = self.recover(&id).await; self.check(&id, r) }
                    _ => {}
                }
            }
        }
    }

    async fn clock(&mut self) {
        let due: Vec<(String, bool)> = self.peers.values().filter_map(|p| p.deadline.filter(|d| d.0 <= Instant::now()).map(|d| (p.id.clone(), d.1))).collect();
        for (id, give_up) in due {
            if give_up { self.fail(&id) } else {
                if let Some(p) = self.peers.get_mut(&id) { p.deadline = None }
                let r = self.recover(&id).await;
                self.check(&id, r)
            }
        }
    }

    /// Tells everyone what we have, if that changed.
    fn announce(&mut self) {
        let list: Vec<Value> = self.local.slots.lock().unwrap().iter().enumerate().filter_map(|(i, m)| m.as_ref().map(|m| json!({"src": SLOTS[i].0, "sid": sid(&self.me, i), "m": m.muted}))).collect();
        if self.tracks["tracks"] != json!(list) {
            self.version += 1;
            self.tracks = json!({"t": "tracks", "v": self.version, "tracks": list});
            for p in self.peers.values() { self.send(&p.id, self.tracks.clone()) }
        }
        self.senders()
    }

    /// Puts our tracks into the slots of those who asked for them.
    fn senders(&self) {
        let l = self.local.slots.lock().unwrap();
        let watchers = self.peers.values().filter(|p| p.wanted.contains(&sid(&self.me, SCREEN))).count().max(1) as u64;
        for p in self.peers.values() {
            let Some(pc) = &p.pc else { continue };
            for (i, t) in pc.slots.iter().enumerate() {
                let s = t.sender();
                let m = l[i].as_ref().filter(|_| p.wanted.contains(&sid(&self.me, i)));
                let want = m.map(|m| &m.track).or((i == SCREEN_SOUND).then_some(&pc.hush));
                if s.track().map(|t| t.id()) != want.map(|t| t.id()) { let _ = s.set_track(want.cloned()); }
                let Some(m) = m else { continue };
                let cap = match i { CAMERA => CAMERA_TOTAL / self.peers.len().max(1) as u64, SCREEN => SCREEN_TOTAL / watchers, _ => continue };
                let mut par = s.parameters();
                if let Some(e) = par.encodings.first_mut() {
                    let bits = m.bits.map_or(cap, |b| b.min(cap));
                    if e.max_bitrate != Some(bits) || e.max_framerate != m.fps { e.max_bitrate = Some(bits); e.max_framerate = m.fps; let _ = s.set_parameters(par); }
                }
            }
        }
    }

    /// Asks each person for what's being heard and watched.
    fn wants(&mut self) {
        let mut out = vec![];
        for p in self.peers.values_mut() {
            let on = |f| self.watching.contains(&(p.user.clone(), f));
            let wish = [true, self.video && on(Feed::Camera), self.video && on(Feed::Screen), on(Feed::Screen)];
            let w: Vec<String> = [MIC, CAMERA, SCREEN, SCREEN_SOUND].into_iter().filter(|i| p.has[*i] && wish[*i]).map(|i| sid(&p.id, i)).collect();
            if w != p.want { self.version += 1; p.want = w.clone(); out.push((p.id.clone(), json!({"t": "want", "v": self.version, "sids": w}))) }
        }
        for (id, d) in out { self.send(&id, d) }
    }

    fn hearing(&self) {
        for p in self.peers.values() {
            let on = !self.deaf && !self.silenced.contains(&p.user);
            for i in [MIC, SCREEN_SOUND] { if let Some(MediaStreamTrack::Audio(a)) = p.pc.as_ref().and_then(|pc| pc.slots.get(i)).and_then(|t| t.receiver().track()) { crate::play(&a, on, self.levels.of(&p.user, i == SCREEN_SOUND)) } }
        }
    }

    fn feed_off(&mut self, user: &str, f: Feed) {
        self.watching.remove(&(user.to_string(), f));
        let _ = self.tx.send(Event::FeedOff(user.into(), f));
    }

    /// Who is audibly speaking.
    async fn levels(&self) -> Vec<String> {
        let mut out = vec![];
        for p in self.peers.values().filter(|p| p.up && p.has[MIC]) {
            let Some(t) = p.pc.as_ref().map(|pc| pc.slots[MIC].receiver()) else { continue };
            let loud = t.get_stats().await.unwrap_or_default().iter().any(|s| matches!(s, RtcStats::InboundRtp(i) if i.inbound.audio_level > 0.02));
            if loud { out.push(p.user.clone()) }
        }
        out.sort();
        out
    }
}

async fn set_remote(pc: &PeerConnection, t: SdpType, sdp: &str) -> Res {
    pc.set_remote_description(SessionDescription::parse(sdp, t).map_err(|e| e.to_string())?).await.map_err(|e| e.to_string())
}
