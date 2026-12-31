// SPDX-License-Identifier: GPL-3.0-or-later
//
// The push-to-talk chord: install `WH_KEYBOARD_LL` on a thread that pumps
// messages, match a held chord, and report one Down when the chord completes and
// one Up when any member of it is released.
//
// Why a low-level hook and not `RegisterHotKey`: the hotkey API reports the press
// only, and push-to-talk is defined by the release. §7.1 of the specification has
// the comparison; this is the chosen mechanism.
//
// Rules from §7.2 that are implemented here:
//   * injected events are ignored (`LLKHF_INJECTED`, `LLKHF_LOWER_IL_INJECTED`),
//     so our own `SendInput` text can never re-trigger the chord;
//   * auto-repeat is deduplicated by the armed flag, so holding the chord posts
//     exactly one Down;
//   * Up is emitted on the first member released, not on the trigger key, so
//     releasing Ctrl before D still ends the utterance.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{GetLastError, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, INPUT, SendInput};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, KillTimer, LLKHF_INJECTED,
    LLKHF_LOWER_IL_INJECTED, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetTimer,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_NULL, WM_QUIT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WM_XBUTTONDOWN,
    WM_XBUTTONUP,
};

pub use crate::app::Ptt;
use crate::gesture::{GestureAction, GestureReducer};
use crate::platform::inject::vk_input;

const VK_ESCAPE: u16 = 0x1B;

/// Virtual-key codes this module cares about by name.
const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12;
const VK_LSHIFT: u16 = 0xA0;
const VK_RSHIFT: u16 = 0xA1;
const VK_LCONTROL: u16 = 0xA2;
const VK_RCONTROL: u16 = 0xA3;
const VK_LMENU: u16 = 0xA4;
const VK_RMENU: u16 = 0xA5;
const VK_LWIN: u16 = 0x5B;
const VK_RWIN: u16 = 0x5C;

/// The keys whose lone tap opens a menu: Alt the menu bar, Win the Start menu.
const MENU_KEYS: [u16; 5] = [VK_MENU, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN];
/// Unassigned key sent between such a key's down and up, so Windows and the
/// target see a combination instead of a lone tap.
const VK_MENU_MASK: u16 = 0xE8;

// Mouse buttons carry virtual-key codes too, so one chord type and one `down`
// array serve both the keyboard hook and the mouse hook.
const VK_LBUTTON: u16 = 0x01;
const VK_RBUTTON: u16 = 0x02;
const VK_MBUTTON: u16 = 0x04;
const VK_XBUTTON1: u16 = 0x05;
const VK_XBUTTON2: u16 = 0x06;

/// Is this virtual key a mouse button?
pub fn is_mouse(vk: u16) -> bool {
    matches!(vk, VK_LBUTTON | VK_RBUTTON | VK_MBUTTON | VK_XBUTTON1 | VK_XBUTTON2)
}

/// Mouse buttons that may act as a standalone push-to-talk trigger without a
/// keyboard modifier. Left and right click (`Mouse1`, `Mouse2`) always require a
/// modifier so they cannot lock the user out of clicking Windows UI.
pub fn is_standalone_mouse(vk: u16) -> bool {
    matches!(vk, VK_MBUTTON | VK_XBUTTON1 | VK_XBUTTON2)
}

/// A held chord: the modifiers that must be down plus the trigger key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u16,
    /// `vk` is itself a modifier (the modifier-only "hold Right Ctrl" mode).
    pub modifier_only: bool,
}

impl Chord {
    pub fn reserves_escape(self) -> bool { self.vk == VK_ESCAPE }

    /// `ctrl+alt+d`, `rightctrl`, `shift+f9` — the same syntax the specification's
    /// settings dialog speaks.
    pub fn parse(text: &str) -> Result<Chord, String> {
        let mut chord =
            Chord { ctrl: false, alt: false, shift: false, win: false, vk: 0, modifier_only: false };
        if text.trim().ends_with('+') {
            return Err(format!("{text:?} ends with '+' and names no trigger key"));
        }
        let parts: Vec<&str> = text.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            return Err(String::from("the chord is empty"));
        }
        let (mods, key) = parts.split_at(parts.len() - 1);
        let mut any_modifier = false;
        for m in mods {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => {
                    chord.ctrl = true;
                    any_modifier = true;
                }
                "alt" | "menu" => {
                    chord.alt = true;
                    any_modifier = true;
                }
                "shift" => {
                    chord.shift = true;
                    any_modifier = true;
                }
                "win" | "super" | "meta" | "cmd" => {
                    chord.win = true;
                    any_modifier = true;
                }
                other => return Err(format!("unknown modifier {other:?} in chord {text:?}")),
            }
        }

        // The last part is the trigger key. A modifier name there means the
        // modifier-only mode, which is the zero-leak alternative in §7.3.
        match key[0].to_ascii_lowercase().as_str() {
            "ctrl" | "control" => {
                chord.vk = VK_RCONTROL;
                chord.modifier_only = true;
            }
            "alt" => {
                chord.vk = VK_RMENU;
                chord.modifier_only = true;
            }
            "shift" => {
                chord.vk = VK_RSHIFT;
                chord.modifier_only = true;
            }
            "win" => {
                chord.vk = VK_RWIN;
                chord.modifier_only = true;
            }
            other => {
                chord.vk = parse_key(other)
                    .ok_or_else(|| format!("unknown key {other:?} in chord {text:?}"))?;
                if chord.vk == 0 {
                    return Err(String::from("the trigger key is empty"));
                }
                // `rightctrl` (and the other left/right names) is the modifier-only
                // mode, not a key that needs a modifier beside it.
                if is_modifier(chord.vk) {
                    chord.modifier_only = true;
                }
            }
        }

        // Any keyboard key and middle/side mouse buttons may be used standalone;
        // only bare left/right click (`Mouse1`, `Mouse2`) still require a modifier
        // so they can never block normal clicking across Windows.
        if !any_modifier && is_mouse(chord.vk) && !is_standalone_mouse(chord.vk) {
            return Err(format!(
                "{text:?} needs a modifier — bare left/right click would block normal clicking; \
                 use ctrl+{text}, a side button such as mouse5, or any keyboard key"
            ));
        }
        if chord.modifier_only && any_modifier {
            return Err(format!(
                "{text:?} names a modifier as its key and also as a requirement"
            ));
        }
        Ok(chord)
    }

    /// Is the whole chord down?
    fn matches(&self, down: &[bool; 256]) -> bool {
        let held = |generic: u16, left: u16, right: u16| {
            down[generic as usize] || down[left as usize] || down[right as usize]
        };
        if self.ctrl && !held(VK_CONTROL, VK_LCONTROL, VK_RCONTROL) {
            return false;
        }
        if self.alt && !held(VK_MENU, VK_LMENU, VK_RMENU) {
            return false;
        }
        if self.shift && !held(VK_SHIFT, VK_LSHIFT, VK_RSHIFT) {
            return false;
        }
        if self.win && !(down[VK_LWIN as usize] || down[VK_RWIN as usize]) {
            return false;
        }
        down[self.vk as usize & 0xff]
    }

    /// Is this key part of the chord? Releasing any member ends the utterance.
    pub(crate) fn blocks(self, other: Self) -> bool {
        self.modifier_only && other.is_member(self.vk)
    }

    fn is_member(&self, vk: u16) -> bool {
        if vk == self.vk {
            return true;
        }
        let modifier = |generic: u16, left: u16, right: u16| vk == generic || vk == left || vk == right;
        (self.ctrl && modifier(VK_CONTROL, VK_LCONTROL, VK_RCONTROL))
            || (self.alt && modifier(VK_MENU, VK_LMENU, VK_RMENU))
            || (self.shift && modifier(VK_SHIFT, VK_LSHIFT, VK_RSHIFT))
            || (self.win && (vk == VK_LWIN || vk == VK_RWIN))
    }

    pub fn describe(&self) -> String {
        let mut out = String::new();
        if self.ctrl {
            out.push_str("Ctrl+");
        }
        if self.alt {
            out.push_str("Alt+");
        }
        if self.shift {
            out.push_str("Shift+");
        }
        if self.win {
            out.push_str("Win+");
        }
        out.push_str(&key_name(self.vk));
        out
    }

    fn matches_profile(&self, down: &[bool; 256]) -> bool {
        self.matches(down) && [VK_CONTROL, VK_LCONTROL, VK_RCONTROL, VK_MENU, VK_LMENU, VK_RMENU,
            VK_SHIFT, VK_LSHIFT, VK_RSHIFT, VK_LWIN, VK_RWIN].into_iter()
            .all(|key| !down[key as usize] || self.is_member(key))
    }

    fn to_bits(self) -> u32 {
        (self.vk as u32)
            | ((self.ctrl as u32) << 16)
            | ((self.alt as u32) << 17)
            | ((self.shift as u32) << 18)
            | ((self.win as u32) << 19)
            | ((self.modifier_only as u32) << 20)
    }

    fn from_bits(bits: u32) -> Chord {
        Chord {
            vk: (bits & 0xFFFF) as u16,
            ctrl: (bits & (1 << 16)) != 0,
            alt: (bits & (1 << 17)) != 0,
            shift: (bits & (1 << 18)) != 0,
            win: (bits & (1 << 19)) != 0,
            modifier_only: (bits & (1 << 20)) != 0,
        }
    }
}

