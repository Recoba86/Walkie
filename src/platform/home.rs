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
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetSystemMetrics, HTCAPTION,
    IDC_ARROW, LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN,
    SM_CYSCREEN, SW_HIDE, SW_SHOW, SendMessageW, SetForegroundWindow, ShowWindow, TranslateMessage,
    WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCLBUTTONDOWN, WM_PAINT,
    WNDCLASSW, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_POPUP,
};

use crate::ai_polish::{AiPolishConfig, AiProvider};
use crate::app::{Cmd, Event, SmartRule};
use crate::config::{self, DeliveryMode, ThemeMode};
use crate::history::{self, HistoryEntry, WeeklyStats};
use crate::langs;
use crate::platform::hotkey::Chord;
use crate::platform::icon;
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

const WIN_SHORTCUT_PRESETS: &[(&str, &str)] = &[
    ("Ctrl+Alt+D", "ctrl+alt+d"),
    ("Fn", "fn"),
    ("RightCtrl", "rightctrl"),
    ("RightAlt", "rightalt"),
    ("F9", "f9"),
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
const CONTENT_H: i32 = CARD_H - CONTENT_Y - 18; // 566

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
            hairline: 0x003A_2D23,      // subtle slate divider
            text_primary: 0x00FA_F7F4,  // #F4F7FA
            text_secondary: 0x00C6_B4A5,// #A5B4C6
            text_tertiary: 0x008B_7464, // #64748B
            accent_text: 0x00BF_D42D,   // #2DD4BF
            accent_fill: 0x00A6_B814,   // #14B8A6
            on_accent: 0x00FF_FFFF,
            ready_text: 0x005E_C522,    // #22C55E
            ready_dot: 0x005E_C522,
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
            text_tertiary: 0x009D_978A, // #8A979D
            accent_text: 0x0072_7C0B,   // #0B7C72 (AA)
            accent_fill: 0x0088_940E,   // #0E9488
            on_accent: 0x00FF_FFFF,
            ready_text: 0x0043_7A0F,    // #0F7A43 (AA)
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
    pub log: Vec<LogRow>,
    pub history: Vec<HistoryEntry>,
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
    pub ai_has_saved_key: bool,
    pub ai_test_status: Option<String>,
    pub update_status: Option<String>,
}

#[derive(Clone)]
pub struct LogRow {
    pub lang: String,
    pub words: usize,
    pub spoke_s: f64,
    pub wrote_ms: f64,
    pub ok: bool,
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
            log: Vec::new(),
            history: Vec::new(),
            weekly: WeeklyStats::default(),
            history_enabled: false,
            store_raw_text: false,
            retention_days: 30,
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
            ai_has_saved_key: false,
            ai_test_status: None,
            update_status: None,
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

    pub fn summary(&self) -> (usize, usize, f64) {
        let words = self.log.iter().map(|r| r.words).sum();
        let total: f64 = self.log.iter().map(|r| r.wrote_ms).sum();
        let average = if self.log.is_empty() { 0.0 } else { total / self.log.len() as f64 };
        (self.log.len(), words, average)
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

pub fn update(change: impl FnOnce(&mut View)) {
    let mut view = lock_view();
    change(&mut view);
    drop(view);
    let hwnd = HWND_SLOT.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe { PostMessageW(hwnd as HWND, WM_HOME_REFRESH, 0, 0) };
    }
}

pub fn add_log(row: LogRow) {
    update(move |view| {
        view.log.push(row);
        let extra = view.log.len().saturating_sub(40);
        if extra > 0 {
            view.log.drain(..extra);
        }
    });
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
            keycap: families.font(sz(15.5), true, false),
            heading: families.font(sz(14.5), true, false),
            body: families.font(sz(13.5), false, false),
            body_bold: families.font(sz(13.5), true, false),
            persian_body: families.persian_font(sz(14.0), false),
            persian_detail: families.persian_font(sz(15.0), false),
            small: families.font(sz(12.0), false, false),
            small_bold: families.font(sz(12.0), true, false),
            tiny: families.font(sz(11.0), false, false),
            overline: families.font(sz(10.5), true, false),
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
    QuickStyle(usize),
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
    // AI & Translate (2 subtabs: Provider & Polish | Translation)
    AiSubtab(usize),
    AiConfigure,
    AiTest,
    AiToggle,
    AiEnhanceClean,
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
    ProfActive,
    ProfInCycle,
    ProfClearShortcut,
    ProfTest,
    ProfSave,
    Edit(EditField),
    // Languages
    CycleLangMode,
    DownloadPack(usize),
    RemovePack(usize),
    // Settings (inline)
    SetPresetCycle,
    SetApplyShortcut,
    SetMicCycle,
    SetIconColor(usize),
    Autostart,
    DeliveryMode(usize),
    Theme(usize),
    CheckUpdates,
    Quit,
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
    fonts: Fonts,
    page: Page,
    smart_subtab: usize,
    ai_subtab: usize,
    hist_category: usize,
    selected_history_id: Option<u64>,
    scroll_history: i32,
    scroll_langs: i32,
    scroll_vocab: i32,
    scroll_snippets: i32,
    hover: Option<Zone>,
    pressed: Option<Zone>,
    tracking: bool,
    // Inline editing & profile draft state
    focus: Option<EditField>,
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

// ---------------------------------------------------------------------------
// Geometry Helpers (DIP -> physical px)
// ---------------------------------------------------------------------------

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

fn screen_dpi() -> i32 {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, LOGPIXELSY, ReleaseDC};
    let hdc = unsafe { GetDC(std::ptr::null_mut()) };
    if hdc.is_null() {
        return 96;
    }
    let dpi = unsafe { GetDeviceCaps(hdc, LOGPIXELSY as i32) };
    unsafe { ReleaseDC(std::ptr::null_mut(), hdc) };
    if dpi <= 0 { 96 } else { dpi }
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
    let x = 180 + page.index() as i32 * 91;
    rect(dpi, x, 0, x + 88, HEADER_H)
}

fn seg_item_rect(dpi: i32, l: i32, t: i32, w: i32, h: i32, count: usize, idx: usize) -> RECT {
    let pad = 3;
    let inner_w = (w - pad * 2).max(1);
    let seg_w = inner_w / (count.max(1) as i32);
    let x = l + pad + (idx as i32) * seg_w;
    let right = if idx + 1 == count { l + w - pad } else { x + seg_w };
    rect(dpi, x, t + pad, right, t + h - pad)
}

fn filtered_history<'a>(view: &'a View, cat_idx: usize) -> Vec<&'a HistoryEntry> {
    let cat_filter = if cat_idx == 0 { None } else { AppCategory::ALL.get(cat_idx - 1).copied() };
    view.history
        .iter()
        .rev()
        .filter(|e| cat_filter.is_none_or(|c| e.category == c))
        .collect()
}

