// SPDX-License-Identifier: GPL-3.0-or-later
//
// macOS global push-to-talk shortcut via an active `kCGSessionEventTap` on a
// dedicated `CFRunLoop` thread, plus an independent 200 ms watchdog timer.
//
// Design invariants:
// - Uses `kCGSessionEventTap` (works for ordinary login apps; never root-only HID tap).
// - Tracks left/right modifiers individually by physical macOS keycode in `FlagsChanged`.
// - Supports keyboard chords, modifier-only chords (e.g. `rightopt`, `rightcmd`),
//   and mouse buttons (`mouse3`/`mouse4`/`mouse5` or modified `ctrl+mouse1`), while
//   rejecting bare `mouse1`/`mouse2`.
// - Ignores Walkie's own injected events via `inject::inject_marker()`.
// - Suppresses only the matched non-modifier trigger Down/Repeat and its paired Up.
// - Watchdog checks `CGEventTapIsEnabled`, `CGEventSourceKeyState`,
//   `CGEventSourceButtonState`, and `IsSecureEventInputEnabled()` as last answered
//   by the main thread (the tap thread never waits for it); on interruption emits
//   `Ptt::Cancel`, clears held state, re-enables the tap, and requires physical
//   release before rearming. A tap that stays dead asks the core loop for a new hook.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use objc2_core_foundation::{
    CFMachPort, CFRetained, CFRunLoop, CFRunLoopTimer, kCFRunLoopCommonModes,
};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventMask, CGEventSource, CGEventSourceStateID,
    CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
    CGMouseButton,
};

pub use crate::app::Ptt;
use crate::gesture::{GestureAction, GestureReducer};
use crate::platform::macos::inject;

// Physical macOS virtual keycodes (Carbon HIToolbox `Events.h`).
pub const KC_CMD_L: u16 = 55;
pub const KC_CMD_R: u16 = 54;
pub const KC_OPT_L: u16 = 58;
pub const KC_OPT_R: u16 = 61;
pub const KC_CTRL_L: u16 = 59;
pub const KC_CTRL_R: u16 = 62;
pub const KC_SHIFT_L: u16 = 56;
pub const KC_SHIFT_R: u16 = 60;
pub const KC_FN: u16 = 63;
/// Alternate macOS keycode emitted by some Apple keyboards for the Globe/Fn key.
pub const KC_GLOBE_ALT: u16 = 179;
pub const KC_ESCAPE: u16 = 53;

// Synthetic keycodes >= 0x100 for mouse buttons so one `Chord` handles keyboard + mouse.
pub const MOUSE_BASE: u16 = 0x100;
pub const MOUSE1: u16 = MOUSE_BASE; // Left (CGMouseButton::Left = 0)
pub const MOUSE2: u16 = MOUSE_BASE + 1; // Right (1)
pub const MOUSE3: u16 = MOUSE_BASE + 2; // Middle (2)
pub const MOUSE4: u16 = MOUSE_BASE + 3; // Side Back (3)
pub const MOUSE5: u16 = MOUSE_BASE + 4; // Side Forward (4)

pub fn is_mouse(code: u16) -> bool {
    (MOUSE1..=MOUSE5).contains(&code)
}

pub fn is_standalone_mouse(code: u16) -> bool {
    matches!(code, MOUSE3 | MOUSE4 | MOUSE5)
}

