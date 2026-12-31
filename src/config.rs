// SPDX-License-Identifier: GPL-3.0-or-later
//
// The config file: one JSON object under the platform app-data folder
// (`%APPDATA%\Walkie\config.json` on Windows,
// `~/Library/Application Support/Walkie/config.json` on macOS).
//
// The language is no longer a setting. A person speaks the language they are
// speaking, and the audio says which one it was; what the file remembers is the
// model that wrote the last sentence, so the next hold starts there and a switch
// is only needed when the language changes.
//
// A corrupt file is never fatal: it is moved aside to `config.bad.json`, defaults
// are used, and the caller is told once.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::ai_polish::AiPolishConfig;
use crate::polish::{self, SnippetRule, StyleMap, VocabRule};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryMode {
    /// Direct Unicode keystrokes (default; never touches clipboard).
    #[default]
    DirectType,
    /// Opt-in clipboard paste (`Cmd+V` / `Ctrl+V`); refuses to overwrite rich
    /// non-text clipboard items (falls back to direct typing instead).
    ClipboardPaste,
}

impl DeliveryMode {
    pub fn label(self) -> &'static str {
        match self {
            DeliveryMode::DirectType => "Direct typing (default)",
            DeliveryMode::ClipboardPaste => "Clipboard paste (plain-text safe)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::System => "System",
            ThemeMode::Light => "Light",
            ThemeMode::Dark => "Dark",
        }
    }
}

/// Brand Teal color matching `assets/tray/TrayIdle.png` (`#16AA99`).
pub const WALKIE_TEAL_RGB: (u8, u8, u8) = (0x16, 0xAA, 0x99);

/// Curated active tray icon color presets (`(label, config_value, swatch_rgb)`).
/// `None` means dynamically follow the operating system's accent color.
pub const ACTIVE_ICON_PRESETS: &[(&str, &str, Option<(u8, u8, u8)>)] = &[
    ("System", "system", None),
    ("Blue", "#2563EB", Some((0x25, 0x63, 0xEB))),
    ("Emerald", "#10B981", Some((0x10, 0xB9, 0x81))),
    ("Amber", "#F59E0B", Some((0xF5, 0x9E, 0x0B))),
    ("Coral", "#EF4444", Some((0xEF, 0x44, 0x44))),
    ("Purple", "#8B5CF6", Some((0x8B, 0x5C, 0xF6))),
    ("White", "#F8FAFC", Some((0xF8, 0xFA, 0xFC))),
];

pub fn parse_hex_rgb(value: &str) -> Option<(u8, u8, u8)> {
    let hex = value.trim().strip_prefix('#').unwrap_or(value.trim());
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some((r, g, b))
}

