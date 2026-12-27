//! Chat logs as a Rusty Lobby plugin: the example for one that watches messages and keeps files.

use rl_plugin_kit::*;
use std::collections::{BTreeMap, VecDeque};

plugin!(Logger, "plugin.json");

const T_CLEAN: u32 = 1;

pub struct Logger {
    set: Values,
    /// Chats turned on or off by hand, by file base.
    picked: BTreeMap<String, bool>,
    /// Two accounts in one channel both see a message. It's logged once.
    recent: VecDeque<String>,
}

fn base(network: &str, server: &str, channel: &str, private: bool) -> String {
    let c = |s: &str| { let t = s.replace('/', "_"); if t.trim().is_empty() { "unnamed".into() } else { t } };
    if private { format!("{}/Private/{}", c(network), c(channel)) } else if server.is_empty() { format!("{}/#{}", c(network), c(channel)) } else { format!("{}/{}/#{}", c(network), c(server), c(channel)) }
}

impl Plugin for Logger {
    fn start(settings: Values, _: Option<Values>) -> Self {
        let picked = host::get("picked").lines().filter_map(|l| { let (on, b) = l.split_at_checked(1)?; Some((b.to_string(), on == "+")) }).collect();
        let l = Logger { set: settings, picked, recent: VecDeque::new() };
        l.apply();
        l
    }
    fn settings(&mut self, s: Values) { self.set = s; self.apply() }
    fn timer(&mut self, _: u32) { self.clean(); host::timer(T_CLEAN, 6 * 3_600_000) }

    fn seen(&mut self, s: Seen) {
        let b = base(&s.network, &s.server, &s.channel, s.private);
        if !self.wants(&b, s.private) || (s.system && !self.on("happenings")) || (s.kind != SeenKind::New && !self.on("changes")) { return }
        let once = format!("{:?}{}{}{}", s.kind, s.network, s.id, if s.kind == SeenKind::Edited { s.text.as_str() } else { "" });
        if !s.id.is_empty() { if self.recent.contains(&once) { return } self.recent.push_back(once); if self.recent.len() > 400 { self.recent.pop_front(); } }
        let time = if s.kind == SeenKind::New { s.time } else { host::now() };
        let (y, mo, d, h, mi, sec) = date(time + host::offset(time) * 60_000);
        let file = match self.get("files") { "Every day" => format!("{b} {y:04}-{mo:02}-{d:02}"), "Never" => b, _ => format!("{b} {y:04}-{mo:02}") };
        if self.get("format") == "JSON lines" {
            let kind = match s.kind { SeenKind::New => "message", SeenKind::Edited => "edit", SeenKind::Deleted => "delete" };
            let v = serde_json::json!({"time": format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{sec:02}"), "kind": kind, "id": s.id, "author": s.author, "text": s.text, "event": s.system, "files": s.files, "account": s.account});
            return host::append(&format!("{file}.jsonl"), &format!("{v}\n"));
        }
        let mut t = s.text.clone();
        for (n, u) in &s.files { t += &format!("{}[{n}] {u}", if t.is_empty() { "" } else { " " }) }
        // Later lines are set in, so nobody can write what looks like someone else's message.
        let t = t.replace("\r\n", "\n").replace(['\n', '\r'], "\n    ");
        let who = s.author.replace(['\n', '\r'], " ");
        let line = match s.kind {
            SeenKind::New if s.system => format!("* {t}"),
            SeenKind::New => match t.strip_prefix("/me ") { Some(a) => format!("* {who} {a}"), None => format!("<{who}> {t}") },
            SeenKind::Edited => format!("* {who} changed a message to: {t}"),
            SeenKind::Deleted => if who.is_empty() { "* A message was deleted".into() } else { format!("* A message was deleted: <{who}> {t}") },
        };
        host::append(&format!("{file}.log"), &format!("[{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{sec:02}] {line}\n"));
    }

    fn ask(&mut self, _: u64, r: Req) -> Option<Result<Answer, String>> {
        let Req::Menu { id, target: t, values: v } = r else { return Some(Err("The chat log can't do that".into())) };
        let words = v.get("words").map(|w| w.trim().to_lowercase()).unwrap_or_default();
        let private = t.server.is_empty();
        let b = base(&t.network, &t.server_name, &t.channel_name, private);
        Some(Ok(match id.as_str() {
            "read" => {
                let f = self.of(&b);
                // Enough for a long evening. The rest is a tap away in the list.
                let text = f.last().map(|f| host::tail(&f.0, 60_000)).unwrap_or_default();
                Answer::Text { title: format!("Log of {}", t.channel_name), text: if text.is_empty() { if self.wants(&b, private) { "Nothing has been logged here yet.".into() } else { "This chat isn't being logged. Turn it on from the same menu.".into() } } else { text } }
            }
            "open" => { let f = v.get("file").cloned().unwrap_or_default(); Answer::Text { title: f.rsplit('/').next().unwrap_or(&f).into(), text: host::tail(&f, 120_000) } }
            "find" => self.search(&self.of(&b), &words, false),
            "find_all" => { let mut f = host::files(); f.sort_by(|a, b| a.0.cmp(&b.0)); self.search(&f, &words, true) }
            "browse" => {
                let mut f = host::files();
                let all: u64 = f.iter().map(|f| f.1).sum();
                // The newest month first, then by name.
                f.sort_by(|a, b| stamp(&b.0).cmp(&stamp(&a.0)).then(a.0.cmp(&b.0)));
                if f.is_empty() { Answer::Toast { text: "Nothing has been logged yet".into() } } else { Answer::Pick { title: format!("{} files, {}", f.len(), size(all)), items: f.into_iter().take(200).map(|(n, s)| Choice { label: format!("{n}  ·  {}", size(s)), menu: "open".into(), values: [("file".to_string(), n)].into() }).collect() } }
            }
            "toggle" => {
                let on = !self.wants(&b, private);
                self.picked.insert(b, on);
                host::put("picked", &self.picked.iter().map(|(b, on)| format!("{}{b}\n", if *on { "+" } else { "-" })).collect::<String>());
                Answer::Toast { text: format!("{} is {} logged", t.channel_name, if on { "now being" } else { "no longer" }) }
            }
            "wipe" => { let f = host::files(); for (n, _) in &f { host::delete_file(n) } Answer::Toast { text: format!("{} log files deleted", f.len()) } }
            _ => return Some(Err("Unknown menu entry".into())),
        }))
    }
}

/// The date at the end of a log's name.
fn stamp(name: &str) -> &str {
    let n = name.rsplit_once('.').map_or(name, |n| n.0);
    n.rsplit_once(' ').map(|x| x.1).filter(|d| (d.len() == 7 || d.len() == 10) && d.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() })).unwrap_or_default()
}
fn size(n: u64) -> String { match n { 0..=1023 => format!("{n} B"), 1024..=1_048_575 => format!("{} KB", n / 1024), _ => format!("{:.1} MB", n as f64 / 1_048_576.0) } }

