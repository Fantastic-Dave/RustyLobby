//! What Windows and Linux do for the app.

use rl_core::FilePart;
use slint::ComponentHandle;
use std::{cell::RefCell, path::PathBuf, sync::atomic::{AtomicBool, Ordering}};

/// Windows Credential Manager or the Linux desktop's keyring holds the vault's key.
pub struct Keys;

impl rl_core::vault::KeyStore for Keys {
    fn seal(&self, key: &[u8]) -> Result<Vec<u8>, String> {
        // A name of its own each time, so a failed change never destroys the key still in use.
        let name = format!("vault-{}", rl_core::now_ms());
        secrets::put(&name, key)?;
        Ok(name.into_bytes())
    }
    fn open(&self, sealed: &[u8]) -> Result<zeroize::Zeroizing<Vec<u8>>, String> {
        let name = String::from_utf8_lossy(sealed);
        secrets::get(&name).map(Into::into).map_err(|e| format!("The system's key storage didn't answer: {e}"))
    }
    fn forget(&self, sealed: &[u8]) {
        let _ = secrets::delete(&String::from_utf8_lossy(sealed));
    }
}

#[cfg(windows)]
mod secrets {
    fn entry(name: &str) -> keyring::Result<keyring::Entry> { keyring::Entry::new("Rusty Lobby", name) }
    pub fn put(name: &str, v: &[u8]) -> Result<(), String> { entry(name).and_then(|e| e.set_secret(v)).map_err(|e| e.to_string()) }
    pub fn get(name: &str) -> Result<Vec<u8>, String> { entry(name).and_then(|e| e.get_secret()).map_err(|e| e.to_string()) }
    pub fn delete(name: &str) -> Result<(), String> { entry(name).and_then(|e| e.delete_credential()).map_err(|e| e.to_string()) }
}

#[cfg(not(windows))]
mod secrets {
    use secret_service::{EncryptionType, Error, Item, SecretService};
    use std::{collections::HashMap, future::Future};

    /// What the keyring crate wrote up to 0.5.1, so keys from then are still found.
    fn looks(name: &str) -> HashMap<&str, &str> { HashMap::from([("target", "default"), ("service", "Rusty Lobby"), ("username", name)]) }

    /// On a thread of its own, as this is also called from inside the async runtime.
    fn wait<T: Send>(f: impl Future<Output = Result<T, Error>> + Send) -> Result<T, String> {
        std::thread::scope(|s| s.spawn(|| crate::app::rt().block_on(f)).join()).map_err(|_| "it stopped".to_string())?.map_err(|e| e.to_string())
    }
    // Encrypted on the way, as other programs can listen in on the desktop's message bus.
    async fn open() -> Result<SecretService<'static>, Error> { SecretService::connect(EncryptionType::Dh).await }
    async fn find<'a>(s: &'a SecretService<'_>, name: &str) -> Result<Item<'a>, Error> {
        let mut r = s.search_items(looks(name)).await?;
        if let Some(i) = r.unlocked.pop() { return Ok(i) }
        let i = r.locked.pop().ok_or(Error::NoResult)?;
        i.unlock().await?;
        Ok(i)
    }

    pub fn put(name: &str, v: &[u8]) -> Result<(), String> {
        wait(async {
            let s = open().await?;
            let c = s.get_default_collection().await?;
            if c.is_locked().await? { c.unlock().await? }
            let mut a = looks(name);
            a.insert("application", "rust-keyring");
            c.create_item(&format!("Rusty Lobby, {name}"), a, v, true, "application/octet-stream").await.map(drop)
        })
    }
    pub fn get(name: &str) -> Result<Vec<u8>, String> { wait(async { let s = open().await?; let i = find(&s, name).await?; i.get_secret().await }) }
    pub fn delete(name: &str) -> Result<(), String> { wait(async { let s = open().await?; let i = find(&s, name).await?; i.delete().await }) }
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
    thread_local!(static CLIP: RefCell<Option<arboard::Clipboard>> = const { RefCell::new(None) });
    CLIP.with_borrow_mut(|c| {
        if c.is_none() { *c = arboard::Clipboard::new().ok() }
        if let Some(c) = c { let _ = c.set_text(text); }
    });
}

/// As in `packaging/windows/setup.iss`.
#[cfg(windows)]
const APP_ID: &str = "FantasticDave.RustyLobby";

