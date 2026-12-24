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
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString, NSWorkspace};
use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{CFData, CFEqual, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
};
use objc2_foundation::{NSArray, NSString};

use crate::config::DeliveryMode;
use crate::polish::{self, AppCategory};

const MAX_BATCH: usize = 20;
const BATCH_PAUSE: Duration = Duration::from_millis(2);
const MODIFIER_WAIT: Duration = Duration::from_millis(200);
/// Physical key of `v` on ANSI/QWERTY; used when the layout cannot be read.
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
    static kTISPropertyUnicodeKeyLayoutData: Option<&'static CFString>;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *mut CFType;
    fn TISCopyCurrentASCIICapableKeyboardLayoutInputSource() -> *mut CFType;
    fn TISGetInputSourceProperty(source: &CFType, key: &CFString) -> *const CFData;
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const c_void,
        key_code: u16,
        action: u16,
        modifiers: u32,
        keyboard_type: u32,
        options: u32,
        dead_key_state: *mut u32,
        max_len: std::ffi::c_ulong,
        actual_len: *mut std::ffi::c_ulong,
        out: *mut u16,
    ) -> i32;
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

/// Secure Event Input as last seen by the main thread, for the event-tap thread:
/// that thread sits in the path of every system-wide key and mouse event, so it
/// may only ask the main thread and read the answer on a later tick, never wait.
struct SecureProbe {
    pending: AtomicBool,
    seen: AtomicBool,
}

static SECURE_PROBE: SecureProbe =
    SecureProbe { pending: AtomicBool::new(false), seen: AtomicBool::new(false) };

impl SecureProbe {
    /// `request` runs only when no earlier request is still outstanding.
    fn poll(&self, recording: bool, request: impl FnOnce()) -> bool {
        if !recording {
            // An answer left over from the previous hold must not cancel the next.
            self.seen.store(false, Ordering::Release);
            return false;
        }
        if !self.pending.swap(true, Ordering::AcqRel) {
            request();
        }
        self.seen.load(Ordering::Acquire)
    }

    fn answer(&self, enabled: bool) {
        self.seen.store(enabled, Ordering::Release);
        self.pending.store(false, Ordering::Release);
    }
}

