//! One running copy of a plugin, seen from the app: an account on a network it adds, or the one
//! copy that watches messages.

use super::{api::*, host::{self, Setup, Wake}, Plugin};
use crate::{model, ApiError, Event, Result};
use std::{collections::HashMap, sync::{atomic::{AtomicBool, AtomicU64, Ordering}, mpsc::Sender, Arc, Mutex}, time::Duration};
use tokio::sync::{mpsc::UnboundedSender, oneshot};

/// Something someone said: who, when in steps of 10 ms, whether they stop after it, and the sound.
pub type Hear = Box<dyn Fn(u32, u32, bool, &[u8]) + Send + Sync>;

type Waiting = HashMap<u64, oneshot::Sender<std::result::Result<Answer, String>>>;

pub struct Inner {
    pub plugin: Arc<Plugin>,
    wake: Mutex<Sender<Wake>>,
    waiting: Mutex<Waiting>,
    next: AtomicU64,
    /// Waiting to be sent. The plugin only gets their names.
    pub files: Mutex<HashMap<u32, crate::FilePart>>,
    done: Arc<AtomicBool>,
    /// Set during a call. Outside one, nothing a plugin sends can be heard.
    hear: Mutex<Option<Hear>>,
    /// Pieces of our own voice the plugin hasn't got to yet.
    said: Arc<tokio::sync::Semaphore>,
}

impl Inner {
    pub fn heard(&self, who: u32, at: u32, last: bool, opus: &[u8]) { if let Some(h) = &*self.hear.lock().unwrap() { h(who, at, last, opus) } }
    pub fn tell(&self, i: In) { let _ = self.wake.lock().unwrap().send(Wake::Tell(i)); }
    pub fn stop(&self, reason: &str) { self.tell(In::Stop { reason: reason.into() }) }
    pub fn ended(&self) -> bool { self.done.load(Ordering::Acquire) }
    pub fn answered(&self, id: u64, r: std::result::Result<Answer, String>) { if let Some(w) = self.waiting.lock().unwrap().remove(&id) { let _ = w.send(r); } }
    pub fn fail(&self, why: &str) { for (_, w) in self.waiting.lock().unwrap().drain() { let _ = w.send(Err(why.into())); } }
}

/// Stops when the last copy of this is dropped, like the other networks' clients.
#[derive(Clone)]
pub struct Session(Arc<Guard>);

struct Guard(Arc<Inner>);
impl Drop for Guard { fn drop(&mut self) { self.0.stop("Signed out") } }

impl Session {
    /// `account`: the sign-in fields, or `None` for the copy that watches messages.
    pub fn start(id: &str, account: Option<Values>, events: UnboundedSender<Event>) -> Result<Session> {
        let plugin = super::get(id).ok_or_else(|| ApiError::local("This account's plugin is turned off. Turn it on in Settings, Plugins."))?;
        let (wake, rx) = std::sync::mpsc::channel();
        let done = Arc::new(AtomicBool::new(false));
        let inner = Arc::new(Inner { plugin: plugin.clone(), wake: Mutex::new(wake.clone()), waiting: Mutex::default(), next: AtomicU64::new(1), files: Mutex::default(), done: done.clone(), hear: Mutex::default(), said: Arc::new(tokio::sync::Semaphore::new(50)) });
        plugin.running.lock().unwrap().push(Arc::downgrade(&inner));
        let s = Setup { plugin, session: Arc::downgrade(&inner), account, events, wake };
        crate::runtime();
        std::thread::Builder::new().name(format!("plugin {id}")).spawn(move || {
            struct Ended(Arc<AtomicBool>);
            impl Drop for Ended { fn drop(&mut self) { self.0.store(true, Ordering::Release) } }
            let _ended = Ended(done);
            host::run(s, rx)
        }).map_err(|e| ApiError::local(e.to_string()))?;
        Ok(Session(Arc::new(Guard(inner))))
    }

    pub fn plugin(&self) -> &Arc<Plugin> { &self.0.0.plugin }
    pub fn seen(&self, what: Seen) { self.0.0.tell(In::Seen { what: Box::new(what) }) }