pub fn normalize_active_icon_color(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("system") {
        return String::from("system");
    }
    if let Some((r, g, b)) = parse_hex_rgb(trimmed) {
        return format!("#{r:02X}{g:02X}{b:02X}");
    }
    String::from("system")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The model file the last sentence was written with (`en-fa.tzf`, `zh.tzf`).
    /// `None` until something has been said, or when that file is gone.
    pub start_pack: Option<String>,
    pub chord: String,
    /// Input device picked by part of its name; `None` is the system default.
    pub device: Option<String>,
    pub beam: usize,
    pub blocks_ms: usize,
    /// 0 means "decide from the core count".
    pub threads: usize,
    pub max_hold_s: f64,
    /// `"realtime"`: draw the live preview while the chord is held.
    /// `"release"`: nothing on screen until the text is typed.
    pub mode: String,
    /// Trailing space after the committed text (§8.5, default on for prose).
    pub trailing_space: bool,
    /// Mirror of the OS login-item value; the OS registry/service is the source of truth.
    pub autostart: bool,
    /// Set to `true` only after the user explicitly confirms or records their
    /// shortcut during first-run setup; preserved across `--background` launches.
    pub onboarding_done: bool,

    // --- Walkie v0.2 settings (all defaulted for v0.1 backwards compatibility) ---
    /// Double-tap the shortcut within 350 ms to latch Hands-Free recording.
    pub hands_free_double_tap: bool,
    /// How committed text is delivered (`direct_type` default, `clipboard_paste` opt-in).
    pub delivery_mode: DeliveryMode,
    /// Subtle non-blocking sound cues on Start / Stop / Hands-Free / Cancel.
    pub sound_cues: bool,
    /// Window theme (`system` | `light` | `dark`).
    pub theme: ThemeMode,
    /// Tray / menu bar icon color while recording (`"system"` for OS accent, or `"#RRGGBB"`).
    pub active_icon_color: String,
    /// `"auto"` (automatic via tinylid) or a specific installed language code (`"fa"`, `"en"`, ...).
    pub lang_mode: String,
    /// Master switch: convert known English tech terms & proper nouns into Latin script.
    pub latinize_english_terms: bool,
    /// Enabled built-in vocabulary pack IDs (`ai`, `dev`, `apps`, `loanwords`).
    pub enabled_vocab_packs: Vec<String>,
    /// User-defined vocabulary overrides (higher priority than built-in packs).
    pub custom_vocab: Vec<VocabRule>,
    /// User-defined voice snippets / macros (highest priority).
    pub snippets: Vec<SnippetRule>,
    /// Per-app-category writing styles (`AsSpoken`, `Clean`, `Formal`).
    pub styles: StyleMap,
    /// Strictly opt-in AI polish configuration (default OFF; env var key only).
    pub ai_polish: AiPolishConfig,
    pub offline: crate::offline::Preferences,
    pub translation: crate::translation::TranslationConfig,
    /// Opt-in local disk history (`history.json` in non-roaming local app data).
    /// Defaults to `false` so upgrading users never silently persist transcripts.
    pub history_enabled: bool,
    /// Whether to also store pre-polish `raw_text` alongside `final_text` (default `false`).
    pub store_raw_text: bool,
    /// Number of days to retain persisted history (`0` = keep until manually deleted).
    pub history_retention_days: u32,
}

pub fn default_chord() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "ctrl+opt+d"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "ctrl+alt+d"
    }
}

impl Default for Config {
    fn default() -> Config {
        Config {
            start_pack: None,
            chord: String::from(default_chord()),
            device: None,
            beam: 4,
            blocks_ms: 20,
            threads: 0,
            max_hold_s: 180.0,
            mode: String::from("realtime"),
            trailing_space: true,
            autostart: false,
            onboarding_done: false,
            hands_free_double_tap: true,
            delivery_mode: DeliveryMode::DirectType,
            sound_cues: true,
            theme: ThemeMode::System,
            active_icon_color: String::from("system"),
            lang_mode: String::from("auto"),
            latinize_english_terms: true,
            enabled_vocab_packs: polish::default_vocab_packs(),
            custom_vocab: Vec::new(),
            snippets: Vec::new(),
            styles: StyleMap::default(),
            ai_polish: AiPolishConfig::default(),
            offline: Default::default(),
            translation: Default::default(),
            history_enabled: false,
            store_raw_text: false,
            history_retention_days: 0,
        }
    }
}

impl Config {
    pub fn with_shortcut(&self, chord: String, device: Option<String>) -> Self {
        Self { chord, device, onboarding_done: true, ..self.clone() }
    }

    /// Live preview on (the `realtime` mode) or off (the `release` mode).
    pub fn is_realtime(&self) -> bool {
        !self.mode.eq_ignore_ascii_case("release")
    }

    pub fn set_realtime(&mut self, on: bool) {
        self.mode = String::from(if on { "realtime" } else { "release" });
    }

    pub fn mode_label(&self) -> &'static str {
        if self.is_realtime() {
            "realtime (live preview while speaking)"
        } else {
            "release (nothing shown while speaking)"
        }
    }
}

/// Platform app-data directory:
/// - Windows: `%APPDATA%\Walkie` (or beside the exe if APPDATA is unset)
/// - macOS: `~/Library/Application Support/Walkie`
/// - Other Unix: `$XDG_CONFIG_HOME/walkie` or `~/.local/share/walkie`
pub fn data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return Path::new(&appdata).join("Walkie");
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(parent) = exe.parent()
        {
            return parent.to_path_buf();
        }
        PathBuf::from(".")
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return Path::new(&home)
                .join("Library")
                .join("Application Support")
                .join("Walkie");
        }
        PathBuf::from("Walkie")
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            return Path::new(&xdg).join("walkie");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return Path::new(&home).join(".local").join("share").join("walkie");
        }
        PathBuf::from("walkie")
    }
}