fn parse_key(name: &str) -> Option<u16> {
    let lower = name.to_ascii_lowercase();
    let mut chars = lower.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_alphabetic() {
            return Some(c.to_ascii_uppercase() as u16);
        }
        if c.is_ascii_digit() {
            return Some(c as u16);
        }
    }
    let named = match lower.as_str() {
        "leftctrl" => VK_LCONTROL,
        "rightctrl" => VK_RCONTROL,
        "leftalt" => VK_LMENU,
        "rightalt" => VK_RMENU,
        "leftshift" => VK_LSHIFT,
        "rightshift" => VK_RSHIFT,
        "leftwin" => VK_LWIN,
        "rightwin" => VK_RWIN,
        // Mouse buttons. The side buttons are "4" and "5" as every game and
        // macro tool names them, and the official XBUTTON names work as well.
        "mouse1" | "mouseleft" | "m1" => VK_LBUTTON,
        "mouse2" | "mouseright" | "m2" => VK_RBUTTON,
        "mouse3" | "mousemiddle" | "m3" => VK_MBUTTON,
        "mouse4" | "xbutton1" | "m4" => VK_XBUTTON1,
        "mouse5" | "xbutton2" | "m5" => VK_XBUTTON2,
        "space" => 0x20,
        "tab" => 0x09,
        "enter" | "return" => 0x0D,
        "esc" | "escape" => 0x1B,
        "backspace" => 0x08,
        "insert" => 0x2D,
        "delete" | "del" => 0x2E,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "capslock" => 0x14,
        "numlock" => 0x90,
        "scrolllock" => 0x91,
        "pause" => 0x13,
        "printscreen" => 0x2C,
        "apps" | "contextmenu" => 0x5D,
        "fn" | "globe" => 0xFF,
        "numpad0" => 0x60,
        "numpad1" => 0x61,
        "numpad2" => 0x62,
        "numpad3" => 0x63,
        "numpad4" => 0x64,
        "numpad5" => 0x65,
        "numpad6" => 0x66,
        "numpad7" => 0x67,
        "numpad8" => 0x68,
        "numpad9" => 0x69,
        "numpadmul" | "multiply" => 0x6A,
        "numpadadd" | "add" => 0x6B,
        "numpadsub" | "subtract" => 0x6D,
        "numpaddec" | "decimal" => 0x6E,
        "numpaddiv" | "divide" => 0x6F,
        "oem102" => 0xE2,
        "`" | "backtick" | "grave" => 0xC0,
        "-" | "minus" => 0xBD,
        "=" | "equals" => 0xBB,
        "[" | "lbracket" => 0xDB,
        "]" | "rbracket" => 0xDD,
        "\\" | "backslash" => 0xDC,
        ";" | "semicolon" => 0xBA,
        "'" | "quote" => 0xDE,
        "," | "comma" => 0xBC,
        "." | "period" => 0xBE,
        "/" | "slash" => 0xBF,
        _ => {
            if let Some(hex) = lower.strip_prefix("vk0x").or_else(|| lower.strip_prefix("vk 0x")) {
                if let Ok(v) = u16::from_str_radix(hex, 16)
                    && (1..=0xFF).contains(&v)
                {
                    return Some(v);
                }
                return None;
            }
            let digits = lower.strip_prefix('f').and_then(|n| n.parse::<u16>().ok());
            match digits {
                Some(n) if (1..=24).contains(&n) => 0x6F + n,
                _ => return None,
            }
        }
    };
    Some(named)
}

/// Does holding this chord look like a lone Alt or Win tap to everyone else? Its
/// modifiers pass through while its trigger key is swallowed.
fn needs_menu_mask(chord: Chord) -> bool {
    chord.alt || chord.win || MENU_KEYS.contains(&chord.vk)
}

/// Is this virtual key a modifier on its own?
pub fn is_modifier(vk: u16) -> bool {
    matches!(
        vk,
        VK_SHIFT | VK_CONTROL | VK_MENU | VK_LSHIFT | VK_RSHIFT | VK_LCONTROL | VK_RCONTROL
            | VK_LMENU | VK_RMENU | VK_LWIN | VK_RWIN
    )
}

fn key_name(vk: u16) -> String {
    match vk {
        VK_LBUTTON => String::from("Mouse1"),
        VK_RBUTTON => String::from("Mouse2"),
        VK_MBUTTON => String::from("Mouse3"),
        VK_XBUTTON1 => String::from("Mouse4"),
        VK_XBUTTON2 => String::from("Mouse5"),
        VK_LCONTROL => String::from("LeftCtrl"),
        VK_RCONTROL => String::from("RightCtrl"),
        VK_LMENU => String::from("LeftAlt"),
        VK_RMENU => String::from("RightAlt"),
        VK_LSHIFT => String::from("LeftShift"),
        VK_RSHIFT => String::from("RightShift"),
        VK_LWIN => String::from("LeftWin"),
        VK_RWIN => String::from("RightWin"),
        0x20 => String::from("Space"),
        0x09 => String::from("Tab"),
        0x0D => String::from("Enter"),
        0x1B => String::from("Esc"),
        0x08 => String::from("Backspace"),
        0x2D => String::from("Insert"),
        0x2E => String::from("Delete"),
        0x24 => String::from("Home"),
        0x23 => String::from("End"),
        0x21 => String::from("PageUp"),
        0x22 => String::from("PageDown"),
        0x25 => String::from("Left"),
        0x26 => String::from("Up"),
        0x27 => String::from("Right"),
        0x28 => String::from("Down"),
        0x14 => String::from("CapsLock"),
        0x90 => String::from("NumLock"),
        0x91 => String::from("ScrollLock"),
        0x13 => String::from("Pause"),
        0x2C => String::from("PrintScreen"),
        0x5D => String::from("Apps"),
        0xFF => String::from("Fn"),
        0x60..=0x69 => format!("Numpad{}", vk - 0x60),
        0x6A => String::from("NumpadMul"),
        0x6B => String::from("NumpadAdd"),
        0x6D => String::from("NumpadSub"),
        0x6E => String::from("NumpadDec"),
        0x6F => String::from("NumpadDiv"),
        0xE2 => String::from("OEM102"),
        0xC0 => String::from("Backtick"),
        0xBD => String::from("Minus"),
        0xBB => String::from("Equals"),
        0xDB => String::from("LBracket"),
        0xDD => String::from("RBracket"),
        0xDC => String::from("Backslash"),
        0xBA => String::from("Semicolon"),
        0xDE => String::from("Quote"),
        0xBC => String::from("Comma"),
        0xBE => String::from("Period"),
        0xBF => String::from("Slash"),
        v if (0x41..=0x5A).contains(&v) => char::from_u32(v as u32).unwrap_or('?').to_string(),
        v if (0x30..=0x39).contains(&v) => char::from_u32(v as u32).unwrap_or('?').to_string(),
        v if (0x70..=0x87).contains(&v) => format!("F{}", v - 0x6F),
        v => format!("VK0x{v:02X}"),
    }
}

