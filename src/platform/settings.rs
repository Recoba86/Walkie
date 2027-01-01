// SPDX-License-Identifier: GPL-3.0-or-later
//
// Walkie Signal — Modern Windows Settings Dialogs (Light & Dark).
//
// Focused Walkie Signal dialogs matching `home.rs`:
//   - `SettingsMode::ShortcutMic`: Microphone selector, tactile Record Shortcut
//     button, and Quick preset dropdown (zero duplicate checkboxes).
//   - `SettingsMode::AiPolish`: Shared AI connection (Writing & Translate) —
//     provider presets, OpenAI-compat or local Ollama/LM Studio endpoint,
//     Credential Manager key, and live Test.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush,
    DEFAULT_CHARSET, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW,
    EndPaint, FW_BOLD, FW_NORMAL, FW_SEMIBOLD, FillRect,
    HBRUSH, HDC, InvalidateRect, OUT_TT_PRECIS, PAINTSTRUCT, SelectObject,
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
    BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_OWNERDRAW, CB_ADDSTRING,
    CB_GETCURSEL, CB_SETCURSEL, CBS_DROPDOWNLIST, CallNextHookEx, CreateWindowExW,
    DefWindowProcW, DestroyWindow, DispatchMessageW, EN_CHANGE, ES_AUTOVSCROLL, ES_MULTILINE, ES_WANTRETURN,
    GetClientRect, GetMessageW,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, GWLP_USERDATA, IsDialogMessageW,
    KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_LOWER_IL_INJECTED, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SendMessageW, SetWindowLongPtrW, SetWindowTextW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_CLOSE, WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX,
    WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_PAINT,
    WM_SETFONT, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_CLIPCHILDREN, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

use crate::ai_polish::{self, AI_PRESETS, AiPolishConfig, AiProvider};
use crate::app::{Cmd, Event, Settings, SmartRule};
use crate::config::ThemeMode;
use crate::platform::home;
use crate::platform::hotkey::{self, Chord};
use crate::platform::icon;

const CLASS_NAME: &str = "Walkie.Settings.Signal";

const WM_CHORD: u32 = 0x8000 + 6;
const WM_AI_TEST: u32 = 0x8000 + 7;
const WM_PROFILE_SAVED: u32 = 0x8000 + 8;
const WM_AI_CHECKED: u32 = 0x8000 + 9;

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
const ID_AI_PROVIDER: usize = 122;
const ID_AI_ENDPOINT: usize = 123;
const ID_AI_MODEL: usize = 124;
const ID_AI_KEY: usize = 125;
const ID_AI_CLEAR_KEY: usize = 126;
const ID_AI_ENV: usize = 127;
const ID_AI_TEST: usize = 128;
const ID_AI_PRESET_BASE: usize = 140;
const ID_PROFILE: usize = 200;
const ID_ADD_PROFILE: usize = 201;
const ID_RESET_PROFILE: usize = 202;
const ID_PROFILE_SHORTCUT: usize = 203;
const ID_MOVE_UP: usize = 204;
const ID_MOVE_DOWN: usize = 205;
const ID_RECORD_CYCLE: usize = 206;

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;

const BST_CHECKED: usize = 1;
const ODS_SELECTED: u32 = 0x0001;
const ODS_FOCUS: u32 = 0x0010;

const SHORTCUT_W: i32 = 480;
const SHORTCUT_H: i32 = 344;

const AI_W: i32 = 540;
const AI_H: i32 = 454;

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
    Translations,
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
pub(crate) struct Palette {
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

pub(crate) fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            dark: true,
            canvas: 0x001B_130E,        // #0E131B
            surface: 0x0027_1C15,       // #151C27
            surface_inset: 0x0022_1710, // #101722
            surface_press: 0x003B_291E, // #1E293B
            hairline: 0x004B_3D31,      // subtle slate border
            text_primary: 0x00FA_F7F4,  // #F4F7FA
            text_secondary: 0x00C6_B4A5,// #A5B4C6
            text_tertiary: 0x00C3_AD9D, // #9DADC3
            accent_text: 0x00BF_D42D,   // #2DD4BF
            accent_fill: 0x00A6_B814,   // #14B8A6
            accent_press: 0x009F_B010,  // #10B09F
            accent_tint: 0x002E_2C13,   // subtle dark teal tint
            on_accent: 0x001B_130E,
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
            text_tertiary: 0x006D_6256, // #56626D
            accent_text: 0x005B_6408,   // #08645B
            accent_fill: 0x0066_7009,   // #097066
            accent_press: 0x0052_5A07,  // #075A52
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
pub(crate) unsafe fn apply_dwm_frame(hwnd: HWND, p: Palette) {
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
// Low-level Capture State Machine (supports every key)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Captured {
    Chord(Chord),
    Cancelled,
}

struct Capture {
    hwnd: isize,
    notify_msg: u32,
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
            notify_msg: WM_CHORD,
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

