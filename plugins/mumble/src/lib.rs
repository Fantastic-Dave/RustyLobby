//! Mumble. The app has one person in one channel of the server at a time, as Mumble does: joining a call
//! moves us to that channel with the sound on, and leaving it stays there, muted and deafened, so the
//! channel's messages keep coming.

mod asked;
mod crypt;
mod html;
#[cfg(test)]
mod tests;
mod wire;

use crypt::Crypt;
use rl_plugin_kit::*;
use std::collections::BTreeMap;
use wire::{frame, kind, unframe, Got, Put, Voice};

const CONN: u32 = 1;
const UDP: u32 = 2;
const PORT: u16 = 64738;
const SERVER: &str = "server";
/// Our own ID, whatever number the server gives us.
const ME: &str = "me";

const T_PING: u32 = 1;
const T_AGAIN: u32 = 2;
const T_JOIN: u32 = 3;
const T_UDP: u32 = 4;
const T_LOOK: u32 = 5;

/// Every server since 2017 speaks to this version, in the packets described in `wire`.
const VERSION: u64 = 0x01_04_00;

/// Messages kept for each conversation. The server keeps none.
const KEEP: usize = 200;

pub(crate) mod may {
    pub const WRITE: u32 = 0x1;
    pub const SPEAK: u32 = 0x8;
    pub const MUTE: u32 = 0x10;
    pub const MOVE: u32 = 0x20;
    pub const MAKE: u32 = 0x40;
    pub const MAKE_TEMPORARY: u32 = 0x400;
    pub const KICK: u32 = 0x1_0000;
    pub const BAN: u32 = 0x2_0000;
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Chan {
    pub name: String,
    pub parent: Option<u32>,
    pub position: i32,
    pub about: String,
    /// The server has a long description it only sends when asked.
    pub more: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Person {
    /// Stays the same when they reconnect, unlike the server's number.
    pub id: u32,
    pub name: String,
    pub channel: u32,
    pub registered: bool,
    /// By an admin, or by the channel's rules.
    pub mute: bool,
    pub deaf: bool,
    pub suppress: bool,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub recording: bool,
    pub comment: String,
    pub more: bool,
    pub hash: String,
}

impl Person {
    fn silent(&self) -> bool { self.mute || self.self_mute || self.suppress }
    fn deafened(&self) -> bool { self.deaf || self.self_deaf }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Phase { #[default] Off, Connecting, On }

/// A call: which channel, and what our buttons say.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Call { pub channel: u32, pub mute: bool, pub deaf: bool }

#[derive(Default)]
pub struct Mumble {
    pub(crate) acc: Values,
    pub(crate) set: Values,
    pub(crate) phase: Phase,
    /// Nothing more until the person changes something.
    done: bool,
    failures: u32,
    buf: Vec<u8>,
    pub(crate) session: u32,
    pub(crate) chans: BTreeMap<u32, Chan>,
    pub(crate) people: BTreeMap<u32, Person>,
    /// A number for each name, for as long as the app runs.
    ids: BTreeMap<String, u32>,
    pub(crate) welcome: String,
    bandwidth: u32,
    pub(crate) message_length: usize,
    /// Zero until the server says.
    pub(crate) root_may: u32,
    crypt: Option<Crypt>,
    pub(crate) call: Option<Call>,
    /// Waiting for the server to move us, and the request to answer then.
    pub(crate) joining: Option<(u64, Call)>,
    udp_open: bool,
    /// When the last answer to a ping came, by the clock. 0 for never.
    udp_heard: i64,
    udp_since: i64,
    pub(crate) looking: Option<(u64, u32)>,
    pub(crate) kept: BTreeMap<String, Vec<Message>>,
    count: u32,
    /// What the app was last told, so it's only told what's new.
    told_chans: BTreeMap<u32, Channel>,
    told_users: BTreeMap<u32, User>,
    told_voice: BTreeMap<String, (u32, bool, bool)>,
    told_seats: BTreeMap<u32, Vec<u32>>,
    told_name: String,
}

plugin!(Mumble, "plugin.json");

impl Plugin for Mumble {
    fn start(settings: Values, account: Option<Values>) -> Self {
        let mut m = Mumble { set: settings, acc: account.unwrap_or_default(), message_length: 5000, ..Default::default() };
        if !m.acc.is_empty() { m.connect() }
        m
    }
    fn settings(&mut self, s: Values) { self.set = s }

    fn timer(&mut self, id: u32) {
        match id {
            T_PING if self.phase == Phase::On => self.ping(),
            T_AGAIN if self.phase == Phase::Off && !self.done => self.connect(),
            T_JOIN => if let Some((id, _)) = self.joining.take() { host::answer(id, Err("The server didn't let you in".into())) },
            T_UDP => self.udp_ping(),
            T_LOOK => if let Some((id, who)) = self.looking.take() { host::answer(id, Ok(self.profile(who))) },
            _ => {}
        }
    }

    fn opened(&mut self, conn: u32) {
        if conn == UDP { self.udp_open = true; self.udp_since = host::now(); return self.udp_ping() }
        let (os, _) = host::device();
        self.send(kind::VERSION, Put::new().num(1, VERSION).text(2, "Rusty Lobby").text(3, &os));
        let mut a = Put::new().text(1, &self.field("nick"));
        // Never spaces of the person's own taken off: they may be part of it.
        if let Some(p) = self.acc.get("password").filter(|p| !p.is_empty()) { a = a.text(2, p) }
        for t in self.field("tokens").split(',').map(str::trim).filter(|t| !t.is_empty()) { a = a.text(3, t) }
        self.send(kind::AUTHENTICATE, a.flag(5, true));
    }

    fn data(&mut self, conn: u32, d: Vec<u8>) {
        if conn == UDP {
            let Some(c) = &mut self.crypt else { return };
            match c.open(&d) {
                Some(p) => self.voice(&p, true),
                // The two sides lost count. The server tells where it is when asked.
                None => if c.bad == 25 { c.bad = 26; self.send(kind::CRYPT_SETUP, Put::new()) } else if c.bad > 500 { c.bad = 0 },
            }
            return;
        }
        self.buf.extend(d);
        loop {
            match unframe(&mut self.buf) {
                Ok(Some((k, b))) => self.message(k, &b),
                Ok(None) => return,
                Err(()) => return self.refuse("That server doesn't speak Mumble"),
            }
            if self.phase == Phase::Off { return }
        }
    }

    fn closed(&mut self, conn: u32, why: String) {
        // Behind a proxy, for one. Voice then goes over the main connection.
        if conn == UDP { self.udp_open = false; self.udp_heard = 0; return }
        self.lost(&why)
    }

    fn untrusted(&mut self, _: u32, why: String, fingerprint: String) {
        self.done = true;
        self.lost(&why);
        host::tell(vec![Ev::Trust { fingerprint, changed: !self.field("pin").is_empty() }]);
    }

    fn said(&mut self, at: u32, last: bool, opus: &[u8]) {
        if self.call.is_none() || self.phase != Phase::On { return }
        self.pass_on(&wire::say(at, last, opus))
    }

    fn ask(&mut self, id: u64, req: Req) -> Option<Result<Answer, String>> { self.asked(id, req) }

    fn stop(&mut self, _: &str) { host::close(UDP); host::close(CONN) }
}

impl Mumble {
    pub(crate) fn field(&self, k: &str) -> String { self.acc.get(k).map(|v| v.trim().to_string()).unwrap_or_default() }
    pub(crate) fn send(&self, kind: u16, p: Put) { host::write(CONN, &frame(kind, &p.0)) }

    fn connect(&mut self) {
        let host = self.field("server");
        let port = self.field("port").parse().ok().filter(|p| *p > 0).unwrap_or(PORT);
        self.phase = Phase::Connecting;
        (self.buf, self.crypt, self.root_may, self.bandwidth) = (vec![], None, 0, 0);
        self.chans.clear();
        self.people.clear();
        host::tell(vec![Ev::Offline { why: format!("Connecting to {host}…") }]);
        host::connect_as_me(CONN, &host, port, &self.field("pin"));
    }

    fn lost(&mut self, why: &str) {
        if self.phase == Phase::Off { return }
        let was = std::mem::take(&mut self.phase);
        host::close(CONN);
        self.drop_udp();
        host::timer(T_PING, 0);
        if let Some((id, _)) = self.joining.take() { host::answer(id, Err("The connection was lost".into())) }
        if let Some((id, _)) = self.looking.take() { host::answer(id, Err("The connection was lost".into())) }
        self.people.clear();
        // The app joins again by itself once we're back.
        self.call = None;
        // Nobody can be seen from here. Our own place stays, or the app would take the call for over.
        let mine = self.told_voice.remove(ME);
        self.sync(false);
        self.told_voice.extend(mine.map(|m| (ME.to_string(), m)));
        if self.done { return host::tell(vec![Ev::Offline { why: why.into() }]) }
        self.failures = if was == Phase::On { 0 } else { self.failures + 1 };
        let wait = [3u64, 5, 10, 30, 60, 120, 300][(self.failures as usize).min(6)];
        host::tell(vec![Ev::Offline { why: format!("{why}. Trying again in {wait} s") }]);
        host::timer(T_AGAIN, wait * 1000);
    }

    /// Stops for good. The same again would get the same answer, or a ban.
    fn refuse(&mut self, why: &str) {
        self.done = true;
        self.lost(why);
        self.told_voice.remove(ME);
        host::tell(vec![Ev::VoiceGone { user: ME.into() }, Ev::SignedOut { why: why.into() }]);
    }

    pub(crate) fn toast(&self, text: &str) { host::tell(vec![Ev::Toast { text: text.into() }]) }

    // ------------------------------------------------------------ from the server

    fn message(&mut self, k: u16, b: &[u8]) {
        let g = Got::new(b);
        match k {
            kind::TUNNEL => self.voice(b, false),
            kind::REJECT => {
                let said = g.text(2).map(|t| plain(&t)).unwrap_or_default();
                match g.num(1) {
                    // Often ourselves, from a connection that broke. The server drops that one after a while.
                    Some(5) => self.lost("Someone with this name is on the server"),
                    Some(6) => self.lost("The server is full"),
                    Some(3) => self.refuse("That name belongs to someone, and the password or certificate isn't theirs"),
                    Some(4) => self.refuse("The server's password is wrong"),
                    Some(2) => self.refuse("The server doesn't allow this name"),
                    _ => self.refuse(&if said.is_empty() { "The server refused the connection".into() } else { format!("The server refused the connection: {said}") }),
                }
            }
            kind::CRYPT_SETUP => match (g.bytes(1), g.bytes(2), g.bytes(3)) {
                (Some(key), Some(ours), Some(theirs)) => { self.crypt = Crypt::new(key, ours, theirs); }
                (_, _, Some(theirs)) => if let Some(c) = &mut self.crypt { c.catch_up(theirs) },
                _ => if let Some(c) = &self.crypt { self.send(kind::CRYPT_SETUP, Put::new().bytes(2, &c.number())) },
            },
            kind::CHANNEL_STATE => {
                let Some(id) = g.id(1) else { return };
                if self.chans.len() >= 5000 && !self.chans.contains_key(&id) { return }
                let c = self.chans.entry(id).or_default();
                if let Some(p) = g.id(2).filter(|p| *p != id) { c.parent = Some(p) }
                if let Some(n) = g.text(3) { c.name = plain(&n) }
                if let Some(p) = g.num(9) { c.position = p as i32 }
                if let Some(t) = g.text(5) { c.about = html::read(&t).0; c.more = false }
                if g.bytes(10).is_some_and(|h| !h.is_empty()) { c.more = true }
                if self.phase == Phase::On { self.sync(true) }
            }
            kind::CHANNEL_REMOVE => { if let Some(id) = g.id(1) { self.chans.remove(&id); self.kept.remove(&chan_id(id)); if self.phase == Phase::On { self.sync(true) } } }
            kind::USER_STATE => self.user_state(&g),
            kind::USER_REMOVE => {
                let Some(s) = g.id(1) else { return };
                let by = g.id(2).and_then(|a| self.people.get(&a)).map(|p| p.name.clone());
                let why = g.text(3).map(|t| html::read(&t).0).filter(|t| !t.is_empty()).map(|t| format!(": {t}")).unwrap_or_default();
                let ban = g.flag(4) == Some(true);
                if s == self.session && self.phase == Phase::On {
                    let what = if ban { "banned" } else { "kicked" };
                    return match by { Some(n) => self.refuse(&format!("You were {what} by {n}{why}")), None => self.refuse(&format!("The server disconnected you{why}")) };
                }
                self.people.remove(&s);
                if self.phase == Phase::On { self.sync(true) }
            }
            kind::SERVER_SYNC => {
                self.session = g.id(1).unwrap_or_default();
                self.bandwidth = g.num(2).unwrap_or_default() as u32;
                self.welcome = g.text(3).map(|t| html::read(&t).0).unwrap_or_default();
                self.root_may = g.num(4).unwrap_or_default() as u32;
                self.phase = Phase::On;
                self.failures = 0;
                host::tell(vec![Ev::Online { user: User { id: ME.into(), name: self.my_name(), presence: Presence::Online, ..Default::default() } }]);
                self.told_voice.remove(ME);
                self.sync(true);
                // Not listening until a call, and others can see that.
                self.send(kind::USER_STATE, Put::new().num(1, self.session as u64).flag(9, true).flag(10, true));
                host::timer(T_PING, 15_000);
            }
            kind::SERVER_CONFIG => {
                if let Some(b) = g.num(1) { self.bandwidth = b as u32 }
                if let Some(l) = g.num(4) { self.message_length = l as usize }
            }
            kind::TEXT_MESSAGE => self.text(&g),
            kind::PERMISSION_DENIED => {
                let why = match g.num(5).unwrap_or_default() {
                    0 => g.text(4).map(|t| plain(&t)).unwrap_or_default(),
                    2 => "Nobody can do that to the SuperUser".into(),
                    3 => "The server doesn't allow that channel name".into(),
                    4 => "The message is too long for this server".into(),
                    6 => "That can't be done in a temporary channel".into(),
                    7 => "They need a certificate for that".into(),
                    8 => "The server doesn't allow that name".into(),
                    9 => "The channel is full".into(),
                    10 => "Channels can't go any deeper here".into(),
                    11 => "The server has no room for more channels".into(),
                    _ => format!("You aren't allowed to {} here", match g.num(1).unwrap_or_default() as u32 {
                        0x4 => "enter", may::SPEAK => "talk", may::MUTE => "mute people", may::MOVE => "move people", may::MAKE | may::MAKE_TEMPORARY => "create channels", 0x200 => "write", may::KICK => "kick people", may::BAN => "ban people", 0x4_0000 | 0x8_0000 => "register", may::WRITE => "change this", _ => "do that",
                    }),
                };
                let why = if why.is_empty() { "The server didn't allow that".to_string() } else { why };
                match self.joining.take() { Some((id, _)) => { host::timer(T_JOIN, 0); host::answer(id, Err(why)) } None => self.toast(&why) }
            }
            _ => {}
        }
    }

    fn user_state(&mut self, g: &Got) {
        // Without a number it's about whoever caused it.
        let Some(s) = g.id(1).or(g.id(2)) else { return };
        let on = self.phase == Phase::On;
        if !self.people.contains_key(&s) {
            if self.people.len() >= 10_000 { return }
            let name = plain(&g.text(3).unwrap_or_default());
            let next = self.ids.len() as u32 + 1;
            let id = *self.ids.entry(name.to_lowercase()).or_insert(next);
            self.people.insert(s, Person { id, name, ..Default::default() });
        }
        let was = self.people[&s].clone();
        let p = self.people.get_mut(&s).expect("just added");
        if let Some(n) = g.text(3) { p.name = plain(&n) }
        if let Some(n) = g.num(4) { p.registered = n as u32 != u32::MAX }
        if let Some(c) = g.id(5) { p.channel = c }
        for (f, x) in [(6, &mut p.mute), (7, &mut p.deaf), (8, &mut p.suppress), (9, &mut p.self_mute), (10, &mut p.self_deaf), (19, &mut p.recording)] { if let Some(v) = g.flag(f) { *x = v } }
        if let Some(t) = g.text(14) { p.comment = html::read(&t).0; p.more = false }
        if g.bytes(16).is_some_and(|h| !h.is_empty()) { p.more = true }
        if let Some(h) = g.text(15) { p.hash = plain(&h) }
        let p = p.clone();
        if let Some((id, who)) = self.looking { if who == s && !p.more { self.looking = None; host::timer(T_LOOK, 0); host::answer(id, Ok(self.profile(s))) } }
        if !on { return }
        if s == self.session {
            if let Some((id, c)) = self.joining {
                if p.channel == c.channel { self.joining = None; host::timer(T_JOIN, 0); self.joined(id, c) }
            } else if let Some(c) = self.call.as_mut().filter(|c| c.channel != p.channel) { c.channel = p.channel }
            if self.call.is_some() {
                let new = |a: bool, b: bool| a && !b;
                if new(p.suppress, was.suppress) { self.toast("Only some people may talk in this channel, and you aren't one of them") }
                else if new(p.mute, was.mute) { self.toast("You were muted by an admin. Nobody can hear you.") }
                else if new(p.deaf, was.deaf) { self.toast("You were deafened by an admin") }
            }
        } else if p.recording && !was.recording && self.call.is_some_and(|c| c.channel == p.channel) { self.toast(&format!("{} is recording this channel", p.name)) }
        self.sync(true)
    }

    fn text(&mut self, g: &Got) {
        let from = g.id(1).and_then(|s| self.people.get(&s)).cloned();
        let (text, spans) = html::read(&g.text(5).unwrap_or_default());
        if text.is_empty() { return }
        let (chans, trees) = (g.ids(3), g.ids(4));
        let to = match (chans.first().or(trees.first()), &from) {
            // To everyone in several channels at once: it's read where we are.
            (Some(c), _) => { let here = self.here(); chan_id(if chans.len() + trees.len() > 1 { here } else { *c }) }
            (None, Some(p)) => self.dm(p.id, &p.name.clone()),
            // The server itself.
            (None, None) => chan_id(self.here()),
        };
        let mine = self.my_name().to_lowercase();
        let named = !mine.is_empty() && text.to_lowercase().split(|c: char| !c.is_alphanumeric() && !mine.contains(c)).any(|w| w == mine);
        let m = Message { id: self.next_id(), channel: to, author: from.as_ref().map_or(SERVER.into(), |p| p.id.to_string()), author_name: Some(from.map_or_else(|| "Server".into(), |p| p.name)), text, spans, time: host::now(), mentions_me: named, ..Default::default() };
        self.keep(&m);
        host::tell(vec![Ev::Message { message: Box::new(m) }]);
    }

    pub(crate) fn keep(&mut self, m: &Message) {
        let l = self.kept.entry(m.channel.clone()).or_default();
        l.push(m.clone());
        if l.len() > KEEP { l.remove(0); }
    }
    pub(crate) fn next_id(&mut self) -> String { self.count += 1; message_id(host::now(), self.count) }

    // ------------------------------------------------------------ what the app sees

    pub(crate) fn here(&self) -> u32 { self.people.get(&self.session).map_or(0, |p| p.channel) }
    pub(crate) fn my_name(&self) -> String { self.people.get(&self.session).map(|p| p.name.clone()).unwrap_or_else(|| self.field("nick")) }
    pub(crate) fn uid(&self, session: u32, p: &Person) -> String { if session == self.session { ME.into() } else { p.id.to_string() } }
    /// The server's number for someone, by the ID the app knows.
    pub(crate) fn session_of(&self, user: &str) -> Option<u32> {
        if user == ME { return Some(self.session) }
        let id = user.parse::<u32>().ok()?;
        self.people.iter().find(|(s, p)| p.id == id && **s != self.session).map(|(s, _)| *s)
    }

    pub(crate) fn dm(&mut self, id: u32, name: &str) -> String {
        let c = format!("dm-{id}");
        let mut ev = vec![];
        if !self.told_users.contains_key(&id) { let u = User { id: id.to_string(), name: name.into(), ..Default::default() }; self.told_users.insert(id, u.clone()); ev.push(Ev::Users { users: vec![u] }) }
        ev.push(Ev::Channel { channel: Channel { id: c.clone(), kind: ChannelKind::Dm, people: vec![ME.into(), id.to_string()], ..Default::default() } });
        host::tell(ev);
        c
    }

    /// The channels from top to bottom, and how deep each one is.
    pub(crate) fn tree(&self) -> Vec<(u32, u8)> {
        let mut kids: BTreeMap<Option<u32>, Vec<u32>> = BTreeMap::new();
        for (id, c) in &self.chans { kids.entry(c.parent.filter(|p| self.chans.contains_key(p))).or_default().push(*id) }
        for l in kids.values_mut() { l.sort_by_key(|id| { let c = &self.chans[id]; (c.position, c.name.to_lowercase(), *id) }) }
        let mut out = vec![];
        let mut todo: Vec<(u32, u8)> = kids.remove(&None).unwrap_or_default().into_iter().rev().map(|c| (c, 0)).collect();
        // Each channel's children are taken once, so a circle can't go on forever.
        while let Some((id, d)) = todo.pop() {
            out.push((id, d));
            todo.extend(kids.remove(&Some(id)).unwrap_or_default().into_iter().rev().map(|c| (c, d.saturating_add(1))));
        }
        out
    }

    /// Tells the app whatever changed since the last time.
    pub(crate) fn sync(&mut self, channels: bool) {
        let mut ev = vec![];
        if channels {
            let root = self.chans.get(&0).map(|c| c.name.clone()).filter(|n| !n.is_empty() && n != "Root");
            let name = root.unwrap_or_else(|| self.field("server"));
            if name != self.told_name { ev.push(Ev::Server { server: Server { id: SERVER.into(), name: name.clone(), about: String::new() } }); self.told_name = name }
            let mut now = BTreeMap::new();
            for (i, (id, depth)) in self.tree().into_iter().enumerate() {
                let c = &self.chans[&id];
                now.insert(id, Channel { id: chan_id(id), server: Some(SERVER.into()), kind: ChannelKind::Voice, name: c.name.clone(), topic: c.about.clone(), position: i as i64, depth, ..Default::default() });
            }
            for id in self.told_chans.keys().filter(|k| !now.contains_key(k)) { ev.push(Ev::ChannelGone { id: chan_id(*id) }) }
            for (id, c) in &now { if self.told_chans.get(id) != Some(c) { ev.push(Ev::Channel { channel: c.clone() }) } }
            self.told_chans = now;
        }
        let mut users = vec![];
        for (s, p) in &self.people {
            if *s == self.session { continue }
            let u = User { id: p.id.to_string(), name: p.name.clone(), presence: if p.deafened() { Presence::Idle } else { Presence::Online }, status: if p.recording { "Recording".into() } else { String::new() }, ..Default::default() };
            if self.told_users.get(&p.id) != Some(&u) { self.told_users.insert(p.id, u.clone()); users.push(u) }
        }
        let here: Vec<u32> = self.people.values().map(|p| p.id).collect();
        for (id, u) in self.told_users.iter_mut() { if u.presence != Presence::Offline && !here.contains(id) { u.presence = Presence::Offline; u.status.clear(); users.push(u.clone()) } }
        if !users.is_empty() { ev.push(Ev::Users { users }) }

        let mut seats: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut voice = BTreeMap::new();
        for (s, p) in &self.people {
            seats.entry(p.channel).or_default().push(p.id);
            // Ourselves only in a call: being there without sound isn't one.
            if *s != self.session || self.call.is_some() { voice.insert(self.uid(*s, p), (p.channel, p.silent(), p.deafened())); }
        }
        let mine = self.people.get(&self.session).map(|p| p.id);
        for id in self.told_seats.keys().filter(|k| !seats.contains_key(k)) { ev.push(Ev::Seats { channel: chan_id(*id), seats: vec![] }) }
        for (id, l) in &seats {
            if self.told_seats.get(id) == Some(l) { continue }
            ev.push(Ev::Seats { channel: chan_id(*id), seats: l.iter().map(|u| Seat { user: if Some(*u) == mine { ME.into() } else { u.to_string() }, rank: 0, group: "Here".into() }).collect() })
        }
        self.told_seats = seats;
        for u in self.told_voice.keys().filter(|k| !voice.contains_key(*k)) { ev.push(Ev::VoiceGone { user: u.clone() }) }
        for (u, v) in &voice { if self.told_voice.get(u) != Some(v) { ev.push(Ev::Voice { user: u.clone(), channel: chan_id(v.0), mute: v.1, deaf: v.2 }) } }
        self.told_voice = voice;
        host::tell(ev)
    }

    // ------------------------------------------------------------ voice

    /// The server has us where the call is.
    pub(crate) fn joined(&mut self, ask: u64, c: Call) {
        self.call = Some(c);
        self.sync(false);
        if !self.udp_open { host::udp(UDP, &self.field("server"), self.field("port").parse().ok().filter(|p| *p > 0).unwrap_or(PORT)) }
        // Each packet carries about as much around the sound as the lowest quality needs for itself.
        let want: u32 = match self.set.get("quality").map(String::as_str) { Some("Saves data") => 20_000, Some("High") => 72_000, Some("Highest") => 96_000, _ => 40_000 };
        let most = if self.bandwidth > 0 { self.bandwidth.saturating_sub(17_000).max(8_000) } else { want };
        host::answer(ask, Ok(Answer::Voice { bitrate: want.min(most) }));
        let p = self.people.get(&self.session).cloned().unwrap_or_default();
        if p.suppress { self.toast("Only some people may talk in this channel, and you aren't one of them") } else if p.mute { self.toast("An admin has muted you here. Nobody can hear you.") }
    }

    pub(crate) fn drop_udp(&mut self) {
        host::close(UDP);
        host::timer(T_UDP, 0);
        (self.udp_open, self.udp_heard) = (false, 0);
    }

    fn voice(&mut self, b: &[u8], udp: bool) {
        match wire::voice(b) {
            Some(Voice::Ping(_)) if udp => { if self.udp_heard == 0 { host::log("voice goes over UDP") } self.udp_heard = host::now() }
            Some(Voice::Said { who, at, last, opus }) => {
                if self.call.is_none_or(|c| c.deaf) { return }
                if let Some(p) = self.people.get(&who) { if who != self.session { host::play(p.id, at, last, opus) } }
            }
            _ => {}
        }
    }

    /// Loose packets while the server answers those, and over the main connection otherwise.
    fn pass_on(&mut self, p: &[u8]) {
        if self.udp_open && self.udp_heard > 0 {
            if let Some(c) = &mut self.crypt { let s = c.seal(p); return host::write(UDP, &s) }
        }
        host::write(CONN, &frame(kind::TUNNEL, p))
    }

    fn udp_ping(&mut self) {
        if !self.udp_open || self.phase != Phase::On { return }
        let now = host::now();
        if self.udp_heard > 0 && now - self.udp_heard > 12_000 { self.udp_heard = 0; self.udp_since = now }
        if let Some(c) = &mut self.crypt { let s = c.seal(&wire::ping(now as u64)); host::write(UDP, &s) }
        // Quickly at first, so the call gets there soon. Then only enough to keep the way open.
        host::timer(T_UDP, if self.udp_heard == 0 && now - self.udp_since < 10_000 { 500 } else { 5000 });
    }

    fn ping(&mut self) {
        let mut p = Put::new().num(1, host::now() as u64);
        if let Some(c) = &self.crypt { p = p.num(2, c.good as u64).num(3, c.late as u64).num(4, c.lost as u64).num(5, c.resync as u64) }
        self.send(kind::PING, p);
        host::timer(T_PING, 15_000);
    }
}

pub(crate) fn chan_id(id: u32) -> String { format!("c{id}") }
pub(crate) fn chan_of(id: &str) -> Option<u32> { id.strip_prefix('c')?.parse().ok() }
