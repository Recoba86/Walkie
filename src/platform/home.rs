// SPDX-License-Identifier: GPL-3.0-or-later
//
// The Walkie window (Windows): the app's face.
//
// Drawn with per-pixel antialiased GDI+ rounded surfaces in Walkie's warm dark
// palette (warm near-black, warm white, Walkie orange accent), DPI-scaled cleanly.
// Five pages live in one window: Home, History, Smart, AI Polish, and Languages.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetSystemMetrics, HTCAPTION,
    IDC_ARROW, LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN,
    SM_CYSCREEN, SW_HIDE, SW_SHOW, SendMessageW, SetForegroundWindow, ShowWindow, TranslateMessage,
    WM_APP, WM_CAPTURECHANGED, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCLBUTTONDOWN, WM_PAINT, WNDCLASSW, WS_EX_APPWINDOW,
    WS_EX_LAYERED, WS_POPUP,
};

use crate::ai_polish::{AiPolishConfig, AiProvider};
use crate::app::{Cmd, Event};
use crate::history::{self, HistoryEntry, WeeklyStats};
use crate::langs;
use crate::platform::icon;
use crate::platform::png;
use crate::platform::surface::{Align, Canvas, Families, Font, Picture};
use crate::polish::{AppCategory, VOCAB_PACKS, WritingStyle};

const CLASS_NAME: &str = "Walkie.Home";

/// Sent when the pointer leaves the client area after `TrackMouseEvent(TME_LEAVE)`.
const WM_MOUSELEAVE: u32 = 0x02A3;
/// Repaint against the current `View`.
const WM_HOME_REFRESH: u32 = WM_APP + 1;
const WM_HOME_QUIT: u32 = WM_APP + 2;
/// Show the window, on the page in `wparam` (see `Page::index`).
const WM_HOME_OPEN: u32 = WM_APP + 3;
const WM_HOME_SHOW: u32 = WM_APP + 4;
const WM_HOME_HIDE: u32 = WM_APP + 5;

/// The card, in device-independent pixels. The window is larger than the card by
/// `SHADOW` on every side, because the shadow is part of the picture.
const CARD_W: i32 = 640;
const CARD_H: i32 = 680;
const SHADOW: i32 = 22;
const W: i32 = CARD_W + SHADOW * 2;
const H: i32 = CARD_H + SHADOW * 2;

// Walkie Studio palette: deep slate surfaces, crisp white type, Studio Teal
// brand accent, semantic Emerald Green for Ready/OK, Amber for warnings
// (COLORREF is 0x00BBGGRR).
const BG: u32 = 0x001B_130E;
const CARD: u32 = 0x0027_1C15;
const CARD_HERO: u32 = 0x0024_1811;
const CARD_HI: u32 = 0x003B_291E;
const LINE: u32 = 0x0048_362A;
const TEXT: u32 = 0x00FA_F7F4;
const MUTED: u32 = 0x00B8_A394;
const ACCENT: u32 = 0x00A6_B814;
const ON_ACCENT: u32 = 0x0018_1A06;
const GOOD: u32 = 0x005E_C522;
const WARN: u32 = 0x000B_9EF5;

/// What the window shows. Written by the main loop, read by the painter: one
/// struct, one lock, and no way for the two to disagree about a value.
#[derive(Clone)]
pub struct View {
    /// "Ready", "Listening…", "Writing…".
    pub status: String,
    /// The line under it: the language last heard, or what the app is doing.
    pub detail: String,
    pub chord: String,
    pub live: bool,
    pub hands_free: bool,
    pub autostart: bool,
    /// The detector model is on disk, so the language is picked from the audio.
    pub detecting: bool,
    /// Pack files that can be loaded right now.
    pub installed: Vec<String>,
    /// The pack being downloaded: file, bytes so far, total (0 when unknown).
    pub download: Option<(String, u64, u64)>,
    /// What Walkie has written this session, newest last.
    pub log: Vec<LogRow>,
    // --- Walkie v0.2+ parity fields ---
    pub history: Vec<HistoryEntry>,
    pub weekly: WeeklyStats,
    pub history_enabled: bool,
    pub latinize_english_terms: bool,
    pub enabled_vocab_packs: Vec<String>,
    pub default_style: WritingStyle,
    pub lang_mode: String,
    pub ai_polish: AiPolishConfig,
    pub ai_has_saved_key: bool,
    pub ai_test_status: Option<String>,
}

/// One phrase in the log, in the words the window shows.
#[derive(Clone)]
pub struct LogRow {
    pub lang: String,
    pub words: usize,
    pub spoke_s: f64,
    pub wrote_ms: f64,
    /// `false` when the text was heard but could not be typed.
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
            autostart: false,
            detecting: false,
            installed: Vec::new(),
            download: None,
            log: Vec::new(),
            history: Vec::new(),
            weekly: WeeklyStats::default(),
            history_enabled: false,
            latinize_english_terms: true,
            enabled_vocab_packs: crate::polish::default_vocab_packs(),
            default_style: WritingStyle::Clean,
            lang_mode: String::from("auto"),
            ai_polish: AiPolishConfig::default(),
            ai_has_saved_key: false,
            ai_test_status: None,
        }
    }
}

impl View {
    /// "Persian, English" for the packs that are installed, or a note when none is.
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
        if self.detecting {
            format!("{names} (auto-detected)")
        } else {
            names
        }
    }

    pub fn summary(&self) -> (usize, usize, f64) {
        let words = self.log.iter().map(|r| r.words).sum();
        let total: f64 = self.log.iter().map(|r| r.wrote_ms).sum();
        let average = if self.log.is_empty() { 0.0 } else { total / self.log.len() as f64 };
        (self.log.len(), words, average)
    }
}

static VIEW: OnceLock<Mutex<View>> = OnceLock::new();
static HWND: AtomicIsize = AtomicIsize::new(0);

fn view_slot() -> &'static Mutex<View> {
    VIEW.get_or_init(|| Mutex::new(View::default()))
}

fn lock_view() -> MutexGuard<'static, View> {
    match view_slot().lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Change what the window shows and repaint it. Called from the main loop, so it
