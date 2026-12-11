// SPDX-License-Identifier: GPL-3.0-or-later
//
// The settings window (§11.2): microphone, shortcut, live preview, autostart.
//
// It is a plain `CreateWindowExW` window with stock controls, not a dialog
// resource: the project has no `.rc` build step, and four controls do not need
// one. The window lives on its own thread with its own message pump, like the
// tray, so the thread that decodes an utterance never waits for it. The choice
// is sent back on the application channel as one `Cmd::ApplySettings`, which is
// the same path a tray command takes — so nothing here touches the config, the
// hook or the microphone directly.
//
// The shortcut is captured with a `WH_KEYBOARD_LL` hook installed for as long as
// the capture runs, because key messages go to the focused control and a button
// does not forward them. The hook swallows every key while the capture runs: the
// captured chord must not also act in the window behind this one, `Enter` must not
// press OK, and `Esc` must cancel the capture rather than close the window. While
// the window is open the push-to-talk chord is also paused: typing in the device
// list must not start a recording.
//
// "Nothing needs a command line" is the point of this file: every value the
// config holds and the tray cannot change — device and shortcut — is set here.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_BTNFACE, CreateFontW, DEFAULT_CHARSET,
    DeleteObject, FW_NORMAL, GetDC, GetDeviceCaps, LOGPIXELSY, OUT_TT_PRECIS, ReleaseDC,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, CB_ADDSTRING,
    CB_GETCURSEL, CB_SETCURSEL, CBS_DROPDOWNLIST, CallNextHookEx, CreateWindowExW,
    DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GWLP_USERDATA, IsDialogMessageW, KBDLLHOOKSTRUCT, LLKHF_INJECTED, WH_MOUSE_LL,
    LLKHF_LOWER_IL_INJECTED, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN,
    SM_CYSCREEN, SendMessageW, SetWindowLongPtrW, SetWindowTextW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_CLOSE, WM_COMMAND, WM_DESTROY,
    WM_KEYDOWN, WM_KEYUP, WM_SETFONT, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW, WS_CAPTION, WS_CHILD,
    WS_CLIPCHILDREN, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

use crate::app::{Cmd, Event, Settings};
use crate::config::DeliveryMode;
use crate::platform::hotkey::{self, Chord};
use crate::platform::icon;

const CLASS_NAME: &str = "Walkie.Settings";
const TITLE: &str = "Walkie settings";

/// Our message on the settings window: a chord was captured, or the capture was
/// cancelled.
const WM_CHORD: u32 = 0x8000 + 6;

const ID_COMBO: usize = 101;
const ID_CAPTURE: usize = 102;
const ID_LIVE: usize = 103;
const ID_START: usize = 104;
const ID_HANDS_FREE: usize = 105;
const ID_LATINIZE: usize = 106;
const ID_SOUND: usize = 107;
const ID_CLIPBOARD: usize = 108;
/// `IDOK` and `IDCANCEL`: the ids the dialog manager sends for Enter and Esc, so
/// both keys work without a dialog resource.
const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;

/// `BM_GETCHECK` answers this when the box is ticked. windows-sys 0.61 does not
/// export the `BST_*` group for this module, and the value is fixed by the header.
const BST_CHECKED: usize = 1;

/// Client size in device-independent pixels, scaled by the screen DPI.
const CLIENT_W: i32 = 448;
const CLIENT_H: i32 = 374;

const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12;
const VK_ESCAPE: u16 = 0x1B;
const VK_LWIN: u16 = 0x5B;
const VK_RWIN: u16 = 0x5C;
const VK_LSHIFT: u16 = 0xA0;
const VK_RSHIFT: u16 = 0xA1;
const VK_LCONTROL: u16 = 0xA2;
const VK_RCONTROL: u16 = 0xA3;
const VK_LMENU: u16 = 0xA4;
const VK_RMENU: u16 = 0xA5;

const HINT_START: &str =
    "The shortcut and the microphone apply from the next hold. Changes save at once.";