pub fn is_modifier(code: u16) -> bool {
    matches!(
        code,
        KC_CMD_L
            | KC_CMD_R
            | KC_OPT_L
            | KC_OPT_R
            | KC_CTRL_L
            | KC_CTRL_R
            | KC_SHIFT_L
            | KC_SHIFT_R
            | KC_FN
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub function: bool,
    pub ctrl: bool,
    pub opt: bool,
    pub shift: bool,
    pub cmd: bool,
    /// macOS virtual keycode (`0..128`) or `MOUSE1..=MOUSE5`.
    pub code: u16,
    pub modifier_only: bool,
}

/// Physical key-down query safe for every macOS key including `Fn` / Globe.
/// On macOS, `CGEventSource::key_state(..., KC_FN)` returns `false` even while
/// `Fn` is physically held; the live `MaskSecondaryFn` flag reflects it instead.
pub(crate) fn is_key_physically_down(kc: u16) -> bool {
    if kc == KC_FN {
        CGEventSource::flags_state(CGEventSourceStateID::HIDSystemState)
            .contains(CGEventFlags::MaskSecondaryFn)
            || CGEventSource::flags_state(CGEventSourceStateID::CombinedSessionState)
                .contains(CGEventFlags::MaskSecondaryFn)
            || CGEventSource::key_state(CGEventSourceStateID::HIDSystemState, KC_FN)
    } else {
        CGEventSource::key_state(CGEventSourceStateID::CombinedSessionState, kc)
    }
}

impl Chord {
    pub fn reserves_escape(self) -> bool { self.code == KC_ESCAPE }

    pub fn parse(text: &str) -> Result<Chord, String> {
        let mut chord =
            Chord { function: false, ctrl: false, opt: false, shift: false, cmd: false, code: 0, modifier_only: false };
        if text.trim().ends_with('+') {
            return Err(format!("{text:?} ends with '+' and names no trigger key"));
        }
        let parts: Vec<&str> = text.split('+').map(str::trim).filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            return Err(String::from("the shortcut is empty"));
        }
        let (mods, key) = parts.split_at(parts.len() - 1);
        let mut any_mod = false;
        for m in mods {
            match m.to_ascii_lowercase().as_str() {
                "fn" | "globe" => {
                    chord.function = true;
                    any_mod = true;
                }
                "ctrl" | "control" => {
                    chord.ctrl = true;
                    any_mod = true;
                }
                "opt" | "option" | "alt" | "menu" => {
                    chord.opt = true;
                    any_mod = true;
                }
                "shift" => {
                    chord.shift = true;
                    any_mod = true;
                }
                "cmd" | "command" | "win" | "super" | "meta" => {
                    chord.cmd = true;
                    any_mod = true;
                }
                other => return Err(format!("unknown modifier {other:?} in shortcut {text:?}")),
            }
        }

        match key[0].to_ascii_lowercase().as_str() {
            "ctrl" | "control" => {
                chord.code = KC_CTRL_R;
                chord.modifier_only = true;
            }
            "opt" | "option" | "alt" => {
                chord.code = KC_OPT_R;
                chord.modifier_only = true;
            }
            "shift" => {
                chord.code = KC_SHIFT_R;
                chord.modifier_only = true;
            }
            "cmd" | "command" | "win" => {
                chord.code = KC_CMD_R;
                chord.modifier_only = true;
            }
            other => {
                chord.code = parse_key(other)
                    .ok_or_else(|| format!("unknown key {other:?} in shortcut {text:?}"))?;
                if is_modifier(chord.code) {
                    chord.modifier_only = true;
                }
            }
        }

        // Any keyboard key and middle/side mouse buttons may be used standalone;
        // only bare left/right click (`Mouse1`, `Mouse2`) still require a modifier
        // so they can never block normal clicking across macOS.
        if !any_mod && is_mouse(chord.code) && !is_standalone_mouse(chord.code) {
            return Err(format!(
                "{text:?} needs a modifier — bare left/right click would block normal clicking"
            ));
        }
        if chord.modifier_only && any_mod {
            return Err(format!(
                "{text:?} names a modifier both as a requirement and as the trigger key"
            ));
        }
        Ok(chord)
    }

    pub fn describe(&self) -> String {
        let mut out = String::new();
        if self.function { out.push_str("Fn+"); }
        if self.ctrl {
            out.push_str("Ctrl+");
        }
        if self.opt {
            out.push_str("Opt+");
        }
        if self.shift {
            out.push_str("Shift+");
        }
        if self.cmd {
            out.push_str("Cmd+");
        }
        out.push_str(&key_name(self.code));
        out
    }

    pub fn config_string(&self) -> String {
        self.describe().to_lowercase()
    }

    fn matches(&self, keys: &[bool; 256], mouse: &[bool; 8]) -> bool {
        if self.function && !keys[KC_FN as usize] { return false; }
        if self.ctrl && !(keys[KC_CTRL_L as usize] || keys[KC_CTRL_R as usize]) {
            return false;
        }
        if self.opt && !(keys[KC_OPT_L as usize] || keys[KC_OPT_R as usize]) {
            return false;
        }
        if self.shift && !(keys[KC_SHIFT_L as usize] || keys[KC_SHIFT_R as usize]) {
            return false;
        }
        if self.cmd && !(keys[KC_CMD_L as usize] || keys[KC_CMD_R as usize]) {
            return false;
        }
        if is_mouse(self.code) {
            mouse[(self.code - MOUSE_BASE) as usize]
        } else {
            keys[(self.code & 0xff) as usize]
        }
    }

    pub(crate) fn blocks(self, other: Self) -> bool {
        self.modifier_only && other.is_member(self.code)
    }

    fn is_member(&self, code: u16) -> bool {
        if code == self.code || (self.function && code == KC_FN) {
            return true;
        }
        (self.ctrl && matches!(code, KC_CTRL_L | KC_CTRL_R))
            || (self.opt && matches!(code, KC_OPT_L | KC_OPT_R))
            || (self.shift && matches!(code, KC_SHIFT_L | KC_SHIFT_R))
            || (self.cmd && matches!(code, KC_CMD_L | KC_CMD_R))
    }

    fn matches_profile(&self, keys: &[bool; 256], mouse: &[bool; 8]) -> bool {
        self.matches(keys, mouse) && [KC_FN, KC_CTRL_L, KC_CTRL_R, KC_OPT_L, KC_OPT_R,
            KC_CMD_L, KC_CMD_R, KC_SHIFT_L, KC_SHIFT_R].into_iter()
            .all(|key| !keys[key as usize] || self.is_member(key))
    }

    fn modifiers_held(&self) -> bool {
        let held = is_key_physically_down;
        (!self.function || held(KC_FN))
            && (!self.ctrl || held(KC_CTRL_L) || held(KC_CTRL_R))
            && (!self.opt || held(KC_OPT_L) || held(KC_OPT_R))
            && (!self.shift || held(KC_SHIFT_L) || held(KC_SHIFT_R))
            && (!self.cmd || held(KC_CMD_L) || held(KC_CMD_R))
    }

    fn is_physically_held(&self) -> bool {
        self.modifiers_held() && self.trigger_down(trigger_state)
    }

    fn trigger_down(&self, read: impl Fn(CGEventSourceStateID, u16) -> bool) -> bool {
        if self.modifier_only {
            return is_key_physically_down(self.code);
        }
        read(CGEventSourceStateID::HIDSystemState, self.code)
            || read(CGEventSourceStateID::CombinedSessionState, self.code)
    }

    fn any_member_physically_down(&self) -> bool {
        self.any_member_except(None)
    }

    fn any_member_except(&self, released: Option<u16>) -> bool {
        let key_down = |code| Some(code) != released && is_key_physically_down(code);
        if self.function && key_down(KC_FN) { return true; }
        if self.ctrl && (key_down(KC_CTRL_L) || key_down(KC_CTRL_R)) {
            return true;
        }
        if self.opt && (key_down(KC_OPT_L) || key_down(KC_OPT_R)) {
            return true;
        }
        if self.shift && (key_down(KC_SHIFT_L) || key_down(KC_SHIFT_R)) {
            return true;
        }
        if self.cmd && (key_down(KC_CMD_L) || key_down(KC_CMD_R)) {
            return true;
        }
        Some(self.code) != released && self.trigger_down(trigger_state)
    }

    fn to_bits(self) -> u64 {
        (self.code as u64)
            | ((self.ctrl as u64) << 16)
            | ((self.opt as u64) << 17)
            | ((self.shift as u64) << 18)
            | ((self.cmd as u64) << 19)
            | ((self.modifier_only as u64) << 20)
            | ((self.function as u64) << 21)
    }

    fn from_bits(bits: u64) -> Chord {
        Chord {
            code: (bits & 0xFFFF) as u16,
            ctrl: (bits & (1 << 16)) != 0,
            opt: (bits & (1 << 17)) != 0,
            shift: (bits & (1 << 18)) != 0,
            cmd: (bits & (1 << 19)) != 0,
            modifier_only: (bits & (1 << 20)) != 0,
            function: (bits & (1 << 21)) != 0,
        }
    }
}

fn trigger_state(source: CGEventSourceStateID, code: u16) -> bool {
    if is_mouse(code) {
        CGEventSource::button_state(source, CGMouseButton((code - MOUSE_BASE).into()))
    } else {
        CGEventSource::key_state(source, code)
    }
}