// ---------------------------------------------------------------------------
// The hook thread
// ---------------------------------------------------------------------------

struct State {
    tx: Sender<Ptt>,
    /// Packed `Chord::to_bits`, updated atomically by `set_chord` with no lock
    /// inside low-level hook callbacks.
    chord: AtomicU32,
    armed: AtomicBool,
    hands_free: AtomicBool,
    /// Bumped whenever key state must be reset (pause/resume/external end), read
    /// by the hook thread on the next event.
    reset_gen: AtomicU64,
}

struct HookLocal {
    down: [bool; 256],
    active_chord: Option<Chord>,
    /// Keys whose down was swallowed. Windows never saw it, so `GetAsyncKeyState`
    /// reports them up while they are held: only the hook's own key-up may clear one.
    swallowed: [bool; 256],
    /// Passed-through keys the watchdog has seen physically down since their press.
    seen_down: [bool; 256],
    /// An Alt or Win chord completed and `VK_MENU_MASK` is still to be sent.
    menu_mask: bool,
    seen_gen: u64,
    gesture: GestureReducer,
}

impl Default for HookLocal {
    fn default() -> HookLocal {
        HookLocal {
            down: [false; 256],
            active_chord: None,
            swallowed: [false; 256],
            seen_down: [false; 256],
            menu_mask: false,
            seen_gen: 0,
            gesture: GestureReducer::new(false),
        }
    }
}

fn action_to_ptt(act: GestureAction, at: Instant) -> Ptt {
    match act {
        GestureAction::Start => { crate::translation::invalidate(); Ptt::Down }
        GestureAction::PendingGap => Ptt::PendingGap(at),
        GestureAction::LockHandsFree => Ptt::HandsFree,
        GestureAction::Finish => Ptt::Up(at),
        GestureAction::Cancel => { crate::translation::invalidate(); Ptt::Cancel }
    }
}

pub fn set_hands_free(enabled: bool) {
    if let Some(state) = STATE.get() {
        state.hands_free.store(enabled, Ordering::Release);
    }
}

pub fn notify_session_ended() {
    if let Some(state) = STATE.get() {
        state.reset_gen.fetch_add(1, Ordering::AcqRel);
        state.armed.store(false, Ordering::Release);
    }
}

thread_local! {
    static LOCAL: RefCell<HookLocal> = RefCell::new(HookLocal::default());
}

static STATE: OnceLock<State> = OnceLock::new();

/// Set while the settings window captures a new chord: the user is typing there,
/// and nothing they type may start a recording.
static PAUSED: AtomicBool = AtomicBool::new(false);

/// Stop or resume watching for the chord. Pausing also clears the key state, so a
/// key held across the pause cannot complete a chord on resume.
pub fn set_paused(paused: bool) {
    change_pause(&PAUSED, STATE.get(), paused);
}

fn change_pause(flag: &AtomicBool, state: Option<&State>, paused: bool) {
    if paused {
        // Set PAUSED first so no callback can race and re-arm after we clear.
        flag.store(true, Ordering::Release);
        if let Some(state) = state {
            state.reset_gen.fetch_add(1, Ordering::AcqRel);
            let was_armed = state.armed.swap(false, Ordering::AcqRel);
            if was_armed {
                let _ = state.tx.send(Ptt::Cancel);
            }
        }
    } else if flag.load(Ordering::Acquire) {
        if let Some(state) = state {
            state.reset_gen.fetch_add(1, Ordering::AcqRel);
            state.armed.store(false, Ordering::Release);
        }
        flag.store(false, Ordering::Release);
    }
}

/// Replace the chord in the running hook, so a new shortcut needs no restart. A
/// hold already in progress keeps the chord it started with.
pub fn set_chord(chord: Chord) {
    if let Some(state) = STATE.get() {
        state.chord.store(chord.to_bits(), Ordering::Release);
    }
}

pub struct Hook {
    thread_id: u32,
    handle: Option<JoinHandle<()>>,
}

impl Drop for Hook {
    fn drop(&mut self) {
        if self.thread_id != 0 {
            // SAFETY: `thread_id` is the hook thread whose Win32 message queue
            // was created via PeekMessageW before `spawn` returned.
            unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Install the hook and start its message pump. Returns once the hook is
/// installed, so a failure is reported before the caller claims to be listening.
pub fn spawn(chord: Chord, hands_free: bool, tx: Sender<Ptt>) -> Result<Hook, String> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, String>>();
    let handle = thread::Builder::new()
        .name(String::from("walkie-hook"))
        .spawn(move || pump(chord, hands_free, tx, ready_tx))
        .map_err(|e| format!("could not start the hook thread: {e}"))?;
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(thread_id)) => Ok(Hook { thread_id, handle: Some(handle) }),
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => Err(String::from("the keyboard hook thread did not start within 5 s")),
    }
}

fn pump(chord: Chord, hands_free: bool, tx: Sender<Ptt>, ready: Sender<Result<u32, String>>) {
    if STATE
        .set(State {
            tx,
            chord: AtomicU32::new(chord.to_bits()),
            armed: AtomicBool::new(false),
            hands_free: AtomicBool::new(hands_free),
            reset_gen: AtomicU64::new(0),
        })
        .is_err()
    {
        let _ = ready.send(Err(String::from("the keyboard hook was already installed")));
        return;
    }

    let mut msg = MSG::default();
    unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
    let thread_id = unsafe { GetCurrentThreadId() };

    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL as i32, Some(callback), std::ptr::null_mut(), 0) };
    if hook.is_null() {
        let code = unsafe { GetLastError() };
        let _ = ready.send(Err(format!(
            "SetWindowsHookEx(WH_KEYBOARD_LL) failed with {code}\n  \
             some security software blocks low-level hooks; close it or run the app \
             at a different integrity level"
        )));
        return;
    }
    let mouse =
        unsafe { SetWindowsHookExW(WH_MOUSE_LL as i32, Some(mouse_callback), std::ptr::null_mut(), 0) };
    let timer_id = unsafe { SetTimer(std::ptr::null_mut(), 0, 50, None) };
    let _ = ready.send(Ok(thread_id));

    loop {
        let got = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if got == 0 || got == -1 {
            break;
        }
        if msg.message == WM_TIMER
            && let Some(state) = STATE.get()
        {
            let ptt = LOCAL.with(|cell| {
                let mut local = cell.borrow_mut();
                sync_local(&mut local, state, is_physically_down);
                sweep(&mut local, current_chord(state), &state.armed, is_physically_down)
            });
            if let Some(ev) = ptt {
                let _ = state.tx.send(ev);
            }
        }
        // Sent from here and not from the hook: an event injected inside the hook
        // lands before the key being handled. `LOCAL` must not be borrowed, because
        // `SendInput` can run the hook callbacks.
        if LOCAL.with(|cell| take_menu_mask(&mut cell.borrow_mut(), is_physically_down)) {
            let inputs = [vk_input(VK_MENU_MASK, false), vk_input(VK_MENU_MASK, true)];
            unsafe {
                SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32)
            };
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unsafe {
        if timer_id != 0 {
            KillTimer(std::ptr::null_mut(), timer_id);
        }
        if !mouse.is_null() {
            UnhookWindowsHookEx(mouse);
        }
        UnhookWindowsHookEx(hook);
    }
}

