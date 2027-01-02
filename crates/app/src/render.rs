//! State to what's on screen. Lists are patched row by row, so only what changed is redrawn.

use crate::{app::{key, Acc, App, Context}, *};
use rl_core::{StageRole, markup::{self, Kind, Names}, theme, Channel, ChannelKind, MediaKind, Message, Net, Presence, Relation, State};
use rl_voice::Feed;
use slint::{Color, Image, Model, ModelRc, StyledText, VecModel};
use std::{hash::{DefaultHasher, Hash, Hasher}, rc::Rc};

pub fn rgb(c: u32) -> Color {
    Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

pub struct Look<'a> {
    pub state: &'a State,
    pub server: Option<&'a str>,
    pub accent: u32,
}

impl Names for Look<'_> {
    fn user(&self, id: &str) -> Option<String> {
        self.state.users.get(id).map(|_| self.state.display_name(self.server, id))
    }
    fn channel(&self, id: &str) -> Option<String> {
        self.state.channels.get(id).map(|c| c.name.clone())
    }
    fn role(&self, id: &str) -> Option<String> {
        self.state.servers.values().find_map(|s| s.roles.get(id)).map(|r| r.name.trim_start_matches('@').to_string())
    }
    fn emoji(&self, id: &str) -> Option<String> {
        self.state.servers.values().flat_map(|s| &s.emojis).find(|e| e.id == id).map(|e| e.name.clone())
    }
    fn mention_colour(&self) -> String {
        format!("#{:06x}", self.accent)
    }
}

/// Keeps matching rows at both ends and replaces only the middle.
pub fn sync<T: Clone + PartialEq + 'static>(m: &Rc<VecModel<T>>, new: Vec<T>) {
    let old = m.row_count();
    let same = |i: usize, j: usize| m.row_data(i).as_ref() == Some(&new[j]);
    let head = (0..old.min(new.len())).take_while(|i| same(*i, *i)).count();
    let tail = (0..old.min(new.len()) - head).take_while(|k| same(old - 1 - k, new.len() - 1 - k)).count();
    let (mid_old, mid_new) = (old - head - tail, new.len() - head - tail);
    for k in 0..mid_old.min(mid_new) { m.set_row_data(head + k, new[head + k].clone()) }
    for _ in mid_new..mid_old { m.remove(head + mid_new); }
    for k in mid_old..mid_new { m.insert(head + k, new[head + k].clone()) }
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

pub fn initials(name: &str) -> String {
    let mut w = name.split_whitespace().filter_map(|w| w.chars().find(|c| c.is_alphanumeric()));
    let mut s: String = w.next().into_iter().chain(w.next()).collect::<String>().to_uppercase();
    if s.is_empty() { s = name.chars().take(1).collect() }
    s
}

fn presence(p: Presence) -> i32 {
    match p { Presence::Offline => 0, Presence::Online => 1, Presence::Idle => 2, Presence::Focus | Presence::Dnd => 3 }
}

fn md(s: &str) -> StyledText {
    StyledText::from_markdown(s).unwrap_or_else(|_| StyledText::from_plain_text(s))
}

pub fn size(n: u64) -> String {
    match n { 0..=1023 => format!("{n} B"), 1024..=1_048_575 => format!("{} KB", n / 1024), _ => format!("{:.1} MB", n as f64 / 1_048_576.0) }
}

/// Drawn size of a picture that keeps its shape inside `mw` by `mh`.
fn fit(w: u32, h: u32, mw: f32, mh: f32) -> (f32, f32) {
    if w == 0 || h == 0 { return (mw.min(320.0), 200.0f32.min(mh)) }
    let k = (mw / w as f32).min(mh / h as f32).min(1.0);
    ((w as f32 * k).max(40.0), (h as f32 * k).max(24.0))
}

impl App {
    pub fn render(&mut self) {
        self.render_side();
        self.render_chat();
        self.render_people();
        self.render_call();
    }

    /// The network's name, or the account's when that network has several.
    pub fn label(&self, a: &Acc) -> String {
        if self.accs.iter().filter(|x| x.cfg.net == a.cfg.net).count() > 1 { format!("{} {}", a.cfg.net.label(), a.cfg.name) } else { a.cfg.net.label().into() }
    }

    fn pic(&mut self, url: Option<&str>, max: u32) -> (Image, bool) {
        match url.and_then(|u| self.pics.get(u, max)) { Some(p) => (p, true), None => (Image::default(), false) }
    }

