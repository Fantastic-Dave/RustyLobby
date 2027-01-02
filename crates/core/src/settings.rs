//! Preferences kept between runs. Sign-ins are not here: see [`crate::vault`].

use crate::{model::Net, theme::Season};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::{Path, PathBuf}};

#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Account {
    pub net: Net,
    /// Empty for the public service.
    #[serde(default)]
    pub origin: String,
    pub token: String,
    #[serde(default)]
    pub name: String,
}

/// Leaves the token out, so it can't end up in a log.
impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} {} {}", self.net, self.origin, self.name)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Noise {
    Off,
    Basic,
    Classic,
    Gate,
    Laughs,
    Light,
    Balanced,
    Strong,
    Maximum,
}

impl Noise {
    /// With a name, and what it's good for.
    pub const ALL: [(Noise, &'static str, &'static str); 9] = [
        (Noise::Maximum, "Maximum", "very noisy rooms"),
        (Noise::Strong, "Strong", "keyboards, pets and traffic"),
        (Noise::Balanced, "Balanced", "close to Strong, less work"),
        (Noise::Light, "Light", "fans and hum, easy on battery"),
        (Noise::Laughs, "Lively", "Light, but keeps laughs and shouts"),
        (Noise::Gate, "Gate", "voice untouched, pauses muted"),
        (Noise::Classic, "Classic", "only steady hiss, no AI"),
        (Noise::Basic, "Basic", "what browsers use"),
        (Noise::Off, "Off", "nothing removed"),
    ];
}

impl Default for Noise {
    /// Strong takes several times the work of Light.
    fn default() -> Self { if cfg!(target_os = "android") { Noise::Light } else { Noise::Strong } }
}

/// How the app reaches the internet. The proxy's password is in the vault, not here.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Connection {
    /// A proxy kind from [`rl_net::Kind`], `none`, or empty for the system's own settings.
    pub proxy: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Addresses at home skip the proxy.
    pub local_direct: bool,
    pub calls_outside: bool,
    /// The only network interface to use. Empty for any.
    pub interface: String,
}

impl Default for Connection {
    fn default() -> Self { Connection { proxy: String::new(), host: String::new(), port: 0, user: String::new(), local_direct: true, calls_outside: false, interface: String::new() } }
}

impl Connection {
    pub fn route(&self, password: &str) -> rl_net::Route {
        let mut r = if self.proxy.is_empty() { rl_net::Route::system() } else { rl_net::Route::default() };
        if self.proxy != "none" && !self.proxy.is_empty() {
            // A name this version doesn't know must not mean "no proxy".
            let kind = rl_net::Kind::from_id(&self.proxy).unwrap_or(rl_net::Kind::Tor);
            let host = if self.host.trim().is_empty() { "127.0.0.1" } else { self.host.trim() };
            r.proxy = Some(rl_net::Proxy { kind, host: host.into(), port: if self.port == 0 { kind.port() } else { self.port }, user: self.user.clone(), pass: if self.user.is_empty() { String::new() } else { password.into() } });
        }
        (r.local_direct, r.calls_outside, r.interface) = (self.local_direct, self.calls_outside, self.interface.clone());
        r
    }
}

/// What the person decided about one plugin.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PluginChoice {
    pub id: String,
    pub on: bool,
    /// The exact file that was agreed to. Another one has to ask again.
    pub hash: String,
    /// What it was allowed when they agreed.
    pub granted: crate::plugin::api::Permissions,
    pub settings: crate::plugin::api::Values,
}

