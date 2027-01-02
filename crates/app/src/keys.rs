//! A key for talking that also works while another program is in front.
//!
//! It isn't a keyboard hook: only the keys chosen in Settings are looked at, only during a call, and nothing is
//! kept or held back from other programs. Anti-cheat software has no reason to mind, and a letter typed
//! elsewhere never gets here. Only while a key is being chosen is every key looked at.

use std::{sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc}, time::{Duration, Instant}};

/// Stops looking when dropped.
pub struct Watch(Arc<AtomicBool>);
impl Drop for Watch { fn drop(&mut self) { self.0.store(false, Relaxed) } }

pub type Act = Box<dyn Fn(bool) + Send>;

/// Calls back when one of these goes down or comes up. One that's down at the end is let go of.
pub fn watch(list: Vec<(u32, Act)>) -> Option<Watch> {
    if list.is_empty() || !everywhere() { return None }
    let on = Arc::new(AtomicBool::new(true));
    let run = on.clone();
    std::thread::spawn(move || {
        let Some(mut b) = Board::new() else { return };
        // A key held since before doesn't count, such as the one that was just being chosen.
        b.read();
        let mut down: Vec<Option<bool>> = list.iter().map(|k| if b.down(k.0) { None } else { Some(false) }).collect();
        while run.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(12));
            if !b.read() { break }
            for ((code, act), was) in list.iter().zip(&mut down) {
                let now = b.down(*code);
                match was { None => if !now { *was = Some(false) }, Some(w) => if *w != now { *was = Some(now); act(now) } }
            }
        }
        for ((_, act), was) in list.iter().zip(&down) { if *was == Some(true) { act(false) } }
    });
    Some(Watch(on))
}

/// The next key or button pressed, with its name. Nothing for Escape or after 15 seconds.
pub fn next(then: impl FnOnce(Option<(u32, String)>) + Send + 'static) -> Option<Watch> {
    if !everywhere() { return None }
    let on = Arc::new(AtomicBool::new(true));
    let run = on.clone();
    std::thread::spawn(move || {
        let Some(mut b) = Board::new() else { return then(None) };
        b.read();
        let mut old = b.all();
        let end = Instant::now() + Duration::from_secs(15);
        while run.load(Relaxed) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(15));
            if !b.read() { break }
            let now = b.all();
            if let Some(k) = now.iter().find(|k| !old.contains(k)) { return then(Some((*k, b.name(*k))).filter(|k| k.1 != "Escape")) }
            old.retain(|k| now.contains(k));
        }
        if run.load(Relaxed) { then(None) }
    });
    Some(Watch(on))
}

#[cfg(windows)]
pub use win::{everywhere, Board};
#[cfg(windows)]
mod win {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyNameTextW, MapVirtualKeyW, MAPVK_VK_TO_VSC_EX};

    pub fn everywhere() -> bool { true }

    pub struct Board;
    impl Board {
        pub fn new() -> Option<Board> { Some(Board) }
        pub fn read(&mut self) -> bool { true }
        // SAFETY: takes a number and gives one back.
        pub fn down(&self, code: u32) -> bool { unsafe { GetAsyncKeyState(code as i32) as u16 & 0x8000 != 0 } }
        /// Without the two mouse buttons everything needs, and the names that mean left or right Shift alike.
        pub fn all(&self) -> Vec<u32> { (4..255).filter(|k| !(0x10..=0x12).contains(k) && self.down(*k)).collect() }
        pub fn name(&self, code: u32) -> String {
            match code { 4 => return "Middle mouse button".into(), 5 => return "Mouse button 4".into(), 6 => return "Mouse button 5".into(), 0x1b => return "Escape".into(), _ => {} }
            let mut b = [0u16; 64];
            // SAFETY: the buffer's own length goes with it.
            let n = unsafe {
                let s = MapVirtualKeyW(code, MAPVK_VK_TO_VSC_EX);
                let more = s & 0xff00 != 0 || matches!(code, 0x21..=0x28 | 0x2d | 0x2e | 0x6f | 0x90);
                GetKeyNameTextW((((s & 0xff) << 16) | ((more as u32) << 24)) as i32, b.as_mut_ptr(), b.len() as i32)
            };
            let t = String::from_utf16_lossy(&b[..n.max(0) as usize]);
            if t.trim().is_empty() { format!("Key {code}") } else { t }
        }
    }
}