/// Non-roaming per-user local storage directory (used for sensitive local
/// history on Windows `%LOCALAPPDATA%\Walkie` instead of roaming `%APPDATA%`).
pub fn local_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return Path::new(&local).join("Walkie");
        }
        data_dir()
    }
    #[cfg(not(windows))]
    {
        data_dir()
    }
}

/// Path to `config.json`.
pub fn path() -> PathBuf {
    data_dir().join("config.json")
}

/// Result of loading `config.json`.
pub struct LoadedConfig {
    pub config: Config,
    /// `true` when no `config.json` existed before this launch (triggers first-run setup).
    pub first_run: bool,
    /// Optional one-time notice for the user (e.g. corrupt JSON moved aside).
    pub note: Option<String>,
    /// The file exists but could not be read (locked, no permission). It may be
    /// perfectly good, so the defaults in use must not be written over it.
    pub keep_file: bool,
}

/// The product was named TinyPTT before. A config written under the old name is
/// taken over once, so a rename does not look like a first run and lose the
/// user's settings.
fn adopt_old_folder(path: &Path) {
    const OLD: &str = "TinyPTT";
    if path.exists() {
        return;
    }
    let Some(dir) = path.parent() else {
        return;
    };
    let Some(old_dir) = dir.parent().map(|p| p.join(OLD)) else {
        return;
    };
    let old_cfg = old_dir.join("config.json");
    if !old_cfg.exists() {
        return;
    }
    if !dir.exists() && fs::rename(&old_dir, dir).is_ok() {
        return;
    }
    // Target directory already exists (e.g., created for models): migrate the file directly.
    if fs::create_dir_all(dir).is_ok() {
        if fs::rename(&old_cfg, path).is_err() {
            let _ = fs::copy(&old_cfg, path);
        }
    }
}

fn sanitize(cfg: &mut Config) {
    cfg.active_icon_color = normalize_active_icon_color(&cfg.active_icon_color);
    if cfg.beam == 0 {
        cfg.beam = 4;
    } else {
        cfg.beam = cfg.beam.clamp(1, 32);
    }
    if cfg.blocks_ms == 0 {
        cfg.blocks_ms = 20;
    } else {
        cfg.blocks_ms = cfg.blocks_ms.clamp(10, 1000);
    }
    if !cfg.max_hold_s.is_finite() || cfg.max_hold_s < 0.0 || cfg.max_hold_s > 3600.0 {
        cfg.max_hold_s = 180.0;
    }
    if !cfg.mode.eq_ignore_ascii_case("realtime") && !cfg.mode.eq_ignore_ascii_case("release") {
        cfg.set_realtime(true);
    }
    if cfg.lang_mode.trim().is_empty() {
        cfg.lang_mode = String::from("auto");
    }
    if cfg.history_retention_days > 3650 {
        cfg.history_retention_days = 3650;
    }
}

/// Load the file, falling back to defaults.
pub fn load() -> (Config, Option<String>) {
    let loaded = load_detailed();
    (loaded.config, loaded.note)
}

pub fn load_detailed() -> LoadedConfig {
    let path = path();
    let loaded = load_from(&path);
    UNREAD.store(loaded.keep_file, Ordering::Release);
    loaded
}

/// Set while the file on disk holds settings that were never read.
static UNREAD: AtomicBool = AtomicBool::new(false);

/// Keep a copy of a file that could not be read at startup before it is replaced;
/// while even that is impossible, saving fails instead.
fn set_unread_aside(path: &Path) -> Result<(), String> {
    match fs::copy(path, path.with_file_name("config.unread.json")) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{} cannot be read, so it was not replaced: {e}", path.display())),
    }
}

