// SPDX-License-Identifier: GPL-3.0-or-later
//
// macOS Unicode text delivery (`CGEventKeyboardSetUnicodeString` + `CGEventPostToPid`)
// plus explicit opt-in rich-clipboard-safe `ClipboardPaste` (`Cmd+V`) and
// explicit `copy_to_clipboard` for History.
//
// Safety invariants:
// - Captures frontmost PID, application name/bundle ID, and focused `AXUIElement`
//   at key-down.
// - Direct typing (`DeliveryMode::DirectType`) is the default and never touches
//   the clipboard.
// - Opt-in `ClipboardPaste` is serialized behind a mutex, checks whether the
//   pasteboard holds rich/non-text/promised data (refusing overwrite and falling
//   back to `DirectType` if so), revalidates target PID + `AXUIElement` +
//   `!IsSecureEventInputEnabled()` + cleared modifiers immediately before BOTH
//   the clipboard write and `Cmd+V`, tags transient/concealed pasteboard types,
//   and intentionally does NOT run a racy timed restore of old clipboard data.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSWorkspace};
use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFEqual, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
};
use objc2_foundation::{NSArray, NSString};

use crate::config::DeliveryMode;
use crate::polish::{self, AppCategory};

const MAX_BATCH: usize = 20;
const BATCH_PAUSE: Duration = Duration::from_millis(2);
const MODIFIER_WAIT: Duration = Duration::from_millis(200);
const KC_V: u16 = 9;

static CLIPBOARD_LOCK: Mutex<()> = Mutex::new(());

pub const MODIFIER_KEYCODES: &[u16] = &[
    super::hotkey::KC_FN,
    55, // Left Command
    54, // Right Command
    58, // Left Option
    61, // Right Option
    59, // Left Control
    62, // Right Control
    56, // Left Shift
    60, // Right Shift
];

