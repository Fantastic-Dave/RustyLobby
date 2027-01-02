//! Rusty Lobby: Fluxer, Stoat and whatever plugins add, in one window.

slint::include_modules!();

pub mod app;
mod calls;
mod everyday;
#[cfg(not(target_os = "android"))]
mod keys;
mod fonts;
mod network;
mod pics;
mod pictures;
mod plugins;
mod render;
mod talk;
#[cfg(any(target_os = "android", test))]
mod zip;
#[cfg(any(target_os = "android", test))]
mod watch;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
use android as platform;
#[cfg(not(target_os = "android"))]
mod desktop;
#[cfg(not(target_os = "android"))]
use desktop as platform;
#[cfg(not(target_os = "android"))]
pub use desktop::{forget_everything, harden, only_one, quit_running};
