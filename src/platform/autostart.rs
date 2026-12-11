// SPDX-License-Identifier: GPL-3.0-or-later
//
// "Start with Windows": one value under
// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (§10.1).
//
// HKCU means no admin prompt and no service, the value is a single string a user
// can inspect and delete, and reading it back is what the settings toggle shows —
// the registry is the source of truth, not the config file, because another tool
// can remove the value behind our back.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "Walkie";

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

fn open(sam: u32) -> Option<HKEY> {
    let key = wide(RUN_KEY);
    let mut handle: HKEY = std::ptr::null_mut();
    let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, sam, &mut handle) };
    if status == 0 { Some(handle) } else { None }
}

/// Is the value present? Presence is what the toggle reports, not its contents.
pub fn is_enabled() -> bool {
    let Some(handle) = open(KEY_QUERY_VALUE) else {
        return false;
    };
    let name = wide(VALUE);
    let mut size: u32 = 0;
    let status = unsafe {
        RegQueryValueExW(
            handle,
            name.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    unsafe { RegCloseKey(handle) };
    status == 0
}

/// The command the Run value holds: the current executable, quoted so a path with
/// spaces still resolves, plus `--background` so login starts in the tray.
pub fn command() -> Result<String, String> {
    let path = std::env::current_exe()
        .map_err(|e| format!("could not locate the Walkie executable: {e}"))?;
    Ok(format!("\"{}\" --background", path.display()))
}

/// Create or remove the value, then read it back so the caller reports what the
/// registry actually contains.
pub fn set(enabled: bool) -> Result<bool, String> {
    let key = wide(RUN_KEY);
    let mut handle: HKEY = std::ptr::null_mut();
    if enabled {
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE | KEY_QUERY_VALUE,
                std::ptr::null(),
                &mut handle,
                std::ptr::null_mut(),
            )
        };
        if status != 0 {
            return Err(format!("could not open/create HKCU\\{RUN_KEY} (error {status})"));
        }
    } else {
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                0,
                KEY_SET_VALUE | KEY_QUERY_VALUE,
                &mut handle,
            )
        };
        if status == 2 {
            // Run key does not exist yet, so autostart is already off.
            return Ok(false);
        }
        if status != 0 {
            return Err(format!("could not open HKCU\\{RUN_KEY} (error {status})"));
        }
    }

    let name = wide(VALUE);
    let result = if enabled {
        let cmd = match command() {
            Ok(c) => c,
            Err(e) => {
                unsafe { RegCloseKey(handle) };
                return Err(e);
            }
        };
        let data = wide(&cmd);
        let bytes = (data.len() * std::mem::size_of::<u16>()) as u32;
        let status = unsafe {
            RegSetValueExW(
                handle,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                bytes,
            )
        };
        if status == 0 {
            Ok(())
        } else {
            Err(format!("RegSetValueEx failed (error {status})"))
        }
    } else {
        let status = unsafe { RegDeleteValueW(handle, name.as_ptr()) };
        // Deleting a value that is not there is success, not an error.
        if status == 0 || status == 2 {
            Ok(())
        } else {
            Err(format!("RegDeleteValue failed (error {status})"))
        }
    };
    unsafe { RegCloseKey(handle) };
    result.map(|()| is_enabled())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_quotes_exe_and_passes_background() {
        let cmd = command().expect("current_exe resolves");
        assert!(cmd.starts_with('"'));
        assert!(cmd.ends_with("\" --background"), "unexpected autostart command: {cmd}");
    }
}
