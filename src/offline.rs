// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline profiles and selected-text translation. Only preferences go to disk.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub enabled: bool,
    pub shortcut: String,
    pub favorites: Vec<String>,
    pub recent: Vec<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            enabled: false,
            shortcut: if cfg!(target_os = "macos") {
                "Ctrl+Opt+T"
            } else {
                "Ctrl+Alt+T"
            }
            .into(),
            favorites: vec![],
            recent: vec![],
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub(crate) mod picker;
#[cfg(any(windows, target_os = "macos"))]
pub mod replacement;
#[cfg(any(windows, target_os = "macos"))]
mod workflow;
#[cfg(any(windows, target_os = "macos"))]
pub use workflow::*;
#[cfg(windows)]
#[path = "offline/windows.rs"]
mod settings;
#[cfg(target_os = "macos")]
#[path = "offline/mac.rs"]
mod settings;
