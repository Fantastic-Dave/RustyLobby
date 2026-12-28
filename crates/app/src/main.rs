#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(target_os = "android"))]
fn main() {
    rusty_lobby::harden();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,libwebrtc=off")).init();
    // For the Windows setup program.
    match std::env::args().nth(1).as_deref() {
        Some("--quit") => std::process::exit(!rusty_lobby::quit_running() as i32),
        Some("--forget") => std::process::exit(!rusty_lobby::forget_everything() as i32),
        _ => {}
    }
    if !rusty_lobby::only_one() { return }
    if let Err(e) = rusty_lobby::app::run() {
        eprintln!("Rusty Lobby couldn't open its window: {e}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "android")]
fn main() {}
