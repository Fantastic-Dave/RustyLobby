//! Rusty Lobby: Fluxer and Stoat in one window.

slint::include_modules!();

pub mod app;
mod calls;
mod fonts;
mod pics;
mod render;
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
pub use desktop::{harden, only_one};
