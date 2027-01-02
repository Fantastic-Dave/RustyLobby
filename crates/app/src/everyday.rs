//! Getting around and being left alone: the quick switcher, keyboard shortcuts, unfinished messages and
//! what may interrupt.

use crate::{app::{key, App, Context, MenuFn}, platform, render::{initials, sync}, FindItem, FormField};
use rl_core::{find, notice::{place, Level, FOREVER}, plugin::api::Can, vault::Drafts, Channel, ChannelKind, Id, Message, Relation};
use slint::{Model, ModelRc, VecModel};
use std::{rc::Rc, time::Duration};

/// Key with Ctrl, Alt and Shift, what it does, and how the list words it.
#[rustfmt::skip]
const KEYS: &[(&str, &str, &str, &str)] = &[
    ("ctrl k", "find", "Ctrl + K", "Go to a server, channel or person"),
    ("ctrl f", "search", "Ctrl + F", "Search this channel"),
    ("alt up", "channel -1", "Alt + Up or Down", "Channel above or below"),
    ("alt down", "channel 1", "", ""),
    ("alt shift up", "unread -1", "Alt + Shift + Up or Down", "The same, but only channels with something new"),
    ("alt shift down", "unread 1", "", ""),
    ("ctrl alt up", "server -1", "Ctrl + Alt + Up or Down", "Server above or below"),
    ("ctrl alt down", "server 1", "", ""),
    ("alt left", "past -1", "Alt + Left or Right", "Back to where you were, and forward again"),
    ("alt right", "past 1", "", ""),
    ("ctrl e", "emoji", "Ctrl + E", "Emoji"),
    ("ctrl shift u", "attach", "Ctrl + Shift + U", "Attach a file"),
    ("ctrl shift m", "mute", "Ctrl + Shift + M", "Mute or unmute your microphone in a call"),
    ("ctrl shift d", "deafen", "Ctrl + Shift + D", "Deafen or undeafen in a call"),
    ("ctrl ,", "settings", "Ctrl + comma", "Settings"),
    ("ctrl =", "scale +", "Ctrl + plus or minus", "Text size"),
    ("ctrl +", "scale +", "", ""),
    ("ctrl -", "scale -", "", ""),
    ("ctrl /", "keys", "Ctrl + /", "This list"),
];
/// Handled where you type, so only listed here.
const MORE: [(&str, &str); 5] = [("Up", "Edit your last message, when you haven't typed anything"), ("Ctrl + V", "Paste, also a picture or files you copied"), ("Enter", "Send"), ("Shift + Enter", "New line"), ("Esc", "Close what's open, or go back")];

/// What a key press does, if anything.
pub fn shortcut(text: &str, ctrl: bool, alt: bool, shift: bool) -> Option<&'static str> {
    if !ctrl && !alt { return None }
    let is = |k: slint::platform::Key| text == slint::SharedString::from(k).as_str();
    use slint::platform::Key;
    let named = [(Key::UpArrow, "up"), (Key::DownArrow, "down"), (Key::LeftArrow, "left"), (Key::RightArrow, "right")].into_iter().find(|(k, _)| is(*k)).map(|(_, n)| n.to_string());
    // AltGr arrives as Ctrl and Alt together, and types characters such as @.
    if named.is_none() && ctrl && alt { return None }
    let letter = text.chars().all(char::is_alphabetic);
    let k = named.clone().unwrap_or_else(|| text.to_lowercase());
    // Where / and + need Shift, it says nothing about what was meant.
    let shift = shift && (named.is_some() || letter);
    let want = [(ctrl, "ctrl "), (alt, "alt "), (shift, "shift ")].iter().filter(|(on, _)| *on).map(|(_, n)| *n).collect::<String>() + &k;
    KEYS.iter().find(|r| r.0 == want).map(|r| r.1)
}

/// Where the switcher can go.
pub enum Spot { Server(u32, Id), Channel(u32, Id), Person(u32, Id) }

pub const CLOCK: fn(u16) -> String = |m| format!("{:02}:{:02}", m / 60, m % 60);

