//! What the server says.

use crate::{looks, sasl, wire::{self, Line}, *};

const WANTED: [&str; 28] = [
    "draft/event-playback",
    "message-tags", "server-time", "echo-message", "batch", "labeled-response", "account-tag", "account-notify", "away-notify", "extended-join", "multi-prefix", "userhost-in-names", "invite-notify", "chghost", "setname", "cap-notify", "standard-replies",
    "draft/chathistory", "chathistory", "draft/message-redaction", "draft/read-marker", "extended-monitor", "draft/extended-monitor", "znc.in/playback", "znc.in/self-message", "draft/channel-rename", "solanum.chat/identify-msg", "sasl",
];

impl Irc {
    pub(crate) fn line(&mut self, l: Line) {
        let time = l.tag("time").and_then(wire::when).unwrap_or_else(host::now);
        // Lines of a batch wait for its end.
        if l.cmd == "BATCH" { return self.batch(l) }
        if let Some(b) = l.tag("batch") { if let Some(b) = self.batches.get_mut(b) { if b.lines.len() < 5000 { b.lines.push(l) } return } }
        self.take(l, time, false);
    }

    fn batch(&mut self, l: Line) {
        let id = l.arg(0).to_string();
        if let Some(id) = id.strip_prefix('+') {
            // One batch can sit in another. The inner one's lines then go with the outer.
            let kind = l.arg(1).to_string();
            if self.batches.len() < 50 { self.batches.insert(id.into(), Batch { kind, to: l.arg(2).into(), lines: vec![] }); }
            return;
        }
        let Some(b) = id.strip_prefix('-').and_then(|i| self.batches.remove(i)) else { return };
        let past = matches!(b.kind.as_str(), "chathistory" | "draft/chathistory" | "znc.in/playback");
        let mut got = 0;
        for l in b.lines {
            let time = l.tag("time").and_then(wire::when).unwrap_or_else(host::now);
            got += 1;
            self.take(l, time, past);
        }
        if past && b.kind != "znc.in/playback" {
            let k = if self.is_channel(&b.to) { self.fold(&b.to) } else { format!("dm-{}", self.who(&b.to)) };
            if let Some(w) = self.done(What::History, Some(&k)) {
                let before = w.lines.first().cloned();
                if got == 0 { if let Some(c) = self.chans.get_mut(&k) { c.all = true } }
                let p = self.page_from(&k, before.as_deref(), 50);
                self.reply(w.ask, p);
            }
        }
    }

    /// `past`: from the server's history, so it isn't news.
    fn take(&mut self, l: Line, time: i64, past: bool) {
        if !past && time > self.last_seen { self.last_seen = time }
        match l.cmd.as_str() {
            "PING" => { let a = l.last().to_string(); self.now(&format!("PONG :{a}")) }
            "PONG" => {}
            "ERROR" => self.heard = looks::read(l.last()).0,
            "CAP" => self.cap(&l),
            "AUTHENTICATE" => self.authenticate(l.arg(0)),
            // Our own request for missed messages, echoed back.
            "PRIVMSG" if l.arg(0) == "*playback" => {}
            "PRIVMSG" | "NOTICE" => self.message(l, time, past),
            "TAGMSG" => if !past { self.tagmsg(l) },
            "JOIN" => if !past { self.join(l, time) },
            "PART" => if !past { self.part(l.nick.clone(), &l, l.arg(0).to_string(), l.args.get(1).cloned().unwrap_or_default(), None, time) },
            "KICK" => if !past { let (who, why) = (l.arg(1).to_string(), l.args.get(2).cloned().unwrap_or_default()); self.part(who, &l, l.arg(0).to_string(), why, Some(l.nick.clone()), time) },
            "QUIT" => if !past { self.quit(&l, time) },
            "NICK" => if !past { self.renamed(&l, time) },
            "TOPIC" => if !past {
                let k = self.fold(l.arg(0));
                let (t, _) = looks::read(l.last());
                if let Some(c) = self.chans.get_mut(&k) { c.topic = t.clone(); let c = c.clone(); host::tell(vec![self.chan_event(&c)]) }
                self.note(&k, &if t.is_empty() { format!("{} removed the topic", l.nick) } else { format!("{} changed the topic to: {t}", l.nick) }, time);
            },
            "MODE" => if !past { self.mode(&l, time) },
            "INVITE" => self.invited(&l, time),
            "AWAY" => { self.meet(&l); let k = self.fold(&l.nick); if let Some(p) = self.people.get_mut(&k) { p.away = l.args.first().cloned() } self.tell_person(&l.nick) }
            "ACCOUNT" => { self.meet(&l); let k = self.fold(&l.nick); if let Some(p) = self.people.get_mut(&k) { p.account = if l.arg(0) == "*" { String::new() } else { l.arg(0).into() } } }
            "CHGHOST" => { let k = self.fold(&l.nick); if let Some(p) = self.people.get_mut(&k) { p.host = format!("{}@{}", l.arg(0), l.arg(1)) } }
            "SETNAME" => { let k = self.fold(&l.nick); if let Some(p) = self.people.get_mut(&k) { p.real = l.last().into() } }
            "REDACT" => {
                let k = self.place(l.arg(0), &l.nick);
                let gone = self.chans.get_mut(&k).and_then(|c| { let i = c.log.iter().position(|x| x.msgid == l.arg(1))?; Some(c.log.remove(i)?.msg.id) });
                if let Some(id) = gone { host::tell(vec![Ev::Delete { channel: k, id }]) }
            }
            "MARKREAD" => if let Some(t) = l.arg(1).strip_prefix("timestamp=").and_then(wire::when) {
                let k = self.place(l.arg(0), "");
                if let Some(id) = self.chans.get(&k).and_then(|c| c.log.iter().rev().find(|x| x.msg.time <= t)).map(|x| x.msg.id.clone()) { host::tell(vec![Ev::Read { channel: k, id }]) }
            },
            "RENAME" => {
                let (old, new) = (self.fold(l.arg(0)), l.arg(1).to_string());
                let to = self.fold(&new);
                if let Some(mut c) = self.chans.remove(&old) {
                    host::tell(vec![Ev::ChannelGone { id: old }]);
                    c.id = to.clone(); c.name = new.clone();
                    for k in &mut c.log { k.msg.channel = to.clone() }
                    let seats: Vec<Seat> = c.seats.iter().map(|(u, m)| self.seat(u, m)).collect();
                    let ev = self.chan_event(&c);
                    self.chans.insert(to.clone(), c);
                    host::tell(vec![ev, Ev::Seats { channel: to.clone(), seats }]);
                    self.note(&to, &format!("This channel is now called {new}"), time);
                    self.save_channels();
                }
            }
            "FAIL" | "WARN" | "NOTE" => {
                let text = l.last().to_string();
                let cmd = l.arg(0).to_ascii_uppercase();
                if l.cmd == "FAIL" {
                    if cmd == "CHATHISTORY" { if let Some(w) = self.waits.iter().position(|w| w.what == What::History).map(|i| self.waits.remove(i)) { let p = self.page_from(&w.key.clone(), w.lines.first().map(String::as_str), 50); return self.reply(w.ask, p) } }
                    if cmd == "REDACT" || cmd == "PRIVMSG" || cmd == "TAGMSG" { self.fail_sent(None, &text); }
                    host::tell(vec![Ev::Toast { text: text.clone() }]);
                }
                self.status("", &text, time)
            }
            "WALLOPS" | "GLOBOPS" => { let n = l.nick.clone(); self.status(&n, l.last(), time) }
            c if c.len() == 3 && c.bytes().all(|b| b.is_ascii_digit()) => { let n = c.parse().unwrap_or(0); self.numeric(n, l, time) }
            _ => { let t = l.args.join(" "); self.status("", &format!("{} {t}", l.cmd), time) }
        }
    }

