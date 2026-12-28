//! An IRC client as a Rusty Lobby plugin, and the example to copy from. One copy runs one account on
//! one network. `wire` reads and writes lines, `looks` does formatting, `sasl` signs in, `said` handles
//! what the server says and `typed` what the person does.

mod looks;
mod said;
mod sasl;
mod typed;
mod wire;

use rl_plugin_kit::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use wire::{fold, Line};

plugin!(Irc, "plugin.json");

pub(crate) const NET: &str = "net";
/// The server's own channel, for everything that belongs nowhere else.
pub(crate) const STATUS: &str = "*server*";
const CONN: u32 = 1;
const T_SEND: u32 = 1;
const T_PING: u32 = 2;
const T_AGAIN: u32 = 3;
const T_WAITS: u32 = 4;
const T_NICK: u32 = 5;
/// Per channel, for scrolling back on servers that keep no history.
const LOG: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Phase { Off, Connecting, Registering, On }

#[derive(Clone, Debug, Default)]
pub(crate) struct Person {
    pub id: String,
    pub nick: String,
    pub host: String,
    pub account: String,
    pub real: String,
    pub away: Option<String>,
    pub bot: bool,
    /// Set by MONITOR for people we share no channel with.
    pub on: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Kept { pub msg: Message, pub msgid: String }

#[derive(Clone, Debug, Default)]
pub(crate) struct Chan {
    pub id: String,
    pub name: String,
    pub topic: String,
    pub key: String,
    pub dm: bool,
    pub on: bool,
    /// User ID to status marks, such as `@+`.
    pub seats: BTreeMap<String, String>,
    pub names: Vec<(String, String)>,
    pub log: VecDeque<Kept>,
    /// The server has nothing older.
    pub all: bool,
    /// When each person last spoke, to know whose leaving is worth mentioning.
    pub spoke: BTreeMap<String, i64>,
}

/// Something asked for whose answer comes in several lines.
pub(crate) struct Wait { pub ask: Option<u64>, pub what: What, pub key: String, pub lines: Vec<String>, pub items: Vec<(i64, String, String)>, pub at: i64 }
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum What { Whois, Whowas, Who, List, Bans, Modes, Join, History, Motd, Lusers, Version, Topic, Names, Ctcp }

pub(crate) struct Echo { pub ask: Option<u64>, pub nonce: String, pub to: String, pub at: i64, pub label: String }

#[derive(Default)]
pub(crate) struct Batch { pub kind: String, pub to: String, pub lines: Vec<Line> }

pub struct Irc {
    pub(crate) set: Values,
    pub(crate) acc: Values,
    pub(crate) phase: Phase,
    pub(crate) nick: String,
    pub(crate) mask: String,
    pub(crate) caps: BTreeSet<String>,
    pub(crate) offered: BTreeMap<String, String>,
    pub(crate) support: BTreeMap<String, String>,
    pub(crate) people: BTreeMap<String, Person>,
    pub(crate) chans: BTreeMap<String, Chan>,
    pub(crate) waits: Vec<Wait>,
    pub(crate) echoes: Vec<Echo>,
    pub(crate) batches: BTreeMap<String, Batch>,
    pub(crate) friends: BTreeSet<String>,
    pub(crate) ignored: BTreeSet<String>,
    pub(crate) sasl: Option<sasl::Sasl>,
    pub(crate) heard: String,
    pub(crate) nick_tries: u32,
    pub(crate) motd: Vec<String>,
    /// The first message of the day has passed, which is when a server is ready.
    pub(crate) greeted: bool,
    inbox: Vec<u8>,
    outbox: VecDeque<String>,
    tokens: u32,
    counter: u32,
    failures: u32,
    /// The person left on purpose, or the server said no.
    pub(crate) stay_off: bool,
    pinged: bool,
    told: bool,
    pub(crate) away: Option<String>,
    pub(crate) last_seen: i64,
}

impl Plugin for Irc {
    fn start(settings: Values, account: Option<Values>) -> Self {
        let acc = account.unwrap_or_default();
        let list = |k: &str| host::get(k).split_whitespace().map(String::from).collect();
        let nick = acc.get("nick").map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| "guest".into());
        let mut i = Irc {
            set: settings, acc, phase: Phase::Off, nick, mask: String::new(), caps: BTreeSet::new(), offered: BTreeMap::new(), support: BTreeMap::new(), people: BTreeMap::new(), chans: BTreeMap::new(),
            waits: vec![], echoes: vec![], batches: BTreeMap::new(), friends: list("friends"), ignored: list("ignored"), sasl: None, heard: String::new(), nick_tries: 0, motd: vec![], greeted: false, inbox: vec![], outbox: VecDeque::new(), tokens: 5, counter: 0,
            failures: 0, stay_off: false, pinged: false, told: false, away: None, last_seen: host::get("seen").parse().unwrap_or(0),
        };
        i.connect();
        i
    }

