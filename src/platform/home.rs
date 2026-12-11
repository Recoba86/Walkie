// SPDX-License-Identifier: GPL-3.0-or-later
//
// The Walkie window: the app's face.
//
// The application is a background service — a keyboard hook, a microphone and a
// tray icon — but a service with no face leaves a person with a black console and
// four options to remember. This window is that face: whether it is ready, the
// shortcut, the languages it can write, what it did last, and how long it took.
//
// It is drawn by hand, not a dialog: the project has no widget library and no
// webview, and a small window with a known layout does not need one. Every
// surface is a rounded GDI+ rectangle in the logo's colours (warm near-black,
// warm white, one orange), the type is the Windows 11 system face with Segoe UI
// behind it, and the whole picture — shadow, corners and text — is one
// premultiplied bitmap, so nothing in it is aliased. Scaled by the screen DPI,
// never by a fixed pixel size.
//
// Three pages live in one window. Home is the state of the app; Log is what it
// has done, in words a person can read without knowing what a millisecond is;
// Languages is the list of model packs with a download button each. Switching is
// local to the window, so no click needs the main loop to answer before the
// screen changes.
//
// Nothing here reads the config or touches the microphone: a click becomes a
// `Cmd` on the application channel, and state arrives as a `View` written by the
// main loop. That is why a download or a language switch can never leave the
// window showing something the app is not doing.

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

use crate::app::{Cmd, Event};
use crate::langs;
use crate::platform::icon;
use crate::platform::png;
use crate::platform::surface::{Align, Canvas, Families, Font, Picture};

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
const CARD_W: i32 = 560;
const CARD_H: i32 = 640;
const SHADOW: i32 = 22;
const W: i32 = CARD_W + SHADOW * 2;
const H: i32 = CARD_H + SHADOW * 2;

// The logo's palette: warm near-black, warm white, one orange (COLORREF is
// 0x00BBGGRR, so these read blue-green-red).
const BG: u32 = 0x0015_1314;
const CARD: u32 = 0x001C_1A1D;
const CARD_HI: u32 = 0x0026_2228;
const LINE: u32 = 0x0031_2C32;
const TEXT: u32 = 0x00F3_F0EB;
const MUTED: u32 = 0x009C_969E;
const ACCENT: u32 = 0x002F_7AFF;
const ON_ACCENT: u32 = 0x0009_1018;
const GOOD: u32 = 0x005F_9A6E;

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
    pub autostart: bool,
    /// The detector model is on disk, so the language is picked from the audio.
    pub detecting: bool,
    /// Pack files that can be loaded right now.
    pub installed: Vec<String>,
    /// The pack being downloaded: file, bytes so far, total (0 when unknown).
    pub download: Option<(String, u64, u64)>,
    /// What Walkie has written this session, newest last.
    pub log: Vec<LogRow>,
}

/// One phrase in the log, in the words the window shows. No jargon: "spoke 3.2 s,
/// wrote it in 1.4 s" is what a person wants to know, not a decode latency.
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
            autostart: false,
            detecting: false,
            installed: Vec::new(),
            download: None,
            log: Vec::new(),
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
            return String::from("No language yet — add one below");
        }
        let names = langs::list_label(&codes);
        if self.detecting {
            format!("{names} — detected from your voice")
        } else {
            names
        }
    }

    /// How many phrases, how many words, and the average wait: one sentence the
    /// log page can put at its top.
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

/// Add one phrase to the log, newest last, keeping the last 40 so a long session
/// cannot grow the window's memory without limit.
pub fn add_log(row: LogRow) {
    update(move |view| {
        view.log.push(row);
        let extra = view.log.len().saturating_sub(40);
        if extra > 0 {
            view.log.drain(..extra);
        }
    });
}

/// Bring the window forward from another thread, on the language list. Used by
/// the tray, where "Languages…" must open that page and not the home page.
pub fn open_languages() {
    let hwnd = HWND.load(Ordering::Relaxed);
    if hwnd == 0 {
        return;
    }
    unsafe {
        PostMessageW(hwnd as HWND, WM_HOME_OPEN, Page::Languages.index(), 0);
    }
}

/// The window on screen, for a thread that wants to bring it forward.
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

    /// Close the window and end its thread (application exit).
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
        windows_sys::Win32::Graphics::Gdi::GetDeviceCaps(hdc, windows_sys::Win32::Graphics::Gdi::LOGPIXELSY as i32)
    };
    unsafe { windows_sys::Win32::Graphics::Gdi::ReleaseDC(std::ptr::null_mut(), hdc) };
    if dpi <= 0 { 96 } else { dpi }
}