    // -------------------------------------------------------- connecting

    fn cap(&mut self, l: &Line) {
        let list = l.last().to_string();
        let each = || list.split_whitespace().map(|c| c.split_once('=').unwrap_or((c, "")));
        match l.arg(1).to_ascii_uppercase().as_str() {
            "LS" | "NEW" => {
                for (k, v) in each() { self.offered.insert(k.into(), v.into()); }
                // More to come.
                if l.arg(2) == "*" && l.args.len() > 3 { return }
                if let Some(s) = self.offered.get("sts").cloned() {
                    // The server wants to be reached encrypted only. From now on it is.
                    let port = s.split(',').find_map(|p| p.strip_prefix("port=")).and_then(|p| p.parse::<u16>().ok());
                    if let (false, Some(p)) = (self.tls(), port) {
                        self.acc.insert("tls".into(), "1".into()); self.acc.insert("port".into(), p.to_string());
                        host::save_account(&self.acc);
                        host::close(1);
                        return self.connect();
                    }
                }
                let want: Vec<&str> = WANTED.iter().copied().filter(|c| self.offered.contains_key(*c) && !self.caps.contains(*c) && (*c != "sasl" || !self.field("password").is_empty())).collect();
                if want.is_empty() { if self.phase == Phase::Registering { self.now("CAP END") } return }
                // Long lists don't fit into one line.
                for part in want.chunks(12) { self.now(&format!("CAP REQ :{}", part.join(" "))) }
                if self.phase == Phase::Registering { self.now("CAP LIST") }
            }
            "ACK" => for (k, _) in each() { if let Some(k) = k.strip_prefix('-') { self.caps.remove(k); } else { self.caps.insert(k.into()); } },
            "NAK" => {}
            "DEL" => for (k, _) in each() { self.caps.remove(k); self.offered.remove(k); },
            // Everything asked for has been answered by now.
            "LIST" => if self.phase == Phase::Registering {
                if self.has("sasl") {
                    let mechs = self.offered.get("sasl").cloned().unwrap_or_default();
                    let nonce: String = host::random(18).iter().map(|b| format!("{b:02x}")).collect();
                    let user = Some(self.field("login")).filter(|u| !u.is_empty()).unwrap_or_else(|| self.field("nick"));
                    let (s, name) = sasl::choose(&mechs, &user, &self.field("password"), nonce);
                    self.sasl = Some(s);
                    self.now(&format!("AUTHENTICATE {name}"))
                } else if l.arg(2) != "*" || l.args.len() < 4 { self.now("CAP END") }
            },
            _ => {}
        }
    }

    fn authenticate(&mut self, given: &str) {
        let Some(s) = &mut self.sasl else { return };
        match s.step(given) {
            Ok(b) => for p in sasl::pieces(&b) { self.now(&format!("AUTHENTICATE {p}")) },
            Err(e) => { self.now("AUTHENTICATE *"); self.refuse(&e) }
        }
    }

