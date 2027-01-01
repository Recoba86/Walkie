// SPDX-License-Identifier: GPL-3.0-or-later
//
// Walkie Signal (Windows) — Native per-pixel antialiased GDI+ Window (`960×656`).
//
// Five-tab native Walkie Signal workspace:
// - Unified single-row top header: Walkie signal mark + 5 nav tabs (`Home`,
//   `Writing`, `Translate`, `History`, `Settings`) with Studio Teal active
//   underline + semantic Emerald/Teal/Amber status pill + close button.
// - Adaptive Light & Dark Walkie Signal palette honoring Windows System theme
//   (`AppsUseLightTheme` registry preference) or explicit Light/Dark override.
// - Home focuses on the next dictation (active output, target and processing
//   route), dictation shortcut, microphone/status/permissions, and last result.
// - Writing owns Styles, 4-mode AI Polish (`Off / Normal / Formal only /
//   Clean + Formal`), English words, Vocabulary & Packs, and Voice Snippets.
// - Translate owns Voice outputs picker/editor plus separate Selected text &
//   offline packs.
// - History owns Dictations and a secondary 7-day stats view.
// - Settings houses General, Speech languages, AI connection, and AI diagnostics.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, DEFAULT_CHARSET, DT_CALCRECT, DT_EDITCONTROL,
    DT_NOPREFIX, DT_SINGLELINE, DT_WORDBREAK, DeleteObject, DrawTextW, FW_NORMAL, GetDC, GetMonitorInfoW,
    HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromPoint, MonitorFromRect, OUT_TT_PRECIS, ReleaseDC, SelectObject,
};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT,
    TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetSystemMetrics, HTCAPTION,
    IDC_ARROW, IsIconic, IsWindowVisible, LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN,
    SM_CYSCREEN, SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW, SetForegroundWindow,
    SetWindowPos, ShowWindow, TranslateMessage, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE,
    WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCLBUTTONDOWN, WM_PAINT, WNDCLASSW, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_POPUP,
};

use crate::ai_polish::{
    self, AiActivityEntry, AiActivityStats, AiPolishConfig, AiProvider, AiRequestStatus,
    MAX_POLISH_TIMEOUT_SECS, MIN_POLISH_TIMEOUT_SECS, format_duration_ms, step_timeout_secs,
};
use crate::app::{Cmd, Event, SmartRule};
use crate::config::{self, DeliveryMode, ThemeMode};
use crate::history::{self, HistoryEntry, WeeklyStats};
use crate::langs;
use crate::platform::hotkey::Chord;
use crate::platform::icon;
use crate::platform::settings::{self, Captured};
use crate::platform::surface::{Align, Canvas, Families, Font, fade};
use crate::polish::{AppCategory, SnippetRule, StyleMap, VOCAB_PACKS, VocabRule, WritingStyle};
use crate::translation::{self, TranslationConfig};

const CLASS_NAME: &str = "Walkie.Home";

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_HOME_REFRESH: u32 = WM_APP + 1;
const WM_HOME_QUIT: u32 = WM_APP + 2;
const WM_HOME_OPEN: u32 = WM_APP + 3;
const WM_HOME_SHOW: u32 = WM_APP + 4;
const WM_HOME_HIDE: u32 = WM_APP + 5;
const WM_HOME_PROF_ASYNC: u32 = WM_APP + 6;
const WM_HOME_CAPTURED: u32 = WM_APP + 7;

const WIN_SHORTCUT_PRESETS: &[(&str, &str)] = &[
    ("Ctrl+Alt+D", "ctrl+alt+d"),
    ("Fn", "fn"),
    ("RightCtrl", "rightctrl"),
    ("RightAlt", "rightalt"),
    ("F9", "f9"),
    ("PageDown", "pagedown"),
    ("Mouse4", "mouse4"),
    ("Mouse5", "mouse5"),
];

const CARD_W: i32 = 960;
const CARD_H: i32 = 656;
const SHADOW: i32 = 18;
const W: i32 = CARD_W + SHADOW * 2;
const H: i32 = CARD_H + SHADOW * 2;

const HEADER_H: i32 = 58;
const PAD_X: i32 = 20;
const CONTENT_Y: i32 = HEADER_H + 14; // 72
const CONTENT_W: i32 = CARD_W - PAD_X * 2; // 920
const PACK_ROW: i32 = 61; // Eight complete language rows at the initial scroll position.
const CONTENT_H: i32 = CARD_H - CONTENT_Y - 18; // 566
/// Top of the custom vocabulary list, below `CONTENT_Y`.
const VOCAB_LIST_Y: i32 = 312;
/// Top of the voice snippets list, below `CONTENT_Y`.
const SNIPPETS_LIST_Y: i32 = 112;
/// Secondary destination indices within `Writing`, `Translate`, `History`, and `Settings`.
const WRITING_STYLES: usize = 0;
const WRITING_VOCAB: usize = 1;
const WRITING_SNIPPETS: usize = 2;
const WRITING_VOCAB_ADD: usize = 3;
const WRITING_SNIPPETS_ADD: usize = 4;
const TRANSLATE_PICKER: usize = 0;
const TRANSLATE_OFFLINE: usize = 1;
const HIST_DICTATIONS: usize = 0;
const HIST_STATS: usize = 1;
const SETTINGS_GENERAL: usize = 0;
const SETTINGS_LANGUAGES: usize = 1;
const SETTINGS_AI: usize = 2;
const SETTINGS_DIAG: usize = 3;
/// Layout constants for the Translation outputs picker inside `Page::Translate`.
const PROF_LEAD_H: i32 = 74;
const PROF_SHARED_Y_OFF: i32 = 82;
const PROF_SHARED_H: i32 = 98;
const PROF_LIST_CARD_Y_OFF: i32 = 188;
const PROF_LIST_HDR_H: i32 = 40;
const PROF_LIST_VP_TOP_OFF: i32 = PROF_LIST_CARD_Y_OFF + PROF_LIST_HDR_H;
const PROF_LIST_VP_PAD_BOT: i32 = 6;
const PROF_ROW_H: i32 = 49;

// ---------------------------------------------------------------------------
// Adaptive Walkie Signal Palette (Light & Dark, COLORREF 0x00BBGGRR)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Palette {
    dark: bool,
    canvas: u32,
    surface: u32,
    surface_inset: u32,
    surface_hover: u32,
    hairline: u32,
    text_primary: u32,
    text_secondary: u32,
    text_tertiary: u32,
    accent_text: u32,
    accent_fill: u32,
    on_accent: u32,
    ready_text: u32,
    ready_dot: u32,
    warn_text: u32,
    warn_dot: u32,
    danger: u32,
}

fn system_prefers_dark() -> bool {
    let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let value = wide("AppsUseLightTheme");
    let mut data: u32 = 1;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    if status == 0 { data == 0 } else { true }
}

fn resolve_dark(theme: ThemeMode) -> bool {
    match theme {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => system_prefers_dark(),
    }
}

fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            dark: true,
            canvas: 0x001B_130E,        // #0E131B
            surface: 0x0027_1C15,       // #151C27
            surface_inset: 0x0022_1710, // #101722
            surface_hover: 0x003B_291E, // #1E293B
            hairline: 0x004B_3D31,      // subtle slate divider
            text_primary: 0x00FA_F7F4,  // #F4F7FA
            text_secondary: 0x00C6_B4A5,// #A5B4C6
            text_tertiary: 0x00C3_AD9D, // #9DADC3
            accent_text: 0x00BF_D42D,   // #2DD4BF
            accent_fill: 0x00A6_B814,   // #14B8A6
            on_accent: 0x001B_130E,
            ready_text: 0x009E_DA55,    // #55DA9E
            ready_dot: 0x009E_DA55,
            warn_text: 0x000B_9EF5,     // #F59E0B
            warn_dot: 0x000B_9EF5,
            danger: 0x0071_71F8,        // #F87171
        }
    } else {
        Palette {
            dark: false,
            canvas: 0x00F7_F6F4,        // #F4F6F7
            surface: 0x00FF_FFFF,       // #FFFFFF
            surface_inset: 0x00F2_F1ED, // #EDF1F2
            surface_hover: 0x00EE_ECE7, // #E7ECEE
            hairline: 0x00E6_E2DC,      // subtle cool mist divider
            text_primary: 0x0021_1B0F,  // #0F1B21
            text_secondary: 0x006C_6555,// #55656C
            text_tertiary: 0x006D_6256, // #56626D
            accent_text: 0x005B_6408,   // #08645B (AA)
            accent_fill: 0x0066_7009,   // #097066
            on_accent: 0x00FF_FFFF,
            ready_text: 0x0038_600F,    // #0F6038 (AA)
            ready_dot: 0x004A_A316,     // #16A34A
            warn_text: 0x0006_4E9A,     // #9A4E06 (AA)
            warn_dot: 0x000B_9EF5,      // #F59E0B
            danger: 0x0018_23B4,        // #B42318
        }
    }
}

// ---------------------------------------------------------------------------
// Shared View State
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct View {
    pub status: String,
    pub detail: String,
    pub chord: String,
    pub live: bool,
    pub hands_free: bool,
    pub sound_cues: bool,
    pub delivery_mode: DeliveryMode,
    pub theme: ThemeMode,
    pub active_icon_color: String,
    pub device: Option<String>,
    pub devices: Vec<String>,
    pub autostart: bool,
    pub detecting: bool,
    pub installed: Vec<String>,
    pub removable: Vec<String>,
    pub download: Option<(String, u64, u64)>,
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
    pub default_style: WritingStyle,
    pub lang_mode: String,
    pub ai_polish: AiPolishConfig,
    pub translation: TranslationConfig,
    pub translation_enabled: bool,
    pub voice_outputs: Vec<crate::translation::OutputRow>,
    pub onboarding_done: bool,
    pub ai_has_saved_key: bool,
    pub ai_test_status: Option<String>,
    pub ai_activity: Vec<AiActivityEntry>,
    pub ai_activity_stats: AiActivityStats,
    pub update_status: Option<String>,
    pub updated_builtins: Vec<String>,
    pub model_update_status: Option<String>,
    pub model_updates_ready: usize,
    pub model_updating: bool,
}

impl Default for View {
    fn default() -> View {
        View {
            status: String::from("Starting…"),
            detail: String::from("Loading the speech model"),
            chord: String::from("Ctrl+Alt+D"),
            live: true,
            hands_free: true,
            sound_cues: true,
            delivery_mode: DeliveryMode::DirectType,
            theme: ThemeMode::System,
            active_icon_color: String::from("system"),
            device: None,
            devices: Vec::new(),
            autostart: false,
            detecting: false,
            installed: Vec::new(),
            removable: Vec::new(),
            download: None,
            history: Arc::default(),
            weekly: WeeklyStats::default(),
            history_enabled: false,
            store_raw_text: false,
            retention_days: 0,
            latinize_english_terms: true,
            enabled_vocab_packs: crate::polish::default_vocab_packs(),
            custom_vocab: Vec::new(),
            snippets: Vec::new(),
            styles: StyleMap::default(),
            default_style: WritingStyle::Clean,
            lang_mode: String::from("auto"),
            ai_polish: AiPolishConfig::default(),
            translation: TranslationConfig::default(),
            translation_enabled: false,
            voice_outputs: crate::translation::output_rows(&crate::config::Config::default()),
            onboarding_done: false,
            ai_has_saved_key: false,
            ai_test_status: None,
            ai_activity: Vec::new(),
            ai_activity_stats: AiActivityStats::default(),
            update_status: None,
            updated_builtins: Vec::new(),
            model_update_status: None,
            model_updates_ready: 0,
            model_updating: false,
        }
    }
}

impl View {
    pub fn language_line(&self) -> String {
        let mut codes: Vec<String> = Vec::new();
        for file in &self.installed {
            if let Some(pack) = langs::pack(file) {
                for lang in pack.langs {
                    if !codes.iter().any(|c| c.eq_ignore_ascii_case(lang)) {
                        codes.push((*lang).to_owned());
                    }
                }
            }
        }
        if codes.is_empty() {
            return String::from("No language yet — add one in Settings → Speech languages");
        }
        let names = langs::list_label(&codes);
        if self.detecting { format!("{names} (auto-detected)") } else { names }
    }
}

/// Immutable snapshot of offline selected-text translation settings and packs.
#[derive(Clone, Debug)]
pub struct OfflineSnapshot {
    pub prefs: crate::offline::Preferences,
    pub status: String,
    pub compatibility: String,
    pub busy: bool,
    pub packs: Vec<(bool, bool)>,
    pub bytes: u64,
}

impl Default for OfflineSnapshot {
    fn default() -> Self {
        Self {
            prefs: crate::offline::Preferences::default(),
            status: String::new(),
            compatibility: String::new(),
            busy: false,
            packs: vec![(false, false); crate::tiny::LANGUAGES.len()],
            bytes: 0,
        }
    }
}

impl OfflineSnapshot {
    pub fn summary(&self) -> String {
        let recents = self.prefs.recent.join(", ");
        format!(
            "{:.1} MiB on disk   ·   Recent: {}",
            self.bytes as f64 / 1_048_576.0,
            if recents.is_empty() { "None" } else { &recents }
        )
    }

    pub fn pair(&self, a: usize, b: usize) -> String {
        let fa = self.pack_flags(a);
        let fb = self.pack_flags(b);
        if a == b {
            "Choose two different languages.".into()
        } else if fa.0 && fb.1 {
            "Ready offline for this direction.".into()
        } else {
            "Download this direction before going offline.".into()
        }
    }

    pub fn pack_flags(&self, idx: usize) -> (bool, bool) {
        self.packs.get(idx).copied().unwrap_or((false, false))
    }

    pub fn preferred_target(&self) -> &'static str {
        self.prefs
            .favorites
            .iter()
            .chain(&self.prefs.recent)
            .find_map(|k| crate::tiny::normalize(k))
            .unwrap_or("en")
    }

    pub fn language_index(code: &str) -> usize {
        crate::tiny::LANGUAGES
            .iter()
            .position(|(c, _)| *c == code)
            .unwrap_or(0)
    }

    pub fn is_favorite(&self, code: &str) -> bool {
        self.prefs.favorites.iter().any(|k| k == code)
    }

    pub fn language_label(&self, idx: usize) -> String {
        let Some(&(code, name)) = crate::tiny::LANGUAGES.get(idx) else {
            return String::new();
        };
        let star = if self.is_favorite(code) { "★ " } else { "" };
        let state = match self.pack_flags(idx) {
            (true, true) => " · both",
            (true, false) => " · source",
            (false, true) => " · target",
            _ => "",
        };
        format!("{star}{name} ({code}){state}")
    }
}

static VIEW: OnceLock<Mutex<View>> = OnceLock::new();
static OFFLINE_VIEW: Mutex<Option<OfflineSnapshot>> = Mutex::new(None);
static HWND_SLOT: AtomicIsize = AtomicIsize::new(0);
static PROF_ASYNC: Mutex<VecDeque<ProfAsync>> = Mutex::new(VecDeque::new());

enum ProfAsync {
    Saved { id: u64, result: Result<(), String> },
    Tested { rev: u64, result: Result<String, String> },
}

pub fn profiles_saved(id: u64, result: Result<(), String>) {
    post_profile_result(ProfAsync::Saved { id, result });
}

fn post_profile_result(result: ProfAsync) {
    PROF_ASYNC.lock().unwrap_or_else(|error| error.into_inner()).push_back(result);
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe { PostMessageW(hwnd as HWND, WM_HOME_PROF_ASYNC, 0, 0) };
    }
}

#[cfg(test)]
#[test]
fn sample_completion_cannot_overwrite_save_acknowledgement() {
    profiles_saved(42, Ok(()));
    post_profile_result(ProfAsync::Tested { rev: 7, result: Ok("The test failed.".into()) });
    let mut results = PROF_ASYNC.lock().unwrap();
    assert!(matches!(results.pop_front(), Some(ProfAsync::Saved { id: 42, result: Ok(()) })));
    assert!(matches!(results.pop_front(), Some(ProfAsync::Tested { rev: 7, result: Ok(_) })));
}

fn view_slot() -> &'static Mutex<View> {
    VIEW.get_or_init(|| Mutex::new(View::default()))
}

fn lock_view() -> MutexGuard<'static, View> {
    match view_slot().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn lock_offline_opt() -> Option<OfflineSnapshot> {
    OFFLINE_VIEW
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn lock_offline() -> OfflineSnapshot {
    lock_offline_opt().unwrap_or_default()
}

/// Sample once per recording, outside the meter and transcript redraw loops.
pub(crate) fn recording_dark() -> bool {
    let theme = view_slot().try_lock().map(|view| view.theme).unwrap_or_default();
    resolve_dark(theme)
}

pub fn update(change: impl FnOnce(&mut View)) {
    let mut view = lock_view();
    change(&mut view);
    drop(view);
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe { PostMessageW(hwnd as HWND, WM_HOME_REFRESH, 0, 0) };
    }
}

/// The AI Polish timeout as the window shows it now.
pub fn polish_timeout_secs() -> u64 {
    lock_view().ai_polish.effective_timeout_secs()
}

/// The AI Polish configuration as the main window shows it now, once populated.
pub fn ai_polish_snapshot() -> Option<AiPolishConfig> {
    VIEW.get().map(|slot| match slot.lock() {
        Ok(g) => g.ai_polish.clone(),
        Err(poisoned) => poisoned.into_inner().ai_polish.clone(),
    })
}

/// Whether live translation settings require an AI provider, once populated.
pub fn translation_requires_ai() -> Option<bool> {
    VIEW.get().map(|slot| match slot.lock() {
        Ok(g) => g.translation.requires_ai_provider(),
        Err(poisoned) => poisoned.into_inner().translation.requires_ai_provider(),
    })
}

pub fn open_languages() {
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::Settings.index(), SETTINGS_LANGUAGES as isize);
        }
    }
}

pub fn open_history() {
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::History.index(), HIST_DICTATIONS as isize);
        }
    }
}

pub fn open_profiles() {
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::Translate.index(), TRANSLATE_PICKER as isize);
        }
    }
}

pub fn open_settings() {
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::Settings.index(), SETTINGS_GENERAL as isize);
        }
    }
}

pub fn open_settings_ai() {
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::Settings.index(), SETTINGS_AI as isize);
        }
    }
}

pub fn open_writing_rule(kind: SmartRule) {
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        let sub = match kind {
            SmartRule::Vocabulary => WRITING_VOCAB_ADD,
            SmartRule::Snippet => WRITING_SNIPPETS_ADD,
        };
        unsafe {
            PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::Writing.index(), sub as isize);
        }
    }
}

pub fn update_offline(snapshot: OfflineSnapshot) {
    *OFFLINE_VIEW.lock().unwrap_or_else(|e| e.into_inner()) = Some(snapshot);
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe { PostMessageW(hwnd as HWND, WM_HOME_REFRESH, 0, 0) };
    }
}

pub fn open_offline(snapshot: OfflineSnapshot) {
    *OFFLINE_VIEW.lock().unwrap_or_else(|e| e.into_inner()) = Some(snapshot);
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::Translate.index(), TRANSLATE_OFFLINE as isize);
        }
    }
}

pub struct Home {
    hwnd: HWND,
    handle: Option<JoinHandle<()>>,
}

impl Home {
    pub fn show(&self) {
        if HWND_SLOT.load(Ordering::Relaxed) != 0 {
            unsafe { PostMessageW(self.hwnd, WM_HOME_SHOW, 0, 0) };
        }
    }

    pub fn hide(&self) {
        if HWND_SLOT.load(Ordering::Relaxed) != 0 {
            unsafe { PostMessageW(self.hwnd, WM_HOME_HIDE, 0, 0) };
        }
    }

    pub fn close(mut self) {
        if HWND_SLOT.load(Ordering::Relaxed) != 0 {
            unsafe { PostMessageW(self.hwnd, WM_HOME_QUIT, 0, 0) };
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

// ---------------------------------------------------------------------------
// Fonts, Pages, and Interactive Zones
// ---------------------------------------------------------------------------

struct Fonts {
    brand: Option<Font>,
    title: Option<Font>,
    metric: Option<Font>,
    keycap: Option<Font>,
    heading: Option<Font>,
    body: Option<Font>,
    body_bold: Option<Font>,
    persian_body: Option<Font>,
    persian_detail: Option<Font>,
    small: Option<Font>,
    small_bold: Option<Font>,
    tiny: Option<Font>,
    overline: Option<Font>,
}

impl Fonts {
    fn new(families: &Families, dpi: i32) -> Fonts {
        let sz = |v: f32| v * dpi as f32 / 96.0;
        Fonts {
            brand: families.font(sz(16.0), true, true),
            title: families.font(sz(21.0), true, true),
            metric: families.font(sz(26.0), true, true),
            keycap: families.font(sz(16.0), true, true),
            heading: families.font(sz(16.0), true, true),
            body: families.font(sz(14.0), false, false),
            body_bold: families.font(sz(14.0), true, false),
            persian_body: families.persian_font(sz(16.0), false),
            persian_detail: families.persian_font(sz(17.0), false),
            small: families.font(sz(13.0), false, false),
            small_bold: families.font(sz(13.0), true, false),
            tiny: families.font(sz(12.0), false, false),
            overline: families.font(sz(13.0), true, false),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Home,
    Writing,
    Translate,
    History,
    Settings,
}

impl Page {
    const ALL: [Page; 5] = [
        Page::Home,
        Page::Writing,
        Page::Translate,
        Page::History,
        Page::Settings,
    ];

    fn index(self) -> usize {
        match self {
            Page::Home => 0,
            Page::Writing => 1,
            Page::Translate => 2,
            Page::History => 3,
            Page::Settings => 4,
        }
    }

    fn from_index(i: usize) -> Page {
        Self::ALL.get(i).copied().unwrap_or(Page::Home)
    }

    fn title(self) -> &'static str {
        match self {
            Page::Home => "Home",
            Page::Writing => "Writing",
            Page::Translate => "Translate",
            Page::History => "History",
            Page::Settings => "Settings",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TranslateSubview {
    Picker,
    Editor,
    Offline,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EditField {
    SetChord,
    OfflineShortcut,
    ProfCycle,
    ProfName,
    ProfTarget,
    ProfShortcut,
    ProfInstruction,
    AiEndpoint,
    AiModel,
    AiApiKey,
    AiKeyEnv,
    VocabFrom,
    VocabTo,
    SnippetTrigger,
    SnippetExpansion,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Zone {
    Close,
    Tab(Page),
    // Home & cross-tab deep links
    FinishOnboarding,
    CopyLast(u64),
    CopyRecent(u64),
    OpenTranslateTab,
    OpenWritingTab,
    OpenHistoryTab,
    OpenHistoryStats,
    OpenSettingsTab,
    OpenSettingsLanguages,
    OpenSettingsAi,
    OpenSettingsDiag,
    // Writing (Styles | Vocabulary | Snippets)
    WritingSubtab(usize),
    CatStyle(usize, usize),
    AiPolishMode(usize),
    Latinize,
    VocabPack(usize),
    AddRule(SmartRule),
    RemoveVocab(usize),
    RemoveSnippet(usize),
    // Translate (Voice outputs picker/editor + Selected text & offline packs)
    OpenOffline,
    OfflineBack,
    OfflineToggleEnable,
    OfflineRecordShortcut,
    OfflineSave,
    OfflineFromPrev,
    OfflineFromNext,
    OfflineToPrev,
    OfflineToNext,
    OfflineDownload,
    OfflineDefault,
    OfflineFavorite,
    OfflineRemove,
    OfflineCancel,
    ProfEnable,
    ProfEnableNow,
    ProfRemember,
    ProfCycleTimeout,
    ProfUseRow(crate::translation::Switch),
    ProfEditRow(usize),
    ProfScrollUp,
    ProfScrollDown,
    ProfResumeDraft,
    ProfBack,
    ProfCancel,
    ProfDiscard,
    ProfMoveUp,
    ProfMoveDown,
    ProfAdd,
    ProfReset,
    ProfEngine(usize),
    ProfActive,
    ProfInCycle,
    ProfRecordCycle,
    ProfRecordDirect,
    ProfClearShortcut,
    ProfTest,
    ProfSave,
    Edit(EditField),
    // History (Dictations | 7-day stats)
    HistorySubtab(usize),
    HistoryClear,
    HistoryPersist,
    HistoryRaw,
    HistoryCat(usize),
    HistorySelect(u64),
    HistoryDetailScrollUp,
    HistoryDetailScrollDown,
    HistoryCopySelected(u64),
    HistoryDeleteSelected(u64),
    ActivityDay(usize),
    // Settings (General | Speech languages | AI connection | AI diagnostics)
    SettingsSubtab(usize),
    HandsFree,
    Live,
    SoundCues,
    SetRecordShortcut,
    SetPresetCycle,
    SetApplyShortcut,
    SetMicCycle,
    SetIconColor(usize),
    Autostart,
    DeliveryMode(usize),
    Theme(usize),
    CheckUpdates,
    CheckModelUpdates,
    UpdateModels,
    CycleLangMode,
    DownloadPack(usize),
    RemovePack(usize),
    AiProvider(usize),
    AiPreset(usize),
    AiClearKey,
    AiSave,
    AiTest,
    AiTimeoutDown,
    AiTimeoutUp,
    AiActivityApplySuggested,
    AiActivityClear,
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptureTarget {
    HoldToTalk,
    ProfCycle,
    ProfDirect,
    OfflineShortcut,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Primary,
    Outline,
    Quiet,
    Ghost,
    DangerGhost,
}

struct PendingProfSave {
    id: u64,
    snapshot: TranslationConfig,
    quick_enable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickerStatusTone {
    Normal,
    Accent,
    Ready,
    Warn,
    Danger,
}

struct Model {
    tx: Sender<Event>,
    dpi: i32,
    // `fonts` stands before `families` so that it is freed first.
    fonts: Fonts,
    families: Families,
    page: Page,
    writing_subtab: usize,
    hist_subtab: usize,
    settings_subtab: usize,
    selected_stats_day: Option<usize>,
    hist_category: usize,
    selected_history_id: Option<u64>,
    scroll_history: i32,
    scroll_history_detail: i32,
    scroll_langs: i32,
    scroll_vocab: i32,
    scroll_snippets: i32,
    scroll_ai_activity: i32,
    scroll_profiles: i32,
    pointer: Option<POINT>,
    hover: Option<Zone>,
    pressed: Option<Zone>,
    keyboard: Option<Zone>,
    confirm_clear: bool,
    tracking: bool,
    // Inline editing & profile draft state
    focus: Option<EditField>,
    /// First half of an emoji: it arrives as two `WM_CHAR`s.
    high_surrogate: Option<u16>,
    /// When a rule was last removed, to tell a double-click from a second click.
    last_remove: Option<Instant>,
    capture_target: Option<CaptureTarget>,
    chord_draft: String,
    chord_loaded: Option<String>,
    chord_hint: Option<String>,
    prof_draft: Option<TranslationConfig>,
    prof_index: usize,
    translate_subview: TranslateSubview,
    offline_return_to_editor: bool,
    prof_edit_snapshot: Option<(TranslationConfig, usize, bool)>,
    prof_dirty: bool,
    prof_saving: Option<PendingProfSave>,
    prof_test_rev: u64,
    prof_status: String,
    prof_status_ok: Option<bool>,
    // Inline Selected Text & Offline Packs state
    offline_enabled: bool,
    offline_shortcut: String,
    offline_loaded_prefs: Option<(bool, String)>,
    offline_from: usize,
    offline_to: usize,
    offline_langs_inited: bool,
    offline_local_status: Option<String>,
    offline_last_snap_status: String,
    // Inline AI Connection state
    ai_draft_provider: AiProvider,
    ai_draft_endpoint: String,
    ai_draft_model: String,
    ai_draft_api_key: String,
    ai_draft_key_env: String,
    ai_clear_saved_key: bool,
    ai_dirty: bool,
    ai_saving: bool,
    ai_loaded: Option<(AiProvider, String, String, String)>,
    ai_local_status: Option<String>,
    // Inline Writing Vocabulary & Snippets inputs
    vocab_from: String,
    vocab_to: String,
    vocab_hint: Option<String>,
    snippet_trigger: String,
    snippet_expansion: String,
    snippet_hint: Option<String>,
}

impl Model {
    fn new(tx: Sender<Event>, dpi: i32, families: Families) -> Self {
        Self {
            tx,
            dpi,
            fonts: Fonts::new(&families, dpi),
            families,
            page: Page::Home,
            writing_subtab: WRITING_STYLES,
            hist_subtab: HIST_DICTATIONS,
            settings_subtab: SETTINGS_GENERAL,
            selected_stats_day: None,
            hist_category: 0,
            selected_history_id: None,
            scroll_history: 0,
            scroll_history_detail: 0,
            scroll_langs: 0,
            scroll_vocab: 0,
            scroll_snippets: 0,
            scroll_ai_activity: 0,
            scroll_profiles: 0,
            pointer: None,
            hover: None,
            pressed: None,
            keyboard: None,
            confirm_clear: false,
            tracking: false,
            focus: None,
            high_surrogate: None,
            last_remove: None,
            capture_target: None,
            chord_draft: String::new(),
            chord_loaded: None,
            chord_hint: None,
            prof_draft: None,
            prof_index: 0,
            translate_subview: TranslateSubview::Picker,
            offline_return_to_editor: false,
            prof_edit_snapshot: None,
            prof_dirty: false,
            prof_saving: None,
            prof_test_rev: 0,
            prof_status: String::new(),
            prof_status_ok: None,
            offline_enabled: false,
            offline_shortcut: crate::offline::Preferences::default().shortcut,
            offline_loaded_prefs: None,
            offline_from: OfflineSnapshot::language_index("fa"),
            offline_to: OfflineSnapshot::language_index("en"),
            offline_langs_inited: false,
            offline_local_status: None,
            offline_last_snap_status: String::new(),
            ai_draft_provider: AiProvider::default(),
            ai_draft_endpoint: String::new(),
            ai_draft_model: String::new(),
            ai_draft_api_key: String::new(),
            ai_draft_key_env: String::new(),
            ai_clear_saved_key: false,
            ai_dirty: false,
            ai_saving: false,
            ai_loaded: None,
            ai_local_status: None,
            vocab_from: String::new(),
            vocab_to: String::new(),
            vocab_hint: None,
            snippet_trigger: String::new(),
            snippet_expansion: String::new(),
            snippet_hint: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Geometry Helpers (DIP -> physical px)
// ---------------------------------------------------------------------------

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

fn screen_dpi() -> i32 {
    use windows_sys::Win32::Graphics::Gdi::{GetDeviceCaps, LOGPIXELSY};
    let hdc = unsafe { GetDC(std::ptr::null_mut()) };
    if hdc.is_null() {
        return 96;
    }
    let dpi = unsafe { GetDeviceCaps(hdc, LOGPIXELSY as i32) };
    unsafe { ReleaseDC(std::ptr::null_mut(), hdc) };
    if dpi <= 0 { 96 } else { dpi }
}

/// The part of a monitor that the taskbar leaves free.
fn work_area(monitor: HMONITOR) -> Option<RECT> {
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    (unsafe { GetMonitorInfoW(monitor, &mut info) } != 0).then_some(info.rcWork)
}

/// The largest scale, up to `dpi`, at which the whole card fits the work area.
fn fit_dpi(dpi: i32, work: &RECT) -> i32 {
    dpi.min((work.right - work.left) * 96 / CARD_W).min((work.bottom - work.top) * 96 / CARD_H).max(48)
}

/// Where a new window goes: centred, a little above the middle when there is room.
fn start_position(work: &RECT, width: i32, height: i32) -> (i32, i32) {
    let spare = work.bottom - work.top - height;
    let top = if spare < 0 { spare / 2 } else { spare / 3 };
    (work.left + (work.right - work.left - width) / 2, work.top + top)
}

fn px(value: i32, dpi: i32) -> i32 {
    ((value as f64) * (dpi as f64) / 96.0).round() as i32
}

fn hair(dpi: i32) -> f32 {
    (dpi as f32 / 96.0).max(1.0)
}

fn card(dpi: i32) -> RECT {
    RECT {
        left: px(SHADOW, dpi),
        top: px(SHADOW, dpi),
        right: px(SHADOW + CARD_W, dpi),
        bottom: px(SHADOW + CARD_H, dpi),
    }
}

/// Rectangle in card DIP coordinates (`0..CARD_W`, `0..CARD_H`).
fn rect(dpi: i32, l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT {
        left: px(SHADOW + l, dpi),
        top: px(SHADOW + t, dpi),
        right: px(SHADOW + r, dpi),
        bottom: px(SHADOW + b, dpi),
    }
}

fn nav_tab_rect(dpi: i32, page: Page) -> RECT {
    let edges = [142, 228, 326, 434, 530, 636];
    let i = page.index();
    rect(dpi, edges[i], 11, edges[i + 1] - 4, HEADER_H - 11)
}

fn seg_item_rect(dpi: i32, l: i32, t: i32, w: i32, h: i32, count: usize, idx: usize) -> RECT {
    let pad = 3;
    let inner_w = (w - pad * 2).max(1);
    let seg_w = inner_w / (count.max(1) as i32);
    let x = l + pad + (idx as i32) * seg_w;
    let right = if idx + 1 == count { l + w - pad } else { x + seg_w };
    rect(dpi, x, t + pad, right, t + h - pad)
}

// In the unfiltered view, jumping to an old row is a slice offset. Neither
// hit-testing nor painting should allocate an index of every saved dictation.
fn history_category(idx: usize) -> Option<AppCategory> {
    idx.checked_sub(1).and_then(|i| AppCategory::ALL.get(i)).copied()
}

fn history_count(view: &View, idx: usize) -> usize {
    match history_category(idx) {
        None => view.history.len(),
        Some(cat) => view.history.iter().filter(|e| e.category == cat).count(),
    }
}

fn visible_history<'a>(view: &'a View, m: &Model) -> impl Iterator<Item = (usize, &'a HistoryEntry)> {
    let skip = (m.scroll_history.max(0) / 60) as usize;
    let category = history_category(m.hist_category);
    let all = view.history.iter().rev().map(Arc::as_ref);
    all.skip(if category.is_none() { skip } else { 0 })
        .filter(move |e| category.is_none_or(|c| e.category == c))
        .skip(if category.is_some() { skip } else { 0 })
        .take((CONTENT_H / 60 + 2) as usize)
        .enumerate()
        .map(move |(i, e)| (skip + i, e))
}

fn active_history<'a>(m: &Model, view: &'a View) -> Option<&'a HistoryEntry> {
    let cat = history_category(m.hist_category);
    let mut matching = view.history.iter().rev().map(Arc::as_ref)
        .filter(|e| cat.is_none_or(|c| e.category == c));
    let first = matching.next()?;
    let Some(id) = m.selected_history_id.filter(|&id| id != first.id) else { return Some(first) };
    matching.find(|e| e.id == id).or(Some(first))
}

fn history_text_by_id(view: &View, id: u64) -> Option<String> {
    view.history.iter().rev().find(|e| e.id == id).map(|e| e.final_text.clone())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StatusTone {
    Ready,
    Active,
    Warning,
}

fn status_tone(status: &str) -> StatusTone {
    let trimmed = status.trim();
    if trimmed.eq_ignore_ascii_case("Ready") {
        StatusTone::Ready
    } else if trimmed.starts_with("Listening")
        || trimmed.starts_with("Polishing")
        || trimmed.starts_with("Translating")
        || trimmed.starts_with("Starting")
    {
        StatusTone::Active
    } else {
        StatusTone::Warning
    }
}

fn home_permissions_status(status: &str) -> (&'static str, StatusTone) {
    let lower = status.to_ascii_lowercase();
    if lower.contains("could not record")
        || lower.contains("disconnected")
        || lower.contains("permission")
    {
        ("Check Windows mic & input access", StatusTone::Warning)
    } else {
        match status_tone(status) {
            StatusTone::Warning => ("Action needed — see status above", StatusTone::Warning),
            StatusTone::Active if status.trim().starts_with("Starting") => {
                ("Starting up…", StatusTone::Active)
            }
            _ => ("Mic & keyboard input ready", StatusTone::Ready),
        }
    }
}

fn home_entry_meta(e: &HistoryEntry) -> String {
    format!(
        "{} · {} · {}{}",
        e.app_name,
        history::format_hhmm(e.ts),
        e.style.label(),
        if e.ok { "" } else { " · Not typed" }
    )
}

fn last_result_footer(entry: &HistoryEntry) -> String {
    let note = entry.note.trim();
    if !note.is_empty() {
        note.to_owned()
    } else if entry.is_persisted() {
        format!("In persistent history · {}", history::word_count_label(entry.words))
    } else {
        format!("Session memory only · {}", history::word_count_label(entry.words))
    }
}

fn history_detail_meta(e: &HistoryEntry) -> String {
    format!(
        "{} ({}) · {} · {} · {}{}",
        e.app_name,
        e.category.short_label(),
        history::history_time(e.ts),
        history::word_count_label(e.words),
        e.style.label(),
        if e.ok { "" } else { " · Not typed" }
    )
}

fn history_stats_storage_note(view: &View) -> &'static str {
    if view.history_enabled {
        "Persistent dictation history is On. Weekly counts are computed locally on this PC and stay separate from technical AI request diagnostics."
    } else if view.history.iter().any(|e| e.is_persisted()) {
        "Saving new dictations is paused. Weekly counts still include previously loaded saved entries plus this session, separate from AI diagnostics."
    } else {
        "Saving new dictations is paused. New dictations stay in memory for this session; weekly counts stay separate from AI request diagnostics."
    }
}

const HIST_DETAIL_TOP_OFF: i32 = 54;
const HIST_DETAIL_BOT_PAD: i32 = 60;
const HIST_DETAIL_VP_H: i32 = (CONTENT_H - 132) - HIST_DETAIL_TOP_OFF - HIST_DETAIL_BOT_PAD;
const HIST_DETAIL_MAX_CHARS: usize = 12_000;

fn history_detail_rect(dpi: i32) -> RECT {
    let list_w = (CONTENT_W - 16) / 2;
    let det_x = PAD_X + list_w + 16;
    let det_w = CONTENT_W - 16 - list_w;
    let body_y = CONTENT_Y + 132;
    let body_b = CONTENT_Y + CONTENT_H;
    rect(dpi, det_x, body_y, det_x + det_w, body_b)
}

fn detail_display_text(text: &str) -> std::borrow::Cow<'_, str> {
    if let Some((cut, _)) = text.char_indices().nth(HIST_DETAIL_MAX_CHARS) {
        std::borrow::Cow::Owned(format!(
            "{}…\n\n[Preview truncated — click Copy text for the full transcript]",
            &text[..cut]
        ))
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

fn estimate_wrapped_height(text: &str, body_font: bool) -> i32 {
    let persian = crate::polish::has_persian(text);
    let (chars_per_line, line_h) = match (body_font, persian) {
        (true, true) => (40usize, 26i32),
        (true, false) => (46usize, 22i32),
        (false, true) => (42usize, 24i32),
        (false, false) => (50usize, 20i32),
    };
    let mut lines: i32 = 0;
    for para in text.split('\n') {
        let count = para.chars().count();
        let para_lines = count.max(1).div_ceil(chars_per_line).min(i32::MAX as usize) as i32;
        lines = lines.saturating_add(para_lines);
    }
    lines.max(1).saturating_mul(line_h).saturating_add(8)
}

struct DetailLayout<'a> {
    note: Option<(i32, i32, &'a str)>,
    final_block: (i32, i32, std::borrow::Cow<'a, str>),
    raw: Option<(i32, i32, i32, std::borrow::Cow<'a, str>)>,
    total_h: i32,
}

fn history_detail_layout(e: &HistoryEntry) -> DetailLayout<'_> {
    let mut y = 0i32;
    let note = {
        let trimmed = e.note.trim();
        if trimmed.is_empty() {
            None
        } else {
            let text_h = estimate_wrapped_height(trimmed, false);
            let box_h = text_h.saturating_add(10);
            let block = (y, box_h, trimmed);
            y = y.saturating_add(box_h).saturating_add(10);
            Some(block)
        }
    };
    let final_text = detail_display_text(&e.final_text);
    let final_h = estimate_wrapped_height(final_text.as_ref(), true);
    let final_block = (y, final_h, final_text);
    y = y.saturating_add(final_h);
    let raw = e
        .raw_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw_str| {
            let raw_text = detail_display_text(raw_str);
            let divider_y = y.saturating_add(8);
            let text_top = divider_y.saturating_add(24);
            let text_h = estimate_wrapped_height(raw_text.as_ref(), false);
            y = text_top.saturating_add(text_h);
            (divider_y, text_top, text_h, raw_text)
        });
    DetailLayout { note, final_block, raw, total_h: y }
}

fn history_detail_max_scroll(e: &HistoryEntry) -> i32 {
    (history_detail_layout(e).total_h - HIST_DETAIL_VP_H).max(0)
}

// ---------------------------------------------------------------------------
// Hit-Test Zones (1:1 with Painting)
// ---------------------------------------------------------------------------

/// How far a list of `rows` that starts `top` below `CONTENT_Y` can scroll.
fn list_max_scroll(rows: usize, row_h: i32, top: i32) -> i32 {
    (rows as i32 * row_h - (CONTENT_H - top)).max(0)
}

fn prof_list_max_scroll(rows: usize) -> i32 {
    let content = rows.saturating_mul(PROF_ROW_H as usize).min(i32::MAX as usize) as i32;
    let viewport = (CONTENT_Y + CONTENT_H - PROF_LIST_VP_PAD_BOT) - (CONTENT_Y + 38 + PROF_LIST_VP_TOP_OFF);
    (content - viewport).max(0)
}

fn is_editing_profile(m: &Model, view: &View) -> bool {
    if m.translate_subview != TranslateSubview::Editor {
        return false;
    }
    let cfg = m.prof_draft.as_ref().unwrap_or(&view.translation);
    !cfg.profiles.is_empty()
}

fn is_offline_subview(m: &Model) -> bool {
    m.translate_subview == TranslateSubview::Offline
}

fn chip_item_rect(dpi: i32, l: i32, t: i32, w: i32, h: i32, count: usize, idx: usize) -> RECT {
    let gap = 6;
    let count_i = count.max(1) as i32;
    let item_w = ((w - gap * (count_i - 1)) / count_i).max(1);
    let x = l + (idx as i32) * (item_w + gap);
    let right = if idx + 1 == count { l + w } else { x + item_w };
    rect(dpi, x, t, right, t + h)
}

fn show_quick_enable(m: &Model, view: &View) -> bool {
    let cfg = m.prof_draft.as_ref().unwrap_or(&view.translation);
    !view.translation_enabled && !cfg.enabled && !m.prof_dirty && m.prof_saving.is_none()
}

fn prof_picker_status<'a>(m: &'a Model, view: &View) -> (std::borrow::Cow<'a, str>, PickerStatusTone) {
    if m.prof_saving.is_some() {
        if m.capture_target.is_some() && !m.prof_status.is_empty() {
            return (std::borrow::Cow::Borrowed(m.prof_status.as_str()), PickerStatusTone::Accent);
        }
        if m.prof_status_ok == Some(false) && !m.prof_status.is_empty() {
            return (std::borrow::Cow::Borrowed(m.prof_status.as_str()), PickerStatusTone::Danger);
        }
        return (std::borrow::Cow::Borrowed("Saving…"), PickerStatusTone::Accent);
    }
    if m.prof_dirty {
        if !m.prof_status.is_empty() {
            let tone = match m.prof_status_ok {
                Some(true) => PickerStatusTone::Ready,
                Some(false) => PickerStatusTone::Danger,
                None if m.capture_target.is_some() => PickerStatusTone::Accent,
                None => PickerStatusTone::Warn,
            };
            return (std::borrow::Cow::Borrowed(m.prof_status.as_str()), tone);
        }
        return (std::borrow::Cow::Borrowed("Unsaved changes"), PickerStatusTone::Warn);
    }
    if !m.prof_status.is_empty() {
        let tone = match m.prof_status_ok {
            Some(true) => PickerStatusTone::Ready,
            Some(false) => PickerStatusTone::Danger,
            None if m.capture_target.is_some() => PickerStatusTone::Accent,
            None => PickerStatusTone::Normal,
        };
        return (std::borrow::Cow::Borrowed(m.prof_status.as_str()), tone);
    }
    (std::borrow::Cow::Owned(view.translation.switch_hint(&view.chord)), PickerStatusTone::Normal)
}

fn endpoint_host(endpoint: &str) -> Option<&str> {
    let trimmed = endpoint.trim();
    let rest = trimmed.split_once("://").map_or(trimmed, |(_, after)| after);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    (!host.is_empty()).then_some(host)
}

fn ai_route_short(ai: &AiPolishConfig) -> String {
    match ai.provider {
        AiProvider::Ollama => {
            if ai.model.trim().is_empty() {
                String::from("Local server")
            } else {
                format!("Local server · {}", ai.model.trim())
            }
        }
        AiProvider::OpenAiCompat => match endpoint_host(&ai.endpoint) {
            Some(host) => format!("API · {host}"),
            None => String::from("AI provider not configured"),
        },
    }
}

fn shared_ai_summary(ai: &AiPolishConfig) -> String {
    let model = ai.model.trim();
    if model.is_empty() || ai.endpoint.trim().is_empty() {
        return String::from("Shared AI: not configured (offline profiles still work)");
    }
    match ai.provider {
        AiProvider::Ollama => match endpoint_host(&ai.endpoint) {
            Some(host) => format!("Shared AI · {model} (Local server · {host})"),
            None => format!("Shared AI · {model} (Local server)"),
        },
        AiProvider::OpenAiCompat => match endpoint_host(&ai.endpoint) {
            Some(host) => format!("Shared AI · {model} (API · {host})"),
            None => format!("Shared AI · {model} (Custom API)"),
        },
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        format!("{}…", text.chars().take(max.saturating_sub(1)).collect::<String>())
    } else {
        text.to_owned()
    }
}

const AI_POLISH_LABELS: [&str; 4] = ["Off", "Normal", "Formal only", "Clean + Formal"];

fn ai_polish_mode_label(idx: usize) -> &'static str {
    AI_POLISH_LABELS.get(idx).copied().unwrap_or(AI_POLISH_LABELS[0])
}

/// Cell rectangle in the 2×2 AI Polish selector (`0..4`: Off, Normal, Formal only, Clean + Formal).
fn ai_polish_item_rect(dpi: i32, l: i32, t: i32, w: i32, h: i32, idx: usize) -> RECT {
    let pad = 3;
    let gap = 3;
    let col = (idx % 2) as i32;
    let row = (idx / 2) as i32;
    let cell_w = ((w - pad * 2 - gap) / 2).max(1);
    let cell_h = ((h - pad * 2 - gap) / 2).max(1);
    let x = l + pad + col * (cell_w + gap);
    let right = if col == 1 { l + w - pad } else { x + cell_w };
    let y = t + pad + row * (cell_h + gap);
    let bottom = if row == 1 { t + h - pad } else { y + cell_h };
    rect(dpi, x, y, right, bottom)
}

fn ai_polish_status(ai: &AiPolishConfig, styles: &StyleMap) -> (String, bool) {
    let mode = ai.mode_index();
    if mode == 0 {
        return (
            String::from("Off — dictation stays 100% offline. AI translation profiles remain independent."),
            false,
        );
    }
    if ai.model.trim().is_empty() || ai.endpoint.trim().is_empty() {
        return (
            String::from("No AI provider configured yet — open AI connection to set one. Falls back to offline Clean."),
            true,
        );
    }
    let has_clean = AppCategory::ALL.iter().any(|&cat| styles.get(cat) == WritingStyle::Clean);
    let has_formal = AppCategory::ALL.iter().any(|&cat| styles.get(cat) == WritingStyle::Formal);
    if mode == 1 && !has_clean {
        return (
            String::from("Normal only runs on Clean apps, but none are set to Clean. Set an app category on the left to Clean."),
            true,
        );
    }
    if mode == 2 && !has_formal {
        return (
            String::from("Formal only runs on Formal apps, but none are set to Formal. Set an app category on the left to Formal."),
            true,
        );
    }
    if mode == 3 && !has_clean && !has_formal {
        return (
            String::from("All apps are set to As spoken, so AI Polish won't run. Set an app category on the left to Clean or Formal."),
            true,
        );
    }
    let route = truncate_chars(&ai_route_short(ai), 28);
    let timeout = ai.effective_timeout_secs();
    let msg = match mode {
        1 => format!(
            "Clean apps: conservative ASR, punctuation & spacing only (keeps tone, wording & repeats). Formal & As spoken stay offline · {route} ({timeout} s)."
        ),
        2 => format!(
            "Rewrites Formal apps only. Clean and As spoken stay offline · {route} ({timeout} s)."
        ),
        _ => format!(
            "Polishes Clean (may smooth phrasing) and rewrites Formal apps. As spoken stays offline · {route} ({timeout} s)."
        ),
    };
    (msg, false)
}

fn home_writing_summary(styles: &StyleMap, ai: &AiPolishConfig, latinize: bool) -> String {
    let base_style = styles.get(AppCategory::Other);
    let uniform = AppCategory::ALL.iter().all(|&cat| styles.get(cat) == base_style);
    let style_lbl = if uniform { base_style.label() } else { "Per app" };
    let polish_short = match ai.mode_index() {
        0 => "Offline",
        1 => "AI Normal",
        2 => "AI Formal",
        _ => "AI Clean+Formal",
    };
    let latin_short = if latinize { "Latin EN" } else { "No Latin" };
    format!("{style_lbl} · {polish_short} · {latin_short}")
}

fn formatting_comparison_rows(
    polish_mode: usize,
    latinize: bool,
) -> [(&'static str, &'static str, bool); 4] {
    let (clean_sample, normal_sample, formal_sample) = if latinize {
        (
            "آره آره می‌تونیم کود رو روی GitHub بذاریم",
            "آره آره، می‌تونیم کد رو روی GitHub بذاریم.",
            "بله، می‌توانیم کد را روی GitHub قرار دهیم.",
        )
    } else {
        (
            "آره آره می‌تونیم کود رو روی گیت هاب بذاریم",
            "آره آره، می‌تونیم کد رو روی گیت‌هاب بذاریم.",
            "بله، می‌توانیم کد را روی گیت‌هاب قرار دهیم.",
        )
    };
    [
        ("As spoken · Offline", "آره آره می تونیم کود رو روی گیت هاب بذاریم", false),
        ("Clean · Offline", clean_sample, polish_mode == 0 || polish_mode == 2),
        ("Clean · Normal AI (keeps tone & repeats)", normal_sample, polish_mode == 1),
        ("Formal · Optional AI", formal_sample, polish_mode == 2 || polish_mode == 3),
    ]
}

fn active_voice_output(view: &View) -> Option<&crate::translation::OutputRow> {
    view.voice_outputs.iter().find(|row| row.active).or_else(|| view.voice_outputs.first())
}

fn open_route(m: &mut Model, page_idx: usize, subtab: usize) {
    m.keyboard = None;
    m.confirm_clear = false;
    m.focus = None;
    let prev_page = m.page;
    m.page = Page::from_index(page_idx);
    match m.page {
        Page::Home => {}
        Page::Writing => match subtab {
            WRITING_VOCAB_ADD => {
                m.writing_subtab = WRITING_VOCAB;
                m.focus = Some(EditField::VocabFrom);
            }
            WRITING_SNIPPETS_ADD => {
                m.writing_subtab = WRITING_SNIPPETS;
                m.focus = Some(EditField::SnippetTrigger);
            }
            other => m.writing_subtab = other.min(WRITING_SNIPPETS),
        },
        Page::Translate => {
            if subtab == TRANSLATE_OFFLINE {
                if m.translate_subview != TranslateSubview::Offline {
                    m.offline_return_to_editor =
                        prev_page == Page::Translate && m.translate_subview == TranslateSubview::Editor;
                }
                m.translate_subview = TranslateSubview::Offline;
            } else {
                m.translate_subview = TranslateSubview::Picker;
                m.offline_return_to_editor = false;
            }
        }
        Page::History => m.hist_subtab = subtab.min(HIST_STATS),
        Page::Settings => m.settings_subtab = subtab.min(SETTINGS_DIAG),
    }
}

fn refresh_ai_activity(m: &mut Model) {
    let (entries, stats) = ai_polish::activity_snapshot();
    let mut view = lock_view();
    view.ai_activity = entries;
    view.ai_activity_stats = stats;
    sync_model_from_view(m, &view);
    clamp_scroll(m, &view);
}

fn max_scroll_for(m: &Model, view: &View) -> i32 {
    match m.page {
        Page::History if m.hist_subtab == HIST_DICTATIONS => {
            let count = history_count(view, m.hist_category);
            let content = count.saturating_mul(60).min(i32::MAX as usize) as i32;
            let viewport = (CONTENT_Y + CONTENT_H) - (CONTENT_Y + 132);
            (content - viewport).max(0)
        }
        Page::Writing if m.writing_subtab == WRITING_VOCAB => {
            list_max_scroll(view.custom_vocab.len(), 40, VOCAB_LIST_Y)
        }
        Page::Writing if m.writing_subtab == WRITING_SNIPPETS => {
            list_max_scroll(view.snippets.len(), 44, SNIPPETS_LIST_Y)
        }
        Page::Translate if m.translate_subview == TranslateSubview::Picker => {
            prof_list_max_scroll(view.voice_outputs.len())
        }
        Page::Settings if m.settings_subtab == SETTINGS_LANGUAGES => {
            let content = langs::PACKS.len() as i32 * PACK_ROW;
            let viewport = (CONTENT_Y + CONTENT_H) - (CONTENT_Y + 38 + 40);
            (content - viewport).max(0)
        }
        Page::Settings if m.settings_subtab == SETTINGS_DIAG => {
            let content = view.ai_activity.len() as i32 * 54;
            let viewport = (CONTENT_Y + CONTENT_H) - (CONTENT_Y + 198);
            (content - viewport).max(0)
        }
        _ => 0,
    }
}

fn zones(m: &Model, view: &View) -> Vec<(Zone, RECT)> {
    let dpi = m.dpi;
    let mut out = Vec::with_capacity(48);

    // Header
    for p in Page::ALL {
        out.push((Zone::Tab(p), nav_tab_rect(dpi, p)));
    }

    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let pw = CONTENT_W;
    let ph = CONTENT_H;

    match m.page {
        Page::Home => {
            // Top Lead Card: Next Dictation -> Change output
            out.push((Zone::OpenTranslateTab, rect(dpi, x0 + pw - 190, y0 + 30, x0 + pw - 16, y0 + 64)));

            let body_y = y0 + 110;
            let lw = 388;
            let rx = x0 + lw + 16;
            let rw = pw - lw - 16; // 516

            // Left Card A: Dictation Shortcut (and first-run Start dictating)
            if !view.onboarding_done {
                let half = (lw - 32 - 8) / 2;
                out.push((Zone::FinishOnboarding, rect(dpi, x0 + 16, body_y + 166, x0 + 16 + half, body_y + 194)));
                out.push((Zone::OpenSettingsTab, rect(dpi, x0 + 16 + half + 8, body_y + 166, x0 + lw - 16, body_y + 194)));
            } else {
                out.push((Zone::OpenSettingsTab, rect(dpi, x0 + 16, body_y + 166, x0 + lw - 16, body_y + 194)));
            }

            // Left Card B: Microphone, Status & Permissions quick links
            let st_y = body_y + 216;
            out.push((Zone::OpenSettingsLanguages, rect(dpi, x0 + lw - 76, st_y + 138, x0 + lw - 16, st_y + 164)));
            out.push((Zone::OpenWritingTab, rect(dpi, x0 + lw - 76, st_y + 170, x0 + lw - 16, st_y + 196)));

            // Right Card C: Last result + Copy (disabled when empty)
            if let Some(last) = view.history.last() {
                out.push((Zone::CopyLast(last.id), rect(dpi, rx + rw - 114, body_y + 10, rx + rw - 16, body_y + 38)));
            }

            // Right Card D: Recent dictations + links to 7-day stats & History
            let rec_y = body_y + 216;
            out.push((Zone::OpenHistoryStats, rect(dpi, rx + rw - 224, rec_y + 10, rx + rw - 124, rec_y + 36)));
            out.push((Zone::OpenHistoryTab, rect(dpi, rx + rw - 116, rec_y + 10, rx + rw - 12, rec_y + 36)));
            for (i, e) in view.history.iter().rev().skip(1).take(3).enumerate() {
                let ry = rec_y + 52 + (i as i32) * 60;
                out.push((Zone::CopyRecent(e.id), rect(dpi, rx + rw - 76, ry + 14, rx + rw - 16, ry + 42)));
            }
        }
        Page::Writing => {
            let seg_w = 420;
            for i in 0..3 {
                out.push((Zone::WritingSubtab(i), seg_item_rect(dpi, x0 + pw - seg_w, y0, seg_w, 32, 3, i)));
            }
            let sy = y0 + 44;
            match m.writing_subtab {
                WRITING_STYLES => {
                    let cat_w = 524;
                    let ex_x = x0 + cat_w + 16;
                    let ex_w = pw - cat_w - 16;
                    for i in 0..AppCategory::ALL.len() {
                        let ry = sy + 26 + (i as i32) * 82;
                        for s_idx in 0..3 {
                            out.push((
                                Zone::CatStyle(i, s_idx),
                                seg_item_rect(dpi, x0 + cat_w - 224, ry + 25, 208, 30, 3, s_idx),
                            ));
                        }
                    }
                    // 2×2 AI Polish control: Off / Normal / Formal only / Clean + Formal
                    out.push((
                        Zone::OpenSettingsAi,
                        rect(dpi, ex_x + ex_w - 144, sy + 32, ex_x + ex_w - 12, sy + 56),
                    ));
                    for i in 0..4 {
                        out.push((
                            Zone::AiPolishMode(i),
                            ai_polish_item_rect(dpi, ex_x + 16, sy + 60, ex_w - 32, 62, i),
                        ));
                    }
                    // Authoritative English words Latin-script switch
                    out.push((
                        Zone::Latinize,
                        rect(dpi, ex_x + ex_w - 58, sy + 224, ex_x + ex_w - 16, sy + 246),
                    ));
                }
                WRITING_VOCAB => {
                    let col_w = (pw - 14) / 2;
                    for i in 0..VOCAB_PACKS.len() {
                        let col = (i % 2) as i32;
                        let row = (i / 2) as i32;
                        let cx = x0 + col * (col_w + 14);
                        let cy = sy + 60 + row * 60;
                        out.push((
                            Zone::VocabPack(i),
                            rect(dpi, cx + col_w - 58, cy + 15, cx + col_w - 16, cy + 37),
                        ));
                    }
                    out.push((Zone::Edit(EditField::VocabFrom), rect(dpi, x0, sy + 226, x0 + 382, sy + 256)));
                    out.push((Zone::Edit(EditField::VocabTo), rect(dpi, x0 + 414, sy + 226, x0 + pw - 116, sy + 256)));
                    out.push((
                        Zone::AddRule(SmartRule::Vocabulary),
                        rect(dpi, x0 + pw - 106, sy + 226, x0 + pw, sy + 256),
                    ));
                    let list_top = y0 + VOCAB_LIST_Y;
                    let list_bot = y0 + ph;
                    for i in 0..view.custom_vocab.len() {
                        let ry = list_top - m.scroll_vocab + (i as i32) * 40;
                        if ry + 36 <= list_top || ry >= list_bot {
                            continue;
                        }
                        out.push((
                            Zone::RemoveVocab(i),
                            rect(dpi, x0 + pw - 92, (ry + 6).max(list_top), x0 + pw - 14, (ry + 32).min(list_bot)),
                        ));
                    }
                }
                _ => {
                    out.push((Zone::Edit(EditField::SnippetTrigger), rect(dpi, x0, sy + 26, x0 + 280, sy + 56)));
                    out.push((Zone::Edit(EditField::SnippetExpansion), rect(dpi, x0 + 312, sy + 26, x0 + pw - 130, sy + 56)));
                    out.push((Zone::AddRule(SmartRule::Snippet), rect(dpi, x0 + pw - 120, sy + 26, x0 + pw, sy + 56)));
                    let list_top = y0 + SNIPPETS_LIST_Y;
                    let list_bot = y0 + ph;
                    for i in 0..view.snippets.len() {
                        let ry = list_top - m.scroll_snippets + (i as i32) * 44;
                        if ry + 40 <= list_top || ry >= list_bot {
                            continue;
                        }
                        out.push((
                            Zone::RemoveSnippet(i),
                            rect(dpi, x0 + pw - 92, (ry + 8).max(list_top), x0 + pw - 14, (ry + 34).min(list_bot)),
                        ));
                    }
                }
            }
        }
        Page::Translate if is_offline_subview(m) => {
            let snap = lock_offline();
            let lang_count = crate::tiny::LANGUAGES.len();
            let from_idx = m.offline_from.min(lang_count.saturating_sub(1));
            let to_idx = m.offline_to.min(lang_count.saturating_sub(1));
            let default_idx = OfflineSnapshot::language_index(snap.preferred_target());

            out.push((Zone::OfflineBack, rect(dpi, x0, y0, x0 + 86, y0 + 30)));
            let c1 = y0 + 58;
            out.push((Zone::OfflineToggleEnable, rect(dpi, x0 + pw - 58, c1 + 37, x0 + pw - 16, c1 + 59)));
            out.push((Zone::Edit(EditField::OfflineShortcut), rect(dpi, x0 + 130, c1 + 72, x0 + 480, c1 + 100)));
            out.push((Zone::OfflineRecordShortcut, rect(dpi, x0 + 490, c1 + 72, x0 + 628, c1 + 100)));
            out.push((Zone::OfflineSave, rect(dpi, x0 + 638, c1 + 72, x0 + 754, c1 + 100)));

            let c2 = c1 + 160;
            out.push((Zone::OfflineFromPrev, rect(dpi, x0 + 18, c2 + 98, x0 + 50, c2 + 128)));
            out.push((Zone::OfflineFromNext, rect(dpi, x0 + 416, c2 + 98, x0 + 448, c2 + 128)));
            out.push((Zone::OfflineToPrev, rect(dpi, x0 + 472, c2 + 98, x0 + 504, c2 + 128)));
            out.push((Zone::OfflineToNext, rect(dpi, x0 + pw - 50, c2 + 98, x0 + pw - 18, c2 + 128)));

            if !snap.busy && from_idx != to_idx {
                out.push((Zone::OfflineDownload, rect(dpi, x0 + 18, c2 + 176, x0 + 172, c2 + 208)));
            }
            if to_idx != default_idx || snap.prefs.favorites.is_empty() {
                out.push((Zone::OfflineDefault, rect(dpi, x0 + 182, c2 + 176, x0 + 318, c2 + 208)));
            }
            out.push((Zone::OfflineFavorite, rect(dpi, x0 + 328, c2 + 176, x0 + 482, c2 + 208)));
            if !snap.busy && snap.pack_flags(to_idx) != (false, false) {
                out.push((Zone::OfflineRemove, rect(dpi, x0 + 492, c2 + 176, x0 + 642, c2 + 208)));
            }
            if snap.busy {
                out.push((Zone::OfflineCancel, rect(dpi, x0 + pw - 148, c2 + 176, x0 + pw - 18, c2 + 208)));
            }
        }
        Page::Translate => {
            // Separate Selected text & offline packs entry point (independent of dictation output)
            out.push((Zone::OpenOffline, rect(dpi, x0 + pw - 248, y0, x0 + pw, y0 + 30)));
            let sy = y0 + 38;
            if is_editing_profile(m, view) {
                let cfg = m.prof_draft.as_ref().unwrap_or(&view.translation);
                let idx = m.prof_index.min(cfg.profiles.len().saturating_sub(1));
                let offline = cfg.profiles.get(idx).is_some_and(|profile| profile.offline);
                // Editor header bar
                out.push((Zone::ProfBack, rect(dpi, x0, sy + 2, x0 + 86, sy + 32)));
                // Main form card
                let form_y = sy + 60;
                out.push((Zone::Edit(EditField::ProfName), rect(dpi, x0 + 154, form_y + 16, x0 + 480, form_y + 44)));
                out.push((Zone::Edit(EditField::ProfTarget), rect(dpi, x0 + 628, form_y + 16, x0 + pw - 18, form_y + 44)));
                for i in 0..2 {
                    out.push((Zone::ProfEngine(i), seg_item_rect(dpi, x0 + 154, form_y + 56, 326, 28, 2, i)));
                }
                if !offline {
                    out.push((Zone::Edit(EditField::ProfInstruction), rect(dpi, x0 + 154, form_y + 98, x0 + pw - 18, form_y + 196)));
                }
                out.push((Zone::ProfActive, rect(dpi, x0 + 154, form_y + 242, x0 + 196, form_y + 264)));
                if cfg.profiles[idx].enabled {
                    out.push((Zone::ProfInCycle, rect(dpi, x0 + 362, form_y + 242, x0 + 404, form_y + 264)));
                }
                if idx > 0 {
                    out.push((Zone::ProfMoveUp, rect(dpi, x0 + 730, form_y + 240, x0 + 812, form_y + 266)));
                }
                if idx + 1 < cfg.profiles.len() {
                    out.push((Zone::ProfMoveDown, rect(dpi, x0 + 818, form_y + 240, x0 + pw - 18, form_y + 266)));
                }
                out.push((Zone::Edit(EditField::ProfShortcut), rect(dpi, x0 + 154, form_y + 278, x0 + 448, form_y + 306)));
                out.push((Zone::ProfRecordDirect, rect(dpi, x0 + 456, form_y + 278, x0 + 544, form_y + 306)));
                out.push((Zone::ProfClearShortcut, rect(dpi, x0 + 552, form_y + 278, x0 + 622, form_y + 306)));
                out.push((Zone::ProfReset, rect(dpi, x0 + pw - 134, form_y + 278, x0 + pw - 18, form_y + 306)));
                out.push((Zone::ProfTest, rect(dpi, x0 + 18, form_y + 332, x0 + 144, form_y + 362)));
                // Footer bar
                let foot_y = sy + 474;
                if m.prof_dirty && m.prof_saving.is_none() {
                    out.push((Zone::ProfDiscard, rect(dpi, x0 + pw - 324, foot_y + 11, x0 + pw - 240, foot_y + 43)));
                }
                out.push((Zone::ProfCancel, rect(dpi, x0 + pw - 232, foot_y + 11, x0 + pw - 146, foot_y + 43)));
                if m.prof_saving.is_none() {
                    out.push((Zone::ProfSave, rect(dpi, x0 + pw - 138, foot_y + 11, x0 + pw - 16, foot_y + 43)));
                }
            } else {
                let show_enable_now = show_quick_enable(m, view);
                // Lead card (Next dictation) right action
                if show_enable_now {
                    out.push((Zone::ProfEnableNow, rect(dpi, x0 + pw - 230, sy + 22, x0 + pw - 14, sy + 52)));
                }
                // Switching & shared settings card
                let c1 = sy + PROF_SHARED_Y_OFF;
                if m.prof_dirty && m.prof_saving.is_none() {
                    out.push((Zone::ProfDiscard, rect(dpi, x0 + pw - 218, c1 + 5, x0 + pw - 142, c1 + 29)));
                    out.push((Zone::ProfSave, rect(dpi, x0 + pw - 136, c1 + 5, x0 + pw - 16, c1 + 29)));
                }
                out.push((Zone::ProfEnable, rect(dpi, x0 + 394, c1 + 34, x0 + 436, c1 + 56)));
                out.push((Zone::ProfRemember, rect(dpi, x0 + pw - 58, c1 + 34, x0 + pw - 16, c1 + 56)));
                out.push((Zone::Edit(EditField::ProfCycle), rect(dpi, x0 + 124, c1 + 66, x0 + 252, c1 + 92)));
                out.push((Zone::ProfRecordCycle, rect(dpi, x0 + 258, c1 + 66, x0 + 338, c1 + 92)));
                out.push((Zone::ProfCycleTimeout, rect(dpi, x0 + 428, c1 + 66, x0 + 502, c1 + 92)));
                // Voice outputs card header
                let list_y = sy + PROF_LIST_CARD_Y_OFF;
                if m.prof_dirty {
                    out.push((Zone::ProfResumeDraft, rect(dpi, x0 + 356, list_y + 7, x0 + 480, list_y + 33)));
                }
                let outputs = &view.voice_outputs;
                let max_scroll = prof_list_max_scroll(outputs.len());
                if max_scroll > 0 {
                    out.push((Zone::ProfScrollUp, rect(dpi, x0 + pw - 196, list_y + 7, x0 + pw - 168, list_y + 33)));
                    out.push((Zone::ProfScrollDown, rect(dpi, x0 + pw - 164, list_y + 7, x0 + pw - 136, list_y + 33)));
                }
                out.push((Zone::ProfAdd, rect(dpi, x0 + pw - 128, list_y + 7, x0 + pw - 16, list_y + 33)));
                // Scrollable saved output rows
                let vp_top = sy + PROF_LIST_VP_TOP_OFF;
                let vp_bot = y0 + ph - PROF_LIST_VP_PAD_BOT;
                let scroll = m.scroll_profiles.clamp(0, max_scroll);
                let row_r = x0 + pw - 20;
                for (i, row) in outputs.iter().enumerate() {
                    let ry = vp_top - scroll + (i as i32) * PROF_ROW_H;
                    let rb = ry + PROF_ROW_H;
                    if rb <= vp_top || ry >= vp_bot {
                        continue;
                    }
                    let btn_t = (ry + 10).max(vp_top);
                    let btn_b = (ry + 38).min(vp_bot);
                    if let Some(request) = row.request {
                        out.push((Zone::ProfUseRow(request), rect(dpi, row_r - 190, btn_t, row_r - 94, btn_b)));
                    }
                    if let Some(saved_idx) = row.index {
                        out.push((Zone::ProfEditRow(saved_idx), rect(dpi, row_r - 86, btn_t, row_r - 8, btn_b)));
                    }
                }
            }
        }
        Page::History => {
            for i in 0..2 {
                out.push((Zone::HistorySubtab(i), seg_item_rect(dpi, x0 + 126, y0, 260, 30, 2, i)));
            }
            if m.hist_subtab == HIST_STATS {
                let sy = y0 + 42;
                let chart_y = sy + 104;
                let col_w = 114;
                let col_gap = 12;
                let start_x = x0 + (pw - (7 * col_w + 6 * col_gap)) / 2;
                for day in 0..7 {
                    let cx = start_x + day as i32 * (col_w + col_gap);
                    out.push((Zone::ActivityDay(day), rect(dpi, cx, chart_y + 60, cx + col_w, chart_y + 298)));
                }
                let info_y = chart_y + 326;
                out.push((Zone::OpenSettingsDiag, rect(dpi, x0 + pw - 186, info_y + 32, x0 + pw - 16, info_y + 64)));
            } else {
                // Policy switches
                out.push((Zone::HistoryPersist, rect(dpi, x0 + 392, y0 + 48, x0 + 434, y0 + 70)));
                out.push((Zone::HistoryRaw, rect(dpi, x0 + 860, y0 + 48, x0 + 902, y0 + 70)));
                // 7 category filters
                for i in 0..7 {
                    out.push((Zone::HistoryCat(i), seg_item_rect(dpi, x0, y0 + 90, pw, 32, 7, i)));
                }
                let list_w = (pw - 16) / 2;
                let det_x = x0 + list_w + 16;
                let det_w = pw - 16 - list_w;
                let body_y = y0 + 132;
                let body_b = y0 + ph;

                for (i, e) in visible_history(view, m) {
                    let top = body_y - m.scroll_history + (i as i32) * 60;
                    let bot = top + 54;
                    if bot <= body_y || top >= body_b {
                        continue;
                    }
                    out.push((
                        Zone::HistorySelect(e.id),
                        rect(dpi, x0, top.max(body_y), x0 + list_w, bot.min(body_b)),
                    ));
                }
                if let Some(selected) = active_history(m, view) {
                    if history_detail_max_scroll(selected) > 0 {
                        out.push((
                            Zone::HistoryDetailScrollUp,
                            rect(dpi, det_x + det_w - 76, body_y + 10, det_x + det_w - 48, body_y + 36),
                        ));
                        out.push((
                            Zone::HistoryDetailScrollDown,
                            rect(dpi, det_x + det_w - 44, body_y + 10, det_x + det_w - 16, body_y + 36),
                        ));
                    }
                    out.push((
                        Zone::HistoryCopySelected(selected.id),
                        rect(dpi, det_x + 16, body_b - 44, det_x + det_w - 108, body_b - 12),
                    ));
                    out.push((
                        Zone::HistoryDeleteSelected(selected.id),
                        rect(dpi, det_x + det_w - 98, body_b - 44, det_x + det_w - 16, body_b - 12),
                    ));
                }
                // A disabled or unreadable history can still have saved data on disk.
                out.push((Zone::HistoryClear, rect(dpi, x0 + pw - 116, y0, x0 + pw, y0 + 28)));
            }
        }
        Page::Settings => {
            for i in 0..4 {
                out.push((Zone::SettingsSubtab(i), seg_item_rect(dpi, x0 + 204, y0, 602, 30, 4, i)));
            }
            out.push((Zone::Quit, rect(dpi, x0 + pw - 104, y0, x0 + pw, y0 + 28)));

            let sy = y0 + 38;
            match m.settings_subtab {
                SETTINGS_GENERAL => {
                    // Card 1: Shortcut & Mic
                    let c1 = sy;
                    out.push((Zone::Edit(EditField::SetChord), rect(dpi, x0 + 124, c1 + 30, x0 + pw - 266, c1 + 58)));
                    out.push((Zone::SetRecordShortcut, rect(dpi, x0 + pw - 258, c1 + 30, x0 + pw - 108, c1 + 58)));
                    out.push((Zone::SetApplyShortcut, rect(dpi, x0 + pw - 100, c1 + 30, x0 + pw - 16, c1 + 58)));
                    out.push((Zone::SetPresetCycle, rect(dpi, x0 + 124, c1 + 66, x0 + 468, c1 + 94)));
                    out.push((Zone::SetMicCycle, rect(dpi, x0 + 578, c1 + 66, x0 + pw - 16, c1 + 94)));
                    // Card 2: Dictation & Text insertion
                    let c2 = sy + 130;
                    let split = x0 + 484;
                    out.push((Zone::HandsFree, rect(dpi, x0 + 12, c2 + 36, split - 12, c2 + 66)));
                    out.push((Zone::SoundCues, rect(dpi, x0 + 12, c2 + 78, split - 12, c2 + 108)));
                    out.push((Zone::Live, rect(dpi, x0 + 12, c2 + 120, split - 12, c2 + 150)));
                    for i in 0..2 {
                        out.push((
                            Zone::DeliveryMode(i),
                            seg_item_rect(dpi, split + 28, c2 + 40, x0 + pw - split - 44, 32, 2, i),
                        ));
                    }
                    // Card 3: Appearance, Active Tray Icon Color & Updates
                    let c3 = sy + 302;
                    out.push((Zone::Autostart, rect(dpi, x0 + pw - 58, c3 + 32, x0 + pw - 16, c3 + 54)));
                    for i in 0..3 {
                        out.push((
                            Zone::Theme(i),
                            seg_item_rect(dpi, x0 + pw - 276, c3 + 66, 260, 28, 3, i),
                        ));
                    }
                    let sw_count = config::ACTIVE_ICON_PRESETS.len() as i32;
                    let sw_gap = 6;
                    let sw_start = 186;
                    let sw_w = (pw - sw_start - 16 - (sw_count - 1) * sw_gap) / sw_count;
                    for i in 0..config::ACTIVE_ICON_PRESETS.len() {
                        let sx = x0 + sw_start + (i as i32) * (sw_w + sw_gap);
                        out.push((Zone::SetIconColor(i), rect(dpi, sx, c3 + 106, sx + sw_w, c3 + 134)));
                    }
                    out.push((Zone::CheckUpdates, rect(dpi, x0 + 16, c3 + 146, x0 + 172, c3 + 174)));
                    if !view.model_updating && view.download.is_none() {
                        out.push((Zone::CheckModelUpdates, rect(dpi, x0 + 16, c3 + 186, x0 + 172, c3 + 214)));
                        if view.model_updates_ready > 0 {
                            out.push((Zone::UpdateModels, rect(dpi, x0 + pw - 142, c3 + 186, x0 + pw - 16, c3 + 214)));
                        }
                    }
                }
                SETTINGS_LANGUAGES => {
                    out.push((Zone::CycleLangMode, rect(dpi, x0 + pw - 236, sy, x0 + pw, sy + 30)));
                    let list_top = sy + 40;
                    let list_bot = y0 + ph;
                    let can_remove_any = view.installed.len() > 1;
                    for (i, pack) in langs::PACKS.iter().enumerate() {
                        let top = list_top - m.scroll_langs + (i as i32) * PACK_ROW;
                        let bot = top + PACK_ROW;
                        if bot <= list_top || top >= list_bot {
                            continue;
                        }
                        let installed = view.installed.iter().any(|f| f == pack.file);
                        let removable = can_remove_any && view.removable.iter().any(|f| f == pack.file);
                        let downloading = view.download.as_ref().is_some_and(|(f, _, _)| f == pack.file);
                        let btn = rect(
                            dpi,
                            x0 + pw - 114,
                            (top + 15).max(list_top),
                            x0 + pw - 16,
                            (top + 45).min(list_bot),
                        );
                        if !downloading {
                            if !installed {
                                if !pack_download_busy(view) {
                                    out.push((Zone::DownloadPack(i), btn));
                                }
                            } else if removable {
                                out.push((Zone::RemovePack(i), btn));
                            }
                        }
                    }
                }
                SETTINGS_AI => {
                    // Card 1: Inline Connection & Credentials
                    let c1 = sy + 20;
                    for i in 0..2 {
                        out.push((Zone::AiProvider(i), seg_item_rect(dpi, x0 + 130, c1 + 38, pw - 146, 28, 2, i)));
                    }
                    let presets = ai_polish::AI_PRESETS.len();
                    for i in 0..presets {
                        out.push((Zone::AiPreset(i), chip_item_rect(dpi, x0 + 130, c1 + 74, pw - 146, 26, presets, i)));
                    }
                    out.push((Zone::Edit(EditField::AiEndpoint), rect(dpi, x0 + 130, c1 + 108, x0 + pw - 16, c1 + 136)));
                    out.push((Zone::Edit(EditField::AiModel), rect(dpi, x0 + 130, c1 + 144, x0 + pw - 16, c1 + 172)));
                    out.push((Zone::Edit(EditField::AiApiKey), rect(dpi, x0 + 130, c1 + 180, x0 + pw - 122, c1 + 208)));
                    out.push((Zone::AiClearKey, rect(dpi, x0 + pw - 114, c1 + 180, x0 + pw - 16, c1 + 208)));
                    out.push((Zone::Edit(EditField::AiKeyEnv), rect(dpi, x0 + 130, c1 + 216, x0 + 460, c1 + 244)));
                    out.push((Zone::AiSave, rect(dpi, x0 + 16, c1 + 266, x0 + 174, c1 + 296)));
                    out.push((Zone::AiTest, rect(dpi, x0 + 184, c1 + 266, x0 + 334, c1 + 296)));
                    // Card 2: Timeouts & Shared Scope
                    let c2 = sy + 342;
                    out.push((Zone::AiTimeoutDown, rect(dpi, x0 + pw - 122, c2 + 34, x0 + pw - 96, c2 + 60)));
                    out.push((Zone::AiTimeoutUp, rect(dpi, x0 + pw - 42, c2 + 34, x0 + pw - 16, c2 + 60)));
                    out.push((Zone::OpenWritingTab, rect(dpi, x0 + pw - 220, c2 + 76, x0 + pw - 124, c2 + 104)));
                    out.push((Zone::OpenTranslateTab, rect(dpi, x0 + pw - 116, c2 + 76, x0 + pw - 16, c2 + 104)));
                }
                _ => {
                    if let Some(rec) = view.ai_activity_stats.recommended_timeout_secs
                        && rec > view.ai_polish.effective_timeout_secs()
                    {
                        out.push((Zone::AiActivityApplySuggested, rect(dpi, x0 + pw - 254, sy, x0 + pw - 112, sy + 26)));
                    }
                    if !view.ai_activity.is_empty() {
                        out.push((Zone::AiActivityClear, rect(dpi, x0 + pw - 102, sy, x0 + pw, sy + 26)));
                    }
                }
            }
        }
    }
    out.push((Zone::Close, rect(dpi, CARD_W - 44, 15, CARD_W - 14, 43)));
    out.retain(|(_, rc)| rc.right > rc.left && rc.bottom > rc.top);
    out
}

// Mouse and keyboard dispatch through the same hit regions. A zone, unlike
// an index, still identifies the same action after a download or view refresh.
fn next_zone(items: &[Zone], current: Option<Zone>, back: bool) -> Option<Zone> {
    let Some(index) = current.and_then(|z| items.iter().position(|&item| item == z)) else {
        return if back { items.last() } else { items.first() }.copied();
    };
    let delta = if back { items.len() - 1 } else { 1 };
    Some(items[(index + delta) % items.len()])
}

fn scroll_slot(m: &mut Model) -> Option<&mut i32> {
    match m.page {
        Page::History if m.hist_subtab == HIST_DICTATIONS => Some(&mut m.scroll_history),
        Page::Writing if m.writing_subtab == WRITING_VOCAB => Some(&mut m.scroll_vocab),
        Page::Writing if m.writing_subtab == WRITING_SNIPPETS => Some(&mut m.scroll_snippets),
        Page::Translate if m.translate_subview == TranslateSubview::Picker => Some(&mut m.scroll_profiles),
        Page::Settings if m.settings_subtab == SETTINGS_LANGUAGES => Some(&mut m.scroll_langs),
        Page::Settings if m.settings_subtab == SETTINGS_DIAG => Some(&mut m.scroll_ai_activity),
        _ => None,
    }
}

fn history_step(m: &mut Model, view: &View, back: bool) {
    let category = history_category(m.hist_category);
    let mut entries = view.history.iter().rev()
        .filter(|e| category.is_none_or(|cat| e.category == cat));
    let current = match m.keyboard {
        Some(Zone::HistorySelect(id)) => Some(id),
        _ => m.selected_history_id,
    };
    let pos = current.and_then(|id| entries.clone().position(|e| e.id == id));
    let index = match pos {
        Some(i) if back => i.saturating_sub(1),
        Some(i) => i + 1,
        None => 0,
    };
    let Some(entry) = entries.nth(index) else { return };
    let top = index.saturating_mul(60).min((i32::MAX - 60) as usize) as i32;
    m.scroll_history = m.scroll_history.clamp((top + 54 - (CONTENT_H - 132)).max(0), top);
    if m.selected_history_id != Some(entry.id) {
        m.scroll_history_detail = 0;
    }
    m.keyboard = Some(Zone::HistorySelect(entry.id));
    m.selected_history_id = Some(entry.id);
}

fn navigate(m: &mut Model, vk: u32, shift: bool, ctrl: bool, repeat: bool) -> bool {
    if m.capture_target.is_some() {
        return false;
    }
    match vk {
        0x09 if ctrl => {
            let count = Page::ALL.len();
            let delta = if shift { count - 1 } else { 1 };
            let next = Page::from_index((m.page.index() + delta) % count);
            m.keyboard = Some(Zone::Tab(next));
            return act(m, Zone::Tab(next));
        }
        0x09 => {
            let items: Vec<_> = zones(m, &lock_view()).into_iter()
                .map(|(zone, _)| zone)
                .collect();
            let current = m.focus.take().map(Zone::Edit).or(m.keyboard);
            m.keyboard = next_zone(&items, current, shift);
            m.confirm_clear = false;
            m.high_surrogate = None;
            // Tabbing into an editor lets the next keystroke go straight to it.
            if let Some(Zone::Edit(field)) = m.keyboard {
                sync_model_from_view(m, &lock_view());
                m.focus = Some(field);
            }
        }
        0x1B if m.confirm_clear => m.confirm_clear = false,
        0x1B if m.page == Page::Translate && m.translate_subview == TranslateSubview::Editor => {
            close_profile_editor(m);
            m.keyboard = None;
        }
        0x1B if m.page == Page::Translate && m.translate_subview == TranslateSubview::Offline => {
            close_offline_subview(m);
            m.keyboard = None;
        }
        0x1B => return act(m, Zone::Close),
        0x0D | 0x20 if !repeat => {
            if let Some(zone) = m.keyboard {
                let visible = zones(m, &lock_view()).iter().any(|(z, _)| *z == zone);
                if visible {
                    return act(m, zone);
                }
            }
        }
        0x25 | 0x27 if matches!(m.keyboard, Some(Zone::Tab(_))) => {
            return navigate(m, 0x09, vk == 0x25, true, repeat);
        }
        0x26 | 0x28 if m.page == Page::History && m.hist_subtab == HIST_DICTATIONS => {
            history_step(m, &lock_view(), vk == 0x26);
        }
        0x21..=0x24 => {
            let limit = max_scroll_for(m, &lock_view());
            if let Some(scroll) = scroll_slot(m) {
                *scroll = match vk {
                    0x21 => (*scroll - 220).max(0),
                    0x22 => scroll.saturating_add(220).min(limit),
                    0x23 => limit,
                    _ => 0,
                };
                m.keyboard = None;
            }
        }
        _ => {}
    }
    false
}

fn inside(rc: &RECT, p: POINT) -> bool {
    p.x >= rc.left && p.x < rc.right && p.y >= rc.top && p.y < rc.bottom
}

// ---------------------------------------------------------------------------
// Window Thread & WndProc
// ---------------------------------------------------------------------------

pub fn spawn(tx: Sender<Event>, start_hidden: bool) -> Result<Home, String> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, String>>();
    let handle = thread::Builder::new()
        .name(String::from("walkie-home"))
        .spawn(move || run(tx, start_hidden, ready_tx))
        .map_err(|e| format!("could not start the window thread: {e}"))?;

    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(hwnd)) => Ok(Home { hwnd: hwnd as HWND, handle: Some(handle) }),
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => Err(String::from("the window did not report back within 5 s")),
    }
}

fn run(tx: Sender<Event>, start_hidden: bool, ready: Sender<Result<isize, String>>) {
    let work = work_area(unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) })
        .unwrap_or_else(|| RECT {
            left: 0,
            top: 0,
            right: unsafe { GetSystemMetrics(SM_CXSCREEN) },
            bottom: unsafe { GetSystemMetrics(SM_CYSCREEN) },
        });
    let dpi = fit_dpi(screen_dpi(), &work);
    let Some(families) = Families::new() else {
        let _ = ready.send(Err(String::from("GDI+ is not available, so the window cannot draw")));
        return;
    };

    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = wide(CLASS_NAME);
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: icon::app_icon(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);

        let width = px(W, dpi);
        let height = px(H, dpi);
        let (x, y) = start_position(&work, width, height);
        let title = wide("Walkie");
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_LAYERED,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            x,
            y,
            width,
            height,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            let _ = ready.send(Err(String::from("could not create the window")));
            return;
        }
        icon::set_window_icon(hwnd);

        let model = Box::new(Model::new(tx, dpi, families));
        let raw = Box::into_raw(model);
        windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            raw as isize,
        );

        HWND_SLOT.store(hwnd as isize, Ordering::Relaxed);
        if !start_hidden {
            redraw(hwnd);
            ShowWindow(hwnd, SW_SHOW);
        }
        let _ = ready.send(Ok(hwnd as isize));

        let mut msg: MSG = std::mem::zeroed();
        loop {
            let got = windows_sys::Win32::UI::WindowsAndMessaging::GetMessageW(
                &mut msg,
                std::ptr::null_mut(),
                0,
                0,
            );
            if got == 0 || got == -1 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let raw = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        )
    } as *mut Model;

    match msg {
        WM_PAINT => {
            let mut ps: windows_sys::Win32::Graphics::Gdi::PAINTSTRUCT =
                unsafe { std::mem::zeroed() };
            let hdc = unsafe { windows_sys::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps) };
            if !hdc.is_null() {
                unsafe { windows_sys::Win32::Graphics::Gdi::EndPaint(hwnd, &ps) };
            }
            unsafe { redraw(hwnd) };
            0
        }
        WM_ERASEBKGND => 1,
        windows_sys::Win32::UI::WindowsAndMessaging::WM_SETTINGCHANGE |
        windows_sys::Win32::UI::WindowsAndMessaging::WM_THEMECHANGED => {
            if unsafe { IsWindowVisible(hwnd) != 0 } {
                unsafe { redraw(hwnd) };
            }
            0
        }
        WM_CLOSE => {
            if !raw.is_null() {
                let m = unsafe { &mut *raw };
                m.confirm_clear = false;
                cancel_inline_capture(m);
            }
            unsafe { ShowWindow(hwnd, SW_HIDE) };
            0
        }
        WM_HOME_CAPTURED => {
            if !raw.is_null() {
                finish_inline_capture(unsafe { &mut *raw });
            }
            unsafe { redraw(hwnd) };
            0
        }
        WM_HOME_REFRESH => {
            if !raw.is_null() {
                let m = unsafe { &mut *raw };
                let view = lock_view();
                sync_model_from_view(m, &view);
                clamp_scroll(m, &view);
            }
            // Opening the window paints from the latest view. Avoid building
            // a full layered bitmap for updates while the window is hidden.
            if unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 } {
                unsafe { redraw(hwnd) };
            }
            0
        }
        WM_HOME_PROF_ASYNC => {
            if !raw.is_null() {
                let m = unsafe { &mut *raw };
                let results = std::mem::take(&mut *PROF_ASYNC.lock().unwrap_or_else(|error| error.into_inner()));
                for msg_item in results {
                    apply_prof_async(m, msg_item);
                }
            }
            unsafe { redraw(hwnd) };
            0
        }
        WM_KEYDOWN => {
            if !raw.is_null() {
                let vk = wparam as u32;
                let down = |key: i32| unsafe { GetKeyState(key) } < 0;
                // Ctrl+V (AltGr counts as Ctrl+Alt) or Shift+Insert. The clipboard is
                // read before the model is borrowed: its owner may answer slowly.
                let paste = (vk == 0x56 && down(0x11) && !down(0x12)) || (vk == 0x2D && down(0x10));
                let pasted = if paste && unsafe { (*raw).focus.is_some() } { clipboard_text(hwnd) } else { None };
                let m = unsafe { &mut *raw };
                if vk == 0x09 || (m.focus.is_none() && matches!(vk, 0x0D | 0x1B | 0x20..=0x28)) {
                    // Ignore auto-repeat on action keys, especially Delete and Clear.
                    let hide = navigate(m, vk, down(0x10), down(0x11), lparam & (1 << 30) != 0);
                    if hide {
                        unsafe { ShowWindow(hwnd, SW_HIDE) };
                    } else {
                        unsafe { redraw(hwnd) };
                    }
                    return 0;
                }
                if let Some(field) = m.focus {
                    let changed = match vk {
                        _ if paste => pasted.is_some_and(|text| type_into_field(m, field, &text)),
                        0x1B => { m.focus = None; true } // VK_ESCAPE
                        0x0D => { // VK_RETURN
                            match field {
                                EditField::SetChord => {
                                    apply_win_shortcut(m);
                                    m.focus = None;
                                }
                                EditField::OfflineShortcut => {
                                    save_offline_shortcut(m);
                                    m.focus = None;
                                }
                                EditField::VocabFrom => {
                                    m.focus = Some(EditField::VocabTo);
                                }
                                EditField::VocabTo => {
                                    submit_smart_rule(m, SmartRule::Vocabulary);
                                }
                                EditField::SnippetTrigger => {
                                    m.focus = Some(EditField::SnippetExpansion);
                                }
                                EditField::SnippetExpansion => {
                                    submit_smart_rule(m, SmartRule::Snippet);
                                }
                                _ => {
                                    m.focus = None;
                                }
                            }
                            true
                        }
                        0x08 => { // VK_BACK
                            if let Some(target) = active_field_mut(m, field) {
                                target.pop();
                                on_field_edited(m, field);
                                true
                            } else {
                                false
                            }
                        }
                        _ => false,
                    };
                    if changed {
                        unsafe { redraw(hwnd) };
                    }
                }
            }
            0
        }
        WM_CHAR => {
            if !raw.is_null() {
                let m = unsafe { &mut *raw };
                if let Some(field) = m.focus
                    && let Some(ch) = pair_utf16(&mut m.high_surrogate, wparam as u16)
                    && !ch.is_control()
                    && type_into_field(m, field, ch.encode_utf8(&mut [0; 4]))
                {
                    unsafe { redraw(hwnd) };
                }
            }
            0
        }
        WM_DPICHANGED => {
            if !raw.is_null() && lparam != 0 {
                let suggested = unsafe { *(lparam as *const RECT) };
                let asked = (wparam & 0xffff) as i32;
                let monitor = unsafe { MonitorFromRect(&suggested, MONITOR_DEFAULTTONEAREST) };
                let dpi = work_area(monitor).map_or(asked, |work| fit_dpi(asked, &work));
                {
                    let m = unsafe { &mut *raw };
                    m.fonts = Fonts::new(&m.families, dpi);
                    m.dpi = dpi;
                }
                // The suggested place; the size differs from it only when the scale is
                // capped, and then the window keeps the same centre line.
                let width = px(W, dpi);
                let left = suggested.left + (suggested.right - suggested.left - width) / 2;
                unsafe {
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        left,
                        suggested.top,
                        width,
                        px(H, dpi),
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    redraw(hwnd);
                }
            }
            0
        }
        WM_HOME_QUIT => {
            if !raw.is_null() {
                let m = unsafe { &mut *raw };
                m.confirm_clear = false;
                cancel_inline_capture(m);
            }
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_HOME_SHOW => {
            unsafe {
                redraw(hwnd);
                ShowWindow(hwnd, SW_SHOW);
                SetForegroundWindow(hwnd);
                SetFocus(hwnd);
            }
            0
        }
        WM_HOME_HIDE => {
            if !raw.is_null() {
                let m = unsafe { &mut *raw };
                m.confirm_clear = false;
                cancel_inline_capture(m);
            }
            unsafe { ShowWindow(hwnd, SW_HIDE) };
            0
        }
        WM_HOME_OPEN => {
            if !raw.is_null() {
                let m = unsafe { &mut *raw };
                cancel_inline_capture(m);
                open_route(m, wparam, lparam.max(0) as usize);
                if m.page == Page::Settings && m.settings_subtab == SETTINGS_DIAG {
                    refresh_ai_activity(m);
                } else {
                    let view = lock_view();
                    sync_model_from_view(m, &view);
                    clamp_scroll(m, &view);
                }
                unsafe {
                    redraw(hwnd);
                    ShowWindow(hwnd, SW_SHOW);
                    SetForegroundWindow(hwnd);
                    SetFocus(hwnd);
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            if raw.is_null() {
                return 0;
            }
            let (need_track, changed) = {
                let m = unsafe { &mut *raw };
                let need_track = !m.tracking;
                if need_track {
                    m.tracking = true;
                }
                let point = point_of(lparam);
                m.pointer = Some(point);
                let hover = {
                    let view = lock_view();
                    zones(m, &view).into_iter().rev().find(|(_, r)| inside(r, point)).map(|(z, _)| z)
                };
                let changed = hover != m.hover;
                if changed {
                    m.hover = hover;
                }
                (need_track, changed)
            };
            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe { TrackMouseEvent(&mut tme) };
            }
            if changed {
                unsafe { redraw(hwnd) };
            }
            0
        }
        WM_MOUSELEAVE => {
            if raw.is_null() {
                return 0;
            }
            let changed = {
                let m = unsafe { &mut *raw };
                m.tracking = false;
                m.pointer = None;
                m.hover.take().is_some()
            };
            if changed {
                unsafe { redraw(hwnd) };
            }
            0
        }
        WM_LBUTTONDOWN => {
            if raw.is_null() {
                return 0;
            }
            let point = point_of(lparam);
            let (hit, drag_header) = {
                let m = unsafe { &mut *raw };
                m.keyboard = None;
                let hit = {
                    let view = lock_view();
                    zones(m, &view).into_iter().rev().find(|(_, r)| inside(r, point)).map(|(z, _)| z)
                };
                let drag = hit.is_none() && point.y < px(SHADOW + HEADER_H + 6, m.dpi);
                if !drag {
                    m.pressed = hit;
                }
                (hit, drag)
            };
            if drag_header {
                unsafe {
                    ReleaseCapture();
                    SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0);
                }
                return 0;
            }
            if hit.is_some() {
                unsafe {
                    SetFocus(hwnd);
                    SetCapture(hwnd);
                }
            } else if !raw.is_null() {
                unsafe { (*raw).focus = None };
            }
            unsafe { redraw(hwnd) };
            0
        }
        WM_LBUTTONUP => {
            if raw.is_null() {
                return 0;
            }
            let pressed = unsafe { (*raw).pressed.take() };
            unsafe { ReleaseCapture() };
            let point = point_of(lparam);
            let hide_after = {
                let m = unsafe { &mut *raw };
                if let Some(zone) = pressed {
                    let still = {
                        let view = lock_view();
                        zones(m, &view)
                            .into_iter()
                            .rev()
                            .find(|(_, r)| inside(r, point))
                            .map(|(z, _)| z)
                    };
                    if still == Some(zone) { act(m, zone) } else { false }
                } else {
                    false
                }
            };
            if hide_after {
                unsafe { ShowWindow(hwnd, SW_HIDE) };
            } else {
                unsafe { redraw(hwnd) };
            }
            0
        }
        WM_CAPTURECHANGED => {
            if !raw.is_null() && unsafe { (*raw).pressed.take().is_some() } {
                unsafe { redraw(hwnd) };
            }
            0
        }
        WM_MOUSEWHEEL => {
            if raw.is_null() {
                return 0;
            }
            let changed = {
                let m = unsafe { &mut *raw };
                let delta = ((wparam >> 16) & 0xffff) as u16 as i16 as i32;
                let over_hist_detail = m.page == Page::History
                    && m.hist_subtab == HIST_DICTATIONS
                    && m.pointer.is_some_and(|pt| inside(&history_detail_rect(m.dpi), pt));
                if over_hist_detail {
                    let limit = {
                        let view = lock_view();
                        active_history(m, &view).map_or(0, history_detail_max_scroll)
                    };
                    if limit <= 0 {
                        false
                    } else {
                        let next = scroll_next(m.scroll_history_detail, delta, limit);
                        let changed = next != m.scroll_history_detail;
                        m.scroll_history_detail = next;
                        changed
                    }
                } else {
                    let limit = {
                        let view = lock_view();
                        max_scroll_for(m, &view)
                    };
                    if limit <= 0 {
                        false
                    } else if let Some(cur) = scroll_slot(m) {
                        let next = scroll_next(*cur, delta, limit);
                        let changed = next != *cur;
                        *cur = next;
                        changed
                    } else {
                        false
                    }
                }
            };
            if changed {
                unsafe { redraw(hwnd) };
            }
            0
        }
        WM_DESTROY => {
            unsafe { settings::cancel_chord_capture(hwnd) };
            HWND_SLOT.store(0, Ordering::Relaxed);
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
                    hwnd,
                    windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                    0,
                )
            };
            if !raw.is_null() {
                drop(unsafe { Box::from_raw(raw) });
            }
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn point_of(lparam: LPARAM) -> POINT {
    let v = lparam as u32;
    POINT { x: (v & 0xffff) as u16 as i16 as i32, y: ((v >> 16) & 0xffff) as u16 as i16 as i32 }
}

fn scroll_next(current: i32, wheel_delta: i32, limit: i32) -> i32 {
    const WHEEL_STEP_DIP: i32 = 56;
    (current - wheel_delta * WHEEL_STEP_DIP / 120).clamp(0, limit)
}

/// A list that got shorter must not stay scrolled past its end.
fn clamp_scroll(m: &mut Model, view: &View) {
    let limit = max_scroll_for(m, view);
    match m.page {
        Page::History if m.hist_subtab == HIST_DICTATIONS => {
            m.scroll_history = m.scroll_history.clamp(0, limit);
            let detail_limit = active_history(m, view).map_or(0, history_detail_max_scroll);
            m.scroll_history_detail = m.scroll_history_detail.clamp(0, detail_limit);
        }
        Page::Writing if m.writing_subtab == WRITING_VOCAB => {
            m.scroll_vocab = m.scroll_vocab.clamp(0, limit);
        }
        Page::Writing if m.writing_subtab == WRITING_SNIPPETS => {
            m.scroll_snippets = m.scroll_snippets.clamp(0, limit);
        }
        Page::Translate if m.translate_subview == TranslateSubview::Picker => {
            m.scroll_profiles = m.scroll_profiles.clamp(0, limit);
        }
        Page::Settings if m.settings_subtab == SETTINGS_LANGUAGES => {
            m.scroll_langs = m.scroll_langs.clamp(0, limit);
        }
        Page::Settings if m.settings_subtab == SETTINGS_DIAG => {
            m.scroll_ai_activity = m.scroll_ai_activity.clamp(0, limit);
        }
        _ => {}
    }
}

fn sync_offline_from_snapshot(m: &mut Model, snap: &OfflineSnapshot) {
    let key = (snap.prefs.enabled, snap.prefs.shortcut.clone());
    if m.offline_loaded_prefs.as_ref() != Some(&key) {
        m.offline_enabled = snap.prefs.enabled;
        m.offline_shortcut = snap.prefs.shortcut.clone();
        m.offline_loaded_prefs = Some(key);
    }
    if !m.offline_langs_inited {
        let target = snap.preferred_target();
        let from_code = if target == "en" { "fa" } else { "en" };
        m.offline_from = OfflineSnapshot::language_index(from_code);
        m.offline_to = OfflineSnapshot::language_index(target);
        m.offline_langs_inited = true;
    }
    if snap.status != m.offline_last_snap_status {
        m.offline_last_snap_status = snap.status.clone();
        if !snap.status.is_empty() {
            m.offline_local_status = None;
        }
    }
}

fn sync_ai_from_view(m: &mut Model, view: &View) {
    let key = (
        view.ai_polish.provider,
        view.ai_polish.endpoint.clone(),
        view.ai_polish.model.clone(),
        view.ai_polish.api_key_env.clone(),
    );
    if m.ai_saving {
        if view.ai_test_status.as_deref() == Some("Saved") {
            m.ai_saving = false;
            m.ai_dirty = false;
            m.ai_draft_api_key.clear();
            m.ai_clear_saved_key = false;
            m.ai_local_status = None;
            m.ai_draft_provider = key.0;
            m.ai_draft_endpoint = key.1.clone();
            m.ai_draft_model = key.2.clone();
            m.ai_draft_key_env = key.3.clone();
            m.ai_loaded = Some(key);
            return;
        }
        if view.ai_test_status.as_deref().is_some_and(|s| s.starts_with("Error:")) {
            m.ai_saving = false;
            m.ai_local_status = None;
            return;
        }
    }
    if m.ai_loaded.as_ref() != Some(&key) {
        m.ai_draft_provider = key.0;
        m.ai_draft_endpoint = key.1.clone();
        m.ai_draft_model = key.2.clone();
        m.ai_draft_key_env = key.3.clone();
        m.ai_draft_api_key.clear();
        m.ai_clear_saved_key = false;
        m.ai_dirty = false;
        m.ai_loaded = Some(key);
    }
}

fn sync_model_from_view(m: &mut Model, view: &View) {
    if crate::app::shortcut_changed(&mut m.chord_loaded, &view.chord) {
        m.chord_draft = view.chord.clone();
        m.chord_hint = None;
    }
    if !m.prof_dirty && m.prof_saving.is_none() {
        let mut cfg = view.translation.clone();
        if cfg.profiles.is_empty() {
            cfg.profiles = TranslationConfig::default().profiles;
        }
        m.prof_index = m.prof_index.min(cfg.profiles.len().saturating_sub(1));
        m.prof_draft = Some(cfg);
    }
    sync_ai_from_view(m, view);
    if let Some(snap) = lock_offline_opt() {
        sync_offline_from_snapshot(m, &snap);
    }
}

fn ensure_prof_draft(m: &mut Model) -> &mut TranslationConfig {
    if m.prof_draft.is_none() {
        let mut cfg = lock_view().translation.clone();
        if cfg.profiles.is_empty() {
            cfg.profiles = TranslationConfig::default().profiles;
        }
        m.prof_index = m.prof_index.min(cfg.profiles.len().saturating_sub(1));
        m.prof_draft = Some(cfg);
    }
    m.prof_draft.as_mut().unwrap()
}

fn profile_edited(model: &mut Model) {
    model.prof_dirty = true;
    model.prof_test_rev = model.prof_test_rev.wrapping_add(1);
    model.prof_status = String::from("Unsaved changes — click Save changes to apply.");
    model.prof_status_ok = None;
}

fn snapshot_profile_editor(m: &mut Model) {
    let draft = ensure_prof_draft(m).clone();
    m.prof_edit_snapshot = Some((draft, m.prof_index, m.prof_dirty));
}

fn close_profile_editor(m: &mut Model) {
    m.prof_edit_snapshot = None;
    m.translate_subview = TranslateSubview::Picker;
    m.offline_return_to_editor = false;
    m.focus = None;
    cancel_inline_capture(m);
}

fn close_offline_subview(m: &mut Model) {
    let return_editor = m.offline_return_to_editor
        && m.prof_draft
            .as_ref()
            .map_or_else(|| !lock_view().translation.profiles.is_empty(), |c| !c.profiles.is_empty());
    m.translate_subview = if return_editor {
        TranslateSubview::Editor
    } else {
        TranslateSubview::Picker
    };
    m.offline_return_to_editor = false;
    m.focus = None;
    cancel_inline_capture(m);
}

fn save_offline_shortcut(m: &mut Model) {
    m.offline_local_status = None;
    let _ = m.tx.send(Event::Offline(crate::offline::Action::Save(
        m.offline_enabled,
        m.offline_shortcut.clone(),
    )));
}

fn build_ai_draft_config(m: &Model, view: &View) -> AiPolishConfig {
    let mut cfg = view.ai_polish.clone();
    cfg.provider = m.ai_draft_provider;
    cfg.endpoint = m.ai_draft_endpoint.trim().to_owned();
    cfg.model = m.ai_draft_model.trim().to_owned();
    cfg.api_key_env = m.ai_draft_key_env.trim().to_owned();
    cfg.timeout_secs = cfg.effective_timeout_secs();
    cfg.discard_inherited_env(&view.ai_polish);
    cfg
}

fn submit_smart_rule(m: &mut Model, kind: SmartRule) {
    match kind {
        SmartRule::Vocabulary => {
            if let Some(cmd) = kind.command(&m.vocab_from, &m.vocab_to) {
                let _ = m.tx.send(Event::Cmd(cmd));
                m.vocab_from.clear();
                m.vocab_to.clear();
                m.vocab_hint = None;
                m.focus = None;
            } else {
                m.vocab_hint = Some(String::from("Enter both Spoken and Written text to add a rule."));
                m.focus = Some(if m.vocab_from.trim().is_empty() {
                    EditField::VocabFrom
                } else {
                    EditField::VocabTo
                });
            }
        }
        SmartRule::Snippet => {
            if let Some(cmd) = kind.command(&m.snippet_trigger, &m.snippet_expansion) {
                let _ = m.tx.send(Event::Cmd(cmd));
                m.snippet_trigger.clear();
                m.snippet_expansion.clear();
                m.snippet_hint = None;
                m.focus = None;
            } else {
                m.snippet_hint = Some(String::from("Enter both Trigger phrase and Expansion text."));
                m.focus = Some(if m.snippet_trigger.trim().is_empty() {
                    EditField::SnippetTrigger
                } else {
                    EditField::SnippetExpansion
                });
            }
        }
    }
}

fn apply_prof_async(m: &mut Model, msg_item: ProfAsync) {
    match msg_item {
        ProfAsync::Saved { id, result } => {
            if matches!(&m.prof_saving, Some(pending) if pending.id == id) {
                let pending = m.prof_saving.take().unwrap();
                match result {
                    Err(error) => {
                        m.prof_status = error;
                        m.prof_status_ok = Some(false);
                    }
                    Ok(()) if pending.quick_enable && !m.prof_dirty => {
                        m.prof_index = m.prof_index.min(pending.snapshot.profiles.len().saturating_sub(1));
                        m.prof_draft = Some(pending.snapshot);
                        m.prof_dirty = false;
                        if m.translate_subview == TranslateSubview::Editor {
                            m.translate_subview = TranslateSubview::Picker;
                        }
                        m.prof_status = String::from("✓ Translation settings saved.");
                        m.prof_status_ok = Some(true);
                    }
                    Ok(()) if m.prof_draft.as_ref() == Some(&pending.snapshot) => {
                        m.prof_dirty = false;
                        if m.translate_subview == TranslateSubview::Editor {
                            m.translate_subview = TranslateSubview::Picker;
                        }
                        m.prof_status = String::from("✓ Translation settings saved.");
                        m.prof_status_ok = Some(true);
                    }
                    Ok(()) => {
                        m.prof_status = String::from("Saved. Newer edits have not been saved.");
                        m.prof_status_ok = None;
                    }
                }
            }
        }
        ProfAsync::Tested { rev, result } => {
            if m.prof_test_rev == rev {
                m.prof_status_ok = Some(result.is_ok());
                m.prof_status = result.unwrap_or_else(|error| error);
            }
        }
    }
}

fn submit_profile_draft(m: &mut Model) {
    if m.prof_saving.is_some() {
        return;
    }
    m.prof_test_rev = m.prof_test_rev.wrapping_add(1);
    let primary = lock_view().chord.clone();
    let cfg = ensure_prof_draft(m).clone();
    if let Err(err) = cfg.validated_bindings(&primary) {
        m.prof_status = err;
        m.prof_status_ok = Some(false);
    } else {
        match cfg.submit(&m.tx) {
            Ok(id) => {
                m.prof_saving = Some(PendingProfSave { id, snapshot: cfg, quick_enable: false });
                m.prof_status = String::from("Saving…");
                m.prof_status_ok = None;
            }
            Err(err) => {
                m.prof_status = err;
                m.prof_status_ok = Some(false);
            }
        }
    }
}

fn submit_quick_enable_from(
    m: &mut Model,
    saved: &TranslationConfig,
    translation_enabled: bool,
    primary: &str,
) {
    if m.prof_dirty || m.prof_saving.is_some() || translation_enabled || saved.enabled {
        return;
    }
    m.prof_test_rev = m.prof_test_rev.wrapping_add(1);
    let mut cfg = saved.clone();
    if cfg.profiles.is_empty() {
        cfg.profiles = TranslationConfig::default().profiles;
    }
    cfg.enabled = true;
    if let Err(err) = cfg.validated_bindings(primary) {
        m.prof_status = err;
        m.prof_status_ok = Some(false);
    } else {
        match cfg.submit(&m.tx) {
            Ok(id) => {
                m.prof_saving = Some(PendingProfSave { id, snapshot: cfg, quick_enable: true });
                m.prof_status = String::from("Saving…");
                m.prof_status_ok = None;
            }
            Err(err) => {
                m.prof_status = err;
                m.prof_status_ok = Some(false);
            }
        }
    }
}

fn active_field_mut(m: &mut Model, field: EditField) -> Option<&mut String> {
    match field {
        EditField::SetChord => return Some(&mut m.chord_draft),
        EditField::OfflineShortcut => return Some(&mut m.offline_shortcut),
        EditField::AiEndpoint => return Some(&mut m.ai_draft_endpoint),
        EditField::AiModel => return Some(&mut m.ai_draft_model),
        EditField::AiApiKey => return Some(&mut m.ai_draft_api_key),
        EditField::AiKeyEnv => return Some(&mut m.ai_draft_key_env),
        EditField::VocabFrom => return Some(&mut m.vocab_from),
        EditField::VocabTo => return Some(&mut m.vocab_to),
        EditField::SnippetTrigger => return Some(&mut m.snippet_trigger),
        EditField::SnippetExpansion => return Some(&mut m.snippet_expansion),
        _ => {}
    }
    let idx = m.prof_index;
    let cfg = ensure_prof_draft(m);
    let clamped = idx.min(cfg.profiles.len().saturating_sub(1));
    match field {
        EditField::ProfCycle => Some(&mut cfg.cycle_shortcut),
        EditField::ProfName => cfg.profiles.get_mut(clamped).map(|p| &mut p.name),
        EditField::ProfTarget => cfg.profiles.get_mut(clamped).map(|p| &mut p.target),
        EditField::ProfShortcut => cfg.profiles.get_mut(clamped).map(|p| &mut p.shortcut),
        EditField::ProfInstruction => cfg.profiles.get_mut(clamped).map(|p| &mut p.instruction),
        _ => None,
    }
}

fn on_field_edited(m: &mut Model, field: EditField) {
    match field {
        EditField::SetChord => {}
        EditField::ProfCycle
        | EditField::ProfName
        | EditField::ProfTarget
        | EditField::ProfShortcut
        | EditField::ProfInstruction => profile_edited(m),
        EditField::OfflineShortcut => {
            m.offline_local_status = None;
        }
        EditField::AiEndpoint | EditField::AiModel | EditField::AiKeyEnv => {
            m.ai_dirty = true;
            m.ai_local_status = None;
        }
        EditField::AiApiKey => {
            m.ai_dirty = true;
            if !m.ai_draft_api_key.is_empty() {
                m.ai_clear_saved_key = false;
            }
            m.ai_local_status = None;
        }
        EditField::VocabFrom | EditField::VocabTo => {
            m.vocab_hint = None;
        }
        EditField::SnippetTrigger | EditField::SnippetExpansion => {
            m.snippet_hint = None;
        }
    }
}

/// Join the UTF-16 units that `WM_CHAR` delivers one at a time.
fn pair_utf16(pending: &mut Option<u16>, unit: u16) -> Option<char> {
    let high = pending.take();
    match unit {
        0xD800..=0xDBFF => {
            *pending = Some(unit);
            None
        }
        0xDC00..=0xDFFF => char::decode_utf16([high?, unit]).next()?.ok(),
        _ => char::from_u32(u32::from(unit)),
    }
}

/// Append typed or pasted text, up to `max_len` characters. A single-line field
/// turns line breaks into spaces. Returns whether anything was added.
fn append_text(target: &mut String, text: &str, multiline: bool, max_len: usize) -> bool {
    let room = max_len.saturating_sub(target.chars().count());
    let before = target.len();
    let text = text.replace("\r\n", "\n");
    let text = if multiline { text.as_str() } else { text.trim_end_matches(['\n', '\r']) };
    target.extend(
        text.chars()
            .filter_map(|ch| match ch {
                '\n' | '\r' if multiline => Some('\n'),
                '\n' | '\r' | '\t' => Some(' '),
                _ if ch.is_control() => None,
                _ => Some(ch),
            })
            .take(room),
    );
    target.len() != before
}

fn type_into_field(m: &mut Model, field: EditField, text: &str) -> bool {
    let (multiline, max_len) = match field {
        EditField::ProfInstruction => (true, 600),
        EditField::SnippetExpansion => (false, 512),
        EditField::AiEndpoint | EditField::AiApiKey => (false, 256),
        EditField::AiModel | EditField::AiKeyEnv | EditField::VocabFrom | EditField::VocabTo | EditField::SnippetTrigger => (false, 128),
        _ => (false, 64),
    };
    let changed = active_field_mut(m, field).is_some_and(|target| append_text(target, text, multiline, max_len));
    if changed {
        on_field_edited(m, field);
    }
    changed
}

/// The text on the clipboard; no field takes more than its first few thousand units.
fn clipboard_text(hwnd: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT as u32);
        let data = if handle.is_null() { std::ptr::null() } else { GlobalLock(handle) as *const u16 };
        let text = if data.is_null() {
            None
        } else {
            let units = std::slice::from_raw_parts(data, (GlobalSize(handle) / 2).min(4096));
            let end = units.iter().position(|&unit| unit == 0).unwrap_or(units.len());
            let text = String::from_utf16_lossy(&units[..end]);
            GlobalUnlock(handle);
            Some(text)
        };
        CloseClipboard();
        text
    }
}

fn start_inline_capture(m: &mut Model, target: CaptureTarget) {
    if m.capture_target == Some(target) {
        cancel_inline_capture(m);
        return;
    }
    cancel_inline_capture(m);
    m.focus = None;
    let hwnd = HWND_SLOT.load(Ordering::Relaxed) as HWND;
    if hwnd.is_null() {
        return;
    }
    match unsafe { settings::start_chord_capture(hwnd, WM_HOME_CAPTURED) } {
        Ok(()) => {
            m.capture_target = Some(target);
            match target {
                CaptureTarget::HoldToTalk => {
                    m.chord_hint = Some(String::from(
                        "Listening… press any key, mouse button, or chord (Esc cancels).",
                    ));
                }
                CaptureTarget::ProfCycle | CaptureTarget::ProfDirect => {
                    m.prof_status = String::from(
                        "Listening… press any key, mouse button, or chord (Esc cancels).",
                    );
                    m.prof_status_ok = None;
                }
                CaptureTarget::OfflineShortcut => {
                    m.offline_local_status = Some(String::from(
                        "Press your shortcut now. Esc cancels.",
                    ));
                }
            }
        }
        Err(err) => match target {
            CaptureTarget::HoldToTalk => m.chord_hint = Some(err),
            CaptureTarget::ProfCycle | CaptureTarget::ProfDirect => {
                m.prof_status = err;
                m.prof_status_ok = Some(false);
            }
            CaptureTarget::OfflineShortcut => {
                m.offline_local_status = Some(err);
            }
        },
    }
}

fn cancel_inline_capture(m: &mut Model) {
    if let Some(prev) = m.capture_target.take() {
        unsafe { settings::cancel_chord_capture(HWND_SLOT.load(Ordering::Relaxed) as HWND) };
        match prev {
            CaptureTarget::HoldToTalk => {
                m.chord_hint = Some(String::from("Recording cancelled."));
            }
            CaptureTarget::ProfCycle | CaptureTarget::ProfDirect => {
                m.prof_status = String::from("Shortcut recording cancelled.");
                m.prof_status_ok = None;
            }
            CaptureTarget::OfflineShortcut => {
                m.offline_local_status = Some(String::from("Shortcut unchanged."));
            }
        }
    }
}

fn finish_inline_capture(m: &mut Model) {
    let result = unsafe { settings::finish_chord_capture(HWND_SLOT.load(Ordering::Relaxed) as HWND) };
    let Some(target) = m.capture_target.take() else {
        return;
    };
    match result {
        Some(Captured::Chord(chord)) => {
            let desc = chord.describe();
            match target {
                CaptureTarget::HoldToTalk => {
                    if m.chord_loaded.is_none() {
                        m.chord_loaded = Some(lock_view().chord.clone());
                    }
                    m.chord_draft = desc.clone();
                    m.chord_hint = Some(format!("Captured {desc} — click Apply to activate."));
                }
                CaptureTarget::ProfCycle | CaptureTarget::ProfDirect => {
                    let low = desc.to_lowercase();
                    if low.len() == 1 && low.as_bytes()[0].is_ascii_alphanumeric() {
                        m.prof_status = String::from(
                            "Only a letter/digit was detected (Fn may be invisible on this keyboard). Try Ctrl+Alt+B or another chord.",
                        );
                        m.prof_status_ok = Some(false);
                    } else if target == CaptureTarget::ProfCycle {
                        let cfg = ensure_prof_draft(m);
                        cfg.cycle_shortcut = desc.clone();
                        profile_edited(m);
                        m.prof_status = format!("Captured {desc} — click Save changes to apply.");
                        m.prof_status_ok = None;
                    } else {
                        let idx = m.prof_index;
                        let cfg = ensure_prof_draft(m);
                        if let Some(p) = cfg.profiles.get_mut(idx) {
                            p.shortcut = desc.clone();
                            profile_edited(m);
                            m.prof_status = format!("Captured {desc} — click Save changes to apply.");
                            m.prof_status_ok = None;
                        }
                    }
                }
                CaptureTarget::OfflineShortcut => {
                    if !chord.modifier_only && !crate::platform::hotkey::is_mouse(chord.vk) {
                        m.offline_shortcut = desc.clone();
                        m.offline_local_status = Some(format!("Captured {desc} — click Save to use this shortcut."));
                    } else {
                        m.offline_local_status = Some(String::from("Use a keyboard combination or a function key."));
                    }
                }
            }
        }
        // `None`: a dialog took the recorder over.
        Some(Captured::Cancelled) | None => match target {
            CaptureTarget::HoldToTalk => m.chord_hint = Some(String::from("Shortcut unchanged.")),
            CaptureTarget::ProfCycle | CaptureTarget::ProfDirect => {
                m.prof_status = String::from("Shortcut unchanged.");
                m.prof_status_ok = None;
            }
            CaptureTarget::OfflineShortcut => {
                m.offline_local_status = Some(String::from("Shortcut unchanged."));
            }
        },
    }
}

fn apply_win_shortcut(m: &mut Model) {
    let text = m.chord_draft.trim().to_owned();
    let device = lock_view().device.clone();
    match Chord::parse(&text) {
        Ok(parsed) => {
            m.chord_draft = parsed.describe();
            m.chord_hint = Some(format!("Requested shortcut: {}", parsed.describe()));
            let _ = m.tx.send(Event::Cmd(Cmd::SetShortcutAndDevice {
                chord: parsed.describe().to_lowercase(),
                device,
            }));
        }
        Err(e) => {
            m.chord_hint = Some(e);
        }
    }
}

fn rgb_cr((r, g, b): (u8, u8, u8)) -> u32 {
    ((b as u32) << 16) | ((g as u32) << 8) | (r as u32)
}

/// The command for a control whose new value depends on the one shown now. The
/// view takes that value at once: the core loop may be busy for as long as a
/// dictation lasts, and the next click must build on this one. The view the core
/// publishes afterwards replaces it, so a failed change does not stay on screen.
fn view_command(view: &mut View, zone: Zone) -> Option<Cmd> {
    match zone {
        Zone::HandsFree => {
            view.hands_free = !view.hands_free;
            return Some(Cmd::SetHandsFree(view.hands_free));
        }
        Zone::Latinize => {
            view.latinize_english_terms = !view.latinize_english_terms;
            return Some(Cmd::SetLatinize(view.latinize_english_terms));
        }
        Zone::SoundCues => {
            view.sound_cues = !view.sound_cues;
            return Some(Cmd::SetSoundCues(view.sound_cues));
        }
        Zone::HistoryPersist | Zone::HistoryRaw => {
            if zone == Zone::HistoryPersist {
                view.history_enabled = !view.history_enabled;
            } else {
                view.store_raw_text = !view.store_raw_text;
            }
            return Some(Cmd::SetHistoryPolicy {
                enabled: view.history_enabled,
                store_raw: view.store_raw_text,
                retention_days: view.retention_days,
            });
        }
        Zone::RemoveVocab(idx) => {
            if idx >= view.custom_vocab.len() {
                return None;
            }
            view.custom_vocab.remove(idx);
            return Some(Cmd::RemoveVocab(idx));
        }
        Zone::RemoveSnippet(idx) => {
            if idx >= view.snippets.len() {
                return None;
            }
            view.snippets.remove(idx);
            return Some(Cmd::RemoveSnippet(idx));
        }
        Zone::CycleLangMode => {
            let next = match view.lang_mode.to_ascii_lowercase().as_str() {
                "auto" => "fa",
                "fa" => "en",
                "en" => "ar",
                "ar" => "ru",
                "ru" => "zh-Hans",
                "zh" | "zh-hans" => "es",
                "es" => "fr",
                "fr" => "de",
                "de" => "tr",
                _ => "auto",
            };
            view.lang_mode = next.to_owned();
            return Some(Cmd::SetLangMode(next.to_owned()));
        }
        Zone::SetMicCycle => {
            // Not listed yet, or nothing is plugged in: keep the saved microphone.
            if view.devices.is_empty() {
                return None;
            }
            let mut choices: Vec<Option<String>> = vec![None];
            choices.extend(view.devices.iter().cloned().map(Some));
            let pos = choices.iter().position(|d| *d == view.device).unwrap_or(0);
            view.device = choices[(pos + 1) % choices.len()].clone();
            return Some(Cmd::SetMicrophone(view.device.clone()));
        }
        Zone::AiPolishMode(mode) => {
            let mode = mode.min(3);
            if view.ai_polish.mode_index() == mode {
                return None;
            }
            view.ai_polish.set_mode_index(mode);
        }
        Zone::AiTimeoutDown | Zone::AiTimeoutUp => {
            let cur = view.ai_polish.effective_timeout_secs();
            let next = step_timeout_secs(cur, zone == Zone::AiTimeoutUp);
            if next == cur {
                return None;
            }
            view.ai_polish.timeout_secs = next;
        }
        Zone::AiActivityApplySuggested => {
            let rec = view.ai_activity_stats.recommended_timeout_secs?;
            view.ai_polish.timeout_secs = rec.clamp(MIN_POLISH_TIMEOUT_SECS, MAX_POLISH_TIMEOUT_SECS);
        }
        _ => return None,
    }
    Some(Cmd::SaveAiPolish {
        config: Box::new(view.ai_polish.clone()),
        api_key_update: None,
        clear_api_key: false,
    })
}

/// A pack or model download is running, so the app would ignore another one. The
/// language detector downloads on its own and blocks nothing.
fn pack_download_busy(view: &View) -> bool {
    view.model_updating || view.download.as_ref().is_some_and(|(file, _, _)| file != langs::DETECTOR)
}

fn act(m: &mut Model, zone: Zone) -> bool {
    if zone != Zone::HistoryClear {
        m.confirm_clear = false;
    }
    m.high_surrogate = None;
    if !matches!(zone, Zone::Edit(_)) {
        m.focus = None;
    }
    if !matches!(
        zone,
        Zone::SetRecordShortcut
            | Zone::ProfRecordCycle
            | Zone::ProfRecordDirect
            | Zone::OfflineRecordShortcut
    ) {
        cancel_inline_capture(m);
    }
    let send = |cmd: Cmd| {
        let _ = m.tx.send(Event::Cmd(cmd));
    };
    match zone {
        Zone::Close => return true,
        Zone::Tab(page) => {
            m.page = page;
            if page == Page::Settings {
                if m.settings_subtab == SETTINGS_GENERAL {
                    send(Cmd::RefreshDevices);
                } else if m.settings_subtab == SETTINGS_DIAG {
                    refresh_ai_activity(m);
                    return false;
                }
            }
            let view = lock_view();
            sync_model_from_view(m, &view);
            clamp_scroll(m, &view);
        }
        Zone::OpenTranslateTab => {
            m.page = Page::Translate;
            m.translate_subview = TranslateSubview::Picker;
            m.offline_return_to_editor = false;
            let view = lock_view();
            sync_model_from_view(m, &view);
            clamp_scroll(m, &view);
        }
        Zone::OpenWritingTab => {
            m.page = Page::Writing;
            m.writing_subtab = WRITING_STYLES;
            let view = lock_view();
            sync_model_from_view(m, &view);
        }
        Zone::OpenHistoryTab => {
            m.page = Page::History;
            m.hist_subtab = HIST_DICTATIONS;
            let view = lock_view();
            clamp_scroll(m, &view);
        }
        Zone::OpenHistoryStats => {
            m.page = Page::History;
            m.hist_subtab = HIST_STATS;
        }
        Zone::OpenSettingsTab => {
            send(Cmd::RefreshDevices);
            m.page = Page::Settings;
            m.settings_subtab = SETTINGS_GENERAL;
            let view = lock_view();
            sync_model_from_view(m, &view);
        }
        Zone::OpenSettingsLanguages => {
            m.page = Page::Settings;
            m.settings_subtab = SETTINGS_LANGUAGES;
            let view = lock_view();
            clamp_scroll(m, &view);
        }
        Zone::OpenSettingsAi => {
            m.page = Page::Settings;
            m.settings_subtab = SETTINGS_AI;
            let view = lock_view();
            sync_model_from_view(m, &view);
        }
        Zone::OpenSettingsDiag => {
            m.page = Page::Settings;
            m.settings_subtab = SETTINGS_DIAG;
            refresh_ai_activity(m);
        }
        Zone::OpenOffline => {
            if m.translate_subview != TranslateSubview::Offline {
                m.offline_return_to_editor =
                    m.page == Page::Translate && m.translate_subview == TranslateSubview::Editor;
            }
            send(Cmd::OpenOffline);
        }
        Zone::OfflineBack => close_offline_subview(m),
        Zone::OfflineToggleEnable => {
            m.offline_enabled = !m.offline_enabled;
            m.offline_local_status = Some(String::from("Click Save to apply shortcut changes."));
        }
        Zone::OfflineRecordShortcut => start_inline_capture(m, CaptureTarget::OfflineShortcut),
        Zone::OfflineSave => save_offline_shortcut(m),
        Zone::OfflineFromPrev => {
            let n = crate::tiny::LANGUAGES.len();
            if n > 0 {
                m.offline_from = (m.offline_from + n - 1) % n;
            }
        }
        Zone::OfflineFromNext => {
            let n = crate::tiny::LANGUAGES.len();
            if n > 0 {
                m.offline_from = (m.offline_from + 1) % n;
            }
        }
        Zone::OfflineToPrev => {
            let n = crate::tiny::LANGUAGES.len();
            if n > 0 {
                m.offline_to = (m.offline_to + n - 1) % n;
            }
        }
        Zone::OfflineToNext => {
            let n = crate::tiny::LANGUAGES.len();
            if n > 0 {
                m.offline_to = (m.offline_to + 1) % n;
            }
        }
        Zone::OfflineDownload => {
            let snap = lock_offline();
            let n = crate::tiny::LANGUAGES.len();
            let a = m.offline_from.min(n.saturating_sub(1));
            let b = m.offline_to.min(n.saturating_sub(1));
            if !snap.busy && a != b && a < n && b < n {
                m.offline_local_status = None;
                let _ = m.tx.send(Event::Offline(crate::offline::Action::Download(
                    crate::tiny::LANGUAGES[a].0.to_owned(),
                    crate::tiny::LANGUAGES[b].0.to_owned(),
                )));
            }
        }
        Zone::OfflineDefault => {
            let n = crate::tiny::LANGUAGES.len();
            let b = m.offline_to.min(n.saturating_sub(1));
            if b < n {
                m.offline_local_status = None;
                let _ = m.tx.send(Event::Offline(crate::offline::Action::Preferred(
                    crate::tiny::LANGUAGES[b].0.to_owned(),
                )));
            }
        }
        Zone::OfflineFavorite => {
            let n = crate::tiny::LANGUAGES.len();
            let b = m.offline_to.min(n.saturating_sub(1));
            if b < n {
                m.offline_local_status = None;
                let _ = m.tx.send(Event::Offline(crate::offline::Action::Favorite(
                    crate::tiny::LANGUAGES[b].0.to_owned(),
                )));
            }
        }
        Zone::OfflineRemove => {
            let snap = lock_offline();
            let n = crate::tiny::LANGUAGES.len();
            let b = m.offline_to.min(n.saturating_sub(1));
            if !snap.busy && b < n && snap.pack_flags(b) != (false, false) {
                m.offline_local_status = None;
                let _ = m.tx.send(Event::Offline(crate::offline::Action::Remove(
                    crate::tiny::LANGUAGES[b].0.to_owned(),
                )));
            }
        }
        Zone::OfflineCancel => {
            let snap = lock_offline();
            if snap.busy {
                m.offline_local_status = None;
                let _ = m.tx.send(Event::Offline(crate::offline::Action::Cancel));
            }
        }
        Zone::FinishOnboarding => {
            let view = lock_view();
            let chord_text = view.chord.clone();
            let device = view.device.clone();
            drop(view);
            let saved = Chord::parse(&chord_text)
                .map(|parsed| parsed.describe().to_lowercase())
                .unwrap_or_else(|_| chord_text.trim().to_ascii_lowercase());
            send(Cmd::SetShortcutAndDevice { chord: saved, device });
        }
        Zone::HistorySubtab(idx) => {
            m.hist_subtab = idx.min(HIST_STATS);
            let view = lock_view();
            clamp_scroll(m, &view);
        }
        Zone::SettingsSubtab(idx) => {
            m.settings_subtab = idx.min(SETTINGS_DIAG);
            if m.settings_subtab == SETTINGS_GENERAL {
                send(Cmd::RefreshDevices);
            }
            if m.settings_subtab == SETTINGS_DIAG {
                refresh_ai_activity(m);
            } else {
                let view = lock_view();
                sync_model_from_view(m, &view);
                clamp_scroll(m, &view);
            }
        }
        Zone::AiProvider(idx) => {
            let view = lock_view();
            sync_ai_from_view(m, &view);
            drop(view);
            let next = if idx == 1 { AiProvider::Ollama } else { AiProvider::OpenAiCompat };
            if m.ai_draft_provider != next {
                m.ai_draft_provider = next;
                if m.ai_draft_endpoint.trim().is_empty() {
                    m.ai_draft_endpoint = match next {
                        AiProvider::OpenAiCompat => String::from("https://api.openai.com/v1"),
                        AiProvider::Ollama => String::from("http://127.0.0.1:11434/v1"),
                    };
                }
                m.ai_dirty = true;
                m.ai_local_status = Some(String::from("Provider changed — click Save Connection to apply."));
            }
        }
        Zone::AiPreset(idx) => {
            if let Some(preset) = ai_polish::AI_PRESETS.get(idx) {
                let view = lock_view();
                sync_ai_from_view(m, &view);
                drop(view);
                m.ai_draft_provider = preset.provider;
                m.ai_draft_endpoint = preset.base_url.to_owned();
                m.ai_draft_model = preset.model.to_owned();
                m.ai_dirty = true;
                m.ai_local_status = Some(format!(
                    "Loaded {} preset — click Save Connection to apply.",
                    preset.label
                ));
            }
        }
        Zone::AiClearKey => {
            let has_saved = {
                let view = lock_view();
                sync_ai_from_view(m, &view);
                view.ai_has_saved_key
            };
            if !m.ai_draft_api_key.is_empty() {
                m.ai_draft_api_key.clear();
                m.ai_local_status = Some(String::from("Draft API key cleared."));
            } else if has_saved {
                m.ai_clear_saved_key = !m.ai_clear_saved_key;
                m.ai_dirty = true;
                m.ai_local_status = Some(if m.ai_clear_saved_key {
                    String::from("Saved API key will be removed when you click Save Connection.")
                } else {
                    String::from("Saved API key will be kept.")
                });
            }
        }
        Zone::AiSave => {
            let view = lock_view();
            sync_ai_from_view(m, &view);
            let cfg = build_ai_draft_config(m, &view);
            drop(view);
            let key = m.ai_draft_api_key.trim().to_owned();
            let api_key_update = (!key.is_empty()).then_some(key);
            let clear_api_key = m.ai_clear_saved_key && api_key_update.is_none();
            m.ai_saving = true;
            m.ai_local_status = Some(String::from("Saving connection…"));
            let _ = m.tx.send(Event::Cmd(Cmd::SaveAiPolish {
                config: Box::new(cfg),
                api_key_update,
                clear_api_key,
            }));
        }
        Zone::Edit(field) => {
            let view = lock_view();
            sync_model_from_view(m, &view);
            drop(view);
            m.focus = Some(field);
        }
        Zone::CopyLast(id) => {
            if let Some(t) = history_text_by_id(&lock_view(), id) {
                send(Cmd::CopyText(t));
            }
        }
        Zone::Live => send(Cmd::ToggleLive),
        Zone::HandsFree
        | Zone::Latinize
        | Zone::SoundCues
        | Zone::HistoryPersist
        | Zone::HistoryRaw
        | Zone::AiPolishMode(_)
        | Zone::AiTimeoutDown
        | Zone::AiTimeoutUp
        | Zone::AiActivityApplySuggested
        | Zone::CycleLangMode
        | Zone::SetMicCycle => {
            let command = view_command(&mut lock_view(), zone);
            if let Some(command) = command {
                send(command);
            }
        }
        Zone::RemoveVocab(_) | Zone::RemoveSnippet(_) => {
            // The next rule moves under the pointer at once, and the second half of a
            // double-click must not remove it as well.
            let pause = Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }));
            if m.last_remove.is_some_and(|at| at.elapsed() < pause) {
                return false;
            }
            let mut view = lock_view();
            if let Some(command) = view_command(&mut view, zone) {
                send(command);
                m.last_remove = Some(Instant::now());
                clamp_scroll(m, &view);
            }
        }
        Zone::Autostart => send(Cmd::ToggleAutostart),
        Zone::ActivityDay(day) => {
            m.selected_stats_day = Some(day.min(6));
        }
        Zone::CopyRecent(id) => {
            if let Some(t) = history_text_by_id(&lock_view(), id) {
                send(Cmd::CopyText(t));
            }
        }
        Zone::HistoryClear => {
            if m.confirm_clear {
                m.selected_history_id = None;
                m.scroll_history_detail = 0;
                send(Cmd::ClearHistory);
            }
            m.confirm_clear = !m.confirm_clear;
        }
        Zone::HistoryCat(idx) => {
            m.selected_history_id = None;
            m.hist_category = idx;
            m.scroll_history = 0;
            m.scroll_history_detail = 0;
        }
        Zone::HistorySelect(id) => {
            if m.selected_history_id != Some(id) {
                m.scroll_history_detail = 0;
            }
            m.selected_history_id = Some(id);
        }
        Zone::HistoryDetailScrollUp => {
            m.scroll_history_detail = (m.scroll_history_detail - 120).max(0);
        }
        Zone::HistoryDetailScrollDown => {
            let limit = {
                let v = lock_view();
                active_history(m, &v).map_or(0, history_detail_max_scroll)
            };
            m.scroll_history_detail = m.scroll_history_detail.saturating_add(120).min(limit);
        }
        Zone::HistoryCopySelected(id) => {
            if let Some(t) = history_text_by_id(&lock_view(), id) {
                send(Cmd::CopyText(t));
            }
        }
        Zone::HistoryDeleteSelected(id) => {
            let v = lock_view();
            if v.history.iter().any(|e| e.id == id) {
                m.selected_history_id = None;
                m.scroll_history_detail = 0;
                send(Cmd::DeleteHistory(id));
            }
        }
        Zone::WritingSubtab(idx) => {
            m.writing_subtab = idx.min(WRITING_SNIPPETS);
            let view = lock_view();
            clamp_scroll(m, &view);
        }
        Zone::CatStyle(cat_idx, style_idx) => {
            if let Some(&category) = AppCategory::ALL.get(cat_idx) {
                send(Cmd::SetAppStyle { category, style: WritingStyle::from_index(style_idx) });
            }
        }
        Zone::VocabPack(idx) => {
            if let Some(pack) = VOCAB_PACKS.get(idx) {
                send(Cmd::ToggleVocabPack(pack.id.to_owned()));
            }
        }
        Zone::AddRule(kind) => submit_smart_rule(m, kind),
        Zone::AiActivityClear => send(Cmd::ClearAiActivity),
        Zone::AiTest => {
            let view = lock_view();
            sync_ai_from_view(m, &view);
            let cfg = build_ai_draft_config(m, &view);
            drop(view);
            let draft_api_key = if m.ai_clear_saved_key && m.ai_draft_api_key.trim().is_empty() {
                Some(String::new())
            } else {
                let trimmed = m.ai_draft_api_key.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            };
            m.ai_local_status = None;
            let _ = m.tx.send(Event::Cmd(Cmd::TestAiPolish { config: Box::new(cfg), draft_api_key }));
        }
        Zone::DownloadPack(i) => {
            if let Some(pack) = langs::PACKS.get(i) {
                send(Cmd::DownloadPack(pack.file.to_owned()));
            }
        }
        Zone::RemovePack(i) => {
            if let Some(pack) = langs::PACKS.get(i) {
                send(Cmd::RemovePack(pack.file.to_owned()));
            }
        }
        Zone::DeliveryMode(idx) => {
            let mode = if idx == 1 { DeliveryMode::ClipboardPaste } else { DeliveryMode::DirectType };
            send(Cmd::SetDeliveryMode(mode));
        }
        Zone::Theme(idx) => {
            let theme = match idx {
                1 => ThemeMode::Light,
                2 => ThemeMode::Dark,
                _ => ThemeMode::System,
            };
            send(Cmd::SetTheme(theme));
        }
        Zone::SetRecordShortcut => start_inline_capture(m, CaptureTarget::HoldToTalk),
        Zone::SetPresetCycle => {
            let cur = m.chord_draft.trim().to_ascii_lowercase();
            let pos = WIN_SHORTCUT_PRESETS
                .iter()
                .position(|(label, cfg)| label.eq_ignore_ascii_case(&cur) || cfg.eq_ignore_ascii_case(&cur));
            let next = match pos {
                Some(i) => (i + 1) % WIN_SHORTCUT_PRESETS.len(),
                None => 0,
            };
            let (label, _) = WIN_SHORTCUT_PRESETS[next];
            m.chord_draft = label.to_owned();
            m.chord_hint = Some(format!("Selected {label} — click Apply to activate."));
        }
        Zone::SetApplyShortcut => apply_win_shortcut(m),
        Zone::SetIconColor(idx) => {
            if let Some((_, val, _)) = config::ACTIVE_ICON_PRESETS.get(idx) {
                send(Cmd::SetActiveIconColor((*val).to_owned()));
            }
        }
        Zone::ProfEnable => {
            let cfg = ensure_prof_draft(m);
            cfg.enabled = !cfg.enabled;
            profile_edited(m);
        }
        Zone::ProfEnableNow => {
            if !m.prof_dirty && m.prof_saving.is_none() {
                let (saved, translation_enabled, primary) = {
                    let v = lock_view();
                    (v.translation.clone(), v.translation_enabled, v.chord.clone())
                };
                submit_quick_enable_from(m, &saved, translation_enabled, &primary);
            }
        }
        Zone::ProfRemember => {
            let cfg = ensure_prof_draft(m);
            cfg.remember = !cfg.remember;
            profile_edited(m);
        }
        Zone::ProfCycleTimeout => {
            let cfg = ensure_prof_draft(m);
            cfg.timeout_secs = match cfg.timeout_secs {
                0..=10 => 15,
                11..=15 => 30,
                16..=30 => 60,
                _ => 10,
            };
            profile_edited(m);
        }
        Zone::ProfUseRow(request) => {
            // The core rejects stale revisions after a reorder or save.
            let _ = m.tx.send(Event::SelectProfile(request));
        }
        Zone::ProfEditRow(saved_idx) => {
            let saved_id = {
                let view = lock_view();
                sync_model_from_view(m, &view);
                view.translation.profiles.get(saved_idx).map(|p| p.id.clone())
            };
            if let Some(id) = saved_id {
                let pos = ensure_prof_draft(m)
                    .profiles
                    .iter()
                    .position(|p| p.id == id);
                match pos {
                    Some(draft_idx) => {
                        snapshot_profile_editor(m);
                        m.prof_index = draft_idx;
                        m.translate_subview = TranslateSubview::Editor;
                        m.prof_test_rev = m.prof_test_rev.wrapping_add(1);
                        m.prof_status.clear();
                        m.prof_status_ok = None;
                    }
                    None => {
                        m.prof_status = String::from(
                            "This profile was deleted in your unsaved draft — Save changes or Discard first.",
                        );
                        m.prof_status_ok = Some(false);
                    }
                }
            }
        }
        Zone::ProfScrollUp => {
            m.scroll_profiles = (m.scroll_profiles - PROF_ROW_H * 3).max(0);
        }
        Zone::ProfScrollDown => {
            let limit = prof_list_max_scroll(lock_view().voice_outputs.len());
            m.scroll_profiles = m.scroll_profiles.saturating_add(PROF_ROW_H * 3).min(limit);
        }
        Zone::ProfResumeDraft => {
            snapshot_profile_editor(m);
            let len = ensure_prof_draft(m).profiles.len();
            if len > 0 {
                m.prof_index = m.prof_index.min(len - 1);
                m.translate_subview = TranslateSubview::Editor;
            }
        }
        Zone::ProfBack => close_profile_editor(m),
        Zone::ProfCancel => {
            if m.prof_saving.is_some() { return false; }
            if let Some((draft, index, dirty)) = m.prof_edit_snapshot.take() {
                m.prof_draft = Some(draft);
                m.prof_index = index;
                m.prof_dirty = dirty;
                m.prof_status.clear();
                m.prof_status_ok = None;
                m.prof_test_rev = m.prof_test_rev.wrapping_add(1);
            }
            close_profile_editor(m);
        }
        Zone::ProfDiscard => {
            if m.prof_saving.is_none() {
                m.prof_dirty = false;
                m.translate_subview = TranslateSubview::Picker;
                m.offline_return_to_editor = false;
                m.prof_test_rev = m.prof_test_rev.wrapping_add(1);
                m.prof_status.clear();
                m.prof_status_ok = None;
                let view = lock_view();
                sync_model_from_view(m, &view);
            }
        }
        Zone::ProfMoveUp => {
            let idx = m.prof_index;
            if idx > 0 {
                let next = ensure_prof_draft(m).move_profile(idx, -1);
                m.prof_index = next;
                profile_edited(m);
            }
        }
        Zone::ProfMoveDown => {
            let idx = m.prof_index;
            let len = ensure_prof_draft(m).profiles.len();
            if idx + 1 < len {
                let next = ensure_prof_draft(m).move_profile(idx, 1);
                m.prof_index = next;
                profile_edited(m);
            }
        }
        Zone::ProfAdd => {
            snapshot_profile_editor(m);
            let next = ensure_prof_draft(m).add();
            m.prof_index = next;
            m.translate_subview = TranslateSubview::Editor;
            profile_edited(m);
            m.prof_status = String::from("New profile added to draft — edit fields below, then Save changes.");
            m.prof_status_ok = None;
        }
        Zone::ProfReset => {
            let idx = m.prof_index;
            let cfg = ensure_prof_draft(m);
            let was_custom = idx < cfg.profiles.len() && cfg.reset_label(idx) == "Delete";
            let next = cfg.reset_or_delete(idx);
            m.prof_index = next;
            profile_edited(m);
            if was_custom {
                m.translate_subview = TranslateSubview::Picker;
                m.prof_status = String::from("Profile removed from draft — click Save changes to apply.");
                m.prof_status_ok = None;
            } else {
                m.prof_status = String::from("Preset reset in draft — click Save changes to apply.");
                m.prof_status_ok = None;
            }
        }
        Zone::ProfEngine(engine) => {
            let idx = m.prof_index;
            if let Some(profile) = ensure_prof_draft(m).profiles.get_mut(idx) {
                profile.offline = engine == 1;
                profile_edited(m);
            }
        }
        Zone::ProfActive => {
            let idx = m.prof_index;
            let cfg = ensure_prof_draft(m);
            if let Some(p) = cfg.profiles.get_mut(idx) {
                p.enabled = !p.enabled;
                profile_edited(m);
            }
        }
        Zone::ProfInCycle => {
            let idx = m.prof_index;
            let cfg = ensure_prof_draft(m);
            if let Some(p) = cfg.profiles.get_mut(idx).filter(|p| p.enabled) {
                p.in_cycle = !p.in_cycle;
                profile_edited(m);
            }
        }
        Zone::ProfRecordCycle => start_inline_capture(m, CaptureTarget::ProfCycle),
        Zone::ProfRecordDirect => start_inline_capture(m, CaptureTarget::ProfDirect),
        Zone::ProfClearShortcut => {
            let idx = m.prof_index;
            let cfg = ensure_prof_draft(m);
            if let Some(p) = cfg.profiles.get_mut(idx) {
                p.shortcut.clear();
                profile_edited(m);
            }
        }
        Zone::ProfTest => {
            m.prof_test_rev = m.prof_test_rev.wrapping_add(1);
            let (primary, provider) = {
                let v = lock_view();
                (v.chord.clone(), v.ai_polish.clone())
            };
            let idx = m.prof_index;
            let cfg = ensure_prof_draft(m).clone();
            if let Err(err) = cfg.validated_bindings(&primary) {
                m.prof_status = err;
                m.prof_status_ok = Some(false);
            } else if let Some(profile) = cfg.profiles.get(idx).cloned() {
                let rev = m.prof_test_rev;
                let secs = cfg.timeout_secs;
                m.prof_status = String::from("Translating a sample…");
                m.prof_status_ok = None;
                let worker = std::thread::Builder::new().name(String::from("walkie-profile-test"));
                let worker = if profile.offline { worker.stack_size(8 * 1024 * 1024) } else { worker };
                let _ = worker.spawn(move || {
                    let result = translation::test_profile(&provider, &profile, secs);
                    post_profile_result(ProfAsync::Tested { rev, result });
                });
            }
        }
        Zone::ProfSave => {
            submit_profile_draft(m);
        }
        Zone::CheckUpdates => send(Cmd::CheckUpdates),
        Zone::CheckModelUpdates => {
            let v = lock_view();
            let ok = !v.model_updating && v.download.is_none();
            drop(v);
            if ok {
                send(Cmd::CheckModelUpdates);
            }
        }
        Zone::UpdateModels => {
            let v = lock_view();
            let ok = v.model_updates_ready > 0 && !v.model_updating && v.download.is_none();
            drop(v);
            if ok {
                send(Cmd::UpdateModels);
            }
        }
        Zone::Quit => send(Cmd::Quit),
    }
    false
}

// ---------------------------------------------------------------------------
// Painting (Walkie Signal Studio)
// ---------------------------------------------------------------------------

unsafe fn redraw(hwnd: HWND) {
    let raw = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        )
    } as *mut Model;
    if raw.is_null() {
        return;
    }
    let m = unsafe { &*raw };
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc) };

    if let Some(canvas) = Canvas::new(rc.right.max(1), rc.bottom.max(1)) {
        canvas.clear();
        let view = lock_view().clone();
        draw(m, &canvas, &view);
        canvas.present(hwnd);
    }
}

fn draw_brand_mark(c: &Canvas, dpi: i32, l: i32, t: i32) {
    // Deep ink rounded square with Walkie Teal waveform + cursor mark matching assets/tray/TrayIdle.png.
    let box_rc = rect(dpi, l, t, l + 30, t + 30);
    c.round(&box_rc, px(8, dpi) as f32, Some(0x001B_130E), None);
    let teal = rgb_cr(config::WALKIE_TEAL_RGB);
    let cy = t + 15;
    c.round(&rect(dpi, l + 5, cy - 4, l + 9, cy + 5), px(2, dpi) as f32, Some(teal), None);
    c.round(&rect(dpi, l + 11, cy - 8, l + 15, cy + 9), px(2, dpi) as f32, Some(teal), None);
    c.round(&rect(dpi, l + 17, cy - 5, l + 21, cy + 6), px(2, dpi) as f32, Some(teal), None);
    // Caret I-beam
    c.round(&rect(dpi, l + 23, cy - 8, l + 27, cy - 6), px(1, dpi) as f32, Some(teal), None);
    c.round(&rect(dpi, l + 24, cy - 8, l + 26, cy + 9), px(1, dpi) as f32, Some(teal), None);
    c.round(&rect(dpi, l + 23, cy + 7, l + 27, cy + 9), px(1, dpi) as f32, Some(teal), None);
}

fn draw_surface_card(c: &Canvas, p: &Palette, dpi: i32, l: i32, t: i32, r: i32, b: i32) {
    let rc = rect(dpi, l, t, r, b);
    c.round(&rc, px(12, dpi) as f32, Some(p.surface), Some((p.hairline, hair(dpi))));
}

fn draw_status_pill(
    c: &Canvas,
    p: &Palette,
    f: &Fonts,
    dpi: i32,
    l: i32,
    t: i32,
    r: i32,
    b: i32,
    text: &str,
    dot_col: u32,
    text_col: u32,
    neutral: bool,
) {
    let rc = rect(dpi, l, t, r, b);
    let rad = px((b - t) / 2, dpi) as f32;
    if neutral {
        c.round(&rc, rad, Some(p.surface_inset), None);
    } else {
        let alpha = if p.dark { 44 } else { 28 };
        c.round_tinted(&rc, rad, Some(fade(dot_col, alpha)), None);
    }
    let cy = SHADOW + (t + b) / 2;
    c.circle(px(SHADOW + l + 14, dpi), px(cy, dpi), px(3, dpi).max(3), dot_col);
    c.text(text, &rect(dpi, l + 24, t, r - 8, b), f.small_bold.as_ref(), text_col, Align::Left);
}

fn draw_segmented(
    c: &Canvas,
    p: &Palette,
    f: &Fonts,
    dpi: i32,
    l: i32,
    t: i32,
    w: i32,
    h: i32,
    labels: &[&str],
    selected: usize,
) {
    c.round(&rect(dpi, l, t, l + w, t + h), px(9, dpi) as f32, Some(p.surface_inset), None);
    let count = labels.len().max(1);
    for (i, &lbl) in labels.iter().enumerate() {
        let item = seg_item_rect(dpi, l, t, w, h, count, i);
        let is_sel = i == selected;
        if is_sel {
            c.round(&item, px(6, dpi) as f32, Some(p.surface), Some((p.hairline, hair(dpi))));
        }
        c.text(
            lbl,
            &item,
            if is_sel { f.small_bold.as_ref() } else { f.small.as_ref() },
            if is_sel { p.accent_text } else { p.text_secondary },
            Align::Center,
        );
    }
}

fn draw_switch(c: &Canvas, p: &Palette, dpi: i32, l: i32, t: i32, on: bool, hover: bool, enabled: bool) {
    let rc = rect(dpi, l, t, l + 42, t + 22);
    let rad = px(11, dpi) as f32;
    if !enabled {
        c.round_tinted(&rc, rad, Some(fade(p.surface_inset, 120)), None);
    } else if on {
        let fill = if hover { fade(p.accent_fill, 220) } else { fade(p.accent_fill, 255) };
        c.round_tinted(&rc, rad, Some(fill), None);
    } else {
        let fill = if hover { p.surface_hover } else { p.surface_inset };
        c.round(&rc, rad, Some(fill), Some((p.hairline, hair(dpi))));
    }
    let knob_r = px(8, dpi).max(5);
    let cy = px(SHADOW + t + 11, dpi);
    let cx = if on { px(SHADOW + l + 31, dpi) } else { px(SHADOW + l + 11, dpi) };
    c.circle(cx, cy, knob_r, if on { p.on_accent } else { p.text_secondary });
}

fn draw_button(
    c: &Canvas,
    p: &Palette,
    dpi: i32,
    l: i32,
    t: i32,
    r: i32,
    b: i32,
    label: &str,
    font: Option<&Font>,
    kind: Kind,
    hover: bool,
) {
    let rc = rect(dpi, l, t, r, b);
    let rad = px(9, dpi) as f32;
    match kind {
        Kind::Primary => {
            let fill = if hover { p.accent_text } else { p.accent_fill };
            c.round(&rc, rad, Some(fill), None);
            c.text(label, &rc, font, p.on_accent, Align::Center);
        }
        Kind::Outline => {
            if hover {
                let alpha = if p.dark { 42 } else { 24 };
                c.round_tinted(
                    &rc,
                    rad,
                    Some(fade(p.accent_fill, alpha)),
                    Some((fade(p.accent_fill, 255), hair(dpi) * 1.2)),
                );
                c.text(label, &rc, font, p.accent_text, Align::Center);
            } else {
                c.round(&rc, rad, Some(p.surface), Some((p.hairline, hair(dpi))));
                c.text(label, &rc, font, p.text_primary, Align::Center);
            }
        }
        Kind::Quiet => {
            let fill = if hover { p.surface_hover } else { p.surface_inset };
            c.round(&rc, rad, Some(fill), None);
            c.text(label, &rc, font, p.text_primary, Align::Center);
        }
        Kind::Ghost => {
            if hover {
                c.round_tinted(&rc, rad, Some(fade(p.accent_fill, 28)), None);
            }
            c.text(label, &rc, font, p.accent_text, Align::Center);
        }
        Kind::DangerGhost => {
            if hover {
                c.round_tinted(&rc, rad, Some(fade(p.danger, 30)), None);
            }
            c.text(label, &rc, font, p.danger, Align::Center);
        }
    }
}

fn split_keycaps(chord: &str) -> Vec<String> {
    chord
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => String::from("Ctrl"),
            "alt" | "menu" => String::from("Alt"),
            "shift" => String::from("Shift"),
            "win" | "super" | "meta" => String::from("Win"),
            "rightctrl" => String::from("Right Ctrl"),
            "leftctrl" => String::from("Left Ctrl"),
            "rightalt" => String::from("Right Alt"),
            "leftalt" => String::from("Left Alt"),
            "rightshift" => String::from("Right Shift"),
            "leftshift" => String::from("Left Shift"),
            "pagedown" | "pgdn" => String::from("PgDn"),
            "pageup" | "pgup" => String::from("PgUp"),
            "fn" => String::from("Fn"),
            other => {
                let mut cs = other.chars();
                match cs.next() {
                    Some(ch) => format!("{}{}", ch.to_uppercase(), cs.as_str()),
                    None => String::new(),
                }
            }
        })
        .collect()
}

fn draw_keycap_strip(
    c: &Canvas,
    p: &Palette,
    f: &Fonts,
    dpi: i32,
    l: i32,
    t: i32,
    w: i32,
    h: i32,
    chord: &str,
    listening: bool,
) {
    c.round(&rect(dpi, l, t, l + w, t + h), px(12, dpi) as f32, Some(p.surface_inset), None);
    let caps = split_keycaps(chord);
    if caps.is_empty() {
        return;
    }
    let cap_h = 42;
    let gap = 8;
    let widths: Vec<i32> = caps
        .iter()
        .map(|k| {
            let n = k.chars().count() as i32;
            if n <= 2 { 52 } else { (32 + n * 10).clamp(64, 152) }
        })
        .collect();
    let total_w: i32 = widths.iter().sum::<i32>() + (caps.len().saturating_sub(1) as i32) * gap;
    let mut x = l + (w - total_w) / 2;
    let y = t + (h - cap_h) / 2;

    for (label, cw) in caps.iter().zip(widths.iter()) {
        // Bottom tactile depth lip
        let lip_alpha = if p.dark { 100 } else { 32 };
        c.round_tinted(
            &rect(dpi, x, y + 3, x + *cw, y + cap_h + 2),
            px(9, dpi) as f32,
            Some(fade(0x0000_0000, lip_alpha)),
            None,
        );
        // Keycap face
        let face = rect(dpi, x, y, x + *cw, y + cap_h);
        let stroke = if listening {
            Some((p.accent_fill, hair(dpi) * 1.6))
        } else {
            Some((p.hairline, hair(dpi)))
        };
        c.round(&face, px(8, dpi) as f32, Some(p.surface), stroke);
        c.text(
            label,
            &face,
            f.keycap.as_ref(),
            if listening { p.accent_text } else { p.text_primary },
            Align::Center,
        );
        x += *cw + gap;
    }
}

fn draw(m: &Model, c: &Canvas, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let p = palette(resolve_dark(view.theme));

    // Outer rounded window shell with soft drop shadow
    let shell = card(dpi);
    c.shadow(&shell, px(16, dpi) as f32, px(14, dpi), if p.dark { 130 } else { 72 });
    c.round(&shell, px(16, dpi) as f32, Some(p.canvas), Some((p.hairline, hair(dpi))));

    // Unified top header surface (clipped cleanly to top of window)
    let hdr_clip = c.clip(&rect(dpi, 1, 1, CARD_W - 1, HEADER_H));
    c.round(&rect(dpi, 1, 1, CARD_W - 1, HEADER_H + 16), px(15, dpi) as f32, Some(p.surface), None);
    c.unclip(hdr_clip);
    c.round(&rect(dpi, 0, HEADER_H - 1, CARD_W, HEADER_H), 0.0, Some(p.hairline), None);

    // Brand mark + Walkie title + version
    draw_brand_mark(c, dpi, 20, 14);
    c.text("Walkie", &rect(dpi, 58, 10, 160, 32), f.brand.as_ref(), p.text_primary, Align::Left);
    c.text(
        concat!("v", env!("CARGO_PKG_VERSION")),
        &rect(dpi, 58, 31, 160, 48),
        f.tiny.as_ref(),
        p.text_secondary,
        Align::Left,
    );

    // 5 Top Navigation Tabs with active Studio Teal underline
    for page in Page::ALL {
        let rc = nav_tab_rect(dpi, page);
        let sel = m.page == page;
        let hov = m.hover == Some(Zone::Tab(page));
        if sel {
            c.round_tinted(&rc, px(8, dpi) as f32, Some(fade(p.accent_fill, 28)), None);
        } else if hov {
            c.round(&rc, px(8, dpi) as f32, Some(p.surface_inset), None);
        }
        c.text(
            page.title(),
            &rc,
            if sel { f.body_bold.as_ref() } else { f.body.as_ref() },
            if sel { p.accent_text } else if hov { p.text_primary } else { p.text_secondary },
            Align::Center,
        );
        if sel {
            c.round(
                &RECT { left: rc.left + px(18, dpi), right: rc.right - px(18, dpi),
                    top: px(SHADOW + HEADER_H - 3, dpi), bottom: px(SHADOW + HEADER_H, dpi) },
                px(1, dpi) as f32,
                Some(p.accent_fill),
                None,
            );
        }
    }

    // Semantic Status Pill (Emerald Ready, Teal Active, Amber Warning)
    let (dot_col, txt_col) = match status_tone(&view.status) {
        StatusTone::Warning => (p.warn_dot, p.warn_text),
        StatusTone::Active => (p.accent_fill, p.accent_text),
        StatusTone::Ready => (p.ready_dot, p.ready_text),
    };
    let lang_tag = if view.lang_mode.eq_ignore_ascii_case("auto") { "Auto" } else { view.lang_mode.as_str() };
    let status_lbl = format!("{} · {}", view.status, lang_tag);
    draw_status_pill(c, &p, f, dpi, 734, 16, 902, 42, &status_lbl, dot_col, txt_col, false);

    // Close button
    let close_rc = rect(dpi, CARD_W - 44, 15, CARD_W - 14, 43);
    let close_hov = m.hover == Some(Zone::Close) || m.pressed == Some(Zone::Close);
    if close_hov {
        c.round(&close_rc, px(8, dpi) as f32, Some(p.surface_inset), None);
    }
    c.text(
        "×",
        &close_rc,
        f.heading.as_ref(),
        if close_hov { p.text_primary } else { p.text_secondary },
        Align::Center,
    );

    match m.page {
        Page::Home => draw_home(m, c, &p, view),
        Page::Writing => draw_writing(m, c, &p, view),
        Page::Translate => draw_translate(m, c, &p, view),
        Page::History => draw_history(m, c, &p, view),
        Page::Settings => draw_settings(m, c, &p, view),
    }
    if let Some(zone) = m.keyboard
        && let Some((_, rc)) = zones(m, view).into_iter().find(|(z, _)| *z == zone)
    {
        let pad = px(2, dpi).max(1);
        let ring = RECT { left: rc.left - pad, top: rc.top - pad,
            right: rc.right + pad, bottom: rc.bottom + pad };
        c.round(&ring, px(8, dpi) as f32, None, Some((p.accent_text, hair(dpi) * 2.0)));
    }
}

fn draw_home(m: &Model, c: &Canvas, p: &Palette, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let pw = CONTENT_W;
    let listening = view.status.starts_with("Listening");
    let tone = status_tone(&view.status);

    // Top Hero Card: Next dictation (active output, target & actual processing detail)
    draw_surface_card(c, p, dpi, x0, y0, x0 + pw, y0 + 96);
    c.round(
        &rect(dpi, x0 + 1, y0 + 8, x0 + 5, y0 + 88),
        px(2, dpi) as f32,
        Some(p.accent_fill),
        None,
    );
    c.text(
        "NEXT DICTATION",
        &rect(dpi, x0 + 18, y0 + 10, x0 + 158, y0 + 26),
        f.overline.as_ref(),
        p.accent_text,
        Align::Left,
    );
    let active_item = active_voice_output(view);
    let (active_badge, active_name, active_detail) = match active_item {
        Some(row) => (row.badge.as_str(), row.name.as_str(), row.detail.as_str()),
        None => ("DICT", "Dictation", "Same language · On device"),
    };
    let next_sub = if !view.onboarding_done {
        "· Ready to dictate — confirm shortcut below or start right away"
    } else if !view.translation_enabled {
        "· Normal dictation (translation switching off)"
    } else if active_item.is_some_and(|row| row.index.is_some()) {
        "· Translating speech on next hold"
    } else {
        "· Same-language dictation"
    };
    c.text(
        next_sub,
        &rect(dpi, x0 + 162, y0 + 10, x0 + pw - 204, y0 + 26),
        f.tiny.as_ref(),
        if !view.onboarding_done { p.accent_text } else { p.text_secondary },
        Align::Left,
    );

    let badge_alpha = if p.dark { 46 } else { 28 };
    c.round_tinted(
        &rect(dpi, x0 + 18, y0 + 32, x0 + 78, y0 + 58),
        px(8, dpi) as f32,
        Some(fade(p.accent_fill, badge_alpha)),
        None,
    );
    c.text(
        active_badge,
        &rect(dpi, x0 + 18, y0 + 32, x0 + 78, y0 + 58),
        f.small_bold.as_ref(),
        p.accent_text,
        Align::Center,
    );
    c.text_bidi(
        active_name,
        &rect(dpi, x0 + 88, y0 + 30, x0 + pw - 204, y0 + 58),
        f.title.as_ref(),
        f.persian_body.as_ref(),
        p.text_primary,
    );
    c.text(
        active_detail,
        &rect(dpi, x0 + 18, y0 + 64, x0 + pw - 204, y0 + 86),
        f.body.as_ref(),
        p.text_secondary,
        Align::Left,
    );
    draw_button(
        c,
        p,
        dpi,
        x0 + pw - 190,
        y0 + 30,
        x0 + pw - 16,
        y0 + 64,
        "Change output →",
        f.small_bold.as_ref(),
        Kind::Outline,
        m.hover == Some(Zone::OpenTranslateTab),
    );

    // 2-Column Body
    let body_y = y0 + 110;
    let body_b = y0 + CONTENT_H;
    let lw = 388;
    let rx = x0 + lw + 16;
    let rw = pw - lw - 16; // 516

    // Left Card A: Dictation Shortcut + First-run Start
    draw_surface_card(c, p, dpi, x0, body_y, x0 + lw, body_y + 204);
    c.text(
        "DICTATION SHORTCUT",
        &rect(dpi, x0 + 16, body_y + 12, x0 + lw - 16, body_y + 28),
        f.overline.as_ref(),
        p.accent_text,
        Align::Left,
    );
    draw_keycap_strip(c, p, f, dpi, x0 + 16, body_y + 36, lw - 32, 74, &view.chord, listening);
    c.text(
        "Hold to dictate · Release to type",
        &rect(dpi, x0 + 16, body_y + 118, x0 + lw - 16, body_y + 138),
        f.body_bold.as_ref(),
        p.text_primary,
        Align::Center,
    );
    c.text(
        if view.hands_free {
            "Double-tap for hands-free · Esc cancels"
        } else {
            "Press Esc while speaking to cancel"
        },
        &rect(dpi, x0 + 16, body_y + 140, x0 + lw - 16, body_y + 158),
        f.small.as_ref(),
        p.text_secondary,
        Align::Center,
    );
    if !view.onboarding_done {
        let half = (lw - 32 - 8) / 2;
        draw_button(
            c,
            p,
            dpi,
            x0 + 16,
            body_y + 166,
            x0 + 16 + half,
            body_y + 194,
            "Start dictating",
            f.small_bold.as_ref(),
            Kind::Primary,
            m.hover == Some(Zone::FinishOnboarding),
        );
        draw_button(
            c,
            p,
            dpi,
            x0 + 16 + half + 8,
            body_y + 166,
            x0 + lw - 16,
            body_y + 194,
            "Shortcut & mic…",
            f.small_bold.as_ref(),
            Kind::Quiet,
            m.hover == Some(Zone::OpenSettingsTab),
        );
    } else {
        draw_button(
            c,
            p,
            dpi,
            x0 + 16,
            body_y + 166,
            x0 + lw - 16,
            body_y + 194,
            "Change shortcut & mic…",
            f.small_bold.as_ref(),
            Kind::Quiet,
            m.hover == Some(Zone::OpenSettingsTab),
        );
    }

    // Left Card B: Microphone, Status & Permissions
    let st_y = body_y + 216;
    draw_surface_card(c, p, dpi, x0, st_y, x0 + lw, body_b);
    c.text(
        "MICROPHONE & STATUS",
        &rect(dpi, x0 + 16, st_y + 12, x0 + 230, st_y + 28),
        f.overline.as_ref(),
        p.accent_text,
        Align::Left,
    );
    let delivery_lbl = match view.delivery_mode {
        DeliveryMode::DirectType => "Direct typing",
        DeliveryMode::ClipboardPaste => "Clipboard paste",
    };
    c.text(
        delivery_lbl,
        &rect(dpi, x0 + 232, st_y + 12, x0 + lw - 16, st_y + 28),
        f.tiny.as_ref(),
        p.text_secondary,
        Align::Right,
    );
    let (dot_col, status_col) = match tone {
        StatusTone::Warning => (p.warn_dot, p.warn_text),
        StatusTone::Active => (p.accent_fill, p.accent_text),
        StatusTone::Ready => (p.ready_dot, p.ready_text),
    };
    c.circle(px(SHADOW + x0 + 22, dpi), px(SHADOW + st_y + 44, dpi), px(4, dpi).max(3), dot_col);
    c.text(
        &view.status,
        &rect(dpi, x0 + 34, st_y + 33, x0 + lw - 16, st_y + 55),
        f.body_bold.as_ref(),
        status_col,
        Align::Left,
    );
    c.text_wrap(
        &view.detail,
        &rect(dpi, x0 + 16, st_y + 57, x0 + lw - 16, st_y + 92),
        f.small.as_ref(),
        if tone == StatusTone::Warning { p.warn_text } else { p.text_secondary },
        Align::Left,
    );
    c.round(&rect(dpi, x0 + 16, st_y + 98, x0 + lw - 16, st_y + 99), 0.0, Some(p.hairline), None);

    let mic_name = truncate_chars(view.device.as_deref().unwrap_or("System Default"), 34);
    c.text("Microphone", &rect(dpi, x0 + 16, st_y + 106, x0 + 98, st_y + 130), f.small_bold.as_ref(), p.text_secondary, Align::Left);
    c.text(&mic_name, &rect(dpi, x0 + 102, st_y + 106, x0 + lw - 16, st_y + 130), f.small.as_ref(), p.text_primary, Align::Left);

    let speech_line = truncate_chars(&view.language_line(), 28);
    c.text("Speech", &rect(dpi, x0 + 16, st_y + 138, x0 + 98, st_y + 164), f.small_bold.as_ref(), p.text_secondary, Align::Left);
    c.text(&speech_line, &rect(dpi, x0 + 102, st_y + 138, x0 + lw - 80, st_y + 164), f.small.as_ref(), p.text_primary, Align::Left);
    draw_button(c, p, dpi, x0 + lw - 76, st_y + 138, x0 + lw - 16, st_y + 164, "Packs →", f.small_bold.as_ref(), Kind::Ghost, m.hover == Some(Zone::OpenSettingsLanguages));

    let writing_summary = home_writing_summary(&view.styles, &view.ai_polish, view.latinize_english_terms);
    let summary_font = if writing_summary.chars().count() > 33 { f.tiny.as_ref() } else { f.small.as_ref() };
    c.text("Writing", &rect(dpi, x0 + 16, st_y + 170, x0 + 98, st_y + 196), f.small_bold.as_ref(), p.text_secondary, Align::Left);
    c.text(&writing_summary, &rect(dpi, x0 + 102, st_y + 170, x0 + lw - 80, st_y + 196), summary_font, p.text_primary, Align::Left);
    draw_button(c, p, dpi, x0 + lw - 76, st_y + 170, x0 + lw - 16, st_y + 196, "Edit →", f.small_bold.as_ref(), Kind::Ghost, m.hover == Some(Zone::OpenWritingTab));

    let (perm_txt, perm_tone) = home_permissions_status(&view.status);
    let perm_col = match perm_tone {
        StatusTone::Warning => p.warn_text,
        StatusTone::Active => p.text_secondary,
        StatusTone::Ready => p.ready_text,
    };
    c.text("Permissions", &rect(dpi, x0 + 16, st_y + 204, x0 + 98, st_y + 228), f.small_bold.as_ref(), p.text_secondary, Align::Left);
    c.text(perm_txt, &rect(dpi, x0 + 102, st_y + 204, x0 + lw - 16, st_y + 228), f.small.as_ref(), perm_col, Align::Left);

    // Right Card C: Last Result + Copy
    draw_surface_card(c, p, dpi, rx, body_y, rx + rw, body_y + 204);
    c.text("Last result", &rect(dpi, rx + 16, body_y + 12, rx + rw - 126, body_y + 34), f.heading.as_ref(), p.text_primary, Align::Left);
    if let Some(last) = view.history.last() {
        draw_button(
            c, p, dpi,
            rx + rw - 114, body_y + 10, rx + rw - 16, body_y + 38,
            "Copy last", f.small_bold.as_ref(), Kind::Primary,
            m.hover == Some(Zone::CopyLast(last.id)),
        );
    } else {
        let btn_rc = rect(dpi, rx + rw - 114, body_y + 10, rx + rw - 16, body_y + 38);
        c.round(&btn_rc, px(9, dpi) as f32, Some(p.surface_inset), None);
        c.text("Copy last", &btn_rc, f.small_bold.as_ref(), p.text_tertiary, Align::Center);
    }
    c.round(&rect(dpi, rx + 16, body_y + 44, rx + rw - 16, body_y + 45), 0.0, Some(p.hairline), None);

    if let Some(last) = view.history.last() {
        let meta = home_entry_meta(last);
        c.text(
            &meta,
            &rect(dpi, rx + 16, body_y + 52, rx + rw - 16, body_y + 70),
            f.tiny.as_ref(),
            if last.ok { p.text_secondary } else { p.warn_text },
            Align::Left,
        );
        let box_rc = rect(dpi, rx + 16, body_y + 74, rx + rw - 16, body_y + 168);
        c.round(&box_rc, px(9, dpi) as f32, Some(p.surface_inset), None);
        let clip = c.clip(&box_rc);
        let shown = truncate_chars(&last.final_text, 240);
        c.text_wrap_bidi(
            &shown,
            &rect(dpi, rx + 26, body_y + 80, rx + rw - 26, body_y + 162),
            f.body.as_ref(),
            f.persian_body.as_ref(),
            p.text_primary,
        );
        c.unclip(clip);

        let footer_note = last_result_footer(last);
        c.text(
            &footer_note,
            &rect(dpi, rx + 16, body_y + 174, rx + rw - 16, body_y + 194),
            f.tiny.as_ref(),
            if last.ok { p.text_secondary } else { p.warn_text },
            Align::Left,
        );
    } else {
        c.text(
            "No dictations yet",
            &rect(dpi, rx + 24, body_y + 86, rx + rw - 24, body_y + 110),
            f.body_bold.as_ref(),
            p.text_primary,
            Align::Center,
        );
        c.text_wrap(
            &format!("Hold {} in any app and speak — your latest transcript appears here for one-click copy.", view.chord),
            &rect(dpi, rx + 36, body_y + 114, rx + rw - 36, body_y + 164),
            f.small.as_ref(),
            p.text_secondary,
            Align::Center,
        );
    }

    // Right Card D: Recent Dictations + links to History & 7-day stats
    let rec_y = body_y + 216;
    draw_surface_card(c, p, dpi, rx, rec_y, rx + rw, body_b);
    c.text("Recent dictations", &rect(dpi, rx + 16, rec_y + 12, rx + rw - 232, rec_y + 34), f.heading.as_ref(), p.text_primary, Align::Left);
    draw_button(c, p, dpi, rx + rw - 224, rec_y + 10, rx + rw - 124, rec_y + 36, "7-day stats", f.small_bold.as_ref(), Kind::Ghost, m.hover == Some(Zone::OpenHistoryStats));
    draw_button(c, p, dpi, rx + rw - 116, rec_y + 10, rx + rw - 12, rec_y + 36, "History →", f.small_bold.as_ref(), Kind::Ghost, m.hover == Some(Zone::OpenHistoryTab));
    c.round(&rect(dpi, rx + 16, rec_y + 44, rx + rw - 16, rec_y + 45), 0.0, Some(p.hairline), None);

    if view.history.len() <= 1 {
        c.text_wrap(
            "Earlier dictations appear here as you speak.\nOpen History for full transcripts and 7-day activity stats.",
            &rect(dpi, rx + 28, rec_y + 104, rx + rw - 28, rec_y + 164),
            f.small.as_ref(),
            p.text_secondary,
            Align::Center,
        );
    } else {
        for (i, e) in view.history.iter().rev().skip(1).take(3).enumerate() {
            let ry = rec_y + 52 + (i as i32) * 60;
            if i > 0 {
                c.round(&rect(dpi, rx + 16, ry, rx + rw - 16, ry + 1), 0.0, Some(p.hairline), None);
            }
            let meta = home_entry_meta(e);
            c.text(
                &meta,
                &rect(dpi, rx + 16, ry + 6, rx + rw - 86, ry + 22),
                f.tiny.as_ref(),
                if e.ok { p.text_secondary } else { p.warn_text },
                Align::Left,
            );
            let snippet: String = e.final_text.chars().take(68).collect();
            c.text_bidi(
                &snippet,
                &rect(dpi, rx + 16, ry + 24, rx + rw - 86, ry + 52),
                f.body.as_ref(),
                f.persian_body.as_ref(),
                p.text_primary,
            );
            draw_button(c, p, dpi, rx + rw - 76, ry + 14, rx + rw - 16, ry + 42, "Copy", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::CopyRecent(e.id)));
        }
    }
}

fn draw_history(m: &Model, c: &Canvas, p: &Palette, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let pw = CONTENT_W;

    c.text("History", &rect(dpi, x0, y0, x0 + 120, y0 + 28), f.title.as_ref(), p.text_primary, Align::Left);
    draw_segmented(
        c,
        p,
        f,
        dpi,
        x0 + 126,
        y0,
        260,
        30,
        &["Dictations", "7-day stats"],
        m.hist_subtab.min(HIST_STATS),
    );

    if m.hist_subtab == HIST_STATS {
        c.text(
            "Local 7-day dictation stats · Separate from AI diagnostics",
            &rect(dpi, x0 + 398, y0 + 4, x0 + pw, y0 + 26),
            f.small.as_ref(),
            p.text_secondary,
            Align::Right,
        );
        draw_history_stats(m, c, p, view);
        return;
    }

    let action = if m.confirm_clear { "Delete all" } else { "Clear history" };
    draw_button(c, p, dpi, x0 + pw - 116, y0, x0 + pw, y0 + 28, action,
        f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::HistoryClear));

    // Policy card
    draw_surface_card(c, p, dpi, x0, y0 + 38, x0 + pw, y0 + 80);
    c.text("Save dictations on this PC", &rect(dpi, x0 + 16, y0 + 48, x0 + 386, y0 + 70), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + 392, y0 + 48, view.history_enabled, m.hover == Some(Zone::HistoryPersist), true);
    c.text(
        "Keep original transcript (saved history only)",
        &rect(dpi, x0 + 472, y0 + 48, x0 + 852, y0 + 70),
        f.body.as_ref(),
        if view.history_enabled { p.text_primary } else { p.text_secondary },
        Align::Left,
    );
    draw_switch(c, p, dpi, x0 + 860, y0 + 48, view.store_raw_text, m.hover == Some(Zone::HistoryRaw), true);

    draw_segmented(c, p, f, dpi, x0, y0 + 90, pw, 32, &["All", "Email", "Chat", "Notes", "Code", "Term", "Other"], m.hist_category);

    let list_w = (pw - 16) / 2;
    let det_x = x0 + list_w + 16;
    let det_w = pw - 16 - list_w;
    let body_y = y0 + 132;
    let body_b = y0 + CONTENT_H;

    let selected = active_history(m, view);
    let summary = history::history_summary(
        history_count(view, m.hist_category), view.history.len(), view.history_enabled, view.retention_days,
    );
    let (description, color) = if m.confirm_clear {
        ("Delete all dictations? Press Esc to cancel.", p.danger)
    } else {
        (summary.as_str(), p.text_secondary)
    };
    c.text(description, &rect(dpi, x0 + 398, y0 + 2, x0 + pw - 124, y0 + 28),
        f.small.as_ref(), color, Align::Right);

    // Left scrollable list
    let vp = rect(dpi, x0, body_y, x0 + list_w, body_b);
    let saved = c.clip(&vp);
    if selected.is_none() {
        draw_surface_card(c, p, dpi, x0, body_y, x0 + list_w, body_b);
        let msg = if !view.history.is_empty() || view.history_enabled {
            "No dictations match this filter."
        } else {
            "History is off. Only dictations from this session appear here."
        };
        c.text_wrap(msg, &rect(dpi, x0 + 16, body_y + 24, x0 + list_w - 16, body_y + 76), f.small.as_ref(), p.text_secondary, Align::Left);
    } else {
        for (i, e) in visible_history(view, m) {
            let top = body_y - m.scroll_history + (i as i32) * 60;
            let bot = top + 54;
            if bot <= body_y || top >= body_b {
                continue;
            }
            let is_sel = selected.is_some_and(|row| row.id == e.id);
            let is_hov = m.hover == Some(Zone::HistorySelect(e.id));
            let row_rc = rect(dpi, x0, top, x0 + list_w, bot);
            if is_sel {
                let alpha = if p.dark { 42 } else { 26 };
                c.round_tinted(&row_rc, px(10, dpi) as f32, Some(fade(p.accent_fill, alpha)), Some((fade(p.accent_fill, 170), hair(dpi) * 1.2)));
            } else {
                let fill = if is_hov { p.surface_hover } else { p.surface };
                let border = if p.dark { Some((p.hairline, hair(dpi))) } else { None };
                c.round(&row_rc, px(10, dpi) as f32, Some(fill), border);
            }
            let dot_col = if e.ok { p.ready_dot } else { p.warn_dot };
            c.circle(px(SHADOW + x0 + 15, dpi), px(SHADOW + top + 16, dpi), px(3, dpi).max(2), dot_col);
            let meta = format!(
                "{} · {} · {}{}",
                e.app_name,
                history::history_time(e.ts),
                e.style.label(),
                if e.ok { "" } else { " · Not typed" }
            );
            c.text(&meta, &rect(dpi, x0 + 26, top + 7, x0 + list_w - 12, top + 24), f.tiny.as_ref(), p.text_secondary, Align::Left);
            let prev: String = e.final_text.chars().take(64).collect();
            c.text_bidi(
                &prev,
                &rect(dpi, x0 + 12, top + 24, x0 + list_w - 12, top + 49),
                f.body.as_ref(),
                f.persian_body.as_ref(),
                p.text_primary,
            );
        }
    }
    c.unclip(saved);

    // Right detail card
    draw_surface_card(c, p, dpi, det_x, body_y, det_x + det_w, body_b);
    c.round(&rect(dpi, det_x + 16, body_y + 46, det_x + det_w - 16, body_y + 47), 0.0, Some(p.hairline), None);
    c.round(&rect(dpi, det_x + 16, body_b - 54, det_x + det_w - 16, body_b - 53), 0.0, Some(p.hairline), None);
    if let Some(e) = selected {
        let layout = history_detail_layout(e);
        let detail_max_scroll = (layout.total_h - HIST_DETAIL_VP_H).max(0);
        let detail_scroll = m.scroll_history_detail.clamp(0, detail_max_scroll);
        let meta = history_detail_meta(e);
        let meta_r = if detail_max_scroll > 0 { det_x + det_w - 82 } else { det_x + det_w - 16 };
        c.text(
            &meta,
            &rect(dpi, det_x + 16, body_y + 12, meta_r, body_y + 38),
            f.small_bold.as_ref(),
            if e.ok { p.text_secondary } else { p.warn_text },
            Align::Left,
        );
        if detail_max_scroll > 0 {
            draw_button(
                c, p, dpi,
                det_x + det_w - 76, body_y + 10, det_x + det_w - 48, body_y + 36,
                "▲", f.tiny.as_ref(), Kind::Quiet,
                m.hover == Some(Zone::HistoryDetailScrollUp),
            );
            draw_button(
                c, p, dpi,
                det_x + det_w - 44, body_y + 10, det_x + det_w - 16, body_y + 36,
                "▼", f.tiny.as_ref(), Kind::Quiet,
                m.hover == Some(Zone::HistoryDetailScrollDown),
            );
        }

        let vp_top = body_y + HIST_DETAIL_TOP_OFF;
        let vp_bot = body_b - HIST_DETAIL_BOT_PAD;
        let vp_rc = rect(dpi, det_x + 16, vp_top, det_x + det_w - 16, vp_bot);
        let clip = c.clip(&vp_rc);
        let y_base = vp_top - detail_scroll;
        let text_r = det_x + det_w - 20;

        if let Some((top, box_h, note_txt)) = layout.note {
            let ny = y_base + top;
            let nb = ny + box_h;
            if nb > vp_top && ny < vp_bot {
                let note_rc = rect(dpi, det_x + 16, ny, text_r, nb);
                if !e.ok {
                    let alpha = if p.dark { 36 } else { 24 };
                    c.round_tinted(&note_rc, px(8, dpi) as f32, Some(fade(p.warn_dot, alpha)), None);
                } else {
                    c.round(&note_rc, px(8, dpi) as f32, Some(p.surface_inset), None);
                }
                c.text_wrap_bidi(
                    note_txt,
                    &rect(dpi, det_x + 24, ny + 5, text_r - 8, nb - 3),
                    f.small.as_ref(),
                    f.persian_body.as_ref(),
                    if e.ok { p.text_secondary } else { p.warn_text },
                );
            }
        }

        let (ft, fh, ref final_txt) = layout.final_block;
        let fy = y_base + ft;
        if fy + fh > vp_top && fy < vp_bot {
            c.text_wrap_bidi(
                final_txt.as_ref(),
                &rect(dpi, det_x + 16, fy, text_r, fy + fh),
                f.body.as_ref(),
                f.persian_detail.as_ref(),
                p.text_primary,
            );
        }

        if let Some((div_y, text_top, text_h, ref raw_txt)) = layout.raw {
            let dy = y_base + div_y;
            let ry = y_base + text_top;
            if ry + text_h > vp_top && dy < vp_bot {
                c.round(&rect(dpi, det_x + 16, dy, text_r, dy + 1), 0.0, Some(p.hairline), None);
                c.text(
                    "ORIGINAL TRANSCRIPT",
                    &rect(dpi, det_x + 16, dy + 5, text_r, dy + 21),
                    f.tiny.as_ref(),
                    p.text_tertiary,
                    Align::Left,
                );
                c.text_wrap_bidi(
                    raw_txt.as_ref(),
                    &rect(dpi, det_x + 16, ry, text_r, ry + text_h),
                    f.small.as_ref(),
                    f.persian_body.as_ref(),
                    p.text_secondary,
                );
            }
        }
        c.unclip(clip);

        if detail_max_scroll > 0 {
            let track_h = vp_bot - vp_top;
            let total_h = layout.total_h.max(track_h);
            let thumb_h = ((track_h as i64 * track_h as i64) / total_h as i64).clamp(24, track_h as i64) as i32;
            let travel = (track_h - thumb_h).max(0);
            let thumb_y = vp_top + ((detail_scroll as i64 * travel as i64) / detail_max_scroll as i64) as i32;
            c.round(
                &rect(dpi, det_x + det_w - 10, thumb_y, det_x + det_w - 7, thumb_y + thumb_h),
                px(2, dpi) as f32,
                Some(p.hairline),
                None,
            );
        }

        draw_button(c, p, dpi, det_x + 16, body_b - 44, det_x + det_w - 108, body_b - 12, "Copy text", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::HistoryCopySelected(e.id)));
        draw_button(c, p, dpi, det_x + det_w - 98, body_b - 44, det_x + det_w - 16, body_b - 12, "Delete", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::HistoryDeleteSelected(e.id)));
    } else {
        c.text("Select a dictation to inspect or copy.", &rect(dpi, det_x + 16, body_y + 12, det_x + det_w - 16, body_y + 38), f.small.as_ref(), p.text_secondary, Align::Left);
    }
}

fn draw_history_stats(m: &Model, c: &Canvas, p: &Palette, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let sy = CONTENT_Y + 42;
    let pw = CONTENT_W;

    // 3 Weekly KPI Cards
    let kpi_gap = 14;
    let kpi_w = (pw - kpi_gap * 2) / 3;
    let kpis = [
        ("WORDS IN 7 DAYS", view.weekly.total_words.to_string()),
        ("DICTATIONS", view.weekly.total_dictations.to_string()),
        ("WORDS PER MINUTE", view.weekly.avg_wpm.to_string()),
    ];
    for (i, (title, val)) in kpis.iter().enumerate() {
        let kx = x0 + (i as i32) * (kpi_w + kpi_gap);
        draw_surface_card(c, p, dpi, kx, sy, kx + kpi_w, sy + 92);
        c.text(title, &rect(dpi, kx + 18, sy + 16, kx + kpi_w - 18, sy + 32), f.overline.as_ref(), p.text_secondary, Align::Left);
        c.text(val, &rect(dpi, kx + 18, sy + 38, kx + kpi_w - 18, sy + 78), f.metric.as_ref(), p.text_primary, Align::Left);
    }

    // 7-Day Activity Chart Card
    let chart_y = sy + 104;
    draw_surface_card(c, p, dpi, x0, chart_y, x0 + pw, chart_y + 314);
    let hover_day = match m.hover {
        Some(Zone::ActivityDay(i)) => Some(i),
        _ => None,
    };
    let day = hover_day.or(m.selected_stats_day).unwrap_or(6).min(6);
    c.text("Last 7 days", &rect(dpi, x0 + 18, chart_y + 14, x0 + 210, chart_y + 38), f.heading.as_ref(), p.text_primary, Align::Left);
    c.text(&view.weekly.date(day), &rect(dpi, x0 + 220, chart_y + 16, x0 + 460, chart_y + 36), f.small_bold.as_ref(), p.accent_text, Align::Left);
    c.text(&view.weekly.details(day), &rect(dpi, x0 + 468, chart_y + 16, x0 + pw - 18, chart_y + 36), f.small.as_ref(), p.text_secondary, Align::Right);
    c.round(&rect(dpi, x0 + 18, chart_y + 46, x0 + pw - 18, chart_y + 47), 0.0, Some(p.hairline), None);

    let col_w = 114;
    let col_gap = 12;
    let start_x = x0 + (pw - (7 * col_w + 6 * col_gap)) / 2;
    let base_y = chart_y + 266;
    for i in 0..7 {
        let cx = start_x + (i as i32) * (col_w + col_gap);
        let is_active = day == i;
        if is_active {
            c.round_tinted(
                &rect(dpi, cx, chart_y + 60, cx + col_w, chart_y + 298),
                px(10, dpi) as f32,
                Some(fade(p.accent_fill, if p.dark { 36 } else { 22 })),
                None,
            );
        }
        let words = view.weekly.daily_words[i];
        if words > 0 {
            let bh = (view.weekly.fraction(i) * 164.0).round().max(6.0) as i32;
            let bar = rect(dpi, cx + 26, base_y - bh, cx + col_w - 26, base_y);
            let radius = (px(bh, dpi) as f32 * 0.5).min(px(6, dpi) as f32);
            if is_active {
                c.round(&bar, radius, Some(p.accent_fill), None);
            } else {
                c.round_tinted(&bar, radius, Some(fade(p.text_tertiary, if p.dark { 153 } else { 99 })), None);
            }
            c.text(
                &words.to_string(),
                &rect(dpi, cx + 4, base_y - bh - 24, cx + col_w - 4, base_y - bh - 4),
                if is_active { f.small_bold.as_ref() } else { f.tiny.as_ref() },
                if is_active { p.accent_text } else { p.text_secondary },
                Align::Center,
            );
        }
        c.text(
            &view.weekly.daily_labels[i],
            &rect(dpi, cx + 4, base_y + 6, cx + col_w - 4, base_y + 28),
            if i == 6 || is_active { f.small_bold.as_ref() } else { f.small.as_ref() },
            if i == 6 || is_active { p.accent_text } else { p.text_secondary },
            Align::Center,
        );
    }

    // Privacy & Separation Card
    let info_y = chart_y + 326;
    draw_surface_card(c, p, dpi, x0, info_y, x0 + pw, CONTENT_Y + CONTENT_H);
    c.text("PRIVACY & STORAGE", &rect(dpi, x0 + 18, info_y + 12, x0 + 260, info_y + 28), f.overline.as_ref(), p.accent_text, Align::Left);
    let storage_msg = history_stats_storage_note(view);
    c.text_wrap(
        storage_msg,
        &rect(dpi, x0 + 18, info_y + 32, x0 + pw - 204, info_y + 82),
        f.small.as_ref(),
        p.text_secondary,
        Align::Left,
    );
    draw_button(
        c,
        p,
        dpi,
        x0 + pw - 186,
        info_y + 32,
        x0 + pw - 16,
        info_y + 64,
        "AI diagnostics →",
        f.small_bold.as_ref(),
        Kind::Quiet,
        m.hover == Some(Zone::OpenSettingsDiag),
    );
}

fn draw_writing(m: &Model, c: &Canvas, p: &Palette, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let pw = CONTENT_W;

    c.text("Writing", &rect(dpi, x0, y0, x0 + 240, y0 + 28), f.title.as_ref(), p.text_primary, Align::Left);
    draw_segmented(c, p, f, dpi, x0 + pw - 420, y0, 420, 32, &["Styles", "Vocabulary", "Snippets"], m.writing_subtab.min(WRITING_SNIPPETS));

    let sy = y0 + 44;
    match m.writing_subtab {
        WRITING_STYLES => {
            c.text(
                "Set the default and per-app style. As spoken skips formatting and optional AI Polish.",
                &rect(dpi, x0, sy, x0 + pw, sy + 20),
                f.small.as_ref(),
                p.text_secondary,
                Align::Left,
            );
            let cat_w = 524;
            let ex_x = x0 + cat_w + 16;
            let ex_w = pw - cat_w - 16;
            draw_surface_card(c, p, dpi, x0, sy + 26, x0 + cat_w, sy + 26 + 82 * 6);
            for (i, cat) in AppCategory::ALL.iter().enumerate() {
                let ry = sy + 26 + (i as i32) * 82;
                if i > 0 {
                    c.round(&rect(dpi, x0 + 16, ry, x0 + cat_w - 16, ry + 1), 0.0, Some(p.hairline), None);
                }
                let lbl = if *cat == AppCategory::Other { "Default (Everything else)" } else { cat.label() };
                c.text(lbl, &rect(dpi, x0 + 16, ry + 16, x0 + cat_w - 236, ry + 38), f.body_bold.as_ref(), p.text_primary, Align::Left);
                c.text(cat.subtitle(), &rect(dpi, x0 + 16, ry + 40, x0 + cat_w - 236, ry + 62), f.tiny.as_ref(), p.text_secondary, Align::Left);
                draw_segmented(
                    c,
                    p,
                    f,
                    dpi,
                    x0 + cat_w - 224,
                    ry + 25,
                    208,
                    30,
                    &["As spoken", "Clean", "Formal"],
                    view.styles.get(*cat).to_index(),
                );
            }

            // Right Card 1: Optional AI Polish (2×2 4-mode control so all labels stay untruncated)
            draw_surface_card(c, p, dpi, ex_x, sy + 26, ex_x + ex_w, sy + 188);
            c.text("OPTIONAL AI POLISH", &rect(dpi, ex_x + 16, sy + 35, ex_x + ex_w - 150, sy + 51), f.overline.as_ref(), p.accent_text, Align::Left);
            draw_button(
                c,
                p,
                dpi,
                ex_x + ex_w - 144,
                sy + 32,
                ex_x + ex_w - 12,
                sy + 56,
                "AI connection →",
                f.small_bold.as_ref(),
                Kind::Ghost,
                m.hover == Some(Zone::OpenSettingsAi),
            );
            let polish_mode = view.ai_polish.mode_index();
            c.round(
                &rect(dpi, ex_x + 16, sy + 60, ex_x + ex_w - 16, sy + 122),
                px(9, dpi) as f32,
                Some(p.surface_inset),
                None,
            );
            for (i, &lbl) in AI_POLISH_LABELS.iter().enumerate() {
                let item = ai_polish_item_rect(dpi, ex_x + 16, sy + 60, ex_w - 32, 62, i);
                let is_sel = i == polish_mode;
                let is_hov = m.hover == Some(Zone::AiPolishMode(i));
                if is_sel {
                    c.round(&item, px(6, dpi) as f32, Some(p.surface), Some((p.hairline, hair(dpi))));
                } else if is_hov {
                    c.round(&item, px(6, dpi) as f32, Some(p.surface_hover), None);
                }
                c.text(
                    lbl,
                    &item,
                    if is_sel { f.small_bold.as_ref() } else { f.small.as_ref() },
                    if is_sel { p.accent_text } else if is_hov { p.text_primary } else { p.text_secondary },
                    Align::Center,
                );
            }
            let (ai_note, ai_warn) = ai_polish_status(&view.ai_polish, &view.styles);
            c.text_wrap(
                &ai_note,
                &rect(dpi, ex_x + 16, sy + 126, ex_x + ex_w - 16, sy + 184),
                f.tiny.as_ref(),
                if ai_warn { p.warn_text } else { p.text_secondary },
                Align::Left,
            );

            // Right Card 2: English words (single authoritative control)
            draw_surface_card(c, p, dpi, ex_x, sy + 196, ex_x + ex_w, sy + 274);
            c.text("ENGLISH WORDS", &rect(dpi, ex_x + 16, sy + 205, ex_x + ex_w - 16, sy + 221), f.overline.as_ref(), p.accent_text, Align::Left);
            c.text(
                "Use Latin script for English terms",
                &rect(dpi, ex_x + 16, sy + 224, ex_x + ex_w - 68, sy + 246),
                f.body.as_ref(),
                p.text_primary,
                Align::Left,
            );
            draw_switch(c, p, dpi, ex_x + ex_w - 58, sy + 224, view.latinize_english_terms, m.hover == Some(Zone::Latinize), true);
            c.text(
                "AI follows this when on; Vocabulary packs apply offline.",
                &rect(dpi, ex_x + 16, sy + 250, ex_x + ex_w - 16, sy + 268),
                f.tiny.as_ref(),
                p.text_secondary,
                Align::Left,
            );

            // Right Card 3: Formatting comparison (Vazirmatn RTL/LTR, with realistic Normal AI row)
            draw_surface_card(c, p, dpi, ex_x, sy + 282, ex_x + ex_w, sy + 518);
            c.text("Formatting comparison", &rect(dpi, ex_x + 16, sy + 290, ex_x + ex_w - 16, sy + 310), f.heading.as_ref(), p.text_primary, Align::Left);
            c.round(&rect(dpi, ex_x + 14, sy + 314, ex_x + ex_w - 14, sy + 510), px(10, dpi) as f32, Some(p.surface_inset), None);
            for (idx, (label, sample, highlight)) in formatting_comparison_rows(polish_mode, view.latinize_english_terms).into_iter().enumerate() {
                let dy = 318 + (idx as i32) * 48;
                if idx > 0 {
                    c.round(&rect(dpi, ex_x + 24, sy + dy - 1, ex_x + ex_w - 24, sy + dy), 0.0, Some(p.hairline), None);
                }
                c.text(
                    label,
                    &rect(dpi, ex_x + 24, sy + dy, ex_x + ex_w - 24, sy + dy + 17),
                    if highlight { f.small_bold.as_ref() } else { f.tiny.as_ref() },
                    if highlight { p.accent_text } else { p.text_secondary },
                    Align::Left,
                );
                c.text_bidi(
                    sample,
                    &rect(dpi, ex_x + 24, sy + dy + 17, ex_x + ex_w - 24, sy + dy + 45),
                    f.body.as_ref(),
                    f.persian_body.as_ref(),
                    p.text_primary,
                );
            }
        }
        WRITING_VOCAB => {
            draw_surface_card(c, p, dpi, x0, sy, x0 + pw, sy + 34);
            let (eng_msg, eng_col) = if view.latinize_english_terms {
                (
                    "English words in Latin script: On (configured in Styles) — built-in packs apply offline and on AI fallback.",
                    p.text_primary,
                )
            } else {
                (
                    "English words in Latin script: Off — enable it in Writing → Styles to activate built-in vocabulary packs.",
                    p.warn_text,
                )
            };
            c.text(eng_msg, &rect(dpi, x0 + 16, sy + 7, x0 + pw - 16, sy + 27), f.small.as_ref(), eng_col, Align::Left);

            c.text("BUILT-IN VOCABULARY PACKS (OFFLINE & AI FALLBACK)", &rect(dpi, x0, sy + 42, x0 + 520, sy + 56), f.overline.as_ref(), p.accent_text, Align::Left);
            let col_w = (pw - 14) / 2;
            for (i, pack) in VOCAB_PACKS.iter().enumerate() {
                let col = (i % 2) as i32;
                let row = (i / 2) as i32;
                let cx = x0 + col * (col_w + 14);
                let cy = sy + 60 + row * 60;
                draw_surface_card(c, p, dpi, cx, cy, cx + col_w, cy + 52);
                c.text(&format!("{} ({} terms)", pack.name, pack.entries.len()), &rect(dpi, cx + 14, cy + 7, cx + col_w - 68, cy + 25), f.body_bold.as_ref(), p.text_primary, Align::Left);
                c.text(pack.description, &rect(dpi, cx + 14, cy + 27, cx + col_w - 68, cy + 44), f.tiny.as_ref(), p.text_secondary, Align::Left);
                let on = view.enabled_vocab_packs.iter().any(|id| id == pack.id);
                draw_switch(c, p, dpi, cx + col_w - 58, cy + 15, on, m.hover == Some(Zone::VocabPack(i)), view.latinize_english_terms);
            }

            let packs_note = view.ai_polish.vocabulary_note(view.latinize_english_terms);
            c.text(packs_note, &rect(dpi, x0, sy + 178, x0 + pw, sy + 194), f.tiny.as_ref(), p.text_secondary, Align::Left);

            c.text("CUSTOM VOCABULARY (CLEAN & FORMAL · OFFLINE & BEFORE AI)", &rect(dpi, x0, sy + 202, x0 + 560, sy + 218), f.overline.as_ref(), p.accent_text, Align::Left);
            if let Some(hint) = m.vocab_hint.as_deref() {
                c.text(hint, &rect(dpi, x0 + 568, sy + 202, x0 + pw, sy + 218), f.tiny.as_ref(), p.warn_text, Align::Right);
            }
            draw_input_box(
                c,
                p,
                f,
                dpi,
                x0,
                sy + 226,
                x0 + 382,
                sy + 256,
                &m.vocab_from,
                "Spoken (e.g. گیت هاب)",
                m.focus == Some(EditField::VocabFrom),
                false,
            );
            c.text("→", &rect(dpi, x0 + 386, sy + 226, x0 + 410, sy + 256), f.body_bold.as_ref(), p.text_secondary, Align::Center);
            draw_input_box(
                c,
                p,
                f,
                dpi,
                x0 + 414,
                sy + 226,
                x0 + pw - 116,
                sy + 256,
                &m.vocab_to,
                "Written (e.g. GitHub)",
                m.focus == Some(EditField::VocabTo),
                false,
            );
            draw_button(c, p, dpi, x0 + pw - 106, sy + 226, x0 + pw, sy + 256, "+ Add rule", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::AddRule(SmartRule::Vocabulary)));
            let list_top = y0 + VOCAB_LIST_Y;
            let list_bot = y0 + CONTENT_H;
            draw_surface_card(c, p, dpi, x0, list_top, x0 + pw, list_bot);
            if view.custom_vocab.is_empty() {
                c.text("No custom vocabulary rules yet — built-in packs already cover 120+ Persian/English tech terms.", &rect(dpi, x0 + 16, list_top + 16, x0 + pw - 16, list_top + 42), f.small.as_ref(), p.text_secondary, Align::Left);
            } else {
                let saved = c.clip(&rect(dpi, x0, list_top, x0 + pw, list_bot));
                for (i, rule) in view.custom_vocab.iter().enumerate() {
                    let ry = list_top - m.scroll_vocab + (i as i32) * 40;
                    if ry + 40 <= list_top || ry >= list_bot {
                        continue;
                    }
                    if i > 0 {
                        c.round(&rect(dpi, x0 + 16, ry, x0 + pw - 16, ry + 1), 0.0, Some(p.hairline), None);
                    }
                    let txt = format!("{}  →  {}", rule.from, rule.to);
                    c.text_bidi(&txt, &rect(dpi, x0 + 16, ry + 8, x0 + pw - 104, ry + 34), f.body.as_ref(), f.persian_body.as_ref(), p.text_primary);
                    draw_button(c, p, dpi, x0 + pw - 92, ry + 6, x0 + pw - 14, ry + 32, "Remove", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::RemoveVocab(i)));
                }
                c.unclip(saved);
            }
        }
        _ => {
            c.text("Say a short phrase to insert a longer piece of text.", &rect(dpi, x0, sy, x0 + 480, sy + 20), f.small.as_ref(), p.text_secondary, Align::Left);
            if let Some(hint) = m.snippet_hint.as_deref() {
                c.text(hint, &rect(dpi, x0 + 488, sy, x0 + pw, sy + 20), f.tiny.as_ref(), p.warn_text, Align::Right);
            }
            draw_input_box(
                c,
                p,
                f,
                dpi,
                x0,
                sy + 26,
                x0 + 280,
                sy + 56,
                &m.snippet_trigger,
                "Trigger phrase (e.g. ایمیل من)",
                m.focus == Some(EditField::SnippetTrigger),
                false,
            );
            c.text("→", &rect(dpi, x0 + 284, sy + 26, x0 + 308, sy + 56), f.body_bold.as_ref(), p.text_secondary, Align::Center);
            draw_input_box(
                c,
                p,
                f,
                dpi,
                x0 + 312,
                sy + 26,
                x0 + pw - 130,
                sy + 56,
                &m.snippet_expansion,
                "Expansion text (e.g. you@example.com)",
                m.focus == Some(EditField::SnippetExpansion),
                false,
            );
            draw_button(c, p, dpi, x0 + pw - 120, sy + 26, x0 + pw, sy + 56, "+ Add snippet", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::AddRule(SmartRule::Snippet)));
            let list_top = y0 + SNIPPETS_LIST_Y;
            let list_bot = y0 + CONTENT_H;
            draw_surface_card(c, p, dpi, x0, list_top, x0 + pw, list_bot);
            if view.snippets.is_empty() {
                c.text("No voice snippets configured yet (e.g. \"ایمیل من\" → your@email.com).", &rect(dpi, x0 + 16, list_top + 18, x0 + pw - 16, list_top + 44), f.small.as_ref(), p.text_secondary, Align::Left);
            } else {
                let saved = c.clip(&rect(dpi, x0, list_top, x0 + pw, list_bot));
                for (i, rule) in view.snippets.iter().enumerate() {
                    let ry = list_top - m.scroll_snippets + (i as i32) * 44;
                    if ry + 44 <= list_top || ry >= list_bot {
                        continue;
                    }
                    if i > 0 {
                        c.round(&rect(dpi, x0 + 16, ry, x0 + pw - 16, ry + 1), 0.0, Some(p.hairline), None);
                    }
                    let txt = format!("{}  →  {}", rule.trigger, rule.expansion.lines().collect::<Vec<_>>().join(" · "));
                    c.text_bidi(&txt, &rect(dpi, x0 + 16, ry + 8, x0 + pw - 104, ry + 36), f.body.as_ref(), f.persian_body.as_ref(), p.text_primary);
                    draw_button(c, p, dpi, x0 + pw - 92, ry + 8, x0 + pw - 14, ry + 34, "Remove", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::RemoveSnippet(i)));
                }
                c.unclip(saved);
            }
        }
    }
}

fn draw_translate(m: &Model, c: &Canvas, p: &Palette, view: &View) {
    if is_offline_subview(m) {
        draw_offline_subpane(m, c, p);
        return;
    }
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let pw = CONTENT_W;

    c.text("Translate", &rect(dpi, x0, y0, x0 + 128, y0 + 28), f.title.as_ref(), p.text_primary, Align::Left);
    let active_item = active_voice_output(view);
    let (pill_txt, dot_col, txt_col, neutral) = match active_item {
        Some(row) if row.index.is_some() => {
            let short_name = truncate_chars(&row.name, 14);
            (
                format!("Next: {short_name} [{}]", row.badge),
                p.accent_fill,
                p.accent_text,
                false,
            )
        }
        _ if view.translation_enabled => (
            String::from("Next: Dictation [DICT]"),
            p.accent_fill,
            p.accent_text,
            false,
        ),
        _ => (
            String::from("Dictation · Switching off"),
            p.text_tertiary,
            p.text_secondary,
            true,
        ),
    };
    draw_status_pill(c, p, f, dpi, x0 + 134, y0 + 2, x0 + 394, y0 + 28, &pill_txt, dot_col, txt_col, neutral);

    // Separate Selected text & offline packs entry point (distinct from voice outputs)
    c.text(
        "Existing text (separate shortcut):",
        &rect(dpi, x0 + 402, y0 + 5, x0 + pw - 256, y0 + 27),
        f.tiny.as_ref(),
        p.text_secondary,
        Align::Right,
    );
    draw_button(
        c,
        p,
        dpi,
        x0 + pw - 248,
        y0,
        x0 + pw,
        y0 + 30,
        "Selected text & offline packs…",
        f.small_bold.as_ref(),
        Kind::Outline,
        m.hover == Some(Zone::OpenOffline),
    );

    draw_profiles_subpane(m, c, p, view, y0 + 38);
}

fn draw_offline_subpane(m: &Model, c: &Canvas, p: &Palette) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let pw = CONTENT_W;
    let bot = y0 + CONTENT_H;
    let snap = lock_offline();
    let lang_count = crate::tiny::LANGUAGES.len();
    let from_idx = m.offline_from.min(lang_count.saturating_sub(1));
    let to_idx = m.offline_to.min(lang_count.saturating_sub(1));
    let default_idx = OfflineSnapshot::language_index(snap.preferred_target());

    // Header
    draw_button(
        c,
        p,
        dpi,
        x0,
        y0,
        x0 + 86,
        y0 + 30,
        "← Back",
        f.small_bold.as_ref(),
        Kind::Quiet,
        m.hover == Some(Zone::OfflineBack),
    );
    c.text(
        "Selected Text & Offline Packs",
        &rect(dpi, x0 + 98, y0, x0 + pw, y0 + 28),
        f.title.as_ref(),
        p.text_primary,
        Align::Left,
    );
    c.text(
        "Select text and press shortcut. Double-tap the final key to choose a language.",
        &rect(dpi, x0, y0 + 34, x0 + pw, y0 + 52),
        f.small.as_ref(),
        p.text_secondary,
        Align::Left,
    );

    // Card 1: Shortcut
    let c1 = y0 + 58;
    draw_surface_card(c, p, dpi, x0, c1, x0 + pw, c1 + 148);
    c.text("SELECTED TEXT SHORTCUT", &rect(dpi, x0 + 18, c1 + 12, x0 + 360, c1 + 28), f.overline.as_ref(), p.accent_text, Align::Left);
    c.text(
        "Enable shortcut",
        &rect(dpi, x0 + 18, c1 + 37, x0 + pw - 74, c1 + 59),
        f.body.as_ref(),
        p.text_primary,
        Align::Left,
    );
    draw_switch(
        c,
        p,
        dpi,
        x0 + pw - 58,
        c1 + 37,
        m.offline_enabled,
        m.hover == Some(Zone::OfflineToggleEnable),
        true,
    );

    c.text("Shortcut", &rect(dpi, x0 + 18, c1 + 74, x0 + 124, c1 + 98), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_input_box(
        c,
        p,
        f,
        dpi,
        x0 + 130,
        c1 + 72,
        x0 + 480,
        c1 + 100,
        &m.offline_shortcut,
        "Ctrl+Alt+T",
        m.focus == Some(EditField::OfflineShortcut),
        false,
    );
    let capturing = m.capture_target == Some(CaptureTarget::OfflineShortcut);
    draw_button(
        c,
        p,
        dpi,
        x0 + 490,
        c1 + 72,
        x0 + 628,
        c1 + 100,
        if capturing { "Cancel" } else { "Record…" },
        f.small_bold.as_ref(),
        if capturing { Kind::Primary } else { Kind::Quiet },
        m.hover == Some(Zone::OfflineRecordShortcut),
    );
    draw_button(
        c,
        p,
        dpi,
        x0 + 638,
        c1 + 72,
        x0 + 754,
        c1 + 100,
        "Save",
        f.small_bold.as_ref(),
        Kind::Primary,
        m.hover == Some(Zone::OfflineSave),
    );
    let compat_txt = if !snap.compatibility.trim().is_empty() {
        snap.compatibility.as_str()
    } else if m.offline_enabled {
        "Record a new shortcut or type a combination, then choose Save."
    } else {
        "Enable the shortcut and click Save to translate selected text in any app."
    };
    c.text_wrap(
        compat_txt,
        &rect(dpi, x0 + 18, c1 + 110, x0 + pw - 18, c1 + 140),
        f.small.as_ref(),
        p.text_secondary,
        Align::Left,
    );

    // Card 2: Language Packs
    let c2 = c1 + 160;
    draw_surface_card(c, p, dpi, x0, c2, x0 + pw, bot);
    c.text("OFFLINE LANGUAGE PACKS", &rect(dpi, x0 + 18, c2 + 12, x0 + 360, c2 + 28), f.overline.as_ref(), p.accent_text, Align::Left);
    let default_name = crate::tiny::LANGUAGES
        .get(default_idx)
        .map_or("English", |(_, name)| *name);
    let default_lbl = format!("Default target: {default_name}");
    c.text(&default_lbl, &rect(dpi, x0 + 370, c2 + 12, x0 + pw - 18, c2 + 28), f.small_bold.as_ref(), p.text_secondary, Align::Right);

    let summary_txt = snap.summary();
    c.text(&summary_txt, &rect(dpi, x0 + 18, c2 + 34, x0 + pw - 18, c2 + 54), f.small.as_ref(), p.text_secondary, Align::Left);
    c.round(&rect(dpi, x0 + 18, c2 + 62, x0 + pw - 18, c2 + 63), 0.0, Some(p.hairline), None);

    // From selector
    c.text("From", &rect(dpi, x0 + 18, c2 + 74, x0 + 448, c2 + 92), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_button(c, p, dpi, x0 + 18, c2 + 98, x0 + 50, c2 + 128, "◀", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::OfflineFromPrev));
    c.round(&rect(dpi, x0 + 56, c2 + 98, x0 + 410, c2 + 128), px(7, dpi) as f32, Some(p.surface_inset), Some((p.hairline, hair(dpi))));
    c.text(
        &snap.language_label(from_idx),
        &rect(dpi, x0 + 66, c2 + 98, x0 + 400, c2 + 128),
        f.body.as_ref(),
        p.text_primary,
        Align::Left,
    );
    draw_button(c, p, dpi, x0 + 416, c2 + 98, x0 + 448, c2 + 128, "▶", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::OfflineFromNext));

    // To selector
    c.text("To", &rect(dpi, x0 + 472, c2 + 74, x0 + pw - 18, c2 + 92), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_button(c, p, dpi, x0 + 472, c2 + 98, x0 + 504, c2 + 128, "◀", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::OfflineToPrev));
    c.round(&rect(dpi, x0 + 510, c2 + 98, x0 + pw - 56, c2 + 128), px(7, dpi) as f32, Some(p.surface_inset), Some((p.hairline, hair(dpi))));
    c.text(
        &snap.language_label(to_idx),
        &rect(dpi, x0 + 520, c2 + 98, x0 + pw - 66, c2 + 128),
        f.body.as_ref(),
        p.text_primary,
        Align::Left,
    );
    draw_button(c, p, dpi, x0 + pw - 50, c2 + 98, x0 + pw - 18, c2 + 128, "▶", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::OfflineToNext));

    // Pair readiness
    let pair_txt = snap.pair(from_idx, to_idx);
    let pair_col = if from_idx == to_idx {
        p.warn_text
    } else if snap.pack_flags(from_idx).0 && snap.pack_flags(to_idx).1 {
        p.ready_text
    } else {
        p.text_secondary
    };
    c.text(&pair_txt, &rect(dpi, x0 + 18, c2 + 142, x0 + pw - 18, c2 + 164), f.small_bold.as_ref(), pair_col, Align::Left);

    // Action buttons
    let can_download = !snap.busy && from_idx != to_idx;
    if can_download {
        draw_button(c, p, dpi, x0 + 18, c2 + 176, x0 + 172, c2 + 208, "Download pair", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::OfflineDownload));
    } else {
        c.round(&rect(dpi, x0 + 18, c2 + 176, x0 + 172, c2 + 208), px(9, dpi) as f32, Some(p.surface_inset), None);
        c.text("Download pair", &rect(dpi, x0 + 18, c2 + 176, x0 + 172, c2 + 208), f.small_bold.as_ref(), p.text_tertiary, Align::Center);
    }

    let can_default = to_idx != default_idx || snap.prefs.favorites.is_empty();
    if can_default {
        draw_button(c, p, dpi, x0 + 182, c2 + 176, x0 + 318, c2 + 208, "Set default", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::OfflineDefault));
    } else {
        c.round(&rect(dpi, x0 + 182, c2 + 176, x0 + 318, c2 + 208), px(9, dpi) as f32, Some(p.surface_inset), None);
        c.text("Set default", &rect(dpi, x0 + 182, c2 + 176, x0 + 318, c2 + 208), f.small_bold.as_ref(), p.text_tertiary, Align::Center);
    }

    let to_code = crate::tiny::LANGUAGES.get(to_idx).map_or("", |(code, _)| *code);
    let fav_lbl = if snap.is_favorite(to_code) { "Unfavorite" } else { "Favorite target" };
    draw_button(c, p, dpi, x0 + 328, c2 + 176, x0 + 482, c2 + 208, fav_lbl, f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::OfflineFavorite));

    let can_remove = !snap.busy && snap.pack_flags(to_idx) != (false, false);
    if can_remove {
        draw_button(c, p, dpi, x0 + 492, c2 + 176, x0 + 642, c2 + 208, "Remove target", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::OfflineRemove));
    } else {
        c.round(&rect(dpi, x0 + 492, c2 + 176, x0 + 642, c2 + 208), px(9, dpi) as f32, Some(p.surface_inset), None);
        c.text("Remove target", &rect(dpi, x0 + 492, c2 + 176, x0 + 642, c2 + 208), f.small_bold.as_ref(), p.text_tertiary, Align::Center);
    }

    if snap.busy {
        draw_button(c, p, dpi, x0 + pw - 148, c2 + 176, x0 + pw - 18, c2 + 208, "Cancel task", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::OfflineCancel));
    } else {
        c.round(&rect(dpi, x0 + pw - 148, c2 + 176, x0 + pw - 18, c2 + 208), px(9, dpi) as f32, Some(p.surface_inset), None);
        c.text("Cancel task", &rect(dpi, x0 + pw - 148, c2 + 176, x0 + pw - 18, c2 + 208), f.small_bold.as_ref(), p.text_tertiary, Align::Center);
    }

    // Live status / progress box
    c.round(&rect(dpi, x0 + 18, c2 + 224, x0 + pw - 18, c2 + 225), 0.0, Some(p.hairline), None);
    c.round(&rect(dpi, x0 + 18, c2 + 236, x0 + pw - 18, bot - 16), px(8, dpi) as f32, Some(p.surface_inset), None);
    c.text("STATUS", &rect(dpi, x0 + 30, c2 + 244, x0 + 200, c2 + 260), f.overline.as_ref(), p.accent_text, Align::Left);
    let status_txt = m
        .offline_local_status
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| (!snap.status.is_empty()).then_some(snap.status.as_str()))
        .unwrap_or("Ready. Choose a language pair above to download or manage offline packs.");
    let status_col = if capturing || snap.busy {
        p.accent_text
    } else if status_txt.starts_with("Ready offline") {
        p.ready_text
    } else {
        p.text_secondary
    };
    c.text_wrap(
        status_txt,
        &rect(dpi, x0 + 30, c2 + 264, x0 + pw - 30, bot - 24),
        f.small.as_ref(),
        status_col,
        Align::Left,
    );
}

fn draw_ai_activity_subpane(m: &Model, c: &Canvas, p: &Palette, view: &View, sy: i32) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let pw = CONTENT_W;
    let st = &view.ai_activity_stats;
    let cur_to = view.ai_polish.effective_timeout_secs();

    c.text(
        "Latency & status of recent AI Polish, Translation, and Test calls (metadata only — no spoken text or keys stored).",
        &rect(dpi, x0, sy + 4, x0 + pw - 266, sy + 22),
        f.small.as_ref(),
        p.text_secondary,
        Align::Left,
    );
    if let Some(rec) = st.recommended_timeout_secs
        && rec > cur_to
    {
        let lbl = format!("Set Polish to {rec} s");
        draw_button(c, p, dpi, x0 + pw - 254, sy, x0 + pw - 112, sy + 26, &lbl, f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::AiActivityApplySuggested));
    }
    if !view.ai_activity.is_empty() {
        draw_button(c, p, dpi, x0 + pw - 102, sy, x0 + pw, sy + 26, "Clear Log", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::AiActivityClear));
    }

    let kpi_w = (pw - 36) / 4;
    let kpi_y = sy + 34;
    let kpi_h = 78;

    let (avg_v, avg_s) = match st.avg_ok_ms {
        Some(ms) => (
            format_duration_ms(ms),
            st.max_ok_ms
                .map(|mx| format!("Max {}", format_duration_ms(mx)))
                .unwrap_or_default(),
        ),
        None => (String::from("—"), String::from("No successful calls yet")),
    };
    let completed = st.ok + st.timeouts + st.errors;
    let (rate_v, rate_s, rate_c) = if completed > 0 {
        let pct = (st.ok * 100) / completed;
        let col = if pct >= 85 { p.ready_text } else if pct >= 50 { p.warn_text } else { p.danger };
        let sub = if st.cancelled > 0 {
            format!("{} / {} ok · {} cancelled", st.ok, completed, st.cancelled)
        } else {
            format!("{} / {} succeeded", st.ok, completed)
        };
        (format!("{pct}%"), sub, col)
    } else {
        (String::from("—"), String::from("No completed requests yet"), p.text_primary)
    };
    let fails = st.timeouts + st.errors;
    let fail_c = if fails == 0 { p.ready_text } else if st.errors > 0 { p.danger } else { p.warn_text };
    let fail_s = format!("{} timeout · {} error", st.timeouts, st.errors);
    let (to_s, to_sc) = match st.recommended_timeout_secs {
        Some(rec) if rec > cur_to => (format!("Suggested: {rec} s (raise)"), p.warn_text),
        Some(rec) => (format!("Within budget (rec. {rec} s)"), p.ready_text),
        None => (String::from("Adjustable in AI connection"), p.text_secondary),
    };

    let cards = [
        ("AVG LATENCY", avg_v, p.text_primary, avg_s, p.text_secondary),
        ("SUCCESS RATE", rate_v, rate_c, rate_s, p.text_secondary),
        ("TIMEOUTS & ERRORS", fails.to_string(), fail_c, fail_s, p.text_secondary),
        ("POLISH TIMEOUT", format!("{cur_to} s"), p.text_primary, to_s, to_sc),
    ];
    for (i, (title, val, vc, sub, sc)) in cards.iter().enumerate() {
        let cx = x0 + (i as i32) * (kpi_w + 12);
        draw_surface_card(c, p, dpi, cx, kpi_y, cx + kpi_w, kpi_y + kpi_h);
        c.text(title, &rect(dpi, cx + 14, kpi_y + 10, cx + kpi_w - 14, kpi_y + 24), f.overline.as_ref(), p.text_secondary, Align::Left);
        c.text(val, &rect(dpi, cx + 14, kpi_y + 26, cx + kpi_w - 14, kpi_y + 52), f.title.as_ref(), *vc, Align::Left);
        c.text(sub, &rect(dpi, cx + 14, kpi_y + 55, cx + kpi_w - 14, kpi_y + 72), f.small.as_ref(), *sc, Align::Left);
    }

    let list_card_top = sy + 124;
    let list_bot = CONTENT_Y + CONTENT_H;
    draw_surface_card(c, p, dpi, x0, list_card_top, x0 + pw, list_bot);
    c.text("RECENT AI REQUESTS (NEWEST FIRST)", &rect(dpi, x0 + 16, list_card_top + 10, x0 + 380, list_card_top + 26), f.overline.as_ref(), p.accent_text, Align::Left);
    c.text("DURATION · LIMIT", &rect(dpi, x0 + pw - 210, list_card_top + 10, x0 + pw - 16, list_card_top + 26), f.overline.as_ref(), p.text_secondary, Align::Right);
    c.round(&rect(dpi, x0 + 16, list_card_top + 34, x0 + pw - 16, list_card_top + 35), 0.0, Some(p.hairline), None);

    let list_top = list_card_top + 36;
    if view.ai_activity.is_empty() {
        c.text(
            "No AI requests recorded yet. Dictate with AI Polish or Translation enabled, or click Test Connection.",
            &rect(dpi, x0 + 16, list_top + 14, x0 + pw - 16, list_top + 42),
            f.small.as_ref(),
            p.text_secondary,
            Align::Left,
        );
    } else {
        let saved = c.clip(&rect(dpi, x0, list_top, x0 + pw, list_bot));
        for (i, entry) in view.ai_activity.iter().enumerate() {
            let ry = list_top - m.scroll_ai_activity + (i as i32) * 54;
            if ry + 54 <= list_top || ry >= list_bot {
                continue;
            }
            if i > 0 {
                c.round(&rect(dpi, x0 + 16, ry, x0 + pw - 16, ry + 1), 0.0, Some(p.hairline), None);
            }
            let (badge_txt, badge_col) = match entry.status {
                AiRequestStatus::Ok => ("● OK", p.ready_text),
                AiRequestStatus::Timeout => ("● Timeout", p.warn_text),
                AiRequestStatus::Error => ("● Error", p.danger),
                AiRequestStatus::Cancelled => ("● Cancelled", p.text_secondary),
            };
            c.text(badge_txt, &rect(dpi, x0 + 16, ry + 8, x0 + 106, ry + 26), f.small_bold.as_ref(), badge_col, Align::Left);
            let title = format!("{} · {}   ·   {}", entry.kind.label(), entry.label, history::format_hhmmss(entry.ts));
            c.text(&title, &rect(dpi, x0 + 110, ry + 7, x0 + pw - 170, ry + 26), f.body_bold.as_ref(), p.text_primary, Align::Left);
            let dur_txt = format!("{} / {} s", format_duration_ms(entry.duration_ms), entry.timeout_secs);
            let dur_col = if entry.status == AiRequestStatus::Ok { p.text_primary } else { badge_col };
            c.text(&dur_txt, &rect(dpi, x0 + pw - 166, ry + 7, x0 + pw - 16, ry + 26), f.body_bold.as_ref(), dur_col, Align::Right);
            let sub = if entry.detail.is_empty() {
                if entry.model.is_empty() { String::from("Completed") } else { entry.model.clone() }
            } else if entry.model.is_empty() {
                entry.detail.clone()
            } else {
                format!("{}  ·  {}", entry.model, entry.detail)
            };
            let sub_col = if entry.status == AiRequestStatus::Ok { p.text_secondary } else { badge_col };
            c.text(&sub, &rect(dpi, x0 + 16, ry + 29, x0 + pw - 16, ry + 48), f.small.as_ref(), sub_col, Align::Left);
        }
        c.unclip(saved);
    }
}

fn draw_settings_languages(m: &Model, c: &Canvas, p: &Palette, view: &View, sy: i32) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let pw = CONTENT_W;

    c.text(
        "Choose which languages Walkie listens for. For translation packs, open Translate.",
        &rect(dpi, x0, sy + 5, x0 + pw - 364, sy + 27),
        f.small.as_ref(),
        p.text_secondary,
        Align::Left,
    );
    c.text("Language mode:", &rect(dpi, x0 + pw - 356, sy + 5, x0 + pw - 244, sy + 25), f.small_bold.as_ref(), p.text_secondary, Align::Right);
    let lm_lbl = match view.lang_mode.to_ascii_lowercase().as_str() {
        "fa" => "Lock: Persian (fa) ▾",
        "en" => "Lock: English (en) ▾",
        "ar" => "Lock: Arabic (ar) ▾",
        "ru" => "Lock: Russian (ru) ▾",
        "zh" | "zh-hans" => "Lock: Chinese (zh) ▾",
        "es" => "Lock: Spanish (es) ▾",
        "fr" => "Lock: French (fr) ▾",
        "de" => "Lock: German (de) ▾",
        "tr" => "Lock: Turkish (tr) ▾",
        _ => "Auto-detect spoken ▾",
    };
    draw_button(c, p, dpi, x0 + pw - 236, sy, x0 + pw, sy + 30, lm_lbl, f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::CycleLangMode));

    let list_top = sy + 40;
    let list_bot = y0 + CONTENT_H;
    draw_surface_card(c, p, dpi, x0, list_top, x0 + pw, list_bot);

    let vp = rect(dpi, x0, list_top, x0 + pw, list_bot);
    let saved = c.clip(&vp);
    let can_remove_any = view.installed.len() > 1;
    for (i, pack) in langs::PACKS.iter().enumerate() {
        let top = list_top - m.scroll_langs + (i as i32) * PACK_ROW;
        let bot = top + PACK_ROW;
        if bot <= list_top || top >= list_bot {
            continue;
        }
        if i > 0 {
            c.round(&rect(dpi, x0 + 16, top, x0 + pw - 16, top + 1), 0.0, Some(p.hairline), None);
        }
        let installed = view.installed.iter().any(|file| file == pack.file);
        let removable = can_remove_any && view.removable.iter().any(|file| file == pack.file);
        let downloading = view.download.as_ref().filter(|(file, _, _)| file == pack.file);

        c.text(pack.name, &rect(dpi, x0 + 16, top + 9, x0 + pw - 260, top + 29), f.body_bold.as_ref(), p.text_primary, Align::Left);
        let sub = format!("{} · {} MB", pack.langs.join(", "), pack.mb);
        c.text(&sub, &rect(dpi, x0 + 16, top + 31, x0 + pw - 260, top + 49), f.tiny.as_ref(), p.text_secondary, Align::Left);

        if let Some((_, got, total)) = downloading {
            let pct = if *total > 0 { (*got as f64 / *total as f64).clamp(0.0, 1.0) } else { 0.0 };
            let txt = if *total > 0 {
                format!("Downloading {}%", (pct * 100.0) as i32)
            } else {
                format!("Downloading {:.1} MB", *got as f64 / (1024.0 * 1024.0))
            };
            c.text(&txt, &rect(dpi, x0 + pw - 260, top + 13, x0 + pw - 16, top + 33), f.small_bold.as_ref(), p.accent_text, Align::Right);
            c.round(&rect(dpi, x0 + pw - 156, top + 38, x0 + pw - 16, top + 43), px(2, dpi) as f32, Some(p.surface_inset), None);
            let done_w = (140.0 * pct).round() as i32;
            if done_w > 0 {
                c.round(&rect(dpi, x0 + pw - 156, top + 38, x0 + pw - 156 + done_w, top + 43), px(2, dpi) as f32, Some(p.accent_fill), None);
            }
        } else if installed {
            let status_txt = if removable {
                "Installed"
            } else if view.updated_builtins.iter().any(|f| f == pack.file) {
                "Updated"
            } else {
                "Built-in"
            };
            c.text(
                status_txt,
                &rect(dpi, x0 + pw - 256, top + 20, x0 + pw - 126, top + 40),
                f.small_bold.as_ref(),
                p.ready_text,
                Align::Right,
            );
            if removable {
                draw_button(c, p, dpi, x0 + pw - 114, top + 15, x0 + pw - 16, top + 45, "Remove", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::RemovePack(i)));
            }
        } else if pack_download_busy(view) {
            c.text("Download", &rect(dpi, x0 + pw - 114, top + 15, x0 + pw - 16, top + 45), f.small_bold.as_ref(), p.text_tertiary, Align::Center);
        } else {
            draw_button(c, p, dpi, x0 + pw - 114, top + 15, x0 + pw - 16, top + 45, "Download", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::DownloadPack(i)));
        }
    }
    c.unclip(saved);
}

/// The longest tail of `text` that `fits`: a field being typed into keeps its end,
/// where the caret is, in sight.
fn tail_that_fits(text: &str, mut fits: impl FnMut(&str) -> bool) -> &str {
    if fits(text) {
        return text;
    }
    let cuts: Vec<usize> = text.char_indices().map(|(at, _)| at).skip(1).collect();
    let first = cuts.partition_point(|&at| !fits(&text[at..]));
    cuts.get(first).map_or("", |&at| &text[at..])
}

/// Measures text in the face of `Fonts::small`.
struct Ruler {
    dc: HDC,
    font: HGDIOBJ,
    old: HGDIOBJ,
}

impl Ruler {
    fn new(dpi: i32) -> Option<Ruler> {
        let dc = unsafe { GetDC(std::ptr::null_mut()) };
        if dc.is_null() {
            return None;
        }
        let face = wide("Segoe UI");
        let font = unsafe {
            CreateFontW(
                -px(13, dpi),
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_TT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                0,
                face.as_ptr(),
            )
        };
        if font.is_null() {
            unsafe { ReleaseDC(std::ptr::null_mut(), dc) };
            return None;
        }
        let old = unsafe { SelectObject(dc, font) };
        Some(Ruler { dc, font, old })
    }

    /// Whether `text` fits `area`. GDI+ draws slightly wider than GDI measures.
    fn fits(&self, text: &str, area: &RECT, multiline: bool) -> bool {
        let width = (area.right - area.left) * 94 / 100;
        let mut size = RECT { left: 0, top: 0, right: width, bottom: 0 };
        let how = if multiline { DT_WORDBREAK | DT_EDITCONTROL } else { DT_SINGLELINE };
        let mut text = wide(text);
        unsafe { DrawTextW(self.dc, text.as_mut_ptr(), -1, &mut size, how | DT_CALCRECT | DT_NOPREFIX) };
        size.right <= width && size.bottom <= area.bottom - area.top
    }
}

impl Drop for Ruler {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.font);
            ReleaseDC(std::ptr::null_mut(), self.dc);
        }
    }
}

fn draw_input_box(
    c: &Canvas,
    p: &Palette,
    f: &Fonts,
    dpi: i32,
    l: i32,
    t: i32,
    r: i32,
    b: i32,
    value: &str,
    placeholder: &str,
    focused: bool,
    multiline: bool,
) {
    let rc = rect(dpi, l, t, r, b);
    let border = if focused {
        Some((p.accent_fill, hair(dpi) * 1.6))
    } else {
        Some((p.hairline, hair(dpi)))
    };
    c.round(&rc, px(7, dpi) as f32, Some(p.surface_inset), border);
    let inner = rect(dpi, l + 8, t + 3, r - 8, b - 3);
    let shown = if focused {
        let typed = format!("{value}|");
        match Ruler::new(dpi) {
            Some(ruler) => tail_that_fits(&typed, |text| ruler.fits(text, &inner, multiline)).to_owned(),
            None => typed,
        }
    } else if value.is_empty() {
        placeholder.to_owned()
    } else {
        value.to_owned()
    };
    let col = if value.is_empty() && !focused { p.text_tertiary } else { p.text_primary };
    // Persian and Arabic read from the right; the face stays the one `Ruler` measures.
    if multiline {
        c.text_wrap_bidi(&shown, &inner, f.small.as_ref(), None, col);
    } else {
        c.text_bidi(&shown, &inner, f.small.as_ref(), None, col);
    }
}

fn draw_profiles_subpane(m: &Model, c: &Canvas, p: &Palette, view: &View, sy: i32) {
    if is_editing_profile(m, view) {
        draw_profile_editor(m, c, p, view, sy);
    } else {
        draw_profile_picker(m, c, p, view, sy);
    }
}

fn draw_profile_picker(m: &Model, c: &Canvas, p: &Palette, view: &View, sy: i32) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let pw = CONTENT_W;
    let bot = CONTENT_Y + CONTENT_H;

    let cfg = m.prof_draft.as_ref().unwrap_or(&view.translation);
    let outputs = &view.voice_outputs;
    let active_item = outputs.iter().find(|row| row.active).or_else(|| outputs.first());
    let show_enable_now = show_quick_enable(m, view);

    // Card 1: Next dictation lead summary
    draw_surface_card(c, p, dpi, x0, sy, x0 + pw, sy + PROF_LEAD_H);
    c.round(
        &rect(dpi, x0 + 1, sy + 6, x0 + 5, sy + PROF_LEAD_H - 6),
        px(2, dpi) as f32,
        Some(p.accent_fill),
        None,
    );
    c.text(
        "NEXT DICTATION",
        &rect(dpi, x0 + 18, sy + 7, x0 + 144, sy + 23),
        f.overline.as_ref(),
        p.accent_text,
        Align::Left,
    );
    let lead_r = if show_enable_now { x0 + pw - 242 } else { x0 + pw - 18 };
    if !view.translation_enabled {
        c.text(
            "· Profile switching is off",
            &rect(dpi, x0 + 150, sy + 7, lead_r, sy + 23),
            f.tiny.as_ref(),
            p.text_secondary,
            Align::Left,
        );
    }
    let (active_badge, active_name, active_detail) = match active_item {
        Some(row) => (row.badge.as_str(), row.name.as_str(), row.detail.as_str()),
        None => ("DICT", "Dictation", "Same language · On device"),
    };
    let badge_alpha = if p.dark { 46 } else { 28 };
    c.round_tinted(
        &rect(dpi, x0 + 18, sy + 26, x0 + 74, sy + 50),
        px(7, dpi) as f32,
        Some(fade(p.accent_fill, badge_alpha)),
        None,
    );
    c.text(
        active_badge,
        &rect(dpi, x0 + 18, sy + 26, x0 + 74, sy + 50),
        f.small_bold.as_ref(),
        p.accent_text,
        Align::Center,
    );
    c.text_bidi(
        active_name,
        &rect(dpi, x0 + 82, sy + 25, lead_r, sy + 51),
        f.heading.as_ref(),
        f.persian_body.as_ref(),
        p.text_primary,
    );
    let lead_detail = if !view.translation_enabled && active_item.is_none_or(|r| r.index.is_none()) {
        format!("{active_detail} — enable switching below to activate translation profiles.")
    } else {
        active_detail.to_owned()
    };
    c.text(
        &lead_detail,
        &rect(dpi, x0 + 18, sy + 53, lead_r, sy + 70),
        f.small.as_ref(),
        p.text_secondary,
        Align::Left,
    );

    if show_enable_now {
        draw_button(
            c,
            p,
            dpi,
            x0 + pw - 230,
            sy + 22,
            x0 + pw - 14,
            sy + 52,
            "Enable voice translation",
            f.small_bold.as_ref(),
            Kind::Primary,
            m.hover == Some(Zone::ProfEnableNow),
        );
    }

    // Card 2: Switching & shared settings
    let c1 = sy + PROF_SHARED_Y_OFF;
    draw_surface_card(c, p, dpi, x0, c1, x0 + pw, c1 + PROF_SHARED_H);
    c.round(&rect(dpi, x0 + 16, c1 + 61, x0 + pw - 16, c1 + 62), 0.0, Some(p.hairline), None);
    c.text(
        "SWITCHING & SHARED SETTINGS",
        &rect(dpi, x0 + 16, c1 + 8, x0 + 286, c1 + 25),
        f.overline.as_ref(),
        p.accent_text,
        Align::Left,
    );
    let (st_txt, st_tone) = prof_picker_status(m, view);
    let st_col = match st_tone {
        PickerStatusTone::Normal => p.text_secondary,
        PickerStatusTone::Accent => p.accent_text,
        PickerStatusTone::Ready => p.ready_text,
        PickerStatusTone::Warn => p.warn_text,
        PickerStatusTone::Danger => p.danger,
    };
    if m.prof_dirty && m.prof_saving.is_none() {
        c.text(st_txt.as_ref(), &rect(dpi, x0 + 292, c1 + 8, x0 + pw - 226, c1 + 26), f.tiny.as_ref(), st_col, Align::Right);
        draw_button(
            c,
            p,
            dpi,
            x0 + pw - 218,
            c1 + 5,
            x0 + pw - 142,
            c1 + 29,
            "Discard",
            f.small_bold.as_ref(),
            Kind::DangerGhost,
            m.hover == Some(Zone::ProfDiscard),
        );
        draw_button(
            c,
            p,
            dpi,
            x0 + pw - 136,
            c1 + 5,
            x0 + pw - 16,
            c1 + 29,
            "Save changes",
            f.small_bold.as_ref(),
            Kind::Primary,
            m.hover == Some(Zone::ProfSave),
        );
    } else {
        let st_font = if m.prof_saving.is_some() && st_txt.as_ref() == "Saving…" {
            f.small_bold.as_ref()
        } else {
            f.tiny.as_ref()
        };
        c.text(st_txt.as_ref(), &rect(dpi, x0 + 292, c1 + 8, x0 + pw - 16, c1 + 26), st_font, st_col, Align::Right);
    }

    c.text(
        "Enable profile switching & translation",
        &rect(dpi, x0 + 16, c1 + 34, x0 + 382, c1 + 56),
        f.body.as_ref(),
        p.text_primary,
        Align::Left,
    );
    draw_switch(c, p, dpi, x0 + 394, c1 + 34, cfg.enabled, m.hover == Some(Zone::ProfEnable), true);
    c.text(
        "Remember active profile on restart",
        &rect(dpi, x0 + 468, c1 + 34, x0 + pw - 68, c1 + 56),
        f.body.as_ref(),
        p.text_primary,
        Align::Left,
    );
    draw_switch(c, p, dpi, x0 + pw - 58, c1 + 34, cfg.remember, m.hover == Some(Zone::ProfRemember), true);

    c.text("Switch shortcut", &rect(dpi, x0 + 16, c1 + 68, x0 + 118, c1 + 90), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_input_box(
        c,
        p,
        f,
        dpi,
        x0 + 124,
        c1 + 66,
        x0 + 252,
        c1 + 92,
        &cfg.cycle_shortcut,
        "Optional",
        m.focus == Some(EditField::ProfCycle),
        false,
    );
    let rec_cyc_lbl = if m.capture_target == Some(CaptureTarget::ProfCycle) { "Press…" } else { "Record…" };
    draw_button(
        c,
        p,
        dpi,
        x0 + 258,
        c1 + 66,
        x0 + 338,
        c1 + 92,
        rec_cyc_lbl,
        f.small_bold.as_ref(),
        if m.capture_target == Some(CaptureTarget::ProfCycle) { Kind::Primary } else { Kind::Quiet },
        m.hover == Some(Zone::ProfRecordCycle),
    );
    c.text("AI timeout", &rect(dpi, x0 + 354, c1 + 68, x0 + 424, c1 + 90), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_button(
        c,
        p,
        dpi,
        x0 + 428,
        c1 + 66,
        x0 + 502,
        c1 + 92,
        &format!("{} s ▾", cfg.timeout_secs),
        f.small_bold.as_ref(),
        Kind::Quiet,
        m.hover == Some(Zone::ProfCycleTimeout),
    );
    let prov_summary = shared_ai_summary(&view.ai_polish);
    c.text(&prov_summary, &rect(dpi, x0 + 514, c1 + 68, x0 + pw - 16, c1 + 90), f.small.as_ref(), p.text_secondary, Align::Left);

    // Card 3: Scrollable list of ALL saved outputs (Dictation first)
    let list_y = sy + PROF_LIST_CARD_Y_OFF;
    draw_surface_card(c, p, dpi, x0, list_y, x0 + pw, bot);
    c.round(&rect(dpi, x0 + 16, list_y + 39, x0 + pw - 16, list_y + 40), 0.0, Some(p.hairline), None);
    let list_hdr = format!("VOICE OUTPUTS ({})", outputs.len());
    c.text(&list_hdr, &rect(dpi, x0 + 16, list_y + 11, x0 + 184, list_y + 28), f.overline.as_ref(), p.accent_text, Align::Left);

    let max_scroll = prof_list_max_scroll(outputs.len());
    if m.prof_dirty {
        c.text(
            "Draft has unsaved edits",
            &rect(dpi, x0 + 190, list_y + 11, x0 + 350, list_y + 29),
            f.tiny.as_ref(),
            p.warn_text,
            Align::Left,
        );
        draw_button(
            c,
            p,
            dpi,
            x0 + 356,
            list_y + 7,
            x0 + 480,
            list_y + 33,
            "Resume editor…",
            f.small_bold.as_ref(),
            Kind::Ghost,
            m.hover == Some(Zone::ProfResumeDraft),
        );
    } else {
        let hint = if !view.translation_enabled {
            "Enable switching above to activate a translation output."
        } else {
            "Use now switches next dictation. Edit… changes a profile without switching."
        };
        let hint_r = if max_scroll > 0 { x0 + pw - 204 } else { x0 + pw - 136 };
        c.text(hint, &rect(dpi, x0 + 190, list_y + 11, hint_r, list_y + 29), f.tiny.as_ref(), p.text_secondary, Align::Left);
    }
    if max_scroll > 0 {
        draw_button(
            c,
            p,
            dpi,
            x0 + pw - 196,
            list_y + 7,
            x0 + pw - 168,
            list_y + 33,
            "▲",
            f.tiny.as_ref(),
            Kind::Quiet,
            m.hover == Some(Zone::ProfScrollUp),
        );
        draw_button(
            c,
            p,
            dpi,
            x0 + pw - 164,
            list_y + 7,
            x0 + pw - 136,
            list_y + 33,
            "▼",
            f.tiny.as_ref(),
            Kind::Quiet,
            m.hover == Some(Zone::ProfScrollDown),
        );
    }
    draw_button(
        c,
        p,
        dpi,
        x0 + pw - 128,
        list_y + 7,
        x0 + pw - 16,
        list_y + 33,
        "+ Add profile",
        f.small_bold.as_ref(),
        Kind::Quiet,
        m.hover == Some(Zone::ProfAdd),
    );

    let vp_top = sy + PROF_LIST_VP_TOP_OFF;
    let vp_bot = bot - PROF_LIST_VP_PAD_BOT;
    let scroll = m.scroll_profiles.clamp(0, max_scroll);
    let row_l = x0 + 10;
    let row_r = x0 + pw - 20;
    let saved = c.clip(&rect(dpi, x0, vp_top, x0 + pw, vp_bot));
    for (i, row) in outputs.iter().enumerate() {
        let ry = vp_top - scroll + (i as i32) * PROF_ROW_H;
        let rb = ry + PROF_ROW_H;
        if rb <= vp_top || ry >= vp_bot {
            continue;
        }
        let prev_active = i > 0 && outputs[i - 1].active;
        if i > 0 && !row.active && !prev_active {
            c.round(&rect(dpi, row_l + 6, ry, row_r - 6, ry + 1), 0.0, Some(p.hairline), None);
        }
        if row.active {
            let alpha = if p.dark { 36 } else { 22 };
            c.round_tinted(
                &rect(dpi, row_l, ry + 2, row_r, rb - 2),
                px(9, dpi) as f32,
                Some(fade(p.accent_fill, alpha)),
                Some((fade(p.accent_fill, 150), hair(dpi) * 1.1)),
            );
            c.round(
                &rect(dpi, row_l + 1, ry + 8, row_l + 4, rb - 8),
                px(2, dpi) as f32,
                Some(p.accent_fill),
                None,
            );
        }

        let unavailable = !row.active && row.request.is_none();
        let badge_rc = rect(dpi, row_l + 8, ry + 10, row_l + 64, ry + 38);
        if row.active {
            c.round(&badge_rc, px(8, dpi) as f32, Some(p.accent_fill), None);
            c.text(&row.badge, &badge_rc, f.small_bold.as_ref(), p.on_accent, Align::Center);
        } else if unavailable && row.index.is_some() {
            c.round(&badge_rc, px(8, dpi) as f32, Some(p.surface_inset), None);
            c.text(&row.badge, &badge_rc, f.small_bold.as_ref(), p.text_tertiary, Align::Center);
        } else {
            let alpha = if p.dark { 42 } else { 24 };
            c.round_tinted(&badge_rc, px(8, dpi) as f32, Some(fade(p.accent_fill, alpha)), None);
            c.text(&row.badge, &badge_rc, f.small_bold.as_ref(), p.accent_text, Align::Center);
        }

        let name_col = if unavailable && row.index.is_some() { p.text_secondary } else { p.text_primary };
        c.text_bidi(
            &row.name,
            &rect(dpi, row_l + 74, ry + 5, row_r - 198, ry + 25),
            f.body_bold.as_ref(),
            f.persian_body.as_ref(),
            name_col,
        );
        c.text(
            &row.detail,
            &rect(dpi, row_l + 74, ry + 25, row_r - 198, ry + 43),
            f.small.as_ref(),
            p.text_secondary,
            Align::Left,
        );

        let use_rc = rect(dpi, row_r - 190, ry + 10, row_r - 94, ry + 38);
        if row.active {
            let alpha = if p.dark { 48 } else { 28 };
            c.round_tinted(&use_rc, px(8, dpi) as f32, Some(fade(p.accent_fill, alpha)), None);
            c.text("✓ Active", &use_rc, f.small_bold.as_ref(), p.accent_text, Align::Center);
        } else if let Some(request) = row.request {
            draw_button(
                c,
                p,
                dpi,
                row_r - 190,
                ry + 10,
                row_r - 94,
                ry + 38,
                "Use now",
                f.small_bold.as_ref(),
                Kind::Outline,
                m.hover == Some(Zone::ProfUseRow(request)),
            );
        } else {
            let disabled_profile = row
                .index
                .and_then(|saved_idx| view.translation.profiles.get(saved_idx))
                .is_some_and(|prof| !prof.enabled);
            let unavail_lbl = if disabled_profile { "Disabled" } else { "Unavailable" };
            c.round(&use_rc, px(8, dpi) as f32, Some(p.surface_inset), None);
            c.text(unavail_lbl, &use_rc, f.tiny.as_ref(), p.text_tertiary, Align::Center);
        }

        if let Some(saved_idx) = row.index {
            draw_button(
                c,
                p,
                dpi,
                row_r - 86,
                ry + 10,
                row_r - 8,
                ry + 38,
                "Edit…",
                f.small_bold.as_ref(),
                Kind::Ghost,
                m.hover == Some(Zone::ProfEditRow(saved_idx)),
            );
        }
    }
    c.unclip(saved);

    // Subtle scrollbar track + thumb when there are more saved outputs than fit at once
    if max_scroll > 0 {
        let track_t = vp_top + 4;
        let track_b = vp_bot - 4;
        let track_h = (track_b - track_t).max(1);
        let content_h = (outputs.len() as i32 * PROF_ROW_H).max(1);
        let vp_h = (vp_bot - vp_top).max(1);
        let thumb_h = ((track_h * vp_h) / content_h).clamp(28, track_h);
        let travel = (track_h - thumb_h).max(0);
        let thumb_y = track_t + (travel * m.scroll_profiles.clamp(0, max_scroll)) / max_scroll;
        c.round(
            &rect(dpi, x0 + pw - 12, track_t, x0 + pw - 6, track_b),
            px(3, dpi) as f32,
            Some(p.surface_inset),
            None,
        );
        c.round_tinted(
            &rect(dpi, x0 + pw - 12, thumb_y, x0 + pw - 6, thumb_y + thumb_h),
            px(3, dpi) as f32,
            Some(fade(p.accent_fill, if p.dark { 160 } else { 130 })),
            None,
        );
    }
}

fn draw_profile_editor(m: &Model, c: &Canvas, p: &Palette, view: &View, sy: i32) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let pw = CONTENT_W;
    let bot = CONTENT_Y + CONTENT_H;

    let cfg = m.prof_draft.as_ref().unwrap_or(&view.translation);
    let idx = m.prof_index.min(cfg.profiles.len().saturating_sub(1));
    let Some(prof) = cfg.profiles.get(idx) else {
        return;
    };

    // Header bar
    draw_button(
        c,
        p,
        dpi,
        x0,
        sy + 2,
        x0 + 86,
        sy + 32,
        "← Back",
        f.small_bold.as_ref(),
        Kind::Quiet,
        m.hover == Some(Zone::ProfBack),
    );
    let badge = cfg.profile_badge(idx);
    let disp_name = if prof.name.trim().is_empty() { "Untitled profile" } else { prof.name.trim() };
    let heading = if prof.enabled {
        format!("Edit {disp_name} [{badge}]")
    } else {
        format!("Edit {disp_name} [{badge}] · Disabled")
    };
    c.text_bidi(
        &heading,
        &rect(dpi, x0 + 98, sy + 2, x0 + pw - 14, sy + 32),
        f.heading.as_ref(),
        f.persian_body.as_ref(),
        p.text_primary,
    );

    // Context hint about whether saving affects active output
    let editing_active = view
        .translation
        .active_index()
        .and_then(|i| view.translation.profiles.get(i))
        .is_some_and(|saved_active| saved_active.id == prof.id);
    let (ctx_hint, ctx_col) = if editing_active && !prof.enabled {
        ("Disabling the active profile will return your next dictation to Dictation on Save.", p.warn_text)
    } else if editing_active {
        ("Saving updates this active profile for your next dictation.", p.accent_text)
    } else {
        ("Saving will not switch your active output. Use now in the list changes what runs next.", p.text_secondary)
    };
    c.text(ctx_hint, &rect(dpi, x0 + 4, sy + 36, x0 + pw - 4, sy + 54), f.small.as_ref(), ctx_col, Align::Left);

    // Main editor form card
    let form_y = sy + 60;
    let form_b = sy + 464;
    draw_surface_card(c, p, dpi, x0, form_y, x0 + pw, form_b);
    c.round(&rect(dpi, x0 + 18, form_y + 208, x0 + pw - 18, form_y + 209), 0.0, Some(p.hairline), None);
    c.round(&rect(dpi, x0 + 18, form_y + 318, x0 + pw - 18, form_y + 319), 0.0, Some(p.hairline), None);

    // Row 1: Name + Target language
    c.text("Profile name", &rect(dpi, x0 + 18, form_y + 18, x0 + 148, form_y + 42), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_input_box(
        c,
        p,
        f,
        dpi,
        x0 + 154,
        form_y + 16,
        x0 + 480,
        form_y + 44,
        &prof.name,
        "Name…",
        m.focus == Some(EditField::ProfName),
        false,
    );
    c.text("Target language", &rect(dpi, x0 + 500, form_y + 18, x0 + 622, form_y + 42), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_input_box(
        c,
        p,
        f,
        dpi,
        x0 + 628,
        form_y + 16,
        x0 + pw - 18,
        form_y + 44,
        &prof.target,
        "English",
        m.focus == Some(EditField::ProfTarget),
        false,
    );

    // Row 2: Processing engine + route / privacy note
    c.text("Process with", &rect(dpi, x0 + 18, form_y + 58, x0 + 148, form_y + 82), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_segmented(
        c,
        p,
        f,
        dpi,
        x0 + 154,
        form_y + 56,
        326,
        28,
        &["AI · Shared provider", "Offline · On device"],
        usize::from(prof.offline),
    );
    let (route_txt, route_col) = if prof.offline {
        if crate::offline::language_code(&prof.target).is_some() {
            (String::from("On this device via tinytranslate · No API key needed."), p.ready_text)
        } else {
            (String::from("Enter a supported offline language (e.g. English, Persian, fa)."), p.danger)
        }
    } else if view.ai_polish.model.trim().is_empty() || view.ai_polish.endpoint.trim().is_empty() {
        (String::from("No AI provider configured yet — configure in Settings → AI connection."), p.warn_text)
    } else if view.ai_polish.provider == AiProvider::Ollama {
        let host = endpoint_host(&view.ai_polish.endpoint).unwrap_or("127.0.0.1");
        (
            format!("Local server ({host}) · {} — text only; audio stays on device.", view.ai_polish.model.trim()),
            p.text_secondary,
        )
    } else {
        let host = endpoint_host(&view.ai_polish.endpoint).unwrap_or("custom API");
        (
            format!("Sends text to {host} · {} — audio stays on device.", view.ai_polish.model.trim()),
            p.text_secondary,
        )
    };
    c.text_wrap(&route_txt, &rect(dpi, x0 + 500, form_y + 54, x0 + pw - 18, form_y + 90), f.tiny.as_ref(), route_col, Align::Left);

    // Row 3: AI Instruction OR Offline explanation
    if prof.offline {
        c.text("Offline mode", &rect(dpi, x0 + 18, form_y + 100, x0 + 148, form_y + 124), f.small_bold.as_ref(), p.text_primary, Align::Left);
        c.round(
            &rect(dpi, x0 + 154, form_y + 98, x0 + pw - 18, form_y + 196),
            px(8, dpi) as f32,
            Some(p.surface_inset),
            Some((p.hairline, hair(dpi))),
        );
        let (off_msg, off_col) = if crate::offline::language_code(&prof.target).is_some() {
            (
                "Offline profiles only need a target language — no AI prompt or API key is required.\nMissing language packs download automatically on first use, or you can manage them in Selected text & offline packs…",
                p.text_secondary,
            )
        } else {
            (
                "Target language is not recognized for offline translation yet.\nEnter a supported language name or code above (such as English, Persian, French, German, or fa).",
                p.danger,
            )
        };
        c.text_wrap(off_msg, &rect(dpi, x0 + 166, form_y + 108, x0 + pw - 30, form_y + 188), f.small.as_ref(), off_col, Align::Left);
    } else {
        c.text("AI instruction", &rect(dpi, x0 + 18, form_y + 100, x0 + 148, form_y + 124), f.small_bold.as_ref(), p.text_primary, Align::Left);
        draw_input_box(
            c,
            p,
            f,
            dpi,
            x0 + 154,
            form_y + 98,
            x0 + pw - 18,
            form_y + 196,
            &prof.instruction,
            "Describe translation tone & rules…",
            m.focus == Some(EditField::ProfInstruction),
            true,
        );
    }

    // Section 2: Shortcut, cycle & order
    c.text("SHORTCUT, CYCLE & ORDER", &rect(dpi, x0 + 18, form_y + 218, x0 + 300, form_y + 234), f.overline.as_ref(), p.accent_text, Align::Left);
    c.text("Profile enabled", &rect(dpi, x0 + 18, form_y + 242, x0 + 148, form_y + 264), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + 154, form_y + 242, prof.enabled, m.hover == Some(Zone::ProfActive), true);
    c.text(
        "Include in cycle",
        &rect(dpi, x0 + 232, form_y + 242, x0 + 356, form_y + 264),
        f.body.as_ref(),
        if prof.enabled { p.text_primary } else { p.text_secondary },
        Align::Left,
    );
    draw_switch(c, p, dpi, x0 + 362, form_y + 242, prof.in_cycle, m.hover == Some(Zone::ProfInCycle), prof.enabled);
    if !prof.enabled {
        c.text("(paused while disabled)", &rect(dpi, x0 + 414, form_y + 242, x0 + 610, form_y + 264), f.tiny.as_ref(), p.text_secondary, Align::Left);
    }

    let order_lbl = format!("Order: {} / {}", idx + 1, cfg.profiles.len());
    c.text(&order_lbl, &rect(dpi, x0 + 616, form_y + 242, x0 + 722, form_y + 264), f.small_bold.as_ref(), p.text_secondary, Align::Right);
    if idx > 0 {
        draw_button(c, p, dpi, x0 + 730, form_y + 240, x0 + 812, form_y + 266, "Move Up", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::ProfMoveUp));
    } else {
        c.round(&rect(dpi, x0 + 730, form_y + 240, x0 + 812, form_y + 266), px(9, dpi) as f32, Some(p.surface_inset), None);
        c.text("Move Up", &rect(dpi, x0 + 730, form_y + 240, x0 + 812, form_y + 266), f.small_bold.as_ref(), p.text_tertiary, Align::Center);
    }
    if idx + 1 < cfg.profiles.len() {
        draw_button(c, p, dpi, x0 + 818, form_y + 240, x0 + pw - 18, form_y + 266, "Move Down", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::ProfMoveDown));
    } else {
        c.round(&rect(dpi, x0 + 818, form_y + 240, x0 + pw - 18, form_y + 266), px(9, dpi) as f32, Some(p.surface_inset), None);
        c.text("Move Down", &rect(dpi, x0 + 818, form_y + 240, x0 + pw - 18, form_y + 266), f.small_bold.as_ref(), p.text_tertiary, Align::Center);
    }

    // Row 5: Direct shortcut + Reset/Delete
    c.text("Direct shortcut", &rect(dpi, x0 + 18, form_y + 280, x0 + 148, form_y + 304), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_input_box(
        c,
        p,
        f,
        dpi,
        x0 + 154,
        form_y + 278,
        x0 + 448,
        form_y + 306,
        &prof.shortcut,
        "Optional (e.g. Ctrl+Alt+I)",
        m.focus == Some(EditField::ProfShortcut),
        false,
    );
    let rec_dir_lbl = if m.capture_target == Some(CaptureTarget::ProfDirect) { "Press…" } else { "Record…" };
    draw_button(
        c,
        p,
        dpi,
        x0 + 456,
        form_y + 278,
        x0 + 544,
        form_y + 306,
        rec_dir_lbl,
        f.small_bold.as_ref(),
        if m.capture_target == Some(CaptureTarget::ProfDirect) { Kind::Primary } else { Kind::Quiet },
        m.hover == Some(Zone::ProfRecordDirect),
    );
    draw_button(
        c,
        p,
        dpi,
        x0 + 552,
        form_y + 278,
        x0 + 622,
        form_y + 306,
        "Clear",
        f.small_bold.as_ref(),
        Kind::DangerGhost,
        m.hover == Some(Zone::ProfClearShortcut),
    );
    let reset_lbl = cfg.reset_label(idx);
    draw_button(
        c,
        p,
        dpi,
        x0 + pw - 134,
        form_y + 278,
        x0 + pw - 18,
        form_y + 306,
        reset_lbl,
        f.small_bold.as_ref(),
        Kind::DangerGhost,
        m.hover == Some(Zone::ProfReset),
    );

    // Row 6: Sample Test
    draw_button(
        c,
        p,
        dpi,
        x0 + 18,
        form_y + 332,
        x0 + 144,
        form_y + 362,
        "Test Sample",
        f.small_bold.as_ref(),
        Kind::Quiet,
        m.hover == Some(Zone::ProfTest),
    );
    c.text("Mock text only", &rect(dpi, x0 + 18, form_y + 366, x0 + 144, form_y + 384), f.tiny.as_ref(), p.text_secondary, Align::Center);

    c.round(
        &rect(dpi, x0 + 154, form_y + 328, x0 + pw - 18, form_y + 392),
        px(8, dpi) as f32,
        Some(p.surface_inset),
        None,
    );
    let (sample_txt, sample_col) = if !m.prof_status.is_empty() {
        let col = match m.prof_status_ok {
            Some(true) => p.ready_text,
            Some(false) => p.danger,
            None => p.text_secondary,
        };
        (m.prof_status.as_str(), col)
    } else if prof.offline {
        (
            "Test Sample translates a mock sentence locally via tinytranslate (downloads missing pack if needed). Nothing is typed or saved.",
            p.text_secondary,
        )
    } else {
        (
            "Test Sample sends a mock sentence to your shared AI provider. Nothing is typed or saved.",
            p.text_secondary,
        )
    };
    c.text_wrap_bidi(
        sample_txt,
        &rect(dpi, x0 + 164, form_y + 334, x0 + pw - 28, form_y + 388),
        f.small.as_ref(),
        f.persian_body.as_ref(),
        sample_col,
    );

    // Footer action bar
    let foot_y = sy + 474;
    draw_surface_card(c, p, dpi, x0, foot_y, x0 + pw, bot);
    let (foot_txt, foot_col) = if m.prof_saving.is_some() {
        ("Saving translation settings…", p.accent_text)
    } else if m.prof_dirty {
        ("Back keeps your draft. Cancel undoes this edit.", p.warn_text)
    } else {
        ("No unsaved changes.", p.text_secondary)
    };
    c.text(foot_txt, &rect(dpi, x0 + 18, foot_y + 16, x0 + pw - 336, foot_y + 38), f.small.as_ref(), foot_col, Align::Left);

    if m.prof_dirty && m.prof_saving.is_none() {
        draw_button(
            c,
            p,
            dpi,
            x0 + pw - 324,
            foot_y + 11,
            x0 + pw - 240,
            foot_y + 43,
            "Discard",
            f.small_bold.as_ref(),
            Kind::DangerGhost,
            m.hover == Some(Zone::ProfDiscard),
        );
    }
    draw_button(
        c,
        p,
        dpi,
        x0 + pw - 232,
        foot_y + 11,
        x0 + pw - 146,
        foot_y + 43,
        "Cancel",
        f.small_bold.as_ref(),
        Kind::Quiet,
        m.hover == Some(Zone::ProfCancel),
    );
    let save_lbl = if m.prof_saving.is_some() { "Saving…" } else { "Save changes" };
    if m.prof_saving.is_none() {
        draw_button(
            c,
            p,
            dpi,
            x0 + pw - 138,
            foot_y + 11,
            x0 + pw - 16,
            foot_y + 43,
            save_lbl,
            f.small_bold.as_ref(),
            Kind::Primary,
            m.hover == Some(Zone::ProfSave),
        );
    } else {
        c.round(&rect(dpi, x0 + pw - 138, foot_y + 11, x0 + pw - 16, foot_y + 43), px(9, dpi) as f32, Some(p.surface_inset), None);
        c.text(save_lbl, &rect(dpi, x0 + pw - 138, foot_y + 11, x0 + pw - 16, foot_y + 43), f.small_bold.as_ref(), p.text_tertiary, Align::Center);
    }
}

fn draw_settings(m: &Model, c: &Canvas, p: &Palette, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let pw = CONTENT_W;

    let title = if !view.onboarding_done && m.settings_subtab == SETTINGS_GENERAL {
        "Welcome to Walkie"
    } else {
        "Settings"
    };
    c.text(title, &rect(dpi, x0, y0, x0 + 196, y0 + 28), f.title.as_ref(), p.text_primary, Align::Left);
    draw_segmented(
        c,
        p,
        f,
        dpi,
        x0 + 204,
        y0,
        602,
        30,
        &["General", "Speech languages", "AI connection", "AI diagnostics"],
        m.settings_subtab.min(SETTINGS_DIAG),
    );
    draw_button(
        c,
        p,
        dpi,
        x0 + pw - 104,
        y0,
        x0 + pw,
        y0 + 28,
        "Quit Walkie",
        f.small_bold.as_ref(),
        Kind::DangerGhost,
        m.hover == Some(Zone::Quit),
    );

    let sy = y0 + 38;
    match m.settings_subtab {
        SETTINGS_GENERAL => draw_settings_general(m, c, p, view, sy),
        SETTINGS_LANGUAGES => draw_settings_languages(m, c, p, view, sy),
        SETTINGS_AI => draw_settings_ai(m, c, p, view, sy),
        _ => draw_ai_activity_subpane(m, c, p, view, sy),
    }
}

fn draw_settings_general(m: &Model, c: &Canvas, p: &Palette, view: &View, sy: i32) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let pw = CONTENT_W;

    // Card 1: Shortcut & Microphone
    let c1 = sy;
    draw_surface_card(c, p, dpi, x0, c1, x0 + pw, c1 + 122);
    c.text("Shortcut and microphone", &rect(dpi, x0 + 16, c1 + 6, x0 + 290, c1 + 26), f.heading.as_ref(), p.text_primary, Align::Left);
    if !view.onboarding_done {
        c.text(
            "Choose your shortcut and microphone, then click Apply to finish setup.",
            &rect(dpi, x0 + 296, c1 + 7, x0 + pw - 16, c1 + 25),
            f.small_bold.as_ref(),
            p.accent_text,
            Align::Right,
        );
    }
    c.text("Hold to talk", &rect(dpi, x0 + 16, c1 + 32, x0 + 120, c1 + 56), f.small_bold.as_ref(), p.text_primary, Align::Left);
    let chord_val = if m.chord_loaded.is_some() { m.chord_draft.as_str() } else { view.chord.as_str() };
    draw_input_box(c, p, f, dpi, x0 + 124, c1 + 30, x0 + pw - 266, c1 + 58, chord_val, "Ctrl+Alt+D", m.focus == Some(EditField::SetChord), false);
    let recording_main = m.capture_target == Some(CaptureTarget::HoldToTalk);
    let rec_lbl = if recording_main { "Press key… (Esc)" } else { "Record shortcut" };
    draw_button(
        c,
        p,
        dpi,
        x0 + pw - 258,
        c1 + 30,
        x0 + pw - 108,
        c1 + 58,
        rec_lbl,
        f.small_bold.as_ref(),
        if recording_main { Kind::Primary } else { Kind::Quiet },
        m.hover == Some(Zone::SetRecordShortcut),
    );
    draw_button(c, p, dpi, x0 + pw - 100, c1 + 30, x0 + pw - 16, c1 + 58, "Apply", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::SetApplyShortcut));

    c.text("Quick preset", &rect(dpi, x0 + 16, c1 + 68, x0 + 120, c1 + 92), f.small_bold.as_ref(), p.text_primary, Align::Left);
    let preset_lbl = WIN_SHORTCUT_PRESETS
        .iter()
        .find(|(lbl, cfg)| lbl.eq_ignore_ascii_case(chord_val.trim()) || cfg.eq_ignore_ascii_case(chord_val.trim()))
        .map(|(lbl, _)| format!("{lbl}  (cycle presets) ▾"))
        .unwrap_or_else(|| String::from("Choose a preset shortcut… ▾"));
    draw_button(c, p, dpi, x0 + 124, c1 + 66, x0 + 468, c1 + 94, &preset_lbl, f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::SetPresetCycle));
    c.text("Microphone", &rect(dpi, x0 + 484, c1 + 68, x0 + 572, c1 + 92), f.small_bold.as_ref(), p.text_primary, Align::Left);
    let mic_lbl = view.device.as_deref().unwrap_or("System Default");
    let mic_btn_txt = format!("{} ▾", if mic_lbl.chars().count() > 28 { format!("{}…", mic_lbl.chars().take(27).collect::<String>()) } else { mic_lbl.to_owned() });
    draw_button(c, p, dpi, x0 + 578, c1 + 66, x0 + pw - 16, c1 + 94, &mic_btn_txt, f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::SetMicCycle));
    let hint_txt = m
        .chord_hint
        .as_deref()
        .unwrap_or("In any text field, hold the shortcut while speaking and release to type. Press Esc to cancel.");
    let hint_col = if recording_main { p.accent_text } else { p.text_secondary };
    c.text(hint_txt, &rect(dpi, x0 + 16, c1 + 99, x0 + pw - 16, c1 + 116), f.tiny.as_ref(), hint_col, Align::Left);

    // Card 2: Dictation & Text insertion + Permissions status
    let c2 = sy + 130;
    let split = x0 + 484;
    draw_surface_card(c, p, dpi, x0, c2, split, c2 + 164);
    c.text("Dictation", &rect(dpi, x0 + 16, c2 + 8, split - 16, c2 + 30),
        f.heading.as_ref(), p.text_primary, Align::Left);
    for (dy, label, value, zone) in [
        (40, "Double-tap for hands-free dictation", view.hands_free, Zone::HandsFree),
        (82, "Play sound cues", view.sound_cues, Zone::SoundCues),
        (124, "Show live preview while speaking", view.live, Zone::Live),
    ] {
        c.text(label, &rect(dpi, x0 + 16, c2 + dy, split - 68, c2 + dy + 22),
            f.body.as_ref(), p.text_primary, Align::Left);
        draw_switch(c, p, dpi, split - 58, c2 + dy, value, m.hover == Some(zone), true);
    }

    let left = split + 28;
    let right = x0 + pw - 16;
    draw_surface_card(c, p, dpi, split + 12, c2, x0 + pw, c2 + 164);
    c.text("Text insertion", &rect(dpi, left, c2 + 8, right, c2 + 30),
        f.heading.as_ref(), p.text_primary, Align::Left);
    draw_segmented(c, p, f, dpi, left, c2 + 40, right - left, 32,
        &["Type directly", "Paste from clipboard"],
        usize::from(view.delivery_mode == DeliveryMode::ClipboardPaste));
    let hint = match view.delivery_mode {
        DeliveryMode::DirectType => "Walkie types into the active field and leaves your clipboard untouched.",
        DeliveryMode::ClipboardPaste => "Walkie pastes plain text. If your clipboard contains other formats, Walkie types directly instead.",
    };
    c.text_wrap(hint, &rect(dpi, left, c2 + 82, right, c2 + 130),
        f.small.as_ref(), p.text_secondary, Align::Left);
    let warning = view.status.contains("Could not") || view.status.contains("disconnected");
    let (perm_note, perm_col) = if warning {
        ("Permissions: check Windows microphone privacy or elevated target window.", p.warn_text)
    } else {
        ("Permissions: Windows microphone and keyboard input ready.", p.ready_text)
    };
    c.text(perm_note, &rect(dpi, left, c2 + 136, right, c2 + 154), f.tiny.as_ref(), perm_col, Align::Left);

    // Card 3: Appearance, Active Tray Icon Color & Updates
    let c3 = sy + 302;
    draw_surface_card(c, p, dpi, x0, c3, x0 + pw, CONTENT_Y + CONTENT_H);
    c.round(&rect(dpi, x0 + 16, c3 + 60, x0 + pw - 16, c3 + 61), 0.0, Some(p.hairline), None);
    c.round(&rect(dpi, x0 + 16, c3 + 100, x0 + pw - 16, c3 + 101), 0.0, Some(p.hairline), None);
    c.round(&rect(dpi, x0 + 16, c3 + 140, x0 + pw - 16, c3 + 141), 0.0, Some(p.hairline), None);
    c.round(&rect(dpi, x0 + 16, c3 + 180, x0 + pw - 16, c3 + 181), 0.0, Some(p.hairline), None);
    c.text("Appearance and updates", &rect(dpi, x0 + 16, c3 + 6, x0 + 360, c3 + 28), f.heading.as_ref(), p.text_primary, Align::Left);
    c.text("Start Walkie with Windows", &rect(dpi, x0 + 16, c3 + 32, x0 + pw - 74, c3 + 54), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + pw - 58, c3 + 32, view.autostart, m.hover == Some(Zone::Autostart), true);
    c.text("Appearance", &rect(dpi, x0 + 16, c3 + 68, x0 + 220, c3 + 92), f.body_bold.as_ref(), p.text_primary, Align::Left);
    draw_segmented(
        c,
        p,
        f,
        dpi,
        x0 + pw - 276,
        c3 + 66,
        260,
        28,
        &["System", "Light", "Dark"],
        match view.theme {
            ThemeMode::System => 0,
            ThemeMode::Light => 1,
            ThemeMode::Dark => 2,
        },
    );
    c.text("Active icon color", &rect(dpi, x0 + 16, c3 + 108, x0 + 180, c3 + 132), f.body_bold.as_ref(), p.text_primary, Align::Left);
    let norm_color = config::normalize_active_icon_color(&view.active_icon_color);
    let sw_count = config::ACTIVE_ICON_PRESETS.len() as i32;
    let sw_gap = 6;
    let sw_start = 186;
    let sw_w = (pw - sw_start - 16 - (sw_count - 1) * sw_gap) / sw_count;
    for (i, (label, preset_val, rgb)) in config::ACTIVE_ICON_PRESETS.iter().enumerate() {
        let sx = x0 + sw_start + (i as i32) * (sw_w + sw_gap);
        let sel = norm_color.eq_ignore_ascii_case(preset_val);
        let hov = m.hover == Some(Zone::SetIconColor(i));
        let rc = rect(dpi, sx, c3 + 106, sx + sw_w, c3 + 134);
        if sel {
            c.round_tinted(&rc, px(8, dpi) as f32, Some(fade(p.accent_fill, 42)), Some((p.accent_fill, hair(dpi) * 1.5)));
        } else {
            let bg = if hov { p.surface_hover } else { p.surface_inset };
            c.round(&rc, px(8, dpi) as f32, Some(bg), Some((p.hairline, hair(dpi))));
        }
        let dot_rgb = rgb.unwrap_or_else(icon::system_accent_rgb);
        c.circle(px(SHADOW + sx + 14, dpi), px(SHADOW + c3 + 120, dpi), px(5, dpi).max(4), rgb_cr(dot_rgb));
        c.text(
            label,
            &rect(dpi, sx + 24, c3 + 106, sx + sw_w - 4, c3 + 134),
            if sel { f.small_bold.as_ref() } else { f.tiny.as_ref() },
            if sel { p.accent_text } else { p.text_primary },
            Align::Left,
        );
    }
    draw_button(c, p, dpi, x0 + 16, c3 + 146, x0 + 172, c3 + 174, "Check for Updates", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::CheckUpdates));
    let upd_txt = view
        .update_status
        .as_deref()
        .unwrap_or(concat!("Installed version: v", env!("CARGO_PKG_VERSION"), " · 100% Offline Speech · GPL-3.0"));
    c.text(upd_txt, &rect(dpi, x0 + 186, c3 + 150, x0 + pw - 16, c3 + 172), f.small.as_ref(), p.text_secondary, Align::Left);

    draw_button(c, p, dpi, x0 + 16, c3 + 186, x0 + 172, c3 + 214, "Check Model Updates", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::CheckModelUpdates));
    let model_upd_txt = view
        .model_update_status
        .as_deref()
        .unwrap_or("Speech models: dkaraush/tinyasr (GitHub)");
    let model_upd_col = if model_upd_txt.starts_with("OK:") || model_upd_txt.starts_with('✓') {
        p.ready_text
    } else if model_upd_txt.starts_with("Error:") || model_upd_txt.starts_with('✕') {
        p.danger
    } else {
        p.text_secondary
    };
    c.text(model_upd_txt, &rect(dpi, x0 + 186, c3 + 190, x0 + pw - 150, c3 + 212), f.small.as_ref(), model_upd_col, Align::Left);
    if view.model_updates_ready > 0 && !view.model_updating && view.download.is_none() {
        draw_button(c, p, dpi, x0 + pw - 142, c3 + 186, x0 + pw - 16, c3 + 214, "Update Models", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::UpdateModels));
    }
}

fn draw_settings_ai(m: &Model, c: &Canvas, p: &Palette, view: &View, sy: i32) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let pw = CONTENT_W;
    let ai = &view.ai_polish;
    let draft_provider = if m.ai_loaded.is_some() { m.ai_draft_provider } else { ai.provider };
    let draft_endpoint = if m.ai_loaded.is_some() { m.ai_draft_endpoint.as_str() } else { ai.endpoint.as_str() };
    let draft_model = if m.ai_loaded.is_some() { m.ai_draft_model.as_str() } else { ai.model.as_str() };
    let draft_env = if m.ai_loaded.is_some() { m.ai_draft_key_env.as_str() } else { ai.api_key_env.as_str() };

    c.text(
        "Shared by Writing AI Polish and AI Translate profiles. Offline translation needs no API key.",
        &rect(dpi, x0, sy, x0 + pw, sy + 16),
        f.small.as_ref(),
        p.text_secondary,
        Align::Left,
    );

    // Card 1: Inline Connection & Credentials
    let c1 = sy + 20;
    draw_surface_card(c, p, dpi, x0, c1, x0 + pw, c1 + 312);
    c.text("SHARED AI CONNECTION & CREDENTIALS", &rect(dpi, x0 + 16, c1 + 10, x0 + 420, c1 + 26), f.overline.as_ref(), p.accent_text, Align::Left);
    if !ai.model.trim().is_empty() && !ai.endpoint.trim().is_empty() {
        let lbl = match ai.provider {
            AiProvider::OpenAiCompat => "Configured · Custom API",
            AiProvider::Ollama => "Configured · Local Server",
        };
        draw_status_pill(c, p, f, dpi, x0 + pw - 224, c1 + 6, x0 + pw - 16, c1 + 30, lbl, p.ready_dot, p.ready_text, false);
    } else {
        draw_status_pill(c, p, f, dpi, x0 + pw - 224, c1 + 6, x0 + pw - 16, c1 + 30, "Not configured · Offline", p.text_tertiary, p.text_secondary, true);
    }

    // Provider switch
    c.text("Provider", &rect(dpi, x0 + 16, c1 + 40, x0 + 124, c1 + 64), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_segmented(
        c,
        p,
        f,
        dpi,
        x0 + 130,
        c1 + 38,
        pw - 146,
        28,
        &["Custom OpenAI-Compatible API (HTTPS)", "Local Server (Ollama / LM Studio)"],
        usize::from(draft_provider == AiProvider::Ollama),
    );

    // Quick presets
    c.text("Quick preset", &rect(dpi, x0 + 16, c1 + 76, x0 + 124, c1 + 98), f.small_bold.as_ref(), p.text_secondary, Align::Left);
    let presets = ai_polish::AI_PRESETS;
    for (i, preset) in presets.iter().enumerate() {
        let rc = chip_item_rect(dpi, x0 + 130, c1 + 74, pw - 146, 26, presets.len(), i);
        let active = draft_provider == preset.provider
            && draft_endpoint.trim().eq_ignore_ascii_case(preset.base_url);
        let hov = m.hover == Some(Zone::AiPreset(i));
        if active {
            c.round_tinted(&rc, px(7, dpi) as f32, Some(fade(p.accent_fill, 42)), Some((p.accent_fill, hair(dpi) * 1.4)));
        } else {
            let bg = if hov { p.surface_hover } else { p.surface_inset };
            c.round(&rc, px(7, dpi) as f32, Some(bg), Some((p.hairline, hair(dpi))));
        }
        let short_lbl = match preset.label {
            "Ollama (Local)" => "Ollama",
            "LM Studio (Local)" => "LM Studio",
            other => other,
        };
        c.text(
            short_lbl,
            &rc,
            if active { f.small_bold.as_ref() } else { f.tiny.as_ref() },
            if active { p.accent_text } else { p.text_primary },
            Align::Center,
        );
    }

    // Editable fields
    c.text("Base URL", &rect(dpi, x0 + 16, c1 + 110, x0 + 124, c1 + 134), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_input_box(
        c,
        p,
        f,
        dpi,
        x0 + 130,
        c1 + 108,
        x0 + pw - 16,
        c1 + 136,
        draft_endpoint,
        if draft_provider == AiProvider::Ollama { "http://127.0.0.1:11434/v1" } else { "https://api.openai.com/v1" },
        m.focus == Some(EditField::AiEndpoint),
        false,
    );

    c.text("Model", &rect(dpi, x0 + 16, c1 + 146, x0 + 124, c1 + 170), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_input_box(
        c,
        p,
        f,
        dpi,
        x0 + 130,
        c1 + 144,
        x0 + pw - 16,
        c1 + 172,
        draft_model,
        if draft_provider == AiProvider::Ollama { "qwen2.5:3b" } else { "gpt-4o-mini" },
        m.focus == Some(EditField::AiModel),
        false,
    );

    c.text("API Key", &rect(dpi, x0 + 16, c1 + 182, x0 + 124, c1 + 206), f.small_bold.as_ref(), p.text_primary, Align::Left);
    let masked_key = "•".repeat(m.ai_draft_api_key.chars().count());
    let key_placeholder = if m.ai_clear_saved_key {
        "Saved key will be cleared on Save Connection"
    } else if view.ai_has_saved_key {
        "Saved in Windows Credential Manager — type to replace"
    } else {
        "Optional for local Ollama (stored in Credential Manager)"
    };
    draw_input_box(
        c,
        p,
        f,
        dpi,
        x0 + 130,
        c1 + 180,
        x0 + pw - 122,
        c1 + 208,
        &masked_key,
        key_placeholder,
        m.focus == Some(EditField::AiApiKey),
        false,
    );
    let clear_lbl = if m.ai_clear_saved_key && m.ai_draft_api_key.is_empty() { "Undo clear" } else { "Clear key" };
    draw_button(
        c,
        p,
        dpi,
        x0 + pw - 114,
        c1 + 180,
        x0 + pw - 16,
        c1 + 208,
        clear_lbl,
        f.small_bold.as_ref(),
        Kind::DangerGhost,
        m.hover == Some(Zone::AiClearKey),
    );

    c.text("Key env var", &rect(dpi, x0 + 16, c1 + 218, x0 + 124, c1 + 242), f.small_bold.as_ref(), p.text_secondary, Align::Left);
    draw_input_box(
        c,
        p,
        f,
        dpi,
        x0 + 130,
        c1 + 216,
        x0 + 460,
        c1 + 244,
        draft_env,
        "Optional (e.g. OPENAI_API_KEY)",
        m.focus == Some(EditField::AiKeyEnv),
        false,
    );
    c.text(
        "Optional env var fallback. Saved Credential Manager key takes priority.",
        &rect(dpi, x0 + 470, c1 + 218, x0 + pw - 16, c1 + 242),
        f.tiny.as_ref(),
        p.text_secondary,
        Align::Left,
    );

    c.round(&rect(dpi, x0 + 16, c1 + 255, x0 + pw - 16, c1 + 256), 0.0, Some(p.hairline), None);
    draw_button(c, p, dpi, x0 + 16, c1 + 266, x0 + 174, c1 + 296, "Save Connection", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::AiSave));
    draw_button(c, p, dpi, x0 + 184, c1 + 266, x0 + 334, c1 + 296, "Test Connection", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::AiTest));
    let status_txt = m
        .ai_local_status
        .as_deref()
        .or(view.ai_test_status.as_deref())
        .unwrap_or(if m.ai_dirty {
            "Unsaved changes — click Save Connection to apply."
        } else {
            "Edit provider, Base URL, Model, or API Key inline and click Save Connection."
        });
    let status_col = if status_txt.starts_with("OK:") || status_txt == "Saved" {
        p.ready_text
    } else if status_txt.starts_with("Error:") {
        p.danger
    } else if m.ai_dirty {
        p.warn_text
    } else {
        p.text_secondary
    };
    c.text_wrap(status_txt, &rect(dpi, x0 + 348, c1 + 264, x0 + pw - 16, c1 + 306), f.small.as_ref(), status_col, Align::Left);

    // Card 2: Timeouts & Shared Scope (no duplicate AI Polish or English-words toggles)
    let c2 = sy + 342;
    draw_surface_card(c, p, dpi, x0, c2, x0 + pw, CONTENT_Y + CONTENT_H);
    c.text("TIMEOUTS & SHARED SCOPE", &rect(dpi, x0 + 16, c2 + 10, x0 + 360, c2 + 26), f.overline.as_ref(), p.accent_text, Align::Left);

    c.text("AI Polish timeout (falls back to offline Clean on timeout)", &rect(dpi, x0 + 16, c2 + 36, x0 + pw - 140, c2 + 58), f.body.as_ref(), p.text_primary, Align::Left);
    draw_button(c, p, dpi, x0 + pw - 122, c2 + 34, x0 + pw - 96, c2 + 60, "−", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::AiTimeoutDown));
    let to_lbl = format!("{} s", ai.effective_timeout_secs());
    c.text(&to_lbl, &rect(dpi, x0 + pw - 96, c2 + 34, x0 + pw - 42, c2 + 60), f.small_bold.as_ref(), p.text_primary, Align::Center);
    draw_button(c, p, dpi, x0 + pw - 42, c2 + 34, x0 + pw - 16, c2 + 60, "+", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::AiTimeoutUp));

    c.round(&rect(dpi, x0 + 16, c2 + 68, x0 + pw - 16, c2 + 69), 0.0, Some(p.hairline), None);
    let polish_state = ai_polish_mode_label(ai.mode_index());
    let ai_profiles = view.translation.profiles.iter().filter(|prof| prof.enabled && !prof.offline).count();
    let trans_state = if !view.translation_enabled {
        String::from("switching off")
    } else if ai_profiles == 0 {
        String::from("offline profiles only")
    } else {
        format!("{ai_profiles} AI profile(s) enabled ({} s timeout)", view.translation.timeout_secs)
    };
    let scope_txt = format!("Writing AI Polish: {polish_state}  ·  Translate: {trans_state}");
    c.text(&scope_txt, &rect(dpi, x0 + 16, c2 + 78, x0 + pw - 230, c2 + 102), f.small.as_ref(), p.text_primary, Align::Left);
    draw_button(c, p, dpi, x0 + pw - 220, c2 + 76, x0 + pw - 124, c2 + 104, "Writing →", f.small_bold.as_ref(), Kind::Ghost, m.hover == Some(Zone::OpenWritingTab));
    draw_button(c, p, dpi, x0 + pw - 116, c2 + 76, x0 + pw - 16, c2 + 104, "Translate →", f.small_bold.as_ref(), Kind::Ghost, m.hover == Some(Zone::OpenTranslateTab));

    c.round(&rect(dpi, x0 + 16, c2 + 112, x0 + pw - 16, c2 + 113), 0.0, Some(p.hairline), None);
    c.text_wrap(
        "Changing this connection affects both Writing AI Polish and AI translation profiles. Only spoken text is sent when enabled; audio stays on this PC and API keys stay in Windows Credential Manager, never in config.json.",
        &rect(dpi, x0 + 16, c2 + 120, x0 + pw - 16, CONTENT_Y + CONTENT_H - 10),
        f.small.as_ref(),
        p.text_secondary,
        Align::Left,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_order_wraps_and_forgets_vanished_actions() {
        let items = [Zone::Close, Zone::SetRecordShortcut, Zone::Edit(EditField::SetChord)];
        assert_eq!(next_zone(&items, Some(items[0]), true), Some(items[2]));
        assert_eq!(next_zone(&items, Some(items[2]), false), Some(items[0]));
        assert_eq!(next_zone(&items, Some(Zone::RemovePack(1)), false), Some(items[0]));
        assert_eq!(next_zone(&[], None, true), None);
    }

    #[test]
    fn empty_history_keeps_clear_available_and_requires_confirmation() {
        let (tx, rx) = mpsc::channel();
        let mut m = Model::new(tx, 96, Families::new().expect("GDI+"));
        m.page = Page::History;
        // Restart with saving off, or fail to read a saved file with saving on.
        // Both leave the view empty even though a file may still exist.
        for history_enabled in [false, true] {
            let view = View { history_enabled, ..View::default() };
            assert!(view.history.is_empty());
            assert!(zones(&m, &view).iter().any(|(zone, _)| *zone == Zone::HistoryClear));
            act(&mut m, Zone::HistoryClear);
            assert!(m.confirm_clear);
            navigate(&mut m, 0x1B, false, false, false);
            assert!(!m.confirm_clear);
            act(&mut m, Zone::HistoryClear);
            assert!(rx.try_recv().is_err());
            act(&mut m, Zone::HistoryClear);
            assert!(matches!(rx.try_recv(), Ok(Event::Cmd(Cmd::ClearHistory))));
            assert!(!m.confirm_clear);
        }
    }

    #[test]
    fn header_tabs_leave_room_for_status_at_fractional_scales() {
        for dpi in [72, 96, 120, 144, 168, 192, 240] {
            let mut end = px(SHADOW + 136, dpi);
            for page in Page::ALL {
                let rc = nav_tab_rect(dpi, page);
                assert!(rc.left > end && rc.right > rc.left);
                end = rc.right;
            }
            assert!(end < px(SHADOW + 734, dpi));
        }
    }

    fn rule(from: &str) -> VocabRule {
        VocabRule { from: from.into(), to: from.to_uppercase(), enabled: true }
    }

    #[test]
    fn turning_history_off_then_raw_text_keeps_history_off() {
        let mut view = View { history_enabled: true, store_raw_text: true, ..View::default() };
        assert!(matches!(view_command(&mut view, Zone::HistoryPersist),
            Some(Cmd::SetHistoryPolicy { enabled: false, store_raw: true, .. })));
        assert!(matches!(view_command(&mut view, Zone::HistoryRaw),
            Some(Cmd::SetHistoryPolicy { enabled: false, store_raw: false, .. })));
    }

    #[test]
    fn ai_polish_segmented_mode_preserves_credentials_and_builds_with_timeout() {
        let mut view = View {
            ai_polish: AiPolishConfig {
                provider: AiProvider::OpenAiCompat,
                endpoint: String::from("https://api.openai.com/v1"),
                model: String::from("gpt-4o-mini"),
                api_key_env: String::from("OPENAI_API_KEY"),
                ..AiPolishConfig::default()
            },
            ..View::default()
        };
        let before_to = view.ai_polish.effective_timeout_secs();
        assert_eq!(view.ai_polish.mode_index(), 0);
        // Clicking the already-selected Off segment is a no-op.
        assert!(view_command(&mut view, Zone::AiPolishMode(0)).is_none());

        // Mode 1: Normal (conservative Clean-only AI polish)
        let Some(Cmd::SaveAiPolish { config, api_key_update: None, clear_api_key: false }) =
            view_command(&mut view, Zone::AiPolishMode(1))
        else {
            panic!("expected Normal save preserving credentials");
        };
        assert!(config.enabled && config.normal_only && !config.enhance_clean);
        assert_eq!(config.mode_index(), 1);
        assert_eq!(config.provider, AiProvider::OpenAiCompat);
        assert_eq!(config.endpoint, "https://api.openai.com/v1");
        assert_eq!(config.model, "gpt-4o-mini");
        assert_eq!(config.api_key_env, "OPENAI_API_KEY");
        assert_eq!(view.ai_polish.mode_index(), 1);

        // Adjusting timeout while in Normal preserves `normal_only` and credentials.
        let Some(Cmd::SaveAiPolish { config, api_key_update: None, clear_api_key: false }) =
            view_command(&mut view, Zone::AiTimeoutUp)
        else {
            panic!("expected timeout save preserving Normal mode");
        };
        assert!(config.enabled && config.normal_only && !config.enhance_clean);
        assert_eq!(config.mode_index(), 1);
        assert!(config.timeout_secs > before_to);

        // Mode 2: Formal only
        let Some(Cmd::SaveAiPolish { config, api_key_update: None, clear_api_key: false }) =
            view_command(&mut view, Zone::AiPolishMode(2))
        else {
            panic!("expected Formal only save preserving credentials");
        };
        assert!(config.enabled && !config.normal_only && !config.enhance_clean);
        assert_eq!(config.mode_index(), 2);
        assert_eq!(view.ai_polish.mode_index(), 2);

        // Mode 3: Clean + Formal
        let Some(Cmd::SaveAiPolish { config, api_key_update: None, clear_api_key: false }) =
            view_command(&mut view, Zone::AiPolishMode(3))
        else {
            panic!("expected Clean + Formal save preserving credentials");
        };
        assert!(config.enabled && !config.normal_only && config.enhance_clean);
        assert_eq!(config.mode_index(), 3);
        assert_eq!(view.ai_polish.mode_index(), 3);

        // Out-of-range index clamps to mode 3 (no-op when already on mode 3).
        assert!(view_command(&mut view, Zone::AiPolishMode(9)).is_none());

        // Mode 0: Off
        let Some(Cmd::SaveAiPolish { config, api_key_update: None, clear_api_key: false }) =
            view_command(&mut view, Zone::AiPolishMode(0))
        else {
            panic!("expected Off save preserving credentials");
        };
        assert!(!config.enabled);
        assert_eq!(config.mode_index(), 0);
        assert_eq!(view.ai_polish.mode_index(), 0);
    }

    #[test]
    fn ai_polish_status_handles_four_modes_and_zero_matching_apps() {
        let mut ai = AiPolishConfig::default();
        let all_clean = StyleMap::default();
        let all_formal = StyleMap {
            email: WritingStyle::Formal,
            messaging: WritingStyle::Formal,
            notes: WritingStyle::Formal,
            code: WritingStyle::Formal,
            terminal: WritingStyle::Formal,
            other: WritingStyle::Formal,
        };
        let all_spoken = StyleMap {
            email: WritingStyle::AsSpoken,
            messaging: WritingStyle::AsSpoken,
            notes: WritingStyle::AsSpoken,
            code: WritingStyle::AsSpoken,
            terminal: WritingStyle::AsSpoken,
            other: WritingStyle::AsSpoken,
        };
        let mixed = StyleMap { email: WritingStyle::Formal, ..StyleMap::default() };

        // Mode 0: Off
        let (msg, warn) = ai_polish_status(&ai, &all_clean);
        assert!(!warn && msg.contains("100% offline"));

        // Mode 1: Normal with Clean apps vs zero Clean apps
        ai.set_mode_index(1);
        let (msg, warn) = ai_polish_status(&ai, &all_clean);
        assert!(!warn && msg.contains("conservative") && msg.contains("Formal & As spoken stay offline"));
        let (msg, warn) = ai_polish_status(&ai, &all_formal);
        assert!(warn && msg.contains("Clean"));

        // Mode 2: Formal only with all Clean (zero Formal apps) vs mixed with Formal
        ai.set_mode_index(2);
        let (msg, warn) = ai_polish_status(&ai, &all_clean);
        assert!(warn && msg.contains("Formal"));
        let (msg, warn) = ai_polish_status(&ai, &mixed);
        assert!(!warn && msg.contains("Formal apps only"));

        // Mode 3: Clean + Formal with all As spoken vs Clean apps
        ai.set_mode_index(3);
        let (msg, warn) = ai_polish_status(&ai, &all_spoken);
        assert!(warn && msg.contains("As spoken"));
        let (msg, warn) = ai_polish_status(&ai, &all_clean);
        assert!(!warn && msg.contains("may smooth phrasing"));

        // Unconfigured provider warns when enabled
        ai.model.clear();
        let (msg, warn) = ai_polish_status(&ai, &all_clean);
        assert!(warn && msg.contains("No AI provider configured"));
    }

    #[test]
    fn home_writing_summary_shows_per_app_all_modes_and_accurate_latin_label() {
        let mut ai = AiPolishConfig::default();
        let all_clean = StyleMap::default();
        let mixed = StyleMap { email: WritingStyle::Formal, ..StyleMap::default() };

        assert_eq!(home_writing_summary(&all_clean, &ai, true), "Clean · Offline · Latin EN");
        let disabled_latin = home_writing_summary(&mixed, &ai, false);
        assert_eq!(disabled_latin, "Per app · Offline · No Latin");
        assert!(!disabled_latin.contains("Persian"));

        ai.set_mode_index(1);
        assert_eq!(home_writing_summary(&all_clean, &ai, true), "Clean · AI Normal · Latin EN");
        ai.set_mode_index(2);
        assert_eq!(home_writing_summary(&mixed, &ai, true), "Per app · AI Formal · Latin EN");
        ai.set_mode_index(3);
        assert_eq!(home_writing_summary(&all_clean, &ai, false), "Clean · AI Clean+Formal · No Latin");
    }

    #[test]
    fn formatting_comparison_includes_realistic_normal_example() {
        let rows = formatting_comparison_rows(1, true);
        assert_eq!(rows.len(), 4);
        assert!(rows[0].1.contains("کود") && rows[0].1.contains("آره آره"));
        assert!(rows[1].1.contains("کود") && rows[1].1.contains("GitHub") && !rows[1].2);
        // Normal fixes ASR (`کود` -> `کد`) & punctuation while preserving casual tone & repetition.
        assert!(rows[2].0.contains("Normal"));
        assert!(rows[2].1.contains("آره آره،") && rows[2].1.contains("کد") && rows[2].1.contains("GitHub"));
        assert!(rows[2].2);
        assert!(rows[3].1.contains("بله،") && !rows[3].2);

        let no_latin = formatting_comparison_rows(2, false);
        assert!(!no_latin[1].1.contains("GitHub"));
        assert!(!no_latin[2].1.contains("GitHub"));
        assert!(!no_latin[3].1.contains("GitHub"));
        assert!(no_latin[1].2 && !no_latin[2].2 && no_latin[3].2);
    }

    #[test]
    fn five_top_tabs_in_exact_order_and_fresh_launch_opens_home() {
        let titles: Vec<&str> = Page::ALL.iter().map(|p| p.title()).collect();
        assert_eq!(titles, vec!["Home", "Writing", "Translate", "History", "Settings"]);

        let (tx, _rx) = mpsc::channel();
        let m = Model::new(tx, 96, Families::new().expect("GDI+"));
        assert_eq!(m.page, Page::Home);
        assert_eq!(m.writing_subtab, WRITING_STYLES);
        assert_eq!(m.hist_subtab, HIST_DICTATIONS);
        assert_eq!(m.settings_subtab, SETTINGS_GENERAL);
    }

    #[test]
    fn legacy_deep_links_route_to_five_tab_destinations() {
        let (tx, _rx) = mpsc::channel();
        let mut m = Model::new(tx, 96, Families::new().expect("GDI+"));

        // open_languages -> Settings / Speech languages
        open_route(&mut m, Page::Settings.index(), SETTINGS_LANGUAGES);
        assert_eq!(m.page, Page::Settings);
        assert_eq!(m.settings_subtab, SETTINGS_LANGUAGES);

        // open_profiles -> Translate (picker, not editor)
        m.translate_subview = TranslateSubview::Editor;
        open_route(&mut m, Page::Translate.index(), 0);
        assert_eq!(m.page, Page::Translate);
        assert_eq!(m.translate_subview, TranslateSubview::Picker);

        // open_history -> History / Dictations
        m.hist_subtab = HIST_STATS;
        open_route(&mut m, Page::History.index(), HIST_DICTATIONS);
        assert_eq!(m.page, Page::History);
        assert_eq!(m.hist_subtab, HIST_DICTATIONS);

        // open_settings -> Settings / General
        m.settings_subtab = SETTINGS_DIAG;
        open_route(&mut m, Page::Settings.index(), SETTINGS_GENERAL);
        assert_eq!(m.page, Page::Settings);
        assert_eq!(m.settings_subtab, SETTINGS_GENERAL);
    }

    #[test]
    fn home_actions_route_and_onboarding_finishes_without_ai_or_profiles() {
        let (tx, rx) = mpsc::channel();
        let mut m = Model::new(tx, 96, Families::new().expect("GDI+"));
        assert_eq!(m.page, Page::Home);

        // Onboarding can finish directly from Home via SetShortcutAndDevice.
        act(&mut m, Zone::FinishOnboarding);
        assert!(matches!(rx.try_recv(), Ok(Event::Cmd(Cmd::SetShortcutAndDevice { .. }))));

        // Home -> Translate (Change output)
        m.translate_subview = TranslateSubview::Editor;
        act(&mut m, Zone::OpenTranslateTab);
        assert_eq!(m.page, Page::Translate);
        assert_eq!(m.translate_subview, TranslateSubview::Picker);

        // Home -> History 7-day stats (secondary view) & day selection
        act(&mut m, Zone::OpenHistoryStats);
        assert_eq!(m.page, Page::History);
        assert_eq!(m.hist_subtab, HIST_STATS);
        act(&mut m, Zone::ActivityDay(3));
        assert_eq!(m.selected_stats_day, Some(3));

        // History stats -> Settings AI diagnostics
        act(&mut m, Zone::OpenSettingsDiag);
        assert_eq!(m.page, Page::Settings);
        assert_eq!(m.settings_subtab, SETTINGS_DIAG);

        // Home -> Writing -> Settings AI connection
        act(&mut m, Zone::OpenWritingTab);
        assert_eq!(m.page, Page::Writing);
        assert_eq!(m.writing_subtab, WRITING_STYLES);
        act(&mut m, Zone::OpenSettingsAi);
        assert_eq!(m.page, Page::Settings);
        assert_eq!(m.settings_subtab, SETTINGS_AI);

        // Home -> Settings Speech languages
        act(&mut m, Zone::OpenSettingsLanguages);
        assert_eq!(m.page, Page::Settings);
        assert_eq!(m.settings_subtab, SETTINGS_LANGUAGES);
    }

    fn assert_zones_valid(zs: &[(Zone, RECT)], dpi: i32, context: &str) {
        let bounds = card(dpi);
        for (i, (za, ra)) in zs.iter().enumerate() {
            assert!(
                ra.left >= bounds.left && ra.right <= bounds.right,
                "{context}: {za:?} x out of bounds ({}..{} vs {}..{})",
                ra.left, ra.right, bounds.left, bounds.right
            );
            assert!(
                ra.top >= bounds.top && ra.bottom <= bounds.bottom,
                "{context}: {za:?} y out of bounds ({}..{} vs {}..{})",
                ra.top, ra.bottom, bounds.top, bounds.bottom
            );
            assert!(ra.right > ra.left && ra.bottom > ra.top, "{context}: {za:?} empty");
            for (zb, rb) in &zs[i + 1..] {
                assert_ne!(za, zb, "{context}: duplicate zone {za:?}");
                let overlaps = ra.left < rb.right && ra.right > rb.left && ra.top < rb.bottom && ra.bottom > rb.top;
                assert!(!overlaps, "{context}: overlapping zones {za:?} and {zb:?}");
            }
        }
    }

    #[test]
    fn all_five_tabs_and_subtabs_stay_in_bounds_without_overlap_or_duplicates() {
        let sample_entry = |id: u64| -> Arc<HistoryEntry> {
            Arc::new(
                serde_json::from_str(&format!(
                    r#"{{"id":{id},"ts":1700000000,"app_name":"Notepad","lang":"fa","final_text":"سلام دنیا","words":2,"spoke_s":1.2,"wrote_ms":10.0,"ok":true}}"#
                ))
                .expect("sample history entry"),
            )
        };
        let mut rich_view = View {
            onboarding_done: false,
            history: Arc::new(vec![sample_entry(1), sample_entry(2), sample_entry(3), sample_entry(4)]),
            custom_vocab: vec![rule("گیت هاب"), rule("تایپ اسکریپت")],
            snippets: vec![SnippetRule {
                trigger: "ایمیل من".into(),
                expansion: "me@example.com".into(),
                enabled: true,
            }],
            model_updates_ready: 1,
            ai_activity: vec![AiActivityEntry {
                id: 1,
                ts: 1700000000,
                kind: ai_polish::AiRequestKind::Polish,
                label: "Formal".into(),
                model: "gpt-4o-mini".into(),
                duration_ms: 420,
                timeout_secs: 8,
                status: AiRequestStatus::Ok,
                detail: String::new(),
            }],
            ai_activity_stats: AiActivityStats {
                recommended_timeout_secs: Some(30),
                ..AiActivityStats::default()
            },
            ..View::default()
        };

        for dpi in [96, 144] {
            let (tx, _rx) = mpsc::channel();
            let mut m = Model::new(tx, dpi, Families::new().expect("GDI+"));

            // Home (onboarding incomplete & complete): no duplicate quick switches.
            for onboarding_done in [false, true] {
                rich_view.onboarding_done = onboarding_done;
                m.page = Page::Home;
                let zs = zones(&m, &rich_view);
                assert_zones_valid(&zs, dpi, "Home");
                assert!(zs.iter().any(|(z, _)| *z == Zone::OpenTranslateTab));
                assert!(zs.iter().any(|(z, _)| *z == Zone::CopyLast(4)));
                assert!(zs.iter().any(|(z, _)| *z == Zone::CopyRecent(3)));
                assert!(zs.iter().any(|(z, _)| *z == Zone::OpenHistoryStats));
                assert_eq!(zs.iter().any(|(z, _)| *z == Zone::FinishOnboarding), !onboarding_done);
                assert!(!zs.iter().any(|(z, _)| matches!(
                    z,
                    Zone::HandsFree | Zone::Live | Zone::SoundCues | Zone::Latinize | Zone::AiPolishMode(_)
                )));
            }

            // Writing (Styles, Vocabulary, Snippets)
            m.page = Page::Writing;
            for sub in [WRITING_STYLES, WRITING_VOCAB, WRITING_SNIPPETS] {
                m.writing_subtab = sub;
                let zs = zones(&m, &rich_view);
                assert_zones_valid(&zs, dpi, "Writing");
                if sub == WRITING_STYLES {
                    for mode_idx in 0..4 {
                        let (_, rc) = zs
                            .iter()
                            .find(|(z, _)| *z == Zone::AiPolishMode(mode_idx))
                            .unwrap_or_else(|| panic!("missing AiPolishMode({mode_idx})"));
                        assert!(
                            rc.right - rc.left >= px(150, dpi),
                            "AiPolishMode({mode_idx}) too narrow to show untruncated label at {dpi} DPI"
                        );
                    }
                    assert!(zs.iter().any(|(z, _)| *z == Zone::OpenSettingsAi));
                    assert!(zs.iter().any(|(z, _)| *z == Zone::Latinize));
                } else {
                    assert!(!zs.iter().any(|(z, _)| *z == Zone::Latinize));
                }
            }

            // History (Dictations & 7-day stats)
            m.page = Page::History;
            for sub in [HIST_DICTATIONS, HIST_STATS] {
                m.hist_subtab = sub;
                let zs = zones(&m, &rich_view);
                assert_zones_valid(&zs, dpi, "History");
                assert_eq!(zs.iter().any(|(z, _)| matches!(z, Zone::ActivityDay(_))), sub == HIST_STATS);
            }

            // Settings (General, Speech languages, AI connection, AI diagnostics)
            m.page = Page::Settings;
            for sub in [SETTINGS_GENERAL, SETTINGS_LANGUAGES, SETTINGS_AI, SETTINGS_DIAG] {
                m.settings_subtab = sub;
                let zs = zones(&m, &rich_view);
                assert_zones_valid(&zs, dpi, "Settings");
                if sub == SETTINGS_AI {
                    assert!(zs.iter().any(|(z, _)| *z == Zone::AiProvider(0)));
                    assert!(zs.iter().any(|(z, _)| *z == Zone::AiProvider(1)));
                    assert!(zs.iter().any(|(z, _)| *z == Zone::Edit(EditField::AiEndpoint)));
                    assert!(zs.iter().any(|(z, _)| *z == Zone::Edit(EditField::AiModel)));
                    assert!(zs.iter().any(|(z, _)| *z == Zone::Edit(EditField::AiApiKey)));
                    assert!(zs.iter().any(|(z, _)| *z == Zone::Edit(EditField::AiKeyEnv)));
                    assert!(zs.iter().any(|(z, _)| *z == Zone::AiClearKey));
                    assert!(zs.iter().any(|(z, _)| *z == Zone::AiSave));
                    assert!(zs.iter().any(|(z, _)| *z == Zone::AiTest));
                    assert!(!zs.iter().any(|(z, _)| matches!(z, Zone::Latinize | Zone::AiPolishMode(_))));
                }
            }
        }
    }

    #[test]
    fn a_removed_rule_leaves_the_list_at_once() {
        let mut view = View { custom_vocab: vec![rule("a"), rule("b")], ..View::default() };
        assert!(matches!(view_command(&mut view, Zone::RemoveVocab(1)), Some(Cmd::RemoveVocab(1))));
        assert_eq!(view.custom_vocab.len(), 1);
        assert_eq!(view.custom_vocab[0].from, "a");
        // The row that was clicked is gone, so the same click again removes nothing.
        assert!(view_command(&mut view, Zone::RemoveVocab(1)).is_none());
        assert!(view_command(&mut view, Zone::RemoveSnippet(0)).is_none());
    }

    #[test]
    fn the_saved_microphone_survives_an_empty_device_list() {
        let mut view = View { device: Some("USB".into()), ..View::default() };
        assert!(view_command(&mut view, Zone::SetMicCycle).is_none());
        assert_eq!(view.device.as_deref(), Some("USB"));
        view.devices = vec!["Line in".into(), "USB".into()];
        assert!(matches!(view_command(&mut view, Zone::SetMicCycle), Some(Cmd::SetMicrophone(None))));
        assert!(matches!(view_command(&mut view, Zone::SetMicCycle),
            Some(Cmd::SetMicrophone(Some(name))) if name == "Line in"));
    }

    #[test]
    fn the_last_of_seven_vocabulary_rules_scrolls_fully_into_view() {
        let scroll = list_max_scroll(7, 40, VOCAB_LIST_Y);
        assert_eq!(VOCAB_LIST_Y - scroll + 7 * 40, CONTENT_H);
        assert_eq!(list_max_scroll(6, 40, VOCAB_LIST_Y), 0);
    }

    #[test]
    fn only_a_pack_or_model_download_blocks_another() {
        let mut view = View::default();
        assert!(!pack_download_busy(&view));
        view.download = Some((langs::DETECTOR.into(), 1, 2));
        assert!(!pack_download_busy(&view));
        view.download = Some(("fa.tzf".into(), 1, 2));
        assert!(pack_download_busy(&view));
    }

    #[test]
    fn typed_emoji_and_pasted_lines_reach_the_field() {
        let mut pending = None;
        let mut typed = String::new();
        for unit in "a😀س".encode_utf16() {
            typed.extend(pair_utf16(&mut pending, unit));
        }
        assert_eq!(typed, "a😀س");
        assert_eq!(pair_utf16(&mut pending, 0xDE00), None);

        let mut line = String::from("x");
        assert!(append_text(&mut line, "one\r\ntwo\r\n", false, 64));
        assert_eq!(line, "xone two");
        let mut lines = String::new();
        assert!(append_text(&mut lines, "one\r\ntwo", true, 5));
        assert_eq!(lines, "one\nt");
        assert!(!append_text(&mut lines, "more", true, 5));
    }

    #[test]
    fn a_long_field_shows_its_tail() {
        let fits = |text: &str| text.chars().count() <= 4;
        assert_eq!(tail_that_fits("abc|", fits), "abc|");
        assert_eq!(tail_that_fits("سلام دنیا|", fits), "نیا|");
        assert_eq!(tail_that_fits("abc", |_| false), "");
    }

    #[test]
    fn the_scale_is_capped_to_the_work_area() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1032 };
        assert_eq!(fit_dpi(96, &work), 96);
        assert_eq!(fit_dpi(144, &work), 144);
        let dpi = fit_dpi(192, &work);
        assert!(px(CARD_H, dpi) <= 1032 && px(CARD_W, dpi) <= 1920);
        // The card stays on screen; only its shadow may reach past the edge.
        let (_, y) = start_position(&work, px(W, dpi), px(H, dpi));
        assert!(y + px(SHADOW, dpi) >= 0);
        assert!(y + px(SHADOW, dpi) + px(CARD_H, dpi) <= 1032 + 1);
    }

    #[test]
    fn endpoint_host_strips_credentials_paths_and_queries() {
        assert_eq!(endpoint_host("https://api.openai.com/v1"), Some("api.openai.com"));
        assert_eq!(
            endpoint_host("https://user:secret@api.example.org:8443/v1?key=abc#frag"),
            Some("api.example.org:8443")
        );
        assert_eq!(endpoint_host("http://127.0.0.1:11434/api"), Some("127.0.0.1:11434"));
        assert_eq!(endpoint_host("   "), None);
    }

    #[test]
    fn translation_list_scrolls_cleanly_past_six_outputs() {
        assert_eq!(prof_list_max_scroll(6), 0);
        assert_eq!(prof_list_max_scroll(7), PROF_ROW_H);
        assert_eq!(prof_list_max_scroll(10), PROF_ROW_H * 4);
    }

    #[test]
    fn translation_picker_and_editor_zones_stay_in_bounds_without_overlap() {
        let (tx, _rx) = mpsc::channel();
        let mut m = Model::new(tx, 96, Families::new().expect("GDI+"));
        m.page = Page::Translate;
        let view = View::default();

        // Picker mode: form fields must not appear; OpenOffline and Edit rows must appear.
        let picker_zones = zones(&m, &view);
        assert_zones_valid(&picker_zones, 96, "Translate picker");
        assert!(picker_zones.iter().any(|(z, _)| *z == Zone::OpenOffline));
        assert!(picker_zones.iter().any(|(z, _)| *z == Zone::ProfEnable));
        assert!(picker_zones.iter().any(|(z, _)| *z == Zone::ProfEnableNow));
        assert!(picker_zones.iter().any(|(z, _)| *z == Zone::ProfCycleTimeout));
        assert!(picker_zones.iter().any(|(z, _)| *z == Zone::ProfEditRow(0)));
        assert!(!picker_zones.iter().any(|(z, _)| matches!(z, Zone::Edit(EditField::ProfName) | Zone::ProfTest)));

        // Editor mode (AI)
        m.translate_subview = TranslateSubview::Editor;
        m.prof_dirty = true;
        let ai_editor_zones = zones(&m, &view);
        assert_zones_valid(&ai_editor_zones, 96, "Translate AI editor");
        assert!(ai_editor_zones.iter().any(|(z, _)| *z == Zone::Edit(EditField::ProfInstruction)));
        assert!(ai_editor_zones.iter().any(|(z, _)| *z == Zone::ProfSave));
        assert!(ai_editor_zones.iter().any(|(z, _)| *z == Zone::ProfCancel));
        assert!(ai_editor_zones.iter().any(|(z, _)| *z == Zone::ProfBack));

        // Editor mode (Offline): instruction field must disappear
        ensure_prof_draft(&mut m).profiles[0].offline = true;
        let off_editor_zones = zones(&m, &view);
        assert_zones_valid(&off_editor_zones, 96, "Translate offline editor");
        assert!(!off_editor_zones.iter().any(|(z, _)| *z == Zone::Edit(EditField::ProfInstruction)));
        ensure_prof_draft(&mut m).profiles[0].enabled = false;
        assert!(!zones(&m, &view).iter().any(|(z, _)| *z == Zone::ProfInCycle));
    }

    #[test]
    fn translation_editor_preserves_drafts_on_back_and_does_not_switch_on_save() {
        let (tx, rx) = mpsc::channel();
        let mut m = Model::new(tx, 96, Families::new().expect("GDI+"));
        m.page = Page::Translate;

        assert!(!zones(&m, &View::default()).iter().any(|(z, _)| matches!(z, Zone::ProfUseRow(_))));
        act(&mut m, Zone::ProfAdd);
        act(&mut m, Zone::ProfCancel);
        assert!(m.translate_subview == TranslateSubview::Picker && !m.prof_dirty);
        assert_eq!(ensure_prof_draft(&mut m).profiles.len(), TranslationConfig::default().profiles.len());
        assert!(rx.try_recv().is_err());

        // Open profile 1, edit its name, back out without losing the draft.
        act(&mut m, Zone::ProfEditRow(1));
        assert_eq!(m.translate_subview, TranslateSubview::Editor);
        assert_eq!(m.prof_index, 1);
        assert!(type_into_field(&mut m, EditField::ProfName, " Plus"));
        assert!(m.prof_dirty);

        act(&mut m, Zone::ProfBack);
        assert_eq!(m.translate_subview, TranslateSubview::Picker);
        assert!(m.prof_dirty);
        assert!(m.prof_draft.as_ref().unwrap().profiles[1].name.ends_with(" Plus"));

        // Resume editor keeps the draft intact; Save submits SaveTranslations only (no SelectProfile).
        act(&mut m, Zone::ProfResumeDraft);
        assert_eq!(m.translate_subview, TranslateSubview::Editor);
        act(&mut m, Zone::ProfSave);
        assert!(matches!(rx.try_recv(), Ok(Event::Cmd(Cmd::SaveTranslations(_, _)))));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn quick_enable_never_commits_dirty_drafts_and_stays_off_until_save_succeeds() {
        let (tx, rx) = mpsc::channel();
        let mut m = Model::new(tx, 96, Families::new().expect("GDI+"));
        m.page = Page::Translate;
        let view = View::default();

        // Dirty draft hides quick-enable and blocks direct activation.
        act(&mut m, Zone::ProfEditRow(0));
        assert!(type_into_field(&mut m, EditField::ProfName, " Draft"));
        act(&mut m, Zone::ProfBack);
        assert!(m.prof_dirty);
        assert!(!zones(&m, &view).iter().any(|(z, _)| *z == Zone::ProfEnableNow));
        act(&mut m, Zone::ProfEnableNow);
        assert!(rx.try_recv().is_err());
        assert!(m.prof_saving.is_none());
        assert!(!m.prof_draft.as_ref().unwrap().enabled);

        // Discard restores clean state; quick-enable reappears.
        act(&mut m, Zone::ProfDiscard);
        assert!(!m.prof_dirty);
        assert!(zones(&m, &view).iter().any(|(z, _)| *z == Zone::ProfEnableNow));

        // Even if a stale draft had edits without `prof_dirty`, quick-enable clones from saved config
        // and does not flip any form field or mark dirty before save completes.
        let mut saved = TranslationConfig::default();
        saved.enabled = false;
        let mut stale = saved.clone();
        stale.profiles[0].name = String::from("Unsaved Name");
        m.prof_draft = Some(stale);

        submit_quick_enable_from(&mut m, &saved, false, "Ctrl+Alt+D");
        assert!(m.prof_saving.is_some());
        assert!(!m.prof_dirty);
        assert!(!m.prof_draft.as_ref().unwrap().enabled);
        assert!(!zones(&m, &view).iter().any(|(z, _)| *z == Zone::ProfEnableNow));

        let Ok(Event::Cmd(Cmd::SaveTranslations(id, submitted))) = rx.try_recv() else {
            panic!("expected SaveTranslations command from quick-enable");
        };
        assert!(submitted.enabled);
        assert_eq!(submitted.profiles[0].name, saved.profiles[0].name);

        // Second quick-enable while saving is a no-op.
        submit_quick_enable_from(&mut m, &saved, false, "Ctrl+Alt+D");
        assert!(rx.try_recv().is_err());

        // Async save failure leaves the form off and clean with the error visible.
        apply_prof_async(&mut m, ProfAsync::Saved { id, result: Err(String::from("Disk full")) });
        assert!(m.prof_saving.is_none());
        assert!(!m.prof_dirty);
        assert!(!m.prof_draft.as_ref().unwrap().enabled);
        assert_eq!(m.prof_status, "Disk full");
        assert_eq!(m.prof_status_ok, Some(false));
        assert!(zones(&m, &view).iter().any(|(z, _)| *z == Zone::ProfEnableNow));

        // Synchronous validation failure (shortcut clash) also leaves the form off.
        let mut bad_saved = saved.clone();
        bad_saved.cycle_shortcut = String::from("ctrl+alt+d");
        submit_quick_enable_from(&mut m, &bad_saved, false, "Ctrl+Alt+D");
        assert!(rx.try_recv().is_err());
        assert!(m.prof_saving.is_none());
        assert!(!m.prof_dirty);
        assert!(!m.prof_draft.as_ref().unwrap().enabled);
        assert_eq!(m.prof_status_ok, Some(false));

        // Async save success flips draft enabled on and marks saved.
        submit_quick_enable_from(&mut m, &saved, false, "Ctrl+Alt+D");
        let Ok(Event::Cmd(Cmd::SaveTranslations(id2, _))) = rx.try_recv() else {
            panic!("expected second SaveTranslations command");
        };
        assert!(!m.prof_draft.as_ref().unwrap().enabled);
        apply_prof_async(&mut m, ProfAsync::Saved { id: id2, result: Ok(()) });
        assert!(m.prof_saving.is_none());
        assert!(!m.prof_dirty);
        assert!(m.prof_draft.as_ref().unwrap().enabled);
        assert_eq!(m.prof_status_ok, Some(true));
    }

    #[test]
    fn picker_status_shows_informative_messages_when_prof_status_ok_is_none() {
        let (tx, _rx) = mpsc::channel();
        let mut m = Model::new(tx, 96, Families::new().expect("GDI+"));
        let view = View::default();

        // Empty status falls back to switch hint.
        let (txt, tone) = prof_picker_status(&m, &view);
        assert_eq!(txt.as_ref(), view.translation.switch_hint(&view.chord));
        assert_eq!(tone, PickerStatusTone::Normal);

        // Clean shortcut capture listening & cancelled (prof_status_ok == None).
        m.capture_target = Some(CaptureTarget::ProfCycle);
        m.prof_status = String::from("Listening… press any key, mouse button, or chord (Esc cancels).");
        m.prof_status_ok = None;
        let (txt, tone) = prof_picker_status(&m, &view);
        assert!(txt.contains("Listening…"));
        assert_eq!(tone, PickerStatusTone::Accent);

        m.capture_target = None;
        m.prof_status = String::from("Shortcut unchanged.");
        m.prof_status_ok = None;
        let (txt, tone) = prof_picker_status(&m, &view);
        assert_eq!(txt.as_ref(), "Shortcut unchanged.");
        assert_eq!(tone, PickerStatusTone::Normal);

        // Dirty picker shows captured chord and "saved while editing" status even with None.
        m.prof_dirty = true;
        m.prof_status = String::from("Captured Ctrl+Alt+B — click Save changes to apply.");
        m.prof_status_ok = None;
        let (txt, tone) = prof_picker_status(&m, &view);
        assert_eq!(txt.as_ref(), "Captured Ctrl+Alt+B — click Save changes to apply.");
        assert_eq!(tone, PickerStatusTone::Warn);

        m.prof_status = String::from("Saved. Newer edits have not been saved.");
        m.prof_status_ok = None;
        let (txt, tone) = prof_picker_status(&m, &view);
        assert_eq!(txt.as_ref(), "Saved. Newer edits have not been saved.");
        assert_eq!(tone, PickerStatusTone::Warn);

        // Empty status while dirty falls back to "Unsaved changes".
        m.prof_status.clear();
        let (txt, tone) = prof_picker_status(&m, &view);
        assert_eq!(txt.as_ref(), "Unsaved changes");
        assert_eq!(tone, PickerStatusTone::Warn);

        // Saving while editing shows "Saving…" unless actively capturing a shortcut.
        m.prof_saving = Some(PendingProfSave {
            id: 1,
            snapshot: TranslationConfig::default(),
            quick_enable: false,
        });
        m.prof_status = String::from("Unsaved changes — click Save changes to apply.");
        let (txt, tone) = prof_picker_status(&m, &view);
        assert_eq!(txt.as_ref(), "Saving…");
        assert_eq!(tone, PickerStatusTone::Accent);
    }

    #[test]
    fn shared_ai_summary_does_not_duplicate_local_model() {
        let local = AiPolishConfig {
            provider: AiProvider::Ollama,
            endpoint: String::from("http://127.0.0.1:11434/v1/chat/completions"),
            model: String::from("qwen2.5:3b"),
            ..AiPolishConfig::default()
        };
        let local_summary = shared_ai_summary(&local);
        assert_eq!(local_summary, "Shared AI · qwen2.5:3b (Local server · 127.0.0.1:11434)");
        assert_eq!(local_summary.matches("qwen2.5:3b").count(), 1);

        let remote = AiPolishConfig {
            provider: AiProvider::OpenAiCompat,
            endpoint: String::from("https://api.openai.com/v1"),
            model: String::from("gpt-4o-mini"),
            ..AiPolishConfig::default()
        };
        assert_eq!(shared_ai_summary(&remote), "Shared AI · gpt-4o-mini (API · api.openai.com)");

        let unconfigured = AiPolishConfig { model: String::new(), ..local.clone() };
        assert!(shared_ai_summary(&unconfigured).contains("not configured"));
        let missing_ep = AiPolishConfig { endpoint: String::new(), ..local };
        assert!(shared_ai_summary(&missing_ep).contains("not configured"));
    }

    #[test]
    fn status_tone_and_home_permissions_never_treat_errors_as_green_ready() {
        assert_eq!(status_tone("Ready"), StatusTone::Ready);
        for active in ["Listening…", "Polishing…", "Translating…", "Starting…"] {
            assert_eq!(status_tone(active), StatusTone::Active, "{active}");
        }
        for err in [
            "Not saved",
            "Translation stopped",
            "History storage error",
            "Could not record",
            "Could not retry",
            "Microphone disconnected",
            "Permissions needed",
            "",
        ] {
            assert_eq!(status_tone(err), StatusTone::Warning, "{err}");
            assert_ne!(home_permissions_status(err).1, StatusTone::Ready, "{err}");
        }
        assert_eq!(home_permissions_status("Ready").1, StatusTone::Ready);
        assert_eq!(home_permissions_status("Starting…").1, StatusTone::Active);
        assert!(home_permissions_status("Could not record").0.contains("mic & input"));
        assert!(home_permissions_status("Not saved").0.contains("status above"));
    }

    #[test]
    fn last_result_footer_and_paused_stats_reflect_entry_persisted_flag() {
        let dir = std::env::temp_dir().join(format!("walkie-home-hist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("history.json");

        let mut store = history::HistoryStore::load_from(path.clone(), false, false, 0);
        let session_entry = store.record(
            "Notepad".into(), AppCategory::Notes, "en".into(), WritingStyle::Clean,
            "first", "first".into(), 1, 1.0, 10.0, true, String::new(),
        );
        store.set_policy(true, false, 0);
        let saved_entry = store.record(
            "Notepad".into(), AppCategory::Notes, "en".into(), WritingStyle::Clean,
            "second", "second".into(), 2, 1.0, 10.0, true, String::new(),
        );
        let noted_entry = store.record(
            "Notepad".into(), AppCategory::Notes, "en".into(), WritingStyle::Clean,
            "third", "third".into(), 1, 1.0, 10.0, false, "Elevated window blocked typing".into(),
        );

        let session_footer = last_result_footer(&session_entry);
        assert!(session_footer.contains("Session memory only"));
        assert!(session_footer.contains("1 word"));

        let persisted_footer = last_result_footer(&saved_entry);
        assert!(persisted_footer.contains("In persistent history"));
        assert!(!persisted_footer.contains("Saved"));
        assert!(persisted_footer.contains("2 words"));

        assert_eq!(last_result_footer(&noted_entry), "Elevated window blocked typing");

        let paused_with_saved = View {
            history_enabled: false,
            history: Arc::new(vec![saved_entry.clone(), session_entry.clone()]),
            ..View::default()
        };
        let paused_msg = history_stats_storage_note(&paused_with_saved);
        assert!(!paused_msg.contains("this session only"));
        assert!(paused_msg.contains("saved entries"));

        let paused_empty = View {
            history_enabled: false,
            history: Arc::new(vec![session_entry]),
            ..View::default()
        };
        assert!(!history_stats_storage_note(&paused_empty).contains("this session only"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn home_copy_actions_identify_rows_by_id_disable_when_empty_and_mark_undelivered() {
        let mk = |id: u64, text: &str, ok: bool| -> Arc<HistoryEntry> {
            Arc::new(
                serde_json::from_str(&format!(
                    r#"{{"id":{id},"ts":1700000000,"app_name":"Notepad","lang":"en","final_text":"{text}","words":1,"spoke_s":1.0,"wrote_ms":5.0,"ok":{ok}}}"#
                ))
                .expect("entry"),
            )
        };
        let (tx, _rx) = mpsc::channel();
        let mut m = Model::new(tx, 96, Families::new().expect("GDI+"));
        m.page = Page::Home;

        // Empty history disables CopyLast and emits no CopyRecent zones.
        let empty = View::default();
        let empty_zones = zones(&m, &empty);
        assert_zones_valid(&empty_zones, 96, "Home empty");
        assert!(!empty_zones.iter().any(|(z, _)| matches!(z, Zone::CopyLast(_) | Zone::CopyRecent(_))));

        // Non-empty history binds each copy button to its entry ID and marks undelivered rows.
        let e1 = mk(10, "older", false);
        let e2 = mk(20, "middle", true);
        let e3 = mk(30, "latest", true);
        assert!(home_entry_meta(&e1).contains("Not typed"));
        assert!(!home_entry_meta(&e2).contains("Not typed"));

        let mut view = View { history: Arc::new(vec![e1.clone(), e2.clone(), e3.clone()]), ..View::default() };
        let zs = zones(&m, &view);
        assert_zones_valid(&zs, 96, "Home recent");
        assert!(zs.iter().any(|(z, _)| *z == Zone::CopyLast(30)));
        assert!(zs.iter().any(|(z, _)| *z == Zone::CopyRecent(20)));
        assert!(zs.iter().any(|(z, _)| *z == Zone::CopyRecent(10)));

        // Pushing a newer dictation shifts positions, yet ID lookup still targets row 20.
        view.history = Arc::new(vec![e1, e2, e3, mk(40, "brand new", true)]);
        assert_eq!(history_text_by_id(&view, 20).as_deref(), Some("middle"));
        assert_eq!(history_text_by_id(&view, 30).as_deref(), Some("latest"));
        assert_eq!(history_text_by_id(&view, 999), None);
    }

    #[test]
    fn history_detail_keeps_notes_with_raw_text_and_supports_long_detail_scroll() {
        let with_both: Arc<HistoryEntry> = Arc::new(
            serde_json::from_str(
                r#"{"id":1,"ts":1700000000,"app_name":"Notepad","lang":"fa","raw_text":"ببرش به گیت هاب","final_text":"ببرش به GitHub","words":3,"spoke_s":1.5,"wrote_ms":10.0,"ok":false,"note":"Elevated window blocked typing"}"#,
            )
            .expect("entry with note and raw"),
        );
        let layout = history_detail_layout(&with_both);
        assert_eq!(layout.note.map(|(_, _, s)| s), Some("Elevated window blocked typing"));
        assert_eq!(layout.raw.as_ref().map(|(_, _, _, s)| s.as_ref()), Some("ببرش به گیت هاب"));
        assert!(history_detail_meta(&with_both).contains("Not typed"));

        let long_text = "word ".repeat(600);
        let long_entry: Arc<HistoryEntry> = Arc::new(
            serde_json::from_str(&format!(
                r#"{{"id":2,"ts":1700000001,"app_name":"Notepad","lang":"en","final_text":"{long_text}","words":600,"spoke_s":120.0,"wrote_ms":10.0,"ok":true}}"#
            ))
            .expect("long entry"),
        );
        let max_s = history_detail_max_scroll(&long_entry);
        assert!(max_s > 0);

        let (tx, _rx) = mpsc::channel();
        let mut m = Model::new(tx, 96, Families::new().expect("GDI+"));
        m.page = Page::History;
        m.hist_subtab = HIST_DICTATIONS;
        let view = View { history: Arc::new(vec![with_both, long_entry]), ..View::default() };

        let zs = zones(&m, &view);
        assert_zones_valid(&zs, 96, "History long detail");
        assert!(zs.iter().any(|(z, _)| *z == Zone::HistoryDetailScrollUp));
        assert!(zs.iter().any(|(z, _)| *z == Zone::HistoryDetailScrollDown));
        assert!(zs.iter().any(|(z, _)| *z == Zone::HistoryCopySelected(2)));
        assert!(zs.iter().any(|(z, _)| *z == Zone::HistoryDeleteSelected(2)));

        m.scroll_history_detail = max_s + 500;
        clamp_scroll(&mut m, &view);
        assert_eq!(m.scroll_history_detail, max_s);

        // Selecting a different entry resets detail scroll back to top.
        act(&mut m, Zone::HistorySelect(1));
        assert_eq!(m.scroll_history_detail, 0);

        // Very large text is safely bounded in preview without affecting full copy text.
        let huge = "a".repeat(HIST_DETAIL_MAX_CHARS + 500);
        let shown = detail_display_text(&huge);
        assert!(shown.contains("Copy text"));
        assert!(shown.chars().count() < huge.chars().count());
    }

    #[test]
    fn translate_offline_subview_transitions_and_dispatches_inline_actions() {
        let (tx, rx) = mpsc::channel();
        let mut m = Model::new(tx, 96, Families::new().expect("GDI+"));
        let view = View::default();

        // Enter offline subview from Translate picker and return to picker via OfflineBack.
        m.page = Page::Translate;
        m.translate_subview = TranslateSubview::Picker;
        open_route(&mut m, Page::Translate.index(), TRANSLATE_OFFLINE);
        assert_eq!(m.page, Page::Translate);
        assert_eq!(m.translate_subview, TranslateSubview::Offline);
        assert!(!m.offline_return_to_editor);

        for dpi in [96, 144] {
            m.dpi = dpi;
            let zs = zones(&m, &view);
            assert_zones_valid(&zs, dpi, "Translate offline subview");
            assert!(zs.iter().any(|(z, _)| *z == Zone::OfflineBack));
            assert!(zs.iter().any(|(z, _)| *z == Zone::OfflineToggleEnable));
            assert!(zs.iter().any(|(z, _)| *z == Zone::Edit(EditField::OfflineShortcut)));
            assert!(zs.iter().any(|(z, _)| *z == Zone::OfflineRecordShortcut));
            assert!(zs.iter().any(|(z, _)| *z == Zone::OfflineSave));
            assert!(zs.iter().any(|(z, _)| *z == Zone::OfflineFromPrev));
            assert!(zs.iter().any(|(z, _)| *z == Zone::OfflineFromNext));
            assert!(zs.iter().any(|(z, _)| *z == Zone::OfflineToPrev));
            assert!(zs.iter().any(|(z, _)| *z == Zone::OfflineToNext));
            assert!(zs.iter().any(|(z, _)| *z == Zone::OfflineDownload));
            assert!(zs.iter().any(|(z, _)| *z == Zone::OfflineFavorite));
        }

        // Inline toggle, shortcut edit, save, download, favorite, default actions emit Event::Offline.
        m.offline_enabled = false;
        m.offline_shortcut = String::from("Ctrl+Alt+T");
        act(&mut m, Zone::OfflineToggleEnable);
        assert!(m.offline_enabled);
        act(&mut m, Zone::OfflineSave);
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Offline(crate::offline::Action::Save(true, ref key))) if key == "Ctrl+Alt+T"
        ));

        act(&mut m, Zone::OfflineDownload);
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Offline(crate::offline::Action::Download(_, _)))
        ));
        act(&mut m, Zone::OfflineFavorite);
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Offline(crate::offline::Action::Favorite(_)))
        ));
        act(&mut m, Zone::OfflineDefault);
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Offline(crate::offline::Action::Preferred(_)))
        ));

        // Back returns to Picker.
        act(&mut m, Zone::OfflineBack);
        assert_eq!(m.translate_subview, TranslateSubview::Picker);

        // Entering Offline from Profile Editor returns to Editor on Back.
        m.translate_subview = TranslateSubview::Editor;
        open_route(&mut m, Page::Translate.index(), TRANSLATE_OFFLINE);
        assert_eq!(m.translate_subview, TranslateSubview::Offline);
        assert!(m.offline_return_to_editor);
        act(&mut m, Zone::OfflineBack);
        assert_eq!(m.translate_subview, TranslateSubview::Editor);
        assert!(!m.offline_return_to_editor);
    }

    #[test]
    fn settings_ai_connection_edits_saves_and_tests_inline_without_popup() {
        let (tx, rx) = mpsc::channel();
        let mut m = Model::new(tx, 96, Families::new().expect("GDI+"));
        m.page = Page::Settings;
        m.settings_subtab = SETTINGS_AI;
        let view = View::default();

        let zs = zones(&m, &view);
        assert_zones_valid(&zs, 96, "Settings AI inline");
        assert!(zs.iter().any(|(z, _)| *z == Zone::AiPreset(0)));
        assert!(zs.iter().any(|(z, _)| *z == Zone::AiSave));
        assert!(zs.iter().any(|(z, _)| *z == Zone::AiTest));
        assert!(zs.iter().any(|(z, _)| *z == Zone::AiClearKey));

        // Selecting a preset fills provider, endpoint, and model inline.
        act(&mut m, Zone::AiPreset(0));
        assert_eq!(m.ai_draft_provider, ai_polish::AI_PRESETS[0].provider);
        assert_eq!(m.ai_draft_endpoint, ai_polish::AI_PRESETS[0].base_url);
        assert_eq!(m.ai_draft_model, ai_polish::AI_PRESETS[0].model);
        assert!(m.ai_dirty);

        // Typing an API key updates only the AI draft (never marks translation profiles dirty).
        assert!(type_into_field(&mut m, EditField::AiApiKey, "sk-test-key"));
        assert!(!m.prof_dirty);

        // Testing sends TestAiPolish with the draft config and draft key.
        act(&mut m, Zone::AiTest);
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Cmd(Cmd::TestAiPolish { ref config, ref draft_api_key }))
                if config.endpoint == ai_polish::AI_PRESETS[0].base_url
                && draft_api_key.as_deref() == Some("sk-test-key")
        ));

        // Saving sends SaveAiPolish directly without opening any dialog.
        act(&mut m, Zone::AiSave);
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Cmd(Cmd::SaveAiPolish { ref config, ref api_key_update, clear_api_key: false }))
                if config.model == ai_polish::AI_PRESETS[0].model
                && api_key_update.as_deref() == Some("sk-test-key")
        ));
    }

    #[test]
    fn writing_vocabulary_and_snippets_add_rules_inline_without_popup() {
        let (tx, rx) = mpsc::channel();
        let mut m = Model::new(tx, 96, Families::new().expect("GDI+"));
        let view = View::default();

        // Deep-link into Vocabulary add focuses VocabFrom inline.
        open_route(&mut m, Page::Writing.index(), WRITING_VOCAB_ADD);
        assert_eq!(m.page, Page::Writing);
        assert_eq!(m.writing_subtab, WRITING_VOCAB);
        assert_eq!(m.focus, Some(EditField::VocabFrom));
        let vocab_zones = zones(&m, &view);
        assert_zones_valid(&vocab_zones, 96, "Writing Vocabulary inline");
        assert!(vocab_zones.iter().any(|(z, _)| *z == Zone::Edit(EditField::VocabFrom)));
        assert!(vocab_zones.iter().any(|(z, _)| *z == Zone::Edit(EditField::VocabTo)));
        assert!(vocab_zones.iter().any(|(z, _)| *z == Zone::AddRule(SmartRule::Vocabulary)));

        // Empty submit shows inline hint and does not open any external dialog.
        act(&mut m, Zone::AddRule(SmartRule::Vocabulary));
        assert!(rx.try_recv().is_err());
        assert!(m.vocab_hint.is_some());

        // Filling both fields and clicking Add emits Cmd::AddVocab and clears inputs.
        assert!(type_into_field(&mut m, EditField::VocabFrom, "گیت هاب"));
        assert!(type_into_field(&mut m, EditField::VocabTo, "GitHub"));
        assert!(!m.prof_dirty);
        act(&mut m, Zone::AddRule(SmartRule::Vocabulary));
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Cmd(Cmd::AddVocab { ref from, ref to })) if from == "گیت هاب" && to == "GitHub"
        ));
        assert!(m.vocab_from.is_empty() && m.vocab_to.is_empty());

        // Deep-link into Snippets add focuses SnippetTrigger inline.
        open_route(&mut m, Page::Writing.index(), WRITING_SNIPPETS_ADD);
        assert_eq!(m.page, Page::Writing);
        assert_eq!(m.writing_subtab, WRITING_SNIPPETS);
        assert_eq!(m.focus, Some(EditField::SnippetTrigger));
        let snip_zones = zones(&m, &view);
        assert_zones_valid(&snip_zones, 96, "Writing Snippets inline");
        assert!(snip_zones.iter().any(|(z, _)| *z == Zone::Edit(EditField::SnippetTrigger)));
        assert!(snip_zones.iter().any(|(z, _)| *z == Zone::Edit(EditField::SnippetExpansion)));
        assert!(snip_zones.iter().any(|(z, _)| *z == Zone::AddRule(SmartRule::Snippet)));

        assert!(type_into_field(&mut m, EditField::SnippetTrigger, "ایمیل من"));
        assert!(type_into_field(&mut m, EditField::SnippetExpansion, "me@example.com"));
        act(&mut m, Zone::AddRule(SmartRule::Snippet));
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Cmd(Cmd::AddSnippet { ref trigger, ref expansion }))
                if trigger == "ایمیل من" && expansion == "me@example.com"
        ));
        assert!(m.snippet_trigger.is_empty() && m.snippet_expansion.is_empty());
    }
}
