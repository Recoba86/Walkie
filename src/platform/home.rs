// SPDX-License-Identifier: GPL-3.0-or-later
//
// Walkie Signal (Windows) — Native per-pixel antialiased GDI+ Studio Window (`960×656`).
//
// Matches the macOS Walkie Signal Studio experience 1:1:
// - Unified single-row top header: Walkie signal mark + 6 nav tabs (`Studio`,
//   `History`, `Smart Text`, `AI Polish`, `Languages`, `Settings`) with Studio Teal
//   active underline + semantic Emerald/Teal/Amber status pill + close button.
// - Adaptive Light & Dark Walkie Signal palette honoring Windows System theme
//   (`AppsUseLightTheme` registry preference) or explicit Light/Dark override.
// - Asymmetric 2-column Studio workspace: tactile mechanical keycap console +
//   4 quick controls on the left; 3 KPI cards, 7-Day Activity + Writing Style
//   segmented control, and Vazirmatn RTL-aware Recent Dictations on the right.
// - Full History split-pane inspector, Smart Text sub-tabs (Per-App Styles,
//   Vocabulary & Packs, Voice Snippets), AI Polish, Languages, and Settings.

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
const PACK_ROW: i32 = 65; // Eight complete language rows at the initial scroll position.
const CONTENT_H: i32 = CARD_H - CONTENT_Y - 18; // 566
/// Top of the custom vocabulary list, below `CONTENT_Y`.
const VOCAB_LIST_Y: i32 = 312;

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
            return String::from("No language yet — add one in Languages");
        }
        let names = langs::list_label(&codes);
        if self.detecting { format!("{names} (auto-detected)") } else { names }
    }
}

static VIEW: OnceLock<Mutex<View>> = OnceLock::new();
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

pub fn open_languages() {
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe { PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::Languages.index(), 0) };
    }
}

pub fn open_history() {
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe { PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::History.index(), 0) };
    }
}

pub fn open_profiles() {
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe { PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::Ai.index(), 1) };
    }
}

pub fn open_settings() {
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe { PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::Settings.index(), 0) };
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
    Studio,
    History,
    Smart,
    Ai,
    Languages,
    Settings,
}

impl Page {
    const ALL: [Page; 6] = [
        Page::Studio,
        Page::History,
        Page::Smart,
        Page::Ai,
        Page::Languages,
        Page::Settings,
    ];

    fn index(self) -> usize {
        match self {
            Page::Studio => 0,
            Page::History => 1,
            Page::Smart => 2,
            Page::Ai => 3,
            Page::Languages => 4,
            Page::Settings => 5,
        }
    }

    fn from_index(i: usize) -> Page {
        Self::ALL.get(i).copied().unwrap_or(Page::Studio)
    }