/// What the capture hook saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Captured {
    Chord(Chord),
    Cancelled,
    /// A key with no modifier: a bare key would dictate while the user types.
    NeedsModifier,
}

struct Capture {
    /// The settings window to notify; 0 when no capture is running.
    hwnd: isize,
    hook: isize,
    /// The mouse hook, for a shortcut on a side button.
    mouse: isize,
    result: Option<Captured>,
    /// A right-side modifier that went down alone, for a modifier-only chord.
    lone: u16,
    /// Another key or modifier was used, so `lone` was not alone after all.
    busy: bool,
    /// Explicitly tracked modifiers (swallowed keys do not update `GetAsyncKeyState`).
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
    /// Keys/buttons whose press was swallowed by the capture hook; only those
    /// releases are swallowed so previously held keys cannot stick down globally.
    swallowed: [bool; 256],
}

impl Capture {
    const fn empty() -> Capture {
        Capture {
            hwnd: 0,
            hook: 0,
            mouse: 0,
            result: None,
            lone: 0,
            busy: false,
            ctrl: false,
            alt: false,
            shift: false,
            win: false,
            swallowed: [false; 256],
        }
    }

    fn set_modifier(&mut self, vk: u16, down: bool) {
        match vk {
            VK_CONTROL | VK_LCONTROL | VK_RCONTROL => self.ctrl = down,
            VK_MENU | VK_LMENU | VK_RMENU => self.alt = down,
            VK_SHIFT | VK_LSHIFT | VK_RSHIFT => self.shift = down,
            VK_LWIN | VK_RWIN => self.win = down,
            _ => {}
        }
    }

    /// Process one keyboard event. Returns `(notify_window, swallow)`.
    fn on_key(&mut self, vk: u16, pressed: bool) -> (bool, bool) {
        let slot = (vk & 0xff) as usize;
        if pressed {
            if self.result.is_some() {
                return (false, self.swallowed[slot]);
            }
            if vk == VK_ESCAPE {
                self.swallowed[slot] = true;
                self.result = Some(Captured::Cancelled);
                return (true, true);
            }
            if hotkey::is_modifier(vk) {
                self.set_modifier(vk, true);
                self.swallowed[slot] = true;
                if is_right_modifier(vk) && !self.busy {
                    self.lone = vk;
                } else {
                    self.busy = true;
                }
                return (false, true);
            }
            self.busy = true;
            self.swallowed[slot] = true;
            let chord = Chord {
                ctrl: self.ctrl,
                alt: self.alt,
                shift: self.shift,
                win: self.win,
                vk,
                modifier_only: false,
            };
            self.result = Some(if chord.ctrl || chord.alt || chord.shift || chord.win {
                Captured::Chord(chord)
            } else {
                Captured::NeedsModifier
            });
            (true, true)
        } else {
            if hotkey::is_modifier(vk) {
                self.set_modifier(vk, false);
            }
            let mut notify = false;
            if hotkey::is_modifier(vk) && vk == self.lone && !self.busy && self.result.is_none() {
                let chord = Chord {
                    ctrl: false,
                    alt: false,
                    shift: false,
                    win: false,
                    vk,
                    modifier_only: true,
                };
                self.result = Some(Captured::Chord(chord));
                notify = true;
            }
            let swallow = self.swallowed[slot];
            self.swallowed[slot] = false;
            (notify, swallow)
        }
    }

    /// Process one mouse button event. Returns `(notify_window, swallow)`.
    fn on_mouse(&mut self, vk: u16, pressed: bool) -> (bool, bool) {
        let slot = (vk & 0xff) as usize;
        if pressed {
            if self.result.is_some() {
                return (false, false);
            }
            let any_mod = self.ctrl || self.alt || self.shift || self.win;
            if !any_mod && !hotkey::is_standalone_mouse(vk) {
                // Never bind bare left/right click (clicking Cancel/Close must work).
                return (false, false);
            }
            self.busy = true;
            self.swallowed[slot] = true;
            self.result = Some(Captured::Chord(Chord {
                ctrl: self.ctrl,
                alt: self.alt,
                shift: self.shift,
                win: self.win,
                vk,
                modifier_only: false,
            }));
            (true, true)
        } else {
            let swallow = self.swallowed[slot];
            self.swallowed[slot] = false;
            (false, swallow)
        }
    }
}

