// SPDX-License-Identifier: GPL-3.0-or-later
//
// The recording indicator: a small always-on-top pill near the bottom of the
// screen that says the microphone is open, from the moment the chord goes down
// until the chord is released.
//
// Why it exists next to the live preview card: the card only appears when the
// engine has heard something, which can take a second or two, and in the
// `release` mode it never appears at all. Without this pill a hold gives no sign
// that anything happened until the text lands, so a chord that did not register
// and a chord that is recording look the same.
//
// It is created with `WS_EX_NOACTIVATE` for the same reason the card is: showing
// it must not take focus, or the text would be typed into nothing. It sits below
// the card's `BOTTOM_GAP`, so the two never overlap.
//
// The pill shows the change from sound to text instead of only saying "Listening":
// five bars move with the level of the microphone, and as soon as the engine has
// words, the bars go orange and a line grows under them with the count. That is
// the whole idea of the app in one small picture — a voice on the left becoming
// words on the right — and it is drawn, not animated by Windows, so it stays
// smooth at any scale.
//
// The picture is a 32-bit premultiplied bitmap handed to Windows whole
// (`UpdateLayeredWindow`), so the pill's own edge is anti-aliased over whatever is
// behind it.
//
// The window owns a thread with a message pump, like the tray and the card: the
// thread that decodes an utterance must not also be the thread that answers
// painting.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    HWND_TOPMOST, KillTimer, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SPI_GETWORKAREA, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, SendMessageW,
    SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, WM_DESTROY,
    WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::platform::icon;
use crate::platform::surface::{Align, Canvas, Families, Font};

const CLASS_NAME: &str = "Walkie.Indicator";

/// Our messages on the pill's window.
const WM_INDICATOR_QUIT: u32 = 0x8000 + 5;
const WM_INDICATOR_SHOW: u32 = 0x8000 + 6;
const WM_INDICATOR_HIDE: u32 = 0x8000 + 7;

/// The timer that moves the bars. 30 frames a second is enough for a level meter
/// and leaves the message queue almost idle.
const TICK_MS: u32 = 33;
const TIMER_ID: usize = 1;

/// The pill's size, in device-independent pixels, plus room for its soft shadow.
const WIDTH: i32 = 250;
const HEIGHT: i32 = 56;
const SHADOW: i32 = 8;
const WIN_W: i32 = WIDTH + SHADOW * 2;
const WIN_H: i32 = HEIGHT + SHADOW * 2;
/// Clear of the taskbar. The preview card sits above this, at its own gap.
const BOTTOM_GAP: i32 = 40;

const BG: u32 = 0x0024_1811; // COLORREF 0x00BBGGRR: Walkie deep slate
const FG: u32 = 0x00FA_F7F4;
const MUTED: u32 = 0x00B8_A394;
const ACCENT: u32 = 0x00A6_B814; // Walkie Studio Teal (#14B8A6)
const DOT: u32 = 0x005E_C522; // Semantic Emerald Green

static VISIBLE: AtomicBool = AtomicBool::new(false);
/// The last level the microphone reported, as `f32` bits.
static LEVEL: AtomicU32 = AtomicU32::new(0);
/// The level the bars are drawn at, smoothed so a single loud sample does not make
/// them jump. Only the window thread writes it.
static SHOWN: AtomicU32 = AtomicU32::new(0);
/// Words the engine has heard in this hold.
static WORDS: AtomicUsize = AtomicUsize::new(0);
/// Active language badge (`AUTO`, `FA`, `EN`, ...) displayed on the recording pill.
static LANG_BADGE: Mutex<String> = Mutex::new(String::new());
static NOTICE: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);

impl Indicator {
    /// Update the language badge shown on the recording pill (`AUTO`, `FA`, `EN`, ...).
    pub fn set_lang_badge(&self, code: &str) {
        if let Ok(mut g) = LANG_BADGE.lock() {
            *g = crate::translation::compact_badge(code);
        }
    }
}

pub struct Indicator {
    hwnd: HWND,
    handle: Option<JoinHandle<()>>,
}

impl Indicator {
    /// Put the pill on screen. Called on key-down, so it must be cheap and must
    /// never take focus.
    pub fn show(&self) {
        *NOTICE.lock().unwrap_or_else(|error| error.into_inner()) = None;
        self.display();
    }

    pub fn show_profile(&self, label: String) {
        *NOTICE.lock().unwrap_or_else(|error| error.into_inner()) = Some((label, std::time::Instant::now()));
        self.display();
    }

    fn display(&self) {
        WORDS.store(0, Ordering::Relaxed);
        LEVEL.store(0, Ordering::Relaxed);
        if VISIBLE.swap(true, Ordering::Relaxed) {
            return;
        }
        // Synchronous on purpose: the pill must be on screen before the first word
        // could be heard, and the window thread is idle at this point.
        unsafe { SendMessageW(self.hwnd, WM_INDICATOR_SHOW, 0, 0) };
    }