    pub fn render_side(&mut self) {
        // Servers from every account share one strip.
        let list: Vec<(u32, Net, bool, rl_core::Id, String, Option<String>, bool, u32)> = self.accs.iter().flat_map(|a| {
            a.state.server_order.iter().filter_map(|id| a.state.servers.get(id)).map(|s| (a.id, a.cfg.net, a.state.online, s.id.clone(), s.name.clone(), s.icon.clone(), self.server_new(a, &s.id), a.state.server_mentions(&s.id))).collect::<Vec<_>>()
        }).collect();
        let servers = list.into_iter().map(|(acc, net, on, id, name, icon, unread, mentions)| {
            let (icon, has) = self.pic(icon.as_deref(), 128);
            ServerItem { key: key(acc, &id).into(), initials: initials(&name).into(), name: name.into(), icon, has_icon: has, net: net.badge().0.into(), net_colour: rgb(net.badge().1), net_name: net.label().into(), unread, mentions: mentions as i32, selected: self.server.as_ref() == Some(&(acc, id)), offline: !on }
        }).collect();
        sync(&self.models.servers, servers);

        let rows = match self.server.clone() {
            Some((acc, id)) => {
                let title = self.acc(acc).and_then(|a| a.state.servers.get(&id)).map(|s| s.name.clone()).unwrap_or_default();
                // The home list is recognised by this exact word.
                self.ui.set_side_title(if title == "Messages" { "Messages (server)".into() } else { title.into() });
                self.server_rows(acc, &id)
            }
            None => { self.ui.set_side_title("Messages".into()); self.home_rows() }
        };
        sync(&self.models.channels, rows);

        let trouble = self.troubled().map(|a| format!("{}: {}", self.label(a), a.note)).unwrap_or_default();
        self.ui.set_trouble(trouble.into());
        let who = self.server.as_ref().map(|s| s.0).or(self.channel.as_ref().map(|c| c.0)).and_then(|i| self.acc(i)).or(self.accs.first());
        if let Some(a) = who {
            // Never green while there's no connection.
            let (me, p, net) = (a.state.me.clone(), if a.note.is_empty() { a.presence } else { Presence::Offline }, self.label(a));
            let name = a.state.users.get(&me).map(|u| u.name().to_string()).unwrap_or_else(|| a.cfg.name.clone());
            let av = a.state.avatar(None, &me);
            let status = if a.note.is_empty() { a.state.users.get(&me).map(|u| u.status_text.clone()).filter(|s| !s.is_empty()).unwrap_or(net) } else { a.note.clone() };
            let (pic, has) = self.pic(av.as_deref(), 128);
            self.ui.set_me_initials(initials(&name).into());
            self.ui.set_me_name(name.into());
            self.ui.set_me_avatar(pic);
            self.ui.set_me_has_avatar(has);
            self.ui.set_me_presence(presence(p));
            self.ui.set_status(status.into());
        }

        let ring = self.accs.iter().find_map(|a| {
            a.state.ringing.iter().find(|(c, _)| a.state.channels.get(*c).is_some_and(|c| c.kind.is_private()) && !self.call.as_ref().is_some_and(|x| x.acc == a.id && x.channel == **c)).map(|(c, from)| (key(a.id, c), if from.is_empty() { a.state.channel_name(&a.state.channels[c]) } else { a.state.display_name(None, from) }))
        });
        let (k, n) = ring.unwrap_or_default();
        self.ui.set_ring_key(k.into());
        self.ui.set_ring_name(n.into());

        let call = self.call.as_ref().map(|c| {
            let name = self.acc(c.acc).and_then(|a| { let ch = a.state.channels.get(&c.channel)?; let s = ch.server.as_ref().and_then(|s| a.state.servers.get(s)).map(|s| format!(" · {}", s.name)); Some(format!("{}{}", a.state.channel_name(ch), s.unwrap_or_default())) }).unwrap_or_default();
            (name, c.packets, if c.direct { format!("{}, direct", c.state) } else { c.state.clone() }, c.muted, c.deaf, c.sharing, c.filming, match c.role { StageRole::Speaker => 0, StageRole::Audience => 1, StageRole::HandUp => 2, StageRole::Invited => 3 })
        });
        self.ui.set_in_call(call.is_some());
        if let Some((n, only, s, m, d, sh, f, r)) = call {
            self.ui.set_voice_only(only);
            self.ui.set_call_name(n.into());
            self.ui.set_call_state(s.into());
            self.ui.set_muted(m);
            self.ui.set_deaf(d);
            self.ui.set_sharing(sh);
            self.ui.set_filming(f);
            self.ui.set_stage_role(r);
        }
    }

    /// Something unread in a channel that isn't muted.
    fn server_new(&self, a: &Acc, id: &str) -> bool {
        a.state.channels.values().any(|c| c.server.as_deref() == Some(id) && c.kind != ChannelKind::Category && self.is_new(a.id, c))
    }

    pub fn row(&self, a: &Acc, c: &Channel) -> ChannelItem {
        let kind = match c.kind { ChannelKind::Text => 0, ChannelKind::Voice => 1, ChannelKind::Announcement => 2, ChannelKind::Forum => 3, ChannelKind::Thread => 4, ChannelKind::Link => 5, ChannelKind::Stage => 6, ChannelKind::Category => 10, _ => 20 };
        ChannelItem { id: key(a.id, &c.id).into(), name: a.state.channel_name(c).into(), kind, unread: self.is_new(a.id, c), quiet: self.hushed(a.id, &c.id), draft: kind != 10 && self.has_draft(&rl_core::notice::place(&a.cfg, &c.id)) && self.channel.as_ref() != Some(&(a.id, c.id.clone())), mentions: a.state.mentions(&c.id) as i32, selected: self.channel.as_ref() == Some(&(a.id, c.id.clone())), presence: -1, depth: c.depth as i32, ..Default::default() }
    }

