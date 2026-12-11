// SPDX-License-Identifier: GPL-3.0-or-later
//
// Text insertion: `SendInput` with `KEYEVENTF_UNICODE`, one INPUT pair per UTF-16
// code unit, exactly as §9.2 specifies.
//
// Unicode injection is chosen because it is what a keyboard would produce: the
// target application lays out Persian, English and mixed text with its own bidi
// engine, and the clipboard is never touched (so a transcript never reaches
// Windows clipboard history). Surrogate pairs are kept intact in the same batch
// so supplementary Unicode characters are never split across `SendInput` calls.

use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, HWND};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    SendInput,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// Units per `SendInput` call. Slow message pumps drop characters typed faster
/// than about 1 ms apart, so batches are small and separated by a sleep.
const BATCH: usize = 24;
/// Pause between batches, and after the last one before returning.
const BATCH_PAUSE: Duration = Duration::from_millis(1);
/// Maximum time to wait for chord modifier keys to be physically released so
/// `SendInput` does not trigger shortcuts in the target app.
const MODIFIER_WAIT: Duration = Duration::from_millis(200);

const MODIFIER_VKS: &[i32] = &[
    0x10, // VK_SHIFT
    0xA0, // VK_LSHIFT
    0xA1, // VK_RSHIFT
    0x11, // VK_CONTROL
    0xA2, // VK_LCONTROL
    0xA3, // VK_RCONTROL
    0x12, // VK_MENU
    0xA4, // VK_LMENU
    0xA5, // VK_RMENU
    0x5B, // VK_LWIN
    0x5C, // VK_RWIN
];

struct OwnedHandle(HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// The window that has focus right now, as a raw handle.
pub fn foreground() -> isize {
    // SAFETY: no arguments, returns a borrowed handle value.
    unsafe { GetForegroundWindow() as isize }
}

/// Wait briefly for held modifier keys from the PTT chord to release so
/// `KEYEVENTF_UNICODE` keystrokes do not collide with `Ctrl`/`Alt`/`Win`.
fn wait_modifiers_clear(max_wait: Duration) {
    let deadline = Instant::now() + max_wait;
    while Instant::now() < deadline {
        let any_down = MODIFIER_VKS
            .iter()
            .any(|&vk| (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0);
        if !any_down {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Read a process token's integrity-level RID (e.g. Medium = 0x2000, High = 0x3000).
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

/// Best-effort UIPI check: returns `true` only when the foreground window's
/// process clearly runs at a higher integrity level than Walkie (e.g. Admin),
/// where Windows silently drops `SendInput`.
fn target_is_elevated_above_us(hwnd: isize) -> bool {
    let Some(self_rid) = token_integrity_rid(unsafe { GetCurrentProcess() }) else {
        return false;
    };
    let mut pid: u32 = 0;
    unsafe { GetWindowThreadProcessId(hwnd as HWND, &mut pid) };
    if pid == 0 {
        return false;
    }
    let proc_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if proc_handle.is_null() {
        return false;
    }
    let proc_handle = OwnedHandle(proc_handle);
    match token_integrity_rid(proc_handle.0) {
        Some(target_rid) => target_rid > self_rid,
        None => false,
    }
}

/// Split UTF-16 code units into batches of at most `max_batch`, never separating
/// a high surrogate (`0xD800..=0xDBFF`) from its trailing low surrogate (`0xDC00..=0xDFFF`).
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

/// One `INPUT` pair: press then release, no virtual key, the code unit in `wScan`.
fn unit(value: u16, keyup: bool) -> INPUT {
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

/// Type `text` into whatever window has focus, but only if it is still `expect`.
///
/// Returns the number of UTF-16 units sent. An error means nothing (or only part)
/// was typed because focus moved, no window had focus, or the target window is
/// elevated above Walkie (UIPI).
pub fn insert(text: &str, expect: isize) -> Result<usize, String> {
    if text.is_empty() {
        return Ok(0);
    }

    wait_modifiers_clear(MODIFIER_WAIT);

    let now = foreground();
    if now == 0 {
        return Err(String::from("no window currently has focus — not typing"));
    }
    if expect != 0 && now != expect {
        return Err(format!(
            "the focused window changed while decoding (was 0x{expect:x}, now 0x{now:x}) — \
             not typing into a different application"
        ));
    }
    if target_is_elevated_above_us(now) {
        return Err(String::from(
            "the focused window is running as Administrator, which blocks Walkie from typing into it",
        ));
    }

    let units: Vec<u16> = text.encode_utf16().collect();
    let mut sent = 0usize;
    for chunk in batch_utf16(&units, BATCH) {
        let current = foreground();
        if current == 0 || (expect != 0 && current != expect) || current != now {
            return Err(format!(
                "the focused window changed mid-typing after {sent} unit(s) — stopped"
            ));
        }
        let mut inputs: Vec<INPUT> = Vec::with_capacity(chunk.len() * 2);
        for &value in chunk {
            inputs.push(unit(value, false));
            inputs.push(unit(value, true));
        }
        // SAFETY: `inputs` is a valid, correctly sized INPUT array for the call.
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

    // Give the target's message pump a moment with the last keystroke.
    thread::sleep(Duration::from_millis(20));
    Ok(sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_utf16_never_splits_surrogate_pairs() {
        // 23 ASCII units + 1 emoji (2 UTF-16 code units at indices 23..25) + trailing text.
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
    fn insert_empty_string_is_a_noop() {
        assert_eq!(insert("", 0), Ok(0));
    }
}