    fn welcome(&mut self, l: &Line) {
        self.phase = Phase::On;
        self.nick = l.arg(0).into();
        self.failures = 0;
        self.heard.clear();
        self.tell_start();
        let can = [("draft/message-redaction", Can::Delete), ("message-tags", Can::React), ("message-tags", Can::Typing)];
        let mut v = vec![Can::Reply, Can::Search, Can::Dm, Can::Topic, Can::Kick, Can::Ban, Can::Block, Can::Friend, Can::Profile, Can::Status, Can::Nick, Can::Join, Can::LeaveChannel];
        v.extend(can.iter().filter(|c| self.has(c.0)).map(|c| c.1));
        host::tell(vec![Ev::Can { can: v }]);
        host::timer(5, 60_000);
    }

    /// After the greeting, when the server has said everything about itself.
    fn ready(&mut self) {
        self.tell_start();
        let (login, pass) = (self.field("login"), self.field("password"));
        if !pass.is_empty() && !self.has("sasl") {
            // Older networks only know this way. Not over an open connection to a stranger.
            if self.tls() { self.now(&format!("PRIVMSG NickServ :IDENTIFY {}{pass}", if login.is_empty() { String::new() } else { format!("{login} ") })) }
            else { host::tell(vec![Ev::Toast { text: "Not signed in: this server has no safe way to do it without TLS".into() }]) }
        }
        for c in self.field("perform").split(';').map(str::trim).filter(|c| !c.is_empty()).map(String::from).collect::<Vec<_>>() { let _ = self.command(None, STATUS, &c); }
        // What was open before comes first, then the saved list.
        let mut join: Vec<(String, String)> = vec![];
        for c in self.field("channels").split(',').map(str::trim).filter(|c| !c.is_empty()) { let (n, k) = c.split_once(' ').unwrap_or((c, "")); join.push((if self.is_channel(n) { n.into() } else { format!("#{n}") }, k.trim().into())) }
        // Those with a password have to come first in a joint JOIN.
        join.sort_by_key(|j| j.1.is_empty());
        for part in join.chunks(8) {
            let keys: Vec<&str> = part.iter().map(|j| j.1.as_str()).filter(|k| !k.is_empty()).collect();
            for (n, k) in part { let f = self.fold(n); let id = f.clone(); self.chans.entry(f).or_insert_with(|| Chan { id, name: n.clone(), ..Default::default() }).key = k.clone(); }
            self.send(format!("JOIN {} {}", part.iter().map(|j| j.0.as_str()).collect::<Vec<_>>().join(","), keys.join(",")).trim_end().to_string());
        }
        if self.has("znc.in/playback") { self.send(format!("PRIVMSG *playback :PLAY * {}", self.last_seen / 1000)) }
        if self.support.contains_key("MONITOR") {
            let mut l: Vec<String> = self.friends.iter().cloned().collect();
            for c in self.chans.values().filter(|c| c.dm) { l.push(self.nick_of(c.id.trim_start_matches("dm-"))) }
            for part in l.chunks(30) { self.send(format!("MONITOR + {}", part.join(","))) }
        }
        for f in self.friends.clone() { self.who(&f); self.tell_person(&f) }
        if let Some(a) = self.away.clone() { self.send(format!("AWAY :{a}")) }
    }

    // -------------------------------------------------------- messages

    /// The conversation a line belongs to.
    fn place(&mut self, target: &str, from: &str) -> String {
        // `@#channel` goes to its operators only.
        let t = target.trim_start_matches(|c| self.support.get("STATUSMSG").is_some_and(|s| s.contains(c)));
        if self.is_channel(t) { return self.fold(t) }
        let other = if self.fold(target) == self.fold(&self.nick) { from } else { target };
        format!("dm-{}", self.who(other))
    }

    fn message(&mut self, l: Line, time: i64, past: bool) {
        if self.is_ignored(&l) { return }
        let notice = l.cmd == "NOTICE";
        let raw = l.last().to_string();
        let person = !l.host.is_empty() || (!l.nick.contains('.') && !l.nick.is_empty());
        if !person { return self.status(&l.nick.clone(), &raw, time) }
        let from = self.meet(&l);
        let mine = from == "me";
        let msgid = l.tag("msgid").unwrap_or_default().to_string();

        let mut act = None;
        if let Some(c) = raw.strip_prefix('\x01') {
            let c = c.trim_end_matches('\x01');
            let (cmd, args) = c.split_once(' ').unwrap_or((c, ""));
            if cmd.eq_ignore_ascii_case("ACTION") { act = Some(args.to_string()) } else { if !past && !mine { self.ctcp(&l, cmd, args, notice, time) } return }
        }
        let to = l.arg(0).to_string();
        let mut place = self.place(&to, &l.nick);
        if !self.chans.contains_key(&place) {
            // A service's or stranger's notice doesn't open a conversation by itself.
            if notice || (past && !place.starts_with("dm-")) { place = STATUS.into(); }
            else if place.starts_with("dm-") { let other = if mine { to.clone() } else { l.nick.clone() }; place = self.dm(&other) }
            else { return }
        }
        let (mut text, mut spans) = looks::read(act.as_deref().unwrap_or(&raw));
        if act.is_some() { for s in &mut spans { s.italic = true } text = format!("/me {text}"); }
        if notice && place != STATUS { spans.insert(0, Span { text: "(notice) ".into(), italic: true, ..Default::default() }) }
        let reply_to = l.tag("+draft/reply").or(l.tag("+reply")).and_then(|r| self.chans.get(&place)?.log.iter().rev().find(|k| k.msgid == r).map(|k| k.msg.id.clone()));
        let private = place.starts_with("dm-");
        let m = Message { author: from.clone(), author_name: (place == STATUS).then(|| l.nick.clone()), mentions_me: !mine && !past && place != STATUS && !private && self.mentions(&text), text, spans, time, reply_to, ..Default::default() };
        let Some(mut m) = self.keep(&place, m, msgid) else { return };
        if let Some(c) = self.chans.get_mut(&place) { c.spoke.insert(from.clone(), time); }
        if past { return }
        if mine {
            // Our own words coming back. The app shows them already and waits to hear they arrived.
            let label = l.tag("label").unwrap_or_default();
            let i = self.echoes.iter().position(|e| !label.is_empty() && e.label == label).or_else(|| self.echoes.iter().position(|e| e.label.is_empty() && e.to == place));
            if let Some(e) = i.map(|i| self.echoes.remove(i)) {
                m.nonce = Some(e.nonce).filter(|n| !n.is_empty());
                if let Some(a) = e.ask { return host::answer(a, Ok(Answer::Sent { message: Box::new(m) })) }
            }
        }
        host::tell(vec![Ev::Message { message: Box::new(m) }]);
    }