    fn server_rows(&mut self, acc: u32, id: &str) -> Vec<ChannelItem> {
        let Some(a) = self.acc(acc) else { return vec![] };
        let mut out = vec![];
        let mut faces = vec![];
        for (cat, kids) in a.state.channel_tree(id) {
            let closed = cat.is_some_and(|c| self.closed.contains(&c.id));
            if let Some(c) = cat { out.push(ChannelItem { closed, ..self.row(a, c) }) }
            for c in kids {
                let r = self.row(a, c);
                // A closed category still shows what needs attention.
                if closed && !r.unread && r.mentions == 0 && !r.selected { continue }
                out.push(r);
                for t in a.state.threads(&c.id).into_iter().take(if c.kind == ChannelKind::Forum { 0 } else { 5 }) { out.push(self.row(a, t)) }
                for v in a.state.voice_in(&c.id) {
                    let name = a.state.display_name(Some(id), &v.user);
                    let speaking = self.call.as_ref().is_some_and(|x| x.acc == acc && x.channel == c.id && x.speaking.contains(&v.user));
                    faces.push((out.len(), a.state.avatar(Some(id), &v.user)));
                    out.push(ChannelItem { id: key(acc, &format!("user:{}", v.user)).into(), initials: initials(&name).into(), name: name.into(), kind: 30, presence: -1, speaking, muted: v.mute, deaf: v.deaf, live: v.stream, depth: c.depth as i32, ..Default::default() });
                }
            }
        }
        for (i, url) in faces { let (p, h) = self.pic(url.as_deref(), 128); out[i].avatar = p; out[i].has_avatar = h }
        out
    }

    /// Private conversations of every account, newest first.
    fn home_rows(&mut self) -> Vec<ChannelItem> {
        let many = self.accs.len() > 1;
        let mut all: Vec<(i64, ChannelItem, Option<String>)> = vec![];
        for a in &self.accs {
            for c in a.state.private_channels() {
                let other = (c.kind == ChannelKind::Dm).then(|| c.recipients.iter().find(|r| **r != a.state.me)).flatten();
                let u = other.and_then(|o| a.state.users.get(o));
                let mut note = match (c.kind, u) { (ChannelKind::Group, _) => format!("{} people", c.recipients.len()), (_, Some(u)) => u.status_text.clone(), _ => String::new() };
                if many { let l = self.label(a); note = if note.is_empty() { l } else { format!("{l} · {note}") } }
                let r = self.row(a, c);
                let item = ChannelItem { note: note.into(), initials: initials(&r.name).into(), presence: u.map_or(-1, |u| presence(u.presence)), live: !a.state.voice_in(&c.id).is_empty(), ..r };
                let last = c.last_message.as_deref().unwrap_or(&c.id);
                // Snowflakes and ULIDs both hold their time, which puts two networks in one order.
                let t = a.cfg.net.time_of(last);
                all.push((t, item, u.and_then(|u| u.avatar.clone()).or(c.icon.clone())));
            }
        }
        all.sort_by_key(|x| std::cmp::Reverse(x.0));
        all.into_iter().take(200).map(|(_, mut i, url)| { let (p, h) = self.pic(url.as_deref(), 128); i.avatar = p; i.has_avatar = h; i }).collect()
    }

