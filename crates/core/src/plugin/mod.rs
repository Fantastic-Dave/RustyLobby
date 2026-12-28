//! Plugins: WebAssembly run by an interpreter, so the same file works on every system and nothing in it
//! runs on the processor directly. A plugin can only reach what [`host`] hands it, within the
//! permissions its manifest asked for and the person agreed to. It never sees another account's sign-in.

mod files;
mod host;
mod package;
mod session;

pub use package::{hash, manifest};
pub use rl_plugin_api as api;
pub use session::{message, Hear, Session};

use api::{Manifest, Network, Values};
use files::Folder;
use std::{borrow::Cow, collections::BTreeMap, path::{Path, PathBuf}, sync::{Arc, Mutex, OnceLock, RwLock, Weak}, time::Duration};

pub struct Plugin {
    pub manifest: Manifest,
    /// Comes with the app.
    pub included: bool,
    pub hash: String,
    code: Cow<'static, [u8]>,
    module: OnceLock<Result<wasmi::Module, String>>,
    folder: Arc<Folder>,
    settings: Mutex<Values>,
    running: Mutex<Vec<Weak<session::Inner>>>,
}

static LOADED: RwLock<BTreeMap<String, Arc<Plugin>>> = RwLock::new(BTreeMap::new());

pub fn get(id: &str) -> Option<Arc<Plugin>> { LOADED.read().unwrap().get(id).cloned() }

/// The network a loaded plugin adds.
pub fn network(id: &str) -> Option<Network> { get(id)?.manifest.network.clone() }

/// Makes a plugin available. Its code is only checked and prepared when it first runs.
pub fn load(code: Cow<'static, [u8]>, included: bool, dir: &Path, settings: Values) -> Result<Arc<Plugin>, String> {
    let manifest = manifest(&code)?;
    unload(&manifest.id, "The plugin was changed");
    let folder = Arc::new(Folder::new(dir.join(&manifest.id)));
    let p = Arc::new(Plugin { hash: hash(&code), included, module: OnceLock::new(), folder, settings: Mutex::new(settings), running: Mutex::default(), code, manifest });
    LOADED.write().unwrap().insert(p.manifest.id.clone(), p.clone());
    Ok(p)
}

/// Stops everything the plugin runs and forgets it.
pub fn unload(id: &str, reason: &str) {
    let old = LOADED.write().unwrap().remove(id);
    if let Some(p) = old { p.stop(reason); p.folder.flush() }
}

/// Before the app closes: lets plugins say goodbye and puts what they collected on disk.
pub fn close_all() {
    let all: Vec<_> = LOADED.read().unwrap().values().cloned().collect();
    let live: Vec<_> = all.iter().flat_map(|p| p.live()).collect();
    for s in &live { s.stop("The app was closed") }
    let end = std::time::Instant::now() + Duration::from_millis(1500);
    while live.iter().any(|s| !s.ended()) && std::time::Instant::now() < end { std::thread::sleep(Duration::from_millis(20)) }
    flush_all()
}

pub fn flush_all() { for p in LOADED.read().unwrap().values() { p.folder.flush() } }

impl Plugin {
    fn live(&self) -> Vec<Arc<session::Inner>> { let mut r = self.running.lock().unwrap(); r.retain(|w| w.strong_count() > 0); r.iter().filter_map(Weak::upgrade).collect() }
    fn stop(&self, reason: &str) { for s in self.live() { s.stop(reason) } }

    pub fn settings(&self) -> Values {
        // Whatever hasn't been set yet has its default.
        let mut v: Values = self.manifest.settings.iter().map(|f| (f.id.clone(), f.default.clone())).collect();
        v.extend(self.settings.lock().unwrap().clone());
        v
    }
    pub fn set(&self, k: &str, v: &str) {
        self.settings.lock().unwrap().insert(k.into(), v.into());
        for s in self.live() { s.tell(api::In::Settings { settings: self.settings() }) }
    }
    /// Where its files are.
    pub fn files(&self) -> PathBuf { self.folder.files() }
    /// Speaks for a network that has everything the app can do.
    pub fn full(&self) -> bool { self.manifest.network.as_ref().is_some_and(|n| n.full) }
    pub fn flush(&self) { self.folder.flush() }

    fn module(&self) -> Result<wasmi::Module, String> {
        self.module.get_or_init(|| host::prepare(&self.code)).clone()
    }
}

/// What the person is told before a plugin runs, worst first. `true` marks what deserves a second thought.
pub fn explain(m: &Manifest) -> Vec<(String, bool)> {
    let p = &m.permissions;
    let mut v = vec![];
    let away = !p.connect.is_empty() || !p.web.is_empty();
    if p.messages { v.push(("Read every message you send and receive, on every network, private ones too".to_string(), true)) }
    if p.messages && away { v.push(("It can read your messages and also connect to the internet, so it could send them somewhere".into(), true)) }
    let hosts: Vec<&str> = p.connect.iter().filter(|c| *c != "account").map(String::as_str).collect();
    if p.web.iter().any(|c| c == "account") { v.push(("Connect to the server you enter when you sign in to it, and the ones that server names".into(), false)) }
    let web: Vec<&str> = p.web.iter().filter(|c| *c != "account").map(|c| c.trim_start_matches("*.")).collect();
    if !web.is_empty() { v.push((format!("Connect to {}", web.join(", ")), p.messages)) }
    if p.connect.iter().any(|c| c == "account") { v.push(("Connect to the server you enter when you sign in to it, and no other".into(), false)) }
    if !hosts.is_empty() { v.push((format!("Connect to {}", hosts.join(", ")), p.messages)) }
    if p.voice { v.push(("Carry your voice: it gets what your microphone hears while you're in a call on its network, and never outside one".into(), false)) }
    if p.files { v.push(("Keep files in a folder of its own".into(), false)) }
    if p.notify { v.push(("Show notifications".into(), false)) }
    if v.is_empty() { v.push(("Nothing outside itself".into(), false)) }
    v
}

#[cfg(test)]
mod tests;