static CAPTURE: Mutex<Capture> = Mutex::new(Capture::empty());

struct Model {
    hwnd: HWND,
    tx: Sender<Event>,
    dpi: i32,
    font: isize,
    /// The shortcut in config form, e.g. `ctrl+alt+d`.
    chord: String,
    devices: Vec<String>,
    capturing: bool,
    combo: HWND,
    capture: HWND,
    live: HWND,
    start: HWND,
    hands_free: HWND,
    latinize: HWND,
    sound: HWND,
    clipboard: HWND,
    hint: HWND,
    ok: HWND,
    cancel: HWND,
}

/// A settings window that runs on its own thread.
pub struct SettingsWindow {
    hwnd: HWND,
    handle: Option<JoinHandle<()>>,
}

impl SettingsWindow {
    /// Is it still on screen? A closed window ends its thread.
    pub fn is_open(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }

    /// Close it from the main loop, so quitting does not leave a window behind.
    pub fn close(mut self) {
        if self.is_open() {
            unsafe { PostMessageW(self.hwnd, WM_CLOSE, 0, 0) };
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

/// Device-independent pixels to real pixels at the screen's own scale.
fn px(value: i32, dpi: i32) -> i32 {
    ((value as f64) * (dpi as f64) / 96.0).round() as i32
}

fn screen_dpi() -> i32 {
    let hdc = unsafe { GetDC(std::ptr::null_mut()) };
    if hdc.is_null() {
        return 96;
    }
    let dpi = unsafe { GetDeviceCaps(hdc, LOGPIXELSY as i32) };
    unsafe { ReleaseDC(std::ptr::null_mut(), hdc) };
    if dpi <= 0 { 96 } else { dpi }
}

/// Open the window. Returns once it exists, so a failure is reported to the user
/// instead of a click that does nothing.
pub fn open(
    tx: Sender<Event>,
    values: Settings,
    devices: Vec<String>,
) -> Result<SettingsWindow, String> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, String>>();
    let handle = thread::Builder::new()
        .name(String::from("walkie-settings"))
        .spawn(move || run(tx, values, devices, ready_tx))
        .map_err(|e| format!("could not start the settings thread: {e}"))?;

    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(hwnd)) => Ok(SettingsWindow { hwnd: hwnd as HWND, handle: Some(handle) }),
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => Err(String::from("the settings window did not report back within 5 s")),
    }
}