    pub fn render_chat(&mut self) {
        let Some((acc, ch)) = self.channel.clone() else {
            self.ui.set_chan_title("".into());
            self.ui.set_chan_topic("".into());
            self.ui.set_chan_kind(-1);
            self.ui.set_composer_hint("".into());
            self.ui.set_list_title("".into());
            let waiting: Vec<String> = self.accs.iter().filter(|a| !a.note.is_empty()).map(|a| if a.cfg.name == a.cfg.net.label() { format!("{}: {}", a.cfg.name, a.note) } else { format!("{} on {}: {}", a.cfg.name, a.cfg.net.label(), a.note) }).collect();
            self.ui.set_empty_text(if waiting.is_empty() { "Pick a conversation or a server to start.".into() } else { waiting.join("\n") }.into());
            return sync(&self.models.messages, vec![]);
        };
        let Some(a) = self.acc(acc) else { return };
        let Some(c) = a.state.channels.get(&ch).cloned() else { self.channel = None; return self.render_chat() };
        let name = a.state.channel_name(&c);
        let server = c.server.clone();
        let blocked: std::collections::HashSet<rl_core::Id> = a.state.users.values().filter(|u| u.relation == Relation::Blocked).map(|u| u.id.clone()).collect();
        let hash = !c.kind.is_private();
        let builtin = a.cfg.net.full();
        let kind = if c.kind == ChannelKind::Voice || c.kind.has_voice() && builtin { match c.kind { ChannelKind::Voice => 1, ChannelKind::Stage => 6, _ => 20 } } else { 0 };
        let mut msgs: Vec<(Message, i32)> = match &self.list {
            Some((_, l)) => l.iter().map(|m| (m.clone(), 0)).collect(),
            None => a.state.messages.get(&ch).map(|m| m.range(self.stretch(acc, &ch)).map(|m| m.1).filter(|m| !blocked.contains(&m.author)).map(|m| (m.clone(), 0)).collect()).unwrap_or_default(),
        };
        let past = self.in_past();
        if self.list.is_none() && !past { msgs.extend(self.pending.iter().filter(|p| p.channel.0 == acc && p.channel.1 == ch).map(|p| (p.msg.clone(), if p.failed { 2 } else { 1 }))) }
        let typing = a.state.typing_names(&ch);
        let forum = c.kind == ChannelKind::Forum;
        let threads: Vec<ChannelItem> = if forum { a.state.threads(&ch).into_iter().map(|t| self.row(a, t)).collect() } else { vec![] };

        self.ui.set_chan_title(if hash { format!("# {name}") } else { name.clone() }.into());
        self.ui.set_chan_topic(c.topic.replace('\n', " ").into());
        self.ui.set_chan_kind(kind);
        self.ui.set_chan_pins(builtin);
        self.ui.set_composer_hint(if forum { String::new() } else { format!("Message {}{name}", if hash { "#" } else { "" }) }.into());
        self.ui.set_list_title(self.list.as_ref().map(|l| l.0.clone()).unwrap_or_default().into());
        self.ui.set_loading(self.loading);
        self.ui.set_empty_text(if self.list.is_some() { "Nothing found." } else if forum && threads.is_empty() { "No active posts." } else if forum { "" } else { "No messages yet. Say hello." }.into());
        self.ui.set_typing(match typing.as_slice() { [] => String::new(), [a] => format!("{a} is typing…"), [a, b] => format!("{a} and {b} are typing…"), _ => "Several people are typing…".into() }.into());
        if !typing.is_empty() { slint::Timer::single_shot(std::time::Duration::from_secs(9), || crate::app::with(|a| a.render_chat())) }
        self.ui.set_past(past);
        let context = match &self.context {
            Some(Context::Edit(_)) => "Editing your message".to_string(),
            Some(Context::Reply(id)) => format!("Replying to {}", msgs.iter().find(|m| m.0.id == *id).map(|m| self.author(acc, server.as_deref(), &m.0)).unwrap_or_default()),
            None => String::new(),
        };
        self.ui.set_context(context.into());

        if forum {
            // Posts are threads, shown as rows that open them.
            let items = threads.into_iter().map(|t| MsgItem { id: t.id.clone(), author: t.name.clone(), colour: rgb(self.palette().text), initials: initials(&t.name).into(), head: true, thread: t.id, ..Default::default() }).collect();
            return sync(&self.models.messages, items);
        }

        let wide = self.ui.window().size().to_logical(self.ui.window().scale_factor()).width;
        let room = (if wide >= 1040.0 { wide - 640.0 } else if wide >= 760.0 { wide - 400.0 } else { wide - 80.0 }).clamp(180.0, 480.0);
        let mut prev: Option<(String, i64, String)> = None;
        let mut out = Vec::with_capacity(msgs.len());
        let mut after_fresh = false;
        for (m, state) in msgs {
            let at = chrono::DateTime::from_timestamp_millis(m.time).unwrap_or_default().with_timezone(&chrono::Local);
            let day = at.format("%-d %B %Y").to_string();
            let who = format!("{}{:?}", m.author, m.author_name);
            let new_day = prev.as_ref().is_none_or(|p| p.2 != day);
            let fresh = std::mem::take(&mut after_fresh);
            if self.fresh.as_ref() == Some(&m.id) { after_fresh = true }
            let head = new_day || fresh || !m.replies.is_empty() || m.system.is_some() || self.list.is_some() || prev.as_ref().is_none_or(|p| p.0 != who || m.time - p.1 > 420_000);
            // The next message after a system line always shows its author.
            prev = Some((if m.system.is_some() { String::new() } else { who }, m.time, day.clone()));
            out.push(self.message(acc, server.as_deref(), &m, state, head, if new_day && self.list.is_none() { day } else { String::new() }, fresh, room));
        }
        sync(&self.models.messages, out);
        if self.cache.len() > 1500 { self.cache.clear() }
    }

    fn author(&self, acc: u32, server: Option<&str>, m: &Message) -> String {
        m.author_name.clone().or_else(|| self.acc(acc).map(|a| a.state.display_name(server, &m.author))).unwrap_or_default()
    }