fn load_from(path: &Path) -> LoadedConfig {
    adopt_old_folder(path);
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return LoadedConfig { config: Config::default(), first_run: true, note: None, keep_file: false };
        }
        Err(e) => {
            return LoadedConfig {
                config: Config::default(),
                first_run: false,
                note: Some(format!("could not read {}: {e}", path.display())),
                keep_file: true,
            };
        }
    };
    // Editors on Windows like to add a byte order mark. Anything else that is not
    // UTF-8 JSON is set aside below, never overwritten.
    let json = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    match serde_json::from_slice::<Config>(json) {
        Ok(mut cfg) => {
            sanitize(&mut cfg);
            LoadedConfig { config: cfg, first_run: false, note: None, keep_file: false }
        }
        Err(e) => {
            let backup = path.with_file_name("config.bad.json");
            let note = match fs::rename(path, &backup) {
                Ok(()) => format!(
                    "{} was not valid JSON ({e}); it was moved to {} and defaults are in use",
                    path.display(),
                    backup.display()
                ),
                Err(be) => format!(
                    "{} was not valid JSON ({e}); could not back it up to {} ({be}), defaults are in use",
                    path.display(),
                    backup.display()
                ),
            };
            LoadedConfig { config: Config::default(), first_run: false, note: Some(note), keep_file: false }
        }
    }
}

pub fn save(cfg: &Config) -> Result<(), String> {
    if UNREAD.load(Ordering::Acquire) {
        set_unread_aside(&path())?;
        UNREAD.store(false, Ordering::Release);
    }
    save_to(&path(), cfg)
}

pub fn save_ai(
    current: &mut Config,
    next: AiPolishConfig,
    key: Option<&str>,
    clear: bool,
) -> Result<(), String> {
    save_ai_with(current, next, key, clear, save, |ai, key, clear| {
        if clear {
            crate::secret::clear_ai_api_key(ai)
        } else if let Some(key) = key {
            crate::secret::save_ai_api_key(ai, key)
        } else {
            Ok(())
        }
    })
}

fn save_ai_with(
    current: &mut Config,
    mut next: AiPolishConfig,
    key: Option<&str>,
    clear: bool,
    mut write: impl FnMut(&Config) -> Result<(), String>,
    update_key: impl FnOnce(&AiPolishConfig, Option<&str>, bool) -> Result<(), String>,
) -> Result<(), String> {
    next.timeout_secs = next.effective_timeout_secs();
    let key = key.map(str::trim).filter(|key| !key.is_empty());
    if current.translation.requires_ai_provider() && next.model.trim().is_empty() {
        return Err("Translation needs a model".into());
    }
    // Validating resolves the host, so it is only done for something new: turning
    // AI Polish off, or changing its timeout, has to work offline too.
    if (next.enabled && !current.ai_polish.enabled && !clear) || key.is_some() || next.endpoint != current.ai_polish.endpoint
        || next.provider != current.ai_polish.provider
    {
        crate::ai_polish::validate_endpoint(&next)?;
    }
    let candidate = Config { ai_polish: next, ..current.clone() };
    write(&candidate)?;
    if let Err(error) = update_key(&candidate.ai_polish, key, clear) {
        write(current).map_err(|rollback| format!("{error}; restoring settings failed: {rollback}"))?;
        return Err(error);
    }
    *current = candidate;
    Ok(())
}