    fn settings(&mut self, s: Values) { self.set = s }

    fn opened(&mut self, _: u32) {
        self.phase = Phase::Registering;
        self.now("CAP LS 302");
        let pass = self.field("pass");
        if !pass.is_empty() { self.now(&format!("PASS :{pass}")) }
        self.now(&format!("NICK {}", self.nick));
        let user: String = Some(self.field("username")).filter(|u| !u.is_empty()).unwrap_or_else(|| self.nick.clone()).chars().filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c)).collect();
        let real = Some(self.field("realname")).filter(|r| !r.is_empty()).unwrap_or_else(|| self.nick.clone());
        self.now(&format!("USER {} 0 * :{real}", if user.is_empty() { "user".into() } else { user }));
        host::timer(T_PING, 60_000);
        host::timer(T_WAITS, 5_000);
    }

    fn data(&mut self, _: u32, d: Vec<u8>) {
        self.pinged = false;
        self.inbox.extend(d);
        // A line without an end can't be real, and mustn't grow forever.
        if self.inbox.len() > 1 << 20 { self.inbox.clear() }
        let mut all = std::mem::take(&mut self.inbox);
        let end = all.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        self.inbox = all.split_off(end);
        for l in all.split(|b| *b == b'\n') {
            let l = l.strip_suffix(b"\r").unwrap_or(l);
            if l.is_empty() { continue }
            if let Some(l) = wire::parse(&wire::text(l)) { self.line(l) }
        }
    }

    fn closed(&mut self, _: u32, why: String) { self.lost(&why) }

    fn timer(&mut self, id: u32) {
        match id {
            T_SEND => { self.tokens = (self.tokens + 1).min(5); self.pump() }
            T_PING => {
                if self.phase == Phase::Off { return }
                if self.pinged { host::close(CONN); return self.lost("The server stopped answering") }
                self.pinged = true;
                if self.phase == Phase::On { self.now(&format!("PING :rl{}", host::now())) }
                host::timer(T_PING, 60_000);
            }
            T_AGAIN => if self.phase == Phase::Off && !self.stay_off { self.connect() },
            T_WAITS => {
                let now = host::now();
                for w in std::mem::take(&mut self.waits) { if now - w.at > 30_000 { self.give_up(w) } else { self.waits.push(w) } }
                for e in std::mem::take(&mut self.echoes) { if now - e.at > 20_000 { if let Some(a) = e.ask { host::answer(a, Err("The server didn't confirm this message".into())) } } else { self.echoes.push(e) } }
                if self.phase != Phase::Off { host::timer(T_WAITS, 5_000) }
            }
            T_NICK => {
                let want = self.field("nick");
                if self.phase == Phase::On && !want.is_empty() && self.fold(&want) != self.fold(&self.nick) { self.send(format!("NICK {want}")); host::timer(T_NICK, 120_000) }
            }
            _ => {}
        }
    }

    fn ask(&mut self, id: u64, req: Req) -> Option<Result<Answer, String>> { self.asked(id, req) }

    fn stop(&mut self, _: &str) {
        self.remember();
        if self.phase == Phase::On { let q = self.setting("quit"); self.now(&format!("QUIT :{q}")) }
        host::close(CONN);
    }
}

