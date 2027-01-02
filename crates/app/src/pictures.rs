//! Pictures and files: looking at them, attaching them, and jumping to where something was said.

use crate::{app::{go, App}, pics, platform, render::size, FileRow};
use rl_core::{gaps, notice::place, FilePart, Id, MediaKind, Message, OrdId};
use slint::{Image, ModelRc, VecModel};
use std::{ops::Bound, sync::atomic::Ordering, time::Duration};

/// The most one attached file may have. Most servers allow far less, and say so themselves.
#[cfg(not(target_os = "android"))]
pub const MAX_FILE: u64 = 500 << 20;

pub struct Attached { pub part: FilePart, pub pic: Option<Image>, id: u64 }

#[derive(Clone)]
pub struct Shown { url: String, preview: Option<String>, name: String }

/// What a picture is saved as: nothing that means something to a file system, and never empty.
fn file_name(name: &str) -> String {
    let n: String = name.chars().filter(|c| !rl_core::safety::sneaky(*c)).map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }).take(120).collect();
    let n = n.trim_matches(['.', ' ']).to_string();
    if n.is_empty() { "picture".into() } else { n }
}

impl App {
    // ------------------------------------------------------------ attaching

    pub fn add_files(&mut self, mut files: Vec<FilePart>) {
        if std::mem::take(&mut self.want_plugin) { if let Some(f) = files.pop() { self.plugin_file(f.data.to_vec()) } return }
        let Some(acc) = self.channel.as_ref().map(|c| c.0) else { return self.toast("Open a conversation first") };
        if self.acc(acc).is_some_and(|a| !a.cfg.net.full()) { return self.toast("This network can't take files") }
        for part in files {
            if self.files.len() >= 10 { self.toast("Ten files at a time"); break }
            self.serial += 1;
            let id = self.serial;
            if part.mime.starts_with("image/") && part.data.len() < 40 << 20 {
                let d = part.data.clone();
                go(async move { tokio::task::spawn_blocking(move || pics::decode(&d, 160)).await.ok().flatten() }, move |a, p| {
                    if let (Some(f), Some(p)) = (a.files.iter_mut().find(|f| f.id == id), p) { f.pic = Some(p.image()); a.files_ui() }
                });
            }
            self.files.push(Attached { part, pic: None, id });
        }
        self.files_ui();
        self.render_chat()
    }

    pub fn files_ui(&self) {
        let rows = self.files.iter().map(|f| FileRow { name: f.part.name.as_str().into(), note: size(f.part.data.len() as u64).into(), has_pic: f.pic.is_some(), pic: f.pic.clone().unwrap_or_default(), spoiler: f.part.spoiler }).collect::<Vec<_>>();
        self.ui.set_files(ModelRc::new(VecModel::from(rows)));
    }

    pub fn cover_file(&mut self, i: usize) {
        if let Some(f) = self.files.get_mut(i) { f.part.spoiler = !f.part.spoiler }
        self.files_ui()
    }

    /// From 0 to 1, for a message with files that's on its way.
    pub fn progress(files: &[FilePart]) -> f32 {
        let all: u64 = files.iter().map(|f| f.data.len() as u64).sum();
        files.iter().map(|f| f.sent.load(Ordering::Relaxed)).sum::<u64>() as f32 / all.max(1) as f32
    }

    /// Repaints while something is being uploaded, and stops with it.
    pub fn watch_upload(&mut self) {
        if std::mem::replace(&mut self.uploading, true) { return }
        slint::Timer::single_shot(Duration::from_millis(250), || crate::app::with(|a| {
            a.uploading = false;
            if a.pending.iter().any(|p| !p.failed && !p.files.is_empty()) { a.render_chat(); a.watch_upload() }
        }));
    }

    // ------------------------------------------------------------ looking at a picture

    fn hidden(&self, m: &Message, n: usize) -> bool { m.attachments[n].spoiler && !self.reveal.contains(&m.id) && !self.reveal.contains(&format!("{}#f{n}", m.id)) }

    /// Every picture in what's on screen, oldest first.
    fn pictures(&self) -> Vec<Shown> {
        let mut v = vec![];
        for m in self.on_screen() {
            for (n, a) in m.attachments.iter().enumerate() { if a.kind == MediaKind::Image && !self.hidden(m, n) { v.push(Shown { url: a.url.clone(), preview: a.preview.clone(), name: a.name.clone() }) } }
            for e in &m.embeds { if let Some(i) = e.image.clone().filter(|_| e.title.is_empty()) { v.push(Shown { url: e.url.clone().filter(|u| pics::picture_link(u)).unwrap_or(i.clone()), name: i.split(['?', '#']).next().and_then(|p| p.rsplit('/').next()).unwrap_or_default().into(), preview: Some(i) }) } }
        }
        v
    }

    pub fn open_picture(&mut self, url: &str) {
        let list = self.pictures();
        let Some(at) = list.iter().position(|p| p.url == url || p.preview.as_deref() == Some(url)) else { return self.act("link", url, "") };
        self.view = list;
        self.view_at = at;
        self.view_ui();
        self.ui.set_view_open(true)
    }