/// Ways to mute, in minutes.
const MUTES: [(&str, i64); 5] = [("Mute for 1 hour", 60), ("Mute for 8 hours", 480), ("Mute for a day", 1440), ("Mute for a week", 10_080), ("Mute until I turn it back on", 0)];

fn until(t: i64) -> String {
    if t == FOREVER { return "Muted".into() }
    let at = chrono::DateTime::from_timestamp_millis(t).unwrap_or_default().with_timezone(&chrono::Local);
    at.format(if at.date_naive() == chrono::Local::now().date_naive() { "Muted until %H:%M" } else { "Muted until %-d %B, %H:%M" }).to_string()
}

impl App {
    // ------------------------------------------------------------ unfinished messages

    fn spot(&self) -> Option<String> { let (a, c) = self.channel.as_ref()?; Some(place(&self.acc(*a)?.cfg, c)) }

    /// Notes what's in the box now, and what it answers.
    pub fn keep_draft(&mut self) {
        // The text of a message being changed isn't a new one.
        if matches!(self.context, Some(Context::Edit(_))) { return }
        let Some(k) = self.spot() else { return };
        let text = self.ui.get_draft().to_string();
        let reply = if let Some(Context::Reply(i)) = &self.context { Some(i.clone()) } else { None };
        if text.trim().is_empty() && reply.is_none() { self.drafts.remove(&k); } else { self.drafts.insert(k, (text, reply)); }
        if std::mem::replace(&mut self.drafts_soon, true) { return }
        // Long enough that a conversation isn't one write after another.
        slint::Timer::single_shot(Duration::from_secs(120), || crate::app::with(App::save_drafts));
    }

    pub fn restore_draft(&mut self) {
        let (text, reply) = self.spot().and_then(|k| self.drafts.get(&k).cloned()).unwrap_or_default();
        self.context = reply.map(Context::Reply);
        self.ui.set_draft(text.into());
        self.ui.set_chips(Default::default());
    }

    pub fn has_draft(&self, place: &str) -> bool { self.drafts.get(place).is_some_and(|d| !d.0.trim().is_empty()) }

    /// Into the encrypted file, and only if something changed since the last time.
    pub fn save_drafts(&mut self) {
        self.drafts_soon = false;
        if !self.vault.keeps() { return }
        // Commands can hold passwords, as with IRC's NickServ. Those last until the app closes.
        let keep = |t: &str| !t.trim().is_empty() && !t.trim_start().starts_with('/') && t.len() < 20_000;
        let d: Drafts = if self.store.data.keep_drafts { self.drafts.iter().filter(|(_, d)| keep(&d.0)).map(|(k, d)| (k.clone(), d.0.clone())).collect() } else { Drafts::new() };
        self.vault.set_drafts(d);
        let list: Vec<_> = self.accs.iter().map(|a| a.cfg.clone()).collect();
        if let Err(e) = self.vault.save(&list) { log::error!("unfinished messages: {e:?}") }
    }

    /// The vault was just opened.
    pub fn load_drafts(&mut self) {
        self.drafts = if self.store.data.keep_drafts { self.vault.drafts().iter().map(|(k, t)| (k.clone(), (t.clone(), None))).collect() } else { Default::default() };
    }

    /// Nothing about an account stays once it's signed out here, unless another one uses the same server.
    pub fn forget_places(&mut self, id: u32) {
        let Some(a) = self.acc(id).map(|a| a.cfg.clone()) else { return };
        if self.accs.iter().any(|x| x.id != id && x.cfg.net == a.net && x.cfg.origin == a.origin) { return }
        let p = place(&a, "");
        self.drafts.retain(|k, _| !k.starts_with(&p));
        self.store.data.notices.rules.retain(|k, _| !k.starts_with(&p));
        self.store.data.volumes.retain(|k, _| !k.starts_with(&p));
        self.vault.set_drafts(self.vault.drafts().iter().filter(|(k, _)| !k.starts_with(&p)).map(|(k, v)| (k.clone(), v.clone())).collect());
    }

    pub fn start_edit(&mut self, acc: u32, m: &Message) {
        let t = self.decode(acc, &m.content);
        self.context = Some(Context::Edit(m.id.clone()));
        self.ui.set_draft(t.into());
        self.render_chat();
        self.ui.invoke_focus_composer()
    }

