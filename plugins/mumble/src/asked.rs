//! What the person asks for.

use crate::{chan_id, chan_of, html, kind, Call, Mumble, Phase, Put, ME, T_JOIN, T_LOOK};
use rl_plugin_kit::*;

type Reply = Option<Result<Answer, String>>;
fn ok() -> Reply { Some(Ok(Answer::Done)) }
fn err(s: &str) -> Reply { Some(Err(s.into())) }

impl Mumble {
    pub(crate) fn asked(&mut self, id: u64, r: Req) -> Reply {
        match &r {
            Req::History { channel, before, .. } => {
                // Long descriptions come when they're looked at.
                if let Some(c) = chan_of(channel) { if self.phase == Phase::On && self.chans.get(&c).is_some_and(|c| c.more) { self.send(kind::REQUEST_BLOB, Put::new().num(3, c as u64)) } }
                let messages = if before.is_some() { vec![] } else { self.kept.get(channel).cloned().unwrap_or_default() };
                return Some(Ok(Answer::Page { messages, users: vec![], end: true }));
            }
            Req::Read { .. } | Req::Typing { .. } => return ok(),
            // What they last looked like in a call matters again once we're back.
            Req::VoiceLeave | Req::VoiceUpdate { .. } if self.phase != Phase::On => return ok(),
            _ if self.phase != Phase::On => return err("Not connected"),
            _ => {}
        }
        match r {
            Req::Send { channel, text, nonce, .. } => self.write(&channel, &text, nonce),
            Req::Dm { user } => {
                let Some(p) = self.session_of(&user).filter(|s| *s != self.session).and_then(|s| self.people.get(&s)).cloned() else { return err("That person isn't here any more") };
                Some(Ok(Answer::Open { channel: self.dm(p.id, &p.name) }))
            }
            Req::CloseChannel { channel } => { if channel.starts_with("dm-") { self.kept.remove(&channel); host::tell(vec![Ev::ChannelGone { id: channel }]) } ok() }
            Req::VoiceJoin { channel, mute, deaf } => {
                let Some(c) = chan_of(&channel).filter(|c| self.chans.contains_key(c)) else { return err("That channel is gone") };
                if let Some((old, _)) = self.joining.take() { host::answer(old, Err("You chose another channel".into())) }
                let call = Call { channel: c, mute, deaf };
                self.joining = Some((id, call));
                self.sound(Some(c), mute, deaf);
                host::timer(T_JOIN, 10_000);
                // Already there, and the server says nothing about what doesn't change.
                if self.here() == c { self.joining = None; host::timer(T_JOIN, 0); self.joined(id, call) }
                None
            }
            Req::VoiceUpdate { mute, deaf } => {
                let Some(c) = &mut self.call else { return ok() };
                if (c.mute, c.deaf) != (mute, deaf) { (c.mute, c.deaf) = (mute, deaf); self.sound(None, mute, deaf) }
                ok()
            }
            Req::VoiceLeave => {
                if let Some((old, _)) = self.joining.take() { host::timer(T_JOIN, 0); host::answer(old, Err("You left".into())) }
                self.call = None;
                self.drop_udp();
                self.sound(None, true, true);
                self.sync(false);
                ok()
            }
            Req::Topic { channel, topic } => { let Some(c) = chan_of(&channel) else { return err("Only channels have a description") }; self.send(kind::CHANNEL_STATE, Put::new().num(1, c as u64).text(5, &html::write(&topic))); ok() }
            Req::Kick { user, reason, .. } => self.throw_out(&user, &reason, false),
            Req::Ban { user, reason, .. } => self.throw_out(&user, &reason, true),
            Req::Profile { user } => {
                let Some(s) = self.session_of(&user) else { return Some(Ok(Answer::Text { title: String::new(), text: "Not on the server now".into() })) };
                if self.people.get(&s).is_some_and(|p| p.more) {
                    if let Some((old, who)) = self.looking.replace((id, s)) { host::answer(old, Ok(self.profile(who))) }
                    self.send(kind::REQUEST_BLOB, Put::new().num(2, s as u64));
                    host::timer(T_LOOK, 3000);
                    return None;
                }
                Some(Ok(self.profile(s)))
            }
            Req::Menu { id: menu, target, values } => self.menu(&menu, target, values),
            _ => err("Mumble can't do that"),
        }
    }

    /// Tells the server what we hear and say, and where.
    fn sound(&self, channel: Option<u32>, mute: bool, deaf: bool) {
        let mut p = Put::new().num(1, self.session as u64);
        if let Some(c) = channel.filter(|c| *c != self.here()) { p = p.num(5, c as u64) }
        // Mumble has nobody deaf who isn't also mute.
        self.send(kind::USER_STATE, p.flag(9, mute || deaf).flag(10, deaf))
    }