    #[allow(clippy::too_many_arguments)]
    fn message(&mut self, acc: u32, server: Option<&str>, m: &Message, state: i32, head: bool, day: String, fresh: bool, room: f32) -> MsgItem {
        let author = self.author(acc, server, m);
        let pal = self.palette();
        let Some(st) = self.acc(acc).map(|a| &a.state) else { return MsgItem::default() };
        let avatar = m.author_avatar.clone().or_else(|| if m.author_name.is_some() { None } else { st.avatar(server, &m.author) });
        let colour = if m.author_name.is_some() { None } else { st.name_colour(server, &m.author) }.and_then(|c| theme::readable(&c, pal.chat, pal.dark)).unwrap_or(pal.text);
        let me = st.me.clone();
        let reply = m.replies.first().map(|r| {
            let known = st.msg(&m.channel, &r.id);
            let name = known.map(|k| self.author(acc, server, k)).or(Some(r.author.clone()).filter(|a| !a.is_empty())).unwrap_or_else(|| "a message".into());
            let text = known.map_or(&r.text, |k| &k.content);
            (name, markup::preview(text, &Look { state: st, server, accent: 0 }))
        }).unwrap_or_default();
        let open = self.reveal.contains(&m.id);
        let bare = |n: usize, f: bool| open || self.reveal.contains(&format!("{}#{}{n}", m.id, if f { "f" } else { "" }));
        let (target, results) = (self.target.as_ref() == Some(&m.id), self.list.is_some());
        let sent = if state == 1 && !m.attachments.is_empty() { self.pending.iter().find(|p| p.msg.id == m.id).map_or(-1.0, |p| App::progress(&p.files)) } else { -1.0 };
        let load = self.store.data.load_images;

        // Cached rows are reused whole, so unchanged messages cost nothing to repaint.
        let mut h = DefaultHasher::new();
        (m, &author, colour, state, head, &day, fresh, &reply, open, load, (room as u32) / 40).hash(&mut h);
        (target, results, (sent * 200.0) as i32).hash(&mut h);
        for k in self.reveal.iter().filter(|k| k.starts_with(&m.id)) { k.len().hash(&mut h); k.as_bytes().iter().map(|b| *b as u64).sum::<u64>().hash(&mut h) }
        let urls = m.attachments.iter().filter_map(|a| a.preview.as_ref()).chain(m.embeds.iter().filter_map(|e| e.image.as_ref())).chain(m.reactions.iter().filter_map(|r| r.image.as_ref())).chain(avatar.as_ref());
        for u in urls { self.pics.ready(u).hash(&mut h) }
        let big: Vec<String> = markup::only_emoji(&m.content);
        // Emoji pictures arrive later too.
        let base = self.acc(acc).map(|a| a.state.emoji_url.clone()).unwrap_or_default();
        for e in &big { self.pics.ready(&base.replace("{id}", e)).hash(&mut h) }
        let hash = h.finish();
        if let Some((old, item)) = self.cache.get(&m.id) { if *old == hash { return item.clone() } }

        let st = &self.acc(acc).expect("checked above").state;
        let look = Look { state: st, server, accent: if theme::contrast(pal.accent, pal.chat) >= 4.0 { pal.accent } else { pal.link } };
        let text = m.system.as_deref().unwrap_or(&m.content);
        let mut blocks: Vec<BlockItem> = if m.system.is_none() && m.content.contains('\n') && !m.spans.is_empty() && m.spans.iter().all(|s| s.mono && s.colour.is_none()) {
            vec![BlockItem { kind: 2, rich: StyledText::default(), code: m.content.chars().filter(|c| !rl_core::safety::sneaky(*c)).collect::<String>().into() }]
        } else if !m.spans.is_empty() && m.system.is_none() {
            vec![BlockItem { kind: 0, rich: md(&crate::plugins::spans(&m.spans, pal.chat, pal.dark)), code: "".into() }]
        } else if m.system.is_some() && self.acc(acc).is_some_and(|a| !a.cfg.net.full()) {
            vec![BlockItem { kind: 0, rich: StyledText::from_plain_text(text), code: "".into() }]
        } else if big.is_empty() || base.is_empty() {
            markup::blocks(text, &look, &|n| bare(n, false)).into_iter().map(|b| match b.kind {
                Kind::Code => BlockItem { kind: 2, code: b.text.into(), rich: StyledText::default() },
                k => BlockItem { kind: match k { Kind::Quote => 1, Kind::Heading(n) => 2 + n as i32, _ => 0 }, rich: md(&b.text), code: "".into() },
            }).collect()
        } else { vec![] };
        // An image link that's shown as a picture doesn't need its address too.
        if m.embeds.len() == 1 && m.embeds[0].image.is_some() && m.embeds[0].title.is_empty() && m.embeds[0].text.is_empty() && text.starts_with("http") && !text.contains(char::is_whitespace) { blocks.clear() }
        let bot = st.users.get(&m.author).is_some_and(|u| u.bot) || m.author_name.is_some();
        let bodies: Vec<String> = m.embeds.iter().map(|e| markup::blocks(&e.text, &look, &|_| true).into_iter().map(|b| b.text).collect::<Vec<_>>().join("  \n")).collect();
        let ping = m.author != me && (m.mention_all || m.mentions.contains(&me));

        let covered: Vec<bool> = m.attachments.iter().enumerate().map(|(n, f)| f.spoiler && !bare(n, true)).collect();
        let mut media = vec![];
        for e in &big {
            let u = base.replace("{id}", e);
            let (pic, ready) = self.pic(Some(&u), 96);
            media.push(MediaItem { pic, ready, w: 48.0, h: 48.0, ..Default::default() });
        }
        let mut files = vec![];
        for (n, f) in m.attachments.iter().enumerate() {
            if f.kind == MediaKind::Image && covered[n] {
                let (w, h) = fit(f.width, f.height, room, 360.0);
                media.push(MediaItem { w, h, cover: format!("f{n}").into(), label: "Spoiler. Tap to see it.".into(), ..Default::default() });
            } else if f.kind == MediaKind::Image {
                let (w, h) = fit(f.width, f.height, room, 360.0);
                let (pic, ready) = if load { self.pic(f.preview.as_deref(), 960) } else { Default::default() };
                media.push(MediaItem { pic, ready, w, h, url: f.url.as_str().into(), label: if load { "Loading picture…".into() } else { format!("{} ({})", f.name, size(f.size)).into() }, ..Default::default() });
            } else {
                let what = match f.kind { MediaKind::Video => "Video", MediaKind::Audio => "Audio", _ => "File" };
                files.push(FileItem { name: f.name.as_str().into(), note: if f.spoiler { format!("{what}, {}, spoiler", size(f.size)) } else { format!("{what}, {}", size(f.size)) }.into(), url: f.url.as_str().into() });
            }
        }
        let embeds = m.embeds.iter().zip(bodies).map(|(e, body)| {
            let (pic, has) = if load { self.pic(e.image.as_deref(), 800) } else { Default::default() };
            let (w, h) = fit(e.width, e.height, room - 24.0, 260.0);
            let colour = e.colour.as_deref().and_then(|c| theme::readable(c, pal.card, pal.dark)).unwrap_or(pal.accent);
            EmbedItem { picture: e.title.is_empty().then(|| e.image.clone()).flatten().unwrap_or_default().into(), site: e.site.as_str().into(), title: e.title.as_str().into(), url: e.url.clone().unwrap_or_default().into(), has_body: !body.is_empty(), body: md(&body), pic, has_pic: has, w, h, colour: rgb(colour) }
        }).collect();
        let reacts = m.reactions.iter().map(|r| { let (pic, has) = self.pic(r.image.as_deref(), 48); // Some arrive without the mark that asks for colour, such as a plain ❤.
            let text = emojis::get(&r.text).map_or(r.text.as_str(), |e| e.as_str()); ReactItem { key: r.key.as_str().into(), text: text.into(), pic, has_pic: has, count: r.count as i32, me: r.me } }).collect();
        let (av, has) = self.pic(avatar.as_deref().filter(|_| head), 128);
        let at = chrono::DateTime::from_timestamp_millis(m.time).unwrap_or_default().with_timezone(&chrono::Local);
        let time = if self.list.is_some() { at.format("%-d %b %Y %H:%M").to_string() } else { at.format("%H:%M").to_string() };
        let (poll, note, answers) = m.poll.as_ref().map(|p| {
            let total: u32 = p.answers.iter().map(|a| a.votes).sum();
            let note = format!("{total} vote{}{}{}", if total == 1 { "" } else { "s" }, if p.multi { ", pick any" } else { "" }, if p.closed { ", closed" } else { "" });
            (p.question.clone(), note, p.answers.iter().map(|a| AnswerItem { id: a.id as i32, text: a.text.as_str().into(), votes: a.votes as i32, share: a.votes as f32 / total.max(1) as f32, me: a.me }).collect())
        }).unwrap_or_else(|| (String::new(), String::new(), vec![]));
        let item = MsgItem {
            id: m.id.as_str().into(), initials: initials(&author).into(), author: author.into(), author_id: if m.author_name.is_some() { "".into() } else { key(acc, &m.author).into() }, colour: rgb(colour), avatar: av, has_avatar: has,
            time: time.into(), day: day.into(), head, system: m.system.is_some(), fresh, reply_id: m.replies.first().map(|r| r.id.clone()).unwrap_or_default().into(), target, jump: results, sent, reply_name: reply.0.into(), reply_text: reply.1.into(),
            blocks: model(blocks), media: model(media), files: model(files), embeds: model(embeds), reacts: model(reacts),
            poll: poll.into(), poll_note: note.into(), answers: model(answers), thread: m.thread.as_ref().map(|t| key(acc, t)).unwrap_or_default().into(),
            edited: m.edited, pinned: m.pinned, ping, state, bot, open,
        };
        self.cache.insert(m.id.clone(), (hash, item.clone()));
        item
    }