/// must never block on the window thread.
pub fn update(change: impl FnOnce(&mut View)) {
    let mut view = lock_view();
    change(&mut view);
    drop(view);
    let hwnd = HWND.load(Ordering::Relaxed);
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
    let hwnd = HWND.load(Ordering::Relaxed);
    if hwnd == 0 {
        return;
    }
    unsafe {
        PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::Languages.index(), 0);
    }
}

pub fn open_history() {
    let hwnd = HWND.load(Ordering::Relaxed);
    if hwnd == 0 {
        return;
    }
    unsafe {
        PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::Log.index(), 0);
    }
}

pub struct Home {
    hwnd: HWND,
    handle: Option<JoinHandle<()>>,
}

impl Home {
    pub fn show(&self) {
        if HWND.load(Ordering::Relaxed) != 0 {
            unsafe { PostMessageW(self.hwnd, WM_HOME_SHOW, 0, 0) };
        }
    }

    pub fn hide(&self) {
        if HWND.load(Ordering::Relaxed) != 0 {
            unsafe { PostMessageW(self.hwnd, WM_HOME_HIDE, 0, 0) };
        }
    }

    pub fn close(mut self) {
        if HWND.load(Ordering::Relaxed) != 0 {
            unsafe { PostMessageW(self.hwnd, WM_HOME_QUIT, 0, 0) };
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

fn px(value: i32, dpi: i32) -> i32 {
    ((value as f64) * (dpi as f64) / 96.0).round() as i32
}

fn hair(dpi: i32) -> f32 {
    (px(1, dpi) as f32).max(1.0)
}

fn screen_dpi() -> i32 {
    let hdc = unsafe { windows_sys::Win32::Graphics::Gdi::GetDC(std::ptr::null_mut()) };
    if hdc.is_null() {
        return 96;
    }
    let dpi = unsafe {
        windows_sys::Win32::Graphics::Gdi::GetDeviceCaps(
            hdc,
            windows_sys::Win32::Graphics::Gdi::LOGPIXELSY as i32,
        )
    };
    unsafe { windows_sys::Win32::Graphics::Gdi::ReleaseDC(std::ptr::null_mut(), hdc) };
    if dpi <= 0 { 96 } else { dpi }
}

struct Fonts {
    title: Option<Font>,
    heading: Option<Font>,
    body: Option<Font>,
    body_bold: Option<Font>,
    small: Option<Font>,
    small_bold: Option<Font>,
    tiny: Option<Font>,
}

impl Fonts {
    fn new(families: &Families, dpi: i32) -> Fonts {
        let size = |value: f32| value * dpi as f32 / 96.0;
        Fonts {
            title: families.font(size(19.0), true, true),
            heading: families.font(size(15.0), true, true),
            body: families.font(size(13.5), false, false),
            body_bold: families.font(size(13.5), true, false),
            small: families.font(size(12.0), false, false),
            small_bold: families.font(size(12.0), true, false),
            tiny: families.font(size(10.5), false, false),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Home,
    Log,
    Smart,
    Ai,
    Languages,
}

impl Page {
    const ALL: [Page; 5] = [Page::Home, Page::Log, Page::Smart, Page::Ai, Page::Languages];

    fn index(self) -> usize {
        match self {
            Page::Home => 0,
            Page::Log => 1,
            Page::Smart => 2,
            Page::Ai => 3,
            Page::Languages => 4,
        }
    }

    fn from_index(index: usize) -> Page {
        match index {
            1 => Page::Log,
            2 => Page::Smart,
            3 => Page::Ai,
            4 => Page::Languages,
            _ => Page::Home,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Page::Home => "Home",
            Page::Log => "History",
            Page::Smart => "Smart",
            Page::Ai => "AI Polish",
            Page::Languages => "Languages",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Zone {
    Close,
    Tab(Page),
    Live,
    HandsFree,
    Start,
    Settings,
    CopyLast,
    CheckUpdates,
    Quit,
    Pack(usize),
    HistoryPersist,
    HistoryClear,
    HistoryCopy(usize),
    Latinize,
    VocabPack(usize),
    CycleStyle,
    CycleLang,
    AiToggle,
    AiEnhanceClean,
    AiConfigure,
    AiTest,
}

struct Model {
    tx: Sender<Event>,
    dpi: i32,
    fonts: Fonts,
    logo: Option<Picture>,
    page: Page,
    scroll: [i32; 5],
    hover: Option<Zone>,
    pressed: Option<Zone>,
    tracking: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Primary,
    Quiet,
    Ghost,
}

// ---------------------------------------------------------------------------
// Layout: every number in the design, in card coordinates
// ---------------------------------------------------------------------------

fn rect(dpi: i32, l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT {
        left: px(SHADOW + l, dpi),
        top: px(SHADOW + t, dpi),
        right: px(SHADOW + r, dpi),
        bottom: px(SHADOW + b, dpi),
    }
}

fn card(dpi: i32) -> RECT {
    rect(dpi, 0, 0, CARD_W, CARD_H)
}

fn tab_rect(dpi: i32, page: Page) -> RECT {
    let x = 24 + page.index() as i32 * 120;
    rect(dpi, x, 74, x + 112, 108)
}

fn list_top(page: Page) -> i32 {
    match page {
        Page::Home | Page::Smart | Page::Ai => 122,
        Page::Log => 222,
        Page::Languages => 152,
    }
}

fn list_bottom() -> i32 {
    648
}

fn row_pitch(page: Page) -> i32 {
    match page {
        Page::Home | Page::Smart | Page::Ai => 0,
        Page::Log => 64,
        Page::Languages => 70,
    }
}

fn row_height(page: Page) -> i32 {
    match page {
        Page::Log => 58,
        _ => 64,
    }
}

fn max_scroll(m: &Model, view: &View) -> i32 {
    let rows = match m.page {
        Page::Log => view.history.len().max(view.log.len()) as i32,
        Page::Languages => langs::PACKS.len() as i32,
        Page::Home | Page::Smart | Page::Ai => 0,
    };
    (rows * row_pitch(m.page) - (list_bottom() - list_top(m.page))).max(0)
}

fn zones(m: &Model, view: &View) -> Vec<(Zone, RECT)> {
    zones_for(m.page, m.scroll, m.dpi, view.history.len())
}

fn zones_for(page: Page, scroll: [i32; 5], dpi: i32, history_len: usize) -> Vec<(Zone, RECT)> {
    let offset = scroll[page.index()];
    let mut out = Vec::with_capacity(langs::PACKS.len() + history_len.min(32) + 14);
    out.push((Zone::Close, rect(dpi, CARD_W - 56, 16, CARD_W - 24, 48)));
    for p in Page::ALL {
        out.push((Zone::Tab(p), tab_rect(dpi, p)));
    }
    match page {
        Page::Home => {
            out.push((Zone::Live, rect(dpi, 538, 243, 592, 269)));
            out.push((Zone::HandsFree, rect(dpi, 538, 299, 592, 325)));
            out.push((Zone::Start, rect(dpi, 538, 355, 592, 381)));
            out.push((Zone::Settings, rect(dpi, 24, 584, 132, 620)));
            out.push((Zone::CopyLast, rect(dpi, 140, 584, 236, 620)));
            out.push((Zone::CheckUpdates, rect(dpi, 244, 584, 330, 620)));
            out.push((Zone::Quit, rect(dpi, 338, 584, 400, 620)));
        }
        Page::Log => {
            out.push((Zone::HistoryPersist, rect(dpi, 436, 166, 490, 192)));
            out.push((Zone::HistoryClear, rect(dpi, 504, 162, CARD_W - 36, 196)));
            let vp_top = list_top(Page::Log);
            let vp_bot = list_bottom();
            for i in 0..history_len {
                let top = vp_top - offset + i as i32 * row_pitch(Page::Log);
                let btn_top = (top + 13).max(vp_top);
                let btn_bot = (top + 43).min(vp_bot);
                if btn_top >= btn_bot {
                    continue;
                }
                out.push((
                    Zone::HistoryCopy(i),
                    rect(dpi, CARD_W - 24 - 78, btn_top, CARD_W - 24 - 14, btn_bot),
                ));
            }
        }
        Page::Smart => {
            out.push((Zone::Latinize, rect(dpi, 538, 138, 592, 164)));
            for i in 0..VOCAB_PACKS.len() {
                let y = 196 + i as i32 * 56;
                out.push((Zone::VocabPack(i), rect(dpi, 538, y + 11, 592, y + 37)));
            }
            out.push((Zone::CycleStyle, rect(dpi, 456, 444, CARD_W - 36, 478)));
            out.push((Zone::CycleLang, rect(dpi, 456, 514, CARD_W - 36, 548)));
        }
        Page::Ai => {
            out.push((Zone::AiToggle, rect(dpi, 538, 144, 592, 170)));
            out.push((Zone::AiEnhanceClean, rect(dpi, 538, 221, 592, 247)));
            out.push((Zone::AiConfigure, rect(dpi, 24, 448, 236, 486)));
            out.push((Zone::AiTest, rect(dpi, 248, 448, 404, 486)));
        }
        Page::Languages => {
            let vp_top = list_top(Page::Languages);
            let vp_bot = list_bottom();
            for i in 0..langs::PACKS.len() {
                let top = vp_top - offset + i as i32 * row_pitch(Page::Languages);
                let btn_top = (top + 15).max(vp_top);
                let btn_bot = (top + 45).min(vp_bot);
                if btn_top >= btn_bot {
                    continue;
                }
                out.push((
                    Zone::Pack(i),
                    rect(dpi, CARD_W - 24 - 96, btn_top, CARD_W - 24 - 16, btn_bot),
                ));
            }
        }
    }
    out
}

fn inside(rc: &RECT, p: POINT) -> bool {
    p.x >= rc.left && p.x < rc.right && p.y >= rc.top && p.y < rc.bottom
}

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
    let logo_size = px(36, dpi);
    let logo = png::idle().and_then(|image| {
        Picture::from_bgra(image.scaled_bgra(logo_size as usize), logo_size)
    });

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
        let x = (GetSystemMetrics(SM_CXSCREEN) - width) / 2;
        let y = ((GetSystemMetrics(SM_CYSCREEN) - height) / 3).max(20);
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
            logo,
            page: Page::Home,
            scroll: [0; 5],
            hover: None,
            pressed: None,
            tracking: false,
        });
        let raw = Box::into_raw(model);
        windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            raw as isize,
        );

        HWND.store(hwnd as isize, Ordering::Relaxed);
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
                let m = unsafe { &*raw };
                let limit = {
                    let view = lock_view();
                    max_scroll(m, &view)
                };
                let index = m.page.index();
                let clamped = m.scroll[index].clamp(0, limit);
                if clamped != m.scroll[index] {
                    unsafe { (&mut *raw).scroll[index] = clamped };
                }
            }
            unsafe { redraw(hwnd) };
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
            if raw.is_null() {
                return 0;
            }
            unsafe { (*raw).page = Page::from_index(wparam) };
            unsafe {
                redraw(hwnd);
                ShowWindow(hwnd, SW_SHOW);
                SetForegroundWindow(hwnd);
                SetFocus(hwnd);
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
                let drag = hit.is_none() && point.y < px(SHADOW + 70, m.dpi);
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
                unsafe { SetCapture(hwnd) };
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
            if raw.is_null() {
                return 0;
            }
            let changed = unsafe { (*raw).pressed.take().is_some() };
            if changed {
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
                if matches!(m.page, Page::Home | Page::Smart | Page::Ai) {
                    return 0;
                }
                let delta = ((wparam >> 16) & 0xffff) as u16 as i16 as i32;
                let limit = {
                    let view = lock_view();
                    max_scroll(m, &view)
                };
                let index = m.page.index();
                let next = scroll_next(m.scroll[index], delta, limit);
                let changed = next != m.scroll[index];
                if changed {
                    m.scroll[index] = next;
                }
                changed
            };
            if changed {
                unsafe { redraw(hwnd) };
            }
            0
        }
        WM_DESTROY => {
            HWND.store(0, Ordering::Relaxed);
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

fn act(m: &mut Model, zone: Zone) -> bool {
    let send = |cmd: Cmd| {
        let _ = m.tx.send(Event::Cmd(cmd));
    };
    match zone {
        Zone::Close => return true,
        Zone::Tab(page) => {
            m.page = page;
        }
        Zone::Live => send(Cmd::ToggleLive),
        Zone::HandsFree => {
            let cur = lock_view().hands_free;
            send(Cmd::SetHandsFree(!cur));
        }
        Zone::Start => send(Cmd::ToggleAutostart),
        Zone::Settings | Zone::AiConfigure => send(Cmd::OpenSettings),
        Zone::CopyLast => send(Cmd::CopyLast),
        Zone::CheckUpdates => send(Cmd::CheckUpdates),
        Zone::Quit => send(Cmd::Quit),
        Zone::HistoryPersist => {
            let cur = lock_view().history_enabled;
            send(Cmd::SetHistoryPolicy {
                enabled: !cur,
                store_raw: false,
                retention_days: 30,
            });
        }
        Zone::HistoryClear => send(Cmd::ClearHistory),
        Zone::HistoryCopy(idx) => {
            let text = lock_view().history.iter().rev().nth(idx).map(|e| e.final_text.clone());
            if let Some(t) = text {
                send(Cmd::CopyText(t));
            }
        }
        Zone::Latinize => {
            let cur = lock_view().latinize_english_terms;
            send(Cmd::SetLatinize(!cur));
        }
        Zone::VocabPack(i) => {
            if let Some(pack) = VOCAB_PACKS.get(i) {
                send(Cmd::ToggleVocabPack(pack.id.to_owned()));
            }
        }
        Zone::CycleStyle => {
            let cur = lock_view().default_style;
            let next = match cur {
                WritingStyle::AsSpoken => WritingStyle::Clean,
                WritingStyle::Clean => WritingStyle::Formal,
                WritingStyle::Formal => WritingStyle::AsSpoken,
            };
            for &cat in AppCategory::ALL {
                send(Cmd::SetAppStyle { category: cat, style: next });
            }
        }
        Zone::CycleLang => {
            let cur = lock_view().lang_mode.clone();
            let next = match cur.to_ascii_lowercase().as_str() {
                "auto" => "fa",
                "fa" => "en",
                _ => "auto",
            };
            send(Cmd::SetLangMode(next.to_owned()));
        }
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
        Zone::Pack(i) => {
            let Some(pack) = langs::PACKS.get(i) else {
                return false;
            };
            let installed = lock_view().installed.iter().any(|f| f == pack.file);
            if !installed {
                send(Cmd::DownloadPack(String::from(pack.file)));
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

fn lighten(color: u32, by: u32) -> u32 {
    let r = ((color & 0xff) + by).min(255);
    let g = (((color >> 8) & 0xff) + by).min(255);
    let b = (((color >> 16) & 0xff) + by).min(255);
    r | (g << 8) | (b << 16)
}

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

fn draw(m: &Model, c: &Canvas, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let hover = m.hover;
    let pressed = m.pressed;

    let shell = card(dpi);
    c.shadow(&shell, px(18, dpi) as f32, px(16, dpi), 130);
    c.round(&shell, px(18, dpi) as f32, Some(BG), Some((LINE, hair(dpi))));

    // Header
    if let Some(logo) = &m.logo {
        c.image(logo, &rect(dpi, 24, 18, 24 + 36, 18 + 36));
    }
    c.text("Walkie", &rect(dpi, 70, 12, 320, 40), f.title.as_ref(), TEXT, Align::Left);
    c.text(
        concat!("v", env!("CARGO_PKG_VERSION"), " · Hold-to-talk offline dictation"),
        &rect(dpi, 70, 38, 360, 58),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );

    // Compact semantic live status badge in header (Emerald Green when Ready, Teal when Listening, Amber on warning)
    let listening = view.status.starts_with("Listening");
    let warning = view.status.contains("Could not") || view.status.contains("disconnected");
    let badge_col = if warning { WARN } else if listening { ACCENT } else { GOOD };
    let badge_rc = rect(dpi, 404, 18, CARD_W - 66, 46);
    c.round(&badge_rc, px(14, dpi) as f32, Some(CARD), Some((badge_col, hair(dpi))));
    c.circle(
        px(SHADOW + 420, dpi),
        px(SHADOW + 32, dpi),
        px(4, dpi).max(3),
        badge_col,
    );
    let lang_tag = if view.lang_mode.eq_ignore_ascii_case("auto") {
        "Auto"
    } else {
        view.lang_mode.as_str()
    };
    c.text(
        &format!("{} · {}", view.status, lang_tag),
        &rect(dpi, 430, 18, CARD_W - 74, 46),
        f.small_bold.as_ref(),
        badge_col,
        Align::Left,
    );

    // Close button
    let close = rect(dpi, CARD_W - 56, 16, CARD_W - 24, 48);
    let close_on = hover == Some(Zone::Close);
    if close_on || pressed == Some(Zone::Close) {
        c.round(&close, px(9, dpi) as f32, Some(CARD_HI), None);
    }
    c.text("×", &close, f.heading.as_ref(), if close_on { TEXT } else { MUTED }, Align::Center);

    // 5 modern pill tabs with bottom orange active indicator
    for page in Page::ALL {
        let rc = tab_rect(dpi, page);
        let selected = m.page == page;
        if selected {
            c.round(&rc, px(10, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
            let bar = rect(
                dpi,
                24 + page.index() as i32 * 120 + 26,
                104,
                24 + page.index() as i32 * 120 + 86,
                107,
            );
            c.round(&bar, px(2, dpi) as f32, Some(ACCENT), None);
        } else if hover == Some(Zone::Tab(page)) {
            c.round(&rc, px(10, dpi) as f32, Some(CARD), None);
        }
        c.text(
            page.title(),
            &rc,
            if selected { f.small_bold.as_ref() } else { f.small.as_ref() },
            if selected { TEXT } else { MUTED },
            Align::Center,
        );
    }

    match m.page {
        Page::Home => draw_home(m, c, view),
        Page::Log => draw_log(m, c, view),
        Page::Smart => draw_smart(m, c, view),
        Page::Ai => draw_ai(m, c, view),
        Page::Languages => draw_languages(m, c, view),
    }
}

fn draw_home(m: &Model, c: &Canvas, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let hover = m.hover;

    // Walkie Studio Console card with physical keycap shortcut display on the right
    let hero = rect(dpi, 24, 120, CARD_W - 24, 216);
    c.round(&hero, px(15, dpi) as f32, Some(CARD_HERO), Some((LINE, hair(dpi))));
    c.round(&rect(dpi, 36, 122, CARD_W - 36, 125), px(2, dpi) as f32, Some(ACCENT), None);
    c.text(
        "PUSH-TO-TALK CONSOLE · DOUBLE-TAP HANDS-FREE · ESC CANCELS",
        &rect(dpi, 44, 132, 430, 150),
        f.tiny.as_ref(),
        ACCENT,
        Align::Left,
    );
    c.text(
        "Hold shortcut to speak, release to type.",
        &rect(dpi, 44, 152, 430, 178),
        f.heading.as_ref(),
        TEXT,
        Align::Left,
    );
    c.text(
        &view.detail,
        &rect(dpi, 44, 182, 430, 204),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );

    // Physical keycap badge showing current shortcut
    let key_well = rect(dpi, 444, 138, 602, 198);
    c.round(&key_well, px(12, dpi) as f32, Some(BG), Some((LINE, hair(dpi))));
    let key_cap = rect(dpi, 448, 141, 598, 192);
    c.round(&key_cap, px(9, dpi) as f32, Some(CARD_HI), Some((ACCENT, hair(dpi))));
    c.text(&view.chord, &key_cap, f.heading.as_ref(), TEXT, Align::Center);

    // 3 quick toggles in one card
    let rows = rect(dpi, 24, 228, CARD_W - 24, 396);
    c.round(&rows, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.round(&rect(dpi, 44, 284, CARD_W - 44, 285), 1.0, Some(LINE), None);
    c.round(&rect(dpi, 44, 340, CARD_W - 44, 341), 1.0, Some(LINE), None);

    c.text("Live preview", &rect(dpi, 44, 236, 440, 258), f.body_bold.as_ref(), TEXT, Align::Left);
    c.text("Show words in a floating strip while speaking", &rect(dpi, 44, 258, 490, 276), f.small.as_ref(), MUTED, Align::Left);
    switch(c, &rect(dpi, 538, 243, 592, 269), view.live, hover == Some(Zone::Live), dpi);

    c.text("Hands-Free double-tap", &rect(dpi, 44, 292, 440, 314), f.body_bold.as_ref(), TEXT, Align::Left);
    c.text("Tap shortcut twice to lock recording · Esc cancels", &rect(dpi, 44, 314, 490, 332), f.small.as_ref(), MUTED, Align::Left);
    switch(c, &rect(dpi, 538, 299, 592, 325), view.hands_free, hover == Some(Zone::HandsFree), dpi);

    c.text("Start with Windows", &rect(dpi, 44, 348, 440, 370), f.body_bold.as_ref(), TEXT, Align::Left);
    c.text("Ready automatically as soon as you sign in", &rect(dpi, 44, 370, 490, 388), f.small.as_ref(), MUTED, Align::Left);
    switch(c, &rect(dpi, 538, 355, 592, 381), view.autostart, hover == Some(Zone::Start), dpi);

    // Weekly stats + 7-day bar chart + last phrase card
    let stats = rect(dpi, 24, 408, CARD_W - 24, 568);
    c.round(&stats, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.text("THIS WEEK (LOCAL)", &rect(dpi, 44, 418, 340, 434), f.tiny.as_ref(), ACCENT, Align::Left);
    c.text(
        &format!(
            "{}  ·  {}  ·  {} wpm",
            count_word(view.weekly.total_words, "word"),
            count_word(view.weekly.total_dictations, "dictation"),
            view.weekly.avg_wpm
        ),
        &rect(dpi, 44, 436, 388, 464),
        f.heading.as_ref(),
        TEXT,
        Align::Left,
    );
    c.round(&rect(dpi, 44, 472, 384, 473), 1.0, Some(LINE), None);

    match view.history.last() {
        Some(entry) => {
            c.text(
                &format!("Last · {} · {}", entry.app_name, entry.style.label()),
                &rect(dpi, 44, 480, 384, 502),
                f.small_bold.as_ref(),
                TEXT,
                Align::Left,
            );
            let snippet: String = entry.final_text.chars().take(46).collect();
            c.text(&snippet, &rect(dpi, 44, 502, 384, 526), f.small.as_ref(), MUTED, Align::Left);
        }
        None => {
            c.text("No dictations yet", &rect(dpi, 44, 480, 384, 502), f.small_bold.as_ref(), TEXT, Align::Left);
            c.text(
                &format!("Languages: {}", view.language_line()),
                &rect(dpi, 44, 502, 384, 526),
                f.small.as_ref(),
                MUTED,
                Align::Left,
            );
        }
    }
    let ai_line = if view.ai_polish.enabled {
        format!("AI Polish: On ({})", view.ai_polish.model)
    } else {
        String::from("AI Polish: Off (100% offline)")
    };
    c.text(&ai_line, &rect(dpi, 44, 534, 384, 554), f.tiny.as_ref(), MUTED, Align::Left);

    // 7-Day Mini Bar Chart on the right side of the stats card
    let max_val = view.weekly.daily_words.iter().copied().max().unwrap_or(0).max(1) as f64;
    let bar_w = 18;
    let gap = 10;
    let base_y = 532;
    let max_h = 92;
    for i in 0..7 {
        let bx = 404 + i as i32 * (bar_w + gap);
        let frac = (view.weekly.daily_words[i] as f64 / max_val).clamp(0.0, 1.0);
        let bh = (8.0 + frac * (max_h as f64 - 8.0)).round() as i32;
        let col = if i == 6 { ACCENT } else { LINE };
        c.round(&rect(dpi, bx, base_y - bh, bx + bar_w, base_y), px(4, dpi) as f32, Some(col), None);
        let lbl = view.weekly.daily_labels[i].as_str();
        c.text(
            lbl,
            &rect(dpi, bx, 538, bx + bar_w, 556),
            f.tiny.as_ref(),
            if i == 6 { TEXT } else { MUTED },
            Align::Center,
        );
    }

    // Footer actions
    button(c, &rect(dpi, 24, 584, 132, 620), "Settings…", f.small_bold.as_ref(), Kind::Quiet, hover == Some(Zone::Settings), dpi);
    button(c, &rect(dpi, 140, 584, 236, 620), "Copy Last", f.small_bold.as_ref(), Kind::Quiet, hover == Some(Zone::CopyLast), dpi);
    button(c, &rect(dpi, 244, 584, 330, 620), "Updates", f.small.as_ref(), Kind::Quiet, hover == Some(Zone::CheckUpdates), dpi);
    button(c, &rect(dpi, 338, 584, 400, 620), "Quit", f.small.as_ref(), Kind::Ghost, hover == Some(Zone::Quit), dpi);
    c.text(
        &format!("Shortcut  {}", view.chord),
        &rect(dpi, 408, 584, CARD_W - 24, 620),
        f.small_bold.as_ref(),
        MUTED,
        Align::Right,
    );
    c.text(
        "Speech recognition runs 100% locally on your CPU · GPL-3.0",
        &rect(dpi, 24, 632, CARD_W - 24, 654),
        f.tiny.as_ref(),
        MUTED,
        Align::Left,
    );
}

fn draw_log(m: &Model, c: &Canvas, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let hover = m.hover;
    let offset = m.scroll[Page::Log.index()];

    c.text(
        "Click Copy on any dictation. Persistent disk history is opt-in.",
        &rect(dpi, 24, 122, CARD_W - 24, 144),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );

    let summary = rect(dpi, 24, 152, CARD_W - 24, 210);
    c.round(&summary, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.text(
        &format!(
            "Week: {} · {} wpm",
            count_word(view.weekly.total_words, "word"),
            view.weekly.avg_wpm
        ),
        &rect(dpi, 44, 160, 340, 184),
        f.body_bold.as_ref(),
        TEXT,
        Align::Left,
    );
    c.text(
        if view.history_enabled {
            "Saving history locally (opt-in)"
        } else {
            "Session only (nothing saved to disk)"
        },
        &rect(dpi, 44, 184, 380, 204),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );
    switch(
        c,
        &rect(dpi, 436, 166, 490, 192),
        view.history_enabled,
        hover == Some(Zone::HistoryPersist),
        dpi,
    );
    button(
        c,
        &rect(dpi, 504, 162, CARD_W - 36, 196),
        "Clear",
        f.small_bold.as_ref(),
        Kind::Quiet,
        hover == Some(Zone::HistoryClear),
        dpi,
    );

    if view.history.is_empty() {
        let empty = rect(dpi, 24, 224, CARD_W - 24, 310);
        c.round(&empty, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
        c.text(
            "No dictations yet",
            &rect(dpi, 44, 244, CARD_W - 44, 268),
            f.body_bold.as_ref(),
            TEXT,
            Align::Center,
        );
        c.text(
            &format!("Hold {} (or tap twice for Hands-Free) and speak.", view.chord),
            &rect(dpi, 44, 270, CARD_W - 44, 294),
            f.small.as_ref(),
            MUTED,
            Align::Center,
        );
        return;
    }

    let viewport = rect(dpi, 24, list_top(Page::Log), CARD_W - 24, list_bottom());
    let saved = c.clip(&viewport);
    for (i, entry) in view.history.iter().rev().enumerate() {
        let top = list_top(Page::Log) - offset + i as i32 * row_pitch(Page::Log);
        if top + row_height(Page::Log) <= list_top(Page::Log) || top >= list_bottom() {
            continue;
        }
        let box_ = rect(dpi, 24, top, CARD_W - 24, top + row_height(Page::Log));
        c.round(&box_, px(12, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
        c.circle(
            px(SHADOW + 38, dpi),
            px(SHADOW + top + 16, dpi),
            px(3, dpi).max(2),
            if entry.ok { GOOD } else { ACCENT },
        );
        let meta = format!(
            "{} · {} · {} · {}{}",
            entry.app_name,
            history::format_hhmm(entry.ts),
            entry.lang,
            entry.style.label(),
            if entry.ok { "" } else { " · Not typed" }
        );
        c.text(&meta, &rect(dpi, 48, top + 6, CARD_W - 116, top + 26), f.tiny.as_ref(), MUTED, Align::Left);
        let snippet: String = entry.final_text.chars().take(66).collect();
        c.text(
            &snippet,
            &rect(dpi, 40, top + 26, CARD_W - 116, top + 50),
            f.body.as_ref(),
            TEXT,
            Align::Left,
        );
        button(
            c,
            &rect(dpi, CARD_W - 24 - 78, top + 13, CARD_W - 24 - 14, top + 43),
            "Copy",
            f.small_bold.as_ref(),
            Kind::Quiet,
            hover == Some(Zone::HistoryCopy(i)),
            dpi,
        );
    }
    c.unclip(saved);
}

fn draw_smart(m: &Model, c: &Canvas, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let hover = m.hover;

    let top_card = rect(dpi, 24, 122, CARD_W - 24, 182);
    c.round(&top_card, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.text(
        "Convert English terms & names to Latin",
        &rect(dpi, 42, 130, 500, 154),
        f.body_bold.as_ref(),
        TEXT,
        Align::Left,
    );
    c.text(
        "GitHub, GPT, Opus, Skill… (100% offline, zero latency)",
        &rect(dpi, 42, 154, 500, 174),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );
    switch(
        c,
        &rect(dpi, 538, 138, 592, 164),
        view.latinize_english_terms,
        hover == Some(Zone::Latinize),
        dpi,
    );

    for (i, pack) in VOCAB_PACKS.iter().enumerate() {
        let y = 196 + i as i32 * 56;
        let row = rect(dpi, 24, y, CARD_W - 24, y + 50);
        c.round(&row, px(12, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
        c.text(
            &format!("{} ({} terms)", pack.name, pack.entries.len()),
            &rect(dpi, 42, y + 7, 510, y + 27),
            f.small_bold.as_ref(),
            TEXT,
            Align::Left,
        );
        c.text(
            pack.description,
            &rect(dpi, 42, y + 27, 510, y + 45),
            f.tiny.as_ref(),
            MUTED,
            Align::Left,
        );
        let on = view.enabled_vocab_packs.iter().any(|id| id == pack.id);
        switch(c, &rect(dpi, 538, y + 11, 592, y + 37), on, hover == Some(Zone::VocabPack(i)), dpi);
    }

    let st_card = rect(dpi, 24, 432, CARD_W - 24, 490);
    c.round(&st_card, px(12, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.text("Writing style", &rect(dpi, 42, 440, 420, 462), f.body_bold.as_ref(), TEXT, Align::Left);
    c.text(
        "As spoken / Clean (offline ZWNJ + packs) / Formal (AI when enabled)",
        &rect(dpi, 42, 462, 440, 482),
        f.tiny.as_ref(),
        MUTED,
        Align::Left,
    );
    button(
        c,
        &rect(dpi, 456, 444, CARD_W - 36, 478),
        view.default_style.label(),
        f.small_bold.as_ref(),
        Kind::Quiet,
        hover == Some(Zone::CycleStyle),
        dpi,
    );

    let lm_card = rect(dpi, 24, 502, CARD_W - 24, 560);
    c.round(&lm_card, px(12, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.text("Language mode", &rect(dpi, 42, 510, 420, 532), f.body_bold.as_ref(), TEXT, Align::Left);
    c.text(
        "Auto-detect via tinylid or lock to Persian / English",
        &rect(dpi, 42, 532, 440, 552),
        f.tiny.as_ref(),
        MUTED,
        Align::Left,
    );
    let lm_label = match view.lang_mode.to_ascii_lowercase().as_str() {
        "fa" => "Persian (fa)",
        "en" => "English (en)",
        _ => "Auto-detect",
    };
    button(
        c,
        &rect(dpi, 456, 514, CARD_W - 36, 548),
        lm_label,
        f.small_bold.as_ref(),
        Kind::Quiet,
        hover == Some(Zone::CycleLang),
        dpi,
    );
}

fn draw_ai(m: &Model, c: &Canvas, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let hover = m.hover;
    let ai = &view.ai_polish;

    // Top Enable card
    let top_card = rect(dpi, 24, 122, CARD_W - 24, 192);
    c.round(&top_card, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.circle(
        px(SHADOW + 42, dpi),
        px(SHADOW + 146, dpi),
        px(5, dpi).max(3),
        if ai.enabled { GOOD } else { MUTED },
    );
    c.text(
        if ai.enabled {
            "Custom AI Polish is Enabled"
        } else {
            "Optional Custom AI Polish (Off · 100% Offline)"
        },
        &rect(dpi, 56, 134, 510, 158),
        f.body_bold.as_ref(),
        TEXT,
        Align::Left,
    );
    c.text(
        "Connect any custom OpenAI-compatible Base URL + API Key, or local Ollama",
        &rect(dpi, 42, 160, 515, 182),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );
    switch(c, &rect(dpi, 538, 144, 592, 170), ai.enabled, hover == Some(Zone::AiToggle), dpi);

    // Scope card
    let scope_card = rect(dpi, 24, 204, CARD_W - 24, 264);
    c.round(&scope_card, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.text(
        "Also enhance Clean style",
        &rect(dpi, 42, 212, 500, 234),
        f.body_bold.as_ref(),
        TEXT,
        Align::Left,
    );
    c.text(
        "When off, only Formal style calls your custom AI endpoint",
        &rect(dpi, 42, 236, 510, 256),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );
    switch(
        c,
        &rect(dpi, 538, 221, 592, 247),
        ai.enhance_clean,
        hover == Some(Zone::AiEnhanceClean),
        dpi,
    );

    // Current Custom API configuration card
    let cfg_card = rect(dpi, 24, 276, CARD_W - 24, 434);
    c.round(&cfg_card, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.text(
        "CUSTOM API ENDPOINT & CREDENTIALS",
        &rect(dpi, 42, 286, 560, 304),
        f.tiny.as_ref(),
        ACCENT,
        Align::Left,
    );
    let mode_txt = match ai.provider {
        AiProvider::OpenAiCompat => "Custom OpenAI-Compatible API (HTTPS)",
        AiProvider::Ollama => "Local Server (Ollama / LM Studio / 127.0.0.1)",
    };
    let ep_show: String = if ai.endpoint.trim().is_empty() {
        String::from("(not set)")
    } else {
        ai.endpoint.chars().take(58).collect()
    };
    let model_show = if ai.model.trim().is_empty() { "(not set)" } else { ai.model.as_str() };
    let (key_txt, key_col) = if view.ai_has_saved_key {
        (String::from("Saved securely in Windows Credential Manager"), GOOD)
    } else if !ai.api_key_env.trim().is_empty() {
        (format!("Using environment variable: {}", ai.api_key_env), TEXT)
    } else {
        (String::from("Not set (optional for local Ollama)"), MUTED)
    };

    c.text("Mode", &rect(dpi, 42, 312, 130, 334), f.small_bold.as_ref(), MUTED, Align::Left);
    c.text(mode_txt, &rect(dpi, 136, 312, CARD_W - 40, 334), f.small.as_ref(), TEXT, Align::Left);
    c.text("Base URL", &rect(dpi, 42, 340, 130, 362), f.small_bold.as_ref(), MUTED, Align::Left);
    c.text(&ep_show, &rect(dpi, 136, 340, CARD_W - 40, 362), f.small.as_ref(), TEXT, Align::Left);
    c.text("Model", &rect(dpi, 42, 368, 130, 390), f.small_bold.as_ref(), MUTED, Align::Left);
    c.text(model_show, &rect(dpi, 136, 368, CARD_W - 40, 390), f.small.as_ref(), TEXT, Align::Left);
    c.text("API Key", &rect(dpi, 42, 396, 130, 418), f.small_bold.as_ref(), MUTED, Align::Left);
    c.text(&key_txt, &rect(dpi, 136, 396, CARD_W - 40, 418), f.small.as_ref(), key_col, Align::Left);

    // Buttons: Configure Custom API... + Test Connection
    button(
        c,
        &rect(dpi, 24, 448, 236, 486),
        "Configure Custom API…",
        f.small_bold.as_ref(),
        Kind::Primary,
        hover == Some(Zone::AiConfigure),
        dpi,
    );
    button(
        c,
        &rect(dpi, 248, 448, 404, 486),
        "Test Connection",
        f.small_bold.as_ref(),
        Kind::Quiet,
        hover == Some(Zone::AiTest),
        dpi,
    );

    let status_txt = view
        .ai_test_status
        .as_deref()
        .unwrap_or("Click Configure Custom API… to enter any Base URL, Model, and API Key.");
    let status_col = if status_txt.starts_with("OK:") {
        GOOD
    } else if status_txt.starts_with("Error:") {
        WARN
    } else {
        MUTED
    };
    c.text(status_txt, &rect(dpi, 24, 498, CARD_W - 24, 536), f.small.as_ref(), status_col, Align::Left);

    // Privacy card
    let priv_card = rect(dpi, 24, 548, CARD_W - 24, 646);
    c.round(&priv_card, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.text("PRIVACY & SECURITY", &rect(dpi, 42, 558, 300, 576), f.tiny.as_ref(), ACCENT, Align::Left);
    c.text(
        "Your API key is encrypted in Windows Credential Manager — never stored in config.json.",
        &rect(dpi, 42, 580, CARD_W - 40, 600),
        f.small.as_ref(),
        TEXT,
        Align::Left,
    );
    c.text(
        "Strict 3.5 s timeout with automatic offline Clean fallback. Remote APIs require HTTPS.",
        &rect(dpi, 42, 604, CARD_W - 40, 626),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );
}

fn draw_languages(m: &Model, c: &Canvas, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let hover = m.hover;
    let offset = m.scroll[Page::Languages.index()];

    c.text(
        "The language is found in your voice. Add the ones you speak.",
        &rect(dpi, 24, 122, CARD_W - 24, 144),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );

    let viewport = rect(dpi, 24, list_top(Page::Languages), CARD_W - 24, list_bottom());
    let saved = c.clip(&viewport);
    for (i, pack) in langs::PACKS.iter().enumerate() {
        let top = list_top(Page::Languages) - offset + i as i32 * row_pitch(Page::Languages);
        if top + row_height(Page::Languages) <= list_top(Page::Languages) || top >= list_bottom() {
            continue;
        }
        let row = rect(dpi, 24, top, CARD_W - 24, top + row_height(Page::Languages) - 6);
        let installed = view.installed.iter().any(|file| file == pack.file);
        let downloading = view.download.as_ref().is_some_and(|(file, _, _)| file == pack.file);
        let on = hover == Some(Zone::Pack(i)) && !installed;
        c.round(
            &row,
            px(14, dpi) as f32,
            Some(if on { CARD_HI } else { CARD }),
            Some((LINE, hair(dpi))),
        );
        c.text(
            pack.name,
            &rect(dpi, 44, top + 4, CARD_W - 150, top + 30),
            f.body_bold.as_ref(),
            TEXT,
            Align::Left,
        );
        let subtitle = if downloading {
            match view.download.as_ref() {
                Some((_, got, total)) if *total > 0 => {
                    format!("{} of {} MB", got / 1_000_000, (total / 1_000_000).max(1))
                }
                _ => String::from("Downloading…"),
            }
        } else if installed {
            String::from("Installed — ready to use")
        } else {
            format!(
                "{} · {} MB",
                pack.langs.iter().map(|l| langs::label(l)).collect::<Vec<_>>().join(", "),
                pack.mb
            )
        };
        c.text(
            &subtitle,
            &rect(dpi, 44, top + 28, CARD_W - 150, top + 52),
            f.small.as_ref(),
            if installed { GOOD } else { MUTED },
            Align::Left,
        );

        let button_rect = rect(dpi, CARD_W - 24 - 96, top + 15, CARD_W - 24 - 16, top + 45);
        if let Some((_, got, total)) = view.download.as_ref().filter(|(file, _, _)| file == pack.file) {
            let pct = if *total > 0 {
                (*got as f64 / *total as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            c.round(&button_rect, px(9, dpi) as f32, Some(CARD_HI), Some((LINE, hair(dpi))));
            let track = rect(
                dpi,
                CARD_W - 24 - 88,
                top + 39,
                CARD_W - 24 - 24,
                top + 41,
            );
            c.round(&track, hair(dpi), Some(LINE), None);
            let mut done = track;
            done.right = track.left + ((track.right - track.left) as f64 * pct) as i32;
            if done.right > done.left {
                c.round(&done, hair(dpi), Some(ACCENT), None);
            }
            c.text(
                &format!("{}%", (pct * 100.0) as i32),
                &button_rect,
                f.small_bold.as_ref(),
                TEXT,
                Align::Center,
            );
        } else if installed {
            c.text("Added", &button_rect, f.small_bold.as_ref(), GOOD, Align::Center);
        } else {
            button(
                c,
                &button_rect,
                "Download",
                f.small_bold.as_ref(),
                Kind::Primary,
                on,
                dpi,
            );
        }
    }
    c.unclip(saved);
}

fn switch(c: &Canvas, rc: &RECT, on: bool, hover: bool, dpi: i32) {
    let radius = (rc.bottom - rc.top) as f32 / 2.0;
    let track = if on {
        if hover { lighten(ACCENT, 20) } else { ACCENT }
    } else if hover {
        lighten(CARD_HI, 10)
    } else {
        CARD_HI
    };
    c.round(rc, radius, Some(track), Some((if on { ACCENT } else { LINE }, hair(dpi))));
    let knob = (px(4, dpi)).max(2);
    let cy = (rc.top + rc.bottom) / 2;
    let cx = if on { rc.right - radius as i32 } else { rc.left + radius as i32 };
    c.circle(cx, cy, (radius as i32) - knob, if on { ON_ACCENT } else { MUTED });
}

fn button(
    c: &Canvas,
    rc: &RECT,
    label: &str,
    font: Option<&Font>,
    kind: Kind,
    hover: bool,
    dpi: i32,
) {
    let radius = px(9, dpi) as f32;
    match kind {
        Kind::Primary => {
            let fill = if hover { lighten(ACCENT, 18) } else { ACCENT };
            c.round(rc, radius, Some(fill), None);
            c.text(label, rc, font, ON_ACCENT, Align::Center);
        }
        Kind::Quiet => {
            let fill = if hover { CARD_HI } else { CARD };
            c.round(rc, radius, Some(fill), Some((LINE, hair(dpi))));
            c.text(label, rc, font, TEXT, Align::Center);
        }
        Kind::Ghost => {
            if hover {
                c.round(rc, radius, Some(CARD_HI), None);
            }
            c.text(label, rc, font, if hover { TEXT } else { MUTED }, Align::Center);
        }
    }
}

fn count_word(count: usize, word: &str) -> String {
    if count == 1 {
        format!("1 {word}")
    } else {
        format!("{count} {word}s")
    }
}