    fn write(&mut self, channel: &str, text: &str, nonce: String) -> Reply {
        let h = html::write(text);
        if self.message_length > 0 && h.chars().count() > self.message_length { return Some(Err(format!("This server takes at most {} characters", self.message_length))) }
        let p = match (chan_of(channel), channel.strip_prefix("dm-")) {
            (Some(c), _) if self.chans.contains_key(&c) => Put::new().num(3, c as u64),
            (_, Some(u)) => { let Some(s) = self.session_of(u) else { return err("They aren't on the server now, and Mumble can't keep messages for later") }; Put::new().num(2, s as u64) }
            _ => return err("That channel is gone"),
        };
        self.send(kind::TEXT_MESSAGE, p.text(5, &h));
        // What it looks like to the others.
        let (text, spans) = html::read(&h);
        let m = Message { id: self.next_id(), channel: channel.into(), author: ME.into(), text, spans, time: host::now(), nonce: Some(nonce), ..Default::default() };
        self.keep(&m);
        Some(Ok(Answer::Sent { message: Box::new(m) }))
    }

    fn throw_out(&mut self, user: &str, reason: &str, ban: bool) -> Reply {
        let Some(s) = self.session_of(user) else { return err("That person isn't here any more") };
        self.send(kind::USER_REMOVE, Put::new().num(1, s as u64).text(3, &html::escape(reason)).flag(4, ban));
        ok()
    }

    pub(crate) fn profile(&self, s: u32) -> Answer {
        let Some(p) = self.people.get(&s) else { return Answer::Text { title: String::new(), text: "Not on the server now".into() } };
        let mut l = vec![];
        if !p.comment.is_empty() { l.push(p.comment.clone()); l.push(String::new()) }
        if let Some(c) = self.chans.get(&p.channel) { l.push(format!("In {}", c.name)) }
        l.push(if p.registered { "Registered on this server" } else { "Not registered" }.into());
        for (on, t) in [(p.mute, "Muted by an admin"), (p.suppress, "Not allowed to talk in this channel"), (p.deaf, "Deafened by an admin"), (p.recording, "Recording")] { if on { l.push(t.into()) } }
        if !p.hash.is_empty() { l.push(format!("Certificate {}", p.hash)) }
        Answer::Text { title: p.name.clone(), text: l.join("\n") }
    }

    fn menu(&mut self, menu: &str, t: Target, v: Values) -> Reply {
        let chan = chan_of(&t.channel);
        let yes = |k: &str| v.get(k).is_some_and(|x| !x.is_empty());
        let get = |k: &str| v.get(k).map(|x| x.trim().to_string()).unwrap_or_default();
        let who = self.session_of(&t.user);
        match menu {
            "welcome" => Some(Ok(Answer::Text { title: "Welcome message".into(), text: if self.welcome.is_empty() { "This server has none.".into() } else { self.welcome.clone() } })),
            "sit" => {
                if self.call.is_some() { return err("Leave the call first") }
                let Some(c) = chan else { return err("Only channels") };
                self.sound(Some(c), true, true);
                Some(Ok(Answer::Open { channel: chan_id(c) }))
            }
            "new" => {
                let (Some(c), name) = (chan, get("name")) else { return err("Only channels") };
                let mut p = Put::new().num(2, c as u64).text(3, &name);
                if !get("about").is_empty() { p = p.text(5, &html::write(&get("about"))) }
                self.send(kind::CHANNEL_STATE, p.flag(8, yes("temporary")));
                ok()
            }
            "rename" => { let Some(c) = chan else { return err("Only channels") }; self.send(kind::CHANNEL_STATE, Put::new().num(1, c as u64).text(3, &get("name"))); ok() }
            "remove" => { let Some(c) = chan.filter(|c| *c != 0) else { return err("The first channel can't be deleted") }; self.send(kind::CHANNEL_REMOVE, Put::new().num(1, c as u64)); ok() }
            "register" => {
                if !yes("sure") { return ok() }
                if self.people.get(&self.session).is_some_and(|p| p.registered) { return err("You're registered already") }
                self.send(kind::USER_STATE, Put::new().num(1, self.session as u64).num(4, 0));
                ok()
            }
            "mute" | "deafen" | "bring" | "send" | "to" => {
                let Some((s, p)) = who.and_then(|s| Some((s, self.people.get(&s)?.clone()))) else { return err("That person isn't here any more") };
                let b = Put::new().num(1, s as u64);
                match menu {
                    // The channel's own rules count as muted too, and lifting those is the same button in Mumble.
                    "mute" => self.send(kind::USER_STATE, if p.suppress { b.flag(8, false) } else { b.flag(6, !p.mute) }),
                    "deafen" => self.send(kind::USER_STATE, b.flag(7, !p.deaf)),
                    "bring" => { let h = self.here(); if h == p.channel { return err("They're here already") } self.send(kind::USER_STATE, b.num(5, h as u64)) }
                    "send" => {
                        let items = self.tree().into_iter().filter(|c| c.0 != p.channel).map(|(c, d)| Choice { label: format!("{}{}", "    ".repeat(d as usize), self.chans[&c].name), menu: "to".into(), values: [("to".to_string(), c.to_string())].into() }).collect();
                        return Some(Ok(Answer::Pick { title: format!("Move {} to", p.name), items }));
                    }
                    _ => { let Ok(c) = get("to").parse::<u64>() else { return err("That channel is gone") }; self.send(kind::USER_STATE, b.num(5, c)) }
                }
                ok()
            }
            _ => err("Mumble can't do that"),
        }
    }
}