    /// Releasing one side of a modifier leaves it set while the other side is down.
    fn set_modifier(&mut self, vk: u16, down: bool) {
        let held = |keys: &[u16]| down || keys.iter().any(|&key| self.swallowed[key as usize]);
        match vk {
            VK_CONTROL | VK_LCONTROL | VK_RCONTROL => self.ctrl = held(&[VK_CONTROL, VK_LCONTROL, VK_RCONTROL]),
            VK_MENU | VK_LMENU | VK_RMENU => self.alt = held(&[VK_MENU, VK_LMENU, VK_RMENU]),
            VK_SHIFT | VK_LSHIFT | VK_RSHIFT => self.shift = held(&[VK_SHIFT, VK_LSHIFT, VK_RSHIFT]),
            VK_LWIN | VK_RWIN => self.win = held(&[VK_LWIN, VK_RWIN]),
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
                if self.swallowed[slot] {
                    return (false, true); // auto-repeat of a key that is already down
                }
                self.set_modifier(vk, true);
                self.swallowed[slot] = true;
                // Windows reports AltGr as LeftCtrl followed by RightAlt.
                let alt_gr = vk == VK_RMENU && self.lone == VK_LCONTROL;
                if !self.busy && (self.lone == 0 || alt_gr) {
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
            let swallow = self.swallowed[slot];
            self.swallowed[slot] = false;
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
            } else if self.result.is_none() && !(self.ctrl || self.alt || self.shift || self.win) {
                // Every modifier is up and nothing was chosen: start over.
                self.lone = 0;
                self.busy = false;
            }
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
    revision: u64,
}

static CAPTURE: Mutex<Capture> = Mutex::new(Capture::empty());
static AI_TEST: Mutex<AiTestSlot> = Mutex::new(AiTestSlot { hwnd: 0, message: None, revision: 0 });

fn invalidate_test() -> u64 {
    let mut slot = AI_TEST.lock().unwrap_or_else(|error| error.into_inner());
    slot.revision = slot.revision.wrapping_add(1);
    slot.message = None;
    slot.revision
}

/// The background check of an endpoint that Save waits for (it may resolve DNS).
struct AiCheck {
    revision: u64,
    result: Option<Result<AiPolishConfig, String>>,
}

static AI_CHECK: Mutex<AiCheck> = Mutex::new(AiCheck { revision: 0, result: None });

fn invalidate_check() -> u64 {
    let mut slot = AI_CHECK.lock().unwrap_or_else(|error| error.into_inner());
    slot.revision = slot.revision.wrapping_add(1);
    slot.result = None;
    slot.revision
}

/// Whether the app will refuse to save `next` unless its endpoint is valid (the
/// rule in `config::save_ai`). Anything else may be saved with no network.
fn endpoint_must_be_valid(
    saved: &AiPolishConfig,
    translating: bool,
    next: &AiPolishConfig,
    new_key: bool,
    clear_key: bool,
) -> bool {
    ((next.enabled || translating) && !clear_key)
        || new_key
        || next.endpoint != saved.endpoint
        || next.provider != saved.provider
}

/// The open dialog, so a second click on its button can raise it.
static OPEN_DIALOG: AtomicIsize = AtomicIsize::new(0);

/// Raise the dialog that is already open, if any: opening another one would close
/// it and lose what was typed there.
pub fn focus_open() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_RESTORE, SetForegroundWindow, ShowWindowAsync};
    let hwnd = OPEN_DIALOG.load(Ordering::Relaxed) as HWND;
    if hwnd.is_null() {
        return false;
    }
    unsafe {
        ShowWindowAsync(hwnd, SW_RESTORE);
        SetForegroundWindow(hwnd);
    }
    true
}

struct ProfileSave {
    hwnd: isize,
    id: u64,
    snapshot: crate::translation::TranslationConfig,
    result: Option<Result<(), String>>,
}

static PROFILE_SAVE: Mutex<Option<ProfileSave>> = Mutex::new(None);

pub fn profiles_saved(id: u64, result: Result<(), String>) {
    let mut slot = PROFILE_SAVE.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(save) = slot.as_mut().filter(|save| save.id == id) {
        save.result = Some(result);
        unsafe { PostMessageW(save.hwnd as HWND, WM_PROFILE_SAVED, 0, 0) };
    }
}

#[derive(Default)]
struct ProfileFields {
    index: usize,
    cycle: HWND,
    in_cycle: HWND,
    remember: HWND,
    recording_cycle: bool,
    active: HWND,
    name: HWND,
    language: HWND,
    shortcut: HWND,
    instruction: HWND,
    timeout: HWND,
    reset: HWND,
}

struct Model {
    profile: ProfileFields,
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
    mode: SettingsMode,
    handle: Option<JoinHandle<()>>,
}

impl SettingsWindow {
    pub fn focus_profiles(&self) -> bool {
        if self.mode != SettingsMode::Translations || !self.is_open() { return false; }
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{SetForegroundWindow, ShowWindowAsync, SW_RESTORE};
            ShowWindowAsync(self.hwnd, SW_RESTORE);
            SetForegroundWindow(self.hwnd);
        }
        true
    }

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
        Ok(Ok(hwnd)) => Ok(SettingsWindow { hwnd: hwnd as HWND, mode, handle: Some(handle) }),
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
    let (work, monitor_dpi) = super::surface::recording_monitor();
    let pal = palette(resolve_dark(theme));
    let (client_w, client_h, win_title) = match mode {
        SettingsMode::ShortcutMic => (SHORTCUT_W, SHORTCUT_H, "Walkie · Shortcut & Microphone"),
        SettingsMode::AiPolish => (AI_W, AI_H, "Walkie · AI Connection"),
        SettingsMode::Translations => (570, 620, "Walkie · Translation Profiles"),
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
        let mut frame = RECT::default();
        windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi(
            &mut frame, style, 0, 0, monitor_dpi as u32,
        );
        let available_w = work.right - work.left - (frame.right - frame.left);
        let available_h = work.bottom - work.top - (frame.bottom - frame.top);
        let dpi = monitor_dpi.min(available_w * 96 / client_w).min(available_h * 96 / client_h).max(48);
        frame.right += px(client_w, dpi);
        frame.bottom += px(client_h, dpi);
        let width = frame.right - frame.left;
        let height = frame.bottom - frame.top;
        let x = work.left + (work.right - work.left - width) / 2;
        let y = work.top + (work.bottom - work.top - height) / 3;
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
            profile: ProfileFields::default(),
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
            SettingsMode::Translations => fill_translations(&mut model),
            SettingsMode::Smart(kind) => fill_smart_rule(&mut model, kind),
        }

