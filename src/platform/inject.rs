// SPDX-License-Identifier: GPL-3.0-or-later
//
// Windows text delivery:
// - Direct Unicode `SendInput` (`KEYEVENTF_UNICODE`, default) with surrogate-safe
//   batching, modifier-clear verification, top-level `HWND` + child `hwndFocus`
//   (`GetGUIThreadInfo`) revalidation, and UIPI integrity protection.
// - Explicit opt-in `DeliveryMode::ClipboardPaste` (`Ctrl+V`): serialized behind
//   a mutex, checks for rich/non-text clipboard formats (refusing overwrite and
//   falling back to direct typing when rich items exist), sets advisory
//   transient/no-history clipboard formats, revalidates target before write &
//   paste, and intentionally avoids unsafe timed restoration of old data.
// - Explicit `copy_to_clipboard` for History Copy and "Copy Last Dictation".

use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, HWND, SetLastError};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    SendInput, VK_CONTROL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo,
    GetWindowThreadProcessId, HWND_MESSAGE,
};

use crate::config::DeliveryMode;
use crate::polish::{self, AppCategory};

const BATCH: usize = 24;
const BATCH_PAUSE: Duration = Duration::from_millis(1);
const MODIFIER_WAIT: Duration = Duration::from_millis(200);
const VK_V: u16 = 0x56;
const CLIPBOARD_TRIES: u32 = 5;
const CLIPBOARD_RETRY: Duration = Duration::from_millis(10);

static CLIPBOARD_LOCK: Mutex<()> = Mutex::new(());

const MODIFIER_VKS: &[i32] = &[
    0x10, 0xA0, 0xA1, // Shift
    0x11, 0xA2, 0xA3, // Ctrl
    0x12, 0xA4, 0xA5, // Alt
    0x5B, 0x5C, // Win
];

struct OwnedHandle(HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[derive(Clone, Debug)]
pub struct Target {
    protected: std::cell::Cell<bool>,
    pub translation: Option<crate::translation::Session>,
    pub hwnd: isize,
    pub focus_hwnd: isize,
    pub app_name: String,
    pub category: AppCategory,
}

impl Target {
    pub fn allows_history(&self) -> bool {
        !self.protected.get()
    }

    fn block_protected(&self, reason: &str) -> String {
        self.protected.set(true);
        reason.to_owned()
    }
}

fn window_class(hwnd: isize) -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClassNameW;
    let mut class = [0u16; 96];
    let length = unsafe { GetClassNameW(hwnd as HWND, class.as_mut_ptr(), class.len() as i32) };
    String::from_utf16_lossy(&class[..length.max(0) as usize])
}

fn password_field(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{ES_PASSWORD, GWL_STYLE, GetWindowLongW};
    if hwnd == 0 { return false; }
    let name = window_class(hwnd).to_ascii_lowercase();
    (name == "edit" || name.starts_with("richedit"))
        && unsafe { GetWindowLongW(hwnd as HWND, GWL_STYLE) } & ES_PASSWORD != 0
}

pub fn foreground() -> isize {
    unsafe { GetForegroundWindow() as isize }
}

fn focused_control(hwnd: isize) -> isize {
    if hwnd == 0 {
        return 0;
    }
    let mut pid: u32 = 0;
    let tid = unsafe { GetWindowThreadProcessId(hwnd as HWND, &mut pid) };
    if tid == 0 {
        return 0;
    }
    let mut info: GUITHREADINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
    if unsafe { GetGUIThreadInfo(tid, &mut info) } != 0 {
        info.hwndFocus as isize
    } else {
        0
    }
}

fn process_basename(hwnd: isize) -> String {
    if hwnd == 0 {
        return String::from("Unknown");
    }
    let mut pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(hwnd as HWND, &mut pid) };
    if pid == 0 {
        return String::from("Unknown");
    }
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return String::from("Unknown");
    }
    let h = OwnedHandle(h);
    let mut buf = vec![0u16; 512];
    let mut len = buf.len() as u32;
    if unsafe { QueryFullProcessImageNameW(h.0, 0, buf.as_mut_ptr(), &mut len) } == 0 || len == 0 {
        return String::from("Unknown");
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    full.rsplit(['\\', '/']).next().unwrap_or("Unknown").to_owned()
}

