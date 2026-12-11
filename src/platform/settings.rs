// SPDX-License-Identifier: GPL-3.0-or-later
//
// Walkie Signal — Modern Windows Settings Dialogs (Light & Dark).
//
// Focused Walkie Signal dialogs matching `home.rs`:
//   - `SettingsMode::ShortcutMic`: Microphone selector, tactile Record Shortcut
//     button, and Quick preset dropdown (zero duplicate checkboxes).
//   - `SettingsMode::AiPolish`: Optional Custom AI Polish presets, OpenAI-compat
//     or local Ollama/LM Studio endpoint, Credential Manager key, and live Test.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush,
    DEFAULT_CHARSET, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW,
    EndPaint, FW_BOLD, FW_NORMAL, FW_SEMIBOLD, FillRect, GetDC, GetDeviceCaps,
    HBRUSH, HDC, InvalidateRect, LOGPIXELSY, OUT_TT_PRECIS, PAINTSTRUCT, ReleaseDC, SelectObject,
    SetBkColor, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::Graphics::GdiPlus::{
    FillModeAlternate, GdipAddPathArc, GdipClosePathFigure, GdipCreateFromHDC, GdipCreatePath,
    GdipCreatePen1, GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath,
    GdipDeletePen, GdipDrawPath, GdipFillPath, GdipSetSmoothingMode, GdiplusStartup,
    GdiplusStartupInput, GdiplusStartupOutput, GpGraphics, GpPath, SmoothingModeAntiAlias,
    UnitPixel,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_OWNERDRAW, CB_ADDSTRING,
    CB_GETCURSEL, CB_SETCURSEL, CBS_DROPDOWNLIST, CallNextHookEx, CreateWindowExW,
    DefWindowProcW, DestroyWindow, DispatchMessageW, EN_CHANGE, ES_AUTOVSCROLL, ES_MULTILINE, ES_WANTRETURN,
    GetClientRect, GetMessageW, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, GWLP_USERDATA, IsDialogMessageW,
    KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_LOWER_IL_INJECTED, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SendMessageW, SetWindowLongPtrW, SetWindowTextW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_CLOSE, WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX,
    WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_PAINT,
    WM_SETFONT, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_CLIPCHILDREN, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use crate::ai_polish::{self, AI_PRESETS, AiPolishConfig, AiProvider};
use crate::app::{Cmd, Event, Settings, SmartRule};
use crate::config::ThemeMode;
use crate::platform::hotkey::{self, Chord};
use crate::platform::icon;

const CLASS_NAME: &str = "Walkie.Settings.Signal";

const WM_CHORD: u32 = 0x8000 + 6;
const WM_AI_TEST: u32 = 0x8000 + 7;

const ES_AUTOHSCROLL: u32 = 0x0080;
const ES_PASSWORD: u32 = 0x0020;

const ID_COMBO: usize = 101;
const ID_CAPTURE: usize = 102;
const ID_SHORTCUT_PRESET: usize = 109;
const ID_SPOKEN: usize = 110;
const ID_WRITTEN: usize = 111;

const CBN_SELCHANGE: u16 = 1;

const SHORTCUT_PRESETS: &[(&str, &str)] = &[
    ("Ctrl + Alt + D (Default)", "ctrl+alt+d"),
    ("Fn (if exposed by your keyboard/driver)", "fn"),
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
const ODS_SELECTED: u32 = 0x0001;
const ODS_FOCUS: u32 = 0x0010;

const SHORTCUT_W: i32 = 480;
const SHORTCUT_H: i32 = 344;

const AI_W: i32 = 540;
const AI_H: i32 = 496;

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

/// Which focused dialog sheet to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsMode {
    ShortcutMic,
    AiPolish,
    Smart(SmartRule),
}

/// Win32 `DRAWITEMSTRUCT` (matches Windows SDK ABI for `WM_DRAWITEM`).
#[repr(C)]
struct DrawItemStruct {
    ctl_type: u32,
    ctl_id: u32,
    item_id: u32,
    item_action: u32,
    item_state: u32,
    hwnd_item: HWND,
    hdc: HDC,
    rc_item: RECT,
    item_data: usize,
}

// ---------------------------------------------------------------------------
// Walkie Signal Palette (matches `home.rs` Light & Dark tokens)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Palette {
    dark: bool,
    canvas: u32,
    surface: u32,
    surface_inset: u32,
    surface_press: u32,
    hairline: u32,
    text_primary: u32,
    text_secondary: u32,
    text_tertiary: u32,
    accent_text: u32,
    accent_fill: u32,
    accent_press: u32,
    accent_tint: u32,
    on_accent: u32,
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
            surface_press: 0x003B_291E, // #1E293B
            hairline: 0x003A_2D23,      // subtle slate border
            text_primary: 0x00FA_F7F4,  // #F4F7FA
            text_secondary: 0x00C6_B4A5,// #A5B4C6
            text_tertiary: 0x008B_7464, // #64748B
            accent_text: 0x00BF_D42D,   // #2DD4BF
            accent_fill: 0x00A6_B814,   // #14B8A6
            accent_press: 0x0088_940D,  // #0D9488
            accent_tint: 0x002E_2C13,   // subtle dark teal tint
            on_accent: 0x00FF_FFFF,
        }
    } else {
        Palette {
            dark: false,
            canvas: 0x00F7_F6F4,        // #F4F6F7
            surface: 0x00FF_FFFF,       // #FFFFFF
            surface_inset: 0x00F2_F1ED, // #EDF1F2
            surface_press: 0x00E4_E2DC, // #DCE2E4
            hairline: 0x00E4_DFDA,      // cool mist border
            text_primary: 0x0021_1B0F,  // #0F1B21
            text_secondary: 0x006C_6555,// #55656C
            text_tertiary: 0x009D_978A, // #8A979D
            accent_text: 0x0072_7C0B,   // #0B7C72
            accent_fill: 0x0088_940E,   // #0E9488
            accent_press: 0x0072_7C0B,  // #0B7C72
            accent_tint: 0x00F0_F4E6,   // #E6F4F0 light teal tint
            on_accent: 0x00FF_FFFF,
        }
    }
}

