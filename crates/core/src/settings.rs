//! What is kept between runs. Tokens sit in the app's private folder, readable only by this user.

use crate::{model::Net, theme::Season};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::{Path, PathBuf}};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Account {
    pub net: Net,
    /// Empty for the public service.
    #[serde(default)]
    pub origin: String,
    pub token: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub accounts: Vec<Account>,
    pub theme: String,
    /// Seasonal looks switch themselves on and off by date unless this is off.
    pub seasonal: bool,
    /// Falling snow and the like, on top of the seasonal colours.
    pub seasonal_effects: bool,
    /// Holds one season on screen regardless of the date.
    pub season_preview: Option<Season>,
    pub load_images: bool,
    pub notifications: bool,
    pub font_scale: f32,
    pub noise_suppression: bool,
    pub echo_cancellation: bool,
    pub auto_gain: bool,
    pub mic: String,
    pub speaker: String,
    pub share_fps: u32,
    pub share_height: u32,
    pub share_audio: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { accounts: vec![], theme: "dark".into(), seasonal: true, seasonal_effects: true, season_preview: None, load_images: true, notifications: true, font_scale: 1.0, noise_suppression: true, echo_cancellation: true, auto_gain: true, mic: String::new(), speaker: String::new(), share_fps: 30, share_height: 1080, share_audio: true }
    }
}

pub struct Store {
    path: PathBuf,
    pub data: Settings,
}

impl Store {
    pub fn open(dir: &Path) -> Self {
        let path = dir.join("settings.json");
        let data = match fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                // Keep the unreadable file: it may hold sign-ins worth rescuing.
                log::error!("settings unreadable: {e}");
                let _ = fs::rename(&path, dir.join("settings.broken.json"));
                Settings::default()
            }),
            Err(_) => Settings::default(),
        };
        Store { path, data }
    }

    pub fn save(&self) -> io::Result<()> {
        use io::Write;
        fs::create_dir_all(self.path.parent().unwrap_or(Path::new(".")))?;
        let tmp = self.path.with_extension("tmp");
        let mut o = fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let mut f = o.open(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(&self.data)?)?;
        f.sync_all()?;
        fs::rename(tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_private_and_survives_damage() {
        let dir = std::env::temp_dir().join(format!("rl-{}", std::process::id()));
        let mut s = Store::open(&dir);
        assert!(s.data.seasonal);
        s.data.seasonal = false;
        s.data.accounts.push(Account { net: Net::Stoat, origin: String::new(), token: "t".into(), name: "dave".into() });
        s.save().unwrap();
        assert_eq!(Store::open(&dir).data, s.data);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(dir.join("settings.json")).unwrap().permissions()) & 0o777, 0o600);
        fs::write(dir.join("settings.json"), "{oops").unwrap();
        assert_eq!(Store::open(&dir).data, Settings::default());
        assert!(dir.join("settings.broken.json").exists());
        let _ = fs::remove_dir_all(dir);
    }
}