/// The type sizes the window uses. One place, so the rhythm of the page is a
/// property of the design and not of each call site.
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
            heading: families.font(size(14.5), true, true),
            body: families.font(size(13.5), false, false),
            body_bold: families.font(size(13.5), true, false),
            small: families.font(size(12.0), false, false),
            small_bold: families.font(size(12.0), true, false),
            tiny: families.font(size(11.0), false, false),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Home,
    Log,
    Languages,
}

impl Page {
    fn index(self) -> usize {
        match self {
            Page::Home => 0,
            Page::Log => 1,
            Page::Languages => 2,
        }
    }

    fn from_index(index: usize) -> Page {
        match index {
            1 => Page::Log,
            2 => Page::Languages,
            _ => Page::Home,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Page::Home => "Home",
            Page::Log => "Log",
            Page::Languages => "Languages",
        }
    }
}

/// One clickable thing. Painting and hit testing both ask `zones`, so a button
/// cannot be drawn somewhere it cannot be clicked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Zone {
    Close,
    Tab(Page),
    /// The short way to the language list from the home page.
    Add,
    Live,
    Start,
    Settings,
    Quit,
    Pack(usize),
}

struct Model {
    tx: Sender<Event>,
    dpi: i32,
    fonts: Fonts,
    logo: Option<Picture>,
    page: Page,
    /// Scroll offset per page (`Page::index`), so leaving a list and coming back
    /// does not jump to the top.
    scroll: [i32; 3],
    hover: Option<Zone>,
    /// The mouse is down on this zone: pressed feedback, and the click fires on
    /// release inside the same zone.
    pressed: Option<Zone>,
    /// Whether `TrackMouseEvent(TME_LEAVE)` is currently armed.
    tracking: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The one action on a page.
    Primary,
    /// A normal button on the card's background.
    Quiet,
    /// Text that acts as a button, with no box until the pointer is on it.
    Ghost,
}

// ---------------------------------------------------------------------------
// Layout: every number in the design, in card coordinates
// ---------------------------------------------------------------------------

/// A rectangle in card coordinates, as screen pixels.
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
    let x = 24 + page.index() as i32 * 104;
    rect(dpi, x, 76, x + 96, 110)
}

fn list_top(page: Page) -> i32 {
    match page {
        Page::Home => 122,
        Page::Log => 214,
        Page::Languages => 152,
    }
}

fn list_bottom() -> i32 {
    540
}

fn row_pitch(page: Page) -> i32 {
    match page {
        Page::Home => 0,
        Page::Log => 60,
        Page::Languages => 70,
    }
}

fn row_height(page: Page) -> i32 {
    match page {
        _ if page == Page::Log => 54,
        _ => 64,
    }
}

fn max_scroll(m: &Model, view: &View) -> i32 {
    let rows = match m.page {
        Page::Log => view.log.len() as i32,
        Page::Languages => langs::PACKS.len() as i32,
        Page::Home => 0,
    };
    (rows * row_pitch(m.page) - (list_bottom() - list_top(m.page))).max(0)
}

/// The zones of the page on screen, in the order they are drawn.
fn zones(m: &Model, _view: &View) -> Vec<(Zone, RECT)> {
    zones_for(m.page, m.scroll, m.dpi)
}