    pub fn edit_last(&mut self) {
        let Some((acc, ch)) = self.channel.clone().filter(|_| self.list.is_none() && self.context.is_none()) else { return };
        if !self.can(acc, Can::Edit) { return }
        let Some(a) = self.acc(acc) else { return };
        let last = a.state.messages.get(&ch).and_then(|l| l.values().rev().take(50).find(|m| m.author == a.state.me && m.author_name.is_none() && m.system.is_none() && !m.content.is_empty())).cloned();
        if let Some(m) = last { self.start_edit(acc, &m) }
    }

    // ------------------------------------------------------------ getting around

    /// Remembers the way here, for going back.
    pub fn trail(&mut self, acc: u32, id: &str) {
        let here = (acc, id.to_string());
        if self.past.get(self.at) == Some(&here) { return }
        self.past.truncate(self.at + 1);
        self.past.push(here);
        if self.past.len() > 60 { self.past.remove(0); }
        self.at = self.past.len() - 1;
    }

    fn go_past(&mut self, by: isize) {
        // From a page or an empty screen, back means where you just were.
        let away = self.channel.as_ref() != self.past.get(self.at) || self.ui.get_page() != "chat";
        let mut i = self.at as isize + if away && by < 0 { 0 } else { by };
        while let Some((a, c)) = usize::try_from(i).ok().and_then(|i| self.past.get(i)).cloned() {
            if self.acc(a).is_some_and(|x| x.state.channels.contains_key(&c)) {
                self.at = i as usize;
                if self.acc(a).is_some_and(|x| x.state.channels[&c].server.is_none()) { self.server = None }
                return self.open_and_type(a, &c);
            }
            i += by;
        }
    }

    /// With a keyboard you go on typing.
    fn open_and_type(&mut self, acc: u32, id: &str) {
        self.open_channel(acc, id);
        self.type_again()
    }
    pub fn type_again(&self) {
        // After the page's own change of focus.
        if self.ui.get_desktop() { slint::Timer::single_shot(Duration::from_millis(40), || crate::app::with(|a| if a.ui.get_page() == "chat" && a.channel.is_some() { a.ui.invoke_focus_composer() })) }
    }

    fn step_channel(&mut self, by: isize, unread: bool) {
        // Opening a voice channel asks first, which is no use when passing by.
        let list: Vec<(String, bool, bool)> = self.models.channels.iter().filter(|c| !matches!(c.kind, 1 | 5 | 6 | 10 | 30)).map(|c| (c.id.to_string(), c.selected, c.unread || c.mentions > 0)).collect();
        let n = list.len() as isize;
        let at = list.iter().position(|c| c.1).map(|i| i as isize).unwrap_or(if by > 0 { -1 } else { n });
        let hit = (1..=n).map(|k| (at + by * k).rem_euclid(n)).map(|i| &list[i as usize]).find(|c| !c.1 && (!unread || c.2));
        if let Some((a, c)) = hit.and_then(|c| c.0.split_once('|')) { let (a, c) = (a.parse().unwrap_or(0), c.to_string()); return self.open_and_type(a, &c) }
        if !unread { return }
        // Nothing here, so the first one anywhere else.
        let all = self.accs.iter().find_map(|a| a.state.channels.values().filter(|c| c.kind != ChannelKind::Category && self.channel.as_ref() != Some(&(a.id, c.id.clone())) && (self.is_new(a.id, c) || a.state.mentions(&c.id) > 0)).min_by_key(|c| (c.server.clone(), c.position)).map(|c| (a.id, c.id.clone(), c.server.is_none())));
        match all { Some((a, c, private)) => { if private { self.server = None } self.open_and_type(a, &c) } None => self.toast("You've read everything") }
    }

    fn step_server(&mut self, by: isize) {
        let list: Vec<String> = std::iter::once(String::new()).chain(self.models.servers.iter().map(|s| s.key.to_string())).collect();
        let at = self.server.as_ref().and_then(|(a, s)| list.iter().position(|k| *k == key(*a, s))).unwrap_or(0) as isize;
        let k = list[(at + by).rem_euclid(list.len() as isize) as usize].clone();
        self.ui.set_page("chat".into());
        if k.is_empty() { self.act("home", "", "") } else { self.act("server", &k, "") }
        self.type_again()
    }