/// Non-blocking Secure Event Input check, called on every watchdog tick. The
/// answer is about one tick old; delivery repeats the check synchronously.
pub fn poll_secure_input(recording: bool) -> bool {
    SECURE_PROBE.poll(recording, || {
        DispatchQueue::main().exec_async(|| SECURE_PROBE.answer(is_secure_input_enabled()));
    })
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

/// Split into chunks of at most `max_batch` units, one per keyboard event. Cocoa
/// drops everything after a newline or tab that STARTS an event's string, so
/// those get a chunk of their own. Surrogate pairs and CR+LF are never split.
pub fn batch_utf16(units: &[u16], max_batch: usize) -> Vec<&[u16]> {
    let step = max_batch.max(2);
    let mut out = Vec::new();
    let mut i = 0;
    while i < units.len() {
        let mut end = match units[i..] {
            [0x0D, 0x0A, ..] => i + 2,
            [0x09 | 0x0A | 0x0D, ..] => i + 1,
            _ => (i + step).min(units.len()),
        };
        if end < units.len()
            && end > i + 1
            && matches!(
                (units[end - 1], units[end]),
                (0xD800..=0xDBFF, 0xDC00..=0xDFFF) | (0x0D, 0x0A)
            )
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

/// The key that types `v` while Cmd is held, given each key's character.
fn find_v_key(char_for: impl Fn(u16) -> Option<u16>) -> Option<u16> {
    std::iter::once(KC_V).chain(0..128).find(|&code| char_for(code) == Some(u16::from(b'v')))
}

/// Key code that means Cmd+V in the current keyboard layout (it moves on Dvorak
/// and Turkish F). Text Input Sources may only be used on the main thread.
fn paste_key_code() -> u16 {
    let query = || {
        for copy in [
            TISCopyCurrentKeyboardLayoutInputSource,
            TISCopyCurrentASCIICapableKeyboardLayoutInputSource,
        ] {
            let Some(source) = NonNull::new(unsafe { copy() }) else { continue };
            let source = unsafe { CFRetained::from_raw(source) };
            let Some(key) = (unsafe { kTISPropertyUnicodeKeyLayoutData }) else { continue };
            // Borrowed from `source`, which stays retained for this iteration.
            let Some(data) = (unsafe { TISGetInputSourceProperty(&source, key).as_ref() }) else {
                continue;
            };
            let layout = data.byte_ptr();
            if layout.is_null() {
                continue;
            }
            let keyboard = u32::from(unsafe { LMGetKbdType() });
            let found = find_v_key(|code| {
                let (mut dead, mut len, mut out) = (0u32, 0, [0u16; 4]);
                // Key down (0), Cmd held (cmdKey >> 8), no dead keys (1).
                let status = unsafe {
                    UCKeyTranslate(
                        layout.cast(), code, 0, 1, keyboard, 1,
                        &mut dead, out.len() as _, &mut len, out.as_mut_ptr(),
                    )
                };
                (status == 0 && len == 1).then_some(out[0])
            });
            if let Some(code) = found {
                return code;
            }
        }
        KC_V
    };
    if MainThreadMarker::new().is_some() {
        query()
    } else {
        let mut code = KC_V;
        DispatchQueue::main().exec_sync(|| {
            code = query();
        });
        code
    }
}

fn post_cmd_v(target: &Target, key: u16) -> Result<(), String> {
    let source = CGEventSource::new(CGEventSourceStateID::Private)
        .ok_or_else(|| String::from("could not create CGEventSource for paste"))?;
    let marker = inject_marker();
    let down = CGEvent::new_keyboard_event(Some(&source), key, true)
        .ok_or_else(|| String::from("could not allocate Cmd+V down event"))?;
    let up = CGEvent::new_keyboard_event(Some(&source), key, false)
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
        // Resolved before the lock and the final checks: it waits for the main thread.
        let paste_key = paste_key_code();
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
        post_cmd_v(target, paste_key)?;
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

    #[test]
    fn batch_utf16_never_starts_a_longer_chunk_with_a_newline_or_tab() {
        let split = |text: &str| -> Vec<String> {
            let units: Vec<u16> = text.encode_utf16().collect();
            let chunks: Vec<String> = batch_utf16(&units, MAX_BATCH)
                .into_iter()
                .map(|chunk| String::from_utf16(chunk).expect("no split surrogate pair"))
                .collect();
            assert_eq!(chunks.concat(), text);
            chunks
        };
        let twenty = "a".repeat(20);
        assert_eq!(split(&format!("{twenty}\nabc")), [twenty.as_str(), "\n", "abc"]);
        assert_eq!(split("\n\nabc"), ["\n", "\n", "abc"]);
        assert_eq!(split("\tabc"), ["\t", "abc"]);
        assert_eq!(split("\rabc"), ["\r", "abc"]);
        assert_eq!(split("\n😀"), ["\n", "😀"]);
        assert_eq!(split("ab\ncd"), ["ab\ncd"]);
        // One CR+LF is one line break, wherever the chunk boundary falls.
        assert_eq!(split("\r\nabc"), ["\r\n", "abc"]);
        let nineteen = "a".repeat(19);
        assert_eq!(split(&format!("{nineteen}\r\nb")), [nineteen.as_str(), "\r\n", "b"]);
        assert_eq!(split(&format!("{nineteen}😀\n")), [nineteen.as_str(), "😀\n"]);
        assert!(split("").is_empty());
    }

    #[test]
    fn secure_probe_keeps_one_request_and_forgets_the_previous_hold() {
        let probe = SecureProbe { pending: AtomicBool::new(false), seen: AtomicBool::new(false) };
        let requests = std::cell::Cell::new(0);
        let tick = |recording| probe.poll(recording, || requests.set(requests.get() + 1));
        assert!(!tick(false));
        assert_eq!(requests.get(), 0);
        for _ in 0..5 { assert!(!tick(true)); }
        assert_eq!(requests.get(), 1);
        probe.answer(true);
        assert!(tick(true));
        assert_eq!(requests.get(), 2);
        probe.answer(true);
        assert!(!tick(false));
        assert!(!tick(true));
    }

    #[test]
    fn paste_key_follows_the_layout() {
        let v = u16::from(b'v');
        assert_eq!(find_v_key(|code| (code == 47).then_some(v)), Some(47));
        assert_eq!(find_v_key(|code| (code == 9 || code == 3).then_some(v)), Some(KC_V));
        assert_eq!(find_v_key(|_| None), None);
    }
}
