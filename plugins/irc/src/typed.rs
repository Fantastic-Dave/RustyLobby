//! What the person does: messages, `/` commands and menus.

use crate::{looks, wire, *};

type Out = Option<Result<Answer, String>>;
fn ok() -> Out { Some(Ok(Answer::Done)) }
fn say(t: impl Into<String>) -> Out { Some(Ok(Answer::Toast { text: t.into() })) }
fn err(t: impl Into<String>) -> Out { Some(Err(t.into())) }

impl Irc {
    pub(crate) fn asked(&mut self, id: u64, r: Req) -> Out {
        // What works without a connection.
        match &r {
            Req::History { channel, before, .. } if self.phase != Phase::On => return Some(Ok(self.page_from(channel, before.as_deref(), 50))),
            Req::Menu { id, .. } if id == "reconnect" => { self.again(); return ok() }
            Req::Send { text, .. } if text.trim().eq_ignore_ascii_case("/reconnect") => { self.again(); return ok() }
            Req::Search { channel, text } => return Some(Ok(self.search(channel, text))),
            Req::Read { .. } | Req::Typing { .. } if self.phase != Phase::On => return ok(),
            _ if self.phase != Phase::On => return err("Not connected"),
            _ => {}
        }
        match r {
            Req::Send { channel, text, reply_to, nonce } => self.say(id, &channel, &text, reply_to, nonce),
            Req::History { channel, before, .. } => self.history(id, &channel, before),
            Req::Typing { channel } => { if self.has("message-tags") && channel != STATUS { let t = self.wire_name(&channel); self.now(&format!("@+typing=active TAGMSG {t}")) } ok() }
            Req::Read { channel, id } => {
                let time = self.chans.get(&channel).and_then(|c| c.log.iter().rev().find(|k| k.msg.id == id)).map(|k| k.msg.time);
                if let (true, Some(t)) = (self.has("draft/read-marker") && channel != STATUS, time) { let n = self.wire_name(&channel); self.send(format!("MARKREAD {n} timestamp={}", wire::stamp(t))) }
                ok()
            }
            Req::Delete { channel, id } => {
                let Some(m) = self.msgid(&channel, &id) else { return err("This message can't be deleted here") };
                let n = self.wire_name(&channel);
                self.send(format!("REDACT {n} {m}"));
                ok()
            }
            Req::React { channel, id, emoji, on } => {
                let Some(m) = self.msgid(&channel, &id) else { return err("This message can't be reacted to here") };
                let n = self.wire_name(&channel);
                self.send(format!("@+draft/{}={};+draft/reply={} TAGMSG {n}", if on { "react" } else { "unreact" }, wire::escape(&emoji), wire::escape(&m)));
                ok()
            }
            Req::VoiceJoin { .. } | Req::VoiceUpdate { .. } | Req::VoiceLeave | Req::Full { .. } => err("IRC can't do that"),
            Req::Edit { .. } => err("IRC messages can't be edited"),
            Req::Dm { user } => { let n = self.nick_of(&user); if n.is_empty() { return err("That person isn't here any more") } Some(Ok(Answer::Open { channel: self.dm(&n) })) }
            Req::CloseChannel { channel } => {
                if channel == STATUS { return err("The server's own page stays open") }
                match self.chans.get(&channel) {
                    Some(c) if c.on && !c.dm => { let n = c.name.clone(); let q = self.setting("quit"); self.send(format!("PART {n} :{q}")) }
                    Some(c) => { let (dm, n) = (c.dm, self.wire_name(&channel)); if dm && !self.friends.contains(&self.fold(&n)) { self.watch(&n, false) } self.chans.remove(&channel); host::tell(vec![Ev::ChannelGone { id: channel }]); self.save_channels() }
                    None => {}
                }
                ok()
            }
            Req::Join { name } => self.join_one(Some(id), &name),
            Req::LeaveServer { .. } => err("Sign out of this account in Settings to leave the network"),
            Req::Topic { channel, topic } => { let n = self.wire_name(&channel); self.send(format!("TOPIC {n} :{topic}")); ok() }
            Req::Kick { channel, user, reason, .. } => { let (c, u) = (self.wire_name(&channel), self.nick_of(&user)); self.send(format!("KICK {c} {u} :{reason}")); ok() }
            Req::Ban { channel, user, reason, .. } => { let u = self.nick_of(&user); self.kickban(&channel, &u, &reason, true) }
            Req::Block { user, on } => { let n = self.nick_of(&user); self.ignore(&n, on); ok() }
            Req::Friend { user, name, on } => {
                let n = if name.is_empty() { self.nick_of(&user) } else { name.trim().to_string() };
                if n.is_empty() || n.contains(' ') { return err("That isn't a nickname") }
                let k = self.fold(&n);
                if on { self.friends.insert(k); } else { self.friends.remove(&k); }
                host::put("friends", &self.friends.iter().cloned().collect::<Vec<_>>().join(" "));
                self.who(&n); self.watch(&n, on); self.tell_person(&n);
                ok()
            }
            Req::Profile { user } => { let n = self.nick_of(&user); self.whois(Some(id), &n) }
            Req::Status { presence, text } => {
                let t = if !text.is_empty() { text } else { match presence { Presence::Online => String::new(), Presence::Idle => "Away".into(), Presence::Busy => "Busy".into(), Presence::Offline => "Not here".into() } };
                self.set_away(&t);
                ok()
            }
            Req::Nick { name } => self.rename(&name),
            Req::Menu { id: menu, target, values } => self.menu(id, &menu, target, values),
            Req::Search { .. } => ok(),
        }
    }