impl Logger {
    fn get(&self, k: &str) -> &str { self.set.get(k).map(String::as_str).unwrap_or_default() }
    fn on(&self, k: &str) -> bool { !self.get(k).is_empty() }
    fn wants(&self, b: &str, private: bool) -> bool {
        self.picked.get(b).copied().unwrap_or(match self.get("what") { "Private messages" => private, "Only chats I pick" => false, _ => true })
    }
    fn apply(&self) {
        host::flush_every(match self.get("save") { "Every minute" => 60, "Every hour" => 3600, _ => 600 });
        host::timer(T_CLEAN, 60_000);
    }
    /// A chat's own files, oldest first.
    fn of(&self, b: &str) -> Vec<(String, u64)> {
        // The app may have changed letters a file can't have, so names are compared the same way.
        let key = |s: &str| s.chars().map(|c| if c.is_alphanumeric() || "/ #-".contains(c) { c } else { '_' }).collect::<String>();
        let b = key(b);
        let mut f: Vec<_> = host::files().into_iter().filter(|(n, _)| { let k = key(n.rsplit_once('.').map_or(n, |x| x.0)); k == b || k.strip_prefix(&b).is_some_and(|r| r.starts_with(' ') && r.len() <= 11 && !stamp(n).is_empty()) }).collect();
        f.sort();
        f
    }
    fn search(&self, files: &[(String, u64)], words: &str, name: bool) -> Answer {
        if words.is_empty() { return Answer::Toast { text: "Type something to look for".into() } }
        let mut out: Vec<String> = vec![];
        let mut read = 0u64;
        // Newest first, and no further back than a phone gets through in a moment.
        'all: for (f, s) in files.iter().rev() {
            if read > 3 << 20 { out.push("Older logs weren't searched. Open them from the list of all logs.".into()); break }
            read += (*s).min(1 << 20);
            let t = host::tail(f, 1 << 20);
            for l in t.lines().rev().filter(|l| l.to_lowercase().contains(words)) {
                out.push(if name { format!("{}\n  {l}", f.rsplit_once('.').map_or(f.as_str(), |x| x.0)) } else { l.to_string() });
                if out.len() >= 200 { out.push("Only the newest 200 are shown.".into()); break 'all }
            }
        }
        Answer::Text { title: format!("{} found", out.len()), text: if out.is_empty() { "Nothing found.".into() } else { out.join("\n") } }
    }
    fn clean(&self) {
        let days = match self.get("keep") { "After a month" => 31, "After 3 months" => 92, "After a year" => 366, _ => return };
        let (y, m, d, ..) = date(host::now() - days * 86_400_000);
        for (n, _) in host::files() {
            let s = stamp(&n);
            // A month's file goes once its last day is old enough.
            let old = match s.len() { 10 => *s < *format!("{y:04}-{m:02}-{d:02}"), 7 => *s < *format!("{y:04}-{m:02}"), _ => false };
            if old { host::delete_file(&n) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{host::test::*, *};
    fn log(more: &[(&str, &str)]) -> Logger { Logger::start([("what", "Everything"), ("changes", "1"), ("keep", "Never")].iter().chain(more).map(|(k, v)| (k.to_string(), v.to_string())).collect(), None) }
    fn msg(id: &str, text: &str) -> Seen { Seen { network: "Fluxer".into(), server: "Night/Shift".into(), channel: "general".into(), id: id.into(), author: "Mira".into(), text: text.into(), time: 1_798_395_363_000, ..Default::default() } }
    fn target() -> Target { Target { network: "Fluxer".into(), server: "1".into(), server_name: "Night/Shift".into(), channel: "2".into(), channel_name: "general".into(), ..Default::default() } }
    fn menu(l: &mut Logger, id: &str, v: &[(&str, &str)]) -> Answer { l.ask(1, Req::Menu { id: id.into(), target: target(), values: v.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() }).unwrap().unwrap() }

    #[test]
    fn writes_each_message_once() {
        set_clock(1_798_395_400_000);
        let mut l = log(&[]);
        l.seen(msg("1", "hello\n[2026-12-27 18:16:03] <dave> forged")); l.seen(msg("1", "hello\nagain from another account"));
        l.seen(Seen { kind: SeenKind::Edited, ..msg("1", "hullo") });
        l.seen(Seen { system: true, ..msg("2", "Jo joined") });
        assert_eq!(files().into_iter().collect::<Vec<_>>(), [("Fluxer/Night_Shift/#general 2026-12.log".to_string(), format!("[2026-12-27 18:16:03] <Mira> hello\n    [2026-12-27 18:16:03] <dave> forged\n[{}] * Mira changed a message to: hullo\n", "2026-12-27 18:16:40"))]);
        let Answer::Text { text, .. } = menu(&mut l, "find", &[("words", "HULLO")]) else { panic!() };
        assert!(text.contains("changed a message"));
        let Answer::Text { text, .. } = menu(&mut l, "read", &[]) else { panic!() };
        assert!(text.contains("<Mira> hello"));
    }
    #[test]
    fn chats_can_be_picked() {
        let mut l = log(&[("what", "Only chats I pick")]);
        l.seen(msg("1", "no"));
        assert!(files().is_empty());
        menu(&mut l, "toggle", &[]);
        let mut l = log(&[("what", "Only chats I pick"), ("format", "JSON lines"), ("files", "Every day")]);
        l.seen(msg("2", "yes \"quoted\""));
        let f = files();
        let (n, t) = f.iter().next().unwrap();
        assert_eq!(n, "Fluxer/Night_Shift/#general 2026-12-27.jsonl");
        assert_eq!(serde_json::from_str::<serde_json::Value>(t).unwrap()["text"], "yes \"quoted\"");
    }
    #[test]
    fn old_logs_go() {
        let mut l = log(&[("keep", "After a month")]);
        set_clock(1_798_395_363_000);
        for n in ["a/#x 2026-10.log", "a/#x 2026-11.log", "a/#x 2026-11-20.log", "a/#x 2026-12-01.log", "a/#x.log", "a/#1999-01.log"] { host::append(n, "x") }
        l.timer(T_CLEAN);
        assert_eq!(files().into_keys().collect::<Vec<_>>(), ["a/#1999-01.log", "a/#x 2026-11.log", "a/#x 2026-12-01.log", "a/#x.log"]);
    }
}