    pub fn hot(&mut self, what: &str) {
        let ui = &self.ui;
        if ui.get_find_open() && what != "find" { ui.set_find_open(false) }
        // What's open asks for an answer first.
        if self.accs.is_empty() || ui.get_page() == "lock" || ui.get_menu_open() || ui.get_form_open() || ui.get_reader_open() || ui.get_compare_open() || ui.get_picker_open() { return }
        let (verb, n) = what.split_once(' ').unwrap_or((what, ""));
        let by: isize = n.parse().unwrap_or(0);
        let chat = ui.get_page() == "chat" && self.channel.is_some();
        match verb {
            "find" => if ui.get_find_open() { ui.set_find_open(false) } else { self.open_find() },
            "channel" => self.step_channel(by, false),
            "unread" => self.step_channel(by, true),
            "server" => self.step_server(by),
            "past" => self.go_past(by),
            "search" | "emoji" | "attach" => if chat { self.act(verb, "", "") },
            "settings" => { self.ui.set_page("settings".into()); self.ui.set_chat_open(true) }
            "scale" => self.act("set", "scale", n),
            "keys" => self.show_keys(),
            _ => self.act(verb, "", ""),
        }
    }

    pub fn show_keys(&mut self) {
        let lines: Vec<slint::SharedString> = KEYS.iter().filter(|k| !k.3.is_empty()).map(|k| (k.2, k.3)).chain(MORE).map(|(k, w)| format!("{k}:  {w}").into()).collect();
        self.reading = lines.join("\n");
        self.ui.set_reader_title("Keyboard shortcuts".into());
        self.ui.set_reader_lines(ModelRc::new(VecModel::from(lines)));
        self.ui.set_reader_open(true);
    }

    // ------------------------------------------------------------ the switcher

    pub fn open_find(&mut self) {
        if self.accs.is_empty() { return self.toast("Sign in first") }
        self.fill_find("");
        self.ui.set_find_open(true);
    }

    pub fn fill_find(&mut self, q: &str) {
        let q = q.trim();
        // The marks people know from messages narrow it down.
        let (only, q) = match q.chars().next() { Some(c @ ('@' | '#')) => (Some(c), &q[1..]), _ => (None, q) };
        let many = self.accs.len() > 1;
        let mut hits: Vec<(i32, String, Spot, FindItem, Option<String>)> = vec![];
        for a in &self.accs {
            let net = if many { self.label(a) } else { String::new() };
            let st = &a.state;
            let also = |s: &str| [s, &net].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · ");
            // Without anything typed it's the places with news and the latest ones.
            let recent = |c: &Id| self.past.iter().rev().position(|p| p.0 == a.id && p.1 == *c).map_or(0, |i| (20 - i as i32).max(1));
            if only.is_none() && !q.is_empty() {
                for s in st.servers.values() {
                    let Some(n) = find::score(&s.name, &net, q) else { continue };
                    hits.push((n + 4, s.name.clone(), Spot::Server(a.id, s.id.clone()), FindItem { kind: 50, name: s.name.as_str().into(), note: also("Server").into(), initials: initials(&s.name).into(), ..Default::default() }, s.icon.clone()));
                }
            }
            for c in st.channels.values() {
                let private = c.kind.is_private();
                if matches!(c.kind, ChannelKind::Category | ChannelKind::Link) || only.is_some_and(|o| (o == '@') != private) { continue }
                let (new, pings) = (self.is_new(a.id, c), st.mentions(&c.id));
                let was = recent(&c.id);
                let here = self.channel.as_ref() == Some(&(a.id, c.id.clone()));
                if q.is_empty() && only.is_none() && (here || !new && pings == 0 && was == 0) { continue }
                let server = c.server.as_ref().and_then(|s| st.servers.get(s)).map(|s| s.name.as_str()).unwrap_or_default();
                let name = st.channel_name(c);
                let Some(n) = find::score(&name, &format!("{server} {net}"), q) else { continue };
                let more = was / 2 + if pings > 0 { 12 } else if new { 6 } else { 0 } + if q.is_empty() && pings > 0 { 40 } else { 0 };
                let face = if c.kind == ChannelKind::Dm { c.recipients.iter().find(|r| **r != st.me).and_then(|r| st.avatar(None, r)) } else { c.icon.clone() };
                let row = self.row(a, c);
                hits.push((n + more, name.clone(), Spot::Channel(a.id, c.id.clone()), FindItem { kind: row.kind, name: name.as_str().into(), note: also(server).into(), unread: new, mentions: pings as i32, initials: initials(&name).into(), ..Default::default() }, face));
            }
            if only != Some('#') && (only.is_some() || !q.is_empty()) {
                let open: std::collections::HashSet<&Id> = st.channels.values().filter(|c| c.kind == ChannelKind::Dm).flat_map(|c| &c.recipients).collect();
                for u in st.users.values().filter(|u| u.relation == Relation::Friend && u.id != st.me && !open.contains(&u.id)) {
                    let Some(n) = find::score(u.name(), &format!("{} {net}", u.username), q) else { continue };
                    hits.push((n, u.name().into(), Spot::Person(a.id, u.id.clone()), FindItem { kind: 20, name: u.name().into(), note: also("Friend").into(), initials: initials(u.name()).into(), ..Default::default() }, u.avatar.clone()));
                }
            }
        }
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        hits.truncate(40);
        let mut rows = vec![];
        self.found.clear();
        for (_, _, spot, mut r, face) in hits {
            if let Some(p) = face.and_then(|u| self.pics.get(&u, 96)) { r.avatar = p; r.has_avatar = true }
            rows.push(r);
            self.found.push(spot);
        }
        let m = self.ui.get_found();
        match m.as_any().downcast_ref::<Rc<VecModel<FindItem>>>() { Some(m) => sync(m, rows), None => self.ui.set_found(ModelRc::new(VecModel::from(rows))) }
        self.ui.set_find_at(0);
    }

