// SPDX-License-Identifier: GPL-3.0-or-later
//
// The one channel the application listens on. The keyboard hook, the tray, the
// window and download/update threads all feed it; the core loop is the only
// reader, so the state machine lives in exactly one place.

use std::sync::Arc;
use std::time::Instant;

use crate::ai_polish::{AiActivityEntry, AiActivityStats, AiPolishConfig};
use crate::config::{DeliveryMode, ThemeMode};
use crate::history::{HistoryEntry, WeeklyStats};
use crate::polish::{AppCategory, SnippetRule, StyleMap, VocabRule, WritingStyle};

/// One state transition of the push-to-talk / hands-free gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ptt {
    /// Shortcut pressed: start a new recording session.
    Down,
    /// Hook generation shared by both taps until Escape or dispatch.
    Offline(u64),
    Prefix,
    Switch(crate::translation::Switch),
    BlockedSelector,
    /// Short tap released at the exact hook-edge timestamp: buffer gap audio
    /// for 350 ms pending possible double-tap.
    PendingGap(Instant),
    /// Second tap arrived within 350 ms: flush gap audio and latch Hands-Free mode.
    HandsFree,
    /// Finish recording normally at the exact hook-edge timestamp and decode
    /// (`PendingGap` expiry discards gap audio).
    Up(Instant),
    /// Interrupted hold or `Esc`: immediately stop capture and discard without decoding.
    Cancel,
}

/// What the settings/onboarding window shows and hands back.
#[derive(Clone, Debug)]
pub struct Settings {
    pub device: Option<String>,
    pub chord: String,
    /// Live preview on (`realtime`) or off (`release`).
    pub live: bool,
    pub autostart: bool,
    pub hands_free_double_tap: bool,
    pub delivery_mode: DeliveryMode,
    pub sound_cues: bool,
    pub latinize_english_terms: bool,
    /// Optional Custom AI Polish settings (Windows Settings dialog applies these too).
    pub ai_polish: Option<AiPolishConfig>,
    #[cfg(windows)]
    pub translation: crate::translation::TranslationConfig,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmartRule {
    Vocabulary,
    Snippet,
}

impl SmartRule {
    pub fn command(self, spoken: &str, written: &str) -> Option<Cmd> {
        if spoken.trim().is_empty() || written.trim().is_empty() {
            return None;
        }
        let spoken = spoken.trim().to_owned();
        Some(match self {
            Self::Vocabulary => Cmd::AddVocab { from: spoken, to: written.trim().to_owned() },
            Self::Snippet => Cmd::AddSnippet {
                trigger: spoken,
                expansion: written.replace("\r\n", "\n"),
            },
        })
    }
}

pub fn shortcut_changed(loaded: &mut Option<String>, saved: &str) -> bool {
    if loaded.as_deref() == Some(saved) {
        return false;
    }
    *loaded = Some(saved.to_owned());
    true
}

/// Something the user asked for in the window, the tray menu or the settings dialog.
#[derive(Clone, Debug)]
pub enum Cmd {
    OpenOffline,
    OpenTranslations,
    SaveTranslations(u64, crate::translation::TranslationConfig),
    RetryTranslation,
    Quit,
    ToggleAutostart,
    ToggleLive,
    OpenSettings,
    OpenAiSettings,
    #[cfg(windows)]
    OpenSmartRule(SmartRule),
    OpenHome,
    OpenLanguages,
    OpenHistory,
    #[cfg(not(windows))]
    ApplySettings(Box<Settings>),
    #[cfg(windows)]
    ApplySettings { device: Option<String>, chord: String },
    DownloadPack(String),
    RemovePack(String),
    RecheckPermissions,
    // --- Walkie v0.2 commands ---
    CopyText(String),
    CopyLast,
    DeleteHistory(u64),
    ClearHistory,
    SetHistoryPolicy {
        enabled: bool,
        store_raw: bool,
        retention_days: u32,
    },
    SetLatinize(bool),
    ToggleVocabPack(String),
    AddVocab {
        from: String,
        to: String,
    },
    RemoveVocab(usize),
    AddSnippet {
        trigger: String,
        expansion: String,
    },
    RemoveSnippet(usize),
    SetAppStyle {
        category: AppCategory,
        style: WritingStyle,
    },
    SetLangMode(String),
    SetTheme(ThemeMode),
    SetActiveIconColor(String),
    SetMicrophone(Option<String>),
    /// List the input devices again: one may have been plugged in since launch.
    RefreshDevices,
    SetShortcutAndDevice {
        chord: String,
        device: Option<String>,
    },
    SetDeliveryMode(DeliveryMode),
    SetHandsFree(bool),
    SetSoundCues(bool),
    SaveAiPolish {
        config: Box<AiPolishConfig>,
        /// If `Some(non_empty)`, saves the key into the OS secure store.
        api_key_update: Option<String>,
        clear_api_key: bool,
    },
    TestAiPolish {
        config: Box<AiPolishConfig>,
        /// Optional unsaved draft API key to test before saving.
        draft_api_key: Option<String>,
    },
    ClearAiActivity,
    CheckUpdates,
    CheckModelUpdates,
    UpdateModels,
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
    /// Optional permission warning (macOS Microphone / Accessibility).
    pub permission_note: Option<String>,