    fn ctcp(&mut self, l: &Line, cmd: &str, args: &str, answer: bool, time: i64) {
        let cmd = cmd.to_ascii_uppercase();
        let from = l.nick.clone();
        if answer {
            let text = match (cmd.as_str(), args.parse::<i64>()) { ("PING", Ok(t)) => format!("{from} answered in {:.1} s", (host::now() - t).max(0) as f64 / 1000.0), _ => format!("{from} answered {cmd}: {}", looks::read(args).0) };
            let k = self.fold(&from);
            match self.done(What::Ctcp, Some(&k)) { Some(w) => self.reply(w.ask, Answer::Toast { text }), None => self.note(STATUS, &text, time) }
            return;
        }
        // Only the simple ones, and nothing about the person or their device.
        let out = match cmd.as_str() {
            _ if self.setting("ctcp").is_empty() => None,
            "VERSION" => Some("Rusty Lobby https://github.com/Fantastic-Dave/RustyLobby".to_string()),
            "PING" => Some(args.chars().take(60).collect()),
            "CLIENTINFO" => Some("ACTION CLIENTINFO PING VERSION".into()),
            _ => None,
        };
        // Through the queue, so a flood of questions can't make us flood the server.
        if let Some(o) = out { if self.queue_len() < 10 { self.send(format!("NOTICE {from} :\x01{cmd} {o}\x01")) } }
        if cmd == "DCC" { self.note(STATUS, &format!("{from} wanted to connect to this device directly (DCC). That would show your IP address, so it isn't answered."), time) }
    }

    fn tagmsg(&mut self, l: Line) {
        if self.is_ignored(&l) { return }
        let from = self.meet(&l);
        let place = self.place(l.arg(0), &l.nick);
        if let Some(t) = l.tag("+typing") { if from != "me" && self.chans.contains_key(&place) { host::tell(vec![Ev::Typing { channel: place.clone(), user: from.clone(), on: t == "active" }]) } }
        let about = l.tag("+draft/reply").or(l.tag("+reply")).unwrap_or_default();
        for (tag, on) in [("+draft/react", true), ("+react", true), ("+draft/unreact", false), ("+unreact", false)] {
            let Some(e) = l.tag(tag).filter(|e| !e.is_empty() && e.chars().count() <= 12) else { continue };
            let Some(k) = self.chans.get_mut(&place).and_then(|c| c.log.iter_mut().rev().find(|k| k.msgid == about && !about.is_empty())) else { continue };
            let r = &mut k.msg.reactions;
            let room = r.len() < 20;
            match r.iter_mut().find(|r| r.emoji == e) {
                Some(x) => { x.count = if on { x.count + 1 } else { x.count.saturating_sub(1) }; if from == "me" { x.me = on } }
                None if on && room => r.push(Reaction { emoji: e.into(), count: 1, me: from == "me" }),
                None => continue,
            }
            r.retain(|x| x.count > 0);
            // Ours was counted by the app when it was pressed.
            let id = k.msg.id.clone();
            if from != "me" { host::tell(vec![Ev::React { channel: place.clone(), id, user: from.clone(), emoji: e.into(), on }]) }
        }
    }

    // -------------------------------------------------------- coming and going

    /// Whether to mention that someone came or went.
    fn worth(&self, chan: &str, user: &str, time: i64) -> bool {
        let Some(c) = self.chans.get(chan) else { return false };
        match self.setting("joins").as_str() { "Always" => true, "Never" => false, _ => c.seats.len() <= 25 || c.spoke.get(user).is_some_and(|t| time - t < 900_000) }
    }

    fn join(&mut self, l: Line, time: i64) {
        let name = l.arg(0).to_string();
        let k = self.fold(&name);
        let id = self.meet(&l);
        if self.has("extended-join") { let f = self.fold(&l.nick); if let Some(p) = self.people.get_mut(&f) { p.account = if l.arg(1) == "*" { String::new() } else { l.arg(1).into() }; p.real = l.arg(2).into() } }
        if id == "me" {
            let c = self.chans.entry(k.clone()).or_insert_with(|| Chan { id: k.clone(), ..Default::default() });
            (c.name, c.on) = (name.clone(), true);
            c.seats.clear(); c.names.clear();
            let c = c.clone();
            host::tell(vec![self.chan_event(&c)]);
            if let Some(w) = self.done(What::Join, Some(&k)) { self.reply(w.ask, Answer::Open { channel: k.clone() }) }
            if self.history_cap() {
                // What was said while we were away.
                let last = c.log.iter().rev().find(|x| !x.msg.system).map(|x| x.msg.time);
                self.send(match last { Some(t) => format!("CHATHISTORY AFTER {name} timestamp={} 100", wire::stamp(t)), None => format!("CHATHISTORY LATEST {name} * 50") });
            }
            self.save_channels();
            return;
        }
        let Some(c) = self.chans.get_mut(&k) else { return };
        c.seats.insert(id.clone(), String::new());
        self.tell_person(&l.nick);
        host::tell(vec![Ev::Seat { channel: k.clone(), seat: self.seat(&id, "") }]);
        if self.worth(&k, &id, time) { self.note(&k, &format!("{} joined", l.nick), time) }
    }