    /// Keeps files for the request that will send them.
    pub fn hold(&self, l: Vec<crate::FilePart>) -> Vec<full::File> {
        let mut held = self.0.0.files.lock().unwrap();
        l.into_iter().map(|f| {
            let id = self.0.0.next.fetch_add(1, Ordering::Relaxed) as u32;
            let r = full::File { id, name: f.name.clone(), mime: f.mime.clone(), size: f.data.len() as u64, spoiler: f.spoiler };
            held.insert(id, f);
            r
        }).collect()
    }
    pub fn drop_files(&self, l: &[u32]) { self.0.0.files.lock().unwrap().retain(|k, _| !l.contains(k)) }

    /// Where what others say goes, during a call.
    pub fn hear(&self, h: Option<Hear>) { *self.0.0.hear.lock().unwrap() = h }
    /// A piece of our own voice. Dropped when the plugin has fallen a second behind.
    pub fn say(&self, at: u32, last: bool, opus: &[u8]) {
        let i = &self.0.0;
        if !i.plugin.manifest.permissions.voice || i.ended() { return }
        let Ok(place) = i.said.clone().try_acquire_owned() else { return };
        let mut b = Vec::with_capacity(opus.len() + 10);
        b.push(RAW_VOICE);
        b.extend(0u32.to_le_bytes());
        b.extend(at.to_le_bytes());
        b.push(last as u8);
        b.extend(opus);
        let _ = i.wake.lock().unwrap().send(Wake::Said(b, place));
    }

    pub async fn call(&self, call: full::Call) -> Result<full::Outcome> {
        match self.ask(Req::Full { call }).await? { Answer::Full { reply } => Ok(*reply), _ => Ok(full::Outcome::Done) }
    }

    pub async fn ask(&self, req: Req) -> Result<Answer> {
        let i = &self.0.0;
        if i.ended() { return Err(ApiError::local("The plugin isn't running")) }
        let id = i.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        i.waiting.lock().unwrap().insert(id, tx);
        i.tell(In::Ask { id, req });
        // Uploads take as long as they take.
        let long = !i.files.lock().unwrap().is_empty();
        match tokio::time::timeout(Duration::from_secs(if long { 1800 } else { 90 }), rx).await {
            Ok(Ok(r)) => r.map_err(ApiError::local),
            Ok(Err(_)) => Err(ApiError::local("The plugin stopped")),
            Err(_) => { i.waiting.lock().unwrap().remove(&id); Err(ApiError::local("The plugin didn't answer")) }
        }
    }

    pub async fn page(&self, req: Req) -> Result<(crate::Page, bool)> {
        match self.ask(req).await? {
            Answer::Page { messages, users, end } => Ok(((messages.into_iter().map(message).collect(), users.into_iter().map(user).collect(), vec![]), end)),
            _ => Ok((Default::default(), true)),
        }
    }
}

fn presence(p: Presence) -> model::Presence {
    match p { Presence::Online => model::Presence::Online, Presence::Idle => model::Presence::Idle, Presence::Busy => model::Presence::Dnd, Presence::Offline => model::Presence::Offline }
}

fn user(u: User) -> model::User {
    model::User { id: u.id, username: u.name, presence: presence(u.presence), status_text: u.status, bot: u.bot, relation: relation(u.friend, u.blocked), ..Default::default() }
}
fn relation(friend: bool, blocked: bool) -> model::Relation { if blocked { model::Relation::Blocked } else if friend { model::Relation::Friend } else { model::Relation::None } }

pub fn message(m: Message) -> model::Message {
    model::Message {
        id: m.id, channel: m.channel, author: m.author, author_name: m.author_name, system: m.system.then(|| m.text.clone()), content: m.text, spans: m.spans, time: m.time, edited: m.edited,
        replies: m.reply_to.into_iter().map(|id| model::Reply { id, ..Default::default() }).collect(),
        reactions: m.reactions.into_iter().map(|r| model::Reaction { key: r.emoji.clone(), text: r.emoji, count: r.count, me: r.me, ..Default::default() }).collect(),
        mention_all: m.mentions_me, nonce: m.nonce, ..Default::default()
    }
}

/// Plugin events to the app's own.
#[derive(Default)]
pub struct Translate { me: Option<String> }

