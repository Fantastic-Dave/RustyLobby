//! Rusty Lobby: Fluxer and Stoat in one window.

slint::include_modules!();

pub mod app;
mod pics;
mod render;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
use android as platform;
#[cfg(not(target_os = "android"))]
mod desktop;
#[cfg(not(target_os = "android"))]
use desktop as platform;
#[cfg(not(target_os = "android"))]
pub use desktop::harden;