    fn again(&mut self) {
        if self.phase != Phase::Off { self.stay_off = true; let q = self.setting("quit"); self.now(&format!("QUIT :{q}")); host::close(1); self.lost("Reconnecting") }
        host::timer(3, 0);
        self.connect()
    }

    fn msgid(&self, chan: &str, id: &str) -> Option<String> { self.chans.get(chan)?.log.iter().rev().find(|k| k.msg.id == id).map(|k| k.msgid.clone()).filter(|m| !m.is_empty()) }

    fn search(&self, chan: &str, text: &str) -> Answer {
        let t = text.to_lowercase();
        let messages: Vec<Message> = self.chans.get(chan).map(|c| c.log.iter().rev().filter(|k| k.msg.text.to_lowercase().contains(&t)).take(50).map(|k| k.msg.clone()).collect()).unwrap_or_default();
        Answer::Page { messages, users: vec![], end: true }
    }

    fn history(&mut self, id: u64, chan: &str, before: Option<String>) -> Out {
        let Some(c) = self.chans.get(chan) else { return Some(Ok(Answer::Page { messages: vec![], users: vec![], end: true })) };
        let have = c.log.iter().filter(|k| before.as_deref().is_none_or(|b| k.msg.id.as_str() < b)).count();
        if have >= 20 || c.all || c.id == STATUS || !self.history_cap() { return Some(Ok(self.page_from(chan, before.as_deref(), 50))) }
        let oldest = c.log.front().map(|k| k.msg.time);
        let n = self.wire_name(chan);
        let had = self.waits.iter().any(|w| w.what == What::History && w.key == chan);
        self.wait(Some(id), What::History, chan);
        if let Some(w) = self.waits.last_mut() { w.lines.extend(before) }
        if !had { self.send(match oldest { Some(t) => format!("CHATHISTORY BEFORE {n} timestamp={} 50", wire::stamp(t)), None => format!("CHATHISTORY LATEST {n} * 50") }) }
        None
    }

    // -------------------------------------------------------- talking

