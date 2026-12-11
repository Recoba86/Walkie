// SPDX-License-Identifier: GPL-3.0-or-later
//
// macOS Unicode text injection: `CGEventCreateKeyboardEvent` +
// `CGEventKeyboardSetUnicodeString` posted directly to the validated frontmost
// PID via `CGEventPostToPid`.
//
// Safety invariants:
// - Captures both the frontmost PID and the focused `AXUIElement` at key-down.
// - Waits up to 200 ms for physical modifiers (Cmd/Opt/Ctrl/Shift) to clear and
//   aborts if they remain held (never fires Unicode events under held modifiers).
// - Revalidates PID, focused `AXUIElement` (`CFEqual`), `IsSecureEventInputEnabled`
//   (queried on the main thread), and physical modifiers before *every* batch.
// - Caps each event at 20 UTF-16 code units without ever splitting a surrogate pair.
// - Tags every synthetic event with a per-process `INJECT_MARKER` in
//   `EventSourceUserData` so Walkie's own `CGEventTap` ignores it.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::thread;
use std::time::{Duration, Instant};

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_app_kit::NSWorkspace;
use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFEqual, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID,
};

/// Conservative UTF-16 code-unit ceiling per `CGEventKeyboardSetUnicodeString` call.
const MAX_BATCH: usize = 20;
const BATCH_PAUSE: Duration = Duration::from_millis(2);
const MODIFIER_WAIT: Duration = Duration::from_millis(200);

/// Physical macOS virtual keycodes for all eight modifier keys (left & right).
pub const MODIFIER_KEYCODES: &[u16] = &[
    55, // Left Command
    54, // Right Command
    58, // Left Option
    61, // Right Option
    59, // Left Control
    62, // Right Control
    56, // Left Shift
    60, // Right Shift
];

/// Per-process marker stamped into `CGEventField::EventSourceUserData`.
pub fn inject_marker() -> i64 {
    0x5741_4C4B_0000_0000u64 as i64 | (std::process::id() as i64 & 0xFFFF_FFFF)
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    /// Carbon SDK marks this non-thread-safe; always call on the main thread.
    fn IsSecureEventInputEnabled() -> u8;
}

/// Check macOS Secure Event Input (password fields, secure terminals) safely on
/// the main thread.
pub fn is_secure_input_enabled() -> bool {
    if MainThreadMarker::new().is_some() {
        return unsafe { IsSecureEventInputEnabled() != 0 };
    }
    let mut enabled = false;
    DispatchQueue::main().exec_sync(|| {
        enabled = unsafe { IsSecureEventInputEnabled() != 0 };
    });
    enabled
}

/// Thread-safe wrapper around a retained `AXUIElement` (`CFType` refcounting and
/// `CFEqual` are thread-safe).
pub struct SendCf(CFRetained<CFType>);
unsafe impl Send for SendCf {}
unsafe impl Sync for SendCf {}

/// Snapshot of the focused application and accessibility element at key-down.
pub struct Target {
    pub pid: i32,
    pub focused: Option<SendCf>,
}

/// Read the frontmost application's PID.
pub fn frontmost_pid() -> i32 {
    if MainThreadMarker::new().is_some() {
        let ws = NSWorkspace::sharedWorkspace();
        return ws.frontmostApplication().map(|app| app.processIdentifier()).unwrap_or(0);
    }
    let mut pid = 0;
    DispatchQueue::main().exec_sync(|| {
        let ws = NSWorkspace::sharedWorkspace();
        pid = ws.frontmostApplication().map(|app| app.processIdentifier()).unwrap_or(0);
    });
    pid
}

fn focused_ax_element(pid: i32) -> Option<SendCf> {
    if pid <= 0 {
        return None;
    }
    let app_el = unsafe { AXUIElement::new_application(pid) };
    let attr = CFString::from_static_str("AXFocusedUIElement");
    let mut out: *const CFType = std::ptr::null();
    let err = unsafe {
        app_el.copy_attribute_value(
            &attr,
            NonNull::new(&mut out as *mut *const CFType).expect("non-null out ptr"),
        )
    };
    if err != AXError::Success || out.is_null() {
        return None;
    }
    let retained = unsafe { CFRetained::from_raw(NonNull::new_unchecked(out as *mut CFType)) };
    Some(SendCf(retained))
}

fn cf_equal(a: &SendCf, b: &SendCf) -> bool {
    CFEqual(Some(&*a.0), Some(&*b.0))
}

/// Snapshot the active injection target on key-down.
pub fn snapshot_target() -> Target {
    let pid = frontmost_pid();
    let focused = focused_ax_element(pid);
    Target { pid, focused }
}

/// Return `true` if any physical modifier key (Cmd/Opt/Ctrl/Shift) is held.
pub fn any_modifier_physically_down() -> bool {
    MODIFIER_KEYCODES
        .iter()
        .any(|&kc| CGEventSource::key_state(CGEventSourceStateID::CombinedSessionState, kc))
}

fn wait_modifiers_clear(max_wait: Duration) -> Result<(), String> {
    let deadline = Instant::now() + max_wait;
    while Instant::now() < deadline {
        if !any_modifier_physically_down() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(5));
    }
    if any_modifier_physically_down() {
        Err(String::from(
            "a modifier key was still held after release — stopped so no shortcut fires",
        ))
    } else {
        Ok(())
    }
}