/// `at`: what a click opens, from [`crate::app::App::address`].
pub fn notify(title: &str, body: &str, at: &str) {
    /// Each one that can be clicked waits on a thread, until it's gone.
    static WAITING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let (t, b, at) = (title.to_string(), body.to_string(), at.to_string());
    std::thread::spawn(move || {
        // Some Linux desktops read notification text as markup.
        let b = if cfg!(windows) { b } else { b.replace('&', "&amp;").replace('<', "&lt;") };
        let mut n = notify_rust::Notification::new();
        n.appname("Rusty Lobby").summary(&t).body(&b);
        // Without the setup program, Windows doesn't know the app and would show nothing under its name.
        #[cfg(windows)]
        if winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).open_subkey(format!(r"Software\Classes\AppUserModelId\{APP_ID}")).is_ok() { n.app_id(APP_ID); }
        let wait = WAITING.load(Ordering::Relaxed) < 20;
        #[cfg(not(windows))]
        if wait { n.action("default", "Open"); }
        let h = match n.show() { Ok(h) => h, Err(e) => return log::warn!("notification: {e}") };
        if !wait { return }
        WAITING.fetch_add(1, Ordering::Relaxed);
        let mut hit = false;
        #[cfg(windows)]
        let _ = h.wait_for_response(|r: &notify_rust::NotificationResponse| hit = r.is_default_action());
        #[cfg(not(windows))]
        h.wait_for_action(|a| hit = a == "default");
        WAITING.fetch_sub(1, Ordering::Relaxed);
        if hit { crate::app::post(move |a| { show(a); if !at.is_empty() { a.open_address(&at) } }) }
    });
}

pub fn pick_files() {
    crate::app::go(async {
        let mut out = vec![];
        for f in rfd::AsyncFileDialog::new().set_title("Attach files").pick_files().await.unwrap_or_default() {
            let name = f.file_name();
            out.push(FilePart { mime: mime_guess::from_path(&name).first_or_octet_stream().to_string(), data: f.read().await.into(), name, ..Default::default() });
        }
        out
    }, |a, files| a.add_files(files));
}

/// Attaches what was copied, if that's a picture or files. Text is left to the text box.
pub fn paste() -> bool {
    let Ok(mut c) = arboard::Clipboard::new() else { return false };
    if let Ok(l) = c.get().file_list() { if !l.is_empty() { take_files(l); return true } }
    // Spreadsheets and the like put a picture next to their text, and the text is what's wanted.
    if c.get_text().is_ok_and(|t| !t.trim().is_empty()) { return false }
    let Ok(i) = c.get_image() else { return false };
    crate::app::go(async move {
        tokio::task::spawn_blocking(move || {
            let i = image::RgbaImage::from_raw(i.width as u32, i.height as u32, i.bytes.into_owned())?;
            let mut png = vec![];
            i.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
            Some(FilePart { name: chrono::Local::now().format("picture %Y-%m-%d %H.%M.%S.png").to_string(), mime: "image/png".into(), data: png.into(), ..Default::default() })
        }).await.ok().flatten()
    }, |a, f| match f { Some(f) => a.add_files(vec![f]), None => a.toast("That picture couldn't be read") });
    true
}

/// Dropped or pasted.
fn take_files(l: Vec<PathBuf>) {
    crate::app::go(async move {
        let (mut out, mut why) = (vec![], None);
        for p in l.into_iter().take(10) {
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
            match tokio::fs::metadata(&p).await {
                Ok(m) if m.is_dir() => why = Some(format!("{name} is a folder. Pack it into a zip first.")),
                Ok(m) if m.len() > crate::pictures::MAX_FILE => why = Some(format!("{name} is too big")),
                _ => match tokio::fs::read(&p).await {
                    Ok(d) => out.push(FilePart { mime: mime_guess::from_path(&name).first_or_octet_stream().to_string(), data: d.into(), name, ..Default::default() }),
                    Err(_) => why = Some(format!("{name} couldn't be read")),
                },
            }
        }
        (out, why)
    }, |a, (f, why)| { if !f.is_empty() { a.add_files(f) } if let Some(w) = why { a.toast(&w) } });
}

/// Asks where to, then writes it there.
pub fn save_file(name: &str, _: &str, data: Vec<u8>) {
    let d = rfd::AsyncFileDialog::new().set_title("Save picture").set_file_name(name);
    crate::app::go(async move {
        let Some(f) = d.save_file().await else { return Ok(false) };
        f.write(&data).await.map(|_| true)
    }, |a, r| match r { Ok(true) => a.toast("Saved"), Ok(false) => {} Err(e) => a.toast(&format!("Couldn't save it: {e}")) });
}

/// Desktops ask for the microphone themselves, or not at all.
pub fn with_mic(then: impl FnOnce(&mut crate::app::App, bool) + 'static) {
    crate::app::later(move |a| then(a, true));
}