fn zones_for(page: Page, scroll: [i32; 3], dpi: i32) -> Vec<(Zone, RECT)> {
    let offset = scroll[page.index()];
    let mut out = Vec::with_capacity(langs::PACKS.len() + 10);
    out.push((Zone::Close, rect(dpi, CARD_W - 56, 16, CARD_W - 24, 48)));
    for p in [Page::Home, Page::Log, Page::Languages] {
        out.push((Zone::Tab(p), tab_rect(dpi, p)));
    }
    match page {
        Page::Home => {
            out.push((Zone::Live, rect(dpi, 458, 243, 512, 269)));
            out.push((Zone::Start, rect(dpi, 458, 313, 512, 339)));
            out.push((Zone::Add, rect(dpi, CARD_W - 24 - 92, 376, CARD_W - 24 - 16, 410)));
            out.push((Zone::Settings, rect(dpi, 24, 552, 150, 588)));
            out.push((Zone::Quit, rect(dpi, 158, 552, 246, 588)));
        }
        Page::Languages => {
            let vp_top = list_top(Page::Languages);
            let vp_bot = list_bottom();
            for i in 0..langs::PACKS.len() {
                let top = vp_top - offset + i as i32 * row_pitch(Page::Languages);
                // Clamp the button hitbox to the clipped viewport so scrolled-off
                // rows cannot be clicked in blank space outside the list.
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
        Page::Log => {}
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
        let y = (GetSystemMetrics(SM_CYSCREEN) - height) / 3;
        let title = wide("Walkie");
        // WS_POPUP: the whole frame is the design, and the window is dragged by its
        // header through WM_NCHITTEST. WS_EX_LAYERED: the picture is presented with
        // per-pixel transparency, which is what makes the card's own corners as
        // smooth as the corners inside it.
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
            scroll: [0; 3],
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
        // The picture is drawn before the window appears, so there is no grey flash
        // of an empty window on start-up.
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
        // Everything is in the presented picture, so the class brush must never
        // show through.
        WM_ERASEBKGND => 1,
        // Alt+F4 or Taskbar "Close window" hides to the tray instead of killing
        // the home thread; only WM_HOME_QUIT destroys the window.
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
                // The header is the window's handle: drag it like a title bar.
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
            unsafe { ReleaseCapture() };
            let point = point_of(lparam);
            let hide_after = {
                let m = unsafe { &mut *raw };
                if let Some(zone) = m.pressed.take() {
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
                if m.page == Page::Home {
                    return 0;
                }
                // The wheel delta is in the high word, signed; scroll offsets are
                // stored in DIPs so the step stays in DIPs too.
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
                // Safe: this pointer came from `Box::into_raw`, and the window has
                // no messages left that could use it.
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

/// Do what the click means: a page switch here, a command on the app channel.
/// Returns `true` when the caller should hide the window after dropping `&mut Model`.
fn act(m: &mut Model, zone: Zone) -> bool {
    let send = |cmd: Cmd| {
        let _ = m.tx.send(Event::Cmd(cmd));
    };
    match zone {
        Zone::Close => return true,
        Zone::Tab(page) => {
            m.page = page;
        }
        Zone::Add => {
            m.page = Page::Languages;
        }
        Zone::Live => send(Cmd::ToggleLive),
        Zone::Start => send(Cmd::ToggleAutostart),
        Zone::Settings => send(Cmd::OpenSettings),
        Zone::Quit => send(Cmd::Quit),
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

    match Canvas::new(rc.right.max(1), rc.bottom.max(1)) {
        Some(canvas) => {
            canvas.clear();
            let view = {
                let v = lock_view();
                v.clone()
            };
            draw(m, &canvas, &view);
            canvas.present(hwnd);
        }
        // No GDI+: the window stays blank rather than drawing something wrong, and
        // the reason is written down once by `present`.
        None => {}
    }
}

fn draw(m: &Model, c: &Canvas, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let hover = m.hover;
    let pressed = m.pressed;

    let shell = card(dpi);
    // The shadow, then the card itself: one picture, no system frame.
    c.shadow(&shell, px(18, dpi) as f32, px(16, dpi), 120);
    c.round(&shell, px(18, dpi) as f32, Some(BG), Some((LINE, hair(dpi))));

    // Header: the mark, the name, and the one sentence that explains the app.
    if let Some(logo) = &m.logo {
        c.image(logo, &rect(dpi, 24, 18, 24 + 36, 18 + 36));
    }
    c.text("Walkie", &rect(dpi, 70, 10, 380, 40), f.title.as_ref(), TEXT, Align::Left);
    c.text(
        "Speak, and the words appear where you type.",
        &rect(dpi, 70, 36, CARD_W - 80, 60),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );

    // Close: a glyph in a quiet box that only appears under the pointer.
    let close = rect(dpi, CARD_W - 56, 16, CARD_W - 24, 48);
    let close_on = hover == Some(Zone::Close);
    if close_on || pressed == Some(Zone::Close) {
        c.round(&close, px(8, dpi) as f32, Some(CARD_HI), None);
    }
    c.text("×", &close, f.heading.as_ref(), if close_on { TEXT } else { MUTED }, Align::Center);

    // Tabs.
    for page in [Page::Home, Page::Log, Page::Languages] {
        let rc = tab_rect(dpi, page);
        let selected = m.page == page;
        if selected {
            c.round(&rc, px(9, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
        } else if hover == Some(Zone::Tab(page)) {
            c.round(&rc, px(9, dpi) as f32, Some(CARD), None);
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
        Page::Languages => draw_languages(m, c, view),
    }
}

fn draw_home(m: &Model, c: &Canvas, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let hover = m.hover;

    // Status: whether the app is listening, and one line of what it is doing.
    let status = rect(dpi, 24, 122, CARD_W - 24, 218);
    c.round(&status, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    let listening = view.status.starts_with("Listening");
    c.circle(
        px(SHADOW + 48, dpi),
        px(SHADOW + 158, dpi),
        px(5, dpi).max(3),
        if listening { ACCENT } else { GOOD },
    );
    c.text(&view.status, &rect(dpi, 64, 136, CARD_W - 48, 164), f.heading.as_ref(), TEXT, Align::Left);
    c.text(&view.detail, &rect(dpi, 64, 162, CARD_W - 48, 190), f.small.as_ref(), MUTED, Align::Left);

    // Switches, on one card split by a hairline.
    let rows = rect(dpi, 24, 230, CARD_W - 24, 352);
    c.round(&rows, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.round(&rect(dpi, 44, 291, CARD_W - 44, 292), 1.0, Some(LINE), None);
    c.text("Live preview", &rect(dpi, 44, 240, 340, 264), f.body_bold.as_ref(), TEXT, Align::Left);
    c.text(
        "Show the words while I speak",
        &rect(dpi, 44, 262, 380, 282),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );
    c.text("Start with Windows", &rect(dpi, 44, 310, 340, 334), f.body_bold.as_ref(), TEXT, Align::Left);
    c.text(
        "Ready as soon as you sign in",
        &rect(dpi, 44, 332, 380, 350),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );
    switch(c, &rect(dpi, 458, 243, 512, 269), view.live, hover == Some(Zone::Live), dpi);
    switch(c, &rect(dpi, 458, 313, 512, 339), view.autostart, hover == Some(Zone::Start), dpi);

    // Language: what the app can write.
    let lang = rect(dpi, 24, 364, CARD_W - 24, 440);
    c.round(&lang, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.text(
        "Language",
        &rect(dpi, 44, 372, 200, 390),
        f.tiny.as_ref(),
        MUTED,
        Align::Left,
    );
    c.text(
        &view.language_line(),
        &rect(dpi, 44, 390, CARD_W - 44, 416),
        f.body.as_ref(),
        TEXT,
        Align::Left,
    );
    button(
        c,
        &rect(dpi, CARD_W - 24 - 92, 376, CARD_W - 24 - 16, 410),
        "Add…",
        f.small_bold.as_ref(),
        Kind::Ghost,
        hover == Some(Zone::Add),
        dpi,
    );

    // The last phrase, in one plain line: what was said and how long it took.
    let last = rect(dpi, 24, 452, CARD_W - 24, 540);
    c.round(&last, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.text("Last phrase", &rect(dpi, 44, 460, 220, 478), f.tiny.as_ref(), MUTED, Align::Left);
    match view.log.last() {
        Some(row) => {
            c.text(
                &format!("{} · {} · written in {}", row.lang, count_word(row.words, "word"), seconds(row.wrote_ms)),
                &rect(dpi, 44, 478, CARD_W - 44, 504),
                f.body.as_ref(),
                TEXT,
                Align::Left,
            );
            c.text(
                &format!("You spoke for {}", seconds(row.spoke_s * 1000.0)),
                &rect(dpi, 44, 502, CARD_W - 44, 526),
                f.small.as_ref(),
                MUTED,
                Align::Left,
            );
        }
        None => {
            c.text(
                "Nothing yet.",
                &rect(dpi, 44, 478, CARD_W - 44, 504),
                f.body.as_ref(),
                TEXT,
                Align::Left,
            );
            c.text(
                &format!("Hold {} and say a sentence.", view.chord),
                &rect(dpi, 44, 502, CARD_W - 44, 526),
                f.small.as_ref(),
                MUTED,
                Align::Left,
            );
        }
    }

    // Footer.
    button(
        c,
        &rect(dpi, 24, 552, 150, 588),
        "Settings…",
        f.small_bold.as_ref(),
        Kind::Quiet,
        hover == Some(Zone::Settings),
        dpi,
    );
    button(
        c,
        &rect(dpi, 158, 552, 246, 588),
        "Quit",
        f.small.as_ref(),
        Kind::Ghost,
        hover == Some(Zone::Quit),
        dpi,
    );
    c.text(
        &format!("Shortcut  {}", view.chord),
        &rect(dpi, 300, 552, CARD_W - 24, 588),
        f.small.as_ref(),
        MUTED,
        Align::Right,
    );
    c.text(
        "Speech stays on this computer.",
        &rect(dpi, 24, 598, CARD_W - 24, 618),
        f.tiny.as_ref(),
        MUTED,
        Align::Left,
    );
}

fn draw_log(m: &Model, c: &Canvas, view: &View) {
    let dpi = m.dpi;
    let f = &m.fonts;
    let offset = m.scroll[Page::Log.index()];

    c.text(
        "Each phrase, and how long Walkie took to write it.",
        &rect(dpi, 24, 122, CARD_W - 24, 144),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );

    let (phrases, words, average) = view.summary();
    let summary = rect(dpi, 24, 152, CARD_W - 24, 206);
    c.round(&summary, px(14, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
    c.text(
        &format!("{} · {} · {} average", count_word(phrases, "phrase"), count_word(words, "word"), seconds(average)),
        &rect(dpi, 44, 160, CARD_W - 44, 184),
        f.body_bold.as_ref(),
        TEXT,
        Align::Left,
    );
    c.text(
        if phrases == 0 {
            "Nothing logged yet — the first phrase appears here."
        } else {
            "From speaking to the last word in your document."
        },
        &rect(dpi, 44, 182, CARD_W - 44, 202),
        f.small.as_ref(),
        MUTED,
        Align::Left,
    );

    if view.log.is_empty() {
        return;
    }

    // The list, clipped to its viewport: a scrolled row must not draw over the
    // header or the footer.
    let viewport = rect(dpi, 24, list_top(Page::Log), CARD_W - 24, list_bottom());
    let saved = c.clip(&viewport);
    // Newest first: the last thing said is what a person looks for.
    for (i, row) in view.log.iter().rev().enumerate() {
        let top = list_top(Page::Log) - offset + i as i32 * row_pitch(Page::Log);
        if top + row_height(Page::Log) <= list_top(Page::Log) || top >= list_bottom() {
            continue;
        }
        let box_ = rect(dpi, 24, top, CARD_W - 24, top + row_height(Page::Log));
        c.round(&box_, px(12, dpi) as f32, Some(CARD), Some((LINE, hair(dpi))));
        c.text(
            &row.lang,
            &rect(dpi, 44, top + 6, 240, top + 28),
            f.body_bold.as_ref(),
            TEXT,
            Align::Left,
        );
        c.text(
            &format!("{} · you spoke for {}", count_word(row.words, "word"), seconds(row.spoke_s * 1000.0)),
            &rect(dpi, 44, top + 26, 380, top + 48),
            f.small.as_ref(),
            MUTED,
            Align::Left,
        );
        if row.ok {
            c.text(
                &seconds(row.wrote_ms),
                &rect(dpi, 400, top + 6, CARD_W - 44, top + 28),
                f.body_bold.as_ref(),
                ACCENT,
                Align::Right,
            );
            c.text(
                "to write",
                &rect(dpi, 400, top + 26, CARD_W - 44, top + 48),
                f.small.as_ref(),
                MUTED,
                Align::Right,
            );
        } else {
            c.text(
                "Not typed",
                &rect(dpi, 340, top + 6, CARD_W - 44, top + 28),
                f.body_bold.as_ref(),
                0x004D_55E5,
                Align::Right,
            );
            c.text(
                "the window refused the text",
                &rect(dpi, 300, top + 26, CARD_W - 44, top + 48),
                f.small.as_ref(),
                MUTED,
                Align::Right,
            );
        }
    }
    c.unclip(saved);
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

/// A switch: the track, then the knob, which moves to the right when it is on.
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

/// "12 words", "1 word", "0 words".
fn count_word(count: usize, word: &str) -> String {
    if count == 1 {
        format!("1 {word}")
    } else {
        format!("{count} {word}s")
    }
}

/// A duration in words, not in milliseconds: "0.8 s" or "1.4 s".
fn seconds(ms: f64) -> String {
    format!("{:.1} s", ms / 1000.0)
}