fn parse_key(name: &str) -> Option<u16> {
    let lower = name.to_ascii_lowercase();
    let code = match lower.as_str() {
        "a" => 0,
        "s" => 1,
        "d" => 2,
        "f" => 3,
        "h" => 4,
        "g" => 5,
        "z" => 6,
        "x" => 7,
        "c" => 8,
        "v" => 9,
        "b" => 11,
        "q" => 12,
        "w" => 13,
        "e" => 14,
        "r" => 15,
        "y" => 16,
        "t" => 17,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" | "equals" => 24,
        "9" => 25,
        "7" => 26,
        "-" | "minus" => 27,
        "8" => 28,
        "0" => 29,
        "]" | "rbracket" => 30,
        "o" => 31,
        "u" => 32,
        "[" | "lbracket" => 33,
        "i" => 34,
        "p" => 35,
        "enter" | "return" => 36,
        "l" => 37,
        "j" => 38,
        "'" | "quote" => 39,
        "k" => 40,
        ";" | "semicolon" => 41,
        "\\" | "backslash" => 42,
        "," | "comma" => 43,
        "/" | "slash" => 44,
        "n" => 45,
        "m" => 46,
        "." | "period" => 47,
        "tab" => 48,
        "space" => 49,
        "`" | "backtick" | "grave" => 50,
        "backspace" | "delete" => 51,
        "esc" | "escape" => KC_ESCAPE,
        "rightcmd" | "rightwin" => KC_CMD_R,
        "leftcmd" | "leftwin" => KC_CMD_L,
        "leftshift" => KC_SHIFT_L,
        "capslock" => 57,
        "leftopt" | "leftalt" => KC_OPT_L,
        "leftctrl" => KC_CTRL_L,
        "rightshift" => KC_SHIFT_R,
        "rightopt" | "rightalt" => KC_OPT_R,
        "rightctrl" => KC_CTRL_R,
        "fn" | "globe" => KC_FN,
        "f17" => 64,
        "f18" => 79,
        "f19" => 80,
        "f20" => 90,
        "f5" => 96,
        "f6" => 97,
        "f7" => 98,
        "f3" => 99,
        "f8" => 100,
        "f9" => 101,
        "f11" => 103,
        "f13" => 105,
        "f16" => 106,
        "f14" => 107,
        "f10" => 109,
        "f12" => 111,
        "f15" => 113,
        "home" => 115,
        "pageup" | "pgup" => 116,
        "del" | "forwarddelete" => 117,
        "f4" => 118,
        "end" => 119,
        "f2" => 120,
        "pagedown" | "pgdn" => 121,
        "f1" => 122,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        "insert" | "help" => 114,
        "mouse1" | "mouseleft" | "m1" => MOUSE1,
        "mouse2" | "mouseright" | "m2" => MOUSE2,
        "mouse3" | "mousemiddle" | "m3" => MOUSE3,
        "mouse4" | "xbutton1" | "m4" => MOUSE4,
        "mouse5" | "xbutton2" | "m5" => MOUSE5,
        _ => {
            if let Some(num) = lower.strip_prefix("key")
                && let Ok(kc) = num.parse::<u16>()
                && kc < 256
            {
                return Some(kc);
            }
            return None;
        }
    };
    Some(code)
}

fn key_name(code: u16) -> String {
    match code {
        0 => "A",
        1 => "S",
        2 => "D",
        3 => "F",
        4 => "H",
        5 => "G",
        6 => "Z",
        7 => "X",
        8 => "C",
        9 => "V",
        11 => "B",
        12 => "Q",
        13 => "W",
        14 => "E",
        15 => "R",
        16 => "Y",
        17 => "T",
        18 => "1",
        19 => "2",
        20 => "3",
        21 => "4",
        22 => "6",
        23 => "5",
        24 => "Equals",
        25 => "9",
        26 => "7",
        27 => "Minus",
        28 => "8",
        29 => "0",
        30 => "RBracket",
        31 => "O",
        32 => "U",
        33 => "LBracket",
        34 => "I",
        35 => "P",
        36 => "Enter",
        37 => "L",
        38 => "J",
        39 => "Quote",
        40 => "K",
        41 => "Semicolon",
        42 => "Backslash",
        43 => "Comma",
        44 => "Slash",
        45 => "N",
        46 => "M",
        47 => "Period",
        48 => "Tab",
        49 => "Space",
        50 => "Backtick",
        51 => "Backspace",
        KC_ESCAPE => "Esc",
        KC_CMD_R => "RightCmd",
        KC_CMD_L => "LeftCmd",
        KC_SHIFT_L => "LeftShift",
        57 => "CapsLock",
        KC_OPT_L => "LeftOpt",
        KC_CTRL_L => "LeftCtrl",
        KC_SHIFT_R => "RightShift",
        KC_OPT_R => "RightOpt",
        KC_CTRL_R => "RightCtrl",
        KC_FN => "Fn",
        64 => "F17",
        79 => "F18",
        80 => "F19",
        90 => "F20",
        96 => "F5",
        97 => "F6",
        98 => "F7",
        99 => "F3",
        100 => "F8",
        101 => "F9",
        103 => "F11",
        105 => "F13",
        106 => "F16",
        107 => "F14",
        109 => "F10",
        111 => "F12",
        113 => "F15",
        115 => "Home",
        116 => "PageUp",
        117 => "ForwardDelete",
        118 => "F4",
        119 => "End",
        120 => "F2",
        121 => "PageDown",
        122 => "F1",
        123 => "Left",
        124 => "Right",
        125 => "Down",
        126 => "Up",
        MOUSE1 => "Mouse1",
        MOUSE2 => "Mouse2",
        MOUSE3 => "Mouse3",
        MOUSE4 => "Mouse4",
        MOUSE5 => "Mouse5",
        other => return format!("Key{other}"),
    }
    .to_owned()
}

// ---------------------------------------------------------------------------
// Shortcut capture callback (used by Onboarding & Settings)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureOutcome {
    Chord(Chord),
    Cancelled,
    NeedsModifier,
}

struct CaptureSlot {
    function: bool,
    on_done: Box<dyn FnOnce(CaptureOutcome) + Send>,
    ctrl: bool,
    opt: bool,
    shift: bool,
    cmd: bool,
    lone_mod: u16,
    busy: bool,
    swallowed_keys: [bool; 256],
    swallowed_mouse: [bool; 8],
}

// ---------------------------------------------------------------------------
// Active CGEventTap + independent 200 ms watchdog
// ---------------------------------------------------------------------------

struct SharedState {
    tx: Sender<Ptt>,
    chord: AtomicU64,
    paused: AtomicBool,
    hands_free_enabled: AtomicBool,
    tap_healthy: AtomicBool,
    /// Set once the tap stayed dead too long; the core loop then replaces the hook.
    needs_respawn: AtomicBool,
    marker: i64,
    inner: Mutex<TapInner>,
    capture: Mutex<Option<CaptureSlot>>,
}

struct TapInner {
    keys: [bool; 256],
    mouse: [bool; 8],
    active_chord: Option<Chord>,
    gesture: GestureReducer,
    swallowed: [bool; 264],
    watchdog_ticks: u32,
    unhealthy_since: Option<Instant>,
}

impl TapInner {
    fn new(hands_free: bool) -> TapInner {
        TapInner {
            keys: [false; 256],
            mouse: [false; 8],
            active_chord: None,
            gesture: GestureReducer::new(hands_free),
            swallowed: [false; 264],
            watchdog_ticks: 0,
            unhealthy_since: None,
        }
    }

    fn consume_swallowed(&mut self, code: u16, pressed: bool) -> bool {
        let Some(slot) = self.swallowed.get_mut(code as usize) else { return false };
        let consumed = *slot;
        *slot &= pressed;
        consumed
    }

    fn reconcile_modifiers(&mut self, current: u16, held: impl Fn(u16) -> bool) {
        for key in [KC_FN, KC_CTRL_L, KC_CTRL_R, KC_OPT_L, KC_OPT_R, KC_CMD_L, KC_CMD_R, KC_SHIFT_L, KC_SHIFT_R] {
            if key != current && self.keys[key as usize] && !held(key) {
                self.keys[key as usize] = false;
            }
        }
    }
}

fn action_to_ptt(action: GestureAction, at: Instant) -> Ptt {
    match action {
        GestureAction::Start => { crate::translation::invalidate(); Ptt::Down }
        GestureAction::PendingGap => Ptt::PendingGap(at),
        GestureAction::LockHandsFree => Ptt::HandsFree,
        GestureAction::Finish => Ptt::Up(at),
        GestureAction::Cancel => { crate::translation::invalidate(); Ptt::Cancel }
    }
}