    pub fn render_people(&mut self) {
        let mut rows: Vec<(PersonItem, Option<String>)> = vec![];
        let head = |t: String| (PersonItem { header: t.into(), presence: -1, ..Default::default() }, None);
        if self.ui.get_page() == "friends" {
            let many = self.accs.len() > 1;
            for (title, want) in [("Requests for you", Relation::Incoming), ("Friends", Relation::Friend), ("Sent requests", Relation::Outgoing), ("Blocked", Relation::Blocked)] {
                let mut l: Vec<(PersonItem, Option<String>)> = self.accs.iter().flat_map(|a| a.state.users.values().filter(|u| u.relation == want).map(|u| {
                    let mut note = if u.status_text.is_empty() { u.tag() } else { u.status_text.clone() };
                    if many { note = format!("{} · {note}", self.label(a)) }
                    let (y, n) = match want { Relation::Incoming => ("Accept", "Decline"), Relation::Outgoing => ("", "Cancel"), Relation::Blocked => ("", "Unblock"), _ => ("", "") };
                    (PersonItem { id: key(a.id, &u.id).into(), name: u.name().into(), initials: initials(u.name()).into(), presence: if want == Relation::Friend { presence(u.presence) } else { -1 }, note: note.into(), action: y.into(), action2: n.into(), ..Default::default() }, u.avatar.clone())
                }).collect::<Vec<_>>()).collect();
                if l.is_empty() { continue }
                l.sort_by_key(|(p, _)| (p.presence <= 0, p.name.to_lowercase()));
                rows.push(head(format!("{title}: {}", l.len())));
                rows.extend(l);
            }
        } else if let Some((acc, ch)) = self.channel.clone() {
            let pal = self.palette();
            let Some(a) = self.acc(acc) else { return };
            let st = &a.state;
            let Some(c) = st.channels.get(&ch) else { return };
            let person = |id: &str| {
                let u = st.users.get(id)?;
                let n = st.display_name(c.server.as_deref(), id);
                let col = st.name_colour(c.server.as_deref(), id).and_then(|x| theme::readable(&x, pal.side, pal.dark));
                Some((PersonItem { id: key(acc, id).into(), initials: initials(&n).into(), name: n.into(), coloured: col.is_some(), colour: rgb(col.unwrap_or(0)), presence: presence(u.presence), note: u.status_text.as_str().into(), ..Default::default() }, st.avatar(c.server.as_deref(), id)))
            };
            match c.server.as_ref().and_then(|s| st.servers.get(s)) {
                Some(s) => {
                    let mut groups: Vec<(i64, String, Vec<_>)> = vec![];
                    // Networks where each channel has people of its own.
                    for x in st.seats.get(&ch).into_iter().flat_map(|l| l.values()) {
                        let Some(p) = person(&x.user) else { continue };
                        match groups.iter_mut().find(|g| g.0 == x.rank && g.1 == x.group) { Some(g) => g.2.push(p), None => groups.push((x.rank, x.group.clone(), vec![p])) }
                    }
                    for m in s.members.values() {
                        let Some(p) = person(&m.user) else { continue };
                        let top = m.roles.iter().filter_map(|r| s.roles.get(r)).filter(|r| r.hoist).max_by_key(|r| r.order);
                        let (o, n) = if p.0.presence == 0 { (i64::MIN, "Offline".to_string()) } else { top.map_or((i64::MIN + 1, "Online".into()), |r| (r.order, r.name.clone())) };
                        match groups.iter_mut().find(|g| g.0 == o && g.1 == n) { Some(g) => g.2.push(p), None => groups.push((o, n, vec![p])) }
                    }
                    groups.sort_by_key(|g| std::cmp::Reverse(g.0));
                    for (_, n, mut l) in groups {
                        l.sort_by_key(|(p, _)| p.name.to_lowercase());
                        rows.push(head(format!("{n}: {}", l.len())));
                        rows.extend(l);
                    }
                    // Rows aren't virtual, so very large servers show the first few hundred.
                    if rows.len() > 300 { let more = rows.len() - 300; rows.truncate(300); rows.push(head(format!("and {more} more"))) }
                }
                None => {
                    let mut ids = c.recipients.clone();
                    if !ids.contains(&st.me) { ids.push(st.me.clone()) }
                    rows.extend(ids.iter().filter_map(|i| person(i)));
                }
            }
        }
        let rows = rows.into_iter().map(|(mut p, url)| { let (i, h) = self.pic(url.as_deref(), 128); p.avatar = i; p.has_avatar = h; p }).collect();
        sync(&self.models.people, rows);
    }