impl Irc {
    pub(crate) fn field(&self, k: &str) -> String { self.acc.get(k).map(|v| v.trim().to_string()).unwrap_or_default() }
    pub(crate) fn setting(&self, k: &str) -> String { self.set.get(k).map(|v| v.trim().to_string()).unwrap_or_default() }
    pub(crate) fn fold(&self, s: &str) -> String { fold(s, self.support.get("CASEMAPPING").map_or("rfc1459", String::as_str)) }
    pub(crate) fn has(&self, cap: &str) -> bool { self.caps.contains(cap) }
    pub(crate) fn is_channel(&self, s: &str) -> bool { let t = self.support.get("CHANTYPES").map_or("#&", String::as_str); s.starts_with(|c| t.contains(c)) }
    /// The letters and the marks they show as, highest first: `("ov", "@+")`.
    pub(crate) fn prefixes(&self) -> (String, String) {
        self.support.get("PREFIX").and_then(|p| p.strip_prefix('(')?.split_once(')')).map_or(("ov".into(), "@+".into()), |(a, b)| (a.into(), b.into()))
    }
    pub(crate) fn history_cap(&self) -> bool { (self.has("draft/chathistory") || self.has("chathistory")) && self.has("batch") && self.has("server-time") }
    pub(crate) fn tls(&self) -> bool { !self.field("tls").is_empty() }

    pub(crate) fn connect(&mut self) {
        let (host, tls) = (self.field("server"), self.tls());
        let port = self.field("port").parse().unwrap_or(if tls { 6697 } else { 6667 });
        self.phase = Phase::Connecting;
        self.stay_off = false;
        (self.inbox, self.outbox, self.tokens, self.pinged) = (vec![], VecDeque::new(), 5, false);
        self.caps.clear(); self.offered.clear(); self.support.clear(); self.batches.clear();
        (self.sasl, self.nick_tries, self.greeted) = (None, 0, false);
        if let Some(n) = Some(self.field("nick")).filter(|n| !n.is_empty()) { self.nick = n }
        host::tell(vec![Ev::Offline { why: format!("Connecting to {host}…") }]);
        host::connect(CONN, &host, port, tls, &self.field("pin"));
    }

    pub(crate) fn lost(&mut self, why: &str) {
        if self.phase == Phase::Off { return }
        let was = self.phase;
        self.phase = Phase::Off;
        // The server's own words say more than a closed connection.
        let why = Some(std::mem::take(&mut self.heard)).filter(|h| !h.is_empty()).unwrap_or_else(|| why.into());
        for w in std::mem::take(&mut self.waits) { if let Some(a) = w.ask { host::answer(a, Err("The connection was lost".into())) } }
        for e in std::mem::take(&mut self.echoes) { if let Some(a) = e.ask { host::answer(a, Err("The connection was lost".into())) } }
        let mut ev = vec![];
        for c in self.chans.values_mut() {
            if c.on && !c.dm && c.id != STATUS { ev.push(Ev::Seats { channel: c.id.clone(), seats: vec![] }) }
            c.on = c.id == STATUS;
            c.seats.clear();
        }
        host::tell(ev);
        self.remember();
        if self.stay_off { return host::tell(vec![Ev::Offline { why }]) }
        self.failures = if was == Phase::On { 0 } else { self.failures + 1 };
        let wait = [3u64, 5, 10, 30, 60, 120, 300][(self.failures as usize).min(6)];
        host::tell(vec![Ev::Offline { why: format!("{why}. Trying again in {wait} s") }]);
        host::timer(T_AGAIN, wait * 1000);
    }

    /// Stops for good. Trying the same thing again would only get us banned.
    pub(crate) fn refuse(&mut self, why: &str) {
        self.stay_off = true;
        self.heard = why.into();
        host::close(CONN);
        self.lost(why);
        host::tell(vec![Ev::SignedOut { why: why.into() }]);
    }

    fn remember(&self) { if self.last_seen > 0 { host::put("seen", &self.last_seen.to_string()) } }