pub fn set_hands_free(enabled: bool) {
    if let Ok(guard) = active_slot().lock()
        && let Some(state) = guard.as_ref()
    {
        state.hands_free_enabled.store(enabled, Ordering::Release);
        if let Ok(mut inner) = state.inner.lock() {
            inner.gesture.set_hands_free_enabled(enabled);
        }
    }
}

/// Reset Hands-Free / Holding latch when capture ended externally (max-hold cap
/// or microphone disconnect).
pub fn notify_session_ended() {
    if let Ok(guard) = active_slot().lock()
        && let Some(state) = guard.as_ref()
        && let Ok(mut inner) = state.inner.lock()
    {
        let chord = inner
            .active_chord
            .unwrap_or_else(|| Chord::from_bits(state.chord.load(Ordering::Acquire)));
        let still_down = chord.any_member_physically_down();
        inner.gesture.on_session_ended_externally(still_down);
        inner.active_chord = still_down.then_some(chord);
    }
}

struct TapContext {
    shared: Arc<SharedState>,
    tap_port: Mutex<Option<SendMachPort>>,
}

struct SendMachPort(CFRetained<CFMachPort>);
unsafe impl Send for SendMachPort {}
unsafe impl Sync for SendMachPort {}

struct SendRunLoop(CFRetained<CFRunLoop>);
unsafe impl Send for SendRunLoop {}
unsafe impl Sync for SendRunLoop {}

static ACTIVE_STATE: OnceLock<Mutex<Option<Arc<SharedState>>>> = OnceLock::new();

fn active_slot() -> &'static Mutex<Option<Arc<SharedState>>> {
    ACTIVE_STATE.get_or_init(|| Mutex::new(None))
}

pub fn set_chord(chord: Chord) {
    if let Ok(guard) = active_slot().lock()
        && let Some(state) = guard.as_ref()
    {
        state.chord.store(chord.to_bits(), Ordering::Release);
    }
}

static EDITOR_OPEN: AtomicBool = AtomicBool::new(false);

pub fn set_editor_open(open: bool) {
    EDITOR_OPEN.store(open, Ordering::Release);
    set_paused(open);
}

pub fn set_paused(paused: bool) {
    let state = active_slot().lock().ok().and_then(|g| g.clone());
    let Some(state) = state else {
        return;
    };
    if paused {
        state.paused.store(true, Ordering::Release);
        let cancel = if let Ok(mut inner) = state.inner.lock() {
            inner.keys = [false; 256];
            inner.mouse = [false; 8];
            inner.gesture.on_interrupt()
        } else {
            None
        };
        if let Some(act) = cancel {
            let _ = state.tx.send(action_to_ptt(act, Instant::now()));
        }
    } else if !EDITOR_OPEN.load(Ordering::Acquire) && state.capture.lock().is_ok_and(|slot| slot.is_none()) {
        if let Ok(mut inner) = state.inner.lock() {
            inner.keys = [false; 256];
            inner.mouse = [false; 8];
            let chord = inner.active_chord.unwrap_or_else(|| Chord::from_bits(state.chord.load(Ordering::Acquire)));
            let held = chord.any_member_physically_down();
            if !held {
                inner.active_chord = None;
                inner.swallowed.fill(false);
            }
            inner.gesture.reset(held);
        }
        state.paused.store(false, Ordering::Release);
    }
}

pub fn is_tap_healthy() -> bool {
    active_slot()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| s.tap_healthy.load(Ordering::Acquire)))
        .unwrap_or(false)
}

pub fn begin_capture(on_done: impl FnOnce(CaptureOutcome) + Send + 'static) -> bool {
    let state = active_slot().lock().ok().and_then(|g| g.clone());
    let Some(state) = state else {
        return false;
    };
    if !state.tap_healthy.load(Ordering::Acquire) {
        return false;
    }
    set_paused(true);
    let key_down =
        |kc: u16| CGEventSource::key_state(CGEventSourceStateID::CombinedSessionState, kc);
    let slot = CaptureSlot {
        function: is_key_physically_down(KC_FN),
        on_done: Box::new(on_done),
        ctrl: key_down(KC_CTRL_L) || key_down(KC_CTRL_R),
        opt: key_down(KC_OPT_L) || key_down(KC_OPT_R),
        shift: key_down(KC_SHIFT_L) || key_down(KC_SHIFT_R),
        cmd: key_down(KC_CMD_L) || key_down(KC_CMD_R),
        lone_mod: 0,
        busy: false,
        swallowed_keys: [false; 256],
        swallowed_mouse: [false; 8],
    };
    if let Ok(mut cap) = state.capture.lock() {
        if cap.is_some() { return false; }
        *cap = Some(slot);
        true
    } else {
        set_paused(false);
        false
    }
}

pub fn cancel_capture() {
    let state = active_slot().lock().ok().and_then(|g| g.clone());
    if let Some(state) = state {
        if let Ok(mut cap) = state.capture.lock() {
            *cap = None;
        }
        set_paused(false);
    }
}