fn active_history_id(m: &Model, filtered: &[&HistoryEntry]) -> Option<u64> {
    if let Some(id) = m.selected_history_id
        && filtered.iter().any(|e| e.id == id)
    {
        return Some(id);
    }
    filtered.first().map(|e| e.id)
}

// ---------------------------------------------------------------------------
// Hit-Test Zones (1:1 with Painting)
// ---------------------------------------------------------------------------

fn max_scroll_for(m: &Model, view: &View) -> i32 {
    match m.page {
        Page::History => {
            let count = filtered_history(view, m.hist_category).len() as i32;
            let content = count * 60;
            let viewport = (CONTENT_Y + CONTENT_H) - (CONTENT_Y + 132);
            (content - viewport).max(0)
        }
        Page::Languages => {
            let content = langs::PACKS.len() as i32 * 60;
            let viewport = (CONTENT_Y + CONTENT_H) - (CONTENT_Y + 44);
            (content - viewport).max(0)
        }
        Page::Smart if m.smart_subtab == 1 => {
            let content = view.custom_vocab.len() as i32 * 40;
            let viewport = (CONTENT_Y + CONTENT_H) - (CONTENT_Y + 292);
            (content - viewport).max(0)
        }
        Page::Smart if m.smart_subtab == 2 => {
            let content = view.snippets.len() as i32 * 44;
            let viewport = (CONTENT_Y + CONTENT_H) - (CONTENT_Y + 84);
            (content - viewport).max(0)
        }
        _ => 0,
    }
}