    fn say(&mut self, id: u64, chan: &str, text: &str, reply: Option<String>, nonce: String) -> Out {
        if let Some(cmd) = text.strip_prefix('/').filter(|c| !c.starts_with('/')) {
            if !cmd.to_ascii_lowercase().starts_with("me ") { return self.command(Some(id), chan, &format!("/{cmd}")) }
        }
        // `//` is how a message starts with a slash.
        let text = if text.starts_with("//") { &text[1..] } else { text };
        if chan == STATUS { return err("This is the server's own page. Type a command here, such as /join #channel") }
        let to = self.wire_name(chan);
        let Some(c) = self.chans.get(chan) else { return err("That channel is closed") };
        if !c.on { return err(format!("You aren't in {} right now", c.name)) }
        let (act, body) = match text.get(..4).filter(|s| s.eq_ignore_ascii_case("/me ")) { Some(_) => (true, &text[4..]), None => (false, text) };
        let answered = reply.as_deref().and_then(|r| c.log.iter().find(|k| k.msg.id == r)).cloned();
        let marks = !self.setting("typed_marks").is_empty();
        // What the server puts in front counts towards the length too.
        let max = self.support.get("LINELEN").and_then(|n| n.parse::<usize>().ok()).unwrap_or(512).saturating_sub(self.mask.len().max(self.nick.len() + 75) + to.len() + 16 + if act { 9 } else { 0 });
        let mut parts = vec![];
        for (i, line) in body.lines().filter(|l| !l.trim().is_empty()).enumerate() {
            let mut line = if marks { looks::write(line) } else { line.to_string() };
            if let (0, Some(k)) = (i, &answered) {
                // Apps that don't know replies still see who is meant.
                let who = self.nick_of(&k.msg.author);
                if k.msg.author != "me" && !who.is_empty() && !act && !self.fold(&line).starts_with(&self.fold(&who)) && !chan.starts_with("dm-") { line = format!("{who}: {line}") }
            }
            parts.extend(wire::split(&line, max));
        }
        if parts.is_empty() { return ok() }
        if parts.len() > 30 { return err(format!("That's {} lines, and servers would throw you out for it. Use a paste site.", parts.len())) }
        let tag = answered.map(|k| k.msgid).filter(|m| !m.is_empty() && self.has("message-tags")).map(|m| format!("+draft/reply={}", wire::escape(&m)));
        let echo = self.has("echo-message");
        let mut first = None;
        for (i, p) in parts.iter().enumerate() {
            let body = if act { format!("\x01ACTION {p}\x01") } else { p.clone() };
            let mut tags: Vec<String> = tag.iter().filter(|_| i == 0).cloned().collect();
            let mut label = String::new();
            if echo && self.has("labeled-response") { label = self.fresh_id(0).trim_start_matches('0').to_string(); tags.push(format!("label={label}")) }
            let head = if tags.is_empty() { String::new() } else { format!("@{} ", tags.join(";")) };
            self.send(format!("{head}PRIVMSG {to} :{body}"));
            let (ask, nonce) = if i == 0 { (Some(id), nonce.clone()) } else { (None, String::new()) };
            if echo { let at = host::now(); self.echoes.push(Echo { ask, nonce, to: chan.into(), at, label }); continue }
            let (mut plain, mut spans) = looks::read(p);
            if act { for s in &mut spans { s.italic = true } plain = format!("/me {plain}"); }
            let m = Message { author: "me".into(), text: plain, spans, time: host::now(), reply_to: reply.clone().filter(|_| i == 0), ..Default::default() };
            if let Some(mut m) = self.keep(chan, m, String::new()) { m.nonce = Some(nonce).filter(|n| !n.is_empty()); if i == 0 { first = Some(m) } else { host::tell(vec![Ev::Message { message: Box::new(m) }]) } }
        }
        if echo { return None }
        first.map(|m| Ok(Answer::Sent { message: Box::new(m) }))
    }

    // -------------------------------------------------------- commands