fn run(
    tx: Sender<Event>,
    values: Settings,
    devices: Vec<String>,
    ready: Sender<Result<isize, String>>,
) {
    // A recording must not start while the user is typing in this window, and the
    // chord pressed into the capture must not start one either.
    hotkey::set_paused(true);
    let dpi = screen_dpi();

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
            hCursor: std::ptr::null_mut(),
            // The stock dialog face, one past the colour index.
            hbrBackground: (COLOR_BTNFACE + 1) as isize as *mut core::ffi::c_void,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);

        // `WS_CLIPCHILDREN`: a repaint of the face must not paint over the controls.
        let style = WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let mut frame = RECT { left: 0, top: 0, right: px(CLIENT_W, dpi), bottom: px(CLIENT_H, dpi) };
        AdjustWindowRectEx(&mut frame, style, 0, 0);
        let width = frame.right - frame.left;
        let height = frame.bottom - frame.top;
        // Centred, a third of the way down: clear of the taskbar and of the caret.
        let x = (GetSystemMetrics(SM_CXSCREEN) - width) / 2;
        let y = (GetSystemMetrics(SM_CYSCREEN) - height) / 3;
        let title = wide(TITLE);
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            style | WS_VISIBLE,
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
            hotkey::set_paused(false);
            let _ = ready.send(Err(String::from("could not create the settings window")));
            return;
        }
        // The caption and the taskbar button show the same logo as the file.
        icon::set_window_icon(hwnd);

        let face = wide("Segoe UI");
        let font = CreateFontW(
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
        );

        let mut model = Box::new(Model {
            hwnd,
            tx,
            dpi,
            font: font as isize,
            chord: values.chord.clone(),
            devices,
            capturing: false,
            combo: std::ptr::null_mut(),
            capture: std::ptr::null_mut(),
            live: std::ptr::null_mut(),
            start: std::ptr::null_mut(),
            hands_free: std::ptr::null_mut(),
            latinize: std::ptr::null_mut(),
            sound: std::ptr::null_mut(),
            clipboard: std::ptr::null_mut(),
            hint: std::ptr::null_mut(),
            ok: std::ptr::null_mut(),
            cancel: std::ptr::null_mut(),
        });
        // Populate controls before publishing `GWLP_USERDATA` so synchronous
        // child messages during `fill` cannot alias `&mut Model`.
        fill(&mut model, &values);
        let raw = Box::into_raw(model);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);

        let _ = ready.send(Ok(hwnd as isize));

        let mut msg: MSG = std::mem::zeroed();
        loop {
            let got = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if got == 0 || got == -1 {
                break;
            }
            // Tab between controls and Enter for the default button, without a
            // dialog resource: `IsDialogMessage` does both for a plain window.
            if IsDialogMessageW(hwnd, &msg) != 0 {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    hotkey::set_paused(false);
}

/// Create the controls and put the current values in them.
unsafe fn fill(m: &mut Model, values: &Settings) {
    let dpi = m.dpi;
    let width = px(420, dpi);
    let left = px(14, dpi);
    // Every control, labels included, gets the same font. A label left with the
    // class font comes out bold and a size larger than the fields beside it.
    let add = |class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: usize| unsafe {
        let ctl = add(m.hwnd, class, text, style, x, y, w, h, id);
        if m.font != 0 {
            SendMessageW(ctl, WM_SETFONT, m.font as usize, 1);
        }
        ctl
    };

    add("STATIC", "Microphone", 0, left, px(14, dpi), width, px(18, dpi), 0);
    m.combo = add(
        "COMBOBOX",
        "",
        CBS_DROPDOWNLIST as u32 | WS_TABSTOP,
        left,
        px(34, dpi),
        width,
        px(200, dpi),
        ID_COMBO,
    );
    add("STATIC", "Shortcut (hold to talk; tap twice for Hands-Free)", 0, left, px(72, dpi), width, px(18, dpi), 0);
    m.capture = add("BUTTON", "", 0, left, px(92, dpi), width, px(28, dpi), ID_CAPTURE);
    m.hands_free = add(
        "BUTTON",
        "Double-tap shortcut for Hands-Free mode (Esc cancels)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        left,
        px(130, dpi),
        width,
        px(22, dpi),
        ID_HANDS_FREE,
    );
    m.latinize = add(
        "BUTTON",
        "Convert English tech terms & names to Latin (GitHub, GPT, Skill…)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        left,
        px(156, dpi),
        width,
        px(22, dpi),
        ID_LATINIZE,
    );
    m.sound = add(
        "BUTTON",
        "Play subtle sound cues on start / finish / cancel",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        left,
        px(182, dpi),
        width,
        px(22, dpi),
        ID_SOUND,
    );
    m.clipboard = add(
        "BUTTON",
        "Paste via clipboard (plain-text safe; keeps rich clipboard)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        left,
        px(208, dpi),
        width,
        px(22, dpi),
        ID_CLIPBOARD,
    );
    m.live = add(
        "BUTTON",
        "Show the words while I speak (live preview)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        left,
        px(234, dpi),
        width,
        px(22, dpi),
        ID_LIVE,
    );
    m.start = add(
        "BUTTON",
        "Start with Windows",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        left,
        px(260, dpi),
        width,
        px(22, dpi),
        ID_START,
    );
    m.hint = add("STATIC", HINT_START, 0, left, px(292, dpi), width, px(34, dpi), 0);
    m.ok = add(
        "BUTTON",
        "OK",
        BS_DEFPUSHBUTTON as u32 | WS_TABSTOP,
        px(CLIENT_W - 14 - 84, dpi),
        px(334, dpi),
        px(84, dpi),
        px(26, dpi),
        ID_OK,
    );
    m.cancel = add(
        "BUTTON",
        "Cancel",
        WS_TABSTOP,
        px(CLIENT_W - 14 - 84 - 8 - 84, dpi),
        px(334, dpi),
        px(84, dpi),
        px(26, dpi),
        ID_CANCEL,
    );

    let none = wide("System default");
    unsafe { SendMessageW(m.combo, CB_ADDSTRING, 0, none.as_ptr() as isize) };
    for name in &m.devices {
        let text = wide(name);
        unsafe { SendMessageW(m.combo, CB_ADDSTRING, 0, text.as_ptr() as isize) };
    }
    // A microphone named in the config but not plugged in now keeps its entry, so
    // OK does not silently change it to the system default.
    if let Some(name) = values.device.as_ref()
        && !m.devices.iter().any(|n| n == name)
    {
        let text = wide(name);
        unsafe { SendMessageW(m.combo, CB_ADDSTRING, 0, text.as_ptr() as isize) };
        m.devices.push(name.clone());
    }
    let picked = values
        .device
        .as_ref()
        .and_then(|d| m.devices.iter().position(|n| n == d))
        .map_or(0, |i| i as usize + 1);
    unsafe { SendMessageW(m.combo, CB_SETCURSEL, picked, 0) };

    let mark = |on: bool| if on { BST_CHECKED } else { 0 };
    unsafe {
        SendMessageW(m.hands_free, BM_SETCHECK, mark(values.hands_free_double_tap), 0);
        SendMessageW(m.latinize, BM_SETCHECK, mark(values.latinize_english_terms), 0);
        SendMessageW(m.sound, BM_SETCHECK, mark(values.sound_cues), 0);
        SendMessageW(
            m.clipboard,
            BM_SETCHECK,
            mark(values.delivery_mode == DeliveryMode::ClipboardPaste),
            0,
        );
        SendMessageW(m.live, BM_SETCHECK, mark(values.live), 0);
        SendMessageW(m.start, BM_SETCHECK, mark(values.autostart), 0);
        SetWindowTextW(m.capture, wide(&label_for(&m.chord)).as_ptr());
    }
}

unsafe fn add(
    parent: HWND,
    class: &str,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: usize,
) -> HWND {
    let class = wide(class);
    let text = wide(text);
    unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            text.as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            x,
            y,
            w,
            h,
            parent,
            id as isize as *mut core::ffi::c_void,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null_mut(),
        )
    }
}