    /// Take the pill down. Called when the recording ends, before the text is
    /// typed: it must not sit over the line the words go into.
    pub fn hide(&self) {
        *NOTICE.lock().unwrap_or_else(|error| error.into_inner()) = None;
        if !VISIBLE.swap(false, Ordering::Relaxed) {
            return;
        }
        unsafe { SendMessageW(self.hwnd, WM_INDICATOR_HIDE, 0, 0) };
    }

    /// The loudest sample of the last audio block, 0..1. Called many times a
    /// second, so it only stores a number.
    pub fn level(&self, peak: f32) {
        LEVEL.store(peak.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    /// How many words the engine has heard so far, so the bars can turn into an
    /// orange line and the label can count.
    pub fn words(&self, count: usize) {
        WORDS.store(count, Ordering::Relaxed);
    }

    pub fn quit(mut self) {
        unsafe { PostMessageW(self.hwnd, WM_INDICATOR_QUIT, 0, 0) };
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

/// The usable desktop, without the taskbar.
fn work_area() -> RECT {
    let mut work = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work) as *mut RECT as *mut core::ffi::c_void, 0)
    };
    if ok == 0 {
        return RECT { left: 0, top: 0, right: 1280, bottom: 800 };
    }
    work
}

struct Model {
    hwnd: HWND,
    dpi: i32,
    label: Option<Font>,
    small: Option<Font>,
}

pub fn spawn() -> Result<Indicator, String> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, String>>();
    let handle = thread::Builder::new()
        .name(String::from("walkie-indicator"))
        .spawn(move || run(ready_tx))
        .map_err(|e| format!("could not start the indicator thread: {e}"))?;

    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(hwnd)) => Ok(Indicator { hwnd: hwnd as HWND, handle: Some(handle) }),
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => Err(String::from("the indicator thread did not report back within 5 s")),
    }
}

fn run(ready: mpsc::Sender<Result<isize, String>>) {
    let dpi = screen_dpi();
    let Some(families) = Families::new() else {
        let _ = ready.send(Err(String::from("GDI+ is not available, so the pill cannot draw")));
        return;
    };

    unsafe {
        let hinst = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
        let class = wide(CLASS_NAME);
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: icon::app_icon(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);

        let title = wide("Walkie recording");
        // WS_EX_NOACTIVATE is load-bearing: without it the pill would take focus
        // on show and the text would be typed into nothing. WS_EX_LAYERED lets the
        // pill be a picture with a soft edge instead of a window with a region.
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            px(WIN_W, dpi),
            px(WIN_H, dpi),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            let _ = ready.send(Err(String::from("could not create the indicator window")));
            return;
        }

        let model = Box::new(Model {
            hwnd,
            dpi,
            label: families.font(13.0 * dpi as f32 / 96.0, true, false),
            small: families.font(12.0 * dpi as f32 / 96.0, false, false),
        });
        let raw = Box::into_raw(model);
        windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
            raw as isize,
        );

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

/// Bottom centre of the work area, below the preview card's gap.
unsafe fn place(hwnd: HWND, dpi: i32) {
    let work = work_area();
    let avail = work.right - work.left;
    let width = px(WIN_W, dpi);
    let height = px(WIN_H, dpi);
    let x = work.left + (avail - width) / 2;
    let y = (work.bottom - height - px(BOTTOM_GAP - SHADOW, dpi)).max(work.top);
    unsafe { SetWindowPos(hwnd, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE) };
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
        WM_INDICATOR_SHOW => {
            if raw.is_null() {
                return 0;
            }
            let (win, dpi) = {
                let m = unsafe { &*raw };
                (m.hwnd, m.dpi)
            };
            unsafe {
                place(win, dpi);
                redraw(win);
                ShowWindow(win, SW_SHOWNOACTIVATE);
                SetTimer(win, TIMER_ID, TICK_MS, None);
            }
            0
        }
        WM_INDICATOR_HIDE => {
            unsafe {
                KillTimer(hwnd, TIMER_ID);
                ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        WM_TIMER => {
            if wparam != TIMER_ID {
                return 0;
            }
            {
                let mut notice = NOTICE.lock().unwrap_or_else(|error| error.into_inner());
                if notice.as_ref().is_some_and(|(_, start)| start.elapsed().as_millis() >= 1500) {
                    *notice = None;
                    VISIBLE.store(false, Ordering::Relaxed);
                    drop(notice);
                    unsafe { KillTimer(hwnd, TIMER_ID); ShowWindow(hwnd, SW_HIDE); }
                    return 0;
                }
            }
            unsafe { redraw(hwnd) };
            0
        }
        WM_INDICATOR_QUIT => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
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

/// Seconds since the epoch, for the phase of the bars. Only a clock: nothing here
/// is a time measurement of the audio.
fn clock() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn rect(dpi: i32, l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT {
        left: px(SHADOW + l, dpi),
        top: px(SHADOW + t, dpi),
        right: px(SHADOW + r, dpi),
        bottom: px(SHADOW + b, dpi),
    }
}

/// "12 words", "1 word".
fn count_word(count: usize) -> String {
    if count == 1 { String::from("1 word") } else { format!("{count} words") }
}

unsafe fn redraw(hwnd: HWND) {
    let raw = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        )
    } as *mut Model;
    let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetClientRect(hwnd, &mut client) };
    if raw.is_null() {
        return;
    }
    let m = unsafe { &*raw };

    if let Some(canvas) = Canvas::new(client.right.max(1), client.bottom.max(1)) {
        canvas.clear();
        draw(m, &canvas);
        canvas.present(hwnd);
    }
}