    fn whois(&mut self, ask: Option<u64>, nick: &str) -> Out {
        if nick.is_empty() { return err("Who?") }
        let k = self.fold(nick);
        self.wait(ask, What::Whois, &k);
        // Twice asks their own server, which knows how long they've been quiet.
        self.send(format!("WHOIS {nick} {nick}"));
        None
    }
    fn join_one(&mut self, ask: Option<u64>, what: &str) -> Out {
        let (n, key) = what.trim().split_once(char::is_whitespace).unwrap_or((what.trim(), ""));
        // Pasted addresses such as irc://irc.libera.chat/#rust
        let n = n.rsplit('/').next().unwrap_or(n);
        if n.is_empty() || n.contains(',') { return err("Type the channel's name, such as #rust") }
        let n = if self.is_channel(n) { n.to_string() } else { format!("#{n}") };
        let k = self.fold(&n);
        if self.chans.get(&k).is_some_and(|c| c.on) { return Some(Ok(Answer::Open { channel: k })) }
        let id = k.clone();
        self.chans.entry(k.clone()).or_insert_with(|| Chan { id, name: n.clone(), ..Default::default() }).key = key.trim().into();
        self.wait(ask, What::Join, &k);
        self.send(format!("JOIN {n} {}", key.trim()).trim_end().to_string());
        None
    }
    fn rename(&mut self, n: &str) -> Out {
        let n = n.trim();
        if n.is_empty() || n.contains(' ') { return err("A nickname is one word") }
        self.acc.insert("nick".into(), n.into());
        host::save_account(&self.acc);
        self.send(format!("NICK {n}"));
        ok()
    }
    fn set_away(&mut self, t: &str) {
        self.away = Some(t.to_string()).filter(|t| !t.is_empty());
        self.send(if t.is_empty() { "AWAY".into() } else { format!("AWAY :{t}") });
        host::tell(vec![Ev::Users { users: vec![self.me()] }])
    }
    fn ignore(&mut self, n: &str, on: bool) {
        let k = self.fold(n);
        if on { self.ignored.insert(k); } else { self.ignored.remove(&k); }
        host::put("ignored", &self.ignored.iter().cloned().collect::<Vec<_>>().join(" "));
        self.who(n); self.tell_person(n)
    }
    /// The widest ban that still only hits one person: their address, whatever they call themselves.
    fn ban_mask(&self, who: &str) -> String {
        if who.contains(['!', '@', '*', '$', ':']) { return who.into() }
        match self.people.get(&self.fold(who)).map(|p| p.host.as_str()).and_then(|h| h.split_once('@')) { Some((_, h)) if !h.is_empty() => format!("*!*@{h}"), _ => format!("{who}!*@*") }
    }
    fn kickban(&mut self, chan: &str, who: &str, why: &str, kick: bool) -> Out {
        if who.is_empty() { return err("Who?") }
        let (c, m) = (self.wire_name(chan), self.ban_mask(who));
        self.send(format!("MODE {c} +b {m}"));
        if kick && !who.contains(['!', '@', '*']) { self.send(format!("KICK {c} {who} :{why}")) }
        ok()
    }
    fn give(&mut self, chan: &str, mode: char, on: bool, who: &[&str]) -> Out {
        let c = self.wire_name(chan);
        if who.is_empty() { return err("Who?") }
        let n = self.support.get("MODES").and_then(|n| n.parse::<usize>().ok()).unwrap_or(3).clamp(1, 12);
        for w in who.chunks(n) { self.send(format!("MODE {c} {}{} {}", if on { '+' } else { '-' }, mode.to_string().repeat(w.len()), w.join(" "))) }
        ok()
    }