/// What the shortcut button says: the chord as it will be spoken, and that a click
/// starts a new capture.
fn label_for(chord: &str) -> String {
    let shown = Chord::parse(chord).map(|c| c.describe()).unwrap_or_else(|_| chord.to_owned());
    format!("{shown}   (click to change)")
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Model;
    match msg {
        WM_COMMAND => {
            if raw.is_null() {
                return 0;
            }
            // A combo box notifies with its own codes; only a click acts here.
            if ((wparam >> 16) & 0xffff) as u16 != 0 {
                return 0;
            }
            match (wparam & 0xffff) as usize {
                ID_CAPTURE => unsafe { begin_capture(raw) },
                ID_OK => unsafe { submit(hwnd, raw) },
                ID_CANCEL => unsafe {
                    DestroyWindow(hwnd);
                },
                _ => {}
            }
            0
        }
        WM_CHORD => {
            if raw.is_null() {
                return 0;
            }
            let capturing = unsafe { (*raw).capturing };
            if capturing {
                unsafe { finish_capture(raw) };
            }
            0
        }
        WM_CLOSE => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            // Never leave the hook installed or the chord paused behind a closed
            // window: both would make the application look dead.
            unsafe { stop_capture() };
            hotkey::set_paused(false);
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
            if !raw.is_null() {
                // Safe: this pointer came from `Box::into_raw` in `run`, and the
                // window has no messages left that could use it.
                let m = unsafe { Box::from_raw(raw) };
                if m.font != 0 {
                    unsafe { DeleteObject(m.font as *mut core::ffi::c_void) };
                }
            }
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn submit(hwnd: HWND, raw: *mut Model) {
    // Copy handles and values out of `Model` and drop the borrow *before*
    // `SendMessageW` or `DestroyWindow` (which synchronously frees `raw` in `WM_DESTROY`).
    let (combo, live_ctl, start_ctl, hf_ctl, lat_ctl, snd_ctl, clip_ctl, devices, chord, tx) = {
        let m = unsafe { &*raw };
        (
            m.combo,
            m.live,
            m.start,
            m.hands_free,
            m.latinize,
            m.sound,
            m.clipboard,
            m.devices.clone(),
            m.chord.clone(),
            m.tx.clone(),
        )
    };
    let sel = unsafe { SendMessageW(combo, CB_GETCURSEL, 0, 0) };
    let device = if sel <= 0 { None } else { devices.get(sel as usize - 1).cloned() };
    let checked =
        |ctl: HWND| unsafe { SendMessageW(ctl, BM_GETCHECK, 0, 0) } as usize == BST_CHECKED;
    let next = Settings {
        device,
        chord,
        live: checked(live_ctl),
        autostart: checked(start_ctl),
        hands_free_double_tap: checked(hf_ctl),
        delivery_mode: if checked(clip_ctl) {
            DeliveryMode::ClipboardPaste
        } else {
            DeliveryMode::DirectType
        },
        sound_cues: checked(snd_ctl),
        latinize_english_terms: checked(lat_ctl),
    };
    let _ = tx.send(Event::Cmd(Cmd::ApplySettings(Box::new(next))));
    unsafe { DestroyWindow(hwnd) };
}

fn lock_capture() -> MutexGuard<'static, Capture> {
    match CAPTURE.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

unsafe fn begin_capture(raw: *mut Model) {
    let (hwnd, capture_ctl, hint_ctl) = {
        let m = unsafe { &*raw };
        if m.capturing {
            return;
        }
        (m.hwnd, m.capture, m.hint)
    };
    let held = |key: u16| (unsafe { GetAsyncKeyState(key as i32) } as u16 & 0x8000) != 0;
    let init_ctrl = held(VK_CONTROL);
    let init_alt = held(VK_MENU);
    let init_shift = held(VK_SHIFT);
    let init_win = held(VK_LWIN) || held(VK_RWIN);
    // SAFETY: installed on this thread, which is the thread with the message pump.
    let hook =
        unsafe { SetWindowsHookExW(WH_KEYBOARD_LL as i32, Some(capture_hook), std::ptr::null_mut(), 0) };
    if hook.is_null() {
        set_hint_hwnd(hint_ctl, "Could not read the keyboard — a security tool may block it.");
        return;
    }
    // A side button on the mouse is a shortcut too, so the mouse is watched for as
    // long as the capture runs.
    let mouse =
        unsafe { SetWindowsHookExW(WH_MOUSE_LL as i32, Some(capture_mouse_hook), std::ptr::null_mut(), 0) };
    {
        let mut cap = lock_capture();
        cap.hwnd = hwnd as isize;
        cap.hook = hook as isize;
        cap.mouse = mouse as isize;
        cap.result = None;
        cap.lone = 0;
        cap.busy = false;
        cap.ctrl = init_ctrl;
        cap.alt = init_alt;
        cap.shift = init_shift;
        cap.win = init_win;
        cap.swallowed = [false; 256];
    }
    unsafe { (*raw).capturing = true };
    unsafe {
        SetWindowTextW(capture_ctl, wide("Press the chord or a mouse button — Esc cancels").as_ptr())
    };
}

unsafe fn finish_capture(raw: *mut Model) {
    let result = {
        let mut cap = lock_capture();
        let result = cap.result.take();
        cap.hwnd = 0;
        cap.lone = 0;
        cap.busy = false;
        cap.ctrl = false;
        cap.alt = false;
        cap.shift = false;
        cap.win = false;
        cap.swallowed = [false; 256];
        if cap.hook != 0 {
            unsafe { UnhookWindowsHookEx(cap.hook as *mut core::ffi::c_void) };
            cap.hook = 0;
        }
        if cap.mouse != 0 {
            unsafe { UnhookWindowsHookEx(cap.mouse as *mut core::ffi::c_void) };
            cap.mouse = 0;
        }
        result
    };
    let (hint_ctl, capture_ctl, hint_text, button_label) = {
        let m = unsafe { &mut *raw };
        m.capturing = false;
        let hint_text = match result {
            Some(Captured::Chord(chord)) => {
                let text = chord.describe().to_lowercase();
                if Chord::parse(&text).is_ok() {
                    m.chord = text;
                    Some("New shortcut ready. Click OK to keep it.")
                } else {
                    Some("That key is not supported. Use a letter, a number or an F-key.")
                }
            }
            Some(Captured::NeedsModifier) => {
                Some("Add Ctrl, Alt, Shift or Win, or use a mouse button such as Mouse5.")
            }
            Some(Captured::Cancelled) => Some("Shortcut unchanged."),
            None => None,
        };
        (m.hint, m.capture, hint_text, label_for(&m.chord))
    };
    if let Some(text) = hint_text {
        set_hint_hwnd(hint_ctl, text);
    }
    unsafe { SetWindowTextW(capture_ctl, wide(&button_label).as_ptr()) };
}

fn set_hint_hwnd(hint: HWND, text: &str) {
    unsafe { SetWindowTextW(hint, wide(text).as_ptr()) };
}

/// Unhook and forget, without waiting for a result (the window is going away).
unsafe fn stop_capture() {
    let mut cap = lock_capture();
    cap.result = None;
    cap.hwnd = 0;
    cap.lone = 0;
    cap.busy = false;
    cap.ctrl = false;
    cap.alt = false;
    cap.shift = false;
    cap.win = false;
    cap.swallowed = [false; 256];
    if cap.hook != 0 {
        unsafe { UnhookWindowsHookEx(cap.hook as *mut core::ffi::c_void) };
        cap.hook = 0;
    }
    if cap.mouse != 0 {
        unsafe { UnhookWindowsHookEx(cap.mouse as *mut core::ffi::c_void) };
        cap.mouse = 0;
    }
}

/// The capture hook: read the modifier state, build the chord, and wake the
/// window. It runs on the settings thread, which installed it, and must stay
/// cheap, so it allocates nothing and drops `CAPTURE` before any Win32 call.
unsafe extern "system" fn capture_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let pass = |w: WPARAM, l: LPARAM| unsafe { CallNextHookEx(std::ptr::null_mut(), code, w, l) };
    if code < 0 {
        return pass(wparam, lparam);
    }
    // SAFETY: for WH_KEYBOARD_LL the system passes a KBDLLHOOKSTRUCT for the life
    // of the callback; nothing stores this reference.
    let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
    if kb.flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED) != 0 {
        return pass(wparam, lparam);
    }
    let vk = (kb.vkCode & 0xff) as u16;
    let pressed = match wparam as u32 {
        WM_KEYDOWN | WM_SYSKEYDOWN => true,
        WM_KEYUP | WM_SYSKEYUP => false,
        _ => return pass(wparam, lparam),
    };

    let (hwnd, notify, swallow) = {
        let mut cap = lock_capture();
        if cap.hwnd == 0 {
            drop(cap);
            return pass(wparam, lparam);
        }
        let hwnd = cap.hwnd as HWND;
        let (notify, swallow) = cap.on_key(vk, pressed);
        (hwnd, notify, swallow)
    };
    if notify {
        unsafe { PostMessageW(hwnd, WM_CHORD, 0, 0) };
    }
    if swallow { 1 } else { pass(wparam, lparam) }
}