pub fn inject_marker() -> i64 {
    0x5741_4C4B_0000_0000u64 as i64 | (std::process::id() as i64 & 0xFFFF_FFFF)
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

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

pub struct SendCf(CFRetained<CFType>);
unsafe impl Send for SendCf {}
unsafe impl Sync for SendCf {}

pub struct Target {
    pub translation: Option<crate::translation::Session>,
    pub pid: i32,
    pub app_name: String,
    pub bundle_id: Option<String>,
    pub category: AppCategory,
    pub focused: Option<SendCf>,
    protected: std::cell::Cell<bool>,
}

impl Target {
    fn check_protection(&self, secure: bool) -> Result<(), String> {
        if secure || self.protected.get() {
            self.protected.set(true);
            return Err("Secure Event Input detected — not typing or saving to History".into());
        }
        Ok(())
    }

    pub fn allows_history(&self) -> bool {
        !self.protected.get() && !is_secure_input_enabled()
    }
}

pub fn frontmost_app_info() -> (i32, String, Option<String>) {
    let query = || {
        let ws = NSWorkspace::sharedWorkspace();
        if let Some(app) = ws.frontmostApplication() {
            let pid = app.processIdentifier();
            let name = app
                .localizedName()
                .map(|s| s.to_string())
                .unwrap_or_else(|| String::from("Unknown"));
            let bid = app.bundleIdentifier().map(|s| s.to_string());
            (pid, name, bid)
        } else {
            (0, String::from("Unknown"), None)
        }
    };
    if MainThreadMarker::new().is_some() {
        query()
    } else {
        let mut out = (0, String::from("Unknown"), None);
        DispatchQueue::main().exec_sync(|| {
            out = query();
        });
        out
    }
}

pub fn frontmost_pid() -> i32 {
    frontmost_app_info().0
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

pub fn snapshot_target() -> Target {
    let protected = std::cell::Cell::new(is_secure_input_enabled());
    let (pid, app_name, bundle_id) = frontmost_app_info();
    let category = polish::classify_app(&app_name, bundle_id.as_deref());
    let focused = focused_ax_element(pid);
    Target { pid, app_name, bundle_id, category, focused, translation: None, protected }
}

pub fn any_modifier_physically_down() -> bool {
    MODIFIER_KEYCODES.iter().copied().any(super::hotkey::is_key_physically_down)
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

pub fn validate_target(target: &Target, sent: usize) -> Result<(), String> {
    validate_for_send(target, sent)?;
    if let Some(session) = target.translation { session.check()?; }
    if any_modifier_physically_down() {
        return Err(String::from("a modifier key was pressed during typing — stopped"));
    }
    Ok(())
}

pub fn validate_for_send(target: &Target, sent: usize) -> Result<(), String> {
    target.check_protection(is_secure_input_enabled())?;
    if target.pid <= 0 {
        return Err(String::from("no application had focus — not typing"));
    }
    if !super::permissions::accessibility_trusted(false) {
        return Err(String::from(
            "Accessibility permission is required to type into other applications",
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
    // Native Cocoa apps expose `AXFocusedUIElement`; Electron / Chromium / WebView
    // apps often omit it unless AXManualAccessibility is active. Enforce element
    // equality whenever the target exposed one, and rely on frontmost PID +
    // `!IsSecureEventInputEnabled()` + Accessibility trust otherwise.
    if let Some(expected_el) = &target.focused {
        let current = focused_ax_element(target.pid).or_else(|| {
            thread::sleep(Duration::from_millis(10));
            focused_ax_element(target.pid)
        });
        if current.is_some_and(|element| cf_equal(expected_el, &element)) && frontmost_pid() == target.pid {
            return Ok(());
        }
        return Err(if sent == 0 {
            String::from("the focused text field changed while decoding — not typing")
        } else {
            format!("the focused text field changed after {sent} unit(s) — stopped")
        });
    }
    Ok(())
}

/// Explicitly copy `text` to the general macOS pasteboard (used by History Copy
/// and "Copy Last Dictation").
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let _guard = CLIPBOARD_LOCK.lock().map_err(|_| String::from("clipboard lock poisoned"))?;
    let owned = text.to_owned();
    let write = move || -> bool {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let ns = NSString::from_str(&owned);
        pb.setString_forType(&ns, unsafe { NSPasteboardTypeString })
    };
    let ok = if MainThreadMarker::new().is_some() {
        write()
    } else {
        let mut res = false;
        DispatchQueue::main().exec_sync(|| {
            res = write();
        });
        res
    };
    if ok {
        Ok(())
    } else {
        Err(String::from("could not write text to macOS clipboard"))
    }
}

/// On the main thread: verify the pasteboard is empty or plain UTF-8 text
/// exclusively, re-verify `changeCount` immediately before `clearContents()` to
/// narrow concurrent-copy races as tightly as AppKit permits, and return the
/// resulting `changeCount` so the caller can verify nobody overwrote our text
/// before sending `Cmd+V`.
/// Returns `Ok(Some(written_change_count))` if written, `Ok(None)` if rich data
/// or a concurrent clipboard update was detected and preserved.
fn try_write_transient_if_plain(text: &str) -> Result<Option<isize>, String> {
    let owned = text.to_owned();
    let op = move || -> Result<Option<isize>, String> {
        let pb = NSPasteboard::generalPasteboard();
        let before_count = pb.changeCount();
        if let Some(items) = pb.pasteboardItems() {
            if items.count() > 1 {
                return Ok(None);
            }
            if items.count() == 1 {
                let item = items.objectAtIndex(0);
                let types = item.types();
                for i in 0..types.count() {
                    let t = types.objectAtIndex(i).to_string();
                    let allowed = t == "public.utf8-plain-text"
                        || t == "NSStringPboardType"
                        || t == "public.utf16-plain-text"
                        || t == "public.utf16-external-plain-text"
                        || t == "org.nspasteboard.TransientType"
                        || t == "org.nspasteboard.ConcealedType"
                        || t == "org.nspasteboard.AutoGeneratedType";
                    if !allowed {
                        return Ok(None);
                    }
                }
            }
        }
        // Re-check changeCount immediately before clearing; if another app copied
        // while we inspected types, back off and preserve their clipboard.
        if pb.changeCount() != before_count {
            return Ok(None);
        }
        pb.clearContents();
        let transient = NSString::from_str("org.nspasteboard.TransientType");
        let concealed = NSString::from_str("org.nspasteboard.ConcealedType");
        let types = NSArray::from_slice(&[unsafe { NSPasteboardTypeString }, &transient, &concealed]);
        // `declareTypes_owner` returns the exact `changeCount` assigned to OUR
        // pasteboard ownership; compare against it after writing so a concurrent
        // copy by another app can never be mistaken for our own count.
        let my_count = unsafe { pb.declareTypes_owner(&types, None) };
        let ns = NSString::from_str(&owned);
        let ok = pb.setString_forType(&ns, unsafe { NSPasteboardTypeString });
        let empty = NSString::from_str("");
        let _ = pb.setString_forType(&empty, &transient);
        let _ = pb.setString_forType(&empty, &concealed);
        if !ok {
            return Err(String::from("could not write pasteboard"));
        }
        if pb.changeCount() != my_count {
            return Ok(None);
        }
        Ok(Some(my_count))
    };
    if MainThreadMarker::new().is_some() {
        op()
    } else {
        let mut res = Err(String::from("main thread dispatch failed"));
        DispatchQueue::main().exec_sync(|| {
            res = op();
        });
        res
    }
}

fn current_pasteboard_change_count() -> isize {
    let op = || NSPasteboard::generalPasteboard().changeCount();
    if MainThreadMarker::new().is_some() {
        op()
    } else {
        let mut count = -1isize;
        DispatchQueue::main().exec_sync(|| {
            count = op();
        });
        count
    }
}

fn post_cmd_v(target: &Target) -> Result<(), String> {
    let source = CGEventSource::new(CGEventSourceStateID::Private)
        .ok_or_else(|| String::from("could not create CGEventSource for paste"))?;
    let marker = inject_marker();
    let down = CGEvent::new_keyboard_event(Some(&source), KC_V, true)
        .ok_or_else(|| String::from("could not allocate Cmd+V down event"))?;
    let up = CGEvent::new_keyboard_event(Some(&source), KC_V, false)
        .ok_or_else(|| String::from("could not allocate Cmd+V up event"))?;

    CGEvent::set_flags(Some(&down), CGEventFlags::MaskCommand);
    CGEvent::set_flags(Some(&up), CGEventFlags::MaskCommand);
    CGEvent::set_integer_value_field(Some(&down), CGEventField::EventSourceUserData, marker);
    CGEvent::set_integer_value_field(Some(&up), CGEventField::EventSourceUserData, marker);

    if let Some(session) = target.translation { session.check()?; }
    CGEvent::post(CGEventTapLocation::SessionEventTap, Some(&down));
    CGEvent::post(CGEventTapLocation::SessionEventTap, Some(&up));
    thread::sleep(Duration::from_millis(20));
    Ok(())
}

/// Deliver `text` according to `mode`. Returns `(units_sent, used_fallback_note)`.
pub fn deliver(
    text: &str,
    target: &Target,
    mode: DeliveryMode,
) -> Result<(usize, Option<&'static str>), String> {
    if text.is_empty() {
        return Ok((0, None));
    }
    if !super::permissions::accessibility_trusted(false) {
        return Err(String::from(
            "Accessibility permission is required to type into other applications",
        ));
    }
    wait_modifiers_clear(MODIFIER_WAIT)?;
    validate_target(target, 0)?;

    if mode == DeliveryMode::ClipboardPaste {
        let _guard = CLIPBOARD_LOCK.lock().map_err(|_| String::from("clipboard lock poisoned"))?;
        validate_target(target, 0)?;
        let Some(written_count) = try_write_transient_if_plain(text)? else {
            // Preserve rich/non-text or concurrently updated clipboard by typing directly.
            drop(_guard);
            let n = insert_direct_validated(text, target)?;
            return Ok((n, Some("kept clipboard; typed directly")));
        };
        validate_target(target, 0)?;
        if current_pasteboard_change_count() != written_count {
            // Another app modified the clipboard right after our write — never paste it!
            drop(_guard);
            let n = insert_direct_validated(text, target)?;
            return Ok((n, Some("clipboard changed; typed directly")));
        }
        post_cmd_v(target)?;
        return Ok((text.encode_utf16().count(), Some("pasted")));
    }

    let n = insert_direct_validated(text, target)?;
    Ok((n, None))
}

pub fn insert(text: &str, target: &Target) -> Result<usize, String> {
    deliver(text, target, DeliveryMode::DirectType).map(|(n, _)| n)
}

fn insert_direct_validated(text: &str, target: &Target) -> Result<usize, String> {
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

        if let Some(session) = target.translation { session.check()?; }
        CGEvent::post(CGEventTapLocation::SessionEventTap, Some(&down));
        CGEvent::post(CGEventTapLocation::SessionEventTap, Some(&up));

        sent += chunk.len();
        thread::sleep(BATCH_PAUSE);
    }

    let _ = std::ptr::null::<c_void>();
    thread::sleep(Duration::from_millis(15));
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_target_stays_out_of_history_after_secure_input_ends() {
        let target = Target {
            pid: 0, app_name: String::new(), bundle_id: None, category: AppCategory::Other,
            focused: None, translation: None, protected: std::cell::Cell::new(false),
        };
        assert!(target.check_protection(false).is_ok());
        assert!(target.check_protection(true).is_err());
        assert!(target.check_protection(false).is_err());
        assert!(!target.allows_history());
    }

    #[test]
    fn delivery_waits_for_globe_but_not_navigation_keys() {
        assert!(MODIFIER_KEYCODES.contains(&super::super::hotkey::KC_FN));
        for code in [122, 123, 124, 125, 126] {
            assert!(!MODIFIER_KEYCODES.contains(&code));
        }
    }

    #[test]
    fn batch_utf16_respects_20_unit_limit_and_keeps_surrogates_intact() {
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