fn current_chord(state: &State) -> Chord {
    Chord::from_bits(state.chord.load(Ordering::Acquire))
}

fn is_physically_down(vk: u16) -> bool {
    (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
}

/// One watchdog pass over the key state, run on the 50 ms timer.
///
/// `phys_down` is wrong for a swallowed key, so no pass here ever clears
/// `swallowed`. A gesture does not wait for such a key either: `swallowed` alone
/// keeps its repeats away, and a key-up lost to the secure desktop then costs one
/// press of that key instead of blocking every other shortcut.
fn sweep(
    local: &mut HookLocal,
    configured: Chord,
    armed: &AtomicBool,
    phys_down: impl Fn(u16) -> bool,
) -> Option<Ptt> {
    let chord = local.active_chord.unwrap_or(configured);
    if local.gesture.is_holding() {
        // A UAC prompt, the lock screen or an elevated window takes the key-up away
        // from the hook. A key counts as released only after it was seen down, so a
        // press still on its way, or eaten by another program's hook, is not cut off.
        for vk in 0..local.down.len() as u16 {
            let slot = vk as usize;
            if !local.down[slot] || local.swallowed[slot] || !chord.is_member(vk) {
                continue;
            }
            if phys_down(vk) {
                local.seen_down[slot] = true;
            } else if local.seen_down[slot] {
                return apply_transition(local, configured, armed, vk, false, phys_down);
            }
        }
    }
    if local.gesture.is_awaiting_release() {
        for (code, held) in local.down.iter_mut().enumerate() {
            if *held && chord.is_member(code as u16) && !phys_down(code as u16) {
                *held = false;
            }
        }
        if !local.down.iter().enumerate().any(|(code, held)| *held && chord.is_member(code as u16)) {
            local.gesture.on_all_released();
            local.active_chord = None;
        }
    }
    if !local.gesture.is_active() {
        for slot in 0..local.swallowed.len() {
            if local.swallowed[slot] && !phys_down(slot as u16) {
                local.down[slot] = false;
            }
        }
    }
    let now = Instant::now();
    let act = local.gesture.on_tick(now);
    if matches!(act, Some(GestureAction::Finish)) {
        local.active_chord = None;
        armed.store(false, Ordering::Release);
    }
    act.map(|a| action_to_ptt(a, now))
}

/// Is it time to send the menu mask? Only once Windows itself has the Alt or Win
/// key down, because a mask that arrives before it masks nothing.
fn take_menu_mask(local: &mut HookLocal, phys_down: impl Fn(u16) -> bool) -> bool {
    if !local.menu_mask {
        return false;
    }
    let due = MENU_KEYS.iter().any(|&key| phys_down(key));
    if due || !MENU_KEYS.iter().any(|&key| local.down[key as usize]) {
        local.menu_mask = false;
    }
    due
}

/// Have the pump send a pending menu mask as soon as this callback returns.
fn wake_for_menu_mask(local: &HookLocal) {
    if local.menu_mask {
        unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_NULL, 0, 0) };
    }
}

fn sync_local(local: &mut HookLocal, state: &State, phys_down: impl Fn(u16) -> bool) {
    local
        .gesture
        .set_hands_free_enabled(state.hands_free.load(Ordering::Acquire));
    let generation = state.reset_gen.load(Ordering::Acquire);
    if local.seen_gen != generation {
        let paused = PAUSED.load(Ordering::Acquire);
        let chord = local.active_chord.unwrap_or_else(|| current_chord(state));
        for (index, held) in local.down.iter_mut().enumerate() {
            *held = !paused && chord.is_member(index as u16) && phys_down(index as u16);
        }
        let held = local.down.iter().any(|down| *down);
        local.active_chord = held.then_some(chord);
        // While paused the hook sees no key-up, so nothing may stay swallowed.
        if paused {
            local.swallowed.fill(false);
        }
        let escape_held = !paused && local.gesture.is_swallowing_escape();
        local.gesture.reset(held);
        if escape_held {
            local.gesture.consume_escape();
        }
        local.seen_gen = generation;
    }
}

/// Reconcile any required modifier in `chord` (other than the just-arriving `vk`)
/// against real hardware state so a missed `WM_KEYUP` (e.g. UAC or `Win+L`)
/// cannot leave a modifier permanently latched.
fn reconcile_modifiers(
    chord: Chord,
    current_vk: u16,
    down: &mut [bool; 256],
    phys_down: impl Fn(u16) -> bool,
) -> bool {
    let check_group = |down: &mut [bool; 256], keys: &[u16]| -> bool {
        if keys.contains(&current_vk) {
            return true;
        }
        if keys.iter().any(|&k| phys_down(k)) {
            return true;
        }
        for &k in keys {
            down[k as usize] = false;
        }
        false
    };
    if chord.ctrl && !check_group(down, &[VK_CONTROL, VK_LCONTROL, VK_RCONTROL]) {
        return false;
    }
    if chord.alt && !check_group(down, &[VK_MENU, VK_LMENU, VK_RMENU]) {
        return false;
    }
    if chord.shift && !check_group(down, &[VK_SHIFT, VK_LSHIFT, VK_RSHIFT]) {
        return false;
    }
    if chord.win && !check_group(down, &[VK_LWIN, VK_RWIN]) {
        return false;
    }
    true
}

/// Pure transition core shared by the live hook callbacks and unit tests.
fn apply_transition(
    local: &mut HookLocal,
    configured: Chord,
    armed: &AtomicBool,
    vk: u16,
    pressed: bool,
    phys_down: impl Fn(u16) -> bool,
) -> Option<Ptt> {
    let now = Instant::now();
    let slot = (vk & 0xff) as usize;
    let was_down = local.down[slot];
    local.down[slot] = pressed;
    if pressed && !was_down {
        local.seen_down[slot] = false;
        for key in [VK_CONTROL, VK_LCONTROL, VK_RCONTROL, VK_MENU, VK_LMENU, VK_RMENU,
            VK_SHIFT, VK_LSHIFT, VK_RSHIFT, VK_LWIN, VK_RWIN] {
            if key != vk && local.down[key as usize] && !phys_down(key) {
                local.down[key as usize] = false;
            }
        }
    }
    let exact = |chord: &Chord| {
        chord.vk == vk && chord.matches_profile(&local.down)
            && !(chord.ctrl && chord.alt && local.down[VK_RMENU as usize] && local.down[VK_LCONTROL as usize])
    };
    if pressed && !was_down && let Some((chord, event)) = crate::offline::shortcut()
        .filter(exact).map(|chord| (chord, None))
        .or_else(|| crate::translation::matching(exact).map(|(chord, request)| (chord, Some(request))))
        && reconcile_modifiers(chord, vk, &mut local.down, &phys_down) {
        local.menu_mask |= needs_menu_mask(chord);
        if !local.gesture.select_mode(configured.blocks(chord)) { return Some(Ptt::BlockedSelector); }
        local.active_chord = Some(chord);
        armed.store(false, Ordering::Release);
        return Some(event.map_or_else(crate::offline::shortcut_pressed, Ptt::Switch));
    }
    if local.gesture.is_awaiting_release() {
        let active = local.active_chord.unwrap_or(configured);
        if !local.down.iter().enumerate().any(|(code, down)| *down && active.is_member(code as u16))
        {
            local.gesture.on_all_released();
            local.active_chord = None;
        }
        return None;
    }
    if pressed {
        if was_down {
            return None;
        }
        if vk == configured.vk && configured.matches(&local.down) {
            if !reconcile_modifiers(configured, vk, &mut local.down, phys_down) {
                return None;
            }
            local.menu_mask |= needs_menu_mask(configured);
            let prefix = crate::translation::matching(|chord| configured.blocks(*chord)).is_some();
            if let Some(act) = local.gesture.primary_down(now, prefix) {
                if matches!(act, GestureAction::Start | GestureAction::LockHandsFree) {
                    local.active_chord = Some(configured);
                    armed.store(true, Ordering::Release);
                } else if matches!(act, GestureAction::Finish) {
                    if !local.gesture.is_awaiting_release() { local.active_chord = None; }
                    armed.store(false, Ordering::Release);
                }
                return Some(if prefix && act == GestureAction::Start { Ptt::Prefix } else { action_to_ptt(act, now) });
            }
        }
    } else {
        let active = local.active_chord.unwrap_or(configured);
        if active.is_member(vk)
            && let Some(act) = local.gesture.on_chord_up(now)
        {
            if matches!(act, GestureAction::Finish) {
                if local.gesture.is_awaiting_release() && !local.down.iter().enumerate().any(|(code, down)| *down && active.is_member(code as u16)) {
                    local.gesture.on_all_released();
                }
                if !local.gesture.is_awaiting_release() { local.active_chord = None; }
                armed.store(false, Ordering::Release);
            }
            return Some(action_to_ptt(act, now));
        }
    }
    None
}