fn save_to(path: &Path, cfg: &Config) -> Result<(), String> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    }
    let json =
        serde_json::to_string_pretty(cfg).map_err(|e| format!("could not encode config: {e}"))?;
    // Write beside the target and rename, so a crash cannot leave half a file.
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("could not replace {}: {e}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn unique_temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("walkie-cfg-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn saving_shortcut_uses_latest_settings_not_the_open_dialog_snapshot() {
        let latest = Config {
            hands_free_double_tap: false,
            sound_cues: false,
            mode: "release".into(),
            history_enabled: true,
            ..Config::default()
        };
        let updated = latest.with_shortcut("f7".into(), Some("USB".into()));
        assert_eq!(updated.chord, "f7");
        assert_eq!(updated.device.as_deref(), Some("USB"));
        assert!(!updated.hands_free_double_tap && !updated.sound_cues && !updated.is_realtime());
        assert!(updated.onboarding_done && updated.history_enabled);
        assert_eq!(latest.chord, default_chord());
    }

    #[test]
    fn invalid_ai_destination_does_not_touch_settings_or_credentials() {
        let mut config = Config::default();
        let before = config.ai_polish.clone();
        let invalid = AiPolishConfig { endpoint: "invalid".into(), ..Default::default() };
        let error = save_ai_with(&mut config, invalid, Some("test-key"), false,
            |_| panic!("unexpected config write"), |_, _, _| panic!("unexpected credential update"));
        assert!(error.is_err());
        assert_eq!(config.ai_polish, before);
    }

    #[test]
    fn failed_ai_save_preserves_current_config_and_does_not_apply_key() {
        let mut config = Config::default();
        let before = config.ai_polish.clone();
        let next = AiPolishConfig { enabled: true, ..Default::default() };
        assert!(save_ai_with(&mut config, next, Some("test-key"), false,
            |_| Err("full".into()), |_, _, _| panic!("unexpected credential update")).is_err());
        assert_eq!(config.ai_polish, before);
    }

    #[test]
    fn a_config_that_is_not_utf8_is_set_aside_and_a_byte_order_mark_is_read() {
        let dir = std::env::temp_dir().join(format!("walkie-config-bytes-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        fs::write(&path, [0xFF, 0xFE, b'{', 0]).unwrap();
        let loaded = load_from(&path);
        assert!(loaded.note.is_some() && !loaded.keep_file);
        assert_eq!(fs::read(dir.join("config.bad.json")).unwrap(), [0xFF, 0xFE, b'{', 0]);

        fs::write(&path, b"\xef\xbb\xbf{\"trailing_space\": true, \"beam\": 7}").unwrap();
        let loaded = load_from(&path);
        assert!(loaded.note.is_none());
        assert_eq!(loaded.config.beam, 7);

        // A folder in its place cannot be read, and must not be replaced either.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(load_from(&path).keep_file);
        assert!(set_unread_aside(&path).is_err());
        fs::remove_dir(&path).unwrap();
        assert!(set_unread_aside(&path).is_ok());
        fs::write(&path, "good").unwrap();
        set_unread_aside(&path).unwrap();
        assert_eq!(fs::read(dir.join("config.unread.json")).unwrap(), b"good");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn offline_profiles_allow_removing_an_unused_ai_model() {
        let mut cfg = Config::default();
        cfg.translation.enabled = true;
        let mut next = cfg.ai_polish.clone();
        next.enabled = false;
        next.model.clear();
        assert!(save_ai_with(&mut cfg, next.clone(), None, false, |_| Ok(()), |_, _, _| Ok(())).is_err());
        cfg.translation.profiles[0].offline = true;
        save_ai_with(&mut cfg, next, None, false, |_| Ok(()), |_, _, _| Ok(())).unwrap();
        assert!(cfg.ai_polish.model.is_empty());
    }

    #[test]
    fn polish_can_be_switched_off_without_reaching_the_endpoint() {
        let endpoint = String::from("https://walkie-test.invalid/v1");
        let ai = AiPolishConfig { enabled: true, endpoint, model: "m".into(), ..Default::default() };
        let mut config = Config { ai_polish: ai.clone(), ..Config::default() };
        config.translation.enabled = true;
        let off = AiPolishConfig { enabled: false, timeout_secs: 20, ..ai };
        save_ai_with(&mut config, off, None, false, |_| Ok(()), |_, _, _| Ok(())).unwrap();
        assert!(!config.ai_polish.enabled);
        assert_eq!(config.ai_polish.timeout_secs, 20);
    }

    #[test]
    fn failed_key_write_rolls_back_config() {
        let mut config = Config::default();
        let mut writes = Vec::new();
        let next = AiPolishConfig { enabled: true, ..Default::default() };
        assert!(save_ai_with(&mut config, next, Some("test-key"), false,
            |candidate| { writes.push(candidate.ai_polish.enabled); Ok(()) },
            |_, _, _| Err("vault unavailable".into())).is_err());
        assert_eq!(writes, [true, false]);
        assert!(!config.ai_polish.enabled);
    }

    #[test]
    fn autostart_is_off_until_the_user_turns_it_on() {
        assert!(!Config::default().autostart);
    }

    #[test]
    fn history_is_opt_in_and_only_an_explicit_retention_expires_text() {
        let cfg: Config = serde_json::from_str("{}").unwrap();
        assert!(!cfg.history_enabled && !cfg.store_raw_text);
        assert_eq!(cfg.history_retention_days, 0);
        let cfg: Config = serde_json::from_str(r#"{"history_retention_days":14}"#).unwrap();
        assert_eq!(cfg.history_retention_days, 14);
    }

    #[test]
    fn the_mode_is_realtime_unless_it_says_release() {
        let cfg = Config::default();
        assert!(cfg.is_realtime());
        let off = Config { mode: String::from("release"), ..Config::default() };
        assert!(!off.is_realtime());
        assert_eq!(off.mode_label(), "release (nothing shown while speaking)");
    }

    /// The file written before the language became automatic still loads: the old
    /// `langs` key is not a field any more, and must not make the file invalid.
    #[test]
    fn an_older_file_with_a_language_list_still_loads() {
        let cfg: Config =
            serde_json::from_str(r#"{"langs":["en"],"mode":"release"}"#).expect("parses");
        assert!(!cfg.is_realtime());
        assert_eq!(cfg.chord, default_chord());
    }

    #[test]
    fn save_to_and_load_from_round_trip_and_sanitize_bounds() {
        let root = unique_temp_dir("roundtrip");
        let cfg_path = root.join("Walkie").join("config.json");
        let first = load_from(&cfg_path);
        assert!(first.first_run);
        assert!(first.note.is_none());

        let mut cfg = Config::default();
        cfg.chord = String::from("shift+f9");
        save_to(&cfg_path, &cfg).expect("save");
        let loaded = load_from(&cfg_path);
        assert!(!loaded.first_run);
        assert_eq!(loaded.config.chord, "shift+f9");

        // Out-of-bounds numbers are sanitized instead of disabling the hold cap or OOMing.
        fs::write(&cfg_path, r#"{"beam":0,"blocks_ms":999999,"max_hold_s":-5.0}"#).expect("write");
        let sanitized = load_from(&cfg_path);
        assert_eq!(sanitized.config.beam, 4);
        assert_eq!(sanitized.config.blocks_ms, 1000);
        assert_eq!(sanitized.config.max_hold_s, 180.0);

        // Corrupt JSON is moved aside to config.bad.json with a notice.
        fs::write(&cfg_path, "{broken").expect("write");
        let corrupt = load_from(&cfg_path);
        assert!(corrupt.note.is_some());
        assert!(cfg_path.with_file_name("config.bad.json").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn adopt_old_folder_migrates_even_when_target_dir_exists() {
        let root = unique_temp_dir("adopt");
        let old_dir = root.join("TinyPTT");
        let new_dir = root.join("Walkie");
        fs::create_dir_all(&old_dir).expect("old");
        fs::create_dir_all(new_dir.join("models")).expect("new models");
        fs::write(old_dir.join("config.json"), r#"{"chord":"rightctrl"}"#).expect("old cfg");

        let loaded = load_from(&new_dir.join("config.json"));
        assert!(!loaded.first_run);
        assert_eq!(loaded.config.chord, "rightctrl");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn active_icon_color_normalizes_system_and_hex() {
        assert_eq!(normalize_active_icon_color(""), "system");
        assert_eq!(normalize_active_icon_color("SYSTEM"), "system");
        assert_eq!(normalize_active_icon_color("invalid"), "system");
        assert_eq!(normalize_active_icon_color("#2563eb"), "#2563EB");
        assert_eq!(normalize_active_icon_color("10b981"), "#10B981");
        assert_eq!(parse_hex_rgb("#16AA99"), Some((0x16, 0xAA, 0x99)));
        assert_eq!(parse_hex_rgb("#12345"), None);
    }
}