        if let Ok(mut slot) = AI_TEST.lock() {
            slot.revision = slot.revision.wrapping_add(1);
            slot.hwnd = hwnd as isize;
            slot.message = None;
        }
        let raw = Box::into_raw(model);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        InvalidateRect(hwnd, std::ptr::null(), 1);
        OPEN_DIALOG.store(hwnd as isize, Ordering::Relaxed);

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

unsafe fn fill_translations(model: &mut Model) {
    let edit = WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL;
    let check = BS_AUTOCHECKBOX as u32 | WS_TABSTOP;
    let button = BS_OWNERDRAW as u32 | WS_TABSTOP;
    let provider = model.base.ai_polish.clone().unwrap_or_default();
    if model.base.translation.profiles.is_empty() {
        model.base.translation.profiles = crate::translation::TranslationConfig::default().profiles;
    }
    unsafe {
        model.ai_enable = add_ctl(model, 0, "BUTTON", "Enable translation profiles", check, 32, 62, 260, 24, ID_AI_ENABLE, false);
        SendMessageW(model.ai_enable, BM_SETCHECK, model.base.translation.enabled as usize, 0);
        add_ctl(model, 0, "STATIC", "Timeout (seconds)", 0, 338, 66, 126, 20, 0, false);
        model.profile.timeout = add_ctl(model, 0, "EDIT", &model.base.translation.timeout_secs.to_string(), edit, 468, 60, 68, 26, 0, false);
        add_ctl(model, 0, "STATIC", "Cycle shortcut", 0, 32, 99, 104, 20, 0, false);
        let cycle = model.base.translation.cycle_shortcut.clone();
        model.profile.cycle = add_ctl(model, 0, "EDIT", &cycle, edit, 138, 94, 116, 26, 0, false);
        add_ctl(model, 0, "BUTTON", "Record…", button, 260, 93, 80, 28, ID_RECORD_CYCLE, true);
        model.profile.remember = add_ctl(model, 0, "BUTTON", "Remember last profile", check, 350, 95, 186, 24, 0, false);
        SendMessageW(model.profile.remember, BM_SETCHECK, model.base.translation.remember as usize, 0);
        model.combo = add_ctl(model, 0, "COMBOBOX", "", WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32, 32, 149, 182, 220, ID_PROFILE, false);
        add_ctl(model, 0, "BUTTON", "Up", button, 220, 146, 48, 30, ID_MOVE_UP, true);
        add_ctl(model, 0, "BUTTON", "Down", button, 274, 146, 62, 30, ID_MOVE_DOWN, true);
        add_ctl(model, 0, "BUTTON", "+ Add", button, 342, 146, 92, 30, ID_ADD_PROFILE, true);
        model.profile.reset = add_ctl(model, 0, "BUTTON", "Reset", button, 444, 146, 92, 30, ID_RESET_PROFILE, true);
        model.profile.active = add_ctl(model, 0, "BUTTON", "Enable this profile", check, 32, 184, 244, 22, 0, false);
        model.profile.in_cycle = add_ctl(model, 0, "BUTTON", "Include in cycle", check, 292, 184, 244, 22, 0, false);
        add_ctl(model, 0, "STATIC", "Profile name", 0, 32, 215, 240, 18, 0, false);
        model.profile.name = add_ctl(model, 0, "EDIT", "", edit, 32, 236, 240, 26, 0, false);
        add_ctl(model, 0, "STATIC", "Target language", 0, 292, 215, 244, 18, 0, false);
        model.profile.language = add_ctl(model, 0, "EDIT", "", edit, 292, 236, 244, 26, 0, false);
        model.capture = add_ctl(model, 0, "BUTTON", "", button, 32, 274, 504, 36, ID_CAPTURE, true);
        model.profile.shortcut = add_ctl(model, 0, "EDIT", "", edit, 32, 319, 174, 26, ID_PROFILE_SHORTCUT, false);
        add_ctl(model, 0, "STATIC", "Optional direct selection. Leave blank to use only the cycle shortcut or tray menu.", 0, 218, 315, 318, 42, 0, false);
        add_ctl(model, 0, "STATIC", "Style instructions", 0, 32, 360, 504, 18, 0, false);
        model.profile.instruction = add_ctl(model, 0, "EDIT", "", WS_TABSTOP | WS_BORDER | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32, 32, 382, 504, 82, 0, false);
        add_ctl(model, 0, "STATIC", &format!("Text only · {} · {}", provider.model, provider.endpoint), 0, 32, 470, 504, 32, 0, false);
        model.ai_status = add_ctl(model, 0, "STATIC", "", 0, 32, 506, 504, 40, 0, false);
        model.hint = model.ai_status;
        add_ctl(model, 0, "BUTTON", "Test Translation", button, 18, 568, 158, 32, ID_AI_TEST, true);
        model.cancel = add_ctl(model, 0, "BUTTON", "Cancel", button, 370, 568, 86, 32, ID_CANCEL, true);
        model.ok = add_ctl(model, 0, "BUTTON", "Save", button, 466, 568, 86, 32, ID_OK, true);
        show_profile(model, 0);
    }
}

unsafe fn show_profile(model: &mut Model, index: usize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::CB_RESETCONTENT;
    invalidate_test();
    model.profile.index = index;
    let settings = &model.base.translation;
    let profile = &settings.profiles[index];
    unsafe {
        SendMessageW(model.combo, CB_RESETCONTENT, 0, 0);
        for (position, item) in settings.profiles.iter().enumerate() {
            let title = wide(&format!("{}. {}", position + 1, item.name));
            SendMessageW(model.combo, CB_ADDSTRING, 0, title.as_ptr() as isize);
        }
        SendMessageW(model.combo, CB_SETCURSEL, index, 0);
        SendMessageW(model.profile.active, BM_SETCHECK, profile.enabled as usize, 0);
        SendMessageW(model.profile.in_cycle, BM_SETCHECK, profile.in_cycle as usize, 0);
        set_hint_hwnd(model.profile.reset, settings.reset_label(index));
        set_hint_hwnd(model.profile.name, &profile.name);
        set_hint_hwnd(model.profile.language, &profile.target);
        set_hint_hwnd(model.profile.shortcut, &profile.shortcut);
        set_hint_hwnd(model.profile.instruction, &profile.instruction);
        model.chord = profile.shortcut.clone();
        InvalidateRect(model.capture, std::ptr::null(), 1);
        set_hint_hwnd(model.hint, "Test sends a sample to the saved provider. Nothing is pasted or saved to history.");
    }
}

unsafe fn read_profile(model: &mut Model) {
    let fields = &model.profile;
    let settings = &mut model.base.translation;
    let profile = &mut settings.profiles[fields.index];
    unsafe {
        settings.enabled = SendMessageW(model.ai_enable, BM_GETCHECK, 0, 0) != 0;
        settings.cycle_shortcut = read_edit_text(fields.cycle).trim().into();
        settings.remember = SendMessageW(fields.remember, BM_GETCHECK, 0, 0) != 0;
        profile.in_cycle = SendMessageW(fields.in_cycle, BM_GETCHECK, 0, 0) != 0;
        settings.timeout_secs = read_edit_text(fields.timeout).trim().parse().unwrap_or(0);
        profile.enabled = SendMessageW(fields.active, BM_GETCHECK, 0, 0) != 0;
        profile.name = read_edit_text(fields.name).trim().into();
        profile.target = read_edit_text(fields.language).trim().into();
        profile.shortcut = read_edit_text(fields.shortcut).trim().into();
        profile.instruction = read_edit_text(fields.instruction).trim().into();
    }
}

unsafe fn fill_ai_polish(m: &mut Model, values: &Settings) {
    let ai = values.ai_polish.clone().unwrap_or_default();

    // Card 1 (x=16..524, y=66..144): 6 Provider Preset Chips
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
                98,
                chip_w,
                30,
                ID_AI_PRESET_BASE + idx,
                true,
            );
        }
    }

    // Card 2 (x=16..524, y=156..390): Endpoint & Credentials
    unsafe { add_ctl(m, 0, "STATIC", "Connection:", 0, 32, 192, 86, 18, 0, false) };
    m.ai_provider = unsafe {
        add_ctl(
            m,
            0,
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST as u32 | WS_TABSTOP,
            122,
            188,
            386,
            140,
            ID_AI_PROVIDER,
            false,
        )
    };

    unsafe { add_ctl(m, 0, "STATIC", "Base URL:", 0, 32, 226, 86, 18, 0, false) };
    m.ai_endpoint = unsafe {
        add_ctl(
            m,
            0,
            "EDIT",
            "",
            WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL,
            122,
            222,
            386,
            24,
            ID_AI_ENDPOINT,
            false,
        )
    };

    unsafe { add_ctl(m, 0, "STATIC", "Model:", 0, 32, 258, 86, 18, 0, false) };
    m.ai_model = unsafe {
        add_ctl(
            m,
            0,
            "EDIT",
            "",
            WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL,
            122,
            254,
            386,
            24,
            ID_AI_MODEL,
            false,
        )
    };

    unsafe { add_ctl(m, 0, "STATIC", "API Key:", 0, 32, 290, 86, 18, 0, false) };
    m.ai_key = unsafe {
        add_ctl(
            m,
            0,
            "EDIT",
            "",
            WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL | ES_PASSWORD,
            122,
            286,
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
            288,
            98,
            20,
            ID_AI_CLEAR_KEY,
            false,
        )
    };

    unsafe { add_ctl(m, 0, "STATIC", "Env fallback:", 0, 32, 322, 86, 18, 0, false) };
    m.ai_env = unsafe {
        add_ctl(
            m,
            0,
            "EDIT",
            "",
            WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL,
            122,
            318,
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
            352,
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
            350,
            340,
            32,
            0,
            false,
        )
    };

    // Footer (y=404..438)
    m.hint = unsafe {
        add_ctl(
            m,
            0,
            "STATIC",
            "Keys are saved separately for each provider and Base URL.",
            0,
            18,
            404,
            314,
            32,
            0,
            false,
        )
    };
    m.cancel = unsafe {
        add_ctl(m, 0, "BUTTON", "Cancel", BS_OWNERDRAW as u32 | WS_TABSTOP, 342, 406, 86, 32, ID_CANCEL, true)
    };
    m.ok = unsafe {
        add_ctl(m, 0, "BUTTON", "Save", BS_OWNERDRAW as u32 | WS_TABSTOP, 438, 406, 86, 32, ID_OK, true)
    };

    // Populate AI fields
    let p_remote = wide(AiProvider::OpenAiCompat.label());
    let p_local = wide(AiProvider::Ollama.label());
    unsafe {
        SendMessageW(m.ai_provider, CB_ADDSTRING, 0, p_remote.as_ptr() as isize);
        SendMessageW(m.ai_provider, CB_ADDSTRING, 0, p_local.as_ptr() as isize);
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
        SettingsMode::Translations => {
            draw_text("Translation Profiles", 18, 14, 440, 26, m.title_font, p.text_primary);
            draw_card(16, 48, 538, 80);
            draw_card(16, 134, 538, 416);
        }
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
            draw_text("AI Connection", 18, 12, 504, 24, m.title_font, p.text_primary);
            draw_text(
                "Shared by Writing and Translate. Manage AI Polish under Writing.",
                18,
                38,
                504,
                18,
                m.font,
                p.text_secondary,
            );
            draw_card(16, 66, 508, 78);
            draw_text("PROVIDER PRESETS", 32, 76, 280, 16, m.overline_font, p.accent_text);

            draw_card(16, 156, 508, 234);
            draw_text("ENDPOINT & CREDENTIALS", 32, 166, 280, 16, m.overline_font, p.accent_text);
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
            let key_label = if m.mode == SettingsMode::Translations {
                chord_display(&unsafe { read_edit_text(m.profile.shortcut) })
            } else { chord_display(&m.chord) };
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

    unsafe { draw_action(dis, p, dpi, id == ID_OK, m.bold_font as *mut core::ffi::c_void) };
}

