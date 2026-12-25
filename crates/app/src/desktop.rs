//! What Windows and Linux do for the app.

use rl_core::FilePart;
use std::path::PathBuf;

/// Windows Credential Manager or the Linux desktop's keyring holds the vault's key.
pub struct Keys;

impl rl_core::vault::KeyStore for Keys {
    fn seal(&self, key: &[u8]) -> Result<Vec<u8>, String> {
        // A name of its own each time, so a failed change never destroys the key still in use.
        let name = format!("vault-{}", rl_core::now_ms());
        keyring::Entry::new("Rusty Lobby", &name).and_then(|e| e.set_secret(key)).map_err(|e| e.to_string())?;
        Ok(name.into_bytes())
    }
    fn open(&self, sealed: &[u8]) -> Result<zeroize::Zeroizing<Vec<u8>>, String> {
        let name = String::from_utf8_lossy(sealed);
        keyring::Entry::new("Rusty Lobby", &name).and_then(|e| e.get_secret()).map(Into::into).map_err(|e| format!("The system's key storage didn't answer: {e}"))
    }
    fn forget(&self, sealed: &[u8]) {
        if let Ok(e) = keyring::Entry::new("Rusty Lobby", &String::from_utf8_lossy(sealed)) { let _ = e.delete_credential(); }
    }
}

/// Runs before anything else in the process.
pub fn harden() {
    // A crash dump would hold decrypted sign-ins.
    #[cfg(target_os = "linux")]
    unsafe { libc::setrlimit(libc::RLIMIT_CORE, &libc::rlimit { rlim_cur: 0, rlim_max: 0 }); }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::{LibraryLoader::*, Threading::*};
        // The app is often run from Downloads, where a planted DLL would otherwise be loaded.
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_USER_DIRS);
        SetDllDirectoryW([0u16].as_ptr());
        // No libraries from network shares or from files marked as low trust. Bits 0, 1 and 2.
        let images: u32 = 0b111;
        SetProcessMitigationPolicy(ProcessImageLoadPolicy, (&images as *const u32).cast(), 4);
        // No injection through old extension points such as AppInit_DLLs and window hooks from other apps.
        let points: u32 = 1;
        SetProcessMitigationPolicy(ProcessExtensionPointDisablePolicy, (&points as *const u32).cast(), 4);
    }
}

pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RUSTY_LOBBY_DATA") { return d.into() }
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    base.unwrap_or_default().join("rusty-lobby")
}

pub fn open_url(url: &str) {
    let _ = webbrowser::open(url);
}

pub fn copy(text: &str) {
    // Linux clipboards belong to the running program, so it has to stay alive.
    use std::cell::RefCell;
    thread_local!(static CLIP: RefCell<Option<arboard::Clipboard>> = const { RefCell::new(None) });
    CLIP.with_borrow_mut(|c| {
        if c.is_none() { *c = arboard::Clipboard::new().ok() }
        if let Some(c) = c { let _ = c.set_text(text); }
    });
}

pub fn notify(title: &str, body: &str) {
    let (t, b) = (title.to_string(), body.to_string());
    std::thread::spawn(move || {
        // Some Linux desktops read notification text as markup.
        let b = if cfg!(windows) { b } else { b.replace('&', "&amp;").replace('<', "&lt;") };
        let _ = notify_rust::Notification::new().appname("Rusty Lobby").summary(&t).body(&b).show();
    });
}

pub fn pick_files() {
    crate::app::go(async {
        let mut out = vec![];
        for f in rfd::AsyncFileDialog::new().set_title("Attach files").pick_files().await.unwrap_or_default() {
            let name = f.file_name();
            out.push(FilePart { mime: mime_guess::from_path(&name).first_or_octet_stream().to_string(), data: f.read().await, name });
        }
        out
    }, |a, files| a.add_files(files));
}

/// Desktops ask for the microphone themselves, or not at all.
pub fn with_mic(then: impl FnOnce(&mut crate::app::App, bool) + 'static) {
    crate::app::later(move |a| then(a, true));
}

pub fn call_started(_: &str) {}
pub fn call_ended() {}
pub fn share_stopped() {}

/// Android needs consent before capturing; desktops go straight ahead.
pub fn before_share(then: impl FnOnce(&mut crate::app::App, bool) + 'static) {
    crate::app::later(move |a| then(a, true));
}

pub fn background() {}

pub fn visible() -> bool { true }

#[cfg(test)]
mod tests {
    use rl_core::vault::KeyStore;

    /// Needs a signed-in desktop: `cargo test -- --ignored system_keys`.
    #[test]
    #[ignore]
    fn system_keys() {
        let sealed = super::Keys.seal(&[0, 255, 7, 10]).unwrap();
        assert_eq!(*super::Keys.open(&sealed).unwrap(), [0, 255, 7, 10]);
        super::Keys.forget(&sealed);
        assert!(super::Keys.open(&sealed).is_err());
    }
}