pub fn call_started(_: &str) {}
pub fn call_ended() {}
/// Phones would play it next to the ear.
pub fn loudspeaker(_: bool) {}
/// The fingerprint lock is only on phones so far.
pub fn finger_state() -> i32 { 0 }
pub fn finger(_: &[u8], _: bool, _: impl FnOnce(&mut crate::app::App, Result<zeroize::Zeroizing<Vec<u8>>, String>) + 'static) {}
pub fn stay_key(_: &[u8]) {}
pub fn hide_recents(_: bool) {}
pub fn share_stopped() {}
/// Only phones put an app to sleep.
pub fn hold(_: bool) {}

/// Opens a folder in the system's file manager.
pub fn show_files(dir: &std::path::Path, _: &str) {
    let _ = std::fs::create_dir_all(dir);
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer.exe").arg(dir).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
}

/// Android needs consent before capturing; desktops go straight ahead.
pub fn before_share(then: impl FnOnce(&mut crate::app::App, bool) + 'static) {
    crate::app::later(move |a| then(a, true));
}

pub fn background() {}

static VISIBLE: AtomicBool = AtomicBool::new(true);

/// False while the window is closed and only the icon near the clock is left.
pub fn visible() -> bool { VISIBLE.load(Ordering::Relaxed) }

/// Desktops ask for the camera themselves, or not at all.
pub fn before_camera(_: &str, then: impl FnOnce(&mut crate::app::App, bool) + 'static) {
    crate::app::later(move |a| then(a, true));
}
pub fn camera_stopped() {}
pub fn allow_battery() {}

thread_local!(static TRAY: RefCell<Option<crate::Tray>> = const { RefCell::new(None) });

/// Shows or removes the icon near the clock.
pub fn stay(on: bool) {
    TRAY.with_borrow_mut(|t| {
        if !on { *t = None; return }
        if t.is_some() { return }
        match crate::Tray::new() {
            Ok(n) => {
                n.on_open(|| crate::app::later(show));
                n.on_quit(|| { let _ = slint::quit_event_loop(); });
                *t = Some(n);
            }
            Err(e) => log::warn!("tray icon: {e}"),
        }
    });
}

fn show(a: &mut crate::app::App) {
    VISIBLE.store(true, Ordering::Relaxed);
    let _ = a.ui.show();
    a.ui.window().set_minimized(false);
    use slint::winit_030::WinitWindowAccessor;
    a.ui.window().with_winit_window(|w| w.focus_window());
    a.came_back();
}

pub fn ready(ui: &crate::App) {
    {
        use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
        thread_local!(static DROPPED: RefCell<Vec<PathBuf>> = const { RefCell::new(vec![]) });
        // They come one by one, and are taken in together.
        ui.window().on_winit_window_event(|_, e| {
            match e {
                WindowEvent::HoveredFile(_) => crate::app::later(|a| a.ui.set_dropping(a.ui.get_page() == "chat" && a.channel.is_some())),
                WindowEvent::HoveredFileCancelled => crate::app::later(|a| a.ui.set_dropping(false)),
                WindowEvent::DroppedFile(p) => {
                    DROPPED.with_borrow_mut(|d| d.push(p.clone()));
                    crate::app::later(|a| {
                        a.ui.set_dropping(false);
                        let l = DROPPED.take();
                        if !l.is_empty() && !a.covered() { take_files(l) }
                    });
                }
                _ => {}
            }
            EventResult::Propagate
        });
    }
    static TOLD: AtomicBool = AtomicBool::new(false);
    crate::app::later(|a| a.apply_stay());
    ui.window().on_close_requested(|| {
        let mut keep = false;
        crate::app::with(|a| {
            keep = a.store.data.stay;
            if !keep { return }
            VISIBLE.store(false, Ordering::Relaxed);
            a.went_away();
            if !TOLD.swap(true, Ordering::Relaxed) { notify("Rusty Lobby is still running", "Messages keep coming in. Quit it from the icon near the clock, or turn this off in Settings.", "") }
        });
        if !keep { let _ = slint::quit_event_loop(); }
        slint::CloseRequestResponse::HideWindow
    });
}

pub fn run(ui: &crate::App) -> Result<(), slint::PlatformError> {
    // At sign-in only the icon near the clock is wanted, if that's where closing the window leaves the app.
    let mut hide = std::env::args().any(|a| a == "--background");
    crate::app::with(|a| hide &= a.store.data.stay);
    if hide { VISIBLE.store(false, Ordering::Relaxed); crate::app::with(|a| a.check_video()) } else { ui.show()? }
    let r = slint::run_event_loop_until_quit();
    TRAY.with_borrow_mut(|t| *t = None);
    r
}

/// True when this is the only copy running with these files. Otherwise the running one shows its
/// window: two at once would fight over the saved sign-ins, and a hidden one couldn't be found again.
#[cfg(target_os = "linux")]
pub fn only_one() -> bool {
    use std::os::unix::net::{UnixListener, UnixStream};
    // This folder belongs to the user alone, and is in memory. Systems without one use the settings folder.
    let path = match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|d| d.is_dir()) {
        Some(d) => d.join(format!("rusty-lobby-{:08x}.sock", tag())),
        None => { let d = data_dir(); let _ = std::fs::create_dir_all(&d); d.join("running.sock") }
    };
    if UnixStream::connect(&path).is_ok() { return false }
    let _ = std::fs::remove_file(&path);
    if let Ok(l) = UnixListener::bind(&path) {
        std::thread::spawn(move || for c in l.incoming() { if c.is_ok() { crate::app::post(show) } });
    }
    true
}