    /// Straight out, before everything else.
    pub(crate) fn now(&mut self, l: &str) {
        // One line stays one line, whatever was typed or pasted into it.
        let l: String = l.chars().map(|c| if matches!(c, '\r' | '\n' | '\0') { ' ' } else { c }).collect();
        host::write(CONN, format!("{l}\r\n").as_bytes())
    }
    /// Five at once, then one every second, or servers throw us out for flooding.
    pub(crate) fn send(&mut self, l: String) { self.outbox.push_back(l); self.pump() }
    pub(crate) fn queue_len(&self) -> usize { self.outbox.len() }
    fn pump(&mut self) {
        while self.tokens > 0 { let Some(l) = self.outbox.pop_front() else { break }; self.tokens -= 1; self.now(&l) }
        if self.tokens < 5 || !self.outbox.is_empty() { host::timer(T_SEND, 1000) }
    }

    // -------------------------------------------------------- people

    /// The stable ID of a nickname. People keep theirs when they change nickname.
    pub(crate) fn who(&mut self, nick: &str) -> String {
        if self.fold(nick) == self.fold(&self.nick) { return "me".into() }
        let k = self.fold(nick);
        if let Some(p) = self.people.get(&k) { return p.id.clone() }
        self.counter += 1;
        let id = format!("u{}", self.counter);
        self.people.insert(k, Person { id: id.clone(), nick: nick.into(), ..Default::default() });
        id
    }
    pub(crate) fn person(&self, id: &str) -> Option<&Person> { self.people.values().find(|p| p.id == id) }
    pub(crate) fn nick_of(&self, id: &str) -> String { if id == "me" { self.nick.clone() } else { self.person(id).map(|p| p.nick.clone()).unwrap_or_default() } }
    pub(crate) fn user(&self, p: &Person) -> User {
        let here = p.on || self.chans.values().any(|c| c.seats.contains_key(&p.id));
        let k = self.fold(&p.nick);
        User { id: p.id.clone(), name: p.nick.clone(), presence: match (&p.away, here) { (_, false) => Presence::Offline, (Some(_), _) => Presence::Idle, _ => Presence::Online }, status: p.away.clone().unwrap_or_default(), bot: p.bot, friend: self.friends.contains(&k), blocked: self.ignored.contains(&k) }
    }
    pub(crate) fn me(&self) -> User { User { id: "me".into(), name: self.nick.clone(), presence: if self.away.is_some() { Presence::Idle } else { Presence::Online }, status: self.away.clone().unwrap_or_default(), ..Default::default() } }
    pub(crate) fn tell_person(&self, nick: &str) { if let Some(p) = self.people.get(&self.fold(nick)) { host::tell(vec![Ev::Users { users: vec![self.user(p)] }]) } }
    /// Notes what a line says about whoever sent it.
    pub(crate) fn meet(&mut self, l: &Line) -> String {
        let id = self.who(&l.nick);
        let k = self.fold(&l.nick);
        if id == "me" { if !l.host.is_empty() { self.mask = format!("{}!{}", l.nick, l.host) } return id }
        let mut news = false;
        if let Some(p) = self.people.get_mut(&k) {
            if !l.host.is_empty() { p.host = l.host.clone() }
            if let Some(a) = l.tag("account") { p.account = a.into() }
            if l.tag("bot").is_some() && !p.bot { p.bot = true; news = true }
        }
        if news { self.tell_person(&l.nick) }
        id
    }
    pub(crate) fn is_ignored(&self, l: &Line) -> bool { !l.nick.is_empty() && self.ignored.contains(&self.fold(&l.nick)) }

    // -------------------------------------------------------- channels