static ON_TAP_LOST: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Register the wake-up for the core loop, called from the tap thread (so it must
/// not block) once per hook, when `Hook::needs_respawn` turns true.
pub fn on_tap_lost(notify: impl Fn() + Send + Sync + 'static) {
    let _ = ON_TAP_LOST.set(Box::new(notify));
}

/// How long a tap may stay unhealthy before its hook is replaced.
const RESPAWN_AFTER: Duration = Duration::from_secs(1);

#[derive(Debug, PartialEq, Eq)]
struct TapRecovery {
    reenable: bool,
    respawn: bool,
}

/// What the watchdog does about a tap that has been unhealthy for `unhealthy_for`.
/// Without Accessibility enabling is refused, and a tap created before the grant
/// was withdrawn is not trusted to work again, so only a new hook helps there.
fn tap_recovery(tap_enabled: bool, ax_trusted: bool, unhealthy_for: Duration) -> TapRecovery {
    TapRecovery {
        reenable: ax_trusted && !tap_enabled,
        respawn: !(ax_trusted && tap_enabled) && unhealthy_for >= RESPAWN_AFTER,
    }
}

pub struct Hook {
    run_loop: Option<SendRunLoop>,
    handle: Option<JoinHandle<()>>,
    shared: Arc<SharedState>,
}

impl Hook {
    pub fn needs_respawn(&self) -> bool {
        self.shared.needs_respawn.load(Ordering::Acquire)
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        if let Ok(mut g) = active_slot().lock()
            && g.as_ref().is_some_and(|s| Arc::ptr_eq(s, &self.shared))
        {
            *g = None;
        }
        if let Some(rl) = self.run_loop.take() {
            rl.0.stop();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn spawn(chord: Chord, hands_free: bool, tx: Sender<Ptt>) -> Result<Hook, String> {
    let shared = Arc::new(SharedState {
        tx,
        chord: AtomicU64::new(chord.to_bits()),
        paused: AtomicBool::new(EDITOR_OPEN.load(Ordering::Acquire)),
        hands_free_enabled: AtomicBool::new(hands_free),
        tap_healthy: AtomicBool::new(false),
        needs_respawn: AtomicBool::new(false),
        marker: inject::inject_marker(),
        inner: Mutex::new(TapInner::new(hands_free)),
        capture: Mutex::new(None),
    });
    let (ready_tx, ready_rx) = mpsc::channel::<Result<SendRunLoop, String>>();
    let thread_shared = shared.clone();
    let handle = thread::Builder::new()
        .name(String::from("walkie-macos-tap"))
        .spawn(move || run_tap_thread(thread_shared, ready_tx))
        .map_err(|e| format!("could not start macOS shortcut thread: {e}"))?;

    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(rl)) => {
            if let Ok(mut g) = active_slot().lock() {
                *g = Some(shared.clone());
            }
            Ok(Hook { run_loop: Some(rl), handle: Some(handle), shared })
        }
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => Err(String::from("macOS shortcut event tap did not start within 5 s")),
    }
}

fn event_mask() -> CGEventMask {
    let bit = |t: CGEventType| -> CGEventMask { 1u64 << (t.0 as u64) };
    bit(CGEventType::KeyDown)
        | bit(CGEventType::KeyUp)
        | bit(CGEventType::FlagsChanged)
        | bit(CGEventType::LeftMouseDown)
        | bit(CGEventType::LeftMouseUp)
        | bit(CGEventType::RightMouseDown)
        | bit(CGEventType::RightMouseUp)
        | bit(CGEventType::OtherMouseDown)
        | bit(CGEventType::OtherMouseUp)
}

fn run_tap_thread(shared: Arc<SharedState>, ready: Sender<Result<SendRunLoop, String>>) {
    let ctx = Box::new(TapContext {
        shared: shared.clone(),
        tap_port: Mutex::new(None),
    });
    let ctx_ptr = Box::into_raw(ctx);

    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            event_mask(),
            Some(tap_callback),
            ctx_ptr as *mut c_void,
        )
    };
    let Some(port) = port else {
        unsafe { drop(Box::from_raw(ctx_ptr)) };
        let _ = ready.send(Err(String::from(
            "could not install macOS global shortcut tap (grant Accessibility in System Settings)",
        )));
        return;
    };

    let Some(source) = CFMachPort::new_run_loop_source(None, Some(&port), 0) else {
        unsafe { drop(Box::from_raw(ctx_ptr)) };
        let _ = ready.send(Err(String::from("could not create CFRunLoopSource for event tap")));
        return;
    };
    let Some(run_loop) = CFRunLoop::current() else {
        unsafe { drop(Box::from_raw(ctx_ptr)) };
        let _ = ready.send(Err(String::from("could not acquire CFRunLoop")));
        return;
    };

    if let Ok(mut guard) = unsafe { (*ctx_ptr).tap_port.lock() } {
        *guard = Some(SendMachPort(port.clone()));
    }
    unsafe {
        run_loop.add_source(Some(&source), kCFRunLoopCommonModes);
        CGEvent::tap_enable(&port, true);
    }

    // Independent 50 ms timer for crisp 350 ms double-tap gap expiry + 200 ms
    // watchdog checks (tap health, missed releases while Holding, Secure Input).
    let mut timer_ctx = objc2_core_foundation::CFRunLoopTimerContext {
        version: 0,
        info: ctx_ptr as *mut c_void,
        retain: None,
        release: None,
        copyDescription: None,
    };
    let timer = unsafe {
        CFRunLoopTimer::new(
            None,
            objc2_core_foundation::CFAbsoluteTimeGetCurrent() + 0.05,
            0.05,
            0,
            0,
            Some(watchdog_callback),
            &mut timer_ctx,
        )
    };
    if let Some(ref t) = timer {
        unsafe { run_loop.add_timer(Some(t), kCFRunLoopCommonModes) };
    }

    shared.tap_healthy.store(true, Ordering::Release);
    let _ = ready.send(Ok(SendRunLoop(run_loop.clone())));

    CFRunLoop::run();

    // No key-up can arrive any more, so a hold in progress must not outlive the tap.
    cancel_active_hold(&shared);

    // Clean teardown: invalidate timer & tap before dropping `ctx_ptr`.
    shared.tap_healthy.store(false, Ordering::Release);
    if let Some(t) = timer {
        t.invalidate();
    }
    CGEvent::tap_enable(&port, false);
    CFMachPort::invalidate(&port);
    if let Ok(mut guard) = unsafe { (*ctx_ptr).tap_port.lock() } {
        *guard = None;
    }
    unsafe { drop(Box::from_raw(ctx_ptr)) };
}

unsafe extern "C-unwind" fn watchdog_callback(_timer: *mut CFRunLoopTimer, info: *mut c_void) {
    if info.is_null() {
        return;
    }
    let ctx = unsafe { &*(info as *const TapContext) };
    let shared = &ctx.shared;
    let now = Instant::now();

    let (is_active, is_holding, active_chord, run_full_watchdog) = {
        let Ok(mut inner) = shared.inner.lock() else { return };
        inner.watchdog_ticks = inner.watchdog_ticks.wrapping_add(1);
        if inner.gesture.is_swallowing_escape() {
            inner.gesture.reconcile_escape(is_key_physically_down(KC_ESCAPE));
        }
        let chord = inner
            .active_chord
            .unwrap_or_else(|| Chord::from_bits(shared.chord.load(Ordering::Acquire)));
        if inner.gesture.is_awaiting_release() && !chord.any_member_physically_down() {
            inner.gesture.on_all_released();
            inner.active_chord = None;
        }
        if !inner.gesture.is_active() && inner.watchdog_ticks % 4 == 0 {
            for (code, suppressed) in inner.swallowed.iter_mut().enumerate() {
                if *suppressed && !trigger_state(CGEventSourceStateID::HIDSystemState, code as u16)
                    && !trigger_state(CGEventSourceStateID::CombinedSessionState, code as u16) {
                    *suppressed = false;
                }
            }
        }
        (
            inner.gesture.is_active(),
            inner.gesture.is_holding(),
            chord,
            inner.watchdog_ticks % 4 == 0,
        )
    };

    // Always verify tap health, Accessibility trust, and Secure Event Input BEFORE
    // allowing a pending short-tap expiry to become `Finish` (`Ptt::Up`).
    if is_active || run_full_watchdog {
        let tap_enabled = ctx
            .tap_port
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|p| CGEvent::tap_is_enabled(&p.0)))
            .unwrap_or(false);
        let ax_ok = super::permissions::accessibility_trusted(false);
        let healthy = tap_enabled && ax_ok;
        shared.tap_healthy.store(healthy, Ordering::Release);

        let unhealthy_for = {
            let Ok(mut inner) = shared.inner.lock() else { return };
            if healthy { inner.unhealthy_since = None; }
            else { inner.unhealthy_since.get_or_insert(now); }
            inner.unhealthy_since.map_or(Duration::ZERO, |since| now.duration_since(since))
        };
        let recovery = tap_recovery(tap_enabled, ax_ok, unhealthy_for);
        if recovery.reenable
            && let Ok(guard) = ctx.tap_port.lock()
            && let Some(port) = guard.as_ref()
        {
            CGEvent::tap_enable(&port.0, true);
        }
        if recovery.respawn
            && !shared.needs_respawn.swap(true, Ordering::AcqRel)
            && let Some(notify) = ON_TAP_LOST.get()
        {
            notify();
        }

        // Keys released while the tap was off were missed: `cancel_active_hold`
        // also clears the tracked key state.
        if !healthy {
            cancel_active_hold(shared);
            return;
        }
    }

    // Never wait for the main thread here: the tap callback shares this thread, so
    // system-wide input would stall with it.
    if inject::poll_secure_input(is_active) {
        cancel_active_hold(shared);
        return;
    }

    // Expire `PendingSecondTap` promptly at 350 ms only after security checks pass.
    let tick_action = {
        let Ok(mut inner) = shared.inner.lock() else { return };
        let act = inner.gesture.on_tick(now);
        if matches!(act, Some(GestureAction::Finish)) {
            inner.active_chord = None;
        }
        act
    };
    if let Some(act) = tick_action {
        let _ = shared.tx.send(action_to_ptt(act, now));
        return;
    }

    // Every 200 ms while in `Holding`: detect missed key-up/mouse-up (never cancel HandsFree).
    if run_full_watchdog && is_holding && !active_chord.is_physically_held() {
        let act = if let Ok(mut inner) = shared.inner.lock() {
            inner.keys = [false; 256];
            inner.mouse = [false; 8];
            let a = inner.gesture.on_chord_up(now);
            if !inner.gesture.is_active() && !inner.gesture.is_awaiting_release() {
                inner.active_chord = None;
            }
            a
        } else {
            None
        };
        if let Some(a) = act {
            let _ = shared.tx.send(action_to_ptt(a, now));
        }
    }
}