pub fn snapshot_target() -> Target {
    let hwnd = foreground();
    let focus_hwnd = focused_control(hwnd);
    let protected = std::cell::Cell::new(
        password_field(focus_hwnd) || (hwnd != 0 && target_is_elevated_above_us(hwnd)),
    );
    let app_name = process_basename(hwnd);
    let category = polish::classify_app(&app_name, None);
    Target { hwnd, focus_hwnd, app_name, category, translation: None, protected }
}

fn retry_surface(name: &str) -> bool {
    matches!(name, "Walkie.Tray" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        | "NotifyIconOverflowWindow" | "TopLevelWindowForOverflowXamlIsland")
}

pub(super) fn is_retry_surface(hwnd: isize) -> bool {
    hwnd != 0 && retry_surface(&window_class(hwnd))
}

pub fn restore_retry_target(target: &Target) {
    use windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
    if target.hwnd == 0 { return; }
    let deadline = Instant::now() + Duration::from_millis(200);
    let mut requested = false;
    while Instant::now() < deadline {
        let current = foreground();
        if current == target.hwnd { return; }
        if current != 0 {
            if !is_retry_surface(current) { return; }
            if !requested && foreground() == current {
                unsafe { SetForegroundWindow(target.hwnd as HWND) };
                requested = true;
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn any_modifier_down() -> bool {
    MODIFIER_VKS
        .iter()
        .any(|&vk| (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0)
}

fn wait_modifiers_clear(max_wait: Duration) -> Result<(), String> {
    let deadline = Instant::now() + max_wait;
    while Instant::now() < deadline {
        if !any_modifier_down() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(5));
    }
    if any_modifier_down() {
        Err(String::from(
            "a modifier key was still held after release — stopped so no shortcut fires",
        ))
    } else {
        Ok(())
    }
}

fn token_integrity_rid(process: HANDLE) -> Option<u32> {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 || token.is_null() {
        return None;
    }
    let token = OwnedHandle(token);
    let mut needed: u32 = 0;
    unsafe {
        GetTokenInformation(token.0, TokenIntegrityLevel, std::ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 || needed > 4096 {
        return None;
    }
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            (buf.len() * 8) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    let label = unsafe { &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
    if label.Label.Sid.is_null() {
        return None;
    }
    let count_ptr = unsafe { GetSidSubAuthorityCount(label.Label.Sid) };
    if count_ptr.is_null() {
        return None;
    }
    let count = unsafe { *count_ptr } as u32;
    if count == 0 {
        return None;
    }
    let rid_ptr = unsafe { GetSidSubAuthority(label.Label.Sid, count - 1) };
    if rid_ptr.is_null() {
        return None;
    }
    Some(unsafe { *rid_ptr })
}

fn target_is_elevated_above_us(hwnd: isize) -> bool {
    // Fail closed if we cannot read our own integrity level or the target PID.
    let Some(self_rid) = token_integrity_rid(unsafe { GetCurrentProcess() }) else {
        return true;
    };
    let mut pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(hwnd as HWND, &mut pid) };
    if pid == 0 {
        return true;
    }
    let proc_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if proc_handle.is_null() {
        // Access denied on OpenProcess for a foreground app usually means elevated/protected.
        return true;
    }
    let proc_handle = OwnedHandle(proc_handle);
    match token_integrity_rid(proc_handle.0) {
        Some(target_rid) => target_rid > self_rid,
        // Treat unreadable target integrity as protected rather than silently typing.
        None => true,
    }
}

pub fn validate_target(target: &Target, sent: usize) -> Result<(), String> {
    validate_for_send(target, sent)?;
    if let Some(session) = target.translation { session.check()?; }
    if any_modifier_down() {
        return Err(String::from("a modifier key was pressed during typing — stopped"));
    }
    Ok(())
}

pub fn validate_for_send(target: &Target, sent: usize) -> Result<(), String> {
    if target.protected.get() {
        return Err("Protected field or window — dictation stopped".into());
    }
    let now = foreground();
    if now == 0 {
        return Err(String::from("no window currently has focus — not typing"));
    }
    if target.hwnd == 0 {
        return Err(String::from("no target window was captured at key-down — not typing"));
    }
    if now != target.hwnd {
        return Err(if sent == 0 {
            String::from("the focused window changed while decoding — not typing")
        } else {
            format!("the focused window changed mid-typing after {sent} unit(s) — stopped")
        });
    }
    let now_focus = focused_control(now);
    if password_field(now_focus) {
        return Err(target.block_protected("Password field focused — dictation stopped"));
    }
    if target_is_elevated_above_us(now) {
        return Err(target.block_protected(
            "the focused window is running as Administrator or protected, which blocks Walkie from typing into it",
        ));
    }
    if target.focus_hwnd != 0 && now_focus != target.focus_hwnd {
        return Err(if sent == 0 {
            String::from("the focused control changed inside the window — not typing")
        } else {
            format!("the focused control changed after {sent} unit(s) — stopped")
        });
    }
    Ok(())
}

/// UTF-16 units to type. A line break goes in as the carriage return the Enter key
/// produces: Chromium-based editors drop a typed U+000A.
fn text_units(text: &str) -> Vec<u16> {
    text.replace("\r\n", "\r").replace('\n', "\r").encode_utf16().collect()
}

fn batch_utf16(units: &[u16], max_batch: usize) -> Vec<&[u16]> {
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

pub(crate) fn unit(value: u16, keyup: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if keyup {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: value,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

pub(super) fn vk_input(vk: u16, keyup: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: windows_sys::Win32::UI::Input::KeyboardAndMouse::INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if keyup { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn set_global_bytes(format: u32, bytes: &[u8]) -> bool {
    let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) };
    if hmem.is_null() {
        return false;
    }
    let ptr = unsafe { GlobalLock(hmem) } as *mut u8;
    if ptr.is_null() {
        return false;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        GlobalUnlock(hmem);
        !SetClipboardData(format, hmem).is_null()
    }
}

/// Create a temporary message-only window owned by this thread so
/// `OpenClipboard(owner)` + `EmptyClipboard` + `SetClipboardData` always has a
/// valid non-NULL owner HWND (MSDN requirement).
struct ClipboardOwner(HWND);
impl ClipboardOwner {
    fn create() -> Option<Self> {
        let cls = wide_nul("STATIC");
        let empty = wide_nul("");
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                cls.as_ptr(),
                empty.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null_mut(),
            )
        };
        (!hwnd.is_null()).then(|| Self(hwnd))
    }
}
impl Drop for ClipboardOwner {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { DestroyWindow(self.0) };
        }
    }
}

/// What became of a clipboard write that did not lose any clipboard data.
enum ClipboardWrite {
    Written,
    /// Rich non-text data is on the clipboard and was left alone.
    KeptRich,
    /// The clipboard could not be taken over; whatever is on it is untouched.
    Unavailable(&'static str),
}

/// Open the clipboard, waiting briefly for another process to let go of it.
fn open_clipboard(owner: &ClipboardOwner) -> bool {
    (0..CLIPBOARD_TRIES).any(|attempt| {
        if attempt > 0 {
            thread::sleep(CLIPBOARD_RETRY);
        }
        unsafe { OpenClipboard(owner.0) != 0 }
    })
}

/// Explicitly copy UTF-8 text to the Windows clipboard (used by History Copy).
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let _guard = CLIPBOARD_LOCK.lock().map_err(|_| String::from("clipboard lock poisoned"))?;
    match write_clipboard_locked(text, false, false)? {
        ClipboardWrite::Unavailable(reason) => Err(reason.to_owned()),
        ClipboardWrite::Written | ClipboardWrite::KeptRich => Ok(()),
    }
}

/// Atomically open the clipboard with a Walkie-owned HWND, inspect all formats
/// via `EnumClipboardFormats` when `require_plain` is true, and write `text`.
/// Fails only after the old clipboard contents are gone.
fn write_clipboard_locked(text: &str, transient: bool, require_plain: bool) -> Result<ClipboardWrite, String> {
    let Some(owner) = ClipboardOwner::create() else {
        return Ok(ClipboardWrite::Unavailable("could not create message-only clipboard owner window"));
    };
    let units = wide_nul(text);
    let byte_slice =
        unsafe { std::slice::from_raw_parts(units.as_ptr() as *const u8, units.len() * 2) };

    let fmt_monitor =
        unsafe { RegisterClipboardFormatW(wide_nul("ExcludeClipboardContentFromMonitorProcessing").as_ptr()) };
    let fmt_history =
        unsafe { RegisterClipboardFormatW(wide_nul("CanIncludeInClipboardHistory").as_ptr()) };

    if !open_clipboard(&owner) {
        return Ok(ClipboardWrite::Unavailable("could not open Windows clipboard"));
    }

    if require_plain {
        const CF_TEXT: u32 = 1;
        const CF_OEMTEXT: u32 = 7;
        const CF_LOCALE: u32 = 16;
        let mut fmt = 0u32;
        loop {
            // EnumClipboardFormats returns 0 both at end-of-enumeration and on
            // error; clear LastError first and abort (preserving clipboard) if
            // GetLastError() is non-zero.
            unsafe { SetLastError(0) };
            fmt = unsafe { EnumClipboardFormats(fmt) };
            if fmt == 0 {
                if unsafe { GetLastError() } != 0 {
                    unsafe { CloseClipboard() };
                    return Ok(ClipboardWrite::KeptRich);
                }
                break;
            }
            let allowed = fmt == CF_UNICODETEXT as u32
                || fmt == CF_TEXT
                || fmt == CF_OEMTEXT
                || fmt == CF_LOCALE
                || (fmt_monitor != 0 && fmt == fmt_monitor)
                || (fmt_history != 0 && fmt == fmt_history);
            if !allowed {
                unsafe { CloseClipboard() };
                return Ok(ClipboardWrite::KeptRich);
            }
        }
    }

    let ok = unsafe {
        if EmptyClipboard() == 0 {
            CloseClipboard();
            return Ok(ClipboardWrite::Unavailable("EmptyClipboard failed"));
        }
        let placed = set_global_bytes(CF_UNICODETEXT as u32, byte_slice);
        if placed && transient {
            let zero: [u8; 4] = 0u32.to_le_bytes();
            if fmt_monitor != 0 {
                let _ = set_global_bytes(fmt_monitor, &zero);
            }
            if fmt_history != 0 {
                let _ = set_global_bytes(fmt_history, &zero);
            }
        }
        CloseClipboard();
        placed
    };
    if ok {
        Ok(ClipboardWrite::Written)
    } else {
        Err(String::from("SetClipboardData failed"))
    }
}

fn send_ctrl_v() -> Result<(), String> {
    let inputs = [
        vk_input(VK_CONTROL, false),
        vk_input(VK_V, false),
        vk_input(VK_V, true),
        vk_input(VK_CONTROL, true),
    ];
    let typed = unsafe {
        SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32)
    };
    if typed as usize != inputs.len() {
        let code = unsafe { GetLastError() };
        return Err(format!("SendInput Ctrl+V accepted {typed}/4 events (error {code})"));
    }
    thread::sleep(Duration::from_millis(20));
    Ok(())
}

/// Deliver `text` into `target` using `mode`.
pub fn deliver(
    text: &str,
    target: &Target,
    mode: DeliveryMode,
) -> Result<(usize, Option<&'static str>), String> {
    if text.is_empty() {
        return Ok((0, None));
    }
    wait_modifiers_clear(MODIFIER_WAIT)?;
    validate_target(target, 0)?;

    if mode == DeliveryMode::ClipboardPaste {
        let _guard = CLIPBOARD_LOCK.lock().map_err(|_| String::from("clipboard lock poisoned"))?;
        validate_target(target, 0)?;
        let fallback = match write_clipboard_locked(text, true, true)? {
            ClipboardWrite::Written => None,
            ClipboardWrite::KeptRich => Some("kept rich clipboard; typed directly"),
            ClipboardWrite::Unavailable(_) => Some("clipboard busy; typed directly"),
        };
        validate_target(target, 0)?;
        if fallback.is_some() {
            drop(_guard);
            return Ok((insert_direct_validated(text, target)?, fallback));
        }
        send_ctrl_v()?;
        return Ok((text.encode_utf16().count(), Some("pasted")));
    }

    let n = insert_direct_validated(text, target)?;
    Ok((n, None))
}

pub fn insert(text: &str, expect: isize) -> Result<usize, String> {
    let target = Target {
        protected: std::cell::Cell::new(false),
        translation: None,
        hwnd: expect,
        focus_hwnd: 0,
        app_name: String::new(),
        category: AppCategory::Other,
    };
    deliver(text, &target, DeliveryMode::DirectType).map(|(n, _)| n)
}

fn insert_direct_validated(text: &str, target: &Target) -> Result<usize, String> {
    let units = text_units(text);
    let mut sent = 0usize;
    for chunk in batch_utf16(&units, BATCH) {
        if sent > 0 {
            validate_target(target, sent)?;
        }
        let mut inputs: Vec<INPUT> = Vec::with_capacity(chunk.len() * 2);
        for &value in chunk {
            inputs.push(unit(value, false));
            inputs.push(unit(value, true));
        }
        if let Some(session) = target.translation { session.check()?; }
        let typed = unsafe {
            SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32)
        };
        if typed as usize != inputs.len() {
            let code = unsafe { GetLastError() };
            return Err(format!(
                "SendInput accepted {typed} of {} events (error {code}) — \
                 the target window may be elevated, which blocks synthetic input",
                inputs.len()
            ));
        }
        sent += chunk.len();
        thread::sleep(BATCH_PAUSE);
    }
    thread::sleep(Duration::from_millis(20));
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_only_restores_focus_from_tray_surfaces() {
        for name in ["Walkie.Tray", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "NotifyIconOverflowWindow", "TopLevelWindowForOverflowXamlIsland"] {
            assert!(retry_surface(name));
        }
        assert!(!retry_surface("Notepad"));
        assert!(!retry_surface(""));
    }

    #[test]
    fn protected_target_cannot_be_recorded_even_after_focus_changes() {
        let target = Target {
            translation: None, hwnd: 1, focus_hwnd: 2,
            app_name: "Test".into(), category: AppCategory::Other,
            protected: std::cell::Cell::new(false),
        };
        assert!(target.allows_history());
        assert_eq!(target.block_protected("Password field focused"), "Password field focused");
        assert!(!target.allows_history());
        assert!(validate_for_send(&target, 0).is_err());
        assert!(!target.allows_history());
    }

    #[test]
    fn batch_utf16_never_splits_surrogate_pairs() {
        let text = format!("{}😀 سلام", "a".repeat(23));
        let units: Vec<u16> = text.encode_utf16().collect();
        let batches = batch_utf16(&units, BATCH);
        assert_eq!(batches[0].len(), 23);
        assert!(
            (0xD800..=0xDBFF).contains(&batches[1][0]) && (0xDC00..=0xDFFF).contains(&batches[1][1]),
            "surrogate pair must stay together at start of next batch"
        );
        let flat: Vec<u16> = batches.into_iter().flatten().copied().collect();
        assert_eq!(flat, units);
    }

    #[test]
    fn line_breaks_are_typed_as_carriage_returns() {
        let expected: Vec<u16> = "a\rb\rc".encode_utf16().collect();
        assert_eq!(text_units("a\r\nb\nc"), expected);
    }

    #[test]
    fn insert_empty_string_is_a_noop() {
        assert_eq!(insert("", 0), Ok(0));
    }
}