    /// `/` commands. `chan` is where it was typed.
    pub(crate) fn command(&mut self, ask: Option<u64>, chan: &str, line: &str) -> Out {
        let line = line.trim().trim_start_matches('/');
        let (cmd, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        let (first, more) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(a, b)| (a, b.trim()));
        let words: Vec<&str> = rest.split_whitespace().collect();
        let here = self.chans.get(chan).filter(|c| !c.dm && c.id != STATUS).map(|c| c.name.clone());
        let in_channel = |h: &Option<String>| h.clone().ok_or_else(|| "This only works in a channel".to_string());
        macro_rules! here { () => { match in_channel(&here) { Ok(h) => h, Err(e) => return err(e) } } }
        match cmd.to_ascii_lowercase().as_str() {
            "join" | "j" => if rest.is_empty() { err("Which channel? Such as /join #rust") } else { self.join_one(ask, rest) },
            "part" | "leave" | "close" => {
                let (c, why) = if self.is_channel(first) { (first.to_string(), more) } else if let Some(h) = here { (h, rest) } else if chan.starts_with("dm-") { return self.asked(0, Req::CloseChannel { channel: chan.into() }) } else { return err("This only works in a channel") };
                let why = if why.is_empty() { self.setting("quit") } else { why.into() };
                self.send(format!("PART {c} :{why}"));
                ok()
            }
            "cycle" | "hop" | "rejoin" => { let h = here!(); let k = self.chans.get(chan).map(|c| c.key.clone()).unwrap_or_default(); self.send(format!("PART {h}")); self.send(format!("JOIN {h} {k}").trim_end().to_string()); ok() }
            "msg" | "m" | "query" | "q" => {
                if first.is_empty() { return err("To whom? Such as /msg dave hello") }
                let to = if self.is_channel(first) { self.fold(first) } else { self.dm(first) };
                if more.is_empty() { return Some(Ok(Answer::Open { channel: to })) }
                if !self.chans.contains_key(&to) { self.send(format!("PRIVMSG {first} :{more}")); return ok() }
                // Passwords told to services don't belong on screen or in anyone's history.
                if ["identify", "register", "login", "auth", "set password", "ghost", "recover"].iter().any(|w| more.to_ascii_lowercase().starts_with(w)) { self.send(format!("PRIVMSG {first} :{more}")); return say(format!("Sent to {first}. It isn't shown, because it may hold a password")) }
                match self.say(0, &to, more, None, String::new()) { Some(Ok(Answer::Sent { message })) => host::tell(vec![Ev::Message { message }]), Some(Err(e)) => return err(e), _ => if let Some(e) = self.echoes.iter_mut().rev().find(|e| e.ask == Some(0)) { e.ask = None } }
                if cmd.starts_with(['q', 'Q']) { Some(Ok(Answer::Open { channel: to })) } else { ok() }
            }
            "notice" => { if more.is_empty() { return err("Such as /notice dave hello") } self.send(format!("NOTICE {first} :{more}")); say(format!("Notice sent to {first}")) }
            "me" | "say" => { let t = if cmd.eq_ignore_ascii_case("me") { format!("/me {rest}") } else { rest.into() }; self.say(ask.unwrap_or(0), chan, &t, None, String::new()) }
            "nick" => self.rename(rest),
            "topic" | "t" => { let h = here!(); let k = self.fold(&h); if rest.is_empty() { self.wait(ask, What::Topic, &k); self.send(format!("TOPIC {h}")); None } else { self.send(format!("TOPIC {h} :{}", if rest == "-" { "" } else { rest })); ok() } }
            "kick" | "k" => { let h = here!(); if first.is_empty() { return err("Who?") } self.send(format!("KICK {h} {first} :{more}")); ok() }
            "ban" => { if here.is_none() || first.is_empty() { return if here.is_none() { err("This only works in a channel") } else { self.command(ask, chan, "/bans") } } self.kickban(chan, first, more, false) }
            "kickban" | "kb" => { here!(); self.kickban(chan, first, more, true) }
            "unban" => { let h = here!(); if first.is_empty() { return self.command(ask, chan, "/bans") } let m = self.ban_mask(first); self.send(format!("MODE {h} -b {m}")); ok() }
            "bans" => { let h = here!(); let k = self.fold(&h); self.wait(ask, What::Bans, &k); self.send(format!("MODE {h} +b")); None }
            "op" => { here!(); self.give(chan, 'o', true, &words) }
            "deop" => { here!(); self.give(chan, 'o', false, &words) }
            "halfop" => { here!(); self.give(chan, 'h', true, &words) }
            "dehalfop" => { here!(); self.give(chan, 'h', false, &words) }
            "voice" | "v" => { here!(); self.give(chan, 'v', true, &words) }
            "devoice" => { here!(); self.give(chan, 'v', false, &words) }
            "mode" => {
                let (to, m) = if first.is_empty() || first.starts_with(['+', '-']) { (here.unwrap_or_else(|| self.nick.clone()), rest) } else { (first.to_string(), more) };
                if m.is_empty() { let k = self.fold(&to); self.wait(ask, What::Modes, &k); self.send(format!("MODE {to}")); return None }
                self.send(format!("MODE {to} {m}"));
                ok()
            }
            "whois" | "w" => self.whois(ask, if first.is_empty() { chan.strip_prefix("dm-").map(|u| self.nick_of(u)).unwrap_or_default() } else { first.into() }.as_str()),
            "whowas" => { if first.is_empty() { return err("Who?") } let k = self.fold(first); self.wait(ask, What::Whowas, &k); self.send(format!("WHOWAS {first}")); None }
            "who" => { let m = if first.is_empty() { here!() } else { first.into() }; self.wait(ask, What::Who, ""); self.send(format!("WHO {m}")); None }
            "names" => { let h = here!(); let k = self.fold(&h); self.wait(ask, What::Names, &k); self.send(format!("NAMES {h}")); None }
            "list" => self.list(ask, rest),
            "invite" => { let c = if more.is_empty() { here!() } else { more.into() }; if first.is_empty() { return err("Who?") } self.send(format!("INVITE {first} {c}")); ok() }
            "away" => { self.set_away(if rest.is_empty() { "Away" } else { rest }); say("You're marked as away") }
            "back" => { self.set_away(""); say("Welcome back") }
            "ctcp" | "ping" => {
                let (who, what) = if cmd.eq_ignore_ascii_case("ping") { (first, format!("PING {}", host::now())) } else { (first, more.to_ascii_uppercase()) };
                if who.is_empty() || what.is_empty() { return err("Such as /ctcp dave VERSION") }
                let what = if what == "PING" { format!("PING {}", host::now()) } else { what };
                let k = self.fold(who);
                self.wait(ask, What::Ctcp, &k);
                self.send(format!("PRIVMSG {who} :\x01{what}\x01"));
                None
            }
            "version" if !first.is_empty() => self.command(ask, chan, &format!("/ctcp {first} VERSION")),
            "version" => { self.wait(ask, What::Version, ""); self.send("VERSION".into()); None }
            "ignore" => { if first.is_empty() { return say(if self.ignored.is_empty() { "You ignore nobody".into() } else { format!("Ignored: {}", self.ignored.iter().cloned().collect::<Vec<_>>().join(", ")) }) } self.ignore(first, true); say(format!("{first} is ignored")) }
            "unignore" => { self.ignore(first, false); say(format!("{first} isn't ignored any more")) }
            "notify" | "monitor" => { if first.is_empty() { return err("Whom?") } self.asked(0, Req::Friend { user: String::new(), name: first.into(), on: true }) }
            "ns" | "nickserv" | "cs" | "chanserv" | "ms" | "memoserv" | "hs" | "hostserv" => { let s = match &cmd.to_ascii_lowercase()[..1] { "n" => "NickServ", "c" => "ChanServ", "h" => "HostServ", _ => "MemoServ" }; self.command(ask, chan, &format!("/query {s} {rest}")) }
            "motd" => { self.wait(ask, What::Motd, ""); self.send("MOTD".into()); None }
            "lusers" => { self.wait(ask, What::Lusers, ""); self.send("LUSERS".into()); None }
            "oper" => { if more.is_empty() { return err("Such as /oper name password") } self.send(format!("OPER {first} {more}")); ok() }
            "quit" | "disconnect" => { let q = if rest.is_empty() { self.setting("quit") } else { rest.into() }; self.now(&format!("QUIT :{q}")); self.stay_off = true; self.heard = "Disconnected. Type /reconnect to come back".into(); host::close(1); self.lost(""); ok() }
            "reconnect" | "connect" => { self.again(); ok() }
            "raw" | "quote" => { if rest.is_empty() { return err("Such as /raw VERSION") } self.send(rest.into()); ok() }
            "help" | "commands" => Some(Ok(Answer::Text { title: "Commands".into(), text: HELP.into() })),
            "" => err("Type a command after the slash, or /help"),
            other => err(format!("There's no /{other}. Type /help for the list, or /raw to send it to the server")),
        }
    }