/// The capture's mouse hook: side/middle buttons or modified clicks become the
/// trigger; bare left/right click is passed through so Cancel/Close still work.
unsafe extern "system" fn capture_mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let pass = |w: WPARAM, l: LPARAM| unsafe { CallNextHookEx(std::ptr::null_mut(), code, w, l) };
    if code < 0 {
        return pass(wparam, lparam);
    }
    // SAFETY: for WH_MOUSE_LL the system passes an MSLLHOOKSTRUCT for the life of
    // the callback; nothing stores this reference.
    let mouse = unsafe { &*(lparam as *const hotkey::MouseHook) };
    if hotkey::mouse_injected(mouse.flags) {
        return pass(wparam, lparam);
    }
    let Some((vk, pressed)) = hotkey::mouse_button(wparam as u32, mouse.mouse_data) else {
        return pass(wparam, lparam);
    };
    let (hwnd, notify, swallow) = {
        let mut cap = lock_capture();
        if cap.hwnd == 0 {
            drop(cap);
            return pass(wparam, lparam);
        }
        let hwnd = cap.hwnd as HWND;
        let (notify, swallow) = cap.on_mouse(vk, pressed);
        (hwnd, notify, swallow)
    };
    if notify {
        unsafe { PostMessageW(hwnd, WM_CHORD, 0, 0) };
    }
    if swallow { 1 } else { pass(wparam, lparam) }
}

