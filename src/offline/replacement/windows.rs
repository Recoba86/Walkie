// SPDX-License-Identifier: GPL-3.0-or-later
use super::{Field, MAX_UNITS, inject};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Controls::{
    EM_GETLIMITTEXT, EM_GETPASSWORDCHAR, EM_GETSEL, EM_REPLACESEL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[path = "windows/automation.rs"]
mod automation;

pub(super) fn warmup() {
    automation::warmup();
}

pub(super) fn shutdown() {
    automation::shutdown();
}

#[derive(PartialEq)]
pub(super) struct Identity {
    window: isize,
    pid: u32,
    thread: u32,
    automation: Option<u64>,
}

pub(super) fn identity(target: &inject::Target) -> Option<Identity> {
    let hwnd = target.focus_hwnd as HWND;
    let mut name = [0u16; 64];
    let mut pid = 0;
    // The EDIT contract is meaningful only on a native edit child. A browser's
    // top-level HWND or a terminal can return plausible zeroes for all messages.
    unsafe {
        if hwnd.is_null() || IsWindowUnicode(hwnd) == 0 {
            return None;
        }
        let thread = GetWindowThreadProcessId(hwnd, &mut pid);
        if thread == 0 || pid == 0 || pid == std::process::id() {
            return None;
        }
        let n = GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32);
        let class = String::from_utf16_lossy(&name[..n as usize]).to_ascii_lowercase();
        // RichEdit paragraph markers do not always match WM_GETTEXT's
        // CRLF representation. Use UIA's actual selected range there.
        let automation = if class == "edit" {
            if GetWindowLongW(hwnd, GWL_STYLE) & ES_PASSWORD != 0 {
                return None;
            }
            None
        } else {
            Some(automation::identify(target)?)
        };
        Some(Identity {
            window: target.focus_hwnd,
            pid,
            thread,
            automation,
        })
    }
}

pub(super) fn same(original: &Identity, target: &inject::Target) -> bool {
    match original.automation {
        Some(token) => automation::current(token),
        None => identity(target).as_ref() == Some(original),
    }
}

// Only system messages below WM_USER. Windows marshals their buffers across
// processes. Never post raw pointers or use the private RichEdit messages.
fn send(id: &Identity, msg: u32, w: usize, l: isize) -> Option<usize> {
    let mut result = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            id.window as HWND,
            msg,
            w,
            l,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT | SMTO_BLOCK,
            60,
            &mut result,
        )
    };
    (ok != 0).then_some(result)
}

pub(super) fn read(id: &Identity) -> Option<Field> {
    if let Some(token) = id.automation {
        return automation::read(token);
    }
    // An app can set a masking character dynamically without creating an
    // ES_PASSWORD control. Check it before every read, including verification.
    if send(id, EM_GETPASSWORDCHAR, 0, 0)? != 0 {
        return None;
    }
    let n = send(id, WM_GETTEXTLENGTH, 0, 0)?;
    if n > MAX_UNITS {
        return None;
    }
    let mut value = vec![0u16; n + 1];
    let got = send(id, WM_GETTEXT, n + 1, value.as_mut_ptr() as isize)?;
    if got != n || send(id, WM_GETTEXTLENGTH, 0, 0)? != n {
        return None;
    }
    value.truncate(n);
    let packed = send(id, EM_GETSEL, 0, 0)?;
    let selection = (packed & 0xffff)..(packed >> 16);
    if selection.start > selection.end || selection.end > n {
        return None;
    }
    let text = String::from_utf16(value.get(selection.clone())?).ok()?;
    let editable = unsafe { GetWindowLongW(id.window as HWND, GWL_STYLE) }
        & (ES_READONLY | ES_NUMBER | ES_UPPERCASE | ES_LOWERCASE)
        == 0;
    Some(Field {
        text,
        remaining: n - selection.len(),
        range: editable.then_some(selection),
    })
}

pub(super) fn writable(id: &Identity, length: usize) -> bool {
    if let Some(token) = id.automation {
        return automation::current(token);
    }
    send(id, EM_GETLIMITTEXT, 0, 0).is_some_and(|limit| length <= limit)
}

pub(super) fn write(id: &Identity, expected: &str, text: &str) -> Option<()> {
    if let Some(token) = id.automation {
        return automation::write(token, expected, text);
    }
    let value: Vec<_> = text.encode_utf16().chain([0]).collect();
    send(id, EM_REPLACESEL, 1, value.as_ptr() as isize).map(drop)
}

// Exercise the actual EDIT protocol without focusing a window, touching the
// system clipboard or emitting a single keyboard event.
#[test]
fn native_edit_changes_only_the_verified_range_and_supports_undo() {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::Controls::{
        EM_SETPASSWORDCHAR, EM_SETREADONLY, EM_SETSEL, EM_UNDO,
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            wide("A🙂 hello !").as_ptr(),
            WS_POPUP | ES_AUTOHSCROLL as u32,
            0,
            0,
            400,
            40,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    };
    assert!(!hwnd.is_null());
    let id = Identity {
        window: hwnd as isize,
        pid: std::process::id(),
        thread: 0,
        automation: None,
    };
    assert!(writable(&id, 12));
    send(&id, EM_SETSEL, 4, 10).unwrap();
    let hello = read(&id).unwrap();
    assert_eq!(hello.text, "hello ");
    assert_eq!(hello.range, Some(4..10));
    send(&id, EM_SETREADONLY, 1, 0).unwrap();
    let readonly = read(&id).unwrap();
    assert_eq!(readonly.text, "hello ");
    assert!(readonly.range.is_none());
    send(&id, EM_SETREADONLY, 0, 0).unwrap();
    write(&id, "hello ", "سلام ").unwrap();
    assert_eq!(read(&id).unwrap().range, Some(9..9));
    send(&id, EM_SETSEL, 0, -1).unwrap();
    assert_eq!(read(&id).unwrap().text, "A🙂 سلام !");
    send(&id, EM_UNDO, 0, 0).unwrap();
    send(&id, EM_SETSEL, 0, -1).unwrap();
    assert_eq!(read(&id).unwrap().text, "A🙂 hello !");
    send(&id, EM_SETPASSWORDCHAR, b'*' as usize, 0).unwrap();
    assert!(read(&id).is_none());
    unsafe {
        DestroyWindow(hwnd);
    }
}
