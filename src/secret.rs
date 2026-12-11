// SPDX-License-Identifier: GPL-3.0-or-later
//
// Secure per-user API key storage for optional Custom AI Polish.
//
// Invariants:
// - API keys are NEVER written into `config.json`, never logged, and never
//   exposed via `Debug`.
// - Windows: stored encrypted in Windows Credential Manager (`CredWriteW` /
//   `CredReadW` / `CredDeleteW`) under `Walkie:ai_api_key-<scope>` with
//   `CRED_PERSIST_LOCAL_MACHINE` (per-user vault, non-roaming).
// - macOS / Unix: stored in a dedicated owner-only (`0600`) file inside the
//   non-roaming local data directory (`.ai_api_key-<scope>`), created atomically with
//   `create_new(true)` + `mode(0o600)` + `set_permissions(0o600)`. Using a
//   separate `0600` file avoids macOS Keychain ACL prompts on ad-hoc signed
//   builds while keeping `config.json` strictly secret-free.

use std::sync::Mutex;
use crate::ai_polish::{AiPolishConfig, normalize_chat_url};

fn scope(config: &AiPolishConfig) -> String {
    let identity = format!("{:?}:{}", config.provider, normalize_chat_url(&config.endpoint));
    format!("-{}", crate::langs::sha256_hex(identity.as_bytes()))
}

static SECRET_LOCK: Mutex<()> = Mutex::new(());

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
        CredReadW, CredWriteW,
    };

    const TARGET: &str = "Walkie:ai_api_key";

    fn wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn save(scope: &str, key: &str) -> Result<(), String> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return clear(scope);
        }
        let mut target = wide_nul(&format!("{TARGET}{scope}"));
        let mut user = wide_nul("walkie-ai");
        let mut bytes = trimmed.as_bytes().to_vec();
        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            Comment: std::ptr::null_mut(),
            LastWritten: unsafe { std::mem::zeroed() },
            CredentialBlobSize: bytes.len() as u32,
            CredentialBlob: bytes.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: std::ptr::null_mut(),
            UserName: user.as_mut_ptr(),
        };
        let ok = unsafe { CredWriteW(&cred, 0) };
        if ok == 0 {
            Err(String::from("could not save API key to Windows Credential Manager"))
        } else {
            Ok(())
        }
    }

    pub fn load(scope: &str) -> Option<String> {
        let target = wide_nul(&format!("{TARGET}{scope}"));
        let mut ptr: *mut CREDENTIALW = std::ptr::null_mut();
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) };
        if ok == 0 || ptr.is_null() {
            return None;
        }
        let res = unsafe {
            let c = &*ptr;
            if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
                None
            } else {
                let slice =
                    std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
                std::str::from_utf8(slice).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
            }
        };
        unsafe { CredFree(ptr.cast()) };
        res
    }

    pub fn clear(scope: &str) -> Result<(), String> {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
        let target = wide_nul(&format!("{TARGET}{scope}"));
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 {
            let code = unsafe { GetLastError() };
            if code != ERROR_NOT_FOUND {
                return Err(format!("Could not delete Windows credential (error {code})"));
            }
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use std::fs;
    use std::io::Write;
    use std::path::PathBuf;

    use crate::config;

    fn key_path(scope: &str) -> PathBuf {
        config::local_data_dir().join(format!(".ai_api_key{scope}"))
    }

    pub fn save(scope: &str, key: &str) -> Result<(), String> {
        save_to(&key_path(scope), key)
    }

    pub fn save_to(path: &std::path::Path, key: &str) -> Result<(), String> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return clear_at(path);
        }
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            fs::create_dir_all(dir)
                .map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        }
        let tmp = path.with_extension("tmp");
        let _ = fs::remove_file(&tmp);
        {
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut f = opts.open(&tmp).map_err(|e| format!("create secret file: {e}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
            }
            f.write_all(trimmed.as_bytes()).map_err(|e| format!("write secret file: {e}"))?;
            f.sync_all().map_err(|e| format!("sync secret file: {e}"))?;
        }
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("replace secret file: {e}"));
        }
        Ok(())
    }

    pub fn load(scope: &str) -> Option<String> {
        load_from(&key_path(scope))
    }

    pub fn load_from(path: &std::path::Path) -> Option<String> {
        fs::read_to_string(path)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }

    pub fn clear(scope: &str) -> Result<(), String> {
        clear_at(&key_path(scope))
    }

    pub fn clear_at(path: &std::path::Path) -> Result<(), String> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("could not remove secret file: {e}")),
        }
    }
}

/// Sanitize a user-supplied API key by stripping surrounding whitespace and
/// rejecting CR/LF or ASCII control characters (prevents HTTP header injection).
fn sanitize_key(key: &str) -> Result<String, String> {
    let trimmed = key.trim();
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(String::from("API key contains invalid control characters or newlines"));
    }
    Ok(trimmed.to_owned())
}

/// Save a user-supplied AI API key securely outside `config.json`.
/// Passing an empty/whitespace key clears any previously saved key.
pub fn save_ai_api_key(config: &AiPolishConfig, key: &str) -> Result<(), String> {
    let clean = sanitize_key(key)?;
    let _g = SECRET_LOCK.lock().map_err(|_| String::from("secret lock poisoned"))?;
    imp::save(&scope(config), &clean)
}

/// Load the saved AI API key, if one exists.
pub fn load_ai_api_key(config: &AiPolishConfig) -> Option<String> {
    let _g = SECRET_LOCK.lock().ok()?;
    imp::load(&scope(config)).filter(|k| !k.bytes().any(|b| b < 0x20 || b == 0x7f))
}

/// Remove any saved AI API key.
pub fn clear_ai_api_key(config: &AiPolishConfig) -> Result<(), String> {
    let _g = SECRET_LOCK.lock().map_err(|_| String::from("secret lock poisoned"))?;
    imp::clear(&scope(config))?;
    imp::clear("")
}

/// Returns true if an API key is currently stored in the local secure store.
pub fn has_ai_api_key(config: &AiPolishConfig) -> bool {
    load_ai_api_key(config).is_some()
}

#[cfg(test)]
mod tests {

    #[test]
    fn credential_scope_includes_provider_host_port_and_path() {
        use crate::ai_polish::{AiPolishConfig, AiProvider};
        let mut config = AiPolishConfig::default();
        let original = super::scope(&config);
        config.endpoint = "http://127.0.0.1:11434/v1/".into();
        assert_eq!(original, super::scope(&config));
        for endpoint in ["http://127.0.0.1:1234/v1", "http://localhost:11434/v1", "http://127.0.0.1:11434/other"] {
            config.endpoint = endpoint.into();
            assert_ne!(original, super::scope(&config));
        }
        config = AiPolishConfig { provider: AiProvider::OpenAiCompat, ..Default::default() };
        assert_ne!(original, super::scope(&config));
    }

    #[cfg(unix)]
    #[test]
    fn secret_file_is_0600_round_trips_and_clears() {
        use super::imp;
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("walkie-secret-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join(".ai_api_key");
        imp::save_to(&path, "sk-test-12345").expect("save");
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(imp::load_from(&path).as_deref(), Some("sk-test-12345"));
        imp::clear_at(&path).expect("clear");
        assert!(imp::load_from(&path).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_key_rejects_crlf_and_control_chars() {
        assert!(super::sanitize_key("sk-live-123").is_ok());
        assert!(super::sanitize_key("  sk-live-123  ").unwrap() == "sk-live-123");
        assert!(super::sanitize_key("sk-bad\r\nX-Injected: 1").is_err());
        assert!(super::sanitize_key("sk-bad\nline2").is_err());
    }
}