    pub fn find_go(&mut self, i: usize) {
        if i >= self.found.len() { return }
        let spot = self.found.swap_remove(i);
        self.found.clear();
        self.ui.set_find_open(false);
        match spot {
            Spot::Server(a, s) => { self.ui.set_page("chat".into()); self.act("server", &key(a, &s), ""); self.type_again() }
            Spot::Person(a, u) => { self.server = None; self.act("dm", &key(a, &u), ""); self.type_again() }
            Spot::Channel(a, c) => {
                let Some(k) = self.acc(a).and_then(|x| x.state.channels.get(&c)).map(|c| (c.server.clone(), c.kind)) else { return };
                self.server = k.0.map(|s| (a, s));
                if matches!(k.1, ChannelKind::Voice | ChannelKind::Stage) { self.render_side(); return self.act("channel", &key(a, &c), "") }
                self.open_and_type(a, &c)
            }
        }
    }

    // ------------------------------------------------------------ what may interrupt

    /// Unread, and not muted.
    pub fn is_new(&self, acc: u32, c: &Channel) -> bool { self.acc(acc).is_some_and(|a| a.state.unread(c)) && !self.hushed(acc, &c.id) }

    pub fn hushed(&self, acc: u32, id: &Id) -> bool {
        self.acc(acc).is_some_and(|a| self.store.data.notices.muted(&a.cfg, &a.state, id, rl_core::now_ms()))
    }

    fn rule(&mut self, k: &str, f: impl FnOnce(&mut rl_core::notice::Rule)) {
        let n = &mut self.store.data.notices;
        n.change(k.into(), f);
        n.tidy(rl_core::now_ms());
        // Android's background service reads them as soon as the window is gone.
        self.flush();
        self.notices_ui();
        self.render()
    }