#[cfg(windows)]
fn main_name() -> Vec<u16> { format!("Local\\RustyLobby-{:08x}\0", tag()).encode_utf16().collect() }

#[cfg(windows)]
pub fn only_one() -> bool {
    use windows_sys::Win32::{Foundation::{GetLastError, ERROR_ALREADY_EXISTS}, System::Threading::{CreateEventW, SetEvent, WaitForSingleObject, INFINITE}};
    let name = main_name();
    // SAFETY: the name ends in a zero, and the handle lives as long as the process.
    unsafe {
        let e = CreateEventW(std::ptr::null(), 0, 0, name.as_ptr());
        if e.is_null() { return true }
        if GetLastError() == ERROR_ALREADY_EXISTS { SetEvent(e); return false }
        let e = e as usize;
        std::thread::spawn(move || while WaitForSingleObject(e as _, INFINITE) == 0 { crate::app::post(show) });
        let q = CreateEventW(std::ptr::null(), 0, 0, quit_name().as_ptr()) as usize;
        if q != 0 { std::thread::spawn(move || while WaitForSingleObject(q as _, INFINITE) == 0 { crate::app::post(|_| { let _ = slint::quit_event_loop(); }) }); }
    }
    true
}

#[cfg(windows)]
fn quit_name() -> Vec<u16> { format!("Local\\RustyLobby-{:08x}-quit\0", tag()).encode_utf16().collect() }

#[cfg(windows)]
fn event_exists(name: &[u16]) -> bool {
    use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE}};
    // SAFETY: the name ends in a zero.
    unsafe { let e = OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()); !e.is_null() && { CloseHandle(e); true } }
}

/// Asks the running copy to save and close, and waits until it has. False when it's still there.
#[cfg(windows)]
pub fn quit_running() -> bool {
    use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::{OpenEventW, SetEvent, EVENT_MODIFY_STATE}};
    let main = main_name();
    for _ in 0..75 {
        if !event_exists(&main) {
            // Its file is let go of a moment after the rest.
            std::thread::sleep(std::time::Duration::from_millis(500));
            return true;
        }
        // Again each time: one that has only just started may not be listening yet.
        // SAFETY: the name ends in a zero.
        unsafe { let e = OpenEventW(EVENT_MODIFY_STATE, 0, quit_name().as_ptr()); if !e.is_null() { SetEvent(e); CloseHandle(e); } }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    false
}
#[cfg(not(windows))]
pub fn quit_running() -> bool { eprintln!("--quit is only for Windows"); false }

/// Deletes the sign-ins with their key, the settings, and the plugins with what they keep.
pub fn forget_everything() -> bool {
    #[cfg(windows)]
    if event_exists(&main_name()) { return false }
    #[cfg(not(windows))]
    if !only_one() { return false }
    let d = data_dir();
    rl_core::vault::Vault::new(&d).erase(&Keys);
    let gone = |r: std::io::Result<()>| r.map_or_else(|e| e.kind() == std::io::ErrorKind::NotFound, |_| true);
    let ok = ["vault.json", "settings.json", "settings.broken.json"].iter().fold(true, |ok, f| gone(std::fs::remove_file(d.join(f))) && ok);
    let ok = gone(std::fs::remove_dir_all(d.join("plugins"))) && ok;
    // Only when nothing else is in it.
    let _ = std::fs::remove_dir(&d);
    ok
}

/// Tells separate data folders apart.
fn tag() -> u32 { data_dir().to_string_lossy().bytes().fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193)) }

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