fn keyboard_transition(
    local: &mut HookLocal,
    configured: Chord,
    armed: &AtomicBool,
    vk: u16,
    pressed: bool,
    phys_down: impl Fn(u16) -> bool,
) -> (Option<Ptt>, bool) {
    if local.swallowed[vk as usize] && pressed {
        return (None, true);
    }
    // Repeats of a lone Alt or Win shortcut would follow the menu mask and make the
    // hold look like a lone tap again.
    if pressed && local.down[vk as usize] && MENU_KEYS.contains(&vk)
        && local.active_chord.is_some_and(|chord| chord.vk == vk)
    {
        return (None, true);
    }
    let event = apply_transition(local, configured, armed, vk, pressed, phys_down);
    if pressed && event.is_some() && (vk == configured.vk || matches!(event, Some(Ptt::Switch(_) | Ptt::Offline(_) | Ptt::BlockedSelector))) && !is_modifier(vk) {
        local.swallowed[vk as usize] = true;
        return (event, true);
    }
    if !pressed && local.swallowed[vk as usize] {
        local.swallowed[vk as usize] = false;
        return (event, true);
    }
    (event, false)
}

/// Decide whether a mouse event should be swallowed (paired Down/Up, only when
/// the button actually completed the chord with its required modifiers).
fn mouse_should_swallow(
    local: &mut HookLocal,
    configured: Chord,
    vk: u16,
    pressed: bool,
    transition_event: Option<Ptt>,
) -> bool {
    if pressed {
        if transition_event.is_some() && (configured.vk == vk || matches!(transition_event, Some(Ptt::Switch(_) | Ptt::Offline(_) | Ptt::BlockedSelector))) {
            local.swallowed[vk as usize] = true;
            return true;
        }
        // Buttons do not repeat: a new press means the last release was missed, and
        // the release of a press that passed through must pass through too.
        local.swallowed[vk as usize] = false;
        false
    } else if local.swallowed[vk as usize] {
        local.swallowed[vk as usize] = false;
        true
    } else {
        false
    }
}

/// The hook callback. Runs on the hook thread's message queue and stays
/// lock-free and allocation-free.
unsafe extern "system" fn callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let chain = |wparam, lparam| unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) };
    if code < 0 {
        return chain(wparam, lparam);
    }
    let Some(state) = STATE.get() else {
        return chain(wparam, lparam);
    };

    // SAFETY: for WH_KEYBOARD_LL the system passes a KBDLLHOOKSTRUCT for the life
    // of the callback; nothing stores this reference.
    let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
    let injected = kb.flags & (LLKHF_INJECTED | LLKHF_LOWER_IL_INJECTED);
    if injected != 0 {
        return chain(wparam, lparam);
    }

    if PAUSED.load(Ordering::Acquire) {
        return chain(wparam, lparam);
    }

    let event = match wparam as u32 {
        WM_KEYDOWN | WM_SYSKEYDOWN => Some(((kb.vkCode & 0xff) as u16, true)),
        WM_KEYUP | WM_SYSKEYUP => Some(((kb.vkCode & 0xff) as u16, false)),
        _ => None,
    };
    if let Some((vk, pressed)) = event {
        let configured = current_chord(state);
        let (ptt, swallow) = LOCAL.with(|cell| {
            let mut local = cell.borrow_mut();
            sync_local(&mut local, state, is_physically_down);
            if pressed && !local.gesture.is_active() && crate::offline::picker::key(vk) {
                local.swallowed[vk as usize] = true;
                return (None, true);
            }
            if vk == VK_ESCAPE
                && (local.gesture.is_swallowing_escape()
                    || (local.gesture.is_active() && configured.vk != VK_ESCAPE))
            {
                let (act, sup) = local.gesture.on_escape(pressed);
                if act.is_some() {
                    if !local.gesture.is_awaiting_release() { local.active_chord = None; }
                    state.armed.store(false, Ordering::Release);
                }
                let now = Instant::now();
                (act.map(|a| action_to_ptt(a, now)), sup)
            } else if vk == VK_ESCAPE && pressed && !configured.reserves_escape()
                && !local.gesture.is_active() && crate::translation::cancel_pending() {
                local.gesture.consume_escape();
                (Some(Ptt::Cancel), true)
            } else {
                let outcome = keyboard_transition(
                    &mut local,
                    configured,
                    &state.armed,
                    vk,
                    pressed,
                    is_physically_down,
                );
                wake_for_menu_mask(&local);
                outcome
            }
        });
        if pressed && !swallow && !is_modifier(vk) {
            crate::offline::replacement::interrupted();
        }
        if let Some(ptt) = ptt {
            let _ = state.tx.send(ptt);
        }
        if swallow {
            return 1;
        }
    }
    chain(wparam, lparam)
}

/// `MSLLHOOKSTRUCT`, which windows-sys does not export for this module.
#[repr(C)]
pub struct MouseHook {
    pub pt: POINT,
    pub mouse_data: u32,
    pub flags: u32,
    pub time: u32,
    pub extra: usize,
}

const LLMHF_INJECTED: u32 = 0x0001;
const LLMHF_LOWER_IL_INJECTED: u32 = 0x0002;

/// Was this mouse event made by a program rather than by the person? Our own
/// injected input must never complete a chord.
pub fn mouse_injected(flags: u32) -> bool {
    flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) != 0
}

/// Which virtual key a mouse message means, and whether it went down or up.
pub fn mouse_button(message: u32, data: u32) -> Option<(u16, bool)> {
    // The side buttons are named in the high word of `mouseData`.
    let side = if (data >> 16) == 2 { VK_XBUTTON2 } else { VK_XBUTTON1 };
    match message {
        WM_LBUTTONDOWN => Some((VK_LBUTTON, true)),
        WM_LBUTTONUP => Some((VK_LBUTTON, false)),
        WM_RBUTTONDOWN => Some((VK_RBUTTON, true)),
        WM_RBUTTONUP => Some((VK_RBUTTON, false)),
        WM_MBUTTONDOWN => Some((VK_MBUTTON, true)),
        WM_MBUTTONUP => Some((VK_MBUTTON, false)),
        WM_XBUTTONDOWN => Some((side, true)),
        WM_XBUTTONUP => Some((side, false)),
        _ => None,
    }
}

