// SPDX-License-Identifier: GPL-3.0-or-later
//
// The Windows settings window: microphone, shortcut, behavior, and optional
// Custom AI Polish (custom OpenAI-compatible Base URL, Model, masked API Key
// stored in Windows Credential Manager, quick presets, and Test Connection).

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_BTNFACE, CreateFontW, DEFAULT_CHARSET,
    DeleteObject, FW_NORMAL, FW_SEMIBOLD, GetDC, GetDeviceCaps, LOGPIXELSY, OUT_TT_PRECIS,
    ReleaseDC,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, CB_ADDSTRING,
    CB_GETCURSEL, CB_SETCURSEL, CBS_DROPDOWNLIST, CallNextHookEx, CreateWindowExW,
    DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, GWLP_USERDATA, IsDialogMessageW,
    KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_LOWER_IL_INJECTED, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SendMessageW, SetWindowLongPtrW, SetWindowTextW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_KEYDOWN, WM_KEYUP, WM_SETFONT, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_EX_CLIENTEDGE,
    WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

use crate::ai_polish::{self, AI_PRESETS, AiPolishConfig, AiProvider};
use crate::app::{Cmd, Event, Settings};
use crate::config::DeliveryMode;
use crate::platform::hotkey::{self, Chord};
use crate::platform::icon;

const CLASS_NAME: &str = "Walkie.Settings";
const TITLE: &str = "Walkie Settings & Custom AI";

const WM_CHORD: u32 = 0x8000 + 6;
const WM_AI_TEST: u32 = 0x8000 + 7;

const ES_AUTOHSCROLL: u32 = 0x0080;
const ES_PASSWORD: u32 = 0x0020;

const ID_COMBO: usize = 101;
const ID_CAPTURE: usize = 102;
const ID_LIVE: usize = 103;
const ID_START: usize = 104;
const ID_HANDS_FREE: usize = 105;
const ID_LATINIZE: usize = 106;
const ID_SOUND: usize = 107;
const ID_CLIPBOARD: usize = 108;
const ID_SHORTCUT_PRESET: usize = 109;

const CBN_SELCHANGE: u16 = 1;

const SHORTCUT_PRESETS: &[(&str, &str)] = &[
    ("Ctrl + Alt + D (Default)", "ctrl+alt+d"),
    ("Right Ctrl (single key — ideal for hold-to-talk)", "rightctrl"),
    ("Right Alt (single key)", "rightalt"),
    ("Right Shift (single key)", "rightshift"),
    ("F9 (single function key)", "f9"),
    ("Page Down (single navigation key)", "pagedown"),
    ("Insert (single key)", "insert"),
    ("Pause / Break (single key)", "pause"),
    ("Ctrl + Shift + Space", "ctrl+shift+space"),
    ("Mouse 4 (Side Back)", "mouse4"),
    ("Mouse 5 (Side Forward)", "mouse5"),
    ("Mouse 3 (Middle Click)", "mouse3"),
];

const ID_AI_ENABLE: usize = 120;
const ID_AI_CLEAN: usize = 121;
const ID_AI_PROVIDER: usize = 122;
const ID_AI_ENDPOINT: usize = 123;
const ID_AI_MODEL: usize = 124;
const ID_AI_KEY: usize = 125;
const ID_AI_CLEAR_KEY: usize = 126;
const ID_AI_ENV: usize = 127;
const ID_AI_TEST: usize = 128;
const ID_AI_PRESET_BASE: usize = 140;

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;

const BST_CHECKED: usize = 1;

const CLIENT_W: i32 = 548;
const CLIENT_H: i32 = 670;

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
    "Changes apply on the next dictation. API keys are saved in Windows Credential Manager (never config.json).";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Captured {
    Chord(Chord),
    Cancelled,
    NeedsModifier,
}

struct Capture {
    hwnd: isize,
    hook: isize,
    mouse: isize,
    result: Option<Captured>,
    lone: u16,
    busy: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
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
            self.result = Some(
                if chord.ctrl || chord.alt || chord.shift || chord.win || hotkey::is_standalone_key(vk) {
                    Captured::Chord(chord)
                } else {
                    Captured::NeedsModifier
                },
            );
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