#[cfg(target_os = "linux")]
pub use x11::{everywhere, Board};
#[cfg(target_os = "linux")]
mod x11 {
    use x11rb::{connection::Connection, protocol::xproto::{ConnectionExt, KeyButMask}, rust_connection::RustConnection};

    /// Wayland keeps the keys of other programs to itself.
    pub fn everywhere() -> bool {
        let set = |n: &str| std::env::var_os(n).is_some_and(|v| !v.is_empty());
        set("DISPLAY") && !set("WAYLAND_DISPLAY")
    }

    /// Mouse buttons come after every key there can be.
    const MOUSE: u32 = 1000;

    pub struct Board { c: RustConnection, root: u32, keys: [u8; 32], middle: bool }
    impl Board {
        pub fn new() -> Option<Board> {
            let (c, n) = x11rb::connect(None).ok()?;
            let root = c.setup().roots.get(n)?.root;
            Some(Board { c, root, keys: [0; 32], middle: false })
        }
        pub fn read(&mut self) -> bool {
            let Some(k) = self.c.query_keymap().ok().and_then(|r| r.reply().ok()) else { return false };
            self.keys = k.keys;
            let Some(p) = self.c.query_pointer(self.root).ok().and_then(|r| r.reply().ok()) else { return false };
            self.middle = p.mask.contains(KeyButMask::BUTTON2);
            true
        }
        pub fn down(&self, code: u32) -> bool { if code == MOUSE + 2 { self.middle } else { self.keys.get(code as usize / 8).is_some_and(|b| b >> (code % 8) & 1 != 0) } }
        pub fn all(&self) -> Vec<u32> { (8..256).chain([MOUSE + 2]).filter(|k| self.down(*k)).collect() }
        pub fn name(&self, code: u32) -> String {
            if code == MOUSE + 2 { return "Middle mouse button".into() }
            let sym = self.c.get_keyboard_mapping(code as u8, 1).ok().and_then(|r| r.reply().ok()).and_then(|r| r.keysyms.first().copied()).unwrap_or(0);
            match sym {
                0x21..=0xff => char::from_u32(sym).map(|c| c.to_uppercase().to_string()).unwrap_or_default(),
                0x0100_0100..=0x0110_ffff => char::from_u32(sym - 0x0100_0000).map(|c| c.to_uppercase().to_string()).unwrap_or_default(),
                0xffbe..=0xffd5 => format!("F{}", sym - 0xffbd),
                0xffb0..=0xffb9 => format!("Num {}", sym - 0xffb0),
                _ => NAMES.iter().find(|n| n.0 == sym).map_or_else(|| format!("Key {code}"), |n| n.1.into()),
            }
        }
    }

    const NAMES: [(u32, &str); 30] = [
        (0x20, "Space"), (0xff08, "Backspace"), (0xff09, "Tab"), (0xff0d, "Enter"), (0xff13, "Pause"), (0xff14, "Scroll Lock"), (0xff1b, "Escape"), (0xff50, "Home"), (0xff51, "Left"), (0xff52, "Up"),
        (0xff53, "Right"), (0xff54, "Down"), (0xff55, "Page Up"), (0xff56, "Page Down"), (0xff57, "End"), (0xff63, "Insert"), (0xffff, "Delete"), (0xff67, "Menu"), (0xff7f, "Num Lock"), (0xff8d, "Num Enter"),
        (0xffe1, "Left Shift"), (0xffe2, "Right Shift"), (0xffe3, "Left Ctrl"), (0xffe4, "Right Ctrl"), (0xffe5, "Caps Lock"), (0xffe9, "Left Alt"), (0xffea, "Right Alt"), (0xfe03, "AltGr"), (0xffeb, "Left Super"), (0xffec, "Right Super"),
    ];
}