    pub fn view_step(&mut self, by: isize) {
        let n = self.view.len() as isize;
        if n < 2 { return }
        self.view_at = (self.view_at as isize + by).rem_euclid(n) as usize;
        self.view_ui()
    }

    fn view_ui(&mut self) {
        let Some(p) = self.view.get(self.view_at).cloned() else { return };
        // The small one right away, if it's here.
        let small = p.preview.as_ref().filter(|u| self.pics.ready(u)).cloned().and_then(|u| self.pics.get(&u, 960));
        self.ui.set_view_name(p.name.into());
        self.ui.set_view_note(if self.view.len() > 1 { format!("{} of {}", self.view_at + 1, self.view.len()) } else { String::new() }.into());
        self.ui.set_view_many(self.view.len() > 1);
        self.ui.set_view_ready(small.is_some());
        self.ui.set_view_pic(small.unwrap_or_default());
        self.ui.set_view_state("".into());
        self.serial += 1;
        let n = self.serial;
        self.view_serial = n;
        let (http, url, other) = (self.pics.client(), p.url, p.preview);
        go(async move {
            match pics::fetch(&http, &url, 4096).await { None => match other { Some(o) => pics::fetch(&http, &o, 4096).await, None => None }, p => p }
        }, move |a, r| {
            if a.view_serial != n || !a.ui.get_view_open() { return }
            match r {
                Some(p) => { a.ui.set_view_pic(p.image()); a.ui.set_view_ready(true) }
                None => if !a.ui.get_view_ready() { a.ui.set_view_state("This picture couldn't be loaded.".into()) },
            }
        });
    }

    /// The big one isn't kept: it can take 64 MB.
    pub fn view_closed(&mut self) {
        self.view.clear();
        self.view_serial = 0;
        self.ui.set_view_pic(Default::default());
        self.ui.set_view_ready(false)
    }

    pub fn view_save(&mut self) {
        let Some(p) = self.view.get(self.view_at).cloned() else { return };
        let http = self.pics.client();
        self.toast("Downloading…");
        go(async move { pics::download(&http, &p.url).await.map(|(d, mime)| (d, mime, p.name)) }, |a, r| match r {
            Some((d, mime, name)) => {
                let mut name = file_name(&name);
                let ext = match image::guess_format(&d) { Ok(f) => f.extensions_str().first().copied(), Err(_) => None };
                if let Some(e) = ext.filter(|_| !name.contains('.')) { name = format!("{name}.{e}") }
                a.ui.set_toast("".into());
                platform::save_file(&name, &mime, d)
            }
            None => a.toast("It couldn't be downloaded"),
        });
    }

    pub fn view_web(&mut self) { if let Some(p) = self.view.get(self.view_at).cloned() { self.ui.set_view_open(false); self.link(&p.url) } }

    // ------------------------------------------------------------ jumping

    /// The messages shown now: results, or the stretch of the channel being read.
    pub fn on_screen(&self) -> Vec<&Message> {
        if let Some((_, l)) = &self.list { return l.iter().collect() }
        let Some((acc, ch)) = &self.channel else { return vec![] };
        self.acc(*acc).and_then(|a| a.state.messages.get(ch)).map(|m| m.range(self.stretch(*acc, ch)).map(|x| x.1).collect()).unwrap_or_default()
    }

    pub fn stretch(&self, acc: u32, ch: &str) -> (Bound<OrdId>, Bound<OrdId>) {
        self.gaps.get(&(acc, ch.to_string())).map_or((Bound::Unbounded, Bound::Unbounded), |g| gaps::stretch(g, self.focus.as_ref()))
    }

    /// Reading something old, with newer messages not loaded in between.
    pub fn in_past(&self) -> bool {
        self.list.is_none() && self.channel.as_ref().is_some_and(|(a, c)| self.stretch(*a, c).1 != Bound::Unbounded)
    }

    /// Takes in a stretch that was just loaded. `start`: it begins with the channel's first message.
    pub fn join(&mut self, acc: u32, ch: &Id, page: rl_core::Page, before: Option<&Id>, start: bool) {
        let (m, u, mem) = page;
        let Some(a) = self.accs.iter_mut().find(|a| a.id == acc) else { return };
        let none = Default::default();
        let known = a.state.messages.get(ch).unwrap_or(&none);
        let ids = || m.iter().map(|m| OrdId::from(m.id.as_str()));
        let hi = before.map(|b| OrdId::from(b.as_str())).or(ids().max());
        if let Some(hi) = hi { gaps::filled(known, self.gaps.entry((acc, ch.clone())).or_default(), ids().min().or(Some(hi.clone())).filter(|_| !start).as_ref(), &hi) }
        a.state.add_history(ch, m, u, mem, start)
    }