fn colorref_to_argb(color: u32) -> u32 {
    let r = color & 0xff;
    let g = (color >> 8) & 0xff;
    let b = (color >> 16) & 0xff;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

fn ensure_gdiplus() -> bool {
    static START: OnceLock<bool> = OnceLock::new();
    *START.get_or_init(|| {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let mut token = 0usize;
        let mut output: GdiplusStartupOutput = unsafe { std::mem::zeroed() };
        unsafe { GdiplusStartup(&mut token, &input, &mut output) == 0 }
    })
}

/// Apply Windows 11 immersive dark mode & matching titlebar caption color via `dwmapi.dll`.
unsafe fn apply_dwm_frame(hwnd: HWND, p: Palette) {
    type DwmSetAttr = unsafe extern "system" fn(
        HWND,
        u32,
        *const core::ffi::c_void,
        u32,
    ) -> i32;
    let dll = wide("dwmapi.dll");
    let hmod = unsafe { LoadLibraryW(dll.as_ptr()) };
    if hmod.is_null() {
        return;
    }
    let Some(proc) = (unsafe { GetProcAddress(hmod, c"DwmSetWindowAttribute".as_ptr().cast()) }) else {
        return;
    };
    let set_attr: DwmSetAttr = unsafe { std::mem::transmute(proc) };
    let dark_val: u32 = if p.dark { 1 } else { 0 };
    // 20 = DWMWA_USE_IMMERSIVE_DARK_MODE (Windows 10 20H1+ & Windows 11)
    unsafe {
        let _ = set_attr(hwnd, 20, (&dark_val as *const u32).cast(), 4);
        // 35 = DWMWA_CAPTION_COLOR, 36 = DWMWA_TEXT_COLOR (Windows 11)
        let _ = set_attr(hwnd, 35, (&p.canvas as *const u32).cast(), 4);
        let _ = set_attr(hwnd, 36, (&p.text_primary as *const u32).cast(), 4);
    }
}

unsafe fn gdip_round_rect(
    hdc: HDC,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    fill: Option<u32>,
    stroke: Option<(u32, f32)>,
) {
    if !ensure_gdiplus() || w <= 1.0 || h <= 1.0 {
        return;
    }
    let mut g: *mut GpGraphics = std::ptr::null_mut();
    if unsafe { GdipCreateFromHDC(hdc, &mut g) } != 0 || g.is_null() {
        return;
    }
    unsafe {
        GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        let mut path: *mut GpPath = std::ptr::null_mut();
        if GdipCreatePath(FillModeAlternate, &mut path) == 0 && !path.is_null() {
            let rad = r.min(w * 0.5).min(h * 0.5).max(0.5);
            let d = rad * 2.0;
            GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
            GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
            GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
            GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
            GdipClosePathFigure(path);

            if let Some(col) = fill {
                let mut brush = std::ptr::null_mut();
                if GdipCreateSolidFill(colorref_to_argb(col), &mut brush) == 0 && !brush.is_null() {
                    GdipFillPath(g, brush.cast(), path);
                    GdipDeleteBrush(brush.cast());
                }
            }
            if let Some((col, width)) = stroke {
                let mut pen = std::ptr::null_mut();
                if GdipCreatePen1(colorref_to_argb(col), width, UnitPixel, &mut pen) == 0 && !pen.is_null() {
                    GdipDrawPath(g, pen, path);
                    GdipDeletePen(pen);
                }
            }
            GdipDeletePath(path);
        }
        GdipDeleteGraphics(g);
    }
}

// ---------------------------------------------------------------------------
// Low-level Capture State Machine (unchanged semantics — supports every key)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Captured {
    Chord(Chord),
    Cancelled,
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
                if !self.busy && self.lone == 0 {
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
            self.result = Some(Captured::Chord(chord));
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
    mode: SettingsMode,
    palette: Palette,
    base: Settings,
    dpi: i32,
    font: isize,
    bold_font: isize,
    title_font: isize,
    overline_font: isize,
    canvas_brush: HBRUSH,
    surface_brush: HBRUSH,
    inset_brush: HBRUSH,
    chord: String,
    devices: Vec<String>,
    capturing: bool,
    combo: HWND,
    capture: HWND,
    shortcut_preset: HWND,
    spoken: HWND,
    written: HWND,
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
    if hwnd.is_null() {
        return String::new();
    }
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
    theme: ThemeMode,
    mode: SettingsMode,
) -> Result<SettingsWindow, String> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, String>>();
    let handle = thread::Builder::new()
        .name(String::from("walkie-settings"))
        .spawn(move || run(tx, values, devices, theme, mode, ready_tx))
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
    theme: ThemeMode,
    mode: SettingsMode,
    ready: Sender<Result<isize, String>>,
) {
    hotkey::set_paused(true);
    let dpi = screen_dpi();
    let pal = palette(resolve_dark(theme));
    let (client_w, client_h, win_title) = match mode {
        SettingsMode::ShortcutMic => (SHORTCUT_W, SHORTCUT_H, "Walkie · Shortcut & Microphone"),
        SettingsMode::AiPolish => (AI_W, AI_H, "Walkie · Custom AI Polish"),
        SettingsMode::Smart(SmartRule::Vocabulary) => (480, 278, "Walkie · Add vocabulary rule"),
        SettingsMode::Smart(SmartRule::Snippet) => (480, 344, "Walkie · Add voice snippet"),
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
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);

        let style = WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let mut frame = RECT { left: 0, top: 0, right: px(client_w, dpi), bottom: px(client_h, dpi) };
        AdjustWindowRectEx(&mut frame, style, 0, 0);
        let width = frame.right - frame.left;
        let height = frame.bottom - frame.top;
        let x = (GetSystemMetrics(SM_CXSCREEN) - width) / 2;
        let y = ((GetSystemMetrics(SM_CYSCREEN) - height) / 3).max(24);
        let title = wide(win_title);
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
        apply_dwm_frame(hwnd, pal);

        let make_font = |size: i32, weight: u32| {
            let face = wide("Segoe UI");
            CreateFontW(
                -px(size, dpi),
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_TT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                0,
                face.as_ptr(),
            ) as isize
        };
        let font = make_font(13, FW_NORMAL);
        let bold_font = make_font(13, FW_SEMIBOLD);
        let title_font = make_font(18, FW_BOLD);
        let overline_font = make_font(10, FW_BOLD);

        let canvas_brush = CreateSolidBrush(pal.canvas);
        let surface_brush = CreateSolidBrush(pal.surface);
        let inset_brush = CreateSolidBrush(pal.surface_inset);

        let mut model = Box::new(Model {
            hwnd,
            tx,
            mode,
            palette: pal,
            base: values.clone(),
            dpi,
            font,
            bold_font,
            title_font,
            overline_font,
            canvas_brush,
            surface_brush,
            inset_brush,
            chord: values.chord.clone(),
            devices,
            capturing: false,
            combo: std::ptr::null_mut(),
            capture: std::ptr::null_mut(),
            shortcut_preset: std::ptr::null_mut(),
            spoken: std::ptr::null_mut(),
            written: std::ptr::null_mut(),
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

        match mode {
            SettingsMode::ShortcutMic => fill_shortcut_mic(&mut model, &values),
            SettingsMode::AiPolish => fill_ai_polish(&mut model, &values),
            SettingsMode::Smart(kind) => fill_smart_rule(&mut model, kind),
        }

        if let Ok(mut slot) = AI_TEST.lock() {
            slot.hwnd = hwnd as isize;
            slot.message = None;
        }
        let raw = Box::into_raw(model);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        InvalidateRect(hwnd, std::ptr::null(), 1);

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

unsafe fn add_ctl(
    m: &Model,
    ex: u32,
    class: &str,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: usize,
    bold: bool,
) -> HWND {
    let dpi = m.dpi;
    let ctl = unsafe {
        add_ex(
            m.hwnd,
            ex,
            class,
            text,
            style,
            px(x, dpi),
            px(y, dpi),
            px(w, dpi),
            px(h, dpi),
            id,
        )
    };
    let f = if bold && m.bold_font != 0 { m.bold_font } else { m.font };
    if f != 0 {
        unsafe { SendMessageW(ctl, WM_SETFONT, f as usize, 1) };
    }
    ctl
}

unsafe fn fill_smart_rule(model: &mut Model, kind: SmartRule) {
    let (label, height, style) = match kind {
        SmartRule::Vocabulary => ("Replace with", 26, ES_AUTOHSCROLL),
        SmartRule::Snippet => (
            "Text to insert",
            92,
            WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
        ),
    };
    let edit = WS_TABSTOP | WS_BORDER;
    let button = BS_OWNERDRAW as u32 | WS_TABSTOP;
    let footer = 200 + height;
    unsafe {
        add_ctl(model, 0, "STATIC", "Spoken phrase", 0, 32, 66, 416, 18, 0, false);
        model.spoken = add_ctl(model, 0, "EDIT", "", edit | ES_AUTOHSCROLL, 32, 88, 416, 26, ID_SPOKEN, false);
        add_ctl(model, 0, "STATIC", label, 0, 32, 128, 416, 18, 0, false);
        model.written = add_ctl(model, 0, "EDIT", "", edit | style, 32, 150, 416, height, ID_WRITTEN, false);
        model.hint = add_ctl(model, 0, "STATIC", "", 0, 18, footer + 6, 252, 20, 0, false);
        model.cancel = add_ctl(model, 0, "BUTTON", "Cancel", button, 282, footer, 86, 32, ID_CANCEL, true);
        model.ok = add_ctl(model, 0, "BUTTON", "Add", button, 378, footer, 86, 32, ID_OK, true);
        SetFocus(model.spoken);
    }
}

unsafe fn fill_shortcut_mic(m: &mut Model, values: &Settings) {
    // Card 1 (x=16..464, y=50..124): Microphone
    m.combo = unsafe {
        add_ctl(
            m,
            0,
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST as u32 | WS_TABSTOP,
            32,
            82,
            416,
            220,
            ID_COMBO,
            false,
        )
    };

    // Card 2 (x=16..464, y=136..278): Push-to-Talk Shortcut
    m.capture = unsafe {
        add_ctl(
            m,
            0,
            "BUTTON",
            &label_for(&m.chord),
            BS_OWNERDRAW as u32 | WS_TABSTOP,
            32,
            170,
            416,
            38,
            ID_CAPTURE,
            true,
        )
    };
    unsafe {
        add_ctl(m, 0, "STATIC", "Quick preset:", 0, 32, 222, 86, 18, 0, false);
    }
    m.shortcut_preset = unsafe {
        add_ctl(
            m,
            0,
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST as u32 | WS_TABSTOP,
            122,
            218,
            326,
            240,
            ID_SHORTCUT_PRESET,
            false,
        )
    };

    // Footer (y=292..326)
    m.hint = unsafe {
        add_ctl(
            m,
            0,
            "STATIC",
            "Changes apply on the next dictation.",
            0,
            18,
            299,
            256,
            20,
            0,
            false,
        )
    };
    m.cancel = unsafe {
        add_ctl(m, 0, "BUTTON", "Cancel", BS_OWNERDRAW as u32 | WS_TABSTOP, 282, 292, 86, 32, ID_CANCEL, true)
    };
    m.ok = unsafe {
        add_ctl(m, 0, "BUTTON", "Save", BS_OWNERDRAW as u32 | WS_TABSTOP, 378, 292, 86, 32, ID_OK, true)
    };

    // Populate Microphone dropdown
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

    // Populate Quick presets dropdown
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
}

unsafe fn fill_ai_polish(m: &mut Model, values: &Settings) {
    let ai = values.ai_polish.clone().unwrap_or_default();
    let mark = |on: bool| if on { BST_CHECKED } else { 0 };

    // Card 1 (x=16..524, y=50..186): Toggles + 6 Preset Chips
    m.ai_enable = unsafe {
        add_ctl(
            m,
            0,
            "BUTTON",
            "Enable AI Polish (3.5 s cap, silent offline fallback)",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
            32,
            82,
            476,
            20,
            ID_AI_ENABLE,
            false,
        )
    };
    m.ai_clean = unsafe {
        add_ctl(
            m,
            0,
            "BUTTON",
            "Also enhance Clean style (otherwise only Formal calls AI)",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
            32,
            106,
            476,
            20,
            ID_AI_CLEAN,
            false,
        )
    };

    let n_presets = AI_PRESETS.len() as i32;
    let gap = 6;
    let chip_w = (476 - gap * (n_presets - 1)) / n_presets;
    for (idx, preset) in AI_PRESETS.iter().enumerate() {
        let x = 32 + (idx as i32) * (chip_w + gap);
        unsafe {
            add_ctl(
                m,
                0,
                "BUTTON",
                preset.label,
                BS_OWNERDRAW as u32 | WS_TABSTOP,
                x,
                138,
                chip_w,
                30,
                ID_AI_PRESET_BASE + idx,
                true,
            );
        }
    }

    // Card 2 (x=16..524, y=198..432): Endpoint & Credentials
    unsafe { add_ctl(m, 0, "STATIC", "Connection:", 0, 32, 234, 86, 18, 0, false) };
    m.ai_provider = unsafe {
        add_ctl(
            m,
            0,
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST as u32 | WS_TABSTOP,
            122,
            230,
            386,
            140,
            ID_AI_PROVIDER,
            false,
        )
    };

    unsafe { add_ctl(m, 0, "STATIC", "Base URL:", 0, 32, 268, 86, 18, 0, false) };
    m.ai_endpoint = unsafe {
        add_ctl(
            m,
            0,
            "EDIT",
            "",
            WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL,
            122,
            264,
            386,
            24,
            ID_AI_ENDPOINT,
            false,
        )
    };

    unsafe { add_ctl(m, 0, "STATIC", "Model:", 0, 32, 300, 86, 18, 0, false) };
    m.ai_model = unsafe {
        add_ctl(
            m,
            0,
            "EDIT",
            "",
            WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL,
            122,
            296,
            386,
            24,
            ID_AI_MODEL,
            false,
        )
    };

    unsafe { add_ctl(m, 0, "STATIC", "API Key:", 0, 32, 332, 86, 18, 0, false) };
    m.ai_key = unsafe {
        add_ctl(
            m,
            0,
            "EDIT",
            "",
            WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL | ES_PASSWORD,
            122,
            328,
            280,
            24,
            ID_AI_KEY,
            false,
        )
    };
    m.ai_clear_key = unsafe {
        add_ctl(
            m,
            0,
            "BUTTON",
            "Clear saved",
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP,
            410,
            330,
            98,
            20,
            ID_AI_CLEAR_KEY,
            false,
        )
    };

    unsafe { add_ctl(m, 0, "STATIC", "Env fallback:", 0, 32, 364, 86, 18, 0, false) };
    m.ai_env = unsafe {
        add_ctl(
            m,
            0,
            "EDIT",
            "",
            WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL,
            122,
            360,
            386,
            24,
            ID_AI_ENV,
            false,
        )
    };

    unsafe {
        add_ctl(
            m,
            0,
            "BUTTON",
            "Test Connection",
            BS_OWNERDRAW as u32 | WS_TABSTOP,
            32,
            394,
            126,
            28,
            ID_AI_TEST,
            true,
        );
    }
    m.ai_status = unsafe {
        add_ctl(
            m,
            0,
            "STATIC",
            if crate::secret::has_ai_api_key(&ai) {
                "API key is saved in Windows Credential Manager (leave blank to keep)."
            } else {
                "Enter any OpenAI-compatible Base URL, model, and API key, then Test."
            },
            0,
            168,
            392,
            340,
            32,
            0,
            false,
        )
    };

    // Footer (y=446..480)
    m.hint = unsafe {
        add_ctl(
            m,
            0,
            "STATIC",
            "Keys are saved separately for each provider and Base URL.",
            0,
            18,
            446,
            314,
            32,
            0,
            false,
        )
    };
    m.cancel = unsafe {
        add_ctl(m, 0, "BUTTON", "Cancel", BS_OWNERDRAW as u32 | WS_TABSTOP, 342, 448, 86, 32, ID_CANCEL, true)
    };
    m.ok = unsafe {
        add_ctl(m, 0, "BUTTON", "Save", BS_OWNERDRAW as u32 | WS_TABSTOP, 438, 448, 86, 32, ID_OK, true)
    };

    // Populate AI fields
    let p_remote = wide(AiProvider::OpenAiCompat.label());
    let p_local = wide(AiProvider::Ollama.label());
    unsafe {
        SendMessageW(m.ai_provider, CB_ADDSTRING, 0, p_remote.as_ptr() as isize);
        SendMessageW(m.ai_provider, CB_ADDSTRING, 0, p_local.as_ptr() as isize);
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
            id as *mut core::ffi::c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    }
}

fn label_for(chord: &str) -> String {
    let shown = Chord::parse(chord).map(|c| c.describe()).unwrap_or_else(|_| chord.to_owned());
    format!("{shown}   (click to change)")
}

fn chord_display(chord: &str) -> String {
    Chord::parse(chord).map(|c| c.describe()).unwrap_or_else(|_| chord.to_owned())
}

unsafe fn paint_dialog(hwnd: HWND, m: &Model) {
    let mut ps: PAINTSTRUCT = unsafe { std::mem::zeroed() };
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc.is_null() {
        return;
    }
    let dpi = m.dpi;
    let p = m.palette;
    let mut rc: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(hwnd, &mut rc) };
    unsafe { FillRect(hdc, &rc, m.canvas_brush) };

    let draw_text = |text: &str, x: i32, y: i32, w: i32, h: i32, font: isize, color: u32| unsafe {
        let mut r = RECT {
            left: px(x, dpi),
            top: px(y, dpi),
            right: px(x + w, dpi),
            bottom: px(y + h, dpi),
        };
        let old = SelectObject(hdc, font as *mut core::ffi::c_void);
        SetBkMode(hdc, TRANSPARENT as i32);
        SetTextColor(hdc, color);
        let mut wtxt = wide(text);
        DrawTextW(hdc, wtxt.as_mut_ptr(), -1, &mut r, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        SelectObject(hdc, old);
    };

    let draw_card = |x: i32, y: i32, w: i32, h: i32| unsafe {
        gdip_round_rect(
            hdc,
            px(x, dpi) as f32 + 0.5,
            px(y, dpi) as f32 + 0.5,
            px(w, dpi) as f32 - 1.0,
            px(h, dpi) as f32 - 1.0,
            px(12, dpi) as f32,
            Some(p.surface),
            Some((p.hairline, 1.0)),
        );
    };

    match m.mode {
        SettingsMode::Smart(kind) => {
            let (title, height) = match kind {
                SmartRule::Vocabulary => ("Add vocabulary rule", 142),
                SmartRule::Snippet => ("Add voice snippet", 208),
            };
            draw_text(title, 18, 14, 440, 26, m.title_font, p.text_primary);
            draw_card(16, 50, 448, height);
        }
        SettingsMode::ShortcutMic => {
            draw_text("Shortcut & Microphone", 18, 14, 380, 26, m.title_font, p.text_primary);
            draw_card(16, 50, 448, 74);
            draw_text("MICROPHONE", 32, 60, 200, 16, m.overline_font, p.accent_text);

            draw_card(16, 136, 448, 142);
            draw_text("PUSH-TO-TALK SHORTCUT", 32, 146, 260, 16, m.overline_font, p.accent_text);
            draw_text(
                "Hold to talk · Double-tap for Hands-Free · Esc cancels.",
                32,
                252,
                416,
                18,
                m.font,
                p.text_tertiary,
            );
        }
        SettingsMode::AiPolish => {
            draw_text("Custom AI Polish", 18, 14, 380, 26, m.title_font, p.text_primary);
            draw_card(16, 50, 508, 136);
            draw_text("AI POLISH & QUICK PRESETS", 32, 60, 280, 16, m.overline_font, p.accent_text);

            draw_card(16, 198, 508, 234);
            draw_text("ENDPOINT & CREDENTIALS", 32, 208, 280, 16, m.overline_font, p.accent_text);
        }
    }

    unsafe { EndPaint(hwnd, &ps) };
}

unsafe fn draw_owner_button(m: &Model, dis: &DrawItemStruct) {
    let id = dis.ctl_id as usize;
    let p = m.palette;
    let dpi = m.dpi;
    let rc = dis.rc_item;
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;
    let pressed = (dis.item_state & ODS_SELECTED) != 0;
    let focused = (dis.item_state & ODS_FOCUS) != 0;

    // Fill outer corners seamlessly with the underlying surface or canvas color.
    let on_canvas = id == ID_OK || id == ID_CANCEL;
    unsafe { FillRect(dis.hdc, &rc, if on_canvas { m.canvas_brush } else { m.surface_brush }) };

    if id == ID_CAPTURE {
        let (fill, border, border_w) = if m.capturing {
            (p.accent_tint, p.accent_fill, 1.8)
        } else if pressed {
            (p.surface_press, p.accent_fill, 1.4)
        } else {
            (p.surface_inset, if focused { p.accent_fill } else { p.hairline }, 1.2)
        };
        unsafe {
            gdip_round_rect(
                dis.hdc,
                rc.left as f32 + 0.5,
                rc.top as f32 + 0.5,
                w - 1.0,
                h - 1.0,
                px(9, dpi) as f32,
                Some(fill),
                Some((border, border_w)),
            );
            SetBkMode(dis.hdc, TRANSPARENT as i32);
        }
        if m.capturing {
            let mut txt = wide("Press any key or mouse button…  (Esc cancels)");
            let mut tr = rc;
            let old = unsafe { SelectObject(dis.hdc, m.bold_font as *mut core::ffi::c_void) };
            unsafe {
                SetTextColor(dis.hdc, p.accent_text);
                DrawTextW(dis.hdc, txt.as_mut_ptr(), -1, &mut tr, 0x01 | DT_VCENTER | DT_SINGLELINE);
                SelectObject(dis.hdc, old);
            }
        } else {
            // Left: crisp current shortcut keycap label; Right: teal "Click to record key" prompt.
            let key_label = chord_display(&m.chord);
            let mut left_rc = RECT {
                left: rc.left + px(14, dpi),
                top: rc.top,
                right: rc.left + (rc.right - rc.left) / 2 + px(30, dpi),
                bottom: rc.bottom,
            };
            let mut right_rc = RECT {
                left: rc.left + (rc.right - rc.left) / 2,
                top: rc.top,
                right: rc.right - px(14, dpi),
                bottom: rc.bottom,
            };
            let old = unsafe { SelectObject(dis.hdc, m.bold_font as *mut core::ffi::c_void) };
            unsafe {
                SetTextColor(dis.hdc, p.text_primary);
                let mut wk = wide(&key_label);
                DrawTextW(dis.hdc, wk.as_mut_ptr(), -1, &mut left_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                SetTextColor(dis.hdc, p.accent_text);
                let mut wp = wide("Click to record key");
                // 0x02 = DT_RIGHT
                DrawTextW(dis.hdc, wp.as_mut_ptr(), -1, &mut right_rc, 0x02 | DT_VCENTER | DT_SINGLELINE);
                SelectObject(dis.hdc, old);
            }
        }
        return;
    }

    let is_primary = id == ID_OK;
    let (fill, border, text_col) = if is_primary {
        (if pressed { p.accent_press } else { p.accent_fill }, None, p.on_accent)
    } else {
        (
            if pressed { p.surface_press } else { p.surface_inset },
            Some((if focused { p.accent_fill } else { p.hairline }, 1.0)),
            p.text_primary,
        )
    };
    unsafe {
        gdip_round_rect(
            dis.hdc,
            rc.left as f32 + 0.5,
            rc.top as f32 + 0.5,
            w - 1.0,
            h - 1.0,
            px(8, dpi) as f32,
            Some(fill),
            border,
        );
    }

    let label = unsafe { read_edit_text(dis.hwnd_item) };
    let mut tr = rc;
    let old = unsafe { SelectObject(dis.hdc, m.bold_font as *mut core::ffi::c_void) };
    unsafe {
        SetBkMode(dis.hdc, TRANSPARENT as i32);
        SetTextColor(dis.hdc, text_col);
        let mut wl = wide(&label);
        // 0x01 = DT_CENTER
        DrawTextW(dis.hdc, wl.as_mut_ptr(), -1, &mut tr, 0x01 | DT_VCENTER | DT_SINGLELINE);
        SelectObject(dis.hdc, old);
    }
}

unsafe fn read_ai_from_dialog(m: &Model) -> (AiPolishConfig, String, bool) {
    let checked = |ctl: HWND| unsafe { SendMessageW(ctl, BM_GETCHECK, 0, 0) } as usize == BST_CHECKED;
    let prov_sel = unsafe { SendMessageW(m.ai_provider, CB_GETCURSEL, 0, 0) };
    let provider = if prov_sel == 1 { AiProvider::Ollama } else { AiProvider::OpenAiCompat };
    let mut cfg = AiPolishConfig {
        enabled: checked(m.ai_enable),
        provider,
        endpoint: unsafe { read_edit_text(m.ai_endpoint) }.trim().to_owned(),
        model: unsafe { read_edit_text(m.ai_model) }.trim().to_owned(),
        api_key_env: unsafe { read_edit_text(m.ai_env) }.trim().to_owned(),
        enhance_clean: checked(m.ai_clean),
    };
    if let Some(previous) = &m.base.ai_polish {
        cfg.discard_inherited_env(previous);
    }
    let key = unsafe { read_edit_text(m.ai_key) };
    let clear_key = checked(m.ai_clear_key);
    (cfg, key, clear_key)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Model;
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            if !raw.is_null() {
                unsafe { paint_dialog(hwnd, &*raw) };
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DRAWITEM => {
            if !raw.is_null() && lparam != 0 {
                let dis = unsafe { &*(lparam as *const DrawItemStruct) };
                unsafe { draw_owner_button(&*raw, dis) };
                return 1;
            }
            0
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            if !raw.is_null() {
                let m = unsafe { &*raw };
                let hdc = wparam as HDC;
                let ctl = lparam as HWND;
                let on_canvas = ctl == m.hint;
                let is_checkbox = ctl == m.ai_enable || ctl == m.ai_clean || ctl == m.ai_clear_key;
                let text_col = if is_checkbox { m.palette.text_primary } else { m.palette.text_secondary };
                let (bg_col, brush) = if on_canvas {
                    (m.palette.canvas, m.canvas_brush)
                } else {
                    (m.palette.surface, m.surface_brush)
                };
                unsafe {
                    SetTextColor(hdc, text_col);
                    SetBkColor(hdc, bg_col);
                }
                return brush as isize;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            if !raw.is_null() {
                let m = unsafe { &*raw };
                let hdc = wparam as HDC;
                unsafe {
                    SetTextColor(hdc, m.palette.text_primary);
                    SetBkColor(hdc, m.palette.surface_inset);
                }
                return m.inset_brush as isize;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_COMMAND => {
            if raw.is_null() {
                return 0;
            }
            let notify = ((wparam >> 16) & 0xffff) as u16;
            let id = (wparam & 0xffff) as usize;
            if (id == ID_AI_ENDPOINT && u32::from(notify) == EN_CHANGE)
                || (id == ID_AI_PROVIDER && notify == CBN_SELCHANGE)
            {
                let model = unsafe { &*raw };
                unsafe {
                    SetWindowTextW(model.ai_key, wide("").as_ptr());
                    SetWindowTextW(model.ai_env, wide("").as_ptr());
                    SendMessageW(model.ai_clear_key, BM_SETCHECK, 0, 0);
                    SetWindowTextW(model.ai_status, wide("Destination changed. Test before saving.").as_ptr());
                }
                return 0;
            }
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
                        InvalidateRect(m.capture, std::ptr::null(), 1);
                        SetWindowTextW(
                            m.hint,
                            wide(&format!("Selected: {label} — click Save.")).as_ptr(),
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
                    SetWindowTextW(m.ai_key, wide("").as_ptr());
                    SetWindowTextW(m.ai_env, wide("").as_ptr());
                    SendMessageW(m.ai_clear_key, BM_SETCHECK, 0, 0);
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
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
            if !raw.is_null() {
                let m = unsafe { Box::from_raw(raw) };
                for f in [m.font, m.bold_font, m.title_font, m.overline_font] {
                    if f != 0 {
                        unsafe { DeleteObject(f as *mut core::ffi::c_void) };
                    }
                }
                for b in [m.canvas_brush, m.surface_brush, m.inset_brush] {
                    if !b.is_null() {
                        unsafe { DeleteObject(b as *mut core::ffi::c_void) };
                    }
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
        let (cfg, key, clear) = unsafe { read_ai_from_dialog(m) };
        let draft = if clear { Some(String::new()) } else { Some(key).filter(|key| !key.trim().is_empty()) };
        (cfg, draft, m.ai_status)
    };
    unsafe { SetWindowTextW(status_ctl, wide("Testing connection…").as_ptr()) };
    let target_hwnd = hwnd as isize;
    let _ = thread::Builder::new().name(String::from("walkie-ai-test-dlg")).spawn(move || {
        let res = ai_polish::test_connection(&ai_cfg, draft_key.as_deref());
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
    let (command, tx) = {
        let m = unsafe { &*raw };
        let command = match m.mode {
            SettingsMode::Smart(kind) => {
                let spoken = unsafe { read_edit_text(m.spoken) };
                let written = unsafe { read_edit_text(m.written) };
                let Some(command) = kind.command(&spoken, &written) else {
                    set_hint_hwnd(m.hint, "Please fill in both fields.");
                    unsafe { SetFocus(if spoken.trim().is_empty() { m.spoken } else { m.written }) };
                    return;
                };
                command
            }
            SettingsMode::ShortcutMic => {
                let sel = unsafe { SendMessageW(m.combo, CB_GETCURSEL, 0, 0) };
                Cmd::ApplySettings {
                    device: if sel <= 0 { None } else { m.devices.get(sel as usize - 1).cloned() },
                    chord: m.chord.clone(),
                }
            }
            SettingsMode::AiPolish => {
                let (ai_cfg, ai_key, clear_key) = unsafe { read_ai_from_dialog(m) };
                Cmd::SaveAiPolish {
                    config: Box::new(ai_cfg),
                    api_key_update: (!ai_key.trim().is_empty()).then_some(ai_key),
                    clear_api_key: clear_key,
                }
            }
        };
        (command, m.tx.clone())
    };
    let _ = tx.send(Event::Cmd(command));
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
        SetWindowTextW(capture_ctl, wide("Press any key or mouse button — Esc cancels").as_ptr());
        InvalidateRect(capture_ctl, std::ptr::null(), 1);
    }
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
                    Some("That key is not supported.")
                }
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
        InvalidateRect(capture_ctl, std::ptr::null(), 1);
        SendMessageW(preset_ctl, CB_SETCURSEL, preset_sel, 0);
    }
}

fn set_hint_hwnd(hint: HWND, text: &str) {
    if !hint.is_null() {
        unsafe { SetWindowTextW(hint, wide(text).as_ptr()) };
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DeliveryMode;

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
        };
        let devices = vec![String::from("Microphone (Test)"), String::from("Line in")];
        for mode in [
            SettingsMode::ShortcutMic,
            SettingsMode::AiPolish,
            SettingsMode::Smart(SmartRule::Vocabulary),
            SettingsMode::Smart(SmartRule::Snippet),
        ] {
            let window = open(tx.clone(), values.clone(), devices.clone(), ThemeMode::System, mode)
                .expect("the window is created");
            assert!(window.is_open());
            window.close();
        }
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
