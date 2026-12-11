// SPDX-License-Identifier: GPL-3.0-or-later
//
// The one channel the application listens on. The keyboard hook, the tray, the
// window and a download thread all feed it; the main loop is the only reader, so
// the state machine lives in exactly one place (§4.1: the UI thread owns AppState).
//
// Keeping the window and the settings dialog on this channel is what lets changes
// take effect without a restart: a new shortcut or a different microphone is a
// `Cmd` the loop applies to the config the next utterance is built from.
//
// A download reports twice: `Progress` while it runs, so the button can count,
// and `Installed` when it ends, with the error if it failed. Neither touches the
// screen directly — the loop decides what the window shows.

/// One state transition of the push-to-talk chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ptt {
    Down,
    Up,
    /// Interrupted hold (tap timeout, Secure Event Input, permission loss, quit):
    /// stop recording and discard without injecting text.
    Cancel,
}

/// What the settings window shows and hands back. `device` is the microphone
/// picker's choice, `None` for the system default; `chord` is in config form
/// (`ctrl+alt+d`), so what the window returns is what the file gets.
#[derive(Clone, Debug)]
pub struct Settings {
    pub device: Option<String>,
    pub chord: String,
    /// Live preview on (`realtime`) or off (`release`).
    pub live: bool,
    pub autostart: bool,
}

/// Something the user asked for in the window, the tray menu or the settings
/// dialog.
#[derive(Clone, Debug)]
pub enum Cmd {
    Quit,
    /// Flip the HKCU autostart value.
    ToggleAutostart,
    /// Flip between the live preview and typing on release only.
    ToggleLive,
    /// Show the settings window.
    OpenSettings,
    /// Show the window.
    OpenHome,
    /// Show the window on its language list.
    OpenLanguages,
    /// Everything the settings window was set to, when it was closed with OK.
    ApplySettings(Box<Settings>),
    /// Download and install a model pack by its file name.
    DownloadPack(String),
    /// Delete an installed pack from the user's folder.
    RemovePack(String),
    /// Re-check OS permissions (macOS Microphone / Accessibility) and refresh UI.
    RecheckPermissions,
}

/// One completed utterance row shown in the Home/Log UI.
#[derive(Clone, Debug)]
pub struct LogRow {
    pub lang: String,
    pub words: usize,
    pub spoke_s: f64,
    pub wrote_ms: f64,
    pub ok: bool,
}

/// Immutable snapshot of application state rendered by the Home window.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub status: String,
    pub detail: String,
    pub chord: String,
    pub live: bool,
    pub autostart: bool,
    pub detecting: bool,
    pub installed: Vec<String>,
    /// Packs residing in the user-writable folder that can be removed.
    pub removable: Vec<String>,
    pub download: Option<(String, u64, u64)>,
    pub log: Vec<LogRow>,
    /// Optional permission warning (macOS Microphone / Accessibility).
    pub permission_note: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Event {
    Ptt(Ptt),
    Cmd(Cmd),
    /// A pack download: file, bytes so far, total (0 when the server did not say).
    Progress { file: String, got: u64, total: u64 },
    /// A pack download ended. `error` is `None` when the file is installed.
    Installed { file: String, error: Option<String> },
}

impl From<Ptt> for Event {
    fn from(value: Ptt) -> Event {
        Event::Ptt(value)
    }
}