    fn on_mouse(&mut self, vk: u16, pressed: bool) -> (bool, bool) {
        let slot = (vk & 0xff) as usize;
        if pressed {
            if self.result.is_some() {
                return (false, false);
            }
            let any_mod = self.ctrl || self.alt || self.shift || self.win;
            if !any_mod && !hotkey::is_standalone_mouse(vk) {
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

struct AiTestSlot {
    hwnd: isize,
    message: Option<String>,
}

static CAPTURE: Mutex<Capture> = Mutex::new(Capture::empty());
static AI_TEST: Mutex<AiTestSlot> = Mutex::new(AiTestSlot { hwnd: 0, message: None });

struct Model {
    hwnd: HWND,
    tx: Sender<Event>,
    dpi: i32,
    font: isize,
    bold_font: isize,
    chord: String,
    devices: Vec<String>,
    capturing: bool,
    combo: HWND,
    capture: HWND,
    shortcut_preset: HWND,
    live: HWND,
    start: HWND,
    hands_free: HWND,
    latinize: HWND,
    sound: HWND,
    clipboard: HWND,
    ai_enable: HWND,
    ai_clean: HWND,
    ai_provider: HWND,
    ai_endpoint: HWND,
    ai_model: HWND,
    ai_key: HWND,
    ai_clear_key: HWND,
    ai_env: HWND,
    ai_status: HWND,
    hint: HWND,
    ok: HWND,
    cancel: HWND,
}

pub struct SettingsWindow {
    hwnd: HWND,
    handle: Option<JoinHandle<()>>,
}

impl SettingsWindow {
    pub fn is_open(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }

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

unsafe fn read_edit_text(hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len as usize) + 1];
    let got = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if got <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..got as usize])
}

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
            hbrBackground: (COLOR_BTNFACE + 1) as isize as *mut core::ffi::c_void,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);

        let style = WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let mut frame = RECT { left: 0, top: 0, right: px(CLIENT_W, dpi), bottom: px(CLIENT_H, dpi) };
        AdjustWindowRectEx(&mut frame, style, 0, 0);
        let width = frame.right - frame.left;
        let height = frame.bottom - frame.top;
        let x = (GetSystemMetrics(SM_CXSCREEN) - width) / 2;
        let y = ((GetSystemMetrics(SM_CYSCREEN) - height) / 3).max(20);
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
        let bold_font = CreateFontW(
            -px(14, dpi),
            0,
            0,
            0,
            FW_SEMIBOLD as i32,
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
            bold_font: bold_font as isize,
            chord: values.chord.clone(),
            devices,
            capturing: false,
            combo: std::ptr::null_mut(),
            capture: std::ptr::null_mut(),
            shortcut_preset: std::ptr::null_mut(),
            live: std::ptr::null_mut(),
            start: std::ptr::null_mut(),
            hands_free: std::ptr::null_mut(),
            latinize: std::ptr::null_mut(),
            sound: std::ptr::null_mut(),
            clipboard: std::ptr::null_mut(),
            ai_enable: std::ptr::null_mut(),
            ai_clean: std::ptr::null_mut(),
            ai_provider: std::ptr::null_mut(),
            ai_endpoint: std::ptr::null_mut(),
            ai_model: std::ptr::null_mut(),
            ai_key: std::ptr::null_mut(),
            ai_clear_key: std::ptr::null_mut(),
            ai_env: std::ptr::null_mut(),
            ai_status: std::ptr::null_mut(),
            hint: std::ptr::null_mut(),
            ok: std::ptr::null_mut(),
            cancel: std::ptr::null_mut(),
        });
        fill(&mut model, &values);
        if let Ok(mut slot) = AI_TEST.lock() {
            slot.hwnd = hwnd as isize;
            slot.message = None;
        }
        let raw = Box::into_raw(model);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);

        let _ = ready.send(Ok(hwnd as isize));

        let mut msg: MSG = std::mem::zeroed();
        loop {
            let got = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if got == 0 || got == -1 {
                break;
            }
            if IsDialogMessageW(hwnd, &msg) != 0 {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    hotkey::set_paused(false);
}

unsafe fn fill(m: &mut Model, values: &Settings) {
    let dpi = m.dpi;
    let left = px(16, dpi);
    let width = px(CLIENT_W - 32, dpi);
    let col_w = px((CLIENT_W - 44) / 2, dpi);
    let col2_x = px(16 + (CLIENT_W - 44) / 2 + 12, dpi);

    let add_ctl = |ex: u32, class: &str, text: &str, style: u32, x: i32, y: i32, w: i32, h: i32, id: usize, bold: bool| unsafe {
        let ctl = add_ex(m.hwnd, ex, class, text, style, x, y, w, h, id);
        let f = if bold && m.bold_font != 0 { m.bold_font } else { m.font };
        if f != 0 {
            SendMessageW(ctl, WM_SETFONT, f as usize, 1);
        }
        ctl
    };

    // Section 1: Input & Behavior
    add_ctl(0, "STATIC", "Input, Shortcut && Behavior", 0, left, px(12, dpi), width, px(20, dpi), 0, true);
    add_ctl(0, "STATIC", "Microphone", 0, left, px(36, dpi), px(220, dpi), px(18, dpi), 0, false);
    m.combo = add_ctl(
        0,
        "COMBOBOX",
        "",
        CBS_DROPDOWNLIST as u32 | WS_TABSTOP,
        left,
        px(55, dpi),
        width,
        px(200, dpi),
        ID_COMBO,
        false,
    );
    add_ctl(
        0,
        "STATIC",
        "Shortcut (hold to talk; tap twice for Hands-Free)",
        0,
        left,
        px(88, dpi),
        width,
        px(18, dpi),
        0,
        false,
    );
    m.capture = add_ctl(0, "BUTTON", "", WS_TABSTOP, left, px(108, dpi), width, px(28, dpi), ID_CAPTURE, false);

    add_ctl(0, "STATIC", "Quick preset:", 0, left, px(146, dpi), px(92, dpi), px(18, dpi), 0, false);
    m.shortcut_preset = add_ctl(
        0,
        "COMBOBOX",
        "",
        CBS_DROPDOWNLIST as u32 | WS_TABSTOP,
        px(16 + 96, dpi),
        px(142, dpi),
        px(CLIENT_W - 32 - 96, dpi),
        px(220, dpi),
        ID_SHORTCUT_PRESET,
        false,
    );

    // 2-column checkbox grid
    m.hands_free = add_ctl(
        0,
        "BUTTON",
        "Double-tap Hands-Free (Esc cancels)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        left,
        px(180, dpi),
        col_w,
        px(22, dpi),
        ID_HANDS_FREE,
        false,
    );
    m.latinize = add_ctl(
        0,
        "BUTTON",
        "English tech terms -> Latin",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        col2_x,
        px(180, dpi),
        col_w,
        px(22, dpi),
        ID_LATINIZE,
        false,
    );
    m.sound = add_ctl(
        0,
        "BUTTON",
        "Subtle sound cues",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        left,
        px(206, dpi),
        col_w,
        px(22, dpi),
        ID_SOUND,
        false,
    );
    m.clipboard = add_ctl(
        0,
        "BUTTON",
        "Paste via clipboard (plain-text safe)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        col2_x,
        px(206, dpi),
        col_w,
        px(22, dpi),
        ID_CLIPBOARD,
        false,
    );
    m.live = add_ctl(
        0,
        "BUTTON",
        "Live preview while speaking",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        left,
        px(232, dpi),
        col_w,
        px(22, dpi),
        ID_LIVE,
        false,
    );
    m.start = add_ctl(
        0,
        "BUTTON",
        "Start with Windows",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        col2_x,
        px(232, dpi),
        col_w,
        px(22, dpi),
        ID_START,
        false,
    );

    // Section 2: Optional Custom AI Polish
    add_ctl(
        0,
        "STATIC",
        "Optional Custom AI Polish (Any OpenAI-Compatible Base URL + API Key)",
        0,
        left,
        px(270, dpi),
        width,
        px(20, dpi),
        0,
        true,
    );
    m.ai_enable = add_ctl(
        0,
        "BUTTON",
        "Enable AI Polish (3.5 s cap, silent offline fallback)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        left,
        px(294, dpi),
        width,
        px(22, dpi),
        ID_AI_ENABLE,
        false,
    );
    m.ai_clean = add_ctl(
        0,
        "BUTTON",
        "Also enhance Clean style (otherwise only Formal calls AI)",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        left,
        px(318, dpi),
        width,
        px(22, dpi),
        ID_AI_CLEAN,
        false,
    );

    // Quick preset buttons row
    let preset_gap = 6;
    let total_w_dip = CLIENT_W - 32;
    let p_count = AI_PRESETS.len() as i32;
    let p_w = (total_w_dip - (p_count - 1) * preset_gap) / p_count;
    for (i, preset) in AI_PRESETS.iter().enumerate() {
        let x = px(16 + i as i32 * (p_w + preset_gap), dpi);
        let short_lbl = match preset.label {
            "Ollama (Local)" => "Ollama",
            "LM Studio (Local)" => "LM Studio",
            other => other,
        };
        add_ctl(
            0,
            "BUTTON",
            short_lbl,
            WS_TABSTOP,
            x,
            px(346, dpi),
            px(p_w, dpi),
            px(24, dpi),
            ID_AI_PRESET_BASE + i,
            false,
        );
    }

    let lbl_w = px(92, dpi);
    let fld_x = px(16 + 96, dpi);
    let fld_w = px(CLIENT_W - 32 - 96, dpi);

    add_ctl(0, "STATIC", "Connection:", 0, left, px(382, dpi), lbl_w, px(18, dpi), 0, false);
    m.ai_provider = add_ctl(
        0,
        "COMBOBOX",
        "",
        CBS_DROPDOWNLIST as u32 | WS_TABSTOP,
        fld_x,
        px(378, dpi),
        fld_w,
        px(120, dpi),
        ID_AI_PROVIDER,
        false,
    );
    add_ctl(0, "STATIC", "Base URL:", 0, left, px(412, dpi), lbl_w, px(18, dpi), 0, false);
    m.ai_endpoint = add_ctl(
        WS_EX_CLIENTEDGE,
        "EDIT",
        "",
        WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL,
        fld_x,
        px(408, dpi),
        fld_w,
        px(24, dpi),
        ID_AI_ENDPOINT,
        false,
    );
    add_ctl(0, "STATIC", "Model:", 0, left, px(442, dpi), lbl_w, px(18, dpi), 0, false);
    m.ai_model = add_ctl(
        WS_EX_CLIENTEDGE,
        "EDIT",
        "",
        WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL,
        fld_x,
        px(438, dpi),
        fld_w,
        px(24, dpi),
        ID_AI_MODEL,
        false,
    );

    let has_key = crate::secret::has_ai_api_key();
    let key_label = if has_key { "API Key (saved):" } else { "API Key:" };
    add_ctl(0, "STATIC", key_label, 0, left, px(472, dpi), lbl_w, px(18, dpi), 0, false);
    m.ai_key = add_ctl(
        WS_EX_CLIENTEDGE,
        "EDIT",
        "",
        WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL | ES_PASSWORD,
        fld_x,
        px(468, dpi),
        px(CLIENT_W - 32 - 96 - 110, dpi),
        px(24, dpi),
        ID_AI_KEY,
        false,
    );
    m.ai_clear_key = add_ctl(
        0,
        "BUTTON",
        "Clear saved",
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
        px(CLIENT_W - 16 - 102, dpi),
        px(469, dpi),
        px(102, dpi),
        px(22, dpi),
        ID_AI_CLEAR_KEY,
        false,
    );

    add_ctl(0, "STATIC", "Env fallback:", 0, left, px(502, dpi), lbl_w, px(18, dpi), 0, false);
    m.ai_env = add_ctl(
        WS_EX_CLIENTEDGE,
        "EDIT",
        "",
        WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL,
        fld_x,
        px(498, dpi),
        fld_w,
        px(24, dpi),
        ID_AI_ENV,
        false,
    );

    add_ctl(
        0,
        "BUTTON",
        "Test Connection",
        WS_TABSTOP,
        left,
        px(532, dpi),
        px(124, dpi),
        px(26, dpi),
        ID_AI_TEST,
        false,
    );
    m.ai_status = add_ctl(
        0,
        "STATIC",
        if has_key {
            "API key is saved in Windows Credential Manager (leave blank to keep)."
        } else {
            "Enter any OpenAI-compatible Base URL, model, and API key, then Test."
        },
        0,
        px(16 + 132, dpi),
        px(534, dpi),
        px(CLIENT_W - 32 - 132, dpi),
        px(34, dpi),
        0,
        false,
    );

    // Footer hint + OK / Cancel
    m.hint = add_ctl(0, "STATIC", HINT_START, 0, left, px(578, dpi), width, px(36, dpi), 0, false);
    m.ok = add_ctl(
        0,
        "BUTTON",
        "Save",
        BS_DEFPUSHBUTTON as u32 | WS_TABSTOP,
        px(CLIENT_W - 16 - 88, dpi),
        px(626, dpi),
        px(88, dpi),
        px(28, dpi),
        ID_OK,
        false,
    );
    m.cancel = add_ctl(
        0,
        "BUTTON",
        "Cancel",
        WS_TABSTOP,
        px(CLIENT_W - 16 - 88 - 8 - 88, dpi),
        px(626, dpi),
        px(88, dpi),
        px(28, dpi),
        ID_CANCEL,
        false,
    );

    // Populate Microphone combo
    let none = wide("System default");
    unsafe { SendMessageW(m.combo, CB_ADDSTRING, 0, none.as_ptr() as isize) };
    for name in &m.devices {
        let text = wide(name);
        unsafe { SendMessageW(m.combo, CB_ADDSTRING, 0, text.as_ptr() as isize) };
    }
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

    // Populate Shortcut quick presets combo
    let placeholder = wide("Choose a preset shortcut...");
    unsafe { SendMessageW(m.shortcut_preset, CB_ADDSTRING, 0, placeholder.as_ptr() as isize) };
    for &(label, _) in SHORTCUT_PRESETS {
        let text = wide(label);
        unsafe { SendMessageW(m.shortcut_preset, CB_ADDSTRING, 0, text.as_ptr() as isize) };
    }
    let preset_sel = SHORTCUT_PRESETS
        .iter()
        .position(|(_, cfg)| cfg.eq_ignore_ascii_case(m.chord.trim()))
        .map_or(0, |i| i + 1);
    unsafe { SendMessageW(m.shortcut_preset, CB_SETCURSEL, preset_sel, 0) };

    // Populate AI provider combo
    let p_remote = wide(AiProvider::OpenAiCompat.label());
    let p_local = wide(AiProvider::Ollama.label());
    unsafe {
        SendMessageW(m.ai_provider, CB_ADDSTRING, 0, p_remote.as_ptr() as isize);
        SendMessageW(m.ai_provider, CB_ADDSTRING, 0, p_local.as_ptr() as isize);
    }

    let ai = values.ai_polish.clone().unwrap_or_default();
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

        SendMessageW(m.ai_enable, BM_SETCHECK, mark(ai.enabled), 0);
        SendMessageW(m.ai_clean, BM_SETCHECK, mark(ai.enhance_clean), 0);
        SendMessageW(
            m.ai_provider,
            CB_SETCURSEL,
            match ai.provider {
                AiProvider::OpenAiCompat => 0,
                AiProvider::Ollama => 1,
            },
            0,
        );
        SetWindowTextW(m.ai_endpoint, wide(&ai.endpoint).as_ptr());
        SetWindowTextW(m.ai_model, wide(&ai.model).as_ptr());
        SetWindowTextW(m.ai_env, wide(&ai.api_key_env).as_ptr());
    }
}