/// The mouse hook. It reads only buttons, and swallows a button only when it
/// actually completes the active chord (with its required modifiers held), plus
/// the matching button release.
unsafe extern "system" fn mouse_callback(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let chain = |wparam, lparam| unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) };
    if code < 0 {
        return chain(wparam, lparam);
    }
    let Some(state) = STATE.get() else {
        return chain(wparam, lparam);
    };
    // SAFETY: for WH_MOUSE_LL the system passes an MSLLHOOKSTRUCT for the life of
    // the callback; nothing stores this reference.
    let mouse = unsafe { &*(lparam as *const MouseHook) };
    if mouse_injected(mouse.flags) {
        return chain(wparam, lparam);
    }
    if PAUSED.load(Ordering::Acquire) {
        return chain(wparam, lparam);
    }
    let Some((vk, pressed)) = mouse_button(wparam as u32, mouse.mouse_data) else {
        return chain(wparam, lparam);
    };
    let configured = current_chord(state);
    let (ptt, swallow) = LOCAL.with(|cell| {
        let mut local = cell.borrow_mut();
        sync_local(&mut local, state, is_physically_down);
        let ptt =
            apply_transition(&mut local, configured, &state.armed, vk, pressed, is_physically_down);
        let swallow = mouse_should_swallow(&mut local, configured, vk, pressed, ptt);
        wake_for_menu_mask(&local);
        (ptt, swallow)
    });
    if pressed && !swallow {
        crate::offline::picker::mouse_down(mouse.pt.x, mouse.pt.y);
    }
    if let Some(ptt) = ptt {
        let _ = state.tx.send(ptt);
    }
    if swallow { 1 } else { chain(wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reached(keys: &[u16]) -> [bool; 256] {
        let mut down = [false; 256];
        for &k in keys {
            down[k as usize] = true;
        }
        down
    }

    #[test]
    fn selection_swallows_repeats_and_never_finishes_in_either_order() {
        let primary = Chord::parse("RightCtrl").unwrap();
        let profile = Chord::parse("Ctrl+Alt+B").unwrap();
        crate::translation::install(vec![(profile, crate::translation::Mode::Cycle)]);
        for order in [[profile.vk, VK_RCONTROL], [VK_RCONTROL, profile.vk]] {
            let armed = AtomicBool::new(false);
            let mut local = HookLocal::default();
            local.down[VK_LWIN as usize] = true;
            let mut key = |code, pressed| keyboard_transition(&mut local, primary, &armed, code, pressed, |key| key != VK_LWIN);
            assert_eq!(key(VK_RCONTROL, true).0, Some(Ptt::Prefix));
            assert_eq!(key(VK_LMENU, true).0, None);
            assert!(matches!(key(profile.vk, true), (Some(Ptt::Switch(_)), true)));
            assert_eq!(key(profile.vk, true), (None, true));
            assert_eq!(key(profile.vk, false), (None, true));
            assert!(matches!(key(profile.vk, true), (Some(Ptt::Switch(_)), true)));
            assert_eq!(key(order[0], false).0, None);
            assert_eq!(key(order[1], false).0, None);
            assert_eq!(key(VK_LMENU, false).0, None);
            assert_eq!(key(VK_RCONTROL, true).0, Some(Ptt::Prefix));
        }
        crate::translation::install(Vec::new());
    }

    #[test]
    fn hands_free_finish_keeps_the_chord_for_watchdog_recovery() {
        let chord = Chord::parse("F8").unwrap();
        let armed = AtomicBool::new(false);
        let mut local = HookLocal::default();
        local.gesture.set_hands_free_enabled(true);
        for pressed in [true, false, true, false, true] {
            keyboard_transition(&mut local, chord, &armed, chord.vk, pressed, |_| true);
        }
        assert!(local.gesture.is_awaiting_release());
        assert_eq!(local.active_chord, Some(chord));
        assert!(!armed.load(Ordering::Acquire));
    }

    #[test]
    fn translation_requires_the_exact_modifier_set() {
        let chord = Chord::parse("Ctrl+Alt+N").unwrap();
        let mut keys = [false; 256];
        keys[VK_LCONTROL as usize] = true;
        keys[VK_LMENU as usize] = true;
        keys[chord.vk as usize] = true;
        assert!(chord.matches_profile(&keys));
        assert!(!Chord::parse("N").unwrap().matches_profile(&keys));
        keys[VK_LSHIFT as usize] = true;
        assert!(!chord.matches_profile(&keys));
    }

    #[test]
    fn default_chord_matches_only_with_every_modifier() {
        let chord = Chord::parse("ctrl+alt+d").expect("parses");
        assert!(chord.matches(&reached(&[VK_CONTROL, VK_MENU, 0x44])));
        assert!(chord.matches(&reached(&[VK_LCONTROL, VK_RMENU, 0x44])));
        assert!(!chord.matches(&reached(&[VK_CONTROL, 0x44])));
        assert!(!chord.matches(&reached(&[VK_CONTROL, VK_MENU])));
        // Extra modifiers do not break a chord: Shift+Ctrl+Alt+D still holds it.
        assert!(chord.matches(&reached(&[VK_CONTROL, VK_MENU, VK_SHIFT, 0x44])));
    }

    #[test]
    fn releasing_any_member_breaks_the_chord() {
        let chord = Chord::parse("ctrl+alt+d").expect("parses");
        assert!(chord.is_member(0x44));
        assert!(chord.is_member(VK_CONTROL));
        assert!(chord.is_member(VK_RMENU));
        assert!(!chord.is_member(VK_SHIFT));
        assert!(!chord.is_member(0x45));
    }

    #[test]
    fn standalone_keyboard_keys_are_allowed_and_invalid_chords_rejected() {
        assert!(Chord::parse("ctrl+").is_err());
        assert!(Chord::parse("hyper+d").is_err());
        // Any keyboard key is allowed standalone (including typing, nav, F-keys, numpad, OEM VKs).
        for spec in [
            "d", "space", "backtick", "left", "f9", "pagedown", "pageup", "pgdn", "pgup",
            "end", "home", "del", "insert", "pause", "capslock", "numpad0", "leftctrl", "fn",
            "vk0xe8",
        ] {
            let c = Chord::parse(spec).unwrap_or_else(|e| panic!("{spec}: {e}"));
            let rt = Chord::parse(&c.describe().to_lowercase())
                .unwrap_or_else(|e| panic!("round-trip {spec}: {e}"));
            assert_eq!(c, rt);
        }
    }

    #[test]
    fn modifier_only_chords_parse() {
        let chord = Chord::parse("rightctrl").expect("parses");
        assert!(chord.modifier_only);
        assert_eq!(chord.vk, VK_RCONTROL);
        assert_eq!(chord.describe(), "RightCtrl");
        assert!(Chord::parse("ctrl+rightctrl").is_err());
    }

    /// A side button is not a typing key, so it needs no modifier beside it, and
    /// it describes the way every game names it.
    #[test]
    fn mouse_buttons_are_a_chord_on_their_own() {
        let chord = Chord::parse("mouse5").expect("parses");
        assert!(is_mouse(chord.vk));
        assert_eq!(chord.vk, VK_XBUTTON2);
        assert_eq!(chord.describe(), "Mouse5");
        assert!(chord.matches(&reached(&[VK_XBUTTON2])));
        assert!(!chord.matches(&reached(&[VK_XBUTTON1])));
        assert_eq!(Chord::parse("mouse4").expect("parses").vk, VK_XBUTTON1);
        // With a modifier it is still a chord, and the modifier must be held.
        let held = Chord::parse("ctrl+mouse5").expect("parses");
        assert!(!held.matches(&reached(&[VK_XBUTTON2])));
        assert!(held.matches(&reached(&[VK_CONTROL, VK_XBUTTON2])));
        assert_eq!(held.describe(), "Ctrl+Mouse5");
    }

    #[test]
    fn names_round_trip() {
        assert_eq!(Chord::parse("shift+f9").expect("parses").describe(), "Shift+F9");
        assert_eq!(Chord::parse("ctrl+esc").expect("parses").describe(), "Ctrl+Esc");
        assert_eq!(Chord::parse("ctrl+alt+space").expect("parses").describe(), "Ctrl+Alt+Space");
        assert_eq!(Chord::parse("win+1").expect("parses").describe(), "Win+1");
    }

    #[test]
    fn bare_left_and_right_mouse_buttons_are_rejected() {
        assert!(Chord::parse("mouse1").is_err());
        assert!(Chord::parse("mouse2").is_err());
        assert!(Chord::parse("mouse3").is_ok());
        assert!(Chord::parse("ctrl+mouse1").is_ok());
        assert!(Chord::parse("alt+mouse2").is_ok());
    }

    #[test]
    fn every_named_key_round_trips_through_describe_and_parse() {
        let single_modifiers = [
            "leftctrl", "rightctrl", "leftalt", "rightalt", "leftshift", "rightshift", "leftwin",
            "rightwin",
        ];
        for name in single_modifiers {
            let chord = Chord::parse(name).unwrap_or_else(|e| panic!("{name}: {e}"));
            let again = Chord::parse(&chord.describe().to_lowercase())
                .unwrap_or_else(|e| panic!("round-trip {name} -> {}: {e}", chord.describe()));
            assert_eq!(chord, again);
            assert_eq!(Chord::from_bits(chord.to_bits()), chord);
        }
        let keys = [
            "space", "tab", "enter", "esc", "backspace", "insert", "delete", "home", "end",
            "pageup", "pagedown", "left", "up", "right", "down", "capslock", "numlock",
            "scrolllock", "pause", "printscreen", "backtick", "minus", "equals", "lbracket",
            "rbracket", "backslash", "semicolon", "quote", "comma", "period", "slash", "a", "z",
            "0", "9", "f1", "f12", "f24", "mouse1", "mouse2", "mouse3", "mouse4", "mouse5",
        ];
        for key in keys {
            let spec = format!("ctrl+{key}");
            let chord = Chord::parse(&spec).unwrap_or_else(|e| panic!("{spec}: {e}"));
            let again = Chord::parse(&chord.describe().to_lowercase())
                .unwrap_or_else(|e| panic!("round-trip {spec} -> {}: {e}", chord.describe()));
            assert_eq!(chord, again);
            assert_eq!(Chord::from_bits(chord.to_bits()), chord);
        }
    }

    #[test]
    fn redundant_resume_preserves_active_hold_and_release() {
        let chord = Chord::parse("a").unwrap();
        let (state, rx) = test_state(chord);
        let paused = AtomicBool::new(false);
        let mut local = HookLocal::default();
        let key = |local: &mut HookLocal, pressed| {
            keyboard_transition(local, chord, &state.armed, chord.vk, pressed, |_| true)
        };
        assert_eq!(key(&mut local, true), (Some(Ptt::Down), true));
        change_pause(&paused, Some(&state), false);
        sync_local(&mut local, &state, |_| true);
        assert!(matches!(key(&mut local, false), (Some(Ptt::Up(_)), true)));
        assert_eq!(key(&mut local, true), (Some(Ptt::Down), true));
        change_pause(&paused, Some(&state), true);
        change_pause(&paused, Some(&state), false);
        assert_eq!(rx.try_recv(), Ok(Ptt::Cancel));
        assert!(!state.armed.load(Ordering::Acquire));
    }

    #[test]
    fn bare_click_during_hands_free_is_not_a_shortcut() {
        let mut local = HookLocal::default();
        let chord = Chord::parse("ctrl+mouse1").unwrap();
        local.active_chord = Some(chord);
        assert!(!mouse_should_swallow(&mut local, chord, VK_LBUTTON, true, None));
    }

    #[test]
    fn cancelled_trigger_cannot_restart_until_released() {
        let chord = Chord::parse("a").unwrap();
        let armed = AtomicBool::new(false);
        let mut local = HookLocal::default();
        let transition = |local: &mut HookLocal, vk, pressed| {
            apply_transition(local, chord, &armed, vk, pressed, |_| true)
        };
        assert_eq!(transition(&mut local, chord.vk, true), Some(Ptt::Down));
        assert_eq!(local.gesture.on_escape(true).0, Some(GestureAction::Cancel));
        local.active_chord = None;
        armed.store(false, Ordering::Release);
        assert_eq!(transition(&mut local, chord.vk, true), None);
        assert_eq!(transition(&mut local, VK_LSHIFT, true), None);
        assert_eq!(transition(&mut local, chord.vk, false), None);
        assert_eq!(transition(&mut local, chord.vk, true), Some(Ptt::Down));
    }

    #[test]
    fn matched_key_and_repeats_are_consumed_but_unmatched_keys_pass() {
        let chord = Chord::parse("ctrl+delete").unwrap();
        let armed = AtomicBool::new(false);
        let mut local = HookLocal::default();
        let mut key = |vk, pressed| keyboard_transition(&mut local, chord, &armed, vk, pressed, |_| true);
        assert_eq!(key(chord.vk, true), (None, false));
        assert_eq!(key(chord.vk, false), (None, false));
        assert_eq!(key(VK_LCONTROL, true), (None, false));
        assert_eq!(key(chord.vk, true), (Some(Ptt::Down), true));
        assert_eq!(key(chord.vk, true), (None, true));
        assert!(matches!(key(VK_LCONTROL, false), (Some(Ptt::Up(_)), false)));
        assert_eq!(key(chord.vk, false), (None, true));
    }

    #[test]
    fn transition_and_mouse_swallow_enforce_modifiers_and_reconcile_stuck_keys() {
        let chord = Chord::parse("ctrl+mouse5").expect("parses");
        let armed = AtomicBool::new(false);
        let mut local = HookLocal::default();

        // Bare Mouse5 must NOT trigger or be swallowed when Ctrl is required.
        let ptt = apply_transition(&mut local, chord, &armed, VK_XBUTTON2, true, |_| false);
        assert_eq!(ptt, None);
        assert!(!mouse_should_swallow(&mut local, chord, VK_XBUTTON2, true, ptt));
        let ptt = apply_transition(&mut local, chord, &armed, VK_XBUTTON2, false, |_| false);
        assert_eq!(ptt, None);
        assert!(!mouse_should_swallow(&mut local, chord, VK_XBUTTON2, false, ptt));

        // Stale Ctrl in down[] that is NOT physically down must be cleared and not arm.
        local.down[VK_LCONTROL as usize] = true;
        let ptt = apply_transition(&mut local, chord, &armed, VK_XBUTTON2, true, |_| false);
        assert_eq!(ptt, None);
        assert!(!local.down[VK_LCONTROL as usize]);
        let _ = apply_transition(&mut local, chord, &armed, VK_XBUTTON2, false, |_| false);

        // Ctrl physically held + Mouse5 -> arms and swallows Down, then swallows Up
        // even if Ctrl is released first.
        apply_transition(&mut local, chord, &armed, VK_LCONTROL, true, |k| k == VK_LCONTROL);
        let ptt = apply_transition(&mut local, chord, &armed, VK_XBUTTON2, true, |k| k == VK_LCONTROL);
        assert_eq!(ptt, Some(Ptt::Down));
        assert!(mouse_should_swallow(&mut local, chord, VK_XBUTTON2, true, ptt));
        // Auto-repeat does not emit a second Down.
        assert_eq!(
            apply_transition(&mut local, chord, &armed, VK_XBUTTON2, true, |k| k == VK_LCONTROL),
            None
        );
        // Releasing Ctrl ends the hold, and releasing Mouse5 is still swallowed because Down was.
        assert!(matches!(
            apply_transition(&mut local, chord, &armed, VK_LCONTROL, false, |_| false),
            Some(Ptt::Up(_))
        ));
        let ptt = apply_transition(&mut local, chord, &armed, VK_XBUTTON2, false, |_| false);
        assert_eq!(ptt, None);
        assert!(mouse_should_swallow(&mut local, chord, VK_XBUTTON2, false, ptt));
    }

    fn test_state(chord: Chord) -> (State, mpsc::Receiver<Ptt>) {
        let (tx, rx) = mpsc::channel();
        let state = State {
            tx,
            chord: AtomicU32::new(chord.to_bits()),
            armed: AtomicBool::new(false),
            hands_free: AtomicBool::new(false),
            reset_gen: AtomicU64::new(0),
        };
        (state, rx)
    }

    #[test]
    fn swallowed_trigger_stays_swallowed_after_its_modifier_is_released() {
        let chord = Chord::parse("ctrl+alt+d").unwrap();
        let armed = AtomicBool::new(false);
        let mut local = HookLocal::default();
        // Windows never saw D go down, so it is reported up throughout.
        let key = |local: &mut HookLocal, vk, pressed| {
            keyboard_transition(local, chord, &armed, vk, pressed, |key| key != chord.vk)
        };
        key(&mut local, VK_LCONTROL, true);
        key(&mut local, VK_LMENU, true);
        assert_eq!(key(&mut local, chord.vk, true), (Some(Ptt::Down), true));
        assert!(matches!(key(&mut local, VK_LCONTROL, false), (Some(Ptt::Up(_)), false)));
        assert_eq!(sweep(&mut local, chord, &armed, |key| key == VK_LMENU), None);
        assert_eq!(key(&mut local, chord.vk, true), (None, true));
        assert_eq!(key(&mut local, chord.vk, false), (None, true));
        // Released for real: D types again.
        assert_eq!(key(&mut local, chord.vk, true), (None, false));
    }

    #[test]
    fn held_single_key_does_not_restart_after_finish_or_microphone_error() {
        let chord = Chord::parse("f8").unwrap();
        let (state, _rx) = test_state(chord);
        let mut local = HookLocal::default();
        let key = |local: &mut HookLocal, pressed| {
            keyboard_transition(local, chord, &state.armed, chord.vk, pressed, |_| false)
        };
        assert_eq!(key(&mut local, true), (Some(Ptt::Down), true));
        // The microphone did not open: the core loop ends the session.
        state.reset_gen.fetch_add(1, Ordering::AcqRel);
        sync_local(&mut local, &state, |_| false);
        sweep(&mut local, chord, &state.armed, |_| false);
        assert_eq!(key(&mut local, true), (None, true));
        assert_eq!(key(&mut local, false), (None, true));

        local.gesture.set_hands_free_enabled(true);
        for pressed in [true, false, true, false, true] {
            key(&mut local, pressed);
        }
        assert!(local.gesture.is_awaiting_release());
        sweep(&mut local, chord, &state.armed, |_| false);
        assert_eq!(key(&mut local, true), (None, true));
        assert_eq!(key(&mut local, false), (None, true));
        assert_eq!(key(&mut local, true), (Some(Ptt::Down), true));
    }

    #[test]
    fn missed_key_up_costs_one_press_at_most() {
        let chord = Chord::parse("f8").unwrap();
        let armed = AtomicBool::new(false);
        let mut local = HookLocal::default();
        local.swallowed[chord.vk as usize] = true;
        local.down[chord.vk as usize] = true;
        sweep(&mut local, chord, &armed, |_| false);
        let mut key = |pressed| keyboard_transition(&mut local, chord, &armed, chord.vk, pressed, |_| false);
        assert_eq!(key(true), (None, true));
        assert_eq!(key(false), (None, true));
        assert_eq!(key(true), (Some(Ptt::Down), true));

        // A button does not repeat, so its next press works at once, and the release
        // of a press that passed through is never swallowed.
        let chord = Chord::parse("ctrl+mouse5").unwrap();
        let mut local = HookLocal::default();
        local.swallowed[chord.vk as usize] = true;
        assert!(!mouse_should_swallow(&mut local, chord, chord.vk, true, None));
        assert!(!mouse_should_swallow(&mut local, chord, chord.vk, false, None));
    }

    #[test]
    fn held_escape_stays_swallowed_across_sweep_and_session_end() {
        let chord = Chord::parse("rightctrl").unwrap();
        let (state, _rx) = test_state(chord);
        let mut local = HookLocal::default();
        keyboard_transition(&mut local, chord, &state.armed, chord.vk, true, |_| true);
        assert_eq!(local.gesture.on_escape(true), (Some(GestureAction::Cancel), true));
        sweep(&mut local, chord, &state.armed, |key| key == chord.vk);
        state.reset_gen.fetch_add(1, Ordering::AcqRel);
        sync_local(&mut local, &state, |key| key == chord.vk);
        assert_eq!(local.gesture.on_escape(true), (None, true));
        assert_eq!(local.gesture.on_escape(false), (None, true));
        assert_eq!(local.gesture.on_escape(true), (None, false));
    }

    #[test]
    fn missed_release_of_a_passed_through_key_ends_the_hold() {
        let chord = Chord::parse("rightctrl").unwrap();
        let armed = AtomicBool::new(false);
        let mut local = HookLocal::default();
        assert_eq!(keyboard_transition(&mut local, chord, &armed, chord.vk, true, |_| false), (Some(Ptt::Down), false));
        // Not seen down yet: the press is still on its way to Windows.
        assert_eq!(sweep(&mut local, chord, &armed, |_| false), None);
        assert_eq!(sweep(&mut local, chord, &armed, |_| true), None);
        assert!(matches!(sweep(&mut local, chord, &armed, |_| false), Some(Ptt::Up(_))));
        assert!(!armed.load(Ordering::Acquire));
        assert_eq!(sweep(&mut local, chord, &armed, |_| false), None);

        // A swallowed key always reads as up and must not end its own hold.
        let chord = Chord::parse("f8").unwrap();
        let mut local = HookLocal::default();
        keyboard_transition(&mut local, chord, &armed, chord.vk, true, |_| false);
        for down in [false, true, false] {
            assert_eq!(sweep(&mut local, chord, &armed, |_| down), None);
        }
        assert!(local.gesture.is_holding());
    }

    #[test]
    fn alt_and_win_chords_need_a_menu_mask() {
        for name in ["rightalt", "leftalt", "leftwin", "rightwin", "ctrl+alt+d", "win+f9", "alt+mouse5"] {
            assert!(needs_menu_mask(Chord::parse(name).unwrap()), "{name}");
        }
        for name in ["rightctrl", "f8", "ctrl+shift+d", "mouse5"] {
            assert!(!needs_menu_mask(Chord::parse(name).unwrap()), "{name}");
        }
    }

    #[test]
    fn menu_mask_is_sent_once_after_the_key_is_down_and_repeats_do_not_follow_it() {
        let chord = Chord::parse("rightalt").unwrap();
        let armed = AtomicBool::new(false);
        let mut local = HookLocal::default();
        let key = |local: &mut HookLocal, pressed| {
            keyboard_transition(local, chord, &armed, chord.vk, pressed, |_| false)
        };
        assert_eq!(key(&mut local, true), (Some(Ptt::Down), false));
        assert!(!take_menu_mask(&mut local, |_| false));
        assert!(take_menu_mask(&mut local, |key| key == VK_RMENU));
        assert!(!take_menu_mask(&mut local, |_| true));
        assert_eq!(key(&mut local, true), (None, true));
        assert!(matches!(key(&mut local, false), (Some(Ptt::Up(_)), false)));
        // Released before the mask could be sent: too late to help, so drop it.
        assert_eq!(key(&mut local, true), (Some(Ptt::Down), false));
        key(&mut local, false);
        assert!(!take_menu_mask(&mut local, |_| false));
        assert!(!local.menu_mask);
    }
}