    pub fn render_call(&mut self) {
        let mut tiles = vec![];
        let mut big = (String::new(), String::new());
        if let Some(c) = &self.call {
            if let Some(a) = self.acc(c.acc) {
                let server = a.state.channels.get(&c.channel).and_then(|x| x.server.clone());
                let mut seen = std::collections::HashSet::new();
                for v in a.state.voice_in(&c.channel) {
                    if !seen.insert(&v.user) { continue }
                    let name = a.state.display_name(server.as_deref(), &v.user);
                    let mine = v.user == a.state.me;
                    let live = !mine && c.feeds.contains(&(v.user.clone(), Feed::Screen));
                    let hand = v.stage == StageRole::HandUp;
                    let name = if v.stage == StageRole::Invited { format!("{name}, invited") } else { name };
                    let feed = if c.frames.contains_key(&(v.user.clone(), Feed::Screen)) { Feed::Screen } else { Feed::Camera };
                    let pic = c.frames.get(&(v.user.clone(), feed)).cloned();
                    tiles.push((TileItem {
                        id: v.user.as_str().into(), initials: initials(&name).into(), name: if mine { format!("{name} (you)") } else { name }.into(), speaking: c.speaking.contains(&v.user),
                        muted: if mine { c.muted } else { v.mute }, deaf: if mine { c.deaf } else { v.deaf }, live, hand, camera: v.video, has_pic: pic.is_some(), pic: pic.unwrap_or_default(), feed: if feed == Feed::Screen { "screen" } else { "camera" }.into(), watching: c.watching.contains(&v.user), ..Default::default()
                    }, a.state.avatar(server.as_deref(), &v.user)));
                }
                if let Some((u, _)) = &c.big { big = (u.clone(), a.state.display_name(server.as_deref(), u)) }
            }
        }
        let tiles = tiles.into_iter().map(|(mut t, url)| { let (p, h) = self.pic(url.as_deref(), 160); t.avatar = p; t.has_avatar = h; t }).collect();
        sync(&self.models.tiles, tiles);
        self.ui.set_big_id(big.0.into());
        self.ui.set_big_name(big.1.into());
    }