/// Split UTF-16 code units into batches of at most `max_batch`, never splitting a
/// high/low surrogate pair (`0xD800..=0xDBFF` + `0xDC00..=0xDFFF`).
pub fn batch_utf16(units: &[u16], max_batch: usize) -> Vec<&[u16]> {
    let step = max_batch.max(2);
    let mut out = Vec::new();
    let mut i = 0;
    while i < units.len() {
        let mut end = (i + step).min(units.len());
        if end < units.len()
            && end > i + 1
            && (0xD800..=0xDBFF).contains(&units[end - 1])
            && (0xDC00..=0xDFFF).contains(&units[end])
        {
            end -= 1;
        }
        out.push(&units[i..end]);
        i = end;
    }
    out
}

fn validate_target(target: &Target, sent: usize) -> Result<(), String> {
    if target.pid <= 0 {
        return Err(String::from("no application had focus — not typing"));
    }
    if is_secure_input_enabled() {
        return Err(String::from(
            "Secure Event Input is active (password field or protected terminal) — not typing",
        ));
    }
    let now_pid = frontmost_pid();
    if now_pid != target.pid {
        return Err(if sent == 0 {
            String::from("the focused application changed while decoding — not typing")
        } else {
            format!("the focused application changed after {sent} unit(s) — stopped")
        });
    }
    let Some(expected_el) = &target.focused else {
        return Err(String::from(
            "could not verify the focused text field (check Accessibility permission in Settings) — not typing",
        ));
    };
    let Some(current_el) = focused_ax_element(target.pid) else {
        return Err(String::from(
            "the focused text field could not be revalidated — stopped to avoid typing in the wrong place",
        ));
    };
    if !cf_equal(expected_el, &current_el) {
        return Err(if sent == 0 {
            String::from("the focused text field changed while decoding — not typing")
        } else {
            format!("the focused text field changed after {sent} unit(s) — stopped")
        });
    }
    if any_modifier_physically_down() {
        return Err(String::from("a modifier key was pressed during typing — stopped"));
    }
    Ok(())
}

/// Type `text` into the validated `target` application using Unicode `CGEvent`s.
pub fn insert(text: &str, target: &Target) -> Result<usize, String> {
    if text.is_empty() {
        return Ok(0);
    }
    if !super::permissions::accessibility_trusted(false) {
        return Err(String::from(
            "Accessibility permission is required to type into other applications",
        ));
    }

    wait_modifiers_clear(MODIFIER_WAIT)?;
    validate_target(target, 0)?;

    let source = CGEventSource::new(CGEventSourceStateID::Private)
        .ok_or_else(|| String::from("could not create CGEventSource for typing"))?;
    let marker = inject_marker();
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut sent = 0usize;

    for chunk in batch_utf16(&units, MAX_BATCH) {
        if sent > 0 {
            validate_target(target, sent)?;
        }
        let down = CGEvent::new_keyboard_event(Some(&source), 0, true)
            .ok_or_else(|| String::from("could not allocate keyboard down event"))?;
        let up = CGEvent::new_keyboard_event(Some(&source), 0, false)
            .ok_or_else(|| String::from("could not allocate keyboard up event"))?;

        CGEvent::set_flags(Some(&down), CGEventFlags::empty());
        CGEvent::set_flags(Some(&up), CGEventFlags::empty());
        CGEvent::set_integer_value_field(Some(&down), CGEventField::EventSourceUserData, marker);
        CGEvent::set_integer_value_field(Some(&up), CGEventField::EventSourceUserData, marker);

        unsafe {
            CGEvent::keyboard_set_unicode_string(
                Some(&down),
                chunk.len() as _,
                chunk.as_ptr(),
            );
            CGEvent::keyboard_set_unicode_string(Some(&up), chunk.len() as _, chunk.as_ptr());
        }

        CGEvent::post_to_pid(target.pid, Some(&down));
        CGEvent::post_to_pid(target.pid, Some(&up));

        sent += chunk.len();
        thread::sleep(BATCH_PAUSE);
    }

    // Keep unused import lint quiet if c_void isn't referenced directly.
    let _ = std::ptr::null::<c_void>();
    thread::sleep(Duration::from_millis(15));
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_utf16_respects_20_unit_limit_and_keeps_surrogates_intact() {
        // 19 ASCII + 1 emoji (2 UTF-16 units straddling index 19..21) + Persian with ZWNJ.
        let text = format!("{}😀 سلام\u{200c}دنیا hello", "a".repeat(19));
        let units: Vec<u16> = text.encode_utf16().collect();
        let batches = batch_utf16(&units, MAX_BATCH);
        assert_eq!(batches[0].len(), 19);
        assert!((0xD800..=0xDBFF).contains(&batches[1][0]));
        assert!((0xDC00..=0xDFFF).contains(&batches[1][1]));
        assert!(batches.iter().all(|b| b.len() <= MAX_BATCH));
        let flat: Vec<u16> = batches.into_iter().flatten().copied().collect();
        assert_eq!(flat, units);
    }
}