    fn list(&mut self, ask: Option<u64>, word: &str) -> Out {
        let word = word.trim();
        // Servers that can filter spare us thousands of lines.
        let e = self.support.get("ELIST").cloned().unwrap_or_default().to_uppercase();
        let q = if !word.is_empty() && (word.contains('*') || word.starts_with(['>', '<', '#'])) { word.to_string() } else if !word.is_empty() && e.contains('M') { format!("*{word}*") } else if word.is_empty() && e.contains('U') { ">4".into() } else { String::new() };
        self.wait(ask, What::List, if q == ">4" { "busy" } else { "" });
        self.send(format!("LIST {q}").trim_end().to_string());
        None
    }

    fn menu(&mut self, ask: u64, id: &str, t: Target, v: Values) -> Out {
        let get = |k: &str| v.get(k).map(|s| s.trim().to_string()).unwrap_or_default();
        let who = if t.user.is_empty() { get("name") } else { self.nick_of(&t.user) };
        let a = Some(ask);
        match id {
            "join" => self.join_one(a, &format!("{} {}", get("name"), get("key"))),
            "list" => self.list(a, &get("word")),
            "nick" => self.rename(&get("name")),
            "message" => if who.is_empty() || who.contains(' ') { err("A nickname is one word") } else { Some(Ok(Answer::Open { channel: self.dm(&who) })) },
            "motd" => self.command(a, STATUS, "/motd"),
            "raw" => self.command(a, STATUS, &format!("/raw {}", get("line"))),
            "modes" => self.command(a, &t.channel, "/mode"),
            "setmode" => { let m = get("modes"); if m.is_empty() { return ok() } self.command(a, &t.channel, &format!("/mode {}{m}", if m.starts_with(['+', '-']) { "" } else { "+" })) }
            "bans" => self.command(a, &t.channel, "/bans"),
            "unban" => { let c = self.wire_name(&get("channel")); let m = get("mask"); self.send(format!("MODE {c} -b {m}")); say(format!("Lifting the ban on {m}")) }
            "invite" => self.command(a, &t.channel, &format!("/invite {who}")),
            "op" | "deop" | "voice" | "devoice" => self.command(a, &t.channel, &format!("/{id} {who}")),
            "ctcp_version" => self.command(a, &t.channel, &format!("/ctcp {who} VERSION")),
            _ => err("Unknown menu entry"),
        }
    }
}

const HELP: &str = "/join #channel [password]\n/part [reason]\n/cycle: leave and join again\n/msg nick text\n/query nick\n/me waves\n/notice nick text\n/nick name\n/away [reason], /back\n\n/whois nick, /whowas nick\n/names, /who mask\n/list [word]: find channels\n/invite nick\n/notify nick: say when they come online\n/ignore nick, /unignore nick\n/ctcp nick VERSION, /ping nick\n\n/topic [text], or - to clear it\n/kick nick [reason]\n/ban nick, /unban nick, /bans\n/kickban nick [reason]\n/op, /deop, /halfop, /dehalfop, /voice, /devoice\n/mode [target] [modes]\n\n/ns, /cs, /ms: NickServ, ChanServ, MemoServ\n/motd, /lusers, /version\n/oper name password\n/quit [reason], /reconnect\n/raw LINE: anything else\n\nStart a message with // to send one that begins with a slash.";