    pub fn settings_ui(&mut self) {
        let s = self.store.data.clone();
        let accounts = self.accs.iter().map(|a| AccountItem { id: a.id.to_string().into(), name: a.cfg.name.as_str().into(), net: a.cfg.net.label().into(), note: if a.cfg.origin.is_empty() { "".into() } else { format!(" on {}", a.cfg.origin).into() } }).collect();
        self.ui.set_accounts(model(accounts));
        self.ui.set_themes(model(theme::THEMES.iter().map(|t| ThemeItem { id: t.id.into(), name: t.name.into(), a: rgb(t.rail), b: rgb(t.chat), c: rgb(t.accent), text: rgb(t.text), selected: t.id == s.theme }).collect()));
        let ui = &self.ui;
        let or = |v: &str| if v.is_empty() { "System default".into() } else { v.into() };
        ui.set_set_seasonal(s.seasonal);
        ui.set_set_effects(s.seasonal_effects);
        ui.set_set_season(s.season_preview.map_or("Follow the calendar", |x| x.name()).into());
        ui.set_season_now(s.season_preview.unwrap_or_else(|| theme::season_for(chrono::Local::now().date_naive())).name().into());
        ui.set_set_password(self.vault.has_password());
        ui.set_set_finger(self.vault.has_finger());
        ui.set_can_finger(crate::platform::finger_state());
        ui.set_set_lock_after(crate::app::LOCK_AFTER.iter().find(|l| l.1 == s.lock_after).map_or("After 1 minute", |l| l.0).into());
        ui.set_safe_note(if self.vault.has_finger() { "Your sign-ins are encrypted. The key is locked in your phone's secure hardware until your fingerprint or screen lock opens it." } else { match (self.vault.uses_system(), self.vault.has_password(), self.vault.keeps()) {
            (true, true, _) => "Your sign-ins are encrypted. Opening them takes both this device and your app password.",
            (true, false, _) => "Your sign-ins are encrypted with a key kept in this device's protected storage. An app password adds protection against malware that copies files.",
            (false, true, _) => "Your sign-ins are encrypted with your app password.",
            (_, _, false) => "This device has no protected key storage, so sign-ins last until you close the app. Set an app password to keep them.",
            _ => "",
        } }.into());
        ui.set_set_images(s.load_images);
        ui.set_set_notify(s.notifications);
        ui.set_set_drafts(s.keep_drafts);
        ui.set_set_notices(if !s.notifications { "Off".into() } else if s.notices.quiet { format!("Quiet from {}", crate::everyday::CLOCK(s.notices.from)).into() } else { "Choose".into() });
        ui.set_set_noise(rl_core::settings::Noise::ALL.iter().find(|n| n.0 == s.noise).map_or("", |n| n.1).into());
        ui.set_set_stay(s.stay);
        ui.set_set_echo(s.echo_cancellation);
        ui.set_set_gain(s.auto_gain);
        ui.set_set_audio(s.share_audio);
        ui.set_set_quality(format!("{}p, {} fps", s.share_height, s.share_fps).into());
        ui.set_set_connection(self.conn_label().into());
        ui.set_set_plugins(match self.plugins_on() { 0 => "None on".into(), n => format!("{n} on").into() });
        ui.set_set_mic(or(&s.mic));
        ui.set_set_speaker(or(&s.speaker));
        self.talk_ui()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sync_patches_only_the_middle() {
        for (a, b) in [(vec![1, 2, 3], vec![1, 9, 3]), (vec![3, 4], vec![1, 2, 3, 4]), (vec![1, 2, 3], vec![]), (vec![], vec![1]), (vec![1, 1, 1], vec![1]), (vec![1, 2], vec![2, 1, 2, 1])] {
            let m = Rc::new(VecModel::from(a));
            sync(&m, b.clone());
            assert_eq!(m.iter().collect::<Vec<_>>(), b);
        }
    }
    #[test]
    fn every_escaped_message_is_valid_markdown() {
        let st = State::default();
        let look = Look { state: &st, server: None, accent: 0x5865f2 };
        for s in ["a *b* **c** ~~d~~ __e__ `f`", "1. not a list\n2. two", "<@1> <#2> <t:1700000000:R>", "&amp; <b> [x] (y) \\ | $ ^", "https://a.com/b_c?d=e&f=g", "***both***", "**a*b**c*", "line\n\n\nline", "    indented", "+ plus\n= eq", "__**x**__", "`` a`b ``", "**bold**text", "||one|| *||two||* **||a b||**", "a\u{e541}b"] {
            for b in markup::blocks(s, &look, &|_| false) {
                if b.kind != Kind::Code { assert!(StyledText::from_markdown(&b.text).is_ok(), "{s:?} -> {:?}: {:?}", b.text, StyledText::from_markdown(&b.text).err()) }
            }
        }
    }
    #[test]
    fn names() {
        assert_eq!(initials("the gaming lounge"), "TG");
        assert_eq!(initials("🎮"), "🎮");
        assert_eq!(size(2_621_440), "2.5 MB");
    }
}