    fn part(&mut self, nick: String, l: &Line, chan: String, why: String, by: Option<String>, time: i64) {
        let k = self.fold(&chan);
        let id = self.who(&nick);
        self.meet(l);
        let why = looks::read(&why).0;
        let tail = if why.is_empty() || (by.is_some() && why == nick) { String::new() } else { format!(": {why}") };
        if id == "me" {
            let Some(c) = self.chans.get_mut(&k) else { return };
            c.on = false;
            c.seats.clear();
            match by {
                // Being thrown out is news, and the channel stays to say so.
                Some(b) => { self.note(&k, &format!("{b} kicked you from {chan}{tail}"), time); host::tell(vec![Ev::Seats { channel: k.clone(), seats: vec![] }, Ev::Toast { text: format!("{b} kicked you from {chan}{tail}") }]) }
                None => { self.chans.remove(&k); host::tell(vec![Ev::ChannelGone { id: k.clone() }]) }
            }
            return self.save_channels();
        }
        let worth = by.is_some() || self.worth(&k, &id, time);
        if let Some(c) = self.chans.get_mut(&k) { c.seats.remove(&id); }
        host::tell(vec![Ev::SeatGone { channel: k.clone(), user: id }]);
        self.tell_person(&nick);
        if worth { self.note(&k, &match by { Some(b) => format!("{b} kicked {nick}{tail}"), None => format!("{nick} left{tail}") }, time) }
    }

    fn quit(&mut self, l: &Line, time: i64) {
        let id = self.meet(l);
        if id == "me" { return }
        let why = looks::read(l.last()).0;
        let list: Vec<String> = self.chans.values().filter(|c| c.seats.contains_key(&id)).map(|c| c.id.clone()).collect();
        for k in list {
            let worth = self.worth(&k, &id, time);
            if let Some(c) = self.chans.get_mut(&k) { c.seats.remove(&id); }
            host::tell(vec![Ev::SeatGone { channel: k.clone(), user: id.clone() }]);
            if worth { self.note(&k, &format!("{} quit{}", l.nick, if why.is_empty() { String::new() } else { format!(": {why}") }), time) }
        }
        let f = self.fold(&l.nick);
        if let Some(p) = self.people.get_mut(&f) { p.on = false }
        self.tell_person(&l.nick);
        // Our own name may be free again.
        if f == self.fold(&self.field("nick")) && f != self.fold(&self.nick) { let n = self.field("nick"); self.send(format!("NICK {n}")) }
    }

    fn renamed(&mut self, l: &Line, time: i64) {
        let new = l.last().to_string();
        let (a, b) = (self.fold(&l.nick), self.fold(&new));
        if a == self.fold(&self.nick) {
            self.nick = new.clone();
            host::tell(vec![Ev::Users { users: vec![self.me()] }, Ev::Toast { text: format!("You're now {new}") }]);
            return;
        }
        let id = self.meet(l);
        if a != b { if let Some(p) = self.people.remove(&a) { self.people.insert(b.clone(), p); } }
        if let Some(p) = self.people.get_mut(&b) { p.nick = new.clone() }
        // The conversation is with a person, not a name.
        if let Some(c) = self.chans.get_mut(&format!("dm-{id}")) { c.name = new.clone() }
        self.tell_person(&new);
        let list: Vec<String> = self.chans.values().filter(|c| c.seats.contains_key(&id)).map(|c| c.id.clone()).collect();
        for k in list { if self.worth(&k, &id, time) { self.note(&k, &format!("{} is now {new}", l.nick), time) } }
    }

    fn mode(&mut self, l: &Line, time: i64) {
        if !self.is_channel(l.arg(0)) { return self.status("", &format!("{} set mode {}", l.nick, l.from(1).join(" ")), time) }
        let k = self.fold(l.arg(0));
        let (modes, signs) = self.prefixes();
        let kinds: Vec<String> = self.support.get("CHANMODES").map_or("beI,k,l,imnpst", String::as_str).split(',').map(String::from).collect();
        let kind = |i: usize, c: char| kinds.get(i).is_some_and(|k| k.contains(c));
        let mut args = l.from(2).iter();
        let mut on = true;
        let mut ev = vec![];
        for c in l.arg(1).chars() {
            match c {
                '+' => on = true, '-' => on = false,
                c if modes.contains(c) => {
                    let Some(n) = args.next() else { continue };
                    let id = self.who(n);
                    let sign = modes.chars().position(|m| m == c).and_then(|i| signs.chars().nth(i)).unwrap_or('?');
                    let Some(s) = self.chans.get_mut(&k).and_then(|c| c.seats.get_mut(&id)) else { continue };
                    s.retain(|x| x != sign);
                    if on { s.push(sign) }
                    let s = s.clone();
                    ev.push(Ev::Seat { channel: k.clone(), seat: self.seat(&id, &s) });
                }
                c if kind(0, c) => { args.next(); }
                c if kind(1, c) => { let a = args.next().cloned().unwrap_or_default(); if c == 'k' { if let Some(x) = self.chans.get_mut(&k) { x.key = if on && a != "*" { a } else if on { x.key.clone() } else { String::new() } } self.save_channels() } }
                c if on && kind(2, c) => { args.next(); }
                _ => {}
            }
        }
        host::tell(ev);
        self.note(&k, &format!("{} set {}", l.nick, l.from(1).join(" ")), time)
    }