fn cancel_active_hold(shared: &SharedState) {
    let now = Instant::now();
    let act = if let Ok(mut inner) = shared.inner.lock() {
        inner.keys = [false; 256];
        inner.mouse = [false; 8];
        inner.gesture.on_interrupt()
    } else {
        None
    };
    if let Some(a) = act {
        let _ = shared.tx.send(action_to_ptt(a, now));
    }
}

unsafe extern "C-unwind" fn tap_callback(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    user_info: *mut c_void,
) -> *mut CGEvent {
    if user_info.is_null() {
        return event.as_ptr();
    }
    let ctx = unsafe { &*(user_info as *const TapContext) };
    let shared = &ctx.shared;

    // Handle macOS tap disablement (timeout or permission/user disable).
    if kind == CGEventType::TapDisabledByTimeout {
        cancel_active_hold(shared);
        if let Ok(guard) = ctx.tap_port.lock()
            && let Some(port) = guard.as_ref()
        {
            CGEvent::tap_enable(&port.0, true);
            shared.tap_healthy.store(CGEvent::tap_is_enabled(&port.0), Ordering::Release);
        }
        return event.as_ptr();
    }
    // The watchdog turns the tap back on, or has the hook replaced.
    if kind == CGEventType::TapDisabledByUserInput {
        shared.tap_healthy.store(false, Ordering::Release);
        cancel_active_hold(shared);
        return event.as_ptr();
    }

    let ev_ref = unsafe { event.as_ref() };

    // Ignore our own synthetic Unicode / paste events.
    if CGEvent::integer_value_field(Some(ev_ref), CGEventField::EventSourceUserData) == shared.marker
    {
        return event.as_ptr();
    }

    let Some((code, pressed, is_repeat)) = decode_event(kind, ev_ref) else {
        return event.as_ptr();
    };

    // Route to interactive shortcut capture if active.
    if let Some(swallow) = handle_capture(shared, code, pressed) {
        return if swallow { std::ptr::null_mut() } else { event.as_ptr() };
    }

    if shared.paused.load(Ordering::Acquire) {
        return event.as_ptr();
    }

    let now = Instant::now();
    let configured = Chord::from_bits(shared.chord.load(Ordering::Acquire));

    let (ptt, swallow) = {
        let Ok(mut inner) = shared.inner.lock() else {
            return event.as_ptr();
        };

        if pressed && !inner.gesture.is_active() && !is_mouse(code)
            && crate::offline::picker::key(code)
        {
            inner.swallowed[code as usize] = true;
            return std::ptr::null_mut();
        }
        // Route Esc to cancel ONLY when capture is active (or finishing a swallowed
        // cancel Esc) AND the configured shortcut itself is not an Esc chord like Ctrl+Esc.
        if code == KC_ESCAPE
            && (inner.gesture.is_swallowing_escape()
                || (inner.gesture.is_active() && configured.code != KC_ESCAPE))
        {
            let (act, suppress) = inner.gesture.on_escape(pressed);
            if act.is_some() && !inner.gesture.is_awaiting_release() {
                inner.active_chord = None;
            }
            (act.map(|a| action_to_ptt(a, now)), suppress)
        } else if code == KC_ESCAPE && pressed && !configured.reserves_escape()
            && !inner.gesture.is_active() && crate::translation::cancel_pending() {
            inner.gesture.consume_escape();
            (Some(Ptt::Cancel), true)
        } else {
            if is_mouse(code) {
                inner.mouse[(code - MOUSE_BASE) as usize] = pressed;
            } else {
                inner.keys[(code & 0xff) as usize] = pressed;
            }

            let swallowed = inner.consume_swallowed(code, pressed);
            let selector = if pressed && !is_repeat {
                let flags = CGEvent::flags(Some(ev_ref));
                inner.reconcile_modifiers(code, |key| {
                    (key == KC_FN && flags.contains(CGEventFlags::MaskSecondaryFn)) || is_key_physically_down(key)
                });
                let exact = |chord: &Chord| {
                    chord.code == code && chord.matches_profile(&inner.keys, &inner.mouse)
                        && (!chord.function || CGEvent::flags(Some(ev_ref)).contains(CGEventFlags::MaskSecondaryFn)
                            || is_key_physically_down(KC_FN))
                        && Chord { function: false, ..*chord }.modifiers_held()
                };
                crate::offline::shortcut().filter(exact).map(|chord| (chord, None))
                    .or_else(|| crate::translation::matching(exact).map(|(chord, request)| (chord, Some(request))))
            } else { None };
            if let Some((chord, event)) = selector {
                let switch = inner.gesture.select_mode(configured.blocks(chord));
                if switch { inner.active_chord = Some(chord); }
                if !is_modifier(code) { inner.swallowed[code as usize] = true; }
                (switch.then(|| event.map_or_else(crate::offline::shortcut_pressed, Ptt::Switch)), !is_modifier(code))
            } else if inner.gesture.is_awaiting_release() {
                let wait_chord = inner.active_chord.unwrap_or(configured);
                if !pressed && !wait_chord.any_member_except(Some(code)) {
                    inner.gesture.on_all_released();
                    inner.active_chord = None;
                }
                (None, swallowed)
            } else {
                let mut ptt: Option<Ptt> = None;
                let mut swallow = swallowed && (!pressed || is_repeat);

                if pressed {
                    if code == configured.code && configured.matches(&inner.keys, &inner.mouse) {
                        if !is_repeat {
                            // Reconcile physical state so stale latched keys cannot misfire.
                            // For a single-modifier trigger (e.g. Fn, RightOpt, RightCmd), the
                            // fresh FlagsChanged event that just fired at HeadInsertEventTap
                            // is itself authoritative before CombinedSessionState updates.
                            let physically_held =
                                (configured.modifier_only && code == configured.code)
                                    || configured.is_physically_held();
                            if physically_held {
                                let prefix = crate::translation::matching(|chord| configured.blocks(*chord)).is_some();
                                if let Some(act) = inner.gesture.primary_down(now, prefix) {
                                    if matches!(act, GestureAction::Start | GestureAction::LockHandsFree) {
                                        inner.active_chord = Some(configured);
                                    } else if act == GestureAction::Finish && !inner.gesture.is_awaiting_release() {
                                        inner.active_chord = None;
                                    }
                                    ptt = Some(if prefix && act == GestureAction::Start { Ptt::Prefix } else { action_to_ptt(act, now) });
                                }
                                if !is_modifier(code) && code == configured.code {
                                    inner.swallowed[code as usize] = true;
                                    swallow = true;
                                }
                            } else {
                                inner.keys = [false; 256];
                                inner.mouse = [false; 8];
                            }
                        }
                    }
                } else {
                    let active = inner.active_chord.unwrap_or(configured);
                    if active.is_member(code)
                        && let Some(act) = inner.gesture.on_chord_up(now)
                    {
                        if matches!(act, GestureAction::Finish) {
                            if inner.gesture.is_awaiting_release() && !active.any_member_except(Some(code)) {
                                inner.gesture.on_all_released();
                            }
                            if !inner.gesture.is_awaiting_release() { inner.active_chord = None; }
                        }
                        ptt = Some(action_to_ptt(act, now));
                    }
                }
                (ptt, swallow)
            }
        }
    };

    if pressed && !swallow && !is_modifier(code) {
        if is_mouse(code) {
            let pt = CGEvent::location(Some(ev_ref));
            crate::offline::picker::mouse_down(pt.x as i32, pt.y as i32);
        } else {
            crate::offline::replacement::interrupted();
        }
    }
    if let Some(ev) = ptt {
        let _ = shared.tx.send(ev);
    }
    if swallow { std::ptr::null_mut() } else { event.as_ptr() }
}

