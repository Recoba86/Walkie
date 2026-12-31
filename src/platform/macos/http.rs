// SPDX-License-Identifier: GPL-3.0-or-later
//
// macOS HTTPS model download transport using `ureq` with native TLS
// (macOS Security.framework / Keychain trust store), hard size bounds,
// Content-Length truncation checking, and throttled progress callbacks.

use std::io::Read;
use std::time::{Duration, Instant};

use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::langs::MAX_DOWNLOAD_BYTES;

pub fn http_get(url: &str, progress: &mut dyn FnMut(u64, u64)) -> Result<Vec<u8>, String> {
    http_get_cancellable(url, progress, &std::sync::atomic::AtomicBool::new(false))
}

pub(crate) fn http_get_cancellable(
    url: &str,
    progress: &mut dyn FnMut(u64, u64),
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Vec<u8>, String> {
    if !url.starts_with("https://") {
        return Err(format!("only https is fetched, not {url}"));
    }

    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    let config = Agent::config_builder()
        .tls_config(tls)
        // A pack is 30-40 MB: what must be bounded is a connection that stopped
        // delivering, not how long a slow one takes. `timeout_recv_body` would be a
        // budget for the whole body.
        .timeout_global(Some(Duration::from_secs(60 * 60)))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .user_agent(concat!("Walkie/", env!("CARGO_PKG_VERSION")))
        .build();
    let agent: Agent = config.into();

    let mut response = agent
        .get(url)
        .call()
        .map_err(|e| format!("could not download {url}: {e}"))?;

    let status = response.status().as_u16();
    if status != 200 {
        return Err(format!("{url} answered {status}"));
    }

    let total: u64 = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);

    if total > MAX_DOWNLOAD_BYTES as u64 {
        return Err(format!("{url} reported size {total} bytes, exceeding limit"));
    }

    let mut body = Vec::with_capacity((total as usize).min(4 * 1024 * 1024));
    let mut reader = response.body_mut().as_reader();
    let mut buf = vec![0u8; 64 * 1024];
    let mut last_report = Instant::now()
        .checked_sub(Duration::from_secs(1))
        .unwrap_or_else(Instant::now);

    loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("Download cancelled".into());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("could not read the download: {e}"))?;
        if n == 0 {
            break;
        }
        if body.len().saturating_add(n) > MAX_DOWNLOAD_BYTES {
            return Err(format!(
                "{url} exceeded maximum download size ({MAX_DOWNLOAD_BYTES} bytes)"
            ));
        }
        body.extend_from_slice(&buf[..n]);
        if last_report.elapsed() >= Duration::from_millis(100)
            || (total > 0 && body.len() as u64 >= total)
        {
            last_report = Instant::now();
            progress(body.len() as u64, total);
        }
    }

    if body.is_empty() {
        return Err(format!("{url} sent nothing"));
    }
    if total > 0 && body.len() as u64 != total {
        return Err(format!(
            "{url} ended early (received {} of {total} bytes)",
            body.len()
        ));
    }
    progress(body.len() as u64, total);
    Ok(body)
}
