// SPDX-License-Identifier: GPL-3.0-or-later
//
// Platform pieces: Win32 on Windows (`hotkey`, `inject`, `tray`, `indicator`,
// `overlay`, `home`, `settings`, `autostart`, `icon`, `surface`) and native
// AppKit/CoreGraphics on macOS (`macos`). `png` is shared by both platforms.

#[cfg(any(windows, target_os = "macos"))]
pub mod png;

/// Embedded static Vazirmatn Regular TTF (SIL OFL 1.1) for crisp Persian/Arabic
/// typography on both macOS and Windows with zero external font installation.
#[cfg(any(windows, target_os = "macos"))]
pub const VAZIRMATN_TTF: &[u8] = include_bytes!("../../assets/fonts/Vazirmatn-Regular.ttf");

#[cfg(windows)]
pub mod autostart;
#[cfg(windows)]
pub mod home;
#[cfg(windows)]
pub mod hotkey;
#[cfg(windows)]
pub mod icon;
#[cfg(windows)]
pub mod indicator;
#[cfg(windows)]
pub mod inject;
#[cfg(windows)]
pub mod overlay;
#[cfg(windows)]
pub mod settings;
#[cfg(windows)]
pub mod sound;
#[cfg(windows)]
pub mod surface;
#[cfg(windows)]
pub mod tray;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(target_os = "macos")]
pub use macos::http::http_get;