    fn invited(&mut self, l: &Line, time: i64) {
        if self.is_ignored(l) { return }
        let (who, chan) = (l.arg(0).to_string(), l.arg(1).to_string());
        if self.fold(&who) != self.fold(&self.nick) { let k = self.fold(&chan); return self.note(&k, &format!("{} invited {who}", l.nick), time) }
        let text = format!("{} invites you to {chan}. Join it with /join {chan}", l.nick);
        self.note(STATUS, &text, time);
        host::tell(vec![Ev::Toast { text: text.clone() }]);
        host::notify(&format!("{} on IRC", l.nick), &format!("Invites you to {chan}"));
    }

    // -------------------------------------------------------- numbers

    fn numeric(&mut self, n: u32, l: Line, time: i64) {
        let rest = || l.from(1).join(" ");
        let second = l.arg(1).to_string();
        let add = |s: &mut Self, w: What, text: String| -> bool { if let Some(x) = s.waiting(w, None) { if x.lines.len() < 500 { x.lines.push(text) } true } else { false } };
        match n {
            1 => { self.welcome(&l); let t = l.last().to_string(); self.status("", &t, time) }
            5 => for a in &l.from(1)[..l.from(1).len().saturating_sub(1)] {
                if let Some(a) = a.strip_prefix('-') { self.support.remove(a); continue }
                let (k, v) = a.split_once('=').unwrap_or((a, ""));
                self.support.insert(k.into(), v.replace("\\x20", " ").replace("\\x5C", "\\").replace("\\x3D", "="));
            },
            375 => self.motd.clear(),
            372 | 377 => if self.motd.len() < 400 { let (t, _) = looks::read(l.last()); self.motd.push(t.strip_prefix("- ").unwrap_or(&t).to_string()) },
            376 | 422 => {
                let first = !std::mem::replace(&mut self.greeted, true);
                let text = if n == 422 { "This server has no message of the day".into() } else { self.motd.join("\n") };
                match self.done(What::Motd, None) { Some(w) => self.reply(w.ask, Answer::Text { title: "Message of the day".into(), text }), None => { let mono = if n == 422 { text } else { format!("\x11{text}") }; self.status("", &mono, time) } }
                if first { self.ready() }
            }
            221 => if !add(self, What::Modes, format!("Your modes: {second}")) { self.status("", &format!("Your modes: {second}"), time) } else if let Some(w) = self.done(What::Modes, None) { self.reply(w.ask, Answer::Toast { text: w.lines.join("\n") }) },
            2..=4 | 250..=255 | 265 | 266 | 396 => {
                if n == 396 { return self.status("", &format!("Your address is now shown as {second}"), time) }
                let t = rest();
                if add(self, What::Lusers, l.from(1).join(" ")) { if n == 266 || (n == 255 && !self.support.contains_key("STATUSMSG")) { if let Some(w) = self.done(What::Lusers, None) { self.reply(w.ask, Answer::Text { title: "Who's on".into(), text: w.lines.join("\n") }) } } } else if n >= 250 { self.status("", &t, time) }
            }
            // The topic, and who set it.
            331 | 332 => {
                let k = self.fold(&second);
                let t = if n == 331 { String::new() } else { looks::read(l.last()).0 };
                if let Some(c) = self.chans.get_mut(&k) { if c.topic != t { c.topic = t.clone(); let c = c.clone(); host::tell(vec![self.chan_event(&c)]) } }
                if let Some(w) = self.done(What::Topic, Some(&k)) { self.reply(w.ask, Answer::Text { title: format!("Topic of {second}"), text: if t.is_empty() { "No topic is set.".into() } else { t } }) }
            }
            333 | 329 | 305 | 306 | 2_000.. => { if n == 305 { self.away = None } if n == 305 || n == 306 { host::tell(vec![Ev::Users { users: vec![self.me()] }]) } }
            353 => {
                let k = self.fold(l.arg(2));
                let signs = self.prefixes().1;
                let list: Vec<(String, String)> = l.last().split_whitespace().map(|w| { let at = w.find(|c| !signs.contains(c)).unwrap_or(0); (w[at..].to_string(), w[..at].to_string()) }).collect();
                if let Some(c) = self.chans.get_mut(&k) { if c.names.len() < 50_000 { c.names.extend(list) } }
            }
            366 => {
                let k = self.fold(&second);
                let list = self.chans.get_mut(&k).map(|c| std::mem::take(&mut c.names)).unwrap_or_default();
                let mut seats = BTreeMap::new();
                for (who, marks) in list {
                    let (nick, host) = who.split_once('!').unwrap_or((&who, ""));
                    let id = self.who(nick);
                    if !host.is_empty() { let f = self.fold(nick); if let Some(p) = self.people.get_mut(&f) { p.host = host.into() } }
                    seats.insert(id, marks);
                }
                if let Some(c) = self.chans.get_mut(&k) { c.seats = seats.clone() }
                let users = self.people.values().filter(|p| seats.contains_key(&p.id)).map(|p| self.user(p)).collect();
                let s = seats.iter().map(|(u, m)| self.seat(u, m)).collect();
                host::tell(vec![Ev::Users { users }, Ev::Seats { channel: k.clone(), seats: s }]);
                if let Some(w) = self.done(What::Names, Some(&k)) { let mut v: Vec<String> = seats.iter().map(|(u, m)| format!("{m}{}", self.nick_of(u))).collect(); v.sort_by_key(|s| s.to_lowercase()); self.reply(w.ask, Answer::Text { title: format!("{} people in {second}", v.len()), text: v.join("\n") }) }
            }
            301 => { let t = l.last().to_string(); if !add(self, What::Whois, format!("Away: {t}")) { let k = self.fold(&second); if let Some(p) = self.people.get_mut(&k) { p.away = Some(t) } self.tell_person(&second) } }
            // Who someone is.
            311 | 314 => { add(self, if n == 311 { What::Whois } else { What::Whowas }, format!("Name: {}\nAddress: {}@{}", looks::read(l.last()).0, l.arg(2), l.arg(3))); }
            312 => { let t = format!("Server: {} ({})", l.arg(2), l.last()); if !add(self, What::Whois, t.clone()) { add(self, What::Whowas, t); } }
            313 | 320 | 335 | 378 | 379 | 671 | 276 | 310 | 307 => { let t = looks::read(l.last()).0; add(self, What::Whois, match n { 313 => "Server operator".into(), 671 => "Connected securely (TLS)".into(), 307 => "Signed in with a registered nickname".into(), _ => { let mut c = t.chars(); c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default() } }); }
            317 => { let secs = l.arg(2).parse::<i64>().unwrap_or(0); let on = l.arg(3).parse::<i64>().unwrap_or(0); let ago = |s: i64| match s { 0..=59 => format!("{s} s"), 60..=3599 => format!("{} min", s / 60), 3600..=86_399 => format!("{} h", s / 3600), _ => format!("{} days", s / 86_400) }; let mut t = format!("Quiet for {}", ago(secs)); if on > 0 { t += &format!("\nOnline for {}", ago(host::now() / 1000 - on)) } add(self, What::Whois, t); }
            319 => { add(self, What::Whois, format!("In: {}", l.last())); }
            330 => { add(self, What::Whois, format!("Account: {}", l.arg(2))); }
            318 | 369 => if let Some(w) = self.done(if n == 318 { What::Whois } else { What::Whowas }, None) { let text = w.lines.join("\n"); if text.is_empty() { if let Some(a) = w.ask { host::answer(a, Err(format!("There's no {second} here"))) } } else { self.reply(w.ask, Answer::Text { title: second, text }) } },
            352 => {
                let (nick, away) = (l.arg(5).to_string(), l.arg(6).starts_with('G'));
                let id = self.who(&nick);
                let f = self.fold(&nick);
                if id != "me" { if let Some(p) = self.people.get_mut(&f) { p.host = format!("{}@{}", l.arg(2), l.arg(3)); if away && p.away.is_none() { p.away = Some(String::new()) } } }
                add(self, What::Who, format!("{nick}  {}@{}  {}", l.arg(2), l.arg(3), l.last().split_once(' ').map_or("", |x| x.1)));
            }
            315 => if let Some(w) = self.done(What::Who, None) { let text = if w.lines.is_empty() { "Nobody".into() } else { w.lines.join("\n") }; self.reply(w.ask, Answer::Text { title: format!("Who {second}"), text }) },
            321 => {}
            322 => { let t = looks::read(l.last()).0; if let Some(w) = self.waiting(What::List, None) { if w.items.len() < 20_000 { w.items.push((l.arg(2).parse().unwrap_or(0), second, t)) } } }
            323 => if let Some(w) = self.done(What::List, None) {
                // Only the busy ones were asked for, and there are none.
                if w.items.is_empty() && w.key == "busy" { self.wait(w.ask, What::List, ""); self.send("LIST".into()) } else { self.show_list(w) }
            },
            324 => { let k = self.fold(&second); let t = l.from(2).join(" "); if let Some(w) = self.done(What::Modes, Some(&k)) { self.reply(w.ask, Answer::Text { title: format!("Modes of {second}"), text: explain(&t) }) } }
            341 => { host::tell(vec![Ev::Toast { text: format!("Invited {second} to {}", l.arg(2)) }]) }
            346 | 348 | 367 | 728 => { let who = l.arg(if n == 728 { 4 } else { 3 }).split('!').next().unwrap_or_default().to_string(); let mask = l.arg(if n == 728 { 3 } else { 2 }).to_string(); if let Some(w) = self.waiting(What::Bans, None) { w.items.push((0, mask, who)) } }
            347 | 349 | 368 | 729 => if let Some(w) = self.done(What::Bans, None) {
                let items: Vec<Choice> = w.items.iter().map(|(_, m, by)| Choice { label: if by.is_empty() { m.clone() } else { format!("{m}  ·  by {by}") }, menu: "unban".into(), values: [("mask".to_string(), m.clone()), ("channel".to_string(), w.key.clone())].into() }).collect();
                self.reply(w.ask, if items.is_empty() { Answer::Toast { text: "Nobody is banned here".into() } } else { Answer::Pick { title: "Bans. Choose one to lift it".into(), items } })
            },
            351 => { let t = rest(); if !add(self, What::Version, t.clone()) { self.status("", &t, time) } else if let Some(w) = self.done(What::Version, None) { self.reply(w.ask, Answer::Text { title: "The server's version".into(), text: t }) } }
            730 | 731 => for t in l.last().split(',') {
                let nick = t.split('!').next().unwrap_or(t).to_string();
                self.who(&nick);
                let f = self.fold(&nick);
                let news = self.people.get_mut(&f).is_some_and(|p| std::mem::replace(&mut p.on, n == 730) != (n == 730));
                self.tell_person(&nick);
                if news && n == 730 && self.friends.contains(&f) { host::tell(vec![Ev::Toast { text: format!("{nick} is online") }]) }
            },
            732..=734 => {}
            // Signing in.
            900 => { let t = l.last().to_string(); self.status("", &t, time) }
            903 | 907 => { self.sasl = None; if self.phase == Phase::Registering { self.now("CAP END") } }
            901 | 908 => {}
            902 | 904 | 905 | 906 => if self.sasl.is_some() { self.refuse("The server didn't accept the account name and password") },
            464 => self.refuse("The server didn't accept its password"),
            465 | 466 => { let t = l.last().to_string(); self.refuse(&format!("You're banned from this server: {t}")) }
            // Nicknames.
            431 | 432 | 433 | 436 | 437 => {
                if self.phase == Phase::On { let t = if n == 433 { format!("{second} is taken") } else { l.last().to_string() }; return host::tell(vec![Ev::Toast { text: t }]) }
                self.nick_tries += 1;
                if self.nick_tries > 5 { return self.refuse("No nickname was accepted") }
                let base: String = if n == 432 { self.nick.chars().filter(|c| c.is_ascii_alphanumeric()).skip_while(char::is_ascii_digit).take(9).collect() } else { self.nick.clone() };
                self.nick = if base.is_empty() { "guest".into() } else if n == 432 && base != self.nick { base } else { format!("{base}_") };
                self.now(&format!("NICK {}", self.nick))
            }
            // Someone or something isn't there, or we may not.
            401 | 402 | 403 | 404 | 405 | 406 | 407 | 411..=415 | 421 | 441..=443 | 461 | 471..=478 | 481..=489 | 491 | 501 | 502 | 520 | 531 | 263 | 437..=440 | 470 | 480 | 716 | 717 => {
                let why = looks::read(l.last()).0;
                let k = self.fold(&second);
                let text = match n {
                    401 | 406 => format!("There's no {second} here"),
                    403 => format!("There's no channel {second}"),
                    404 => format!("You can't talk in {second}: {why}"),
                    421 => format!("The server doesn't know {second}"),
                    442 => format!("You aren't in {second}"),
                    471 => format!("{second} is full"), 473 => format!("{second} is by invitation only"), 474 => format!("You're banned from {second}"), 475 => format!("{second} needs a password, or that one is wrong"), 477 => format!("{second} only lets in people with a registered account"),
                    482 => format!("You need to be an operator in {second}"),
                    470 => format!("{second} sends people on to {}", l.arg(2)),
                    _ => if second.is_empty() || second == why { why.clone() } else { format!("{second}: {why}") },
                };
                if matches!(n, 401 | 404 | 477 | 531 | 716 | 415) { let place = if self.is_channel(&second) { k.clone() } else { format!("dm-{}", self.who(&second)) }; if self.fail_sent(Some(&place), &text) { return } }
                // Whoever asked gets the answer.
                let at = self.waits.iter().position(|w| match w.what { What::Whois | What::Whowas | What::Ctcp => n == 401 || n == 402 || n == 406, What::Join => w.key == k && matches!(n, 403 | 405 | 437 | 470..=480 | 489 | 520), What::Names | What::Modes | What::Topic => w.key == k, What::Bans => n == 482, _ => n == 421 || n == 263 });
                if n == 470 { let to = self.fold(l.arg(2)); if let Some(w) = self.waiting(What::Join, Some(&k)) { w.key = to } return self.status("", &text, time) }
                // 318 still follows a failed whois, and mustn't answer the next one.
                match at { Some(i) => { let w = self.waits.remove(i); if let Some(a) = w.ask { host::answer(a, Err(text)) } } None => { host::tell(vec![Ev::Toast { text: text.clone() }]); self.status("", &text, time) } }
                if matches!(n, 403 | 471..=477 | 489) { if let Some(c) = self.chans.get(&k) { if !c.on && c.log.is_empty() { self.chans.remove(&k); } } }
            }
            _ => { let t = rest(); self.status("", &t, time) }
        }
    }

