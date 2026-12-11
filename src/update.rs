// SPDX-License-Identifier: GPL-3.0-or-later
//
// On-demand GitHub Releases version check (never runs automatically on startup;
// only triggered when the user clicks "Check for Updates").

use std::cmp::Ordering;

pub const RELEASES_API_URL: &str = "https://api.github.com/repos/Recoba86/Walkie/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/Recoba86/Walkie/releases/latest";
const MAX_META_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheck {
    UpToDate { current: String },
    Available { current: String, latest: String, url: String },
}

pub fn parse_semver(tag: &str) -> Option<(u64, u64, u64)> {
    let clean = tag.trim().trim_start_matches('v').trim_start_matches('V');
    let core = clean.split('-').next().unwrap_or(clean);
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer(latest_tag: &str, current_version: &str) -> bool {
    match (parse_semver(latest_tag), parse_semver(current_version)) {
        (Some(l), Some(c)) => l.cmp(&c) == Ordering::Greater,
        _ => false,
    }
}

pub fn check_latest() -> Result<UpdateCheck, String> {
    let current = env!("CARGO_PKG_VERSION").to_owned();
    let bytes = fetch_metadata_json(RELEASES_API_URL)?;
    let val: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("invalid GitHub release JSON: {e}"))?;
    let latest = val
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| String::from("GitHub release metadata missing tag_name"))?
        .to_owned();
    let url = val
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or(RELEASES_PAGE_URL)
        .to_owned();
    if is_newer(&latest, &current) {
        Ok(UpdateCheck::Available { current, latest, url })
    } else {
        Ok(UpdateCheck::UpToDate { current })
    }
}

#[cfg(target_os = "macos")]
fn fetch_metadata_json(url: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    use std::time::Duration;
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();

    let resp = agent
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", concat!("Walkie/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|e| format!("could not reach GitHub Releases: {e}"))?;
    let mut out = Vec::new();
    resp.into_body()
        .into_reader()
        .take((MAX_META_BYTES + 1) as u64)
        .read_to_end(&mut out)
        .map_err(|e| format!("could not read release metadata: {e}"))?;
    if out.len() > MAX_META_BYTES {
        return Err(String::from("release metadata exceeded 64 KiB cap"));
    }
    Ok(out)
}

#[cfg(windows)]
fn fetch_metadata_json(url: &str) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect,
        WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders,
        WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    struct Handle(*mut core::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { WinHttpCloseHandle(self.0) };
            }
        }
    }

    let rest = url.strip_prefix("https://").ok_or_else(|| String::from("expected https URL"))?;
    let (host, path) = rest.split_once('/').ok_or_else(|| String::from("malformed URL"))?;
    let path = format!("/{path}");

    let agent = wide(concat!("Walkie/", env!("CARGO_PKG_VERSION")));
    let session = Handle(unsafe {
        WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    });
    if session.0.is_null() {
        return Err(String::from("WinHttpOpen failed"));
    }
    unsafe { WinHttpSetTimeouts(session.0, 5000, 5000, 5000, 10_000) };
    let host_w = wide(host);
    let conn = Handle(unsafe { WinHttpConnect(session.0, host_w.as_ptr(), 443, 0) });
    if conn.0.is_null() {
        return Err(String::from("WinHttpConnect failed"));
    }
    let verb = wide("GET");
    let path_w = wide(&path);
    let req = Handle(unsafe {
        WinHttpOpenRequest(
            conn.0,
            verb.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    });
    if req.0.is_null() {
        return Err(String::from("WinHttpOpenRequest failed"));
    }
    let hdr = wide("Accept: application/vnd.github+json\r\n");
    unsafe {
        WinHttpAddRequestHeaders(req.0, hdr.as_ptr(), (hdr.len() - 1) as u32, 0x2000_0000);
    }
    if unsafe { WinHttpSendRequest(req.0, std::ptr::null(), 0, std::ptr::null_mut(), 0, 0, 0) } == 0
        || unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) } == 0
    {
        return Err(String::from("could not reach GitHub Releases"));
    }
    let mut status: u32 = 0;
    let mut slen = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            (&mut status as *mut u32).cast(),
            &mut slen,
            std::ptr::null_mut(),
        );
    }
    if !(200..300).contains(&status) {
        return Err(format!("GitHub API returned HTTP {status}"));
    }
    let mut out = Vec::new();
    loop {
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(req.0, &mut avail) } == 0 || avail == 0 {
            break;
        }
        let take = (avail as usize).min(8192);
        let start = out.len();
        if start + take > MAX_META_BYTES {
            return Err(String::from("release metadata exceeded 64 KiB cap"));
        }
        out.resize(start + take, 0);
        let mut read: u32 = 0;
        if unsafe { WinHttpReadData(req.0, out[start..].as_mut_ptr().cast(), take as u32, &mut read) } == 0 {
            return Err(String::from("WinHttpReadData failed"));
        }
        out.truncate(start + read as usize);
        if read == 0 {
            break;
        }
    }
    Ok(out)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn fetch_metadata_json(_url: &str) -> Result<Vec<u8>, String> {
    Err(String::from("update checks are supported on macOS and Windows"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_prerelease() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("v0.2.0", "0.2.0"));
        assert!(!is_newer("v0.1.0", "0.2.0"));
        assert!(!is_newer("invalid", "0.2.0"));
    }
}