    // --- Walkie v0.2 rich view fields ---
    pub history: Arc<Vec<Arc<HistoryEntry>>>,
    pub weekly: WeeklyStats,
    pub history_enabled: bool,
    pub store_raw_text: bool,
    pub retention_days: u32,
    pub latinize_english_terms: bool,
    pub enabled_vocab_packs: Vec<String>,
    pub custom_vocab: Vec<VocabRule>,
    pub snippets: Vec<SnippetRule>,
    pub styles: StyleMap,
    pub ai_polish: AiPolishConfig,
    pub translation: crate::translation::TranslationConfig,
    pub translation_enabled: bool,
    pub voice_outputs: Vec<crate::translation::OutputRow>,
    pub onboarding_done: bool,
    pub ai_has_saved_key: bool,
    pub ai_test_status: Option<String>,
    pub ai_activity: Vec<AiActivityEntry>,
    pub ai_activity_stats: AiActivityStats,
    pub lang_mode: String,
    pub theme: ThemeMode,
    pub active_icon_color: String,
    pub delivery_mode: DeliveryMode,
    pub hands_free_double_tap: bool,
    pub sound_cues: bool,
    pub update_status: Option<String>,
    pub updated_builtins: Vec<String>,
    pub model_update_status: Option<String>,
    pub model_updates_ready: usize,
    pub model_updating: bool,
    pub device: Option<String>,
    pub devices: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum Event {
    #[cfg(any(windows, target_os = "macos"))]
    Offline(crate::offline::Action),
    SelectProfile(crate::translation::Switch),
    Ptt(Ptt),
    Cmd(Cmd),
    /// A pack download: file, bytes so far, total (0 when the server did not say).
    Progress {
        file: String,
        got: u64,
        total: u64,
    },
    /// A pack download ended. `error` is `None` when the file is installed.
    Installed {
        file: String,
        error: Option<String>,
    },
    /// Result of an on-demand GitHub Releases update check.
    UpdateChecked(Result<crate::update::UpdateCheck, String>),
    /// Result of an on-demand GitHub `dkaraush/tinyasr` model update check.
    ModelUpdatesChecked(Result<crate::langs::ModelUpdateReport, String>),
    /// Download progress while updating one or more speech models.
    ModelUpdateProgress {
        index: usize,
        total: usize,
        file: String,
        got: u64,
        bytes_total: u64,
    },
    /// Verified model updates ended: the files that were replaced (also when a
    /// later one failed), and the failure.
    ModelsUpdated { files: Vec<String>, error: Option<String> },
    /// Result of an interactive "Test Connection" check for Custom AI Polish.
    AiTested(Result<String, String>),
    /// AI Polish answered for the dictation with this id.
    Polished(u64, Result<String, String>),
    Translated(u64, Result<String, String>),
    ExpireTranslation(u64),
    DevicesLoaded(Vec<String>),
}

impl From<Ptt> for Event {
    fn from(value: Ptt) -> Event {
        Event::Ptt(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_refresh_preserves_edits_until_saved_value_changes() {
        let mut loaded = None;
        assert!(shortcut_changed(&mut loaded, "Fn"));
        assert!(!shortcut_changed(&mut loaded, "Fn"));
        assert!(shortcut_changed(&mut loaded, "F8"));
        assert!(!shortcut_changed(&mut loaded, "F8"));
    }

    #[test]
    fn smart_text_requires_both_fields_and_routes_unicode_rules() {
        for kind in [SmartRule::Vocabulary, SmartRule::Snippet] {
            assert!(kind.command("  ", "text").is_none());
            assert!(kind.command("word", "\r\n").is_none());
        }
        assert!(matches!(SmartRule::Vocabulary.command("  گیت هاب ", "GitHub"),
            Some(Cmd::AddVocab { from, to }) if from == "گیت هاب" && to == "GitHub"));
        assert!(matches!(SmartRule::Snippet.command("امضا", "با احترام\r\nAmin"),
            Some(Cmd::AddSnippet { trigger, expansion }) if trigger == "امضا" && expansion == "با احترام\nAmin"));
    }
}