    pub(crate) fn chan_event(&self, c: &Chan) -> Ev {
        Ev::Channel { channel: Channel {
            id: c.id.clone(), server: (!c.dm).then(|| NET.into()), kind: if c.dm { ChannelKind::Dm } else { ChannelKind::Text }, name: if c.dm { String::new() } else { c.name.trim_start_matches('#').to_string() },
            topic: c.topic.clone(), position: if c.id == STATUS { -1 } else { 0 }, people: if c.dm { vec!["me".into(), c.id.trim_start_matches("dm-").into()] } else { vec![] }, ..Default::default()
        } }
    }
    /// The conversation with someone, opened if there is none yet.
    pub(crate) fn dm(&mut self, nick: &str) -> String {
        let id = format!("dm-{}", self.who(nick));
        if !self.chans.contains_key(&id) {
            let c = Chan { id: id.clone(), name: nick.into(), dm: true, on: true, ..Default::default() };
            let ev = self.chan_event(&c);
            self.chans.insert(id.clone(), c);
            self.tell_person(nick);
            host::tell(vec![ev]);
            self.watch(nick, true);
        }
        id
    }
    /// What to put on the line for a channel's ID.
    pub(crate) fn wire_name(&self, id: &str) -> String { match self.chans.get(id) { Some(c) if c.dm => self.nick_of(id.trim_start_matches("dm-")), Some(c) => c.name.clone(), None => String::new() } }
    /// Asks the server to say when someone comes and goes.
    pub(crate) fn watch(&mut self, nick: &str, on: bool) { if self.phase == Phase::On && self.support.contains_key("MONITOR") { self.send(format!("MONITOR {} {nick}", if on { '+' } else { '-' })) } }
    pub(crate) fn seat(&self, user: &str, marks: &str) -> Seat {
        let (modes, signs) = self.prefixes();
        let top = marks.chars().filter_map(|m| signs.chars().position(|s| s == m)).min();
        let (rank, group) = match top {
            None => (0, "People".to_string()),
            Some(i) => (100 - i as i64, match modes.chars().nth(i) { Some('q') => "Owners", Some('a') => "Admins", Some('o') => "Operators", Some('h') => "Half-operators", Some('v') => "Voiced", _ => "Staff" }.into()),
        };
        Seat { user: user.into(), rank, group }
    }
    /// Keeps the account's channel list as the person left it.
    pub(crate) fn save_channels(&mut self) {
        let l: Vec<String> = self.chans.values().filter(|c| c.on && !c.dm && c.id != STATUS).map(|c| if c.key.is_empty() { c.name.clone() } else { format!("{} {}", c.name, c.key) }).collect();
        let l = l.join(", ");
        if self.field("channels") != l { self.acc.insert("channels".into(), l); host::save_account(&self.acc) }
    }

    // -------------------------------------------------------- messages

    pub(crate) fn fresh_id(&mut self, time: i64) -> String { self.counter = self.counter.wrapping_add(1); message_id(time, self.counter) }

    /// Puts a message in its place. `None` when it was there already, which happens with playback.
    pub(crate) fn keep(&mut self, chan: &str, mut m: Message, msgid: String) -> Option<Message> {
        let id = self.fresh_id(m.time);
        let c = self.chans.get_mut(chan)?;
        let same = |k: &Kept| if !msgid.is_empty() && !k.msgid.is_empty() { k.msgid == msgid } else { k.msg.time == m.time && k.msg.author == m.author && k.msg.text == m.text };
        if c.log.iter().rev().take(LOG).any(same) { return None }
        m.id = id;
        m.channel = chan.into();
        let at = c.log.iter().rposition(|k| k.msg.time <= m.time).map_or(0, |i| i + 1);
        c.log.insert(at, Kept { msg: m.clone(), msgid });
        if c.log.len() > LOG { c.log.pop_front(); c.all = false }
        Some(m)
    }

    /// A line about what happened. Shows in `chan`, or on the server's own page.
    pub(crate) fn note(&mut self, chan: &str, text: &str, time: i64) {
        let chan = if self.chans.contains_key(chan) { chan } else { STATUS };
        let (plain, _) = looks::read(text);
        if let Some(m) = self.keep(chan, Message { text: plain, time, system: true, author: "me".into(), ..Default::default() }, String::new()) { host::tell(vec![Ev::Message { message: Box::new(m) }]) }
    }
    /// The server's own words, on its page.
    pub(crate) fn status(&mut self, from: &str, text: &str, time: i64) {
        let (plain, spans) = looks::read(text);
        if plain.trim().is_empty() { return }
        let name = if from.is_empty() { self.support.get("NETWORK").cloned().unwrap_or_else(|| self.field("server")) } else { from.into() };
        if let Some(m) = self.keep(STATUS, Message { author_name: Some(name), text: plain, spans, time, ..Default::default() }, String::new()) { host::tell(vec![Ev::Message { message: Box::new(m) }]) }
    }