pub(crate) unsafe fn offline_control(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM, p: Palette) -> LRESULT {
    use windows_sys::Win32::Graphics::Gdi::{GetStockObject, DC_BRUSH, SetDCBrushColor};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, WM_GETFONT};
    unsafe {
        let hdc = w as HDC;
        let inset = matches!(msg, WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX);
        let id = if matches!(msg, WM_ERASEBKGND|WM_DRAWITEM) { -1 } else { windows_sys::Win32::UI::WindowsAndMessaging::GetDlgCtrlID(l as HWND) };
        let background = match id {
            _ if inset => p.surface_inset,
            -1|18|21|25 => p.canvas,
            _=>p.surface,
        };
        let brush = GetStockObject(DC_BRUSH);
        if msg == WM_DRAWITEM && l != 0 {
            let item = &*(l as *const DrawItemStruct);
            let fill = if matches!(item.ctl_id,2|17){p.canvas}else{p.surface};
            SetDCBrushColor(item.hdc, fill);
            FillRect(item.hdc, &item.rc_item, brush);
            let font = SendMessageW(item.hwnd_item, WM_GETFONT, 0, 0);
            let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd);
            draw_action(item, p, dpi as i32, item.ctl_id == ID_OK as u32, font as *mut _);
            return 1;
        }
        SetDCBrushColor(hdc, background);
        if msg == WM_ERASEBKGND {
            let mut r = RECT::default();
            GetClientRect(hwnd, &mut r);
            FillRect(hdc, &r, brush);
            let scale=windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd) as f32/96.;
            for (top,height) in [(94.,136.), (245.,224.)] {
                gdip_round_rect(hdc,24.*scale,top*scale,560.*scale,height*scale,14.*scale,Some(p.surface),Some((p.hairline,scale)));
            }
            gdip_round_rect(hdc,42.*scale,147.*scale,226.*scale,32.*scale,8.*scale,Some(p.surface_inset),Some((p.hairline,scale)));
            return 1;
        }
        let text=match id {
            18|20|26|30|31=>p.text_secondary,
            24=>p.accent_text,
            _=>p.text_primary,
        };
        SetTextColor(hdc,text);
        SetBkColor(hdc, background);
        brush as LRESULT
    }
}

