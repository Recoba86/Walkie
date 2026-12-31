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
// The meter follows the microphone while the count tracks recognized words.
// The reduced-motion setting keeps the count and suppresses movement.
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
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    HWND_TOPMOST, KillTimer, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SPI_GETCLIENTAREAANIMATION, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, SendMessageW,
    SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, WM_DESTROY,
    WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::platform::icon;
use crate::platform::surface::{Align, Canvas, Families, Font, recording_monitor};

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

    /// How many words the engine has heard so far.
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

fn animations_enabled() -> bool {
    let mut enabled = 0i32;
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION, 0, (&mut enabled as *mut i32).cast(), 0,
        ) != 0 && enabled != 0
    }
}

struct Model {
    hwnd: HWND,
    dpi: i32,
    label: Option<Font>,
    small: Option<Font>,
    persian: Option<Font>,
    families: Families,
    dark: bool,
    animate: bool,
    since: Instant,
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
            persian: families.persian_font(15.0 * dpi as f32 / 96.0, false),
            families,
            dark: true,
            animate: false,
            since: Instant::now(),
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
}

/// Bottom centre of the work area, below the preview card's gap.
unsafe fn place(hwnd: HWND, dpi: i32, work: RECT) {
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
            let (work, dpi) = recording_monitor();
            let dark = super::home::recording_dark();
            let animate = animations_enabled();
            let win = {
                let m = unsafe { &mut *raw };
                if dpi != m.dpi {
                    m.dpi = dpi;
                    let scale = dpi as f32 / 96.0;
                    m.label = m.families.font(13.0 * scale, true, false);
                    m.small = m.families.font(12.0 * scale, false, false);
                    m.persian = m.families.persian_font(15.0 * scale, false);
                }
                m.dark = dark;
                m.animate = animate;
                m.since = Instant::now();
                m.hwnd
            };
            unsafe {
                place(win, dpi, work);
                redraw(win);
                ShowWindow(win, SW_SHOWNOACTIVATE);
                SetTimer(win, TIMER_ID, if animate { TICK_MS } else { 100 }, None);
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
        // Reuse the level meter tick for a brief entrance. The first frame
        // is already legible, and reduced motion skips the transition.
        let opacity = if m.animate {
            160 + m.since.elapsed().as_millis().min(95) as u8
        } else {
            255
        };
        canvas.present_alpha(hwnd, opacity);
    }
}

fn draw(m: &Model, c: &Canvas) {
    let dpi = m.dpi;
    let words = WORDS.load(Ordering::Relaxed);
    let (bg, border, fg, muted, accent) = if m.dark {
        (0x0027_1C15, 0x004B_3D31, 0x00FA_F7F4, 0x00C6_B4A5, 0x00BF_D42D)
    } else {
        (0x00FF_FFFF, 0x00E6_E2DC, 0x0021_1B0F, 0x006C_6555, 0x0066_7009)
    };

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
    c.round(&pill, px(HEIGHT, dpi) as f32 / 2.0, Some(bg), Some((border, (dpi as f32 / 96.0).max(1.0))));
    if let Some((text, _)) = NOTICE.lock().unwrap_or_else(|error| error.into_inner()).as_ref() {
        let area = rect(dpi, 18, 0, WIDTH - 18, HEIGHT);
        if crate::polish::has_persian(text) {
            c.text_bidi(text, &area, m.label.as_ref(), m.persian.as_ref(), fg);
        } else {
            c.text(text, &area, m.label.as_ref(), fg, Align::Center);
        }
        return;
    }

    // Keep the meter tied to real amplitude, including during transcription.
    let phase = m.since.elapsed().as_secs_f64() * 7.0;
    // A bar is at least as tall as it is wide, so a silent room still shows five
    // marks rather than five dots, and a loud word makes them grow and shrink.
    let base = px(7, dpi);
    let width = px(4, dpi).max(2);
    let gap = px(5, dpi);
    let left = px(SHADOW + 22, dpi);
    let mid = px(SHADOW + HEIGHT / 2, dpi);
    for i in 0..5 {
        let wave = 0.4 + 0.6 * ((phase + i as f64 * 1.15).sin() as f32 * 0.5 + 0.5);
        let amount = if m.animate { shown } else { 0.0 };
        let height = base as f32 + px(24, dpi) as f32 * amount * wave;
        let half = (height / 2.0).max(width as f32 / 2.0) as i32;
        let x = left + i * (width + gap);
        let bar = RECT {
            left: x,
            top: mid - half,
            right: x + width,
            bottom: mid + half,
        };
        c.round(&bar, width as f32 / 2.0, Some(accent), None);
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
            fg,
            Align::Left,
        );
    } else {
        let label = if long_badge { badge } else { format!("{badge} · {}", count_word(words)) };
        let detail = if long_badge { format!("Listening · {}", count_word(words)) } else { "Listening…".to_owned() };
        c.text_bidi(
            &label,
            &RECT { left: text_left, top: px(SHADOW + 7, dpi), right: text_right, bottom: mid + px(1, dpi) },
            m.label.as_ref(), m.persian.as_ref(), fg,
        );
        c.text(
            &detail,
            &RECT { left: text_left, top: mid + px(1, dpi), right: text_right, bottom: px(SHADOW + HEIGHT - 6, dpi) },
            m.small.as_ref(),
            muted,
            Align::Left,
        );
    }
}