fn is_right_modifier(vk: u16) -> bool {
    matches!(vk, VK_RSHIFT | VK_RCONTROL | VK_RMENU | VK_RWIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The controls are built by hand, so the build path itself is the risk: a
    /// wrong style or a missing font handle would leave an empty window. Ignored
    /// by default because it puts a real window on screen for a moment.
    #[test]
    #[ignore = "opens a real window; run with --ignored"]
    fn the_window_and_its_controls_can_be_created() {
        let (tx, _rx) = mpsc::channel();
        let values = Settings {
            device: Some(String::from("Line in")),
            chord: String::from("ctrl+alt+d"),
            live: true,
            autostart: false,
            hands_free_double_tap: true,
            delivery_mode: DeliveryMode::DirectType,
            sound_cues: true,
            latinize_english_terms: true,
        };
        let devices = vec![String::from("Microphone (Test)"), String::from("Line in")];
        let window = open(tx, values, devices).expect("the window is created");
        assert!(window.is_open());
        window.close();
    }

    #[test]
    fn the_button_shows_the_chord_the_way_the_config_spells_it() {
        assert_eq!(label_for("ctrl+alt+d"), "Ctrl+Alt+D   (click to change)");
        assert_eq!(label_for("rightctrl"), "RightCtrl   (click to change)");
        // A hand-edited config with a name this build does not know still shows
        // something, and OK keeps it rather than guessing.
        assert_eq!(label_for("hyper+q"), "hyper+q   (click to change)");
    }

    #[test]
    fn capture_tracks_swallowed_modifiers_and_ignores_bare_left_click() {
        let mut cap = Capture::empty();
        // Swallowed Ctrl+D must record Ctrl without relying on GetAsyncKeyState.
        assert_eq!(cap.on_key(VK_LCONTROL, true), (false, true));
        assert_eq!(cap.on_key(0x44, true), (true, true));
        assert_eq!(
            cap.result,
            Some(Captured::Chord(Chord {
                ctrl: true,
                alt: false,
                shift: false,
                win: false,
                vk: 0x44,
                modifier_only: false,
            }))
        );

        // Bare left-click must neither bind Mouse1 nor swallow Cancel/Close clicks.
        let mut cap = Capture::empty();
        assert_eq!(cap.on_mouse(0x01, true), (false, false));
        assert_eq!(cap.result, None);
        // Releasing a key that was never swallowed on down must not be swallowed.
        assert_eq!(cap.on_key(0x41, false), (false, false));
    }
}