    pub(crate) fn mentions(&self, text: &str) -> bool {
        let t = self.fold(text);
        let words = self.setting("words");
        std::iter::once(self.nick.as_str()).chain(words.split(',').map(str::trim)).filter(|w| !w.is_empty()).any(|w| {
            let w = self.fold(w);
            t.match_indices(&w).any(|(i, _)| {
                let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && c != '_');
                edge(t[..i].chars().next_back()) && edge(t[i + w.len()..].chars().next())
            })
        })
    }

    // -------------------------------------------------------- waiting for answers

    pub(crate) fn wait(&mut self, ask: Option<u64>, what: What, key: &str) { let at = host::now(); self.waits.push(Wait { ask, what, key: key.into(), lines: vec![], items: vec![], at }) }
    pub(crate) fn waiting(&mut self, what: What, key: Option<&str>) -> Option<&mut Wait> { self.waits.iter_mut().find(|w| w.what == what && key.is_none_or(|k| w.key == k)) }
    pub(crate) fn done(&mut self, what: What, key: Option<&str>) -> Option<Wait> { let i = self.waits.iter().position(|w| w.what == what && key.is_none_or(|k| w.key == k))?; Some(self.waits.remove(i)) }
    pub(crate) fn reply(&self, ask: Option<u64>, a: Answer) { match ask { Some(id) => host::answer(id, Ok(a)), None => host::tell(vec![Ev::Show { answer: a }]) } }
    fn give_up(&mut self, w: Wait) {
        // A list that never ended still has something in it.
        match w.what {
            What::List if !w.items.is_empty() => self.show_list(w),
            What::History => { let c = self.page_from(&w.key, None, 50); if let Some(a) = w.ask { host::answer(a, Ok(c)) } }
            _ => if let Some(a) = w.ask { host::answer(a, Err("The server didn't answer".into())) },
        }
    }
    pub(crate) fn show_list(&mut self, mut w: Wait) {
        w.items.sort_by(|a, b| b.0.cmp(&a.0));
        let n = w.items.len();
        let items = w.items.into_iter().take(150).map(|(people, name, topic)| Choice { label: format!("{name}  ·  {people}{}", if topic.is_empty() { String::new() } else { format!("  ·  {}", topic.chars().take(80).collect::<String>()) }), menu: "join".into(), values: [("name".to_string(), name)].into() }).collect();
        self.reply(w.ask, if n == 0 { Answer::Toast { text: "No channels found".into() } } else { Answer::Pick { title: if n > 150 { format!("{n} channels, the 150 biggest shown") } else { format!("{n} channels") }, items } })
    }

    /// Up to `limit` messages before `before`, from what we have.
    pub(crate) fn page_from(&self, chan: &str, before: Option<&str>, limit: usize) -> Answer {
        let Some(c) = self.chans.get(chan) else { return Answer::Page { messages: vec![], users: vec![], end: true } };
        let l: Vec<&Kept> = c.log.iter().filter(|k| before.is_none_or(|b| k.msg.id.as_str() < b)).collect();
        let from = l.len().saturating_sub(limit);
        let messages: Vec<Message> = l[from..].iter().map(|k| k.msg.clone()).collect();
        let ids: BTreeSet<&str> = messages.iter().map(|m| m.author.as_str()).collect();
        let users = self.people.values().filter(|p| ids.contains(p.id.as_str())).map(|p| self.user(p)).collect();
        Answer::Page { messages, users, end: from == 0 && (c.all || !self.history_cap() || c.id == STATUS) }
    }

    pub(crate) fn tell_start(&mut self) {
        let mut ev = vec![Ev::Online { user: self.me() }];
        let name = self.support.get("NETWORK").cloned().unwrap_or_else(|| self.field("server"));
        ev.push(Ev::Server { server: Server { id: NET.into(), name, about: self.field("server") } });
        if !self.told {
            self.told = true;
            self.chans.insert(STATUS.into(), Chan { id: STATUS.into(), name: "server".into(), on: true, all: true, ..Default::default() });
            ev.push(self.chan_event(&self.chans[STATUS]));
        }
        host::tell(ev);
    }
}

#[cfg(test)]
mod tests;