unsafe fn draw_action(dis: &DrawItemStruct, p: Palette, dpi: i32, is_primary: bool, font: *mut core::ffi::c_void) {
    let rc = dis.rc_item;
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;
    let pressed = (dis.item_state & ODS_SELECTED) != 0;
    let focused = (dis.item_state & ODS_FOCUS) != 0;
    let disabled = dis.item_state & 4 != 0;
    let (fill, border, text_col) = if disabled {
        (p.surface_inset, None, p.text_tertiary)
    } else if is_primary {
        let ring = focused.then_some((p.text_primary, px(2, dpi) as f32));
        (if pressed { p.accent_press } else { p.accent_fill }, ring, p.on_accent)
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
    let old = unsafe { SelectObject(dis.hdc, font) };
    unsafe {
        SetBkMode(dis.hdc, TRANSPARENT as i32);
        SetTextColor(dis.hdc, text_col);
        let mut wl = wide(&label);
        // 0x01 = DT_CENTER
        let hide = if dis.item_state & 0x100 != 0 { 0x0010_0000 } else { 0 }; // ODS_NOACCEL / DT_HIDEPREFIX
        DrawTextW(dis.hdc, wl.as_mut_ptr(), -1, &mut tr, 0x01 | DT_VCENTER | DT_SINGLELINE | hide);
        SelectObject(dis.hdc, old);
    }
}

fn ai_connection_config(
    base: Option<&AiPolishConfig>,
    live: Option<&AiPolishConfig>,
    provider: AiProvider,
    endpoint: &str,
    model: &str,
    api_key_env: &str,
) -> AiPolishConfig {
    let source = live.or(base);
    let mut cfg = source.cloned().unwrap_or_default();
    cfg.provider = provider;
    cfg.endpoint = endpoint.trim().to_owned();
    cfg.model = model.trim().to_owned();
    cfg.api_key_env = api_key_env.trim().to_owned();
    cfg.timeout_secs = cfg.effective_timeout_secs();
    if let Some(previous) = source {
        cfg.discard_inherited_env(previous);
    }
    if let Some(initial) = base {
        cfg.discard_inherited_env(initial);
    }
    cfg
}

unsafe fn read_ai_from_dialog(m: &Model) -> (AiPolishConfig, String, bool) {
    let checked = |ctl: HWND| unsafe { SendMessageW(ctl, BM_GETCHECK, 0, 0) } as usize == BST_CHECKED;
    let prov_sel = unsafe { SendMessageW(m.ai_provider, CB_GETCURSEL, 0, 0) };
    let provider = if prov_sel == 1 { AiProvider::Ollama } else { AiProvider::OpenAiCompat };
    // AI Polish mode (`enabled`/`enhance_clean`/`normal_only`) and timeout are
    // edited in the main window, which stays usable while this dialog is open.
    let live = home::ai_polish_snapshot();
    let cfg = ai_connection_config(
        m.base.ai_polish.as_ref(),
        live.as_ref(),
        provider,
        &unsafe { read_edit_text(m.ai_endpoint) },
        &unsafe { read_edit_text(m.ai_model) },
        &unsafe { read_edit_text(m.ai_env) },
    );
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
                let on_canvas = ctl == m.hint && m.mode != SettingsMode::Translations;
                let is_checkbox = [m.ai_enable, m.ai_clear_key, m.profile.active, m.profile.in_cycle, m.profile.remember].contains(&ctl);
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
            if id == ID_PROFILE_SHORTCUT && u32::from(notify) == EN_CHANGE {
                unsafe { InvalidateRect((*raw).capture, std::ptr::null(), 1) };
                return 0;
            }
            let switch_profile = (id == ID_PROFILE && notify == CBN_SELCHANGE)
                || (notify == 0 && matches!(id, ID_ADD_PROFILE | ID_RESET_PROFILE | ID_MOVE_UP | ID_MOVE_DOWN));
            if switch_profile || (notify == 0 && matches!(id, ID_OK | ID_AI_TEST)) {
                let model = unsafe { &mut *raw };
                if model.capturing {
                    model.capturing = false;
                    unsafe {
                        cancel_chord_capture(hwnd);
                        InvalidateRect(model.capture, std::ptr::null(), 1);
                    }
                }
            }
            if switch_profile {
                unsafe {
                    let model = &mut *raw;
                    read_profile(model);
                    let index = match id {
                        ID_ADD_PROFILE => model.base.translation.add(),
                        ID_MOVE_UP => model.base.translation.move_profile(model.profile.index, -1),
                        ID_MOVE_DOWN => model.base.translation.move_profile(model.profile.index, 1),
                        ID_RESET_PROFILE => model.base.translation.reset_or_delete(model.profile.index),
                        _ => SendMessageW(model.combo, CB_GETCURSEL, 0, 0).max(0) as usize,
                    };
                    show_profile(model, index);
                }
                return 0;
            }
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
                        unsafe { cancel_chord_capture(hwnd) };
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
                ID_CAPTURE | ID_RECORD_CYCLE => {
                    if unsafe { (*raw).capturing } { return 0; }
                    unsafe { (*raw).profile.recording_cycle = id == ID_RECORD_CYCLE; }
                    invalidate_test();
                    unsafe { begin_capture(raw) };
                }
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
            let text = AI_TEST.lock().ok().filter(|slot| slot.hwnd == hwnd as isize).and_then(|mut slot| slot.message.take());
            if let Some(msg_txt) = text {
                unsafe { SetWindowTextW(status_ctl, wide(&msg_txt).as_ptr()) };
            }
            0
        }
        WM_AI_CHECKED => {
            if !raw.is_null() {
                unsafe { finish_ai_save(hwnd, raw) };
            }
            0
        }
        WM_PROFILE_SAVED => {
            if raw.is_null() { return 0; }
            let save = {
                let mut slot = PROFILE_SAVE.lock().unwrap_or_else(|error| error.into_inner());
                slot.take_if(|save| save.hwnd == hwnd as isize && save.result.is_some())
            };
            let Some(save) = save else { return 0; };
            invalidate_test();
            let model = unsafe { &mut *raw };
            unsafe { read_profile(model) };
            match save.result.unwrap() {
                Err(error) => set_hint_hwnd(model.hint, &error),
                Ok(()) if model.base.translation == save.snapshot => { unsafe { DestroyWindow(hwnd) }; }
                Ok(()) => set_hint_hwnd(model.hint, "Saved. Newer edits have not been saved."),
            }
            0
        }
        WM_CLOSE => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            // Only this dialog's own capture: the main window may be recording one.
            unsafe { cancel_chord_capture(hwnd) };
            let _ = OPEN_DIALOG.compare_exchange(hwnd as isize, 0, Ordering::Relaxed, Ordering::Relaxed);
            invalidate_check();
            if let Ok(mut slot) = PROFILE_SAVE.lock() {
                slot.take_if(|save| save.hwnd == hwnd as isize);
            }
            if let Ok(mut slot) = AI_TEST.lock()
                && slot.hwnd == hwnd as isize
            {
                slot.hwnd = 0;
                slot.revision = slot.revision.wrapping_add(1);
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
    let revision = invalidate_test();
    let translation = if unsafe { (*raw).mode } == SettingsMode::Translations {
        let model = unsafe { &mut *raw };
        unsafe { read_profile(model) };
        let settings = &model.base.translation;
        if let Err(error) = settings.validated_bindings(&model.base.chord) { set_hint_hwnd(model.hint, &error); return; }
        Some((settings.profiles[model.profile.index].clone(), settings.timeout_secs))
    } else { None };
    let (ai_cfg, draft_key, status_ctl) = if translation.is_some() {
        let model = unsafe { &*raw };
        (model.base.ai_polish.clone().unwrap_or_default(), None, model.ai_status)
    } else {
        let m = unsafe { &*raw };
        let (cfg, key, clear) = unsafe { read_ai_from_dialog(m) };
        let draft = if clear { Some(String::new()) } else { Some(key).filter(|key| !key.trim().is_empty()) };
        (cfg, draft, m.ai_status)
    };
    let progress = if translation.is_some() { "Translating a sample…" } else { "Testing connection…" };
    set_hint_hwnd(status_ctl, progress);
    let target_hwnd = hwnd as isize;
    let worker = thread::Builder::new().name(String::from("walkie-ai-test-dlg"));
    let worker = if translation.as_ref().is_some_and(|(profile, _)| profile.offline) {
        worker.stack_size(8 * 1024 * 1024)
    } else {
        worker
    };
    let _ = worker.spawn(move || {
        let text = if let Some((profile, seconds)) = translation {
            match crate::translation::test_profile(&ai_cfg, &profile, seconds) {
                Ok(text) => format!("{} · {text}", profile.name),
                Err(error) => format!("Error: {error}"),
            }
        } else {
            match ai_polish::test_connection(&ai_cfg, draft_key.as_deref()) {
                Ok(msg) => format!("OK: {msg}"),
                Err(error) => format!("Error: {error}"),
            }
        };
        if let Ok(mut slot) = AI_TEST.lock()
            && slot.hwnd == target_hwnd
            && slot.revision == revision
        {
            slot.message = Some(text);
            unsafe { PostMessageW(target_hwnd as HWND, WM_AI_TEST, 0, 0) };
        }
    });
}

unsafe fn submit(hwnd: HWND, raw: *mut Model) {
    let (command, tx) = {
        let m = unsafe { &mut *raw };
        let command = match m.mode {
            SettingsMode::Translations => {
                invalidate_test();
                unsafe { read_profile(m) };
                let snapshot = m.base.translation.clone();
                if let Err(error) = snapshot.validated_bindings(&m.base.chord) { set_hint_hwnd(m.hint, &error); return; }
                let mut slot = PROFILE_SAVE.lock().unwrap_or_else(|error| error.into_inner());
                if slot.is_some() { return; }
                let message = match snapshot.submit(&m.tx) {
                    Ok(id) => {
                        *slot = Some(ProfileSave { hwnd: hwnd as isize, id, snapshot, result: None });
                        "Saving…".to_string()
                    }
                    Err(error) => error,
                };
                drop(slot);
                set_hint_hwnd(m.hint, &message);
                return;
            }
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
                if m.chord != m.base.chord && let Err(error) = m.base.translation.bindings(&m.chord) {
                    set_hint_hwnd(m.hint, &error);
                    return;
                }
                let sel = unsafe { SendMessageW(m.combo, CB_GETCURSEL, 0, 0) };
                Cmd::ApplySettings {
                    device: if sel <= 0 { None } else { m.devices.get(sel as usize - 1).cloned() },
                    chord: m.chord.clone(),
                }
            }
            SettingsMode::AiPolish => {
                let (ai_cfg, ai_key, clear_key) = unsafe { read_ai_from_dialog(m) };
                let saved = home::ai_polish_snapshot()
                    .or_else(|| m.base.ai_polish.clone())
                    .unwrap_or_default();
                let translating = home::translation_requires_ai()
                    .unwrap_or_else(|| m.base.translation.requires_ai_provider());
                let new_key = !ai_key.trim().is_empty();
                if endpoint_must_be_valid(&saved, translating, &ai_cfg, new_key, clear_key) {
                    unsafe { check_ai_then_save(hwnd, m, ai_cfg) };
                    return;
                }
                save_ai_command(ai_cfg, ai_key, clear_key)
            }
        };
        (command, m.tx.clone())
    };
    let _ = tx.send(Event::Cmd(command));
    unsafe { DestroyWindow(hwnd) };
}