/// A key or mouse button, as this system numbers it. Where other programs' keys are out of reach, as text instead.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Key { pub code: u32, pub text: String, pub name: String }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Only read, to move sign-ins from version 0.1's first builds into the vault.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<Account>,
    /// Sites whose links open without asking.
    pub trusted_sites: Vec<String>,
    pub theme: String,
    /// Seasonal looks switch themselves on and off by date unless this is off.
    pub seasonal: bool,
    /// Falling snow and the like, on top of the seasonal colours.
    pub seasonal_effects: bool,
    /// Holds one season on screen regardless of the date.
    pub season_preview: Option<Season>,
    pub load_images: bool,
    pub notifications: bool,
    pub notices: crate::notice::Notices,
    /// Keeps unfinished messages after the app closes, encrypted with the sign-ins.
    pub keep_drafts: bool,
    pub font_scale: f32,
    pub noise: Noise,
    /// Version 0.1's on and off switch, read once.
    #[serde(skip_serializing)]
    noise_suppression: Option<bool>,
    pub echo_cancellation: bool,
    pub auto_gain: bool,
    /// Heard only while a key or button is held.
    pub push: bool,
    pub talk_key: Key,
    pub mute_key: Key,
    /// How loud it has to be to be heard, from 0 to 1.
    pub least: f32,
    /// Everyone's, and then each person's in percent, by place. Only those that were changed.
    pub volume: f32,
    pub volumes: std::collections::BTreeMap<String, u16>,
    pub mic: String,
    pub speaker: String,
    /// Which camera, empty for the first.
    pub camera: String,
    /// Keeps receiving messages after the window is closed.
    pub stay: bool,
    /// With a fingerprint lock: seconds away before it asks again. `u32::MAX` is only when the app starts.
    pub lock_after: u32,
    pub share_fps: u32,
    pub share_height: u32,
    pub share_audio: bool,
    pub connection: Connection,
    pub plugins: Vec<PluginChoice>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { accounts: vec![], trusted_sites: vec![], theme: "dark".into(), seasonal: true, seasonal_effects: true, season_preview: None, load_images: true, notifications: true, notices: Default::default(), keep_drafts: true, font_scale: 1.0, noise: Noise::default(), noise_suppression: None, echo_cancellation: true, auto_gain: true, push: false, talk_key: Key::default(), mute_key: Key::default(), least: 0.0, volume: 1.0, volumes: Default::default(), mic: String::new(), speaker: String::new(), camera: String::new(), stay: true, lock_after: 60, share_fps: 30, share_height: 1080, share_audio: true, connection: Connection::default(), plugins: vec![] }
    }
}

pub struct Store {
    path: PathBuf,
    /// What the file holds now, so saving the same thing again never touches the drive.
    written: Vec<u8>,
    pub data: Settings,
}

impl Store {
    pub fn open(dir: &Path) -> Self {
        let path = dir.join("settings.json");
        let written = fs::read(&path).unwrap_or_default();
        let data = match written.as_slice() {
            [] => Settings::default(),
            b => serde_json::from_slice::<Settings>(b).map(|mut s| {
                if s.noise_suppression.take() == Some(false) { s.noise = Noise::Off }
                s
            }).unwrap_or_else(|e| {
                // Keep the unreadable file: it may hold sign-ins worth rescuing.
                log::error!("settings unreadable: {e}");
                let _ = fs::rename(&path, dir.join("settings.broken.json"));
                Settings::default()
            }),
        };
        Store { path, written, data }
    }

    /// Writes only when something changed. `true` when it did.
    pub fn save(&mut self) -> io::Result<bool> {
        let new = serde_json::to_vec(&self.data)?;
        if new == self.written { return Ok(false) }
        write_private(&self.path, &new)?;
        self.written = new;
        Ok(true)
    }
}

/// Whole-file replace, readable only by this user. One write and one flush.
pub(crate) fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    use io::Write;
    fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    let tmp = path.with_extension("tmp");
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    fs::rename(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_unknown_proxy_is_never_no_proxy() {
        let c = Connection { proxy: "from-the-future".into(), ..Default::default() };
        assert!(c.route("").proxy.is_some());
        let tor = Connection { proxy: "tor".into(), interface: "wg0".into(), ..Default::default() }.route("pw");
        let p = tor.proxy.unwrap();
        assert_eq!((p.kind, p.host.as_str(), p.port, p.pass.as_str(), tor.interface.as_str()), (rl_net::Kind::Tor, "127.0.0.1", 9050, "", "wg0"));
        assert!(Connection { proxy: "none".into(), ..Default::default() }.route("").is_plain());
    }
    #[test]
    fn round_trip_private_and_survives_damage() {
        let dir = std::env::temp_dir().join(format!("rl-{}", std::process::id()));
        let mut s = Store::open(&dir);
        assert!(s.data.seasonal);
        s.data.seasonal = false;
        s.data.accounts.push(Account { net: Net::STOAT, origin: String::new(), token: "t".into(), name: "dave".into() });
        assert!(s.save().unwrap());
        assert!(!s.save().unwrap(), "an unchanged save must not write");
        assert!(!Store::open(&dir).save().unwrap());
        assert_eq!(Store::open(&dir).data, s.data);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(dir.join("settings.json")).unwrap().permissions()) & 0o777, 0o600);
        fs::write(dir.join("settings.json"), r#"{"noise_suppression":false}"#).unwrap();
        assert_eq!(Store::open(&dir).data.noise, Noise::Off);
        fs::write(dir.join("settings.json"), r#"{"noise_suppression":true}"#).unwrap();
        assert_eq!(Store::open(&dir).data.noise, Noise::default());
        fs::write(dir.join("settings.json"), "{oops").unwrap();
        assert_eq!(Store::open(&dir).data, Settings::default());
        assert!(dir.join("settings.broken.json").exists());
        let _ = fs::remove_dir_all(dir);
    }
}
