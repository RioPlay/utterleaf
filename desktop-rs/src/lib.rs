//! Shared core library for `utterleaf-rs` (windowless GUI app) and `utterleaf-rs-cli` (console CLI).

#[cfg(windows)]
pub mod app;
#[cfg(windows)]
pub mod audio;
#[cfg(windows)]
pub mod beep;
pub mod config;
#[cfg(any(target_os = "macos", test))]
pub mod dictation;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
mod verified_model;
#[cfg(windows)]
pub mod download;
#[cfg(windows)]
pub mod hotkey;
#[cfg(windows)]
pub mod inject;
pub mod ort;
#[cfg(windows)]
pub mod pill;
pub mod polish;
#[cfg(windows)]
pub mod settings_ui;
pub mod streaming;
#[cfg(windows)]
pub mod tray;
#[cfg(windows)]
pub mod win32;
pub mod file_transcription;
pub mod wav;