    /// For a server, or a channel in `inside` or on its own.
    pub fn notice_menu(&mut self, acc: u32, id: Id) {
        let Some(a) = self.acc(acc) else { return };
        let k = place(&a.cfg, &id);
        let c = a.state.channels.get(&id);
        let name = c.map(|c| a.state.channel_name(c)).or_else(|| a.state.servers.get(&id).map(|s| s.name.clone())).unwrap_or_default();
        let private = c.is_some_and(|c| c.kind.is_private());
        let pair = c.is_some_and(|c| c.kind == ChannelKind::Dm);
        let now = self.store.data.notices.rules.get(&k).cloned().unwrap_or_default();
        let muted = now.until > rl_core::now_ms();
        let mut v: Vec<(&str, bool, MenuFn)> = vec![];
        let set = |l: Option<Level>| { let k = k.clone(); Box::new(move |x: &mut App| x.rule(&k, |r| r.level = l)) as MenuFn };
        let mut chosen = vec![];
        // The usual choice isn't written down, so it follows when that changes.
        let usual = if private { Level::All } else { Level::Mentions };
        if c.is_some() && !private { chosen.push(now.level.is_none()); v.push(("Same as the server", false, set(None))) }
        for (l, label) in [(Level::All, "All messages"), (Level::Mentions, "Only mentions and my words"), (Level::Nothing, "Nothing")] {
            if pair && l == Level::Mentions { continue }
            let plain = (c.is_none() || private) && l == usual;
            chosen.push(now.level == Some(l) || plain && now.level.is_none());
            v.push((label, false, set(if plain { None } else { Some(l) })));
        }
        if muted { let k = k.clone(); chosen.push(false); v.push(("Unmute", false, Box::new(move |x| x.rule(&k, |r| r.until = 0)))) }
        else {
            for (label, min) in MUTES {
                let k = k.clone();
                chosen.push(false);
                v.push((label, false, Box::new(move |x| { x.rule(&k, |r| r.until = if min == 0 { FOREVER } else { rl_core::now_ms() + min * 60_000 }); x.toast("Muted. Mentions are still counted.") })));
            }
        }
        self.open_menu(&if muted { format!("{name}  ·  {}", until(now.until)) } else { name }, v);
        self.mark_menu(&chosen)
    }

    fn mark_menu(&self, chosen: &[bool]) {
        let m = self.ui.get_menu_items();
        for (i, on) in chosen.iter().enumerate() { if let Some(mut r) = m.row_data(i) { r.chosen = *on; m.set_row_data(i, r) } }
    }

    pub fn open_notices(&mut self) { self.notices_ui(); self.ui.set_page("notices".into()) }

    pub fn notices_ui(&mut self) {
        let s = &self.store.data;
        let n = &s.notices;
        let on = |b: bool| if b { "1".to_string() } else { String::new() };
        let f = |id: &str, label: &str, value: String, kind: i32, note: &str| FormField { id: id.into(), label: label.into(), value: value.into(), kind, note: note.into(), ..Default::default() };
        let mut v = vec![f("notify", "Notifications", on(s.notifications), 1, "For direct messages and mentions. Each server and channel can have its own choice in its menu.")];
        if s.notifications {
            v.push(f("everyone", "When everyone is mentioned", on(n.everyone), 1, "Such as @everyone and @here."));
            v.push(f("hide", "Hide what messages say", on(n.hide), 1, "Notifications still say who it's from."));
            v.push(FormField { hint: "Your nickname, a game".into(), ..f("words", "Words to tell me about", n.words.join(", "), 0, "Separate them with commas. They're looked for on this device.") });
            v.push(f("quiet", "Quiet hours", on(n.quiet), 1, "Nothing makes a sound or pops up, calls included."));
            if n.quiet { v.push(f("from", "From", CLOCK(n.from), 2, "")); v.push(f("to", "Until", CLOCK(n.to), 2, "")) }
        }
        let m = self.ui.get_notice_fields();
        // Kept in place, so the box being typed in isn't replaced.
        if m.row_count() == v.len() { for (i, r) in v.into_iter().enumerate() { if m.row_data(i).as_ref() != Some(&r) && r.id != "words" { m.set_row_data(i, r) } } } else { self.ui.set_notice_fields(ModelRc::new(VecModel::from(v))); self.ui.invoke_focus_keys() }

        // Places that can't be named right now, as their network isn't connected, still count.
        let now = rl_core::now_ms();
        let mut rows = vec![];
        for (k, r) in &n.rules {
            let named = self.accs.iter().find_map(|a| {
                let id = k.strip_prefix(&place(&a.cfg, ""))?;
                let c = a.state.channels.get(id);
                let s = c.and_then(|c| c.server.as_deref()).or(Some(id)).and_then(|s| a.state.servers.get(s)).map(|s| s.name.clone());
                Some((c.map(|c| a.state.channel_name(c)).or(s.clone())?, if c.is_some() { s } else { None }, self.label(a)))
            });
            let (name, server, net) = named.unwrap_or_else(|| ("Not loaded yet".into(), None, k.split('|').next().unwrap_or_default().into()));
            let what = [(r.until > now).then(|| until(r.until)), r.level.map(|l| match l { Level::All => "All messages", Level::Mentions => "Only mentions", Level::Nothing => "Nothing" }.to_string()), server, Some(net)];
            rows.push(FormField { id: k.as_str().into(), label: name.into(), note: what.into_iter().flatten().collect::<Vec<_>>().join(" · ").into(), ..Default::default() });
        }
        self.ui.set_notice_places(ModelRc::new(VecModel::from(rows)));
    }

