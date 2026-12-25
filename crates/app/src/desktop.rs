//! What Windows and Linux do for the app.

use rl_core::FilePart;
use std::path::PathBuf;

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