    fn title(self) -> &'static str {
        match self {
            Page::Studio => "Studio",
            Page::History => "History",
            Page::Smart => "Smart Text",
            Page::Ai => "AI & Translate",
            Page::Languages => "Languages",
            Page::Settings => "Settings",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EditField {
    SetChord,
    ProfCycle,
    ProfName,
    ProfTarget,
    ProfShortcut,
    ProfInstruction,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Zone {
    Close,
    Tab(Page),
    // Studio
    HandsFree,
    Live,
    Latinize,
    SoundCues,
    CopyLast,
    OpenSettingsDlg,
    ActivityDay(usize),
    QuickStyle(usize),
    OpenOffline,
    OpenAiTab,
    OpenHistoryTab,
    CopyRecent(usize),
    // History
    HistoryClear,
    HistoryPersist,
    HistoryRaw,
    HistoryCat(usize),
    HistorySelect(u64),
    HistoryCopySelected,
    HistoryDeleteSelected,
    // Smart Text
    SmartSubtab(usize),
    CatStyle(usize, usize),
    VocabPack(usize),
    AddRule(SmartRule),
    RemoveVocab(usize),
    RemoveSnippet(usize),
    // AI & Translate (3 subtabs: Provider & Polish | Translation | Activity)
    AiSubtab(usize),
    AiConfigure,
    AiTest,
    AiToggle,
    AiEnhanceClean,
    AiTimeoutDown,
    AiTimeoutUp,
    AiActivityApplySuggested,
    AiActivityClear,
    // Profiles (inline)
    ProfEnable,
    ProfRemember,
    ProfCycleTimeout,
    ProfSelectPrev,
    ProfSelectNext,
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
    // Languages
    CycleLangMode,
    DownloadPack(usize),
    RemovePack(usize),
    // Settings (inline)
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
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptureTarget {
    HoldToTalk,
    ProfCycle,
    ProfDirect,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Primary,
    Quiet,
    Ghost,
    DangerGhost,
}

struct Model {
    tx: Sender<Event>,
    dpi: i32,
    // `fonts` stands before `families` so that it is freed first.
    fonts: Fonts,
    families: Families,
    page: Page,
    smart_subtab: usize,
    ai_subtab: usize,
    hist_category: usize,
    selected_history_id: Option<u64>,
    scroll_history: i32,
    scroll_langs: i32,
    scroll_vocab: i32,
    scroll_snippets: i32,
    scroll_ai_activity: i32,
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
    prof_dirty: bool,
    prof_saving: Option<(u64, TranslationConfig)>,
    prof_test_rev: u64,
    prof_status: String,
    prof_status_ok: Option<bool>,
}

impl Model {
    fn new(tx: Sender<Event>, dpi: i32, families: Families) -> Self {
        Self {
            tx,
            dpi,
            fonts: Fonts::new(&families, dpi),
            families,
            page: Page::Studio,
            smart_subtab: 0,
            ai_subtab: 0,
            hist_category: 0,
            selected_history_id: None,
            scroll_history: 0,
            scroll_langs: 0,
            scroll_vocab: 0,
            scroll_snippets: 0,
            scroll_ai_activity: 0,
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
            prof_dirty: false,
            prof_saving: None,
            prof_test_rev: 0,
            prof_status: String::from("Click any field to edit inline, then Save Profiles."),
            prof_status_ok: None,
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
    let edges = [138, 220, 306, 404, 528, 632, 722];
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

// ---------------------------------------------------------------------------
// Hit-Test Zones (1:1 with Painting)
// ---------------------------------------------------------------------------

/// How far a list of `rows` that starts `top` below `CONTENT_Y` can scroll.
fn list_max_scroll(rows: usize, row_h: i32, top: i32) -> i32 {
    (rows as i32 * row_h - (CONTENT_H - top)).max(0)
}

fn max_scroll_for(m: &Model, view: &View) -> i32 {
    match m.page {
        Page::History => {
            let count = history_count(view, m.hist_category);
            let content = count.saturating_mul(60).min(i32::MAX as usize) as i32;
            let viewport = (CONTENT_Y + CONTENT_H) - (CONTENT_Y + 132);
            (content - viewport).max(0)
        }
        Page::Languages => {
            let content = langs::PACKS.len() as i32 * PACK_ROW;
            let viewport = (CONTENT_Y + CONTENT_H) - (CONTENT_Y + 44);
            (content - viewport).max(0)
        }
        Page::Smart if m.smart_subtab == 1 => {
            list_max_scroll(view.custom_vocab.len(), 40, VOCAB_LIST_Y)
        }
        Page::Smart if m.smart_subtab == 2 => {
            let content = view.snippets.len() as i32 * 44;
            let viewport = (CONTENT_Y + CONTENT_H) - (CONTENT_Y + 84);
            (content - viewport).max(0)
        }
        Page::Ai if m.ai_subtab == 2 => {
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
        Page::Studio => {
            let lw = 352;
            let rx = x0 + lw + 16;
            let rw = pw - lw - 16; // 552

            // Left Console toggles
            let sw_l = x0 + lw - 16 - 42;
            let sw_r = x0 + lw - 16;
            out.push((Zone::HandsFree, rect(dpi, sw_l, y0 + 276, sw_r, y0 + 298)));
            out.push((Zone::Live, rect(dpi, sw_l, y0 + 336, sw_r, y0 + 358)));
            out.push((Zone::Latinize, rect(dpi, sw_l, y0 + 396, sw_r, y0 + 418)));
            out.push((Zone::SoundCues, rect(dpi, sw_l, y0 + 456, sw_r, y0 + 478)));

            let btn_w = (lw - 32 - 10) / 2;
            let btn_y = y0 + ph - 48;
            out.push((Zone::CopyLast, rect(dpi, x0 + 16, btn_y, x0 + 16 + btn_w, btn_y + 32)));
            out.push((
                Zone::OpenSettingsDlg,
                rect(dpi, x0 + 16 + btn_w + 10, btn_y, x0 + lw - 16, btn_y + 32),
            ));

            // Right Activity + Writing Style
            let act_y = y0 + 94;
            for day in 0..7 {
                let x = rx + 12 + day as i32 * 34;
                out.push((Zone::ActivityDay(day), rect(dpi, x, act_y + 58, x + 34, act_y + 156)));
            }
            let st_x = rx + 272;
            let st_w = rw - 272 - 16;
            for i in 0..3 {
                out.push((Zone::QuickStyle(i), seg_item_rect(dpi, st_x, act_y + 42, st_w, 32, 3, i)));
            }
            out.push((Zone::OpenAiTab, rect(dpi, st_x, act_y + 124, st_x + st_w, act_y + 154)));

            // Right Recent Dictations
            let rec_y = act_y + 180;
            out.push((Zone::OpenHistoryTab, rect(dpi, rx + rw - 134, rec_y + 9, rx + rw - 12, rec_y + 35)));
            for i in 0..view.history.len().min(4) {
                let ry = rec_y + 50 + (i as i32) * 58;
                out.push((Zone::CopyRecent(i), rect(dpi, rx + rw - 76, ry + 13, rx + rw - 16, ry + 41)));
            }
        }
        Page::History => {
            // Policy switches
            out.push((Zone::HistoryPersist, rect(dpi, x0 + 392, y0 + 48, x0 + 434, y0 + 70)));
            out.push((Zone::HistoryRaw, rect(dpi, x0 + 762, y0 + 48, x0 + 804, y0 + 70)));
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
            if active_history(m, view).is_some() {
                out.push((
                    Zone::HistoryCopySelected,
                    rect(dpi, det_x + 16, body_b - 44, det_x + det_w - 108, body_b - 12),
                ));
                out.push((
                    Zone::HistoryDeleteSelected,
                    rect(dpi, det_x + det_w - 98, body_b - 44, det_x + det_w - 16, body_b - 12),
                ));
            }
            // A disabled or unreadable history can still have saved data on disk.
            out.push((Zone::HistoryClear, rect(dpi, x0 + pw - 116, y0, x0 + pw, y0 + 28)));
        }
        Page::Smart => {
            let seg_w = 430;
            for i in 0..3 {
                out.push((Zone::SmartSubtab(i), seg_item_rect(dpi, x0 + pw - seg_w, y0, seg_w, 32, 3, i)));
            }
            let sy = y0 + 44;
            match m.smart_subtab {
                0 => {
                    let cat_w = 524;
                    let ex_x = x0 + cat_w + 16;
                    let ex_w = pw - cat_w - 16;
                    for i in 0..AppCategory::ALL.len() {
                        let ry = sy + 28 + (i as i32) * 66;
                        for s_idx in 0..3 {
                            out.push((
                                Zone::CatStyle(i, s_idx),
                                seg_item_rect(dpi, x0 + cat_w - 224, ry + 17, 208, 30, 3, s_idx),
                            ));
                        }
                    }
                    out.push((
                        Zone::OpenAiTab,
                        rect(dpi, ex_x + 16, sy + 302 + 80, ex_x + ex_w - 16, sy + 302 + 110),
                    ));
                }
                1 => {
                    out.push((Zone::Latinize, rect(dpi, x0 + pw - 58, sy + 12, x0 + pw - 16, sy + 34)));
                    let col_w = (pw - 14) / 2;
                    for i in 0..VOCAB_PACKS.len() {
                        let col = (i % 2) as i32;
                        let row = (i / 2) as i32;
                        let cx = x0 + col * (col_w + 14);
                        let cy = sy + 84 + row * 68;
                        out.push((
                            Zone::VocabPack(i),
                            rect(dpi, cx + col_w - 58, cy + 18, cx + col_w - 16, cy + 40),
                        ));
                    }
                    out.push((Zone::AddRule(SmartRule::Vocabulary), rect(dpi, x0 + pw - 106, sy + 236, x0 + pw, sy + 264)));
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
                    out.push((Zone::AddRule(SmartRule::Snippet), rect(dpi, x0 + pw - 120, sy, x0 + pw, sy + 30)));
                    let list_top = sy + 40;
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
        Page::Ai => {
            for i in 0..3 {
                out.push((Zone::AiSubtab(i), seg_item_rect(dpi, x0 + 204, y0, 378, 30, 3, i)));
            }
            let sy = y0 + 38;
            if m.ai_subtab == 0 {
                out.push((Zone::AiConfigure, rect(dpi, x0 + 16, sy + 256, x0 + 228, sy + 288)));
                out.push((Zone::AiTest, rect(dpi, x0 + 238, sy + 256, x0 + 392, sy + 288)));
                out.push((Zone::AiTimeoutDown, rect(dpi, x0 + pw - 122, sy + 324, x0 + pw - 96, sy + 348)));
                out.push((Zone::AiTimeoutUp, rect(dpi, x0 + pw - 42, sy + 324, x0 + pw - 16, sy + 348)));
                out.push((Zone::AiToggle, rect(dpi, x0 + pw - 58, sy + 356, x0 + pw - 16, sy + 378)));
                out.push((Zone::AiEnhanceClean, rect(dpi, x0 + pw - 58, sy + 388, x0 + pw - 16, sy + 410)));
                out.push((Zone::Latinize, rect(dpi, x0 + pw - 58, sy + 420, x0 + pw - 16, sy + 442)));
            } else if m.ai_subtab == 2 {
                if let Some(rec) = view.ai_activity_stats.recommended_timeout_secs
                    && rec > view.ai_polish.effective_timeout_secs()
                {
                    out.push((Zone::AiActivityApplySuggested, rect(dpi, x0 + pw - 254, sy, x0 + pw - 112, sy + 26)));
                }
                if !view.ai_activity.is_empty() {
                    out.push((Zone::AiActivityClear, rect(dpi, x0 + pw - 102, sy, x0 + pw, sy + 26)));
                }
            } else {
                out.push((Zone::ProfTest, rect(dpi, x0 + pw - 264, sy, x0 + pw - 140, sy + 28)));
                out.push((Zone::ProfSave, rect(dpi, x0 + pw - 130, sy, x0 + pw, sy + 28)));
                let c1 = sy + 38;
                out.push((Zone::ProfEnable, rect(dpi, x0 + 394, c1 + 34, x0 + 436, c1 + 56)));
                out.push((Zone::ProfRemember, rect(dpi, x0 + pw - 58, c1 + 34, x0 + pw - 16, c1 + 56)));
                out.push((Zone::Edit(EditField::ProfCycle), rect(dpi, x0 + 124, c1 + 70, x0 + 252, c1 + 96)));
                out.push((Zone::ProfRecordCycle, rect(dpi, x0 + 258, c1 + 70, x0 + 338, c1 + 96)));
                let cfg = m.prof_draft.as_ref().unwrap_or(&view.translation);
                let offline = cfg.profiles.get(m.prof_index).is_some_and(|profile| profile.offline);
                if !offline {
                    out.push((Zone::ProfCycleTimeout, rect(dpi, x0 + 414, c1 + 70, x0 + 494, c1 + 96)));
                }
                let lw = 348;
                let rx = x0 + lw + 14;
                let rw = pw - lw - 14;
                let mid = sy + 156;
                out.push((Zone::ProfSelectPrev, rect(dpi, x0 + 16, mid + 32, x0 + 52, mid + 58)));
                out.push((Zone::ProfSelectNext, rect(dpi, x0 + lw - 52, mid + 32, x0 + lw - 16, mid + 58)));
                let hw = (lw - 42) / 2;
                out.push((Zone::ProfMoveUp, rect(dpi, x0 + 16, mid + 68, x0 + 16 + hw, mid + 94)));
                out.push((Zone::ProfMoveDown, rect(dpi, x0 + 26 + hw, mid + 68, x0 + lw - 16, mid + 94)));
                out.push((Zone::ProfAdd, rect(dpi, x0 + 16, mid + 102, x0 + 16 + hw, mid + 128)));
                out.push((Zone::ProfReset, rect(dpi, x0 + 26 + hw, mid + 102, x0 + lw - 16, mid + 128)));
                out.push((Zone::ProfActive, rect(dpi, rx + 216, mid + 34, rx + 258, mid + 56)));
                out.push((Zone::ProfInCycle, rect(dpi, rx + rw - 58, mid + 34, rx + rw - 16, mid + 56)));
                out.push((Zone::Edit(EditField::ProfName), rect(dpi, rx + 130, mid + 72, rx + rw - 16, mid + 98)));
                out.push((Zone::Edit(EditField::ProfTarget), rect(dpi, rx + 130, mid + 106, rx + rw - 16, mid + 132)));
                out.push((Zone::Edit(EditField::ProfShortcut), rect(dpi, rx + 130, mid + 140, rx + rw - 178, mid + 166)));
                out.push((Zone::ProfRecordDirect, rect(dpi, rx + rw - 172, mid + 140, rx + rw - 92, mid + 166)));
                out.push((Zone::ProfClearShortcut, rect(dpi, rx + rw - 86, mid + 140, rx + rw - 16, mid + 166)));
                for i in 0..2 {
                    out.push((Zone::ProfEngine(i), seg_item_rect(dpi, rx + 130, mid + 174, rw - 146, 26, 2, i)));
                }
                if !offline {
                    out.push((Zone::Edit(EditField::ProfInstruction), rect(dpi, rx + 130, mid + 208, rx + rw - 16, mid + 276)));
                }
            }
        }
        Page::Languages => {
            out.push((Zone::CycleLangMode, rect(dpi, x0 + pw - 236, y0, x0 + pw, y0 + 30)));
            let list_top = y0 + 44;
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
        Page::Settings => {
            // Card 1: Shortcut & Mic (2-row layout matching macOS)
            let c1 = y0 + 34;
            out.push((Zone::OpenOffline, rect(dpi, x0 + pw - 302, y0, x0 + pw - 116, y0 + 28)));
            out.push((Zone::Edit(EditField::SetChord), rect(dpi, x0 + 124, c1 + 30, x0 + pw - 266, c1 + 58)));
            out.push((Zone::SetRecordShortcut, rect(dpi, x0 + pw - 258, c1 + 30, x0 + pw - 108, c1 + 58)));
            out.push((Zone::SetApplyShortcut, rect(dpi, x0 + pw - 100, c1 + 30, x0 + pw - 16, c1 + 58)));
            out.push((Zone::SetPresetCycle, rect(dpi, x0 + 124, c1 + 66, x0 + 468, c1 + 94)));
            out.push((Zone::SetMicCycle, rect(dpi, x0 + 578, c1 + 66, x0 + pw - 16, c1 + 94)));
            let c2 = y0 + 162;
            let split = x0 + 484;
            out.push((Zone::HandsFree, rect(dpi, x0 + 12, c2 + 36, split - 12, c2 + 66)));
            out.push((Zone::SoundCues, rect(dpi, x0 + 12, c2 + 80, split - 12, c2 + 110)));
            out.push((Zone::Live, rect(dpi, x0 + 12, c2 + 124, split - 12, c2 + 154)));
            for i in 0..2 {
                out.push((
                    Zone::DeliveryMode(i),
                    seg_item_rect(dpi, split + 28, c2 + 40, x0 + pw - split - 44, 32, 2, i),
                ));
            }
            // Card 3: Appearance, Active Tray Icon Color & Updates
            let c3 = y0 + 338;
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
                out.push((Zone::CheckModelUpdates, rect(dpi, x0 + 16, c3 + 188, x0 + 172, c3 + 216)));
                if view.model_updates_ready > 0 {
                    out.push((Zone::UpdateModels, rect(dpi, x0 + pw - 142, c3 + 188, x0 + pw - 16, c3 + 216)));
                }
            }
            out.push((Zone::Quit, rect(dpi, x0 + pw - 108, y0, x0 + pw, y0 + 28)));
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
        Page::History => Some(&mut m.scroll_history),
        Page::Languages => Some(&mut m.scroll_langs),
        Page::Smart if m.smart_subtab == 1 => Some(&mut m.scroll_vocab),
        Page::Smart if m.smart_subtab == 2 => Some(&mut m.scroll_snippets),
        Page::Ai if m.ai_subtab == 2 => Some(&mut m.scroll_ai_activity),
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
                .filter(|z| !matches!(z, Zone::ActivityDay(_)))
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
        0x26 | 0x28 if m.page == Page::History => history_step(m, &lock_view(), vk == 0x26),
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
                    match msg_item {
                        ProfAsync::Saved { id, result } => {
                            if matches!(&m.prof_saving, Some((pending, _)) if *pending == id) {
                                let (_, snapshot) = m.prof_saving.take().unwrap();
                                match result {
                                    Err(error) => {
                                        m.prof_status = error;
                                        m.prof_status_ok = Some(false);
                                    }
                                    Ok(()) if m.prof_draft.as_ref() == Some(&snapshot) => {
                                        m.prof_dirty = false;
                                        m.prof_status = String::from("✓ Translation profiles saved.");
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
                            if field == EditField::SetChord {
                                apply_win_shortcut(m);
                            }
                            m.focus = None;
                            true
                        }
                        0x08 => { // VK_BACK
                            if let Some(target) = active_field_mut(m, field) {
                                target.pop();
                                if field != EditField::SetChord {
                                    profile_edited(m);
                                }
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
                m.keyboard = None;
                m.confirm_clear = false;
                m.page = Page::from_index(wparam);
                if m.page == Page::Ai {
                    m.ai_subtab = (lparam as usize).min(2);
                }
                m.focus = None;
                let view = lock_view();
                sync_model_from_view(m, &view);
                drop(view);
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
        Page::History => m.scroll_history = m.scroll_history.clamp(0, limit),
        Page::Languages => m.scroll_langs = m.scroll_langs.clamp(0, limit),
        Page::Smart if m.smart_subtab == 1 => m.scroll_vocab = m.scroll_vocab.clamp(0, limit),
        Page::Smart if m.smart_subtab == 2 => m.scroll_snippets = m.scroll_snippets.clamp(0, limit),
        Page::Ai if m.ai_subtab == 2 => m.scroll_ai_activity = m.scroll_ai_activity.clamp(0, limit),
        _ => {}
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
    model.prof_status = String::from("Unsaved changes — click Save Profiles.");
    model.prof_status_ok = None;
}

fn active_field_mut(m: &mut Model, field: EditField) -> Option<&mut String> {
    if field == EditField::SetChord {
        return Some(&mut m.chord_draft);
    }
    let idx = m.prof_index;
    let cfg = ensure_prof_draft(m);
    let clamped = idx.min(cfg.profiles.len().saturating_sub(1));
    match field {
        EditField::SetChord => None,
        EditField::ProfCycle => Some(&mut cfg.cycle_shortcut),
        EditField::ProfName => cfg.profiles.get_mut(clamped).map(|p| &mut p.name),
        EditField::ProfTarget => cfg.profiles.get_mut(clamped).map(|p| &mut p.target),
        EditField::ProfShortcut => cfg.profiles.get_mut(clamped).map(|p| &mut p.shortcut),
        EditField::ProfInstruction => cfg.profiles.get_mut(clamped).map(|p| &mut p.instruction),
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
        _ => (false, 64),
    };
    let changed = active_field_mut(m, field).is_some_and(|target| append_text(target, text, multiline, max_len));
    if changed && field != EditField::SetChord {
        profile_edited(m);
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
            }
        }
        Err(err) => match target {
            CaptureTarget::HoldToTalk => m.chord_hint = Some(err),
            CaptureTarget::ProfCycle | CaptureTarget::ProfDirect => {
                m.prof_status = err;
                m.prof_status_ok = Some(false);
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
                        m.prof_status = format!("Captured {desc} — click Save Profiles to apply.");
                        m.prof_status_ok = None;
                    } else {
                        let idx = m.prof_index;
                        let cfg = ensure_prof_draft(m);
                        if let Some(p) = cfg.profiles.get_mut(idx) {
                            p.shortcut = desc.clone();
                            profile_edited(m);
                            m.prof_status = format!("Captured {desc} — click Save Profiles to apply.");
                            m.prof_status_ok = None;
                        }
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

fn badge_for_profile(cfg: &TranslationConfig, index: usize) -> String {
    let mut temp = cfg.clone();
    temp.enabled = true;
    if let Some(p) = temp.profiles.get_mut(index) {
        p.enabled = true;
        temp.active_id = Some(p.id.clone());
    }
    temp.badge()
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
        Zone::AiToggle => view.ai_polish.enabled = !view.ai_polish.enabled,
        Zone::AiEnhanceClean => view.ai_polish.enhance_clean = !view.ai_polish.enhance_clean,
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
        Zone::SetRecordShortcut | Zone::ProfRecordCycle | Zone::ProfRecordDirect
    ) {
        cancel_inline_capture(m);
    }
    let send = |cmd: Cmd| {
        let _ = m.tx.send(Event::Cmd(cmd));
    };
    match zone {
        Zone::Close => return true,
        Zone::Tab(page) => {
            if page == Page::Settings {
                send(Cmd::RefreshDevices);
            }
            m.page = page;
            let view = lock_view();
            sync_model_from_view(m, &view);
        }
        Zone::OpenHistoryTab => m.page = Page::History,
        Zone::OpenOffline => send(Cmd::OpenOffline),
        Zone::OpenAiTab => {
            m.page = Page::Ai;
            m.ai_subtab = 0;
        }
        Zone::AiSubtab(idx) => {
            m.ai_subtab = idx.min(2);
            if m.ai_subtab == 2 {
                let (entries, stats) = ai_polish::activity_snapshot();
                let mut view = lock_view();
                view.ai_activity = entries;
                view.ai_activity_stats = stats;
                sync_model_from_view(m, &view);
            } else {
                let view = lock_view();
                sync_model_from_view(m, &view);
            }
        }
        Zone::OpenSettingsDlg => {
            send(Cmd::RefreshDevices);
            m.page = Page::Settings;
            let view = lock_view();
            sync_model_from_view(m, &view);
        }
        Zone::AiConfigure => {
            if !settings::focus_open() {
                send(Cmd::OpenAiSettings);
            }
        }
        Zone::Edit(field) => {
            let view = lock_view();
            sync_model_from_view(m, &view);
            drop(view);
            m.focus = Some(field);
        }
        Zone::CopyLast => send(Cmd::CopyLast),
        Zone::Live => send(Cmd::ToggleLive),
        Zone::HandsFree
        | Zone::Latinize
        | Zone::SoundCues
        | Zone::HistoryPersist
        | Zone::HistoryRaw
        | Zone::AiToggle
        | Zone::AiEnhanceClean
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
        Zone::ActivityDay(_) => {}
        Zone::QuickStyle(idx) => {
            send(Cmd::SetAppStyle {
                category: AppCategory::Other,
                style: WritingStyle::from_index(idx),
            });
        }
        Zone::CopyRecent(idx) => {
            let text = lock_view().history.iter().rev().nth(idx).map(|e| e.final_text.clone());
            if let Some(t) = text {
                send(Cmd::CopyText(t));
            }
        }
        Zone::HistoryClear => {
            if m.confirm_clear {
                m.selected_history_id = None;
                send(Cmd::ClearHistory);
            }
            m.confirm_clear = !m.confirm_clear;
        }
        Zone::HistoryCat(idx) => {
            m.selected_history_id = None;
            m.hist_category = idx;
            m.scroll_history = 0;
        }
        Zone::HistorySelect(id) => {
            m.selected_history_id = Some(id);
        }
        Zone::HistoryCopySelected => {
            let v = lock_view();
            if let Some(e) = active_history(m, &v) {
                send(Cmd::CopyText(e.final_text.clone()));
            }
        }
        Zone::HistoryDeleteSelected => {
            let v = lock_view();
            if let Some(id) = active_history(m, &v).map(|e| e.id) {
                m.selected_history_id = None;
                send(Cmd::DeleteHistory(id));
            }
        }
        Zone::SmartSubtab(idx) => {
            m.smart_subtab = idx;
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
        Zone::AddRule(kind) => {
            if !settings::focus_open() {
                send(Cmd::OpenSmartRule(kind));
            }
        }
        Zone::AiActivityClear => send(Cmd::ClearAiActivity),
        Zone::AiTest => {
            let ai = lock_view().ai_polish.clone();
            send(Cmd::TestAiPolish { config: Box::new(ai), draft_api_key: None });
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
        Zone::ProfSelectPrev | Zone::ProfSelectNext => {
            let len = ensure_prof_draft(m).profiles.len().max(1);
            let offset = if zone == Zone::ProfSelectPrev { len - 1 } else { 1 };
            m.prof_index = (m.prof_index + offset) % len;
            m.prof_test_rev = m.prof_test_rev.wrapping_add(1);
            m.prof_status = String::from("Test Sample uses the selected engine. Nothing is pasted or saved to history.");
            m.prof_status_ok = None;
        }
        Zone::ProfMoveUp => {
            let idx = m.prof_index;
            let next = ensure_prof_draft(m).move_profile(idx, -1);
            m.prof_index = next;
            profile_edited(m);
        }
        Zone::ProfMoveDown => {
            let idx = m.prof_index;
            let next = ensure_prof_draft(m).move_profile(idx, 1);
            m.prof_index = next;
            profile_edited(m);
        }
        Zone::ProfAdd => {
            let next = ensure_prof_draft(m).add();
            m.prof_index = next;
            profile_edited(m);
            m.prof_status = String::from("New profile added — click a field to edit, then Save.");
            m.prof_status_ok = None;
        }
        Zone::ProfReset => {
            let idx = m.prof_index;
            let next = ensure_prof_draft(m).reset_or_delete(idx);
            m.prof_index = next;
            profile_edited(m);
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
            if let Some(p) = cfg.profiles.get_mut(idx) {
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
            if m.prof_saving.is_none() {
                m.prof_test_rev = m.prof_test_rev.wrapping_add(1);
                let primary = lock_view().chord.clone();
                let cfg = ensure_prof_draft(m).clone();
                if let Err(err) = cfg.validated_bindings(&primary) {
                    m.prof_status = err;
                    m.prof_status_ok = Some(false);
                } else {
                    match cfg.submit(&m.tx) {
                        Ok(id) => {
                            m.prof_saving = Some((id, cfg));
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

    // 6 Top Navigation Tabs with active Studio Teal underline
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

    // Semantic Status Pill (Emerald Ready, Teal Listening, Amber Warning)
    let listening = view.status.starts_with("Listening");
    let warning = view.status.contains("Could not") || view.status.contains("disconnected");
    let (dot_col, txt_col) = if warning {
        (p.warn_dot, p.warn_text)
    } else if listening {
        (p.accent_fill, p.accent_text)
    } else {
        (p.ready_dot, p.ready_text)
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
        Page::Studio => draw_studio(m, c, &p, view),
        Page::History => draw_history(m, c, &p, view),
        Page::Smart => draw_smart(m, c, &p, view),
        Page::Ai => draw_ai(m, c, &p, view),
        Page::Languages => draw_languages(m, c, &p, view),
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

fn draw_studio(m: &Model, c: &Canvas, p: &Palette, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let lw = 352;
    let rx = x0 + lw + 16;
    let rw = CONTENT_W - lw - 16;
    let listening = view.status.starts_with("Listening");

    // Left Console Card
    draw_surface_card(c, p, dpi, x0, y0, x0 + lw, y0 + CONTENT_H);
    c.text("Your dictation shortcut", &rect(dpi, x0 + 16, y0 + 16, x0 + lw - 16, y0 + 32), f.overline.as_ref(), p.accent_text, Align::Left);
    draw_keycap_strip(c, p, f, dpi, x0 + 16, y0 + 42, lw - 32, 76, &view.chord, listening);
    c.text("Hold to dictate · Release to type", &rect(dpi, x0 + 16, y0 + 128, x0 + lw - 16, y0 + 148), f.body_bold.as_ref(), p.text_primary, Align::Center);
    c.text(if view.hands_free { "Double-tap for hands-free · Esc cancels" } else { "Press Esc while speaking to cancel" }, &rect(dpi, x0 + 16, y0 + 150, x0 + lw - 16, y0 + 168), f.small.as_ref(), p.text_secondary, Align::Center);
    c.text_wrap(&view.detail, &rect(dpi, x0 + 16, y0 + 178, x0 + lw - 16, y0 + 216), f.small.as_ref(), p.text_secondary, Align::Center);

    // Hairline
    c.round(&rect(dpi, x0 + 16, y0 + 228, x0 + lw - 16, y0 + 229), 0.0, Some(p.hairline), None);
    c.text("Quick controls", &rect(dpi, x0 + 16, y0 + 242, x0 + lw - 16, y0 + 258), f.overline.as_ref(), p.accent_text, Align::Left);

    let sw_l = x0 + lw - 16 - 42;
    let rows = [
        ("Double-tap for hands-free", view.hands_free, Zone::HandsFree, 276),
        ("Live preview", view.live, Zone::Live, 336),
        ("Use Latin script for English terms", view.latinize_english_terms, Zone::Latinize, 396),
        ("Sound cues", view.sound_cues, Zone::SoundCues, 456),
    ];
    for (lbl, on, zone, dy) in rows {
        if dy > 276 {
            c.round(&rect(dpi, x0 + 16, y0 + dy - 19, x0 + lw - 16, y0 + dy - 18), 0.0, Some(p.hairline), None);
        }
        c.text(lbl, &rect(dpi, x0 + 16, y0 + dy, sw_l - 8, y0 + dy + 22), f.body.as_ref(), p.text_primary, Align::Left);
        draw_switch(c, p, dpi, sw_l, y0 + dy, on, m.hover == Some(zone), true);
    }

    let btn_w = (lw - 32 - 10) / 2;
    let btn_y = y0 + CONTENT_H - 48;
    draw_button(c, p, dpi, x0 + 16, btn_y, x0 + 16 + btn_w, btn_y + 32, "Copy last", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::CopyLast));
    draw_button(c, p, dpi, x0 + 16 + btn_w + 10, btn_y, x0 + lw - 16, btn_y + 32, "Shortcut and mic", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::OpenSettingsDlg));

    // Right Column Top: 3 KPI Cards
    let kpi_gap = 12;
    let kpi_w = (rw - kpi_gap * 2) / 3;
    let kpis = [
        ("Words in 7 days", view.weekly.total_words.to_string()),
        ("Dictations", view.weekly.total_dictations.to_string()),
        ("Words per minute", view.weekly.avg_wpm.to_string()),
    ];
    for (i, (title, val)) in kpis.iter().enumerate() {
        let kx = rx + (i as i32) * (kpi_w + kpi_gap);
        draw_surface_card(c, p, dpi, kx, y0, kx + kpi_w, y0 + 82);
        c.text(title, &rect(dpi, kx + 16, y0 + 14, kx + kpi_w - 16, y0 + 29), f.overline.as_ref(), p.text_secondary, Align::Left);
        c.text(val, &rect(dpi, kx + 16, y0 + 34, kx + kpi_w - 16, y0 + 70), f.metric.as_ref(), p.text_primary, Align::Left);
    }

    // Right Column Mid: 7-Day Activity + Default Writing Style
    let act_y = y0 + 94;
    draw_surface_card(c, p, dpi, rx, act_y, rx + rw, act_y + 168);
    let hover = match m.hover { Some(Zone::ActivityDay(i)) => Some(i), _ => None };
    let day = hover.unwrap_or(6);
    c.text("Last 7 days", &rect(dpi, rx + 16, act_y + 12, rx + 142, act_y + 34),
        f.heading.as_ref(), p.text_primary, Align::Left);
    c.text(&view.weekly.date(day), &rect(dpi, rx + 140, act_y + 12, rx + 248, act_y + 34),
        f.small_bold.as_ref(), p.accent_text, Align::Right);
    c.text(&view.weekly.details(day), &rect(dpi, rx + 16, act_y + 34, rx + 252, act_y + 52),
        f.tiny.as_ref(), p.text_secondary, Align::Left);

    let base_y = act_y + 138;
    for i in 0..7 {
        let x = rx + 12 + i as i32 * 34;
        if hover == Some(i) {
            c.round_tinted(&rect(dpi, x + 1, act_y + 58, x + 33, act_y + 156),
                px(7, dpi) as f32, Some(fade(p.accent_fill, if p.dark { 38 } else { 23 })), None);
        }
        if view.weekly.daily_words[i] > 0 {
            let bh = (view.weekly.fraction(i) * 75.0).round().max(3.0) as i32;
            let bar = rect(dpi, x + 6, base_y - bh, x + 28, base_y);
            let radius = (px(bh, dpi) as f32 * 0.5).min(px(4, dpi) as f32);
            if day == i {
                c.round(&bar, radius, Some(p.accent_fill), None);
            } else {
                c.round_tinted(&bar, radius, Some(fade(p.text_tertiary, if p.dark { 153 } else { 99 })), None);
            }
        }
        c.text(&view.weekly.daily_labels[i], &rect(dpi, x, base_y + 2, x + 34, base_y + 18),
            if i == 6 || day == i { f.small_bold.as_ref() } else { f.tiny.as_ref() },
            if i == 6 || day == i { p.accent_text } else { p.text_secondary }, Align::Center);
    }

    let st_x = rx + 272;
    let st_w = rw - 272 - 16;
    c.text("Writing style", &rect(dpi, st_x, act_y + 14, st_x + st_w, act_y + 34), f.heading.as_ref(), p.text_primary, Align::Left);
    draw_segmented(
        c,
        p,
        f,
        dpi,
        st_x,
        act_y + 42,
        st_w,
        32,
        &["As spoken", "Clean", "Formal"],
        view.styles.get(AppCategory::Other).to_index(),
    );
    c.text_wrap(
        "Clean fixes Persian ZWNJ & converts English tech terms offline.",
        &rect(dpi, st_x, act_y + 82, st_x + st_w, act_y + 118),
        f.small.as_ref(),
        p.text_secondary,
        Align::Left,
    );
    let ai_lbl = if view.ai_polish.enabled {
        format!("AI Polish: On ({}) →", view.ai_polish.model)
    } else {
        String::from("AI Polish: Off (Configure) →")
    };
    draw_button(c, p, dpi, st_x, act_y + 124, st_x + st_w, act_y + 154, &ai_lbl, f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::OpenAiTab));

    // Right Column Bottom: Recent Dictations (Vazirmatn RTL!)
    let rec_y = act_y + 180;
    let rec_b = y0 + CONTENT_H;
    draw_surface_card(c, p, dpi, rx, rec_y, rx + rw, rec_b);
    c.text("Recent dictations", &rect(dpi, rx + 16, rec_y + 13, rx + 240, rec_y + 33), f.heading.as_ref(), p.text_primary, Align::Left);
    draw_button(c, p, dpi, rx + rw - 134, rec_y + 9, rx + rw - 12, rec_y + 35, "View history", f.small_bold.as_ref(), Kind::Ghost, m.hover == Some(Zone::OpenHistoryTab));
    c.round(&rect(dpi, rx + 16, rec_y + 44, rx + rw - 16, rec_y + 45), 0.0, Some(p.hairline), None);

    if view.history.is_empty() {
        c.text(
            &format!("No dictations yet — hold {} in any app and speak.", view.chord),
            &rect(dpi, rx + 20, rec_y + 120, rx + rw - 20, rec_y + 170),
            f.body.as_ref(),
            p.text_secondary,
            Align::Center,
        );
    } else {
        for (i, e) in view.history.iter().rev().take(4).enumerate() {
            let ry = rec_y + 50 + (i as i32) * 58;
            if i > 0 {
                c.round(&rect(dpi, rx + 16, ry, rx + rw - 16, ry + 1), 0.0, Some(p.hairline), None);
            }
            let meta = format!("{} · {} · {}", e.app_name, history::format_hhmm(e.ts), e.style.label());
            c.text(&meta, &rect(dpi, rx + 16, ry + 6, rx + rw - 86, ry + 22), f.tiny.as_ref(), p.text_secondary, Align::Left);
            let snippet: String = e.final_text.chars().take(72).collect();
            c.text_bidi(
                &snippet,
                &rect(dpi, rx + 16, ry + 24, rx + rw - 86, ry + 50),
                f.body.as_ref(),
                f.persian_body.as_ref(),
                p.text_primary,
            );
            draw_button(c, p, dpi, rx + rw - 76, ry + 13, rx + rw - 16, ry + 41, "Copy", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::CopyRecent(i)));
        }
    }
}

fn draw_history(m: &Model, c: &Canvas, p: &Palette, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let pw = CONTENT_W;

    c.text("Dictation history", &rect(dpi, x0, y0, x0 + 280, y0 + 28), f.title.as_ref(), p.text_primary, Align::Left);
    let action = if m.confirm_clear { "Delete all" } else { "Clear history" };
    draw_button(c, p, dpi, x0 + pw - 116, y0, x0 + pw, y0 + 28, action,
        f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::HistoryClear));

    // Policy card
    draw_surface_card(c, p, dpi, x0, y0 + 38, x0 + pw, y0 + 80);
    c.text("Save dictations on this PC", &rect(dpi, x0 + 16, y0 + 48, x0 + 386, y0 + 70), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + 392, y0 + 48, view.history_enabled, m.hover == Some(Zone::HistoryPersist), true);
    c.text("Keep the original transcript too", &rect(dpi, x0 + 472, y0 + 48, x0 + 754, y0 + 70), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + 762, y0 + 48, view.store_raw_text, m.hover == Some(Zone::HistoryRaw), true);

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
        ("Delete all dictations, including saved history? Press Esc to cancel.", p.danger)
    } else {
        (summary.as_str(), p.text_secondary)
    };
    c.text(description, &rect(dpi, x0 + 212, y0, x0 + pw - 128, y0 + 28),
        f.small.as_ref(), color, Align::Left);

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
        let meta = format!(
            "{} ({}) · {} · {} word(s) · {}",
            e.app_name,
            e.category.short_label(),
            history::history_time(e.ts),
            e.words,
            e.style.label()
        );
        c.text(&meta, &rect(dpi, det_x + 16, body_y + 12, det_x + det_w - 16, body_y + 38), f.small_bold.as_ref(), p.text_secondary, Align::Left);
        c.text_wrap_bidi(
            &e.final_text,
            &rect(dpi, det_x + 16, body_y + 60, det_x + det_w - 16, body_b - 104),
            f.body.as_ref(),
            f.persian_detail.as_ref(),
            p.text_primary,
        );
        let note = if let Some(raw) = &e.raw_text { format!("Raw: {raw}") } else { e.note.clone() };
        if !note.is_empty() {
            c.text_wrap_bidi(
                &note,
                &rect(dpi, det_x + 16, body_b - 96, det_x + det_w - 16, body_b - 60),
                f.tiny.as_ref(),
                f.persian_body.as_ref(),
                p.text_secondary,
            );
        }
        draw_button(c, p, dpi, det_x + 16, body_b - 44, det_x + det_w - 108, body_b - 12, "Copy text", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::HistoryCopySelected));
        draw_button(c, p, dpi, det_x + det_w - 98, body_b - 44, det_x + det_w - 16, body_b - 12, "Delete", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::HistoryDeleteSelected));
    } else {
        c.text("Select a dictation to inspect or copy.", &rect(dpi, det_x + 16, body_y + 12, det_x + det_w - 16, body_y + 38), f.small.as_ref(), p.text_secondary, Align::Left);
    }
}

fn draw_smart(m: &Model, c: &Canvas, p: &Palette, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let pw = CONTENT_W;

    c.text("Smart Text", &rect(dpi, x0, y0, x0 + 260, y0 + 28), f.title.as_ref(), p.text_primary, Align::Left);
    draw_segmented(c, p, f, dpi, x0 + pw - 430, y0, 430, 32, &["Per-App Styles", "Vocabulary & Packs", "Voice Snippets"], m.smart_subtab);

    let sy = y0 + 44;
    match m.smart_subtab {
        0 => {
            c.text(
                "Walkie detects the app category. AI Polish is optional for Formal and Clean. As Spoken skips polishing.",
                &rect(dpi, x0, sy, x0 + pw, sy + 20),
                f.small.as_ref(),
                p.text_secondary,
                Align::Left,
            );
            let cat_w = 524;
            let ex_x = x0 + cat_w + 16;
            let ex_w = pw - cat_w - 16;
            draw_surface_card(c, p, dpi, x0, sy + 28, x0 + cat_w, sy + 28 + 66 * 6);
            for (i, cat) in AppCategory::ALL.iter().enumerate() {
                let ry = sy + 28 + (i as i32) * 66;
                if i > 0 {
                    c.round(&rect(dpi, x0 + 16, ry, x0 + cat_w - 16, ry + 1), 0.0, Some(p.hairline), None);
                }
                c.text(cat.label(), &rect(dpi, x0 + 16, ry + 12, x0 + cat_w - 236, ry + 32), f.body_bold.as_ref(), p.text_primary, Align::Left);
                c.text(cat.subtitle(), &rect(dpi, x0 + 16, ry + 34, x0 + cat_w - 236, ry + 54), f.tiny.as_ref(), p.text_secondary, Align::Left);
                draw_segmented(
                    c,
                    p,
                    f,
                    dpi,
                    x0 + cat_w - 224,
                    ry + 17,
                    208,
                    30,
                    &["As spoken", "Clean", "Formal"],
                    view.styles.get(*cat).to_index(),
                );
            }

            // Formatting comparison card (in Vazirmatn!)
            draw_surface_card(c, p, dpi, ex_x, sy + 28, ex_x + ex_w, sy + 288);
            c.text("Formatting comparison", &rect(dpi, ex_x + 16, sy + 42, ex_x + ex_w - 16, sy + 62), f.heading.as_ref(), p.text_primary, Align::Left);
            c.round(&rect(dpi, ex_x + 14, sy + 70, ex_x + ex_w - 14, sy + 274), px(10, dpi) as f32, Some(p.surface_inset), None);
            // Keep the English labels separate from each Persian paragraph so
            // punctuation and embedded Latin names resolve in the right order.
            for (dy, label, sample) in [
                (80, "As spoken", "سلام می تونیم کد رو روی گیت هاب بذاریم"),
                (141, "Clean · Offline", "سلام، می‌تونیم کد رو روی GitHub بذاریم"),
                (202, "Formal · Optional AI", "سلام، آیا می‌توانیم کد را روی GitHub قرار دهیم؟"),
            ] {
                c.text(label, &rect(dpi, ex_x + 26, sy + dy, ex_x + ex_w - 26, sy + dy + 20),
                    f.small_bold.as_ref(), p.text_secondary, Align::Left);
                c.text_bidi(sample, &rect(dpi, ex_x + 26, sy + dy + 20, ex_x + ex_w - 26, sy + dy + 50),
                    f.body.as_ref(), f.persian_body.as_ref(), p.text_primary);
            }

            // AI Polish link card
            draw_surface_card(c, p, dpi, ex_x, sy + 302, ex_x + ex_w, sy + 424);
            c.text("Optional AI Polish", &rect(dpi, ex_x + 16, sy + 316, ex_x + ex_w - 16, sy + 332), f.overline.as_ref(), p.accent_text, Align::Left);
            let sum = if view.ai_polish.enabled {
                format!("Active: {} — Formal{} dictations use your custom AI endpoint.", view.ai_polish.model, if view.ai_polish.enhance_clean { " & Clean" } else { "" })
            } else {
                String::from("AI Polish is off. Translation profiles work independently.")
            };
            c.text_wrap(&sum, &rect(dpi, ex_x + 16, sy + 338, ex_x + ex_w - 16, sy + 378), f.small.as_ref(), p.text_secondary, Align::Left);
            draw_button(c, p, dpi, ex_x + 16, sy + 382, ex_x + ex_w - 16, sy + 412, "Open AI & Translate →", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::OpenAiTab));
        }
        1 => {
            draw_surface_card(c, p, dpi, x0, sy, x0 + pw, sy + 46);
            c.text("Convert English tech terms & proper nouns to Latin script (AI handles this when enabled; offline packs otherwise)", &rect(dpi, x0 + 16, sy + 12, x0 + pw - 70, sy + 34), f.body.as_ref(), p.text_primary, Align::Left);
            draw_switch(c, p, dpi, x0 + pw - 58, sy + 12, view.latinize_english_terms, m.hover == Some(Zone::Latinize), true);

            c.text("Built-in vocabulary packs (offline and AI fallback)", &rect(dpi, x0, sy + 60, x0 + 460, sy + 76), f.overline.as_ref(), p.accent_text, Align::Left);
            let col_w = (pw - 14) / 2;
            for (i, pack) in VOCAB_PACKS.iter().enumerate() {
                let col = (i % 2) as i32;
                let row = (i / 2) as i32;
                let cx = x0 + col * (col_w + 14);
                let cy = sy + 84 + row * 68;
                draw_surface_card(c, p, dpi, cx, cy, cx + col_w, cy + 58);
                c.text(&format!("{} ({} terms)", pack.name, pack.entries.len()), &rect(dpi, cx + 14, cy + 10, cx + col_w - 68, cy + 28), f.body_bold.as_ref(), p.text_primary, Align::Left);
                c.text(pack.description, &rect(dpi, cx + 14, cy + 32, cx + col_w - 68, cy + 48), f.tiny.as_ref(), p.text_secondary, Align::Left);
                let on = view.enabled_vocab_packs.iter().any(|id| id == pack.id);
                draw_switch(c, p, dpi, cx + col_w - 58, cy + 18, on, m.hover == Some(Zone::VocabPack(i)), view.latinize_english_terms);
            }

            let packs_note = view.ai_polish.vocabulary_note(view.latinize_english_terms);
            c.text(packs_note, &rect(dpi, x0, sy + 215, x0 + pw, sy + 233), f.tiny.as_ref(), p.text_secondary, Align::Left);

            c.text("Custom vocabulary (Clean and Formal · offline and before AI)", &rect(dpi, x0, sy + 242, x0 + 520, sy + 258), f.overline.as_ref(), p.accent_text, Align::Left);
            draw_button(c, p, dpi, x0 + pw - 106, sy + 236, x0 + pw, sy + 264, "+ Add rule", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::AddRule(SmartRule::Vocabulary)));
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
            c.text("Say a short phrase to insert a longer piece of text.", &rect(dpi, x0, sy, x0 + pw - 136, sy + 30), f.small.as_ref(), p.text_secondary, Align::Left);
            draw_button(c, p, dpi, x0 + pw - 120, sy, x0 + pw, sy + 30, "+ Add snippet", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::AddRule(SmartRule::Snippet)));
            let list_top = sy + 40;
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

fn draw_ai(m: &Model, c: &Canvas, p: &Palette, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let pw = CONTENT_W;
    let ai = &view.ai_polish;

    c.text("AI & Translate", &rect(dpi, x0, y0, x0 + 196, y0 + 28), f.title.as_ref(), p.text_primary, Align::Left);
    draw_segmented(
        c,
        p,
        f,
        dpi,
        x0 + 204,
        y0,
        378,
        30,
        &["Provider & Polish", "Translation", "Activity"],
        m.ai_subtab.min(2),
    );
    let active = view.translation.active_index().and_then(|i| view.translation.profiles.get(i));
    if view.translation_enabled && active.is_some_and(|profile| profile.offline) {
        draw_status_pill(c, p, f, dpi, x0 + pw - 216, y0 + 2, x0 + pw, y0 + 28, "Offline · tinytranslate", p.ready_dot, p.ready_text, false);
    } else if ai.enabled || (view.translation_enabled && active.is_some()) {
        let lbl = match ai.provider {
            AiProvider::OpenAiCompat => "Active · Custom API",
            AiProvider::Ollama => "Active · Local Server",
        };
        draw_status_pill(c, p, f, dpi, x0 + pw - 216, y0 + 2, x0 + pw, y0 + 28, lbl, p.ready_dot, p.ready_text, false);
    } else {
        draw_status_pill(c, p, f, dpi, x0 + pw - 216, y0 + 2, x0 + pw, y0 + 28, "Off · 100% Offline", p.text_tertiary, p.text_secondary, true);
    }

    let sy = y0 + 38;
    if m.ai_subtab == 1 {
        draw_profiles_subpane(m, c, p, view, sy);
        return;
    }
    if m.ai_subtab == 2 {
        draw_ai_activity_subpane(m, c, p, view, sy);
        return;
    }

    c.text(
        "AI Polish and AI profiles share a provider. Offline profiles use tinytranslate and need no API key.",
        &rect(dpi, x0, sy, x0 + pw, sy + 18),
        f.small.as_ref(),
        p.text_secondary,
        Align::Left,
    );

    // Card 1: Connection & Credentials
    draw_surface_card(c, p, dpi, x0, sy + 26, x0 + pw, sy + 306);
    c.text("Connection and credentials", &rect(dpi, x0 + 16, sy + 40, x0 + 360, sy + 56), f.overline.as_ref(), p.accent_text, Align::Left);

    let mode_txt = match ai.provider {
        AiProvider::OpenAiCompat => "Custom OpenAI-Compatible API (HTTPS)",
        AiProvider::Ollama => "Local Server (Ollama / LM Studio / 127.0.0.1)",
    };
    let ep_show: String = if ai.endpoint.trim().is_empty() {
        String::from("(not configured yet)")
    } else {
        ai.endpoint.chars().take(76).collect()
    };
    let model_show = if ai.model.trim().is_empty() { "(not configured yet)" } else { ai.model.as_str() };
    let (key_txt, key_col) = if view.ai_has_saved_key {
        (String::from("✓ Saved securely in Windows Credential Manager (never in config.json)"), p.ready_text)
    } else if !ai.api_key_env.trim().is_empty() {
        (format!("Using environment variable: {}", ai.api_key_env), p.text_primary)
    } else {
        (String::from("No API key saved (optional for local Ollama)"), p.text_secondary)
    };

    let info_rows = [
        ("Connection", mode_txt, p.text_primary, 72),
        ("Base URL", ep_show.as_str(), p.text_primary, 110),
        ("Model", model_show, p.text_primary, 148),
        ("API Key", key_txt.as_str(), key_col, 186),
    ];
    for (k, val, col, dy) in info_rows {
        c.text(k, &rect(dpi, x0 + 16, sy + dy, x0 + 132, sy + dy + 24), f.small_bold.as_ref(), p.text_secondary, Align::Left);
        c.round(&rect(dpi, x0 + 138, sy + dy - 3, x0 + pw - 16, sy + dy + 25), px(7, dpi) as f32, Some(p.surface_inset), None);
        c.text(val, &rect(dpi, x0 + 148, sy + dy - 3, x0 + pw - 26, sy + dy + 25), f.small.as_ref(), col, Align::Left);
    }

    draw_button(c, p, dpi, x0 + 16, sy + 256, x0 + 228, sy + 288, "Configure Custom API…", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::AiConfigure));
    draw_button(c, p, dpi, x0 + 238, sy + 256, x0 + 392, sy + 288, "Test Connection", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::AiTest));
    let status_txt = view
        .ai_test_status
        .as_deref()
        .unwrap_or("Click Configure Custom API… to set Base URL, Model, and API Key.");
    let status_col = if status_txt.starts_with("OK:") {
        p.ready_text
    } else if status_txt.starts_with("Error:") {
        p.danger
    } else {
        p.text_secondary
    };
    c.text(status_txt, &rect(dpi, x0 + 408, sy + 256, x0 + pw - 16, sy + 288), f.small.as_ref(), status_col, Align::Left);

    // Card 2: Dictation Polish (same language) & Privacy
    draw_surface_card(c, p, dpi, x0, sy + 318, x0 + pw, sy + 522);
    c.round(&rect(dpi, x0 + 16, sy + 452, x0 + pw - 16, sy + 453), 0.0, Some(p.hairline), None);
    c.text("Polish in the spoken language", &rect(dpi, x0 + 16, sy + 328, x0 + 400, sy + 344), f.overline.as_ref(), p.accent_text, Align::Left);
    c.text("Timeout", &rect(dpi, x0 + pw - 190, sy + 326, x0 + pw - 128, sy + 346), f.small_bold.as_ref(), p.text_secondary, Align::Right);
    draw_button(c, p, dpi, x0 + pw - 122, sy + 324, x0 + pw - 96, sy + 348, "−", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::AiTimeoutDown));
    let to_lbl = format!("{} s", ai.effective_timeout_secs());
    c.text(&to_lbl, &rect(dpi, x0 + pw - 96, sy + 324, x0 + pw - 42, sy + 348), f.small_bold.as_ref(), p.text_primary, Align::Center);
    draw_button(c, p, dpi, x0 + pw - 42, sy + 324, x0 + pw - 16, sy + 348, "+", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::AiTimeoutUp));
    c.text("Enable optional AI Polish on ordinary dictation (automatic offline Clean fallback on timeout)", &rect(dpi, x0 + 16, sy + 356, x0 + pw - 74, sy + 378), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + pw - 58, sy + 356, ai.enabled, m.hover == Some(Zone::AiToggle), true);
    c.text("Also enhance Clean style with AI (otherwise only Formal calls AI)", &rect(dpi, x0 + 16, sy + 388, x0 + pw - 74, sy + 410), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + pw - 58, sy + 388, ai.enhance_clean, m.hover == Some(Zone::AiEnhanceClean), true);
    c.text("Write English technical terms & proper nouns in Latin script (synced with Smart Text)", &rect(dpi, x0 + 16, sy + 420, x0 + pw - 74, sy + 442), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + pw - 58, sy + 420, view.latinize_english_terms, m.hover == Some(Zone::Latinize), true);
    c.text_wrap(
        "Polish and AI profiles share this provider, with separate switches and timeouts. Only text is sent; API keys stay in Windows Credential Manager, never in config.json.",
        &rect(dpi, x0 + 16, sy + 462, x0 + pw - 16, sy + 514),
        f.small.as_ref(),
        p.text_secondary,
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
        None => (String::from("Adjustable in Provider & Polish"), p.text_secondary),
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

fn draw_languages(m: &Model, c: &Canvas, p: &Palette, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let pw = CONTENT_W;

    c.text("Languages & Model Packs", &rect(dpi, x0, y0, x0 + 340, y0 + 28), f.title.as_ref(), p.text_primary, Align::Left);
    c.text("Language mode:", &rect(dpi, x0 + pw - 356, y0 + 5, x0 + pw - 244, y0 + 25), f.small_bold.as_ref(), p.text_secondary, Align::Right);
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
    draw_button(c, p, dpi, x0 + pw - 236, y0, x0 + pw, y0 + 30, lm_lbl, f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::CycleLangMode));

    let list_top = y0 + 44;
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

        c.text(pack.name, &rect(dpi, x0 + 16, top + 10, x0 + pw - 260, top + 30), f.body_bold.as_ref(), p.text_primary, Align::Left);
        let sub = format!("{} · {} MB", pack.langs.join(", "), pack.mb);
        c.text(&sub, &rect(dpi, x0 + 16, top + 32, x0 + pw - 260, top + 50), f.tiny.as_ref(), p.text_secondary, Align::Left);

        if let Some((_, got, total)) = downloading {
            let pct = if *total > 0 { (*got as f64 / *total as f64).clamp(0.0, 1.0) } else { 0.0 };
            let txt = if *total > 0 {
                format!("Downloading {}%", (pct * 100.0) as i32)
            } else {
                format!("Downloading {:.1} MB", *got as f64 / (1024.0 * 1024.0))
            };
            c.text(&txt, &rect(dpi, x0 + pw - 260, top + 14, x0 + pw - 16, top + 34), f.small_bold.as_ref(), p.accent_text, Align::Right);
            c.round(&rect(dpi, x0 + pw - 156, top + 39, x0 + pw - 16, top + 44), px(2, dpi) as f32, Some(p.surface_inset), None);
            let done_w = (140.0 * pct).round() as i32;
            if done_w > 0 {
                c.round(&rect(dpi, x0 + pw - 156, top + 39, x0 + pw - 156 + done_w, top + 44), px(2, dpi) as f32, Some(p.accent_fill), None);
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
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let pw = CONTENT_W;
    let bot = CONTENT_Y + CONTENT_H;

    let cfg = m.prof_draft.as_ref().unwrap_or(&view.translation);
    let idx = m.prof_index.min(cfg.profiles.len().saturating_sub(1));
    let tip_txt = view.translation.switch_hint(&view.chord);

    let intro = format!(
        "Choose AI or Offline for each profile. Translation happens before typing. {tip_txt}"
    );
    c.text_wrap(&intro, &rect(dpi, x0, sy, x0 + pw - 278, sy + 30), f.tiny.as_ref(), p.text_secondary, Align::Left);
    draw_button(c, p, dpi, x0 + pw - 264, sy, x0 + pw - 140, sy + 28, "Test Sample", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::ProfTest));
    draw_button(c, p, dpi, x0 + pw - 130, sy, x0 + pw, sy + 28, "Save Profiles", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::ProfSave));

    // Card 1: Switching & Cycle
    let c1 = sy + 38;
    draw_surface_card(c, p, dpi, x0, c1, x0 + pw, c1 + 108);
    c.round(&rect(dpi, x0 + 16, c1 + 61, x0 + pw - 16, c1 + 62), 0.0, Some(p.hairline), None);
    c.text("SWITCHING & CYCLE", &rect(dpi, x0 + 16, c1 + 10, x0 + 260, c1 + 26), f.overline.as_ref(), p.accent_text, Align::Left);
    c.text("Enable profile switching & translation", &rect(dpi, x0 + 16, c1 + 34, x0 + 384, c1 + 56), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + 394, c1 + 34, cfg.enabled, m.hover == Some(Zone::ProfEnable), true);
    c.text("Remember active profile on restart", &rect(dpi, x0 + 468, c1 + 34, x0 + pw - 68, c1 + 56), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + pw - 58, c1 + 34, cfg.remember, m.hover == Some(Zone::ProfRemember), true);

    c.text("Switch shortcut", &rect(dpi, x0 + 16, c1 + 72, x0 + 120, c1 + 94), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_input_box(c, p, f, dpi, x0 + 124, c1 + 70, x0 + 252, c1 + 96, &cfg.cycle_shortcut, "Optional", m.focus == Some(EditField::ProfCycle), false);
    let rec_cyc_lbl = if m.capture_target == Some(CaptureTarget::ProfCycle) { "Press…" } else { "Record…" };
    draw_button(c, p, dpi, x0 + 258, c1 + 70, x0 + 338, c1 + 96, rec_cyc_lbl, f.small_bold.as_ref(), if m.capture_target == Some(CaptureTarget::ProfCycle) { Kind::Primary } else { Kind::Quiet }, m.hover == Some(Zone::ProfRecordCycle));
    if cfg.profiles.get(idx).is_some_and(|prof| prof.offline) {
        c.text("Offline · tinytranslate runs on this PC", &rect(dpi, x0 + 352, c1 + 72, x0 + pw - 16, c1 + 94), f.small.as_ref(), p.text_secondary, Align::Left);
    } else {
        c.text("Timeout", &rect(dpi, x0 + 352, c1 + 72, x0 + 410, c1 + 94), f.small_bold.as_ref(), p.text_primary, Align::Left);
        draw_button(c, p, dpi, x0 + 414, c1 + 70, x0 + 494, c1 + 96, &format!("{} s ▾", cfg.timeout_secs), f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::ProfCycleTimeout));
        let prov_summary = format!("Shared provider · {}", view.ai_polish.model);
        c.text(&prov_summary, &rect(dpi, x0 + 510, c1 + 72, x0 + pw - 16, c1 + 94), f.small.as_ref(), p.text_secondary, Align::Left);
    }

    // Bottom split
    let lw = 348;
    let rx = x0 + lw + 14;
    let rw = pw - lw - 14;
    let mid = sy + 156;

    // Card 2A: Profile Order & Selection
    draw_surface_card(c, p, dpi, x0, mid, x0 + lw, mid + 162);
    c.text("PROFILES & CYCLE ORDER", &rect(dpi, x0 + 16, mid + 10, x0 + lw - 16, mid + 26), f.overline.as_ref(), p.accent_text, Align::Left);
    draw_button(c, p, dpi, x0 + 16, mid + 32, x0 + 52, mid + 58, "‹", f.body_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::ProfSelectPrev));
    draw_button(c, p, dpi, x0 + lw - 52, mid + 32, x0 + lw - 16, mid + 58, "›", f.body_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::ProfSelectNext));
    let sel_title = cfg
        .profiles
        .get(idx)
        .map(|prof| format!("{}. {} [{}]", idx + 1, prof.name, badge_for_profile(cfg, idx)))
        .unwrap_or_else(|| String::from("No profiles"));
    c.round(&rect(dpi, x0 + 58, mid + 32, x0 + lw - 58, mid + 58), px(7, dpi) as f32, Some(p.surface_inset), None);
    c.text(&sel_title, &rect(dpi, x0 + 64, mid + 32, x0 + lw - 64, mid + 58), f.small_bold.as_ref(), p.text_primary, Align::Center);

    let hw = (lw - 42) / 2;
    draw_button(c, p, dpi, x0 + 16, mid + 68, x0 + 16 + hw, mid + 94, "Move Up", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::ProfMoveUp));
    draw_button(c, p, dpi, x0 + 26 + hw, mid + 68, x0 + lw - 16, mid + 94, "Move Down", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::ProfMoveDown));
    draw_button(c, p, dpi, x0 + 16, mid + 102, x0 + 16 + hw, mid + 128, "+ Add Profile", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::ProfAdd));
    let reset_lbl = if cfg.profiles.is_empty() { "Reset" } else { cfg.reset_label(idx) };
    draw_button(c, p, dpi, x0 + 26 + hw, mid + 102, x0 + lw - 16, mid + 128, reset_lbl, f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::ProfReset));
    c.text("Cycle order sets your switch sequence.", &rect(dpi, x0 + 16, mid + 136, x0 + lw - 16, mid + 154), f.tiny.as_ref(), p.text_secondary, Align::Left);

    // Card 2B: Tray Badge Guide
    let guide_y = mid + 172;
    draw_surface_card(c, p, dpi, x0, guide_y, x0 + lw, bot);
    c.round(&rect(dpi, x0 + 16, guide_y + 154, x0 + lw - 16, guide_y + 155), 0.0, Some(p.hairline), None);
    c.text("TRAY BADGE GUIDE", &rect(dpi, x0 + 16, guide_y + 10, x0 + lw - 16, guide_y + 26), f.overline.as_ref(), p.accent_text, Align::Left);
    let guide_rows: &[(&str, &str)] = &[
        ("DICT", "Normal dictation (Walkie Teal icon)"),
        ("EN", "Natural everyday English"),
        ("PRO", "Polite & professional business"),
        ("DEV", "Technical & developer terms"),
        ("AI", "Clean structured AI prompt"),
        ("S", "Short & direct summary"),
        ("C1", "Custom user profile"),
    ];
    for (i, (code, desc)) in guide_rows.iter().enumerate() {
        let ry = guide_y + 29 + (i as i32) * 17;
        c.text(code, &rect(dpi, x0 + 16, ry, x0 + 62, ry + 15), f.small_bold.as_ref(), p.accent_text, Align::Left);
        c.text(desc, &rect(dpi, x0 + 66, ry, x0 + lw - 16, ry + 15), f.tiny.as_ref(), p.text_primary, Align::Left);
    }
    c.text_wrap(&tip_txt, &rect(dpi, x0 + 16, guide_y + 160, x0 + lw - 16, bot - 6), f.tiny.as_ref(), p.text_secondary, Align::Left);

    // Card 2C: Edit Selected Profile
    draw_surface_card(c, p, dpi, rx, mid, rx + rw, bot);
    c.round(&rect(dpi, rx + 16, mid + 62, rx + rw - 16, mid + 63), 0.0, Some(p.hairline), None);
    c.round(&rect(dpi, rx + 16, mid + 288, rx + rw - 16, mid + 289), 0.0, Some(p.hairline), None);
    c.text("EDIT SELECTED PROFILE", &rect(dpi, rx + 16, mid + 10, rx + 260, mid + 26), f.overline.as_ref(), p.accent_text, Align::Left);
    let badge_lbl = format!("Tray badge: {}", badge_for_profile(cfg, idx));
    c.text(&badge_lbl, &rect(dpi, rx + rw - 170, mid + 10, rx + rw - 16, mid + 26), f.small_bold.as_ref(), p.text_secondary, Align::Right);

    if let Some(prof) = cfg.profiles.get(idx) {
        c.text("Profile enabled", &rect(dpi, rx + 16, mid + 34, rx + 206, mid + 56), f.body.as_ref(), p.text_primary, Align::Left);
        draw_switch(c, p, dpi, rx + 216, mid + 34, prof.enabled, m.hover == Some(Zone::ProfActive), true);
        c.text("Include in cycle", &rect(dpi, rx + 284, mid + 34, rx + rw - 68, mid + 56), f.body.as_ref(), p.text_primary, Align::Left);
        draw_switch(c, p, dpi, rx + rw - 58, mid + 34, prof.in_cycle, m.hover == Some(Zone::ProfInCycle), true);

        c.text("Profile name", &rect(dpi, rx + 16, mid + 74, rx + 124, mid + 96), f.small_bold.as_ref(), p.text_primary, Align::Left);
        draw_input_box(c, p, f, dpi, rx + 130, mid + 72, rx + rw - 16, mid + 98, &prof.name, "Name…", m.focus == Some(EditField::ProfName), false);

        c.text("Target language", &rect(dpi, rx + 16, mid + 108, rx + 124, mid + 130), f.small_bold.as_ref(), p.text_primary, Align::Left);
        draw_input_box(c, p, f, dpi, rx + 130, mid + 106, rx + rw - 16, mid + 132, &prof.target, "English", m.focus == Some(EditField::ProfTarget), false);

        c.text("Direct shortcut", &rect(dpi, rx + 16, mid + 142, rx + 124, mid + 164), f.small_bold.as_ref(), p.text_primary, Align::Left);
        draw_input_box(c, p, f, dpi, rx + 130, mid + 140, rx + rw - 178, mid + 166, &prof.shortcut, "Optional (e.g. Ctrl+Alt+I)", m.focus == Some(EditField::ProfShortcut), false);
        let rec_dir_lbl = if m.capture_target == Some(CaptureTarget::ProfDirect) { "Press…" } else { "Record…" };
        draw_button(c, p, dpi, rx + rw - 172, mid + 140, rx + rw - 92, mid + 166, rec_dir_lbl, f.small_bold.as_ref(), if m.capture_target == Some(CaptureTarget::ProfDirect) { Kind::Primary } else { Kind::Quiet }, m.hover == Some(Zone::ProfRecordDirect));
        draw_button(c, p, dpi, rx + rw - 86, mid + 140, rx + rw - 16, mid + 166, "Clear", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::ProfClearShortcut));

        c.text("Engine", &rect(dpi, rx + 16, mid + 176, rx + 124, mid + 198), f.small_bold.as_ref(), p.text_primary, Align::Left);
        draw_segmented(c, p, f, dpi, rx + 130, mid + 174, rw - 146, 26,
            &["AI", "Offline · tinytranslate"], usize::from(prof.offline));
        if prof.offline {
            let (hint, color) = if crate::offline::language_code(&prof.target).is_some() {
                ("Only the target language is needed. Missing packs download on first use. Manage packs in Settings → Offline Translation.", p.text_secondary)
            } else {
                ("Enter a supported language name or code above, such as Persian or fa.", p.danger)
            };
            c.text_wrap(hint, &rect(dpi, rx + 130, mid + 208, rx + rw - 16, mid + 280), f.small.as_ref(), color, Align::Left);
        } else {
            c.text("Instruction", &rect(dpi, rx + 16, mid + 210, rx + 124, mid + 232), f.small_bold.as_ref(), p.text_primary, Align::Left);
            draw_input_box(c, p, f, dpi, rx + 130, mid + 208, rx + rw - 16, mid + 276, &prof.instruction, "Describe translation tone & rules…", m.focus == Some(EditField::ProfInstruction), true);
        }
    }

    let st_col = match m.prof_status_ok {
        Some(true) => p.ready_text,
        Some(false) => p.danger,
        None => p.text_secondary,
    };
    c.text_wrap(&m.prof_status, &rect(dpi, rx + 16, mid + 298, rx + rw - 16, bot - 8), f.small.as_ref(), st_col, Align::Left);
}

fn draw_settings(m: &Model, c: &Canvas, p: &Palette, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let x0 = PAD_X;
    let y0 = CONTENT_Y;
    let pw = CONTENT_W;

    let title = if view.onboarding_done { "Settings" } else { "Welcome to Walkie" };
    if !view.onboarding_done {
        c.text("Choose your shortcut and microphone, then select Apply.",
            &rect(dpi, x0 + 220, y0, x0 + pw - 310, y0 + 28), f.body.as_ref(), p.text_secondary, Align::Left);
    }
    c.text(title, &rect(dpi, x0, y0, x0 + 220, y0 + 28), f.title.as_ref(), p.text_primary, Align::Left);
    draw_button(c, p, dpi, x0 + pw - 108, y0, x0 + pw, y0 + 28, "Quit Walkie", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::Quit));
    draw_button(c, p, dpi, x0 + pw - 302, y0, x0 + pw - 116, y0 + 28, "Offline Translation…", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::OpenOffline));

    // Card 1: Shortcut & Microphone (2-row layout matching macOS)
    let c1 = y0 + 34;
    draw_surface_card(c, p, dpi, x0, c1, x0 + pw, c1 + 120);
    c.text("Shortcut and microphone", &rect(dpi, x0 + 16, c1 + 6, x0 + 300, c1 + 28), f.heading.as_ref(), p.text_primary, Align::Left);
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
    c.text(hint_txt, &rect(dpi, x0 + 16, c1 + 98, x0 + pw - 16, c1 + 114), f.tiny.as_ref(), hint_col, Align::Left);

    let c2 = y0 + 162;
    let split = x0 + 484;
    draw_surface_card(c, p, dpi, x0, c2, split, c2 + 168);
    c.text("Dictation", &rect(dpi, x0 + 16, c2 + 6, split - 16, c2 + 28),
        f.heading.as_ref(), p.text_primary, Align::Left);
    for (dy, label, value, zone) in [
        (40, "Double-tap for hands-free dictation", view.hands_free, Zone::HandsFree),
        (84, "Play sound cues", view.sound_cues, Zone::SoundCues),
        (128, "Show live preview while speaking", view.live, Zone::Live),
    ] {
        c.text(label, &rect(dpi, x0 + 16, c2 + dy, split - 68, c2 + dy + 22),
            f.body.as_ref(), p.text_primary, Align::Left);
        draw_switch(c, p, dpi, split - 58, c2 + dy, value, m.hover == Some(zone), true);
    }

    let left = split + 28;
    let right = x0 + pw - 16;
    draw_surface_card(c, p, dpi, split + 12, c2, x0 + pw, c2 + 168);
    c.text("Text insertion", &rect(dpi, left, c2 + 6, right, c2 + 28),
        f.heading.as_ref(), p.text_primary, Align::Left);
    draw_segmented(c, p, f, dpi, left, c2 + 40, right - left, 32,
        &["Type directly", "Paste from clipboard"],
        usize::from(view.delivery_mode == DeliveryMode::ClipboardPaste));
    let hint = match view.delivery_mode {
        DeliveryMode::DirectType => "Walkie types into the active field and leaves your clipboard untouched.",
        DeliveryMode::ClipboardPaste => "Walkie pastes plain text. If your clipboard contains other formats, Walkie types directly instead.",
    };
    c.text_wrap(hint, &rect(dpi, left, c2 + 88, right, c2 + 154),
        f.body.as_ref(), p.text_secondary, Align::Left);

    // Card 3: Appearance, Active Tray Icon Color & Updates
    let c3 = y0 + 338;
    draw_surface_card(c, p, dpi, x0, c3, x0 + pw, c3 + 226);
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

    draw_button(c, p, dpi, x0 + 16, c3 + 188, x0 + 172, c3 + 216, "Check Model Updates", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::CheckModelUpdates));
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
    c.text(model_upd_txt, &rect(dpi, x0 + 186, c3 + 192, x0 + pw - 150, c3 + 214), f.small.as_ref(), model_upd_col, Align::Left);
    if view.model_updates_ready > 0 && !view.model_updating && view.download.is_none() {
        draw_button(c, p, dpi, x0 + pw - 142, c3 + 188, x0 + pw - 16, c3 + 216, "Update Models", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::UpdateModels));
    }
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
    fn ai_toggles_build_on_each_other() {
        let mut view = View::default();
        let before = view.ai_polish.clone();
        view_command(&mut view, Zone::AiToggle);
        view_command(&mut view, Zone::AiEnhanceClean);
        let Some(Cmd::SaveAiPolish { config, api_key_update: None, clear_api_key: false }) =
            view_command(&mut view, Zone::AiTimeoutUp)
        else {
            panic!("expected a save");
        };
        assert_eq!(config.enabled, !before.enabled);
        assert_eq!(config.enhance_clean, !before.enhance_clean);
        assert!(config.timeout_secs > before.timeout_secs);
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
}