unsafe fn add_ex(
    parent: HWND,
    ex: u32,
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
            ex,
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

fn label_for(chord: &str) -> String {
    let shown = Chord::parse(chord).map(|c| c.describe()).unwrap_or_else(|_| chord.to_owned());
    format!("{shown}   (click to change)")
}

unsafe fn read_ai_from_dialog(m: &Model) -> (AiPolishConfig, String, bool) {
    let checked = |ctl: HWND| unsafe { SendMessageW(ctl, BM_GETCHECK, 0, 0) } as usize == BST_CHECKED;
    let prov_sel = unsafe { SendMessageW(m.ai_provider, CB_GETCURSEL, 0, 0) };
    let provider = if prov_sel == 1 { AiProvider::Ollama } else { AiProvider::OpenAiCompat };
    let cfg = AiPolishConfig {
        enabled: checked(m.ai_enable),
        provider,
        endpoint: unsafe { read_edit_text(m.ai_endpoint) }.trim().to_owned(),
        model: unsafe { read_edit_text(m.ai_model) }.trim().to_owned(),
        api_key_env: unsafe { read_edit_text(m.ai_env) }.trim().to_owned(),
        enhance_clean: checked(m.ai_clean),
    };
    let key = unsafe { read_edit_text(m.ai_key) };
    let clear_key = checked(m.ai_clear_key);
    (cfg, key, clear_key)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Model;
    match msg {
        WM_COMMAND => {
            if raw.is_null() {
                return 0;
            }
            let notify = ((wparam >> 16) & 0xffff) as u16;
            let id = (wparam & 0xffff) as usize;
            if notify == CBN_SELCHANGE && id == ID_SHORTCUT_PRESET {
                let m = unsafe { &mut *raw };
                let sel = unsafe { SendMessageW(m.shortcut_preset, CB_GETCURSEL, 0, 0) };
                if sel > 0
                    && let Some(&(label, cfg)) = SHORTCUT_PRESETS.get((sel - 1) as usize)
                {
                    if m.capturing {
                        m.capturing = false;
                        unsafe { stop_capture() };
                    }
                    m.chord = cfg.to_owned();
                    unsafe {
                        SetWindowTextW(m.capture, wide(&label_for(&m.chord)).as_ptr());
                        SetWindowTextW(
                            m.hint,
                            wide(&format!("Selected preset: {label} — click Save to apply.")).as_ptr(),
                        );
                    }
                }
                return 0;
            }
            if notify != 0 {
                return 0;
            }
            if id >= ID_AI_PRESET_BASE && id < ID_AI_PRESET_BASE + AI_PRESETS.len() {
                let preset = &AI_PRESETS[id - ID_AI_PRESET_BASE];
                let m = unsafe { &*raw };
                unsafe {
                    SendMessageW(
                        m.ai_provider,
                        CB_SETCURSEL,
                        match preset.provider {
                            AiProvider::OpenAiCompat => 0,
                            AiProvider::Ollama => 1,
                        },
                        0,
                    );
                    SetWindowTextW(m.ai_endpoint, wide(preset.base_url).as_ptr());
                    SetWindowTextW(m.ai_model, wide(preset.model).as_ptr());
                    SetWindowTextW(
                        m.ai_status,
                        wide(&format!("Loaded {} template — paste API key or edit URL, then Test/Save.", preset.label))
                            .as_ptr(),
                    );
                }
                return 0;
            }
            match id {
                ID_CAPTURE => unsafe { begin_capture(raw) },
                ID_AI_TEST => unsafe { run_ai_test(hwnd, raw) },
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
        WM_AI_TEST => {
            if raw.is_null() {
                return 0;
            }
            let status_ctl = unsafe { (*raw).ai_status };
            let text = AI_TEST.lock().ok().and_then(|mut s| s.message.take());
            if let Some(msg_txt) = text {
                unsafe { SetWindowTextW(status_ctl, wide(&msg_txt).as_ptr()) };
            }
            0
        }
        WM_CLOSE => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            unsafe { stop_capture() };
            if let Ok(mut slot) = AI_TEST.lock()
                && slot.hwnd == hwnd as isize
            {
                slot.hwnd = 0;
                slot.message = None;
            }
            hotkey::set_paused(false);
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
            if !raw.is_null() {
                let m = unsafe { Box::from_raw(raw) };
                if m.font != 0 {
                    unsafe { DeleteObject(m.font as *mut core::ffi::c_void) };
                }
                if m.bold_font != 0 {
                    unsafe { DeleteObject(m.bold_font as *mut core::ffi::c_void) };
                }
            }
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn run_ai_test(hwnd: HWND, raw: *mut Model) {
    let (ai_cfg, draft_key, status_ctl) = {
        let m = unsafe { &*raw };
        let (cfg, key, _) = unsafe { read_ai_from_dialog(m) };
        (cfg, key, m.ai_status)
    };
    unsafe { SetWindowTextW(status_ctl, wide("Testing connection…").as_ptr()) };
    let target_hwnd = hwnd as isize;
    let draft_opt = if draft_key.trim().is_empty() { None } else { Some(draft_key) };
    let _ = thread::Builder::new().name(String::from("walkie-ai-test-dlg")).spawn(move || {
        let res = ai_polish::test_connection(&ai_cfg, draft_opt.as_deref());
        let text = match res {
            Ok(msg) => format!("OK: {msg}"),
            Err(e) => format!("Error: {e}"),
        };
        if let Ok(mut slot) = AI_TEST.lock()
            && slot.hwnd == target_hwnd
        {
            slot.message = Some(text);
            unsafe { PostMessageW(target_hwnd as HWND, WM_AI_TEST, 0, 0) };
        }
    });
}

unsafe fn submit(hwnd: HWND, raw: *mut Model) {
    let (
        combo,
        live_ctl,
        start_ctl,
        hf_ctl,
        lat_ctl,
        snd_ctl,
        clip_ctl,
        devices,
        chord,
        tx,
        ai_cfg,
        ai_key,
        clear_key,
    ) = {
        let m = unsafe { &*raw };
        let (ai_cfg, ai_key, clear_key) = unsafe { read_ai_from_dialog(m) };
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
            ai_cfg,
            ai_key,
            clear_key,
        )
    };
    let sel = unsafe { SendMessageW(combo, CB_GETCURSEL, 0, 0) };
    let device = if sel <= 0 { None } else { devices.get(sel as usize - 1).cloned() };
    let checked =
        |ctl: HWND| unsafe { SendMessageW(ctl, BM_GETCHECK, 0, 0) } as usize == BST_CHECKED;
    let api_key_update = if ai_key.trim().is_empty() { None } else { Some(ai_key) };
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
        ai_polish: Some(ai_cfg),
        ai_api_key_update: api_key_update,
        clear_ai_api_key: clear_key,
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
    let hook =
        unsafe { SetWindowsHookExW(WH_KEYBOARD_LL as i32, Some(capture_hook), std::ptr::null_mut(), 0) };
    if hook.is_null() {
        set_hint_hwnd(hint_ctl, "Could not read the keyboard — a security tool may block it.");
        return;
    }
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
    let (hint_ctl, capture_ctl, preset_ctl, hint_text, button_label, preset_sel) = {
        let m = unsafe { &mut *raw };
        m.capturing = false;
        let hint_text = match result {
            Some(Captured::Chord(chord)) => {
                let text = chord.describe().to_lowercase();
                if Chord::parse(&text).is_ok() {
                    m.chord = text;
                    Some("New shortcut ready. Click Save to keep it.")
                } else {
                    Some("That key is not supported. Use a letter, a number or an F-key.")
                }
            }
            Some(Captured::NeedsModifier) => {
                Some("Typing keys need Ctrl/Alt/Shift/Win — or press F1-F24, PgUp/PgDn, End, Del, Pause, RightCtrl, or Mouse4/5.")
            }
            Some(Captured::Cancelled) => Some("Shortcut unchanged."),
            None => None,
        };
        let preset_sel = SHORTCUT_PRESETS
            .iter()
            .position(|(_, cfg)| cfg.eq_ignore_ascii_case(m.chord.trim()))
            .map_or(0, |i| i + 1);
        (m.hint, m.capture, m.shortcut_preset, hint_text, label_for(&m.chord), preset_sel)
    };
    if let Some(text) = hint_text {
        set_hint_hwnd(hint_ctl, text);
    }
    unsafe {
        SetWindowTextW(capture_ctl, wide(&button_label).as_ptr());
        SendMessageW(preset_ctl, CB_SETCURSEL, preset_sel, 0);
    }
}

fn set_hint_hwnd(hint: HWND, text: &str) {
    unsafe { SetWindowTextW(hint, wide(text).as_ptr()) };
}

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

unsafe extern "system" fn capture_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let pass = |w: WPARAM, l: LPARAM| unsafe { CallNextHookEx(std::ptr::null_mut(), code, w, l) };
    if code < 0 {
        return pass(wparam, lparam);
    }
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

unsafe extern "system" fn capture_mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let pass = |w: WPARAM, l: LPARAM| unsafe { CallNextHookEx(std::ptr::null_mut(), code, w, l) };
    if code < 0 {
        return pass(wparam, lparam);
    }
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
            ai_polish: Some(AiPolishConfig::default()),
            ai_api_key_update: None,
            clear_ai_api_key: false,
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
        assert_eq!(label_for("hyper+q"), "hyper+q   (click to change)");
    }

    #[test]
    fn capture_tracks_swallowed_modifiers_and_ignores_bare_left_click() {
        let mut cap = Capture::empty();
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

        let mut cap = Capture::empty();
        assert_eq!(cap.on_mouse(0x01, true), (false, false));
        assert_eq!(cap.result, None);
        assert_eq!(cap.on_key(0x41, false), (false, false));
    }

    #[test]
    fn all_windows_shortcut_presets_parse_cleanly() {
        for &(label, cfg) in SHORTCUT_PRESETS {
            assert!(
                Chord::parse(cfg).is_ok(),
                "preset {label:?} ({cfg:?}) failed to parse"
            );
        }
    }
}