fn save_ai_command(config: AiPolishConfig, key: String, clear_api_key: bool) -> Cmd {
    Cmd::SaveAiPolish {
        config: Box::new(config),
        api_key_update: (!key.trim().is_empty()).then_some(key),
        clear_api_key,
    }
}

/// Validate the endpoint off the UI thread and keep the dialog, with everything
/// typed in it, until the answer arrives as `WM_AI_CHECKED`.
unsafe fn check_ai_then_save(hwnd: HWND, m: &Model, config: AiPolishConfig) {
    let revision = invalidate_check();
    if config.model.is_empty() {
        set_hint_hwnd(m.hint, "Please enter a model name.");
        unsafe { SetFocus(m.ai_model) };
        return;
    }
    set_hint_hwnd(m.hint, "Checking the endpoint…");
    let target = hwnd as isize;
    let worker = thread::Builder::new().name(String::from("walkie-ai-check")).spawn(move || {
        let result = ai_polish::validate_endpoint(&config).map(|_| config);
        let mut slot = AI_CHECK.lock().unwrap_or_else(|error| error.into_inner());
        if slot.revision == revision {
            slot.result = Some(result);
            unsafe { PostMessageW(target as HWND, WM_AI_CHECKED, 0, 0) };
        }
    });
    if let Err(error) = worker {
        set_hint_hwnd(m.hint, &format!("Could not check the endpoint: {error}"));
    }
}