    pub fn jump(&mut self, id: &str) {
        let Some((acc, ch)) = self.channel.clone() else { return };
        let Some(a) = self.acc_mut(acc) else { return };
        if a.state.msg(&ch, id).is_some() { return self.land(id) }
        if !a.cfg.net.full() { return self.toast("That message isn't loaded here any more") }
        // Only so many are kept for each channel, and the one being read shouldn't be what's dropped.
        if let Some(l) = a.state.messages.get_mut(&ch) { if l.len() > 250 { while l.len() > 100 { l.pop_first(); } let f = l.keys().next().cloned(); a.state.complete.remove(&ch); if let (Some(g), Some(f)) = (self.gaps.get_mut(&(acc, ch.clone())), f) { g.retain(|x| *x > f) } } }
        let Some(c) = self.client(acc) else { return };
        if std::mem::replace(&mut self.loading, true) { return }
        self.ui.set_loading(true);
        let id = id.to_string();
        go(async move { let r = c.around(&ch, &id, 50).await; (ch, id, r) }, move |a, (ch, id, r)| {
            a.loading = false;
            a.ui.set_loading(false);
            match r {
                Ok(p) if p.0.iter().any(|m| m.id == id) => {
                    a.join(acc, &ch, p, None, false);
                    if a.channel.as_ref() == Some(&(acc, ch)) { a.land(&id) }
                }
                Ok(_) => a.toast("That message is gone"),
                Err(e) => a.toast(&e.to_string()),
            }
        });
    }

    /// Shows a message that's loaded, and marks it for a moment.
    fn land(&mut self, id: &str) {
        self.focus = Some(OrdId::from(id));
        self.list = None;
        self.target = Some(id.into());
        self.ui.set_page("chat".into());
        self.ui.set_chat_open(true);
        self.render_chat();
        let id = id.to_string();
        slint::Timer::single_shot(Duration::from_millis(2500), move || crate::app::with(|a| if a.target.as_ref() == Some(&id) { a.target = None; a.render_chat() }));
    }

    pub fn newest(&mut self) {
        self.focus = None;
        self.target = None;
        self.render_chat();
        self.ui.invoke_to_end();
        self.mark_read()
    }

    /// Further down while reading something old.
    pub fn load_newer(&mut self) {
        if self.newer || self.loading || !self.in_past() { return }
        let Some((acc, ch)) = self.channel.clone() else { return };
        let Some(last) = self.on_screen().last().map(|m| m.id.clone()) else { return };
        let Some(c) = self.client(acc) else { return };
        self.newer = true;
        go(async move { let r = c.around(&ch, &last, 50).await; (ch, last, r) }, move |a, (ch, last, r)| {
            a.newer = false;
            let Ok(p) = r else { return };
            let at = OrdId::from(last.as_str());
            let more = p.0.iter().any(|m| OrdId::from(m.id.as_str()) > at);
            a.join(acc, &ch, p, None, false);
            // Nothing in between after all.
            if !more { if let Some(g) = a.gaps.get_mut(&(acc, ch.clone())) { if let Some(n) = g.range((Bound::Excluded(at), Bound::Unbounded)).next().cloned() { g.remove(&n); } } }
            if a.channel.as_ref() == Some(&(acc, ch)) { a.render_chat() }
        });
    }

    // ------------------------------------------------------------ from a notification

    /// What a notification carries, to find its message again.
    pub fn address(a: &rl_core::settings::Account, channel: &str, message: &str) -> String { format!("{}\n{message}", place(a, channel)) }

    pub fn open_address(&mut self, at: &str) {
        let Some((p, msg)) = at.split_once('\n') else { return };
        let hit = self.accs.iter().find_map(|a| { let c = a.state.channels.get(p.strip_prefix(&place(&a.cfg, ""))?)?; Some((a.id, c.id.clone(), c.server.clone())) });
        // Still connecting, or locked. It's tried again once there's more.
        let Some((acc, ch, server)) = hit else { self.want = Some(at.into()); return };
        self.want = None;
        self.ui.set_find_open(false);
        self.ui.set_view_open(false);
        self.server = server.map(|s| (acc, s));
        self.open_channel(acc, &ch);
        // A new message is at the end anyway, so this is for one that came long ago.
        if self.acc(acc).is_some_and(|a| a.state.messages.get(&ch).is_some_and(|l| l.len() > 30 && l.contains_key(&OrdId::from(msg)))) { self.land(msg) }
    }

    pub fn open_wanted(&mut self) { if let Some(w) = self.want.take() { self.open_address(&w) } }

    /// One spoiler or covered picture of a message.
    pub fn uncover_one(&mut self, msg: &str, which: &str) {
        let k = format!("{msg}#{which}");
        if !self.reveal.remove(&k) { self.reveal.insert(k); }
        self.render_chat()
    }

}

#[cfg(test)]
mod tests {
    #[test]
    fn saved_names_are_harmless() {
        let f = super::file_name;
        assert_eq!(f("../../.bashrc"), "_.._.bashrc");
        assert_eq!(f("a\u{202e}gnp.exe"), "agnp.exe");
        assert_eq!(f("C:\\x?.png "), "C__x_.png");
        assert_eq!(f("..."), "picture");
    }
}
