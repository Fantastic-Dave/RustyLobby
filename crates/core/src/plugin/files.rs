//! A plugin's own folder. What it writes is collected in memory and goes to disk in one go now and
//! then, because small constant writes are what wears drives out.

use super::api::Values;
use std::{collections::BTreeMap, fs, io::{Read, Seek, SeekFrom, Write}, path::PathBuf, sync::Mutex, time::{Duration, Instant}};

/// Written early once this much is waiting.
const SOON: usize = 512 << 10;
/// All of one plugin's files together.
const MOST: u64 = 2 << 30;
const KEPT: usize = 256 << 10;

pub struct Folder {
    dir: PathBuf,
    state: Mutex<State>,
}

struct State {
    waiting: BTreeMap<String, String>,
    size: usize,
    since: Option<Instant>,
    every: Duration,
    total: Option<u64>,
    kept: Option<BTreeMap<String, Values>>,
    changed: bool,
}

/// `a/b c.log` to a safe path below the folder. Whatever a file system could stumble over becomes `_`.
pub fn clean(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.split('/').filter(|p| !p.trim().is_empty()).collect();
    if parts.is_empty() || parts.len() > 4 { return None }
    let out: Vec<String> = parts.into_iter().map(|p| {
        let mut s: String = p.chars().take(80).map(|c| if c.is_alphanumeric() || " ._-#()[]+@,'&".contains(c) { c } else { '_' }).collect();
        s = s.trim().trim_end_matches('.').to_string();
        if s.is_empty() || s.starts_with('.') { s.insert(0, '_') }
        // Windows opens a device instead of a file for these, whatever comes after the dot.
        let stem = s.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
        let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
        if device { s.insert(0, '_') }
        s
    }).collect();
    Some(out.join("/"))
}

fn walk(dir: &PathBuf, base: &str, out: &mut Vec<(String, u64)>, depth: u8) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(t) = e.file_type() else { continue };
        let name = format!("{base}{}", e.file_name().to_string_lossy());
        if t.is_dir() && depth < 4 { walk(&e.path(), &format!("{name}/"), out, depth + 1) }
        // Never through a link, which could lead out of the folder.
        if t.is_file() { out.push((name, e.metadata().map_or(0, |m| m.len()))) }
    }
}

impl Folder {
    pub fn new(dir: PathBuf) -> Self { Folder { dir, state: Mutex::new(State { waiting: BTreeMap::new(), size: 0, since: None, every: Duration::from_secs(600), total: None, kept: None, changed: false }) } }
    pub fn files(&self) -> PathBuf { self.dir.join("files") }

    pub fn append(&self, name: &str, text: &str) {
        let Some(n) = clean(name) else { return };
        let mut s = self.state.lock().unwrap();
        s.waiting.entry(n).or_default().push_str(text);
        s.size += text.len();
        s.since.get_or_insert_with(Instant::now);
        if s.size > SOON { self.write(&mut s) }
    }
    pub fn every(&self, secs: u32) { self.state.lock().unwrap().every = Duration::from_secs(secs.clamp(30, 3600) as u64) }
    /// Writes when the time has come, and says how long until then.
    pub fn tick(&self) -> Option<Duration> {
        let mut s = self.state.lock().unwrap();
        let left = s.every.saturating_sub(s.since?.elapsed());
        if left.is_zero() { self.write(&mut s); return None }
        Some(left)
    }
    pub fn flush(&self) { self.write(&mut self.state.lock().unwrap()) }

    fn write(&self, s: &mut State) {
        s.since = None;
        if std::mem::take(&mut s.changed) {
            if let Some(k) = &s.kept { if let Err(e) = serde_json::to_vec(k).map_err(Into::into).and_then(|b| crate::settings::write_private(&self.dir.join("kept.json"), &b)) { log::warn!("plugin memory: {e}") } }
        }
        s.size = 0;
        let waiting = std::mem::take(&mut s.waiting);
        if waiting.is_empty() { return }
        let base = self.files();
        let mut total = s.total.unwrap_or_else(|| { let mut v = vec![]; walk(&base, "", &mut v, 0); v.iter().map(|f| f.1).sum() });
        for (name, text) in waiting {
            if total + text.len() as u64 > MOST { log::warn!("a plugin's folder is full"); break }
            let path = base.join(&name);
            let r = fs::create_dir_all(path.parent().unwrap_or(&base)).and_then(|_| {
                if fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file()) { return Err(std::io::Error::other("not a plain file")) }
                let mut o = fs::OpenOptions::new();
                o.append(true).create(true);
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
                o.open(&path)?.write_all(text.as_bytes())
            });
            match r { Ok(()) => total += text.len() as u64, Err(e) => log::warn!("plugin file {name}: {e}") }
        }
        s.total = Some(total);
    }

    pub fn list(&self) -> Vec<(String, u64)> {
        self.flush();
        let mut v = vec![];
        walk(&self.files(), "", &mut v, 0);
        v.sort();
        v
    }
    pub fn delete(&self, name: &str) {
        let Some(n) = clean(name) else { return };
        let mut s = self.state.lock().unwrap();
        s.waiting.remove(&n);
        s.total = None;
        let _ = fs::remove_file(self.files().join(n));
    }
    pub fn tail(&self, name: &str, max: u32) -> String {
        let Some(n) = clean(name) else { return String::new() };
        let s = self.state.lock().unwrap();
        let max = max.min(4 << 20) as u64;
        let mut raw = vec![];
        let path = self.files().join(&n);
        if fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            if let Ok(mut f) = fs::File::open(&path) {
                let len = f.metadata().map_or(0, |m| m.len());
                let _ = f.seek(SeekFrom::Start(len.saturating_sub(max)));
                let _ = f.take(max).read_to_end(&mut raw);
                if len > max { let cut = raw.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1); raw.drain(..cut); }
            }
        }
        // What hasn't been written yet counts too.
        let mut t = String::from_utf8_lossy(&raw).into_owned();
        if let Some(w) = s.waiting.get(&n) { t.push_str(w) }
        t
    }

    fn kept<'a>(&self, s: &'a mut State) -> &'a mut BTreeMap<String, Values> {
        s.kept.get_or_insert_with(|| fs::read(self.dir.join("kept.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default())
    }
    pub fn get(&self, who: &str, key: &str) -> String {
        let mut s = self.state.lock().unwrap();
        self.kept(&mut s).get(who).and_then(|v| v.get(key)).cloned().unwrap_or_default()
    }
    pub fn put(&self, who: &str, key: &str, value: &str) -> bool {
        let mut s = self.state.lock().unwrap();
        let k = self.kept(&mut s);
        let v = k.entry(who.into()).or_default();
        if v.get(key).map(String::as_str).unwrap_or_default() == value { return true }
        let size: usize = v.iter().filter(|(k, _)| *k != key).map(|(k, v)| k.len() + v.len()).sum();
        if size + key.len() + value.len() > KEPT { return false }
        if value.is_empty() { v.remove(key); } else { v.insert(key.into(), value.into()); }
        s.changed = true;
        s.since.get_or_insert_with(Instant::now);
        true
    }
}