unsafe fn finish_ai_save(hwnd: HWND, raw: *mut Model) {
    let Some(result) = AI_CHECK.lock().unwrap_or_else(|error| error.into_inner()).result.take() else {
        return;
    };
    let (command, tx) = {
        let m = unsafe { &*raw };
        let checked = match result {
            Ok(config) => config,
            Err(error) => {
                set_hint_hwnd(m.hint, &error);
                unsafe { SetFocus(m.ai_endpoint) };
                return;
            }
        };
        let (config, key, clear_key) = unsafe { read_ai_from_dialog(m) };
        if (config.provider, &config.endpoint) != (checked.provider, &checked.endpoint) || config.model.is_empty() {
            set_hint_hwnd(m.hint, "The settings changed. Click Save again.");
            return;
        }
        (save_ai_command(config, key, clear_key), m.tx.clone())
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

/// Begin global low-level keyboard + mouse shortcut capture, posting `notify_msg`
/// to `hwnd` once a chord/key/button is captured or `Esc` cancels.
/// Dictation is paused while the capture is active, and only then. A capture that
/// another window owns ends, and that window is told.
pub unsafe fn start_chord_capture(hwnd: HWND, notify_msg: u32) -> Result<(), String> {
    let (previous, previous_msg) = {
        let cap = lock_capture();
        (cap.hwnd as HWND, cap.notify_msg)
    };
    unsafe { cancel_chord_capture(previous) };
    if !previous.is_null() && previous != hwnd {
        unsafe { PostMessageW(previous, previous_msg, 0, 0) };
    }
    let held = |key: u16| (unsafe { GetAsyncKeyState(key as i32) } as u16 & 0x8000) != 0;
    let hook =
        unsafe { SetWindowsHookExW(WH_KEYBOARD_LL as i32, Some(capture_hook), std::ptr::null_mut(), 0) };
    if hook.is_null() {
        return Err(String::from("Could not read the keyboard — a security tool may block it."));
    }
    let mouse =
        unsafe { SetWindowsHookExW(WH_MOUSE_LL as i32, Some(capture_mouse_hook), std::ptr::null_mut(), 0) };
    hotkey::set_paused(true);
    *lock_capture() = Capture {
        hwnd: hwnd as isize,
        notify_msg,
        hook: hook as isize,
        mouse: mouse as isize,
        ctrl: held(VK_CONTROL),
        alt: held(VK_MENU),
        shift: held(VK_SHIFT),
        win: held(VK_LWIN) || held(VK_RWIN),
        ..Capture::empty()
    };
    Ok(())
}

/// Complete the capture `owner` started: unhook, resume dictation, and return the
/// result. A capture that belongs to another window is left alone.
pub unsafe fn finish_chord_capture(owner: HWND) -> Option<Captured> {
    let done = {
        let mut cap = lock_capture();
        if owner.is_null() || cap.hwnd != owner as isize {
            return None;
        }
        std::mem::replace(&mut *cap, Capture::empty())
    };
    for hook in [done.hook, done.mouse] {
        if hook != 0 {
            unsafe { UnhookWindowsHookEx(hook as *mut core::ffi::c_void) };
        }
    }
    hotkey::set_paused(false);
    done.result
}

/// Cancel the capture `owner` started, if it is still active, without a result.
pub unsafe fn cancel_chord_capture(owner: HWND) {
    let _ = unsafe { finish_chord_capture(owner) };
}

#[cfg(test)]
pub(crate) fn test_record_shortcut(hwnd: HWND) -> bool {
    let mut cap = lock_capture();
    if cap.hwnd != hwnd as isize { return false; }
    cap.on_key(VK_CONTROL,true);
    cap.on_key(VK_SHIFT,true);
    let (notify,_) = cap.on_key(0x78,true); // F9
    assert!(notify);
    unsafe { PostMessageW(hwnd,cap.notify_msg,0,0); }
    true
}

unsafe fn begin_capture(raw: *mut Model) {
    let (hwnd, capture_ctl, hint_ctl) = {
        let m = unsafe { &*raw };
        if m.capturing {
            return;
        }
        (m.hwnd, m.capture, m.hint)
    };
    if let Err(error) = unsafe { start_chord_capture(hwnd, WM_CHORD) } {
        set_hint_hwnd(hint_ctl, &error);
        return;
    }
    unsafe { (*raw).capturing = true };
    unsafe {
        SetWindowTextW(capture_ctl, wide("Press any key or mouse button — Esc cancels").as_ptr());
        InvalidateRect(capture_ctl, std::ptr::null(), 1);
    }
}

unsafe fn finish_capture(raw: *mut Model) {
    let result = unsafe { finish_chord_capture((*raw).hwnd) };
    let (hint_ctl, capture_ctl, preset_ctl, hint_text, button_label, preset_sel) = {
        let m = unsafe { &mut *raw };
        m.capturing = false;
        let hint_text = match result {
            Some(Captured::Chord(chord)) => {
                let text = chord.describe().to_lowercase();
                if m.mode == SettingsMode::Translations && text.len() == 1 && text.as_bytes()[0].is_ascii_alphanumeric() {
                    Some("Only a letter or digit was detected. Fn may be invisible. To bind a single key, type it in the shortcut field.")
                } else if Chord::parse(&text).is_ok() {
                    m.chord = text;
                    if m.mode == SettingsMode::Translations {
                        let field = if m.profile.recording_cycle { m.profile.cycle } else { m.profile.shortcut };
                        set_hint_hwnd(field, &m.chord);
                    }
                    Some("New shortcut ready. Click Save to keep it.")
                } else {
                    Some("That key is not supported.")
                }
            }
            Some(Captured::Cancelled) | None => Some("Shortcut unchanged."),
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
        if !preset_ctl.is_null() { SendMessageW(preset_ctl, CB_SETCURSEL, preset_sel, 0); }
    }
}

fn set_hint_hwnd(hint: HWND, text: &str) {
    if !hint.is_null() {
        unsafe { SetWindowTextW(hint, wide(text).as_ptr()) };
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

    let (hwnd, msg, notify, swallow) = {
        let mut cap = lock_capture();
        if cap.hwnd == 0 {
            drop(cap);
            return pass(wparam, lparam);
        }
        let hwnd = cap.hwnd as HWND;
        let msg = cap.notify_msg;
        let (notify, swallow) = cap.on_key(vk, pressed);
        (hwnd, msg, notify, swallow)
    };
    if notify {
        unsafe { PostMessageW(hwnd, msg, 0, 0) };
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
    let (hwnd, msg, notify, swallow) = {
        let mut cap = lock_capture();
        if cap.hwnd == 0 {
            drop(cap);
            return pass(wparam, lparam);
        }
        let hwnd = cap.hwnd as HWND;
        let msg = cap.notify_msg;
        let (notify, swallow) = cap.on_mouse(vk, pressed);
        (hwnd, msg, notify, swallow)
    };
    if notify {
        unsafe { PostMessageW(hwnd, msg, 0, 0) };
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
            translation: Default::default(),
        };
        let devices = vec![String::from("Microphone (Test)"), String::from("Line in")];
        for mode in [
            SettingsMode::ShortcutMic,
            SettingsMode::AiPolish,
            SettingsMode::Translations,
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

    fn lone(vk: u16) -> Option<Captured> {
        Some(Captured::Chord(Chord { ctrl: false, alt: false, shift: false, win: false, vk, modifier_only: true }))
    }

    #[test]
    fn a_held_modifier_is_captured_after_auto_repeat() {
        let mut cap = Capture::empty();
        assert_eq!(cap.on_key(VK_RCONTROL, true), (false, true));
        assert_eq!(cap.on_key(VK_RCONTROL, true), (false, true));
        assert_eq!(cap.on_key(VK_RCONTROL, false), (true, true));
        assert_eq!(cap.result, lone(VK_RCONTROL));
    }

    #[test]
    fn an_abandoned_combination_does_not_block_the_next_modifier() {
        let mut cap = Capture::empty();
        for (vk, pressed) in [(VK_LCONTROL, true), (VK_LMENU, true), (VK_LCONTROL, false), (VK_LMENU, false)] {
            assert_eq!(cap.on_key(vk, pressed), (false, true));
        }
        assert_eq!(cap.result, None);
        cap.on_key(VK_RCONTROL, true);
        assert_eq!(cap.on_key(VK_RCONTROL, false), (true, true));
        assert_eq!(cap.result, lone(VK_RCONTROL));
    }

    #[test]
    fn alt_gr_is_right_alt() {
        let mut cap = Capture::empty();
        for _ in 0..2 {
            cap.on_key(VK_LCONTROL, true);
            cap.on_key(VK_RMENU, true);
        }
        assert_eq!(cap.on_key(VK_LCONTROL, false), (false, true));
        assert_eq!(cap.on_key(VK_RMENU, false), (true, true));
        assert_eq!(cap.result, lone(VK_RMENU));
    }

    #[test]
    fn releasing_one_ctrl_keeps_the_other_in_the_chord() {
        let mut cap = Capture::empty();
        cap.on_key(VK_LCONTROL, true);
        cap.on_key(VK_RCONTROL, true);
        cap.on_key(VK_RCONTROL, false);
        cap.on_key(0x44, true);
        assert!(matches!(cap.result, Some(Captured::Chord(chord)) if chord.ctrl && chord.vk == 0x44));
    }

    #[test]
    fn the_endpoint_is_checked_exactly_when_saving_needs_it() {
        let saved = AiPolishConfig::default();
        let must = |next: &AiPolishConfig, key, clear| endpoint_must_be_valid(&saved, false, next, key, clear);
        assert!(!must(&saved, false, false));
        assert!(!must(&AiPolishConfig { model: "other".into(), ..saved.clone() }, false, false));
        assert!(must(&AiPolishConfig { endpoint: "invalid".into(), ..saved.clone() }, false, true));
        assert!(must(&AiPolishConfig { enabled: true, ..saved.clone() }, false, false));
        let mut normal = saved.clone();
        normal.set_mode_index(1);
        assert!(must(&normal, false, false));
        assert!(must(&saved, true, false));
        assert!(endpoint_must_be_valid(&saved, true, &saved, false, false));
    }

    #[test]
    fn ai_connection_dialog_preserves_scope_flags_and_timeout() {
        for mode_idx in 0..=3 {
            let mut base = AiPolishConfig {
                provider: AiProvider::OpenAiCompat,
                endpoint: String::from("https://api.openai.com/v1"),
                model: String::from("gpt-4o-mini"),
                api_key_env: String::from("OPENAI_API_KEY"),
                timeout_secs: 12,
                ..AiPolishConfig::default()
            };
            base.set_mode_index(mode_idx);
            let live = AiPolishConfig { timeout_secs: 25, ..base.clone() };
            let updated = ai_connection_config(
                Some(&base),
                Some(&live),
                AiProvider::OpenAiCompat,
                " https://api.openai.com/v1 ",
                " gpt-4.1-mini ",
                " OPENAI_API_KEY ",
            );
            assert_eq!(updated.mode_index(), mode_idx);
            assert_eq!(updated.enabled, base.enabled);
            assert_eq!(updated.enhance_clean, base.enhance_clean);
            assert_eq!(updated.normal_only, base.normal_only);
            assert_eq!(updated.provider, AiProvider::OpenAiCompat);
            assert_eq!(updated.endpoint, "https://api.openai.com/v1");
            assert_eq!(updated.model, "gpt-4.1-mini");
            assert_eq!(updated.api_key_env, "OPENAI_API_KEY");
            assert_eq!(updated.timeout_secs, 25);

            match save_ai_command(updated.clone(), String::from("sk-test"), false) {
                Cmd::SaveAiPolish { config, api_key_update, clear_api_key } => {
                    assert_eq!(*config, updated);
                    assert_eq!(api_key_update.as_deref(), Some("sk-test"));
                    assert!(!clear_api_key);
                }
                other => panic!("unexpected command: {other:?}"),
            }
        }

        // Live changes made in the main window while the dialog is open (mode,
        // `normal_only`, `enhance_clean`, and timeout) override the stale `base`.
        let base_off = AiPolishConfig {
            provider: AiProvider::OpenAiCompat,
            endpoint: String::from("https://api.openai.com/v1"),
            model: String::from("gpt-4o-mini"),
            api_key_env: String::from("OPENAI_API_KEY"),
            timeout_secs: 8,
            ..AiPolishConfig::default()
        };
        for target_mode in [1, 2, 3, 0] {
            let mut live = base_off.clone();
            live.set_mode_index(target_mode);
            live.timeout_secs = 27;
            let updated = ai_connection_config(
                Some(&base_off),
                Some(&live),
                AiProvider::OpenAiCompat,
                "https://api.openai.com/v1",
                "gpt-4.1-mini",
                "OPENAI_API_KEY",
            );
            assert_eq!(updated.mode_index(), target_mode);
            assert_eq!(updated.enabled, live.enabled);
            assert_eq!(updated.enhance_clean, live.enhance_clean);
            assert_eq!(updated.normal_only, live.normal_only);
            assert_eq!(updated.timeout_secs, 27);
            assert_eq!(updated.model, "gpt-4.1-mini");
        }

        // Turning AI Polish off in the main window is preserved even if `base` was Normal (`normal_only`).
        let mut base_normal = base_off.clone();
        base_normal.set_mode_index(1);
        base_normal.timeout_secs = 14;
        let mut live_off = base_normal.clone();
        live_off.set_mode_index(0);
        live_off.timeout_secs = 35;
        let kept_off = ai_connection_config(
            Some(&base_normal),
            Some(&live_off),
            AiProvider::OpenAiCompat,
            "https://api.openai.com/v1",
            "gpt-4o-mini",
            "OPENAI_API_KEY",
        );
        assert_eq!(kept_off.mode_index(), 0);
        assert!(
            !kept_off.enabled
                && kept_off.normal_only == live_off.normal_only
                && kept_off.enhance_clean == live_off.enhance_clean
        );
        assert_eq!(kept_off.timeout_secs, 35);

        // Raw flag combinations (including `normal_only`) are carried untouched when live is absent.
        for (enabled, enhance_clean, normal_only) in [
            (false, false, false),
            (true, false, true),
            (true, false, false),
            (true, true, false),
            (false, true, true),
        ] {
            let base = AiPolishConfig {
                enabled,
                provider: AiProvider::OpenAiCompat,
                endpoint: String::from("https://api.openai.com/v1"),
                model: String::from("gpt-4o-mini"),
                api_key_env: String::from("OPENAI_API_KEY"),
                enhance_clean,
                normal_only,
                timeout_secs: 12,
            };
            let updated = ai_connection_config(
                Some(&base),
                None,
                AiProvider::OpenAiCompat,
                "https://api.openai.com/v1",
                "gpt-4o-mini",
                "OPENAI_API_KEY",
            );
            assert_eq!(updated.enabled, enabled);
            assert_eq!(updated.enhance_clean, enhance_clean);
            assert_eq!(updated.normal_only, normal_only);
            assert_eq!(updated.timeout_secs, 12);
        }

        // Changing destination still clears an inherited env var while keeping live scope flags.
        for mode_idx in [1, 2, 3] {
            let base = AiPolishConfig {
                provider: AiProvider::OpenAiCompat,
                endpoint: String::from("https://api.openai.com/v1"),
                model: String::from("gpt-4o-mini"),
                api_key_env: String::from("OPENAI_API_KEY"),
                timeout_secs: 8,
                ..AiPolishConfig::default()
            };
            let mut live = base.clone();
            live.set_mode_index(mode_idx);
            live.timeout_secs = 15;
            let switched = ai_connection_config(
                Some(&base),
                Some(&live),
                AiProvider::Ollama,
                "http://127.0.0.1:11434/v1",
                "qwen2.5:3b",
                "OPENAI_API_KEY",
            );
            assert_eq!(switched.mode_index(), mode_idx);
            assert_eq!(switched.enabled, live.enabled);
            assert_eq!(switched.enhance_clean, live.enhance_clean);
            assert_eq!(switched.normal_only, live.normal_only);
            assert_eq!(switched.api_key_env, "");
            assert_eq!(switched.timeout_secs, 15);
        }

        // Missing base and live config defaults all scope flags to false (mode 0: Off) and default timeout.
        let fresh = ai_connection_config(
            None,
            None,
            AiProvider::OpenAiCompat,
            "https://api.openai.com/v1",
            "gpt-4o-mini",
            "OPENAI_API_KEY",
        );
        assert_eq!(fresh.mode_index(), 0);
        assert!(!fresh.enabled);
        assert!(!fresh.enhance_clean);
        assert!(!fresh.normal_only);
        assert_eq!(fresh.timeout_secs, ai_polish::DEFAULT_POLISH_TIMEOUT_SECS);
        assert_eq!(fresh.api_key_env, "OPENAI_API_KEY");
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