    pub fn notice_set(&mut self, id: &str, v: &str) {
        let on = !v.is_empty();
        let n = &mut self.store.data.notices;
        match id {
            "notify" => self.store.data.notifications = on,
            "everyone" => n.everyone = on,
            "hide" => n.hide = on,
            "quiet" => n.quiet = on,
            "words" => n.words = v.split(',').map(|w| w.trim().to_string()).filter(|w| !w.is_empty()).take(50).collect(),
            _ => return,
        }
        self.save();
        self.notices_ui();
        self.settings_ui()
    }

    pub fn notice_time(&mut self, id: &str) {
        let from = id == "from";
        let names: Vec<String> = (0..48).map(|i| CLOCK(i * 30)).collect();
        let now = if from { self.store.data.notices.from } else { self.store.data.notices.to };
        let v = names.iter().enumerate().map(|(i, l)| { let f: MenuFn = Box::new(move |x| { let n = &mut x.store.data.notices; *(if from { &mut n.from } else { &mut n.to }) = i as u16 * 30; x.save(); x.notices_ui() }); (l.as_str(), false, f) }).collect();
        self.open_menu(if from { "Quiet from" } else { "Quiet until" }, v);
        self.mark_menu(&(0..48).map(|i| i * 30 == now).collect::<Vec<_>>())
    }

    pub fn notice_reset(&mut self, k: &str) { self.rule(k, |r| *r = Default::default()) }

    /// For news that isn't a message.
    pub fn tell(&self, title: &str, text: &str) {
        let s = &self.store.data;
        if s.notifications && !s.notices.quiet_at(minute()) { platform::notify(title, if s.notices.hide { "" } else { text }, "") }
    }
}

/// Of the day, on this device's clock.
pub fn minute() -> u32 { use chrono::Timelike; let t = chrono::Local::now(); t.hour() * 60 + t.minute() }

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::Key;

    #[test]
    fn shortcuts() {
        let arrow = |k: Key| slint::SharedString::from(k).to_string();
        assert_eq!(shortcut("k", true, false, false), Some("find"));
        assert_eq!(shortcut("K", true, false, true), None);
        assert_eq!(shortcut("M", true, false, true), Some("mute"));
        assert_eq!(shortcut("m", true, false, false), None);
        // A German keyboard types / with Shift, and @ with AltGr.
        assert_eq!(shortcut("/", true, false, true), Some("keys"));
        assert_eq!(shortcut("k", true, true, false), None);
        assert_eq!(shortcut(&arrow(Key::UpArrow), false, true, false), Some("channel -1"));
        assert_eq!(shortcut(&arrow(Key::DownArrow), false, true, true), Some("unread 1"));
        assert_eq!(shortcut(&arrow(Key::UpArrow), true, true, false), Some("server -1"));
        assert_eq!(shortcut(&arrow(Key::UpArrow), false, false, false), None);
        // Word by word, in the text box.
        assert_eq!(shortcut(&arrow(Key::LeftArrow), true, false, false), None);
        for k in KEYS { assert!(KEYS.iter().filter(|o| o.0 == k.0).count() == 1, "{}", k.0) }
    }
}