fn decode_event(kind: CGEventType, ev: &CGEvent) -> Option<(u16, bool, bool)> {
    match kind {
        CGEventType::KeyDown => {
            let raw_kc =
                CGEvent::integer_value_field(Some(ev), CGEventField::KeyboardEventKeycode) as u16;
            let kc = if raw_kc == KC_GLOBE_ALT { KC_FN } else { raw_kc };
            let repeat =
                CGEvent::integer_value_field(Some(ev), CGEventField::KeyboardEventAutorepeat) != 0;
            Some((kc, true, repeat))
        }
        CGEventType::KeyUp => {
            let raw_kc =
                CGEvent::integer_value_field(Some(ev), CGEventField::KeyboardEventKeycode) as u16;
            let kc = if raw_kc == KC_GLOBE_ALT { KC_FN } else { raw_kc };
            Some((kc, false, false))
        }
        CGEventType::FlagsChanged => {
            let raw_kc =
                CGEvent::integer_value_field(Some(ev), CGEventField::KeyboardEventKeycode) as u16;
            let kc = if raw_kc == KC_GLOBE_ALT { KC_FN } else { raw_kc };
            if !is_modifier(kc) {
                return None;
            }
            // Keycode 63 / 179 (Fn/Globe): interpret solely via MaskSecondaryFn on
            // FlagsChanged (arrow/F-keys never emit FlagsChanged with keycode 63).
            let pressed = if kc == KC_FN {
                CGEvent::flags(Some(ev)).contains(CGEventFlags::MaskSecondaryFn)
            } else {
                CGEventSource::key_state(CGEventSourceStateID::CombinedSessionState, kc)
            };
            Some((kc, pressed, false))
        }
        CGEventType::LeftMouseDown => Some((MOUSE1, true, false)),
        CGEventType::LeftMouseUp => Some((MOUSE1, false, false)),
        CGEventType::RightMouseDown => Some((MOUSE2, true, false)),
        CGEventType::RightMouseUp => Some((MOUSE2, false, false)),
        CGEventType::OtherMouseDown => {
            let btn = CGEvent::integer_value_field(Some(ev), CGEventField::MouseEventButtonNumber);
            mouse_code_for_button(btn).map(|c| (c, true, false))
        }
        CGEventType::OtherMouseUp => {
            let btn = CGEvent::integer_value_field(Some(ev), CGEventField::MouseEventButtonNumber);
            mouse_code_for_button(btn).map(|c| (c, false, false))
        }
        _ => None,
    }
}

fn mouse_code_for_button(btn: i64) -> Option<u16> {
    match btn {
        0 => Some(MOUSE1),
        1 => Some(MOUSE2),
        2 => Some(MOUSE3),
        3 => Some(MOUSE4),
        4 => Some(MOUSE5),
        _ => None,
    }
}