fn zones(m: &Model, view: &View) -> Vec<(Zone, RECT)> {
    let dpi = m.dpi;
    let mut out = Vec::with_capacity(48);

    // Header
    out.push((Zone::Close, rect(dpi, CARD_W - 44, 15, CARD_W - 14, 43)));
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
            out.push((Zone::HandsFree, rect(dpi, sw_l, y0 + 266, sw_r, y0 + 288)));
            out.push((Zone::Live, rect(dpi, sw_l, y0 + 302, sw_r, y0 + 324)));
            out.push((Zone::Latinize, rect(dpi, sw_l, y0 + 338, sw_r, y0 + 360)));
            out.push((Zone::SoundCues, rect(dpi, sw_l, y0 + 374, sw_r, y0 + 396)));

            let btn_w = (lw - 32 - 10) / 2;
            let btn_y = y0 + ph - 48;
            out.push((Zone::CopyLast, rect(dpi, x0 + 16, btn_y, x0 + 16 + btn_w, btn_y + 32)));
            out.push((
                Zone::OpenSettingsDlg,
                rect(dpi, x0 + 16 + btn_w + 10, btn_y, x0 + lw - 16, btn_y + 32),
            ));

            // Right Activity + Writing Style
            let act_y = y0 + 94;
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
            out.push((Zone::HistoryClear, rect(dpi, x0 + pw - 116, y0, x0 + pw, y0 + 28)));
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

            let filtered = filtered_history(view, m.hist_category);
            for (i, e) in filtered.iter().enumerate() {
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
            if active_history_id(m, &filtered).is_some() {
                out.push((
                    Zone::HistoryCopySelected,
                    rect(dpi, det_x + 16, body_b - 44, det_x + det_w - 108, body_b - 12),
                ));
                out.push((
                    Zone::HistoryDeleteSelected,
                    rect(dpi, det_x + det_w - 98, body_b - 44, det_x + det_w - 16, body_b - 12),
                ));
            }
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
                    let list_top = sy + 268;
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
            for i in 0..2 {
                out.push((Zone::AiSubtab(i), seg_item_rect(dpi, x0 + 212, y0, 296, 30, 2, i)));
            }
            let sy = y0 + 38;
            if m.ai_subtab == 0 {
                out.push((Zone::AiConfigure, rect(dpi, x0 + 16, sy + 256, x0 + 228, sy + 288)));
                out.push((Zone::AiTest, rect(dpi, x0 + 238, sy + 256, x0 + 392, sy + 288)));
                out.push((Zone::AiToggle, rect(dpi, x0 + pw - 58, sy + 354, x0 + pw - 16, sy + 376)));
                out.push((Zone::AiEnhanceClean, rect(dpi, x0 + pw - 58, sy + 386, x0 + pw - 16, sy + 408)));
                out.push((Zone::Latinize, rect(dpi, x0 + pw - 58, sy + 418, x0 + pw - 16, sy + 440)));
            } else {
                out.push((Zone::ProfTest, rect(dpi, x0 + pw - 264, sy, x0 + pw - 140, sy + 28)));
                out.push((Zone::ProfSave, rect(dpi, x0 + pw - 130, sy, x0 + pw, sy + 28)));
                let c1 = sy + 38;
                out.push((Zone::ProfEnable, rect(dpi, x0 + 394, c1 + 34, x0 + 436, c1 + 56)));
                out.push((Zone::ProfRemember, rect(dpi, x0 + pw - 58, c1 + 34, x0 + pw - 16, c1 + 56)));
                out.push((Zone::Edit(EditField::ProfCycle), rect(dpi, x0 + 124, c1 + 70, x0 + 266, c1 + 96)));
                out.push((Zone::ProfCycleTimeout, rect(dpi, x0 + 350, c1 + 70, x0 + 434, c1 + 96)));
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
                out.push((Zone::Edit(EditField::ProfShortcut), rect(dpi, rx + 130, mid + 140, rx + rw - 94, mid + 166)));
                out.push((Zone::ProfClearShortcut, rect(dpi, rx + rw - 86, mid + 140, rx + rw - 16, mid + 166)));
                out.push((Zone::Edit(EditField::ProfInstruction), rect(dpi, rx + 130, mid + 174, rx + rw - 16, mid + 276)));
            }
        }
        Page::Languages => {
            out.push((Zone::CycleLangMode, rect(dpi, x0 + pw - 236, y0, x0 + pw, y0 + 30)));
            let list_top = y0 + 44;
            let list_bot = y0 + ph;
            let can_remove_any = view.installed.len() > 1;
            for (i, pack) in langs::PACKS.iter().enumerate() {
                let top = list_top - m.scroll_langs + (i as i32) * 60;
                let bot = top + 60;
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
                        out.push((Zone::DownloadPack(i), btn));
                    } else if removable {
                        out.push((Zone::RemovePack(i), btn));
                    }
                }
            }
        }
        Page::Settings => {
            out.push((Zone::Quit, rect(dpi, x0 + pw - 108, y0, x0 + pw, y0 + 28)));
            // Card 1: Shortcut & Mic (inline!)
            let c1 = y0 + 38;
            out.push((Zone::Edit(EditField::SetChord), rect(dpi, x0 + 124, c1 + 36, x0 + 332, c1 + 64)));
            out.push((Zone::SetPresetCycle, rect(dpi, x0 + 340, c1 + 36, x0 + 454, c1 + 64)));
            out.push((Zone::SetApplyShortcut, rect(dpi, x0 + 462, c1 + 36, x0 + 542, c1 + 64)));
            out.push((Zone::SetMicCycle, rect(dpi, x0 + 646, c1 + 36, x0 + pw - 16, c1 + 64)));
            // Card 2: Dictation & Delivery
            let c2 = y0 + 140;
            out.push((Zone::HandsFree, rect(dpi, x0 + pw - 58, c2 + 40, x0 + pw - 16, c2 + 62)));
            out.push((Zone::SoundCues, rect(dpi, x0 + pw - 58, c2 + 74, x0 + pw - 16, c2 + 96)));
            out.push((Zone::Live, rect(dpi, x0 + pw - 58, c2 + 108, x0 + pw - 16, c2 + 130)));
            for i in 0..2 {
                out.push((
                    Zone::DeliveryMode(i),
                    seg_item_rect(dpi, x0 + pw - 336, c2 + 142, 320, 28, 2, i),
                ));
            }
            // Card 3: Appearance, Active Tray Icon Color & Updates
            let c3 = y0 + 330;
            out.push((Zone::Autostart, rect(dpi, x0 + pw - 58, c3 + 38, x0 + pw - 16, c3 + 60)));
            for i in 0..3 {
                out.push((
                    Zone::Theme(i),
                    seg_item_rect(dpi, x0 + pw - 276, c3 + 72, 260, 28, 3, i),
                ));
            }
            let sw_count = config::ACTIVE_ICON_PRESETS.len() as i32;
            let sw_gap = 6;
            let sw_start = 186;
            let sw_w = (pw - sw_start - 16 - (sw_count - 1) * sw_gap) / sw_count;
            for i in 0..config::ACTIVE_ICON_PRESETS.len() {
                let sx = x0 + sw_start + (i as i32) * (sw_w + sw_gap);
                out.push((Zone::SetIconColor(i), rect(dpi, sx, c3 + 112, sx + sw_w, c3 + 140)));
            }
            out.push((Zone::CheckUpdates, rect(dpi, x0 + 16, c3 + 154, x0 + 172, c3 + 182)));
        }
    }
    out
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
    let dpi = screen_dpi();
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
        let x = ((GetSystemMetrics(SM_CXSCREEN) - width) / 2).max(0);
        let y = ((GetSystemMetrics(SM_CYSCREEN) - height) / 3).max(8);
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

        let model = Box::new(Model {
            tx,
            dpi,
            fonts: Fonts::new(&families, dpi),
            page: Page::Studio,
            smart_subtab: 0,
            ai_subtab: 0,
            hist_category: 0,
            selected_history_id: None,
            scroll_history: 0,
            scroll_langs: 0,
            scroll_vocab: 0,
            scroll_snippets: 0,
            hover: None,
            pressed: None,
            tracking: false,
            focus: None,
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
        });
        let raw = Box::into_raw(model);
        windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            raw as isize,
        );

        HWND_SLOT.store(hwnd as isize, Ordering::Relaxed);
        redraw(hwnd);
        if !start_hidden {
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
    drop(families);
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
        WM_CLOSE => {
            unsafe { ShowWindow(hwnd, SW_HIDE) };
            0
        }
        WM_HOME_REFRESH => {
            if !raw.is_null() {
                let m = unsafe { &mut *raw };
                let limit = {
                    let view = lock_view();
                    sync_model_from_view(m, &view);
                    max_scroll_for(m, &view)
                };
                match m.page {
                    Page::History => m.scroll_history = m.scroll_history.clamp(0, limit),
                    Page::Languages => m.scroll_langs = m.scroll_langs.clamp(0, limit),
                    Page::Smart if m.smart_subtab == 1 => m.scroll_vocab = m.scroll_vocab.clamp(0, limit),
                    Page::Smart if m.smart_subtab == 2 => {
                        m.scroll_snippets = m.scroll_snippets.clamp(0, limit);
                    }
                    _ => {}
                }
            }
            unsafe { redraw(hwnd) };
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
                let m = unsafe { &mut *raw };
                let vk = wparam as u32;
                if let Some(field) = m.focus {
                    let changed = match vk {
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
                    && let Some(ch) = char::from_u32(wparam as u32)
                    && !ch.is_control()
                {
                    let max_len = match field {
                        EditField::ProfInstruction => 600,
                        _ => 64,
                    };
                    if let Some(target) = active_field_mut(m, field)
                        && target.chars().count() < max_len
                    {
                        target.push(ch);
                        if field != EditField::SetChord {
                            profile_edited(m);
                        }
                        unsafe { redraw(hwnd) };
                    }
                }
            }
            0
        }
        WM_HOME_QUIT => {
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
            unsafe { ShowWindow(hwnd, SW_HIDE) };
            0
        }
        WM_HOME_OPEN => {
            if !raw.is_null() {
                let m = unsafe { &mut *raw };
                m.page = Page::from_index(wparam);
                if m.page == Page::Ai {
                    m.ai_subtab = (lparam as usize).min(1);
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
                } else {
                    let slot = match m.page {
                        Page::History => Some(&mut m.scroll_history),
                        Page::Languages => Some(&mut m.scroll_langs),
                        Page::Smart if m.smart_subtab == 1 => Some(&mut m.scroll_vocab),
                        Page::Smart if m.smart_subtab == 2 => Some(&mut m.scroll_snippets),
                        _ => None,
                    };
                    if let Some(cur) = slot {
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

fn act(m: &mut Model, zone: Zone) -> bool {
    let send = |cmd: Cmd| {
        let _ = m.tx.send(Event::Cmd(cmd));
    };
    if !matches!(zone, Zone::Edit(_)) {
        m.focus = None;
    }
    match zone {
        Zone::Close => return true,
        Zone::Tab(page) => {
            m.page = page;
            let view = lock_view();
            sync_model_from_view(m, &view);
        }
        Zone::OpenHistoryTab => m.page = Page::History,
        Zone::OpenAiTab => {
            m.page = Page::Ai;
            m.ai_subtab = 0;
        }
        Zone::AiSubtab(idx) => {
            m.ai_subtab = idx.min(1);
            let view = lock_view();
            sync_model_from_view(m, &view);
        }
        Zone::OpenSettingsDlg => {
            m.page = Page::Settings;
            let view = lock_view();
            sync_model_from_view(m, &view);
        }
        Zone::AiConfigure => send(Cmd::OpenAiSettings),
        Zone::Edit(field) => {
            let view = lock_view();
            sync_model_from_view(m, &view);
            drop(view);
            m.focus = Some(field);
        }
        Zone::CopyLast => send(Cmd::CopyLast),
        Zone::Live => send(Cmd::ToggleLive),
        Zone::HandsFree => {
            let cur = lock_view().hands_free;
            send(Cmd::SetHandsFree(!cur));
        }
        Zone::Latinize => {
            let cur = lock_view().latinize_english_terms;
            send(Cmd::SetLatinize(!cur));
        }
        Zone::SoundCues => {
            let cur = lock_view().sound_cues;
            send(Cmd::SetSoundCues(!cur));
        }
        Zone::Autostart => send(Cmd::ToggleAutostart),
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
            m.selected_history_id = None;
            send(Cmd::ClearHistory);
        }
        Zone::HistoryPersist => {
            let v = lock_view();
            send(Cmd::SetHistoryPolicy {
                enabled: !v.history_enabled,
                store_raw: v.store_raw_text,
                retention_days: v.retention_days,
            });
        }
        Zone::HistoryRaw => {
            let v = lock_view();
            send(Cmd::SetHistoryPolicy {
                enabled: v.history_enabled,
                store_raw: !v.store_raw_text,
                retention_days: v.retention_days,
            });
        }
        Zone::HistoryCat(idx) => {
            m.hist_category = idx;
            m.scroll_history = 0;
        }
        Zone::HistorySelect(id) => {
            m.selected_history_id = Some(id);
        }
        Zone::HistoryCopySelected => {
            let v = lock_view();
            let filtered = filtered_history(&v, m.hist_category);
            if let Some(id) = active_history_id(m, &filtered)
                && let Some(e) = filtered.iter().find(|x| x.id == id)
            {
                send(Cmd::CopyText(e.final_text.clone()));
            }
        }
        Zone::HistoryDeleteSelected => {
            let v = lock_view();
            let filtered = filtered_history(&v, m.hist_category);
            if let Some(id) = active_history_id(m, &filtered) {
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
        Zone::AddRule(kind) => send(Cmd::OpenSmartRule(kind)),
        Zone::RemoveVocab(idx) => send(Cmd::RemoveVocab(idx)),
        Zone::RemoveSnippet(idx) => send(Cmd::RemoveSnippet(idx)),
        Zone::AiToggle => {
            let mut ai = lock_view().ai_polish.clone();
            ai.enabled = !ai.enabled;
            send(Cmd::SaveAiPolish {
                config: Box::new(ai),
                api_key_update: None,
                clear_api_key: false,
            });
        }
        Zone::AiEnhanceClean => {
            let mut ai = lock_view().ai_polish.clone();
            ai.enhance_clean = !ai.enhance_clean;
            send(Cmd::SaveAiPolish {
                config: Box::new(ai),
                api_key_update: None,
                clear_api_key: false,
            });
        }
        Zone::AiTest => {
            let ai = lock_view().ai_polish.clone();
            send(Cmd::TestAiPolish { config: Box::new(ai), draft_api_key: None });
        }
        Zone::CycleLangMode => {
            let cur = lock_view().lang_mode.clone();
            let next = match cur.to_ascii_lowercase().as_str() {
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
            send(Cmd::SetLangMode(next.to_owned()));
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
        Zone::SetMicCycle => {
            let view = lock_view().clone();
            let mut choices: Vec<Option<String>> = vec![None];
            for dev in &view.devices {
                choices.push(Some(dev.clone()));
            }
            let pos = choices.iter().position(|d| *d == view.device).unwrap_or(0);
            let next_dev = choices[(pos + 1) % choices.len()].clone();
            send(Cmd::SetMicrophone(next_dev));
        }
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
            m.prof_status = String::from("Test Sample uses the saved provider. Nothing is pasted or saved to history.");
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
                std::thread::spawn(move || {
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
    let border = if p.dark { Some((p.hairline, hair(dpi))) } else { None };
    c.round(&rc, px(14, dpi) as f32, Some(p.surface), border);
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
    c.circle(cx, cy, knob_r, 0x00FF_FFFF);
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
            let fill = if hover { fade(p.accent_fill, 220) } else { fade(p.accent_fill, 255) };
            c.round_tinted(&rc, rad, Some(fill), None);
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
        let x = 180 + page.index() as i32 * 91;
        if hov && !sel {
            c.round(&rect(dpi, x + 2, 11, x + 86, HEADER_H - 11), px(7, dpi) as f32, Some(p.surface_inset), None);
        }
        c.text(
            page.title(),
            &rc,
            if sel { f.small_bold.as_ref() } else { f.small.as_ref() },
            if sel || hov { p.text_primary } else { p.text_secondary },
            Align::Center,
        );
        if sel {
            c.round(
                &rect(dpi, x + 14, HEADER_H - 3, x + 74, HEADER_H),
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
    c.text("PUSH-TO-TALK CONSOLE", &rect(dpi, x0 + 16, y0 + 16, x0 + lw - 16, y0 + 32), f.overline.as_ref(), p.accent_text, Align::Left);
    draw_keycap_strip(c, p, f, dpi, x0 + 16, y0 + 42, lw - 32, 76, &view.chord, listening);
    c.text("Hold to dictate · Release to type", &rect(dpi, x0 + 16, y0 + 128, x0 + lw - 16, y0 + 148), f.body_bold.as_ref(), p.text_primary, Align::Center);
    c.text("Double-tap for Hands-Free · Esc cancels", &rect(dpi, x0 + 16, y0 + 150, x0 + lw - 16, y0 + 168), f.small.as_ref(), p.text_secondary, Align::Center);
    c.text_wrap(&view.detail, &rect(dpi, x0 + 16, y0 + 178, x0 + lw - 16, y0 + 216), f.small.as_ref(), p.text_secondary, Align::Center);

    // Hairline
    c.round(&rect(dpi, x0 + 16, y0 + 228, x0 + lw - 16, y0 + 229), 0.0, Some(p.hairline), None);
    c.text("QUICK CONTROLS", &rect(dpi, x0 + 16, y0 + 242, x0 + lw - 16, y0 + 258), f.overline.as_ref(), p.accent_text, Align::Left);

    let sw_l = x0 + lw - 16 - 42;
    let rows = [
        ("Double-tap Hands-Free lock", view.hands_free, Zone::HandsFree, 266),
        ("Live preview card while speaking", view.live, Zone::Live, 302),
        ("English tech terms → Latin", view.latinize_english_terms, Zone::Latinize, 338),
        ("Subtle sound cues", view.sound_cues, Zone::SoundCues, 374),
    ];
    for (lbl, on, zone, dy) in rows {
        c.text(lbl, &rect(dpi, x0 + 16, y0 + dy, sw_l - 8, y0 + dy + 22), f.body.as_ref(), p.text_primary, Align::Left);
        draw_switch(c, p, dpi, sw_l, y0 + dy, on, m.hover == Some(zone), true);
    }

    let btn_w = (lw - 32 - 10) / 2;
    let btn_y = y0 + CONTENT_H - 48;
    draw_button(c, p, dpi, x0 + 16, btn_y, x0 + 16 + btn_w, btn_y + 32, "Copy Last", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::CopyLast));
    draw_button(c, p, dpi, x0 + 16 + btn_w + 10, btn_y, x0 + lw - 16, btn_y + 32, "Shortcut & Mic…", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::OpenSettingsDlg));

    // Right Column Top: 3 KPI Cards
    let kpi_gap = 12;
    let kpi_w = (rw - kpi_gap * 2) / 3;
    let kpis = [
        ("WORDS (7 DAYS)", view.weekly.total_words.to_string()),
        ("DICTATIONS", view.weekly.total_dictations.to_string()),
        ("AVG PACE (WPM)", view.weekly.avg_wpm.to_string()),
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
    c.text("7-Day Activity", &rect(dpi, rx + 16, act_y + 14, rx + 220, act_y + 34), f.heading.as_ref(), p.text_primary, Align::Left);

    let max_val = view.weekly.daily_words.iter().copied().max().unwrap_or(0).max(1) as f64;
    let bar_w = 22;
    let bar_gap = 12;
    let base_y = act_y + 136;
    let max_h = 86;
    for i in 0..7 {
        let bx = rx + 18 + (i as i32) * (bar_w + bar_gap);
        let frac = (view.weekly.daily_words[i] as f64 / max_val).clamp(0.0, 1.0);
        let bh = (6.0 + frac * (max_h as f64 - 6.0)).round() as i32;
        if i == 6 {
            c.round(&rect(dpi, bx, base_y - bh, bx + bar_w, base_y), px(4, dpi) as f32, Some(p.accent_fill), None);
        } else {
            c.round_tinted(&rect(dpi, bx, base_y - bh, bx + bar_w, base_y), px(4, dpi) as f32, Some(fade(p.text_tertiary, 82)), None);
        }
        c.text(
            view.weekly.daily_labels[i].as_str(),
            &rect(dpi, bx, base_y + 4, bx + bar_w, base_y + 20),
            if i == 6 { f.small_bold.as_ref() } else { f.tiny.as_ref() },
            if i == 6 { p.accent_text } else { p.text_secondary },
            Align::Center,
        );
    }

    let st_x = rx + 272;
    let st_w = rw - 272 - 16;
    c.text("Default Writing Style", &rect(dpi, st_x, act_y + 14, st_x + st_w, act_y + 34), f.heading.as_ref(), p.text_primary, Align::Left);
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
    c.text("Recent Dictations", &rect(dpi, rx + 16, rec_y + 13, rx + 240, rec_y + 33), f.heading.as_ref(), p.text_primary, Align::Left);
    draw_button(c, p, dpi, rx + rw - 134, rec_y + 9, rx + rw - 12, rec_y + 35, "Open History →", f.small_bold.as_ref(), Kind::Ghost, m.hover == Some(Zone::OpenHistoryTab));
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

    c.text("Dictation History", &rect(dpi, x0, y0, x0 + 280, y0 + 28), f.title.as_ref(), p.text_primary, Align::Left);
    draw_button(c, p, dpi, x0 + pw - 116, y0, x0 + pw, y0 + 28, "Clear History", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::HistoryClear));

    // Policy card
    draw_surface_card(c, p, dpi, x0, y0 + 38, x0 + pw, y0 + 80);
    c.text("Save history locally on this PC (opt-in, stays offline)", &rect(dpi, x0 + 16, y0 + 48, x0 + 386, y0 + 70), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + 392, y0 + 48, view.history_enabled, m.hover == Some(Zone::HistoryPersist), true);
    c.text("Also keep raw pre-polish text", &rect(dpi, x0 + 472, y0 + 48, x0 + 754, y0 + 70), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + 762, y0 + 48, view.store_raw_text, m.hover == Some(Zone::HistoryRaw), true);

    draw_segmented(c, p, f, dpi, x0, y0 + 90, pw, 32, &["All", "Email", "Chat", "Notes", "Code", "Term", "Other"], m.hist_category);

    let list_w = (pw - 16) / 2;
    let det_x = x0 + list_w + 16;
    let det_w = pw - 16 - list_w;
    let body_y = y0 + 132;
    let body_b = y0 + CONTENT_H;

    let filtered = filtered_history(view, m.hist_category);
    let sel_id = active_history_id(m, &filtered);

    // Left scrollable list
    let vp = rect(dpi, x0, body_y, x0 + list_w, body_b);
    let saved = c.clip(&vp);
    if filtered.is_empty() {
        draw_surface_card(c, p, dpi, x0, body_y, x0 + list_w, body_y + 92);
        let msg = if view.history_enabled {
            "No matching dictations."
        } else {
            "Local disk history is off (only current session dictations appear here)."
        };
        c.text_wrap(msg, &rect(dpi, x0 + 16, body_y + 24, x0 + list_w - 16, body_y + 76), f.small.as_ref(), p.text_secondary, Align::Left);
    } else {
        for (i, e) in filtered.iter().enumerate() {
            let top = body_y - m.scroll_history + (i as i32) * 60;
            let bot = top + 54;
            if bot <= body_y || top >= body_b {
                continue;
            }
            let is_sel = sel_id == Some(e.id);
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
                history::format_hhmm(e.ts),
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
    if let Some(e) = sel_id.and_then(|id| filtered.iter().find(|x| x.id == id)) {
        let meta = format!(
            "{} ({}) · {} · {} word(s) · {}",
            e.app_name,
            e.category.short_label(),
            history::format_hhmm(e.ts),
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
        draw_button(c, p, dpi, det_x + 16, body_b - 44, det_x + det_w - 108, body_b - 12, "Copy Text", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::HistoryCopySelected));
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

            // Formatting Comparison card (in Vazirmatn!)
            draw_surface_card(c, p, dpi, ex_x, sy + 28, ex_x + ex_w, sy + 288);
            c.text("Formatting Comparison", &rect(dpi, ex_x + 16, sy + 42, ex_x + ex_w - 16, sy + 62), f.heading.as_ref(), p.text_primary, Align::Left);
            c.round(&rect(dpi, ex_x + 14, sy + 70, ex_x + ex_w - 14, sy + 274), px(10, dpi) as f32, Some(p.surface_inset), None);
            c.text_wrap_bidi(
                "سلام می تونیم کد رو روی گیت هاب بذاریم\n\nClean (آفلاین):\nسلام، می‌تونیم کد رو روی GitHub بذاریم\n\nFormal (با AI اختیاری):\nسلام، آیا می‌توانیم کد را روی GitHub قرار دهیم؟",
                &rect(dpi, ex_x + 26, sy + 82, ex_x + ex_w - 26, sy + 264),
                f.small.as_ref(),
                f.persian_body.as_ref(),
                p.text_primary,
            );

            // AI Polish link card
            draw_surface_card(c, p, dpi, ex_x, sy + 302, ex_x + ex_w, sy + 424);
            c.text("OPTIONAL CUSTOM AI POLISH", &rect(dpi, ex_x + 16, sy + 316, ex_x + ex_w - 16, sy + 332), f.overline.as_ref(), p.accent_text, Align::Left);
            let sum = if view.ai_polish.enabled {
                format!("Active: {} — Formal{} dictations use your custom AI endpoint.", view.ai_polish.model, if view.ai_polish.enhance_clean { " & Clean" } else { "" })
            } else {
                String::from("Ordinary polish is off. Translation Profiles use their own switch.")
            };
            c.text_wrap(&sum, &rect(dpi, ex_x + 16, sy + 338, ex_x + ex_w - 16, sy + 378), f.small.as_ref(), p.text_secondary, Align::Left);
            draw_button(c, p, dpi, ex_x + 16, sy + 382, ex_x + ex_w - 16, sy + 412, "Open AI & Translate →", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::OpenAiTab));
        }
        1 => {
            draw_surface_card(c, p, dpi, x0, sy, x0 + pw, sy + 46);
            c.text("Convert English tech terms & proper nouns to Latin script (AI handles this when enabled; offline packs otherwise)", &rect(dpi, x0 + 16, sy + 12, x0 + pw - 70, sy + 34), f.body.as_ref(), p.text_primary, Align::Left);
            draw_switch(c, p, dpi, x0 + pw - 58, sy + 12, view.latinize_english_terms, m.hover == Some(Zone::Latinize), true);

            c.text("BUILT-IN VOCABULARY PACKS (OFFLINE & AI FALLBACK)", &rect(dpi, x0, sy + 60, x0 + 460, sy + 76), f.overline.as_ref(), p.accent_text, Align::Left);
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

            c.text("CUSTOM VOCABULARY (CLEAN & FORMAL · OFFLINE AND BEFORE AI)", &rect(dpi, x0, sy + 242, x0 + 520, sy + 258), f.overline.as_ref(), p.accent_text, Align::Left);
            draw_button(c, p, dpi, x0 + pw - 106, sy + 236, x0 + pw, sy + 264, "+ Add rule", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::AddRule(SmartRule::Vocabulary)));
            let list_top = sy + 268;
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

    c.text("AI & Translate", &rect(dpi, x0, y0, x0 + 204, y0 + 28), f.title.as_ref(), p.text_primary, Align::Left);
    draw_segmented(
        c,
        p,
        f,
        dpi,
        x0 + 212,
        y0,
        296,
        30,
        &["Provider & Polish", "Translation"],
        m.ai_subtab.min(1),
    );
    if ai.enabled || view.translation_enabled {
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

    c.text(
        "Connect one AI provider for both Polish and Translation. Polish fixes punctuation, tone & English tech terms in your spoken language (DICT).",
        &rect(dpi, x0, sy, x0 + pw, sy + 18),
        f.small.as_ref(),
        p.text_secondary,
        Align::Left,
    );

    // Card 1: Connection & Credentials
    draw_surface_card(c, p, dpi, x0, sy + 26, x0 + pw, sy + 306);
    c.text("CONNECTION & CREDENTIALS", &rect(dpi, x0 + 16, sy + 40, x0 + 360, sy + 56), f.overline.as_ref(), p.accent_text, Align::Left);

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
    c.round(&rect(dpi, x0 + 16, sy + 450, x0 + pw - 16, sy + 451), 0.0, Some(p.hairline), None);
    c.text("DICTATION POLISH (SAME LANGUAGE · DICT MODE)", &rect(dpi, x0 + 16, sy + 330, x0 + 400, sy + 346), f.overline.as_ref(), p.accent_text, Align::Left);
    c.text("Enable optional AI Polish on ordinary dictation (8 s cap, automatic offline Clean fallback)", &rect(dpi, x0 + 16, sy + 354, x0 + pw - 74, sy + 376), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + pw - 58, sy + 354, ai.enabled, m.hover == Some(Zone::AiToggle), true);
    c.text("Also enhance Clean style with AI (otherwise only Formal calls AI)", &rect(dpi, x0 + 16, sy + 386, x0 + pw - 74, sy + 408), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + pw - 58, sy + 386, ai.enhance_clean, m.hover == Some(Zone::AiEnhanceClean), true);
    c.text("Write English technical terms & proper nouns in Latin script (synced with Smart Text)", &rect(dpi, x0 + 16, sy + 418, x0 + pw - 74, sy + 440), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + pw - 58, sy + 418, view.latinize_english_terms, m.hover == Some(Zone::Latinize), true);
    c.text_wrap(
        "Polish and Translation share this saved provider, with separate switches and timeouts. Only text is sent; API keys stay in Windows Credential Manager, never in config.json.",
        &rect(dpi, x0 + 16, sy + 460, x0 + pw - 16, sy + 512),
        f.small.as_ref(),
        p.text_secondary,
        Align::Left,
    );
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
        let top = list_top - m.scroll_langs + (i as i32) * 60;
        let bot = top + 60;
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
            c.text(
                if removable { "Installed" } else { "Built-in" },
                &rect(dpi, x0 + pw - 256, top + 20, x0 + pw - 126, top + 40),
                f.small_bold.as_ref(),
                p.ready_text,
                Align::Right,
            );
            if removable {
                draw_button(c, p, dpi, x0 + pw - 114, top + 15, x0 + pw - 16, top + 45, "Remove", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::RemovePack(i)));
            }
        } else {
            draw_button(c, p, dpi, x0 + pw - 114, top + 15, x0 + pw - 16, top + 45, "Download", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::DownloadPack(i)));
        }
    }
    c.unclip(saved);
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
        format!("{value}|")
    } else if value.is_empty() {
        placeholder.to_owned()
    } else {
        value.to_owned()
    };
    let col = if value.is_empty() && !focused { p.text_tertiary } else { p.text_primary };
    if multiline {
        c.text_wrap(&shown, &inner, f.small.as_ref(), col, Align::Left);
    } else {
        c.text(&shown, &inner, f.small.as_ref(), col, Align::Left);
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
        "Translate speech into another language or style using your saved provider. {tip_txt}"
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
    draw_input_box(c, p, f, dpi, x0 + 124, c1 + 70, x0 + 266, c1 + 96, &cfg.cycle_shortcut, "Optional", m.focus == Some(EditField::ProfCycle), false);
    c.text("Timeout", &rect(dpi, x0 + 284, c1 + 72, x0 + 346, c1 + 94), f.small_bold.as_ref(), p.text_primary, Align::Left);
    draw_button(c, p, dpi, x0 + 350, c1 + 70, x0 + 434, c1 + 96, &format!("{} s ▾", cfg.timeout_secs), f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::ProfCycleTimeout));
    let prov_summary = format!("Shared provider · {}", view.ai_polish.model);
    c.text(&prov_summary, &rect(dpi, x0 + 450, c1 + 72, x0 + pw - 16, c1 + 94), f.small.as_ref(), p.text_secondary, Align::Left);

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
        draw_input_box(c, p, f, dpi, rx + 130, mid + 140, rx + rw - 94, mid + 166, &prof.shortcut, "Optional (e.g. Ctrl+Alt+I)", m.focus == Some(EditField::ProfShortcut), false);
        draw_button(c, p, dpi, rx + rw - 86, mid + 140, rx + rw - 16, mid + 166, "Clear", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::ProfClearShortcut));

        c.text("Instruction", &rect(dpi, rx + 16, mid + 176, rx + 124, mid + 198), f.small_bold.as_ref(), p.text_primary, Align::Left);
        draw_input_box(c, p, f, dpi, rx + 130, mid + 174, rx + rw - 16, mid + 276, &prof.instruction, "Describe translation tone & rules…", m.focus == Some(EditField::ProfInstruction), true);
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

    c.text("Settings", &rect(dpi, x0, y0, x0 + 260, y0 + 28), f.title.as_ref(), p.text_primary, Align::Left);
    draw_button(c, p, dpi, x0 + pw - 108, y0, x0 + pw, y0 + 28, "Quit Walkie", f.small_bold.as_ref(), Kind::DangerGhost, m.hover == Some(Zone::Quit));

    // Card 1: Shortcut & Microphone (inline!)
    let c1 = y0 + 38;
    draw_surface_card(c, p, dpi, x0, c1, x0 + pw, c1 + 92);
    c.text("SHORTCUT & MICROPHONE", &rect(dpi, x0 + 16, c1 + 12, x0 + 300, c1 + 28), f.overline.as_ref(), p.accent_text, Align::Left);
    c.text("Hold-to-Talk", &rect(dpi, x0 + 16, c1 + 38, x0 + 120, c1 + 62), f.small_bold.as_ref(), p.text_primary, Align::Left);
    let chord_val = if m.chord_loaded.is_some() { m.chord_draft.as_str() } else { view.chord.as_str() };
    draw_input_box(c, p, f, dpi, x0 + 124, c1 + 36, x0 + 332, c1 + 64, chord_val, "Ctrl+Alt+D", m.focus == Some(EditField::SetChord), false);
    draw_button(c, p, dpi, x0 + 340, c1 + 36, x0 + 454, c1 + 64, "Preset ▾", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::SetPresetCycle));
    draw_button(c, p, dpi, x0 + 462, c1 + 36, x0 + 542, c1 + 64, "Apply", f.small_bold.as_ref(), Kind::Primary, m.hover == Some(Zone::SetApplyShortcut));
    c.text("Microphone", &rect(dpi, x0 + 558, c1 + 38, x0 + 642, c1 + 62), f.small_bold.as_ref(), p.text_primary, Align::Left);
    let mic_lbl = view.device.as_deref().unwrap_or("System Default");
    let mic_btn_txt = format!("{} ▾", if mic_lbl.chars().count() > 22 { format!("{}…", mic_lbl.chars().take(21).collect::<String>()) } else { mic_lbl.to_owned() });
    draw_button(c, p, dpi, x0 + 646, c1 + 36, x0 + pw - 16, c1 + 64, &mic_btn_txt, f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::SetMicCycle));
    let hint_txt = m.chord_hint.as_deref().unwrap_or("Click the shortcut box to type, cycle Preset ▾, then click Apply.");
    c.text(hint_txt, &rect(dpi, x0 + 16, c1 + 70, x0 + pw - 16, c1 + 86), f.tiny.as_ref(), p.text_secondary, Align::Left);

    // Card 2: Dictation & Delivery
    let c2 = y0 + 140;
    draw_surface_card(c, p, dpi, x0, c2, x0 + pw, c2 + 180);
    c.round(&rect(dpi, x0 + 16, c2 + 68, x0 + pw - 16, c2 + 69), 0.0, Some(p.hairline), None);
    c.round(&rect(dpi, x0 + 16, c2 + 102, x0 + pw - 16, c2 + 103), 0.0, Some(p.hairline), None);
    c.round(&rect(dpi, x0 + 16, c2 + 136, x0 + pw - 16, c2 + 137), 0.0, Some(p.hairline), None);
    c.text("DICTATION & DELIVERY", &rect(dpi, x0 + 16, c2 + 12, x0 + 300, c2 + 28), f.overline.as_ref(), p.accent_text, Align::Left);
    c.text("Double-tap shortcut to latch Hands-Free mode (Esc cancels)", &rect(dpi, x0 + 16, c2 + 40, x0 + pw - 74, c2 + 62), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + pw - 58, c2 + 40, view.hands_free, m.hover == Some(Zone::HandsFree), true);
    c.text("Play subtle sound cues on start / hands-free / finish / cancel", &rect(dpi, x0 + 16, c2 + 74, x0 + pw - 74, c2 + 96), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + pw - 58, c2 + 74, view.sound_cues, m.hover == Some(Zone::SoundCues), true);
    c.text("Show live preview card while speaking", &rect(dpi, x0 + 16, c2 + 108, x0 + pw - 74, c2 + 130), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + pw - 58, c2 + 108, view.live, m.hover == Some(Zone::Live), true);
    c.text("Text delivery", &rect(dpi, x0 + 16, c2 + 144, x0 + 220, c2 + 168), f.body_bold.as_ref(), p.text_primary, Align::Left);
    draw_segmented(
        c,
        p,
        f,
        dpi,
        x0 + pw - 336,
        c2 + 142,
        320,
        28,
        &["Direct Type", "Clipboard Paste"],
        match view.delivery_mode {
            DeliveryMode::DirectType => 0,
            DeliveryMode::ClipboardPaste => 1,
        },
    );

    // Card 3: Appearance, Active Tray Icon Color & Updates
    let c3 = y0 + 330;
    draw_surface_card(c, p, dpi, x0, c3, x0 + pw, c3 + 194);
    c.round(&rect(dpi, x0 + 16, c3 + 66, x0 + pw - 16, c3 + 67), 0.0, Some(p.hairline), None);
    c.round(&rect(dpi, x0 + 16, c3 + 106, x0 + pw - 16, c3 + 107), 0.0, Some(p.hairline), None);
    c.round(&rect(dpi, x0 + 16, c3 + 146, x0 + pw - 16, c3 + 147), 0.0, Some(p.hairline), None);
    c.text("APPEARANCE, TRAY ICON & UPDATES", &rect(dpi, x0 + 16, c3 + 12, x0 + 360, c3 + 28), f.overline.as_ref(), p.accent_text, Align::Left);
    c.text("Start Walkie with Windows", &rect(dpi, x0 + 16, c3 + 38, x0 + pw - 74, c3 + 60), f.body.as_ref(), p.text_primary, Align::Left);
    draw_switch(c, p, dpi, x0 + pw - 58, c3 + 38, view.autostart, m.hover == Some(Zone::Autostart), true);
    c.text("Appearance", &rect(dpi, x0 + 16, c3 + 74, x0 + 220, c3 + 98), f.body_bold.as_ref(), p.text_primary, Align::Left);
    draw_segmented(
        c,
        p,
        f,
        dpi,
        x0 + pw - 276,
        c3 + 72,
        260,
        28,
        &["System", "Light", "Dark"],
        match view.theme {
            ThemeMode::System => 0,
            ThemeMode::Light => 1,
            ThemeMode::Dark => 2,
        },
    );
    c.text("Active icon color", &rect(dpi, x0 + 16, c3 + 114, x0 + 180, c3 + 138), f.body_bold.as_ref(), p.text_primary, Align::Left);
    let norm_color = config::normalize_active_icon_color(&view.active_icon_color);
    let sw_count = config::ACTIVE_ICON_PRESETS.len() as i32;
    let sw_gap = 6;
    let sw_start = 186;
    let sw_w = (pw - sw_start - 16 - (sw_count - 1) * sw_gap) / sw_count;
    for (i, (label, preset_val, rgb)) in config::ACTIVE_ICON_PRESETS.iter().enumerate() {
        let sx = x0 + sw_start + (i as i32) * (sw_w + sw_gap);
        let sel = norm_color.eq_ignore_ascii_case(preset_val);
        let hov = m.hover == Some(Zone::SetIconColor(i));
        let rc = rect(dpi, sx, c3 + 112, sx + sw_w, c3 + 140);
        if sel {
            c.round_tinted(&rc, px(8, dpi) as f32, Some(fade(p.accent_fill, 42)), Some((p.accent_fill, hair(dpi) * 1.5)));
        } else {
            let bg = if hov { p.surface_hover } else { p.surface_inset };
            c.round(&rc, px(8, dpi) as f32, Some(bg), Some((p.hairline, hair(dpi))));
        }
        let dot_rgb = rgb.unwrap_or_else(icon::system_accent_rgb);
        c.circle(px(SHADOW + sx + 14, dpi), px(SHADOW + c3 + 126, dpi), px(5, dpi).max(4), rgb_cr(dot_rgb));
        c.text(
            label,
            &rect(dpi, sx + 24, c3 + 112, sx + sw_w - 4, c3 + 140),
            if sel { f.small_bold.as_ref() } else { f.tiny.as_ref() },
            if sel { p.accent_text } else { p.text_primary },
            Align::Left,
        );
    }
    draw_button(c, p, dpi, x0 + 16, c3 + 154, x0 + 172, c3 + 182, "Check for Updates", f.small_bold.as_ref(), Kind::Quiet, m.hover == Some(Zone::CheckUpdates));
    let upd_txt = view
        .update_status
        .as_deref()
        .unwrap_or(concat!("Installed version: v", env!("CARGO_PKG_VERSION"), " · 100% Offline Speech · GPL-3.0"));
    c.text(upd_txt, &rect(dpi, x0 + 186, c3 + 158, x0 + pw - 16, c3 + 180), f.small.as_ref(), p.text_secondary, Align::Left);
}