impl Translate {
    pub fn event(&mut self, e: Ev) -> Vec<Event> {
        match e {
            Ev::Online { user: u } => {
                let u = user(u);
                // The first one starts the account's world. Later ones only say it's back.
                if self.me.as_ref() == Some(&u.id) { return vec![Event::User(u), Event::Connected] }
                self.me = Some(u.id.clone());
                vec![Event::Reset(Box::new(model::State { me: u.id.clone(), users: [(u.id.clone(), u)].into(), ..Default::default() }))]
            }
            Ev::Offline { why } => vec![Event::Disconnected(why)],
            Ev::SignedOut { why } => vec![Event::Disconnected(format!("{why}. Check this account in Settings."))],
            Ev::Users { users } => users.into_iter().flat_map(|u| {
                let r = Event::Relation { user: u.id.clone(), relation: relation(u.friend, u.blocked) };
                let p = Event::Presence { user: u.id.clone(), presence: presence(u.presence), status: Some(u.status.clone()) };
                [Event::User(user(u)), p, r]
            }).collect(),
            Ev::Server { server: s } => vec![Event::Server(Box::new(model::Server { id: s.id, name: s.name, description: s.about, ..Default::default() }))],
            Ev::ServerGone { id } => vec![Event::ServerGone(id)],
            Ev::Channel { channel: c } => vec![Event::Channel(model::Channel {
                id: c.id, server: c.server, name: c.name, topic: c.topic, parent: c.parent, position: c.position, recipients: c.people,
                kind: match c.kind { ChannelKind::Text => model::ChannelKind::Text, ChannelKind::Dm => model::ChannelKind::Dm, ChannelKind::Group => model::ChannelKind::Group, ChannelKind::Category => model::ChannelKind::Category, ChannelKind::Voice => model::ChannelKind::Voice },
                depth: c.depth.min(8),
                ..Default::default()
            })],
            Ev::ChannelGone { id } => vec![Event::ChannelGone(id)],
            Ev::Seats { channel, seats } => vec![Event::Seats { channel, seats, all: true }],
            Ev::Seat { channel, seat } => vec![Event::Seats { channel, seats: vec![seat], all: false }],
            Ev::SeatGone { channel, user } => vec![Event::SeatGone { channel, user }],
            Ev::Message { message: m } => {
                let mine = m.mentions_me;
                let mut m = message(*m);
                m.mention_all = false;
                if mine { m.mentions.extend(self.me.clone()) }
                vec![Event::Message { msg: Box::new(m), author: None, member: None }]
            }
            Ev::Edit { channel, id, text, spans } => vec![Event::Rewrite { channel, id, text, spans }],
            Ev::Delete { channel, id } => vec![Event::MessageGone { channel, ids: vec![id] }],
            Ev::React { channel, id, user, emoji, on } => vec![Event::React { channel, id, user, reaction: model::Reaction { key: emoji.clone(), text: emoji, ..Default::default() }, add: on }],
            Ev::Typing { channel, user, on } => vec![Event::Typing { channel, user, on }],
            Ev::Read { channel, id } => vec![Event::Read { channel, last: id, mentions: 0 }],
            Ev::World { world } => { self.me = Some(world.me.clone()); vec![Event::Reset(Box::new(world.state()))] }
            Ev::Voice { user, channel, mute, deaf } => vec![Event::Voice { state: model::VoiceState { user, channel, mute, deaf, ..Default::default() }, joined: true }],
            Ev::VoiceGone { user } => vec![Event::Voice { state: model::VoiceState { user, ..Default::default() }, joined: false }],
            Ev::Trust { fingerprint, changed } => if fingerprint.len() == 64 && fingerprint.bytes().all(|b| b.is_ascii_hexdigit()) { vec![Event::Trust { fingerprint, changed }] } else { vec![] },
            // The app's own business.
            Ev::Full { event } => if matches!(*event, Event::Reset(_) | Event::Account(_) | Event::Show(_) | Event::Notify { .. }) { vec![] } else { vec![*event] },
            Ev::Can { can } => vec![Event::Can(can)],
            Ev::Toast { text } => vec![Event::Show(Answer::Toast { text })],
            Ev::Show { answer } => vec![Event::Show(answer)],
        }
    }
}