fn handle_capture(shared: &SharedState, code: u16, pressed: bool) -> Option<bool> {
    let mut done_cb: Option<(Box<dyn FnOnce(CaptureOutcome) + Send>, CaptureOutcome)> = None;
    let swallow = {
        let mut guard = shared.capture.lock().ok()?;
        let cap = guard.as_mut()?;

        let mut finish_outcome: Option<CaptureOutcome> = None;
        let swallow;

        if is_mouse(code) {
            let idx = (code - MOUSE_BASE) as usize;
            if pressed {
                let any_mod = cap.function || cap.ctrl || cap.opt || cap.shift || cap.cmd;
                if !any_mod && !is_standalone_mouse(code) {
                    // Let bare left/right clicks pass through so Cancel/Close buttons work.
                    swallow = false;
                } else {
                    cap.busy = true;
                    cap.swallowed_mouse[idx] = true;
                    finish_outcome = Some(CaptureOutcome::Chord(Chord {
                        function: cap.function,
                        ctrl: cap.ctrl,
                        opt: cap.opt,
                        shift: cap.shift,
                        cmd: cap.cmd,
                        code,
                        modifier_only: false,
                    }));
                    swallow = true;
                }
            } else {
                swallow = cap.swallowed_mouse[idx];
                cap.swallowed_mouse[idx] = false;
            }
        } else {
            let idx = (code & 0xff) as usize;
            if pressed {
                if code == KC_ESCAPE {
                    cap.swallowed_keys[idx] = true;
                    finish_outcome = Some(CaptureOutcome::Cancelled);
                    swallow = true;
                } else if is_modifier(code) {
                    match code {
                        KC_CTRL_L | KC_CTRL_R => cap.ctrl = true,
                        KC_OPT_L | KC_OPT_R => cap.opt = true,
                        KC_SHIFT_L | KC_SHIFT_R => cap.shift = true,
                        KC_CMD_L | KC_CMD_R => cap.cmd = true,
                        KC_FN => cap.function = true,
                        _ => {}
                    }
                    if !cap.busy && cap.lone_mod == 0 {
                        cap.lone_mod = code;
                    } else {
                        cap.busy = true;
                    }
                    swallow = false; // Pass modifier FlagsChanged through so OS stays synced.
                } else {
                    cap.busy = true;
                    cap.swallowed_keys[idx] = true;
                    let chord = Chord {
                        function: cap.function,
                        ctrl: cap.ctrl,
                        opt: cap.opt,
                        shift: cap.shift,
                        cmd: cap.cmd,
                        code,
                        modifier_only: false,
                    };
                    finish_outcome = Some(CaptureOutcome::Chord(chord));
                    swallow = true;
                }
            } else {
                if is_modifier(code) {
                    match code {
                        KC_CTRL_L | KC_CTRL_R => cap.ctrl = false,
                        KC_OPT_L | KC_OPT_R => cap.opt = false,
                        KC_SHIFT_L | KC_SHIFT_R => cap.shift = false,
                        KC_CMD_L | KC_CMD_R => cap.cmd = false,
                        KC_FN => cap.function = false,
                        _ => {}
                    }
                    if code == cap.lone_mod && !cap.busy {
                        finish_outcome = Some(CaptureOutcome::Chord(Chord {
                            function: false,
                            ctrl: false,
                            opt: false,
                            shift: false,
                            cmd: false,
                            code,
                            modifier_only: true,
                        }));
                    }
                    swallow = false;
                } else {
                    swallow = cap.swallowed_keys[idx];
                    cap.swallowed_keys[idx] = false;
                }
            }
        }

        if let Some(outcome) = finish_outcome {
            if let Some(taken) = guard.take() {
                done_cb = Some((taken.on_done, outcome));
            }
        }
        swallow
    };

    if let Some((cb, outcome)) = done_cb {
        set_paused(false);
        cb(outcome);
    }
    Some(swallow)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_modifier_release_cannot_block_the_next_globe_selector() {
        let mut inner = TapInner::new(false);
        let chord = Chord::parse("Fn+B").unwrap();
        for key in [KC_CMD_L, KC_FN, chord.code] { inner.keys[key as usize] = true; }
        assert!(!chord.matches_profile(&inner.keys, &inner.mouse));
        inner.reconcile_modifiers(chord.code, |key| key == KC_FN);
        assert!(chord.matches_profile(&inner.keys, &inner.mouse));
        inner.keys[KC_SHIFT_L as usize] = true;
        inner.reconcile_modifiers(chord.code, |_| true);
        assert!(!chord.matches_profile(&inner.keys, &inner.mouse));
    }

    #[test]
    fn dead_tap_is_reenabled_when_trusted_and_replaced_when_it_stays_dead() {
        let act = |enabled, trusted, ms| {
            let r = tap_recovery(enabled, trusted, Duration::from_millis(ms));
            (r.reenable, r.respawn)
        };
        assert_eq!(act(true, true, 0), (false, false));
        assert_eq!(act(false, true, 0), (true, false));
        assert_eq!(act(false, true, 1000), (true, true));
        // Accessibility withdrawn: never re-enable, only replace.
        for enabled in [false, true] {
            assert_eq!(act(enabled, false, 200), (false, false));
            assert_eq!(act(enabled, false, 1000), (false, true));
        }
    }

    #[test]
    fn overlapping_keys_and_mouse_release_independently() {
        let mut inner = TapInner::new(false);
        for code in [12, 13, MOUSE3, MOUSE4] { inner.swallowed[code as usize] = true; }
        for code in [13, MOUSE4, 12, MOUSE3] {
            assert!(inner.consume_swallowed(code, true));
            assert!(inner.consume_swallowed(code, false));
            assert!(!inner.consume_swallowed(code, false));
        }
    }

    #[test]
    fn suppressed_profile_trigger_stays_down_until_hardware_release() {
        for shortcut in ["Fn+B", "Fn+P", "Fn+T", "Fn+I", "Fn+S", "Fn+Mouse4"] {
            let chord = Chord::parse(shortcut).unwrap();
            let mut gesture = GestureReducer::new(true);
            let start = Instant::now();
            assert_eq!(gesture.on_chord_down(start), Some(GestureAction::Start));
            assert!(gesture.select_mode(true));
            for tick in 1..=15 {
                let held = chord.trigger_down(|source, code| {
                    source == CGEventSourceStateID::HIDSystemState && code == chord.code
                });
                if !held {
                    gesture.on_chord_up(start + Duration::from_millis(200 * tick));
                }
                assert!(held && gesture.is_awaiting_release(), "{shortcut} ended at tick {tick}");
            }
            assert!(!chord.trigger_down(|_, _| false));
            assert!(chord.trigger_down(|source, _| source == CGEventSourceStateID::CombinedSessionState));
            let end = start + Duration::from_secs(4);
            assert_eq!(gesture.on_chord_up(end), None);
            gesture.on_all_released();
            assert_eq!(gesture.on_chord_down(end), Some(GestureAction::Start));
        }
    }

    #[test]
    fn fn_profile_binding_round_trips_and_requires_both_keys() {
        let chord = Chord::parse("Fn+N").unwrap();
        assert_eq!(Chord::from_bits(chord.to_bits()), chord);
        assert_eq!(chord.describe(), "Fn+N");
        let mut keys = [false; 256];
        keys[chord.code as usize] = true;
        assert!(!chord.matches(&keys, &[false; 8]));
        keys[KC_FN as usize] = true;
        assert!(chord.matches(&keys, &[false; 8]));
        assert!(chord.is_member(KC_FN));
        assert!(chord.matches_profile(&keys, &[false; 8]));
        assert!(!Chord::parse("N").unwrap().matches_profile(&keys, &[false; 8]));
        keys[KC_CMD_L as usize] = true;
        assert!(!chord.matches_profile(&keys, &[false; 8]));
    }

    #[test]
    fn default_and_common_macos_chords_parse_and_round_trip() {
        let specs = [
            "ctrl+opt+d",
            "ctrl+esc",
            "fn",
            "opt+space",
            "cmd+shift+f9",
            "rightopt",
            "rightcmd",
            "mouse3",
            "mouse4",
            "mouse5",
            "ctrl+mouse1",
            "opt+mouse2",
            "ctrl+backtick",
            "cmd+left",
        ];
        for s in specs {
            let c = Chord::parse(s).unwrap_or_else(|e| panic!("{s}: {e}"));
            let again = Chord::parse(&c.config_string())
                .unwrap_or_else(|e| panic!("round-trip {s} -> {}: {e}", c.config_string()));
            assert_eq!(c, again);
            assert_eq!(Chord::from_bits(c.to_bits()), c);
        }
    }

    #[test]
    fn standalone_keys_work_and_primary_mouse_buttons_remain_rejected() {
        for spec in [
            "d", "f9", "pagedown", "pageup", "pgdn", "pgup", "home", "end", "del", "insert",
            "backtick", "leftopt", "key82",
        ] {
            let c = Chord::parse(spec).unwrap_or_else(|e| panic!("{spec}: {e}"));
            let rt = Chord::parse(&c.config_string())
                .unwrap_or_else(|e| panic!("round-trip {spec}: {e}"));
            assert_eq!(c, rt);
        }
        assert!(Chord::parse("mouse1").is_err());
        assert!(Chord::parse("mouse2").is_err());
        assert!(Chord::parse("ctrl+rightopt").is_err());
    }
}