    /// A message of ours that didn't get through.
    fn fail_sent(&mut self, place: Option<&str>, why: &str) -> bool {
        let Some(i) = self.echoes.iter().position(|e| place.is_none_or(|p| e.to == p)) else { return false };
        let e = self.echoes.remove(i);
        if let Some(a) = e.ask { host::answer(a, Err(why.into())) } else { host::tell(vec![Ev::Toast { text: why.into() }]) }
        true
    }
}

/// `+nt` in words, for the letters nearly every network shares.
fn explain(m: &str) -> String {
    let mut args = m.split(' ').skip(1);
    let mut v = vec![m.to_string(), String::new()];
    for c in m.split(' ').next().unwrap_or_default().chars() {
        v.push(match c {
            'n' => "n: only people inside can write".into(), 't' => "t: only operators change the topic".into(), 'm' => "m: only voiced people can write".into(), 'i' => "i: by invitation only".into(), 's' => "s: secret".into(), 'p' => "p: private".into(),
            'k' => { args.next(); "k: needs a password".into() } 'l' => format!("l: at most {} people", args.next().unwrap_or("?")), 'r' => "r: only registered accounts".into(), 'c' | 'C' => format!("{c}: no colours or client requests"), 'z' | 'S' => format!("{c}: a rule for secure connections"),
            _ => continue,
        })
    }
    v.join("\n")
}
