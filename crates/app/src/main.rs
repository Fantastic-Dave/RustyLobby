#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(target_os = "android"))]
fn main() {
    rusty_lobby::harden();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,libwebrtc=off")).init();
    if !rusty_lobby::only_one() { return }
    if let Err(e) = rusty_lobby::app::run() {
        eprintln!("Rusty Lobby couldn't open its window: {e}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "android")]
fn main() {}