fn draw(m: &Model, c: &Canvas) {
    let dpi = m.dpi;
    let words = WORDS.load(Ordering::Relaxed);

    // The level, smoothed: up quickly, down slowly, so the bars follow a voice
    // rather than flicker with every sample.
    let target = f32::from_bits(LEVEL.load(Ordering::Relaxed));
    let previous = f32::from_bits(SHOWN.load(Ordering::Relaxed));
    let shown = if target > previous {
        previous + (target - previous) * 0.6
    } else {
        previous * 0.75
    };
    SHOWN.store(shown.to_bits(), Ordering::Relaxed);

    // The pill: one rounded rectangle with a soft edge over whatever is behind it.
    // The shadow is short on purpose: it separates the pill from a bright window
    // without becoming a grey frame around it.
    let pill = rect(dpi, 0, 0, WIDTH, HEIGHT);
    c.shadow(&pill, px(HEIGHT, dpi) as f32 / 2.0, px(5, dpi), 70);
    c.round(&pill, px(HEIGHT, dpi) as f32 / 2.0, Some(BG), Some((0x0035_3134, 1.0)));
    if let Some((text, _)) = NOTICE.lock().unwrap_or_else(|error| error.into_inner()).as_ref() {
        c.text(text, &rect(dpi, 10, 0, WIDTH - 10, HEIGHT), m.label.as_ref(), FG, Align::Center);
        return;
    }

    // The bars: five of them, moving with the level. Once there are words they
    // stand at one height and turn orange, which is the sound becoming text.
    let phase = clock() * 7.0;
    // A bar is at least as tall as it is wide, so a silent room still shows five
    // marks rather than five dots, and a loud word makes them grow and shrink.
    let base = px(7, dpi);
    let width = px(4, dpi).max(2);
    let gap = px(5, dpi);
    let left = px(SHADOW + 22, dpi);
    let mid = px(SHADOW + HEIGHT / 2, dpi);
    for i in 0..5 {
        let wave = 0.4 + 0.6 * ((phase + i as f64 * 1.15).sin() as f32 * 0.5 + 0.5);
        let amount = if words > 0 { 0.3 } else { 0.35 + 0.65 * shown };
        let height = base as f32 + px(24, dpi) as f32 * amount * wave;
        let half = (height / 2.0).max(width as f32 / 2.0) as i32;
        let x = left + i * (width + gap);
        let bar = RECT {
            left: x,
            top: mid - half,
            right: x + width,
            bottom: mid + half,
        };
        c.round(&bar, width as f32 / 2.0, Some(if words > 0 { ACCENT } else { DOT }), None);
    }

    // The label: what the app is doing, active language badge, and word count.
    let badge = LANG_BADGE
        .lock()
        .ok()
        .map(|s| s.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| String::from("AUTO"));
    let text_left = left + 5 * (width + gap) + px(10, dpi);
    let text_right = px(SHADOW + WIDTH - 16, dpi);
    let long_badge = badge.chars().count() > 5;
    if words == 0 && !long_badge {
        c.text(
            &format!("Listening… · {badge}"),
            &RECT { left: text_left, top: px(SHADOW + 10, dpi), right: text_right, bottom: px(SHADOW + HEIGHT - 10, dpi) },
            m.label.as_ref(),
            FG,
            Align::Left,
        );
    } else {
        let label = if long_badge { badge } else { format!("{badge} · {}", count_word(words)) };
        let detail = if long_badge { format!("Listening · {}", count_word(words)) } else { "turning it into text".to_owned() };
        c.text(
            &label,
            &RECT { left: text_left, top: px(SHADOW + 7, dpi), right: text_right, bottom: mid + px(1, dpi) },
            m.label.as_ref(),
            FG,
            Align::Left,
        );
        c.text(
            &detail,
            &RECT { left: text_left, top: mid + px(1, dpi), right: text_right, bottom: px(SHADOW + HEIGHT - 12, dpi) },
            m.small.as_ref(),
            MUTED,
            Align::Left,
        );
        // A line that grows with the words: the voice on the left has become text.
        let track = RECT {
            left: text_left,
            top: px(SHADOW + HEIGHT - 9, dpi),
            right: px(SHADOW + WIDTH - 22, dpi),
            bottom: px(SHADOW + HEIGHT - 6, dpi),
        };
        let width_of = track.right - track.left;
        let part = ((words as f32 / 12.0).min(1.0) * width_of as f32) as i32;
        if part > 0 {
            let mut done = track;
            done.right = track.left + part.max(px(3, dpi));
            c.round(&done, px(1, dpi) as f32 + 1.0, Some(ACCENT), None);
        }
    }
}
