// SPDX-License-Identifier: GPL-3.0-or-later
//
// Optional, strictly opt-in AI text polish (local Ollama or user's own
// OpenAI-compatible HTTPS endpoint).
//
// Security & latency invariants:
// - Default OFF (`enabled = false`); zero plaintext API keys stored in config
//   (`api_key_env` names an environment variable only).
// - Endpoint policy validated against resolved IP addresses right before
//   connecting:
//   * `Ollama`: `http://` to loopback IPs (`127.0.0.1` / `::1`) only; proxies
//     and HTTP redirects disabled.
//   * `OpenAiCompat`: `https://` only; loopback, private, link-local,
//     unspecified, and multicast resolved IPs rejected; HTTP redirects disabled.
// - Hard 64 KiB response cap, max 1 in-flight worker (prevents thread pile-up
//   on repeated timeouts), 3.5 s transport + wall-clock deadline, session ID
//   freshness guard, and silent fallback to offline `Clean` on any failure.

use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::polish::{AppCategory, WritingStyle};

const AI_TIMEOUT: Duration = Duration::from_millis(3500);
const TEST_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

static IN_FLIGHT: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AiProvider {
    #[default]
    Ollama,
    OpenAiCompat,
}

pub struct AiPreset {
    pub label: &'static str,
    pub provider: AiProvider,
    pub base_url: &'static str,
    pub model: &'static str,
}

/// Optional quick-fill presets for the Custom AI Polish UI; users can freely
/// edit or enter any custom OpenAI-compatible Base URL, Model, and API Key.
pub const AI_PRESETS: &[AiPreset] = &[
    AiPreset {
        label: "OpenAI",
        provider: AiProvider::OpenAiCompat,
        base_url: "https://api.openai.com/v1",
        model: "gpt-4o-mini",
    },
    AiPreset {
        label: "OpenRouter",
        provider: AiProvider::OpenAiCompat,
        base_url: "https://openrouter.ai/api/v1",
        model: "openai/gpt-4o-mini",
    },
    AiPreset {
        label: "DeepSeek",
        provider: AiProvider::OpenAiCompat,
        base_url: "https://api.deepseek.com/v1",
        model: "deepseek-chat",
    },
    AiPreset {
        label: "Groq",
        provider: AiProvider::OpenAiCompat,
        base_url: "https://api.groq.com/openai/v1",
        model: "llama-3.3-70b-versatile",
    },
    AiPreset {
        label: "Ollama (Local)",
        provider: AiProvider::Ollama,
        base_url: "http://127.0.0.1:11434/v1",
        model: "qwen2.5:3b",
    },
    AiPreset {
        label: "LM Studio (Local)",
        provider: AiProvider::Ollama,
        base_url: "http://127.0.0.1:1234/v1",
        model: "local-model",
    },
];

impl AiProvider {
    pub fn label(self) -> &'static str {
        match self {
            AiProvider::Ollama => "Local Server (Ollama / LM Studio / 127.0.0.1)",
            AiProvider::OpenAiCompat => "Custom OpenAI-Compatible API (HTTPS)",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiPolishConfig {
    pub enabled: bool,
    pub provider: AiProvider,
    pub endpoint: String,
    pub model: String,
    /// Name of an environment variable holding the Bearer token (never a raw key).
    pub api_key_env: String,
    /// When true, also run AI polish for `Clean` style (otherwise only `Formal`).
    pub enhance_clean: bool,
}

impl AiPolishConfig {
    pub fn discard_inherited_env(&mut self, previous: &Self) {
        if self.api_key_env == previous.api_key_env
            && (self.provider != previous.provider
                || normalize_chat_url(&self.endpoint) != normalize_chat_url(&previous.endpoint))
        {
            self.api_key_env.clear();
        }
    }
}

impl Default for AiPolishConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: AiProvider::Ollama,
            endpoint: String::from("http://127.0.0.1:11434/v1/chat/completions"),
            model: String::from("qwen2.5:3b"),
            api_key_env: String::new(),
            enhance_clean: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ValidatedEndpoint {
    pub url: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub is_https: bool,
    pub is_loopback_only: bool,
    pub addrs: Vec<SocketAddr>,
}

fn is_forbidden_remote_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                // CGNAT 100.64.0.0/10
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                // Unique local fc00::/7
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                // Link-local fe80::/10
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// Normalize either a Base URL (`https://api.openai.com/v1`,
/// `https://openrouter.ai/api/v1/`, `https://api.deepseek.com`,
/// `http://127.0.0.1:11434`, `http://127.0.0.1:1234/v1`) or a full chat
/// completions URL into the final `/chat/completions` URL.
pub fn normalize_chat_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.ends_with("/chat/completions") {
        return trimmed.to_owned();
    }
    let after_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"));
    let Some(rest) = after_scheme else {
        return trimmed.to_owned();
    };
    if let Some(slash_idx) = rest.find('/') {
        let path = &rest[slash_idx..];
        if path.is_empty() || path == "/" {
            format!("{trimmed}/v1/chat/completions")
        } else {
            format!("{trimmed}/chat/completions")
        }
    } else {
        format!("{trimmed}/v1/chat/completions")
    }
}

/// Validate endpoint syntax and resolve DNS to enforce SSRF/loopback rules.
pub fn validate_endpoint(cfg: &AiPolishConfig) -> Result<ValidatedEndpoint, String> {
    let normalized = normalize_chat_url(&cfg.endpoint);
    let url = normalized.as_str();
    if url.is_empty() {
        return Err(String::from("AI Base URL is empty"));
    }
    let (is_https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(String::from("AI endpoint must start with http:// or https://"));
    };

    match cfg.provider {
        AiProvider::Ollama if is_https => {
            return Err(String::from("Ollama loopback mode expects http://127.0.0.1:11434/..."));
        }
        AiProvider::OpenAiCompat if !is_https => {
            return Err(String::from("Remote OpenAI-compatible endpoints must use https://"));
        }
        _ => {}
    }

    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/v1/chat/completions"),
    };
    if authority.contains('@') || authority.is_empty() {
        return Err(String::from("Invalid authority in AI endpoint URL"));
    }
    let (host, port) = if authority.starts_with('[') {
        let end = authority.find(']').ok_or_else(|| String::from("Malformed IPv6 host"))?;
        let h = &authority[1..end];
        let p = if let Some(port_s) = authority[end + 1..].strip_prefix(':') {
            port_s.parse::<u16>().map_err(|_| String::from("Invalid port"))?
        } else if is_https {
            443
        } else {
            80
        };
        (h.to_owned(), p)
    } else if let Some((h, port_s)) = authority.rsplit_once(':') {
        let p = port_s.parse::<u16>().map_err(|_| String::from("Invalid port"))?;
        (h.to_owned(), p)
    } else {
        (authority.to_owned(), if is_https { 443 } else { 80 })
    };

    let addrs: Vec<_> = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("Could not resolve AI endpoint host {host:?}: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("AI endpoint host {host:?} resolved to no IP addresses"));
    }

    match cfg.provider {
        AiProvider::Ollama => {
            if !addrs.iter().all(|a| a.ip().is_loopback()) {
                return Err(String::from(
                    "Ollama endpoint must resolve exclusively to a loopback address (127.0.0.1 / ::1)",
                ));
            }
        }
        AiProvider::OpenAiCompat => {
            if addrs.iter().any(|a| is_forbidden_remote_ip(a.ip())) {
                return Err(String::from(
                    "Remote AI endpoint resolved to a private, loopback, or link-local IP address",
                ));
            }
        }
    }

    Ok(ValidatedEndpoint {
        url: url.to_owned(),
        host,
        port,
        path: path.to_owned(),
        is_https,
        is_loopback_only: cfg.provider == AiProvider::Ollama,
        addrs,
    })
}

/// Whether AI polish should run for the given `style` under `cfg`.
pub fn should_run(cfg: &AiPolishConfig, style: WritingStyle) -> bool {
    if !cfg.enabled || cfg.model.trim().is_empty() {
        return false;
    }
    match style {
        WritingStyle::Formal => true,
        WritingStyle::Clean => cfg.enhance_clean,
        WritingStyle::AsSpoken => false,
    }
}

/// Run AI polish under a single in-flight concurrency guard and a strict 3.5 s
/// wall-clock deadline. Returns `Ok(polished)` or `Err(reason)` so the caller
/// can silently keep the offline `Clean` result.
pub fn polish_bounded(
    session_id: u64,
    offline_clean: &str,
    style: WritingStyle,
    category: AppCategory,
    cfg: &AiPolishConfig,
) -> Result<String, String> {
    if !should_run(cfg, style) || offline_clean.trim().is_empty() {
        return Err(String::from("AI polish not applicable"));
    }
    if IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(String::from("previous AI request still unwinding — skipped"));
    }

    let cfg_owned = cfg.clone();
    let bearer = resolve_api_key(cfg);
    let model = cfg.model.trim().to_owned();
    let input = offline_clean.to_owned();
    let deadline = std::time::Instant::now() + AI_TIMEOUT;
    let (tx, rx) = mpsc::channel::<(u64, Result<String, String>)>();

    // Run DNS resolution, IP validation, and HTTP strictly INSIDE the single
    // bounded worker under one shared wall-clock deadline so slow DNS can never
    // send text after the 3.5 s budget has already expired.
    let spawned = thread::Builder::new()
        .name(String::from("walkie-ai-polish"))
        .spawn(move || {
            let res = validate_endpoint(&cfg_owned).and_then(|endpoint| {
                let remaining = deadline
                    .checked_duration_since(std::time::Instant::now())
                    .filter(|d| *d >= Duration::from_millis(50))
                    .ok_or_else(|| String::from("AI polish timed out during DNS — request not sent"))?;
                execute_request(
                    &endpoint,
                    &model,
                    bearer.as_deref(),
                    &input,
                    style,
                    category,
                    remaining,
                )
            });
            IN_FLIGHT.store(false, Ordering::Release);
            let _ = tx.send((session_id, res));
        });

    if let Err(e) = spawned {
        IN_FLIGHT.store(false, Ordering::Release);
        return Err(format!("could not spawn AI worker: {e}"));
    }

    match rx.recv_timeout(AI_TIMEOUT) {
        Ok((sid, Ok(text))) if sid == session_id => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Err(String::from("AI returned empty text"))
            } else {
                Ok(trimmed.to_owned())
            }
        }
        Ok((_, Err(e))) => Err(e),
        Ok(_) => Err(String::from("stale AI response discarded")),
        Err(_) => Err(String::from("AI polish timed out (3.5 s) — used offline Clean")),
    }
}

fn sanitize_bearer(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    Some(trimmed.to_owned())
}

fn resolve_api_key(cfg: &AiPolishConfig) -> Option<String> {
    // Prefer the user's directly saved key from the OS secure store (0600 file
    // on macOS, Windows Credential Manager on Windows), falling back to an
    // optional environment variable name.
    if let Some(saved) = crate::secret::load_ai_api_key(cfg).and_then(|k| sanitize_bearer(&k)) {
        return Some(saved);
    }
    let var = cfg.api_key_env.trim().trim_start_matches('$');
    if var.is_empty() {
        return None;
    }
    std::env::var(var).ok().and_then(|v| sanitize_bearer(&v))
}

/// Interactive "Test Connection" helper called from the UI on a worker thread.
/// Validates the custom Base URL, resolves DNS, sends a tiny `"سلام"` test
/// prompt using `draft_api_key` (or the saved key / env var), and returns the
/// measured latency + sample output.
pub fn test_connection(
    cfg: &AiPolishConfig,
    draft_api_key: Option<&str>,
) -> Result<String, String> {
    if cfg.model.trim().is_empty() {
        return Err(String::from("Please enter a model name first (e.g. gpt-4o-mini or qwen2.5:3b)"));
    }
    if let Some(raw) = draft_api_key
        && !raw.trim().is_empty()
        && sanitize_bearer(raw).is_none()
    {
        return Err(String::from("API key contains invalid control characters or newlines"));
    }
    let started = std::time::Instant::now();
    let deadline = started + TEST_TIMEOUT;
    let endpoint = validate_endpoint(cfg)?;
    let bearer = match draft_api_key {
        Some(key) => sanitize_bearer(key),
        None => resolve_api_key(cfg),
    };
    let remaining = deadline
        .checked_duration_since(std::time::Instant::now())
        .filter(|d| *d >= Duration::from_millis(100))
        .ok_or_else(|| String::from("Timed out resolving AI endpoint host"))?;
    let reply = execute_request(
        &endpoint,
        cfg.model.trim(),
        bearer.as_deref(),
        "سلام",
        WritingStyle::Clean,
        AppCategory::Other,
        remaining,
    )?;
    let ms = started.elapsed().as_millis();
    let preview: String = reply.trim().chars().take(48).collect();
    Ok(format!("Connected ({ms} ms) — «{preview}»"))
}

fn build_request_body(
    model: &str,
    input: &str,
    style: WritingStyle,
    category: AppCategory,
) -> Result<String, String> {
    let style_hint = match style {
        WritingStyle::Formal => {
            "Rewrite into polished, polite formal Persian (or formal English if the input is English) suitable for professional email/documents. Preserve exact meaning."
        }
        _ => {
            "Lightly tidy punctuation, Persian half-spaces (ZWNJ), and write English proper nouns/technical terms in Latin script. Keep colloquial tone and exact meaning."
        }
    };
    let sys = format!(
        "You are a dictation text formatter for a {cat} app. {style_hint} Output ONLY the final formatted text with no quotes, explanations, or extra commentary.",
        cat = category.label()
    );
    let body = serde_json::json!({
        "model": model,
        "temperature": 0.1,
        "messages": [
            { "role": "system", "content": sys },
            { "role": "user", "content": input }
        ]
    });
    serde_json::to_string(&body).map_err(|e| format!("encode AI payload: {e}"))
}

fn parse_chat_completion(json_bytes: &[u8]) -> Result<String, String> {
    let val: serde_json::Value =
        serde_json::from_slice(json_bytes).map_err(|e| format!("invalid AI JSON: {e}"))?;
    val.get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|s| s.as_str())
        .map(str::to_owned)
        .ok_or_else(|| String::from("AI response missing choices[0].message.content"))
}

fn execute_request(
    ep: &ValidatedEndpoint,
    model: &str,
    bearer: Option<&str>,
    input: &str,
    style: WritingStyle,
    category: AppCategory,
    remaining: Duration,
) -> Result<String, String> {
    let body = build_request_body(model, input, style, category)?;
    let resp = post_json(ep, bearer, &body, remaining)?;
    parse_chat_completion(&resp)
}

#[cfg(target_os = "macos")]
#[derive(Debug)]
struct PinnedResolver(Vec<SocketAddr>);

#[cfg(target_os = "macos")]
impl ureq::unversioned::resolver::Resolver for PinnedResolver {
    fn resolve(
        &self,
        _uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        _timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let mut out = self.empty();
        for &addr in &self.0 {
            if out.try_push(addr).is_err() {
                break;
            }
        }
        if out.is_empty() {
            Err(ureq::Error::HostNotFound)
        } else {
            Ok(out)
        }
    }
}

#[cfg(target_os = "macos")]
fn post_json(
    ep: &ValidatedEndpoint,
    bearer: Option<&str>,
    body: &str,
    remaining: Duration,
) -> Result<Vec<u8>, String> {
    use std::io::Read;
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    use ureq::unversioned::transport::DefaultConnector;

    // Always disable environment proxies so connections strictly honor the
    // validated `PinnedResolver` SocketAddrs without rerouting.
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(remaining))
        .max_redirects(0)
        .proxy(None)
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build();
    // Bind directly to the validated SocketAddrs while keeping the original URI
    // hostname for TLS SNI and certificate verification (prevents DNS rebinding).
    let agent = ureq::Agent::with_parts(
        config,
        DefaultConnector::default(),
        PinnedResolver(ep.addrs.clone()),
    );

    let mut req = agent
        .post(&ep.url)
        .header("Content-Type", "application/json")
        .header("User-Agent", concat!("Walkie/", env!("CARGO_PKG_VERSION")));
    if let Some(tok) = bearer {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    let resp = req.send(body).map_err(|e| format!("AI request failed: {e}"))?;
    let mut out = Vec::new();
    resp.into_body()
        .into_reader()
        .take((MAX_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut out)
        .map_err(|e| format!("AI response read failed: {e}"))?;
    if out.len() > MAX_RESPONSE_BYTES {
        return Err(String::from("AI response exceeded 64 KiB cap"));
    }
    Ok(out)
}

#[cfg(windows)]
fn post_json(
    ep: &ValidatedEndpoint,
    bearer: Option<&str>,
    body: &str,
    remaining: Duration,
) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE,
        WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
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

    let agent = wide(concat!("Walkie/", env!("CARGO_PKG_VERSION")));
    let session = Handle(unsafe {
        WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_NO_PROXY, std::ptr::null(), std::ptr::null(), 0)
    });
    if session.0.is_null() {
        return Err(String::from("WinHttpOpen failed for AI polish"));
    }
    let deadline = std::time::Instant::now() + remaining;
    let total_ms = remaining.as_millis().min(10_000) as i32;
    if total_ms < 40 {
        return Err(String::from("AI polish budget exhausted before WinHTTP send"));
    }
    // Partition the remaining budget across all 4 WinHTTP stages so their SUM
    // is strictly <= `total_ms` (never exceeding the single wall-clock deadline).
    let q = total_ms / 4;
    let resolve_ms = q.max(1);
    let connect_ms = q.max(1);
    let send_ms = q.max(1);
    let recv_ms = (total_ms - resolve_ms - connect_ms - send_ms).max(1);
    if unsafe { WinHttpSetTimeouts(session.0, resolve_ms, connect_ms, send_ms, recv_ms) } == 0 {
        return Err(String::from("WinHttpSetTimeouts failed for AI polish"));
    }
    // For loopback Ollama HTTP, connect directly to the validated loopback IP
    // literal so no second DNS resolution can occur; for HTTPS remote APIs, pass
    // the validated hostname so WinHTTP verifies TLS SNI & certificate chain.
    let connect_host = if ep.is_loopback_only {
        ep.addrs
            .first()
            .map(|a| a.ip().to_string())
            .unwrap_or_else(|| ep.host.clone())
    } else {
        ep.host.clone()
    };
    let host_w = wide(&connect_host);
    let conn = Handle(unsafe { WinHttpConnect(session.0, host_w.as_ptr(), ep.port, 0) });
    if conn.0.is_null() {
        return Err(String::from("WinHttpConnect failed for AI polish"));
    }
    let verb = wide("POST");
    let path_w = wide(&ep.path);
    let flags = if ep.is_https { WINHTTP_FLAG_SECURE } else { 0 };
    let req = Handle(unsafe {
        WinHttpOpenRequest(
            conn.0,
            verb.as_ptr(),
            path_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        )
    });
    if req.0.is_null() {
        return Err(String::from("WinHttpOpenRequest failed for AI polish"));
    }
    let disable_redir: u32 = WINHTTP_DISABLE_REDIRECTS;
    unsafe {
        WinHttpSetOption(
            req.0,
            WINHTTP_OPTION_DISABLE_FEATURE,
            (&disable_redir as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }

    let mut hdrs = String::from("Content-Type: application/json\r\n");
    if let Some(tok) = bearer {
        hdrs.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    let hdrs_w = wide(&hdrs);
    unsafe {
        WinHttpAddRequestHeaders(req.0, hdrs_w.as_ptr(), (hdrs_w.len() - 1) as u32, 0x2000_0000);
    }

    let bytes = body.as_bytes();
    let ok = unsafe {
        WinHttpSendRequest(
            req.0,
            std::ptr::null(),
            0,
            bytes.as_ptr() as *mut core::ffi::c_void,
            bytes.len() as u32,
            bytes.len() as u32,
            0,
        )
    };
    if ok == 0 || unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) } == 0 {
        return Err(String::from("AI request failed or timed out"));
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
        return Err(format!("AI endpoint returned HTTP {status}"));
    }
    let mut out = Vec::new();
    loop {
        let Some(rem_read) = deadline.checked_duration_since(std::time::Instant::now()) else {
            return Err(String::from("AI response exceeded wall-clock deadline"));
        };
        let rem_read_ms = rem_read.as_millis().min(10_000) as i32;
        if rem_read_ms < 1 {
            return Err(String::from("AI response exceeded wall-clock deadline"));
        }
        if unsafe { WinHttpSetTimeouts(req.0, rem_read_ms, rem_read_ms, rem_read_ms, rem_read_ms) }
            == 0
        {
            return Err(String::from("WinHttpSetTimeouts failed during AI response read"));
        }
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(req.0, &mut avail) } == 0 {
            return Err(String::from("WinHttpQueryDataAvailable failed"));
        }
        if avail == 0 {
            break;
        }
        let take = (avail as usize).min(8192);
        let start = out.len();
        if start + take > MAX_RESPONSE_BYTES {
            return Err(String::from("AI response exceeded 64 KiB cap"));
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
fn post_json(
    _ep: &ValidatedEndpoint,
    _bearer: Option<&str>,
    _body: &str,
    _remaining: Duration,
) -> Result<Vec<u8>, String> {
    Err(String::from("AI polish HTTP transport is only available on macOS and Windows"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_endpoint_drops_inherited_env_but_keeps_new_selection() {
        let previous = AiPolishConfig { api_key_env: "FIRST_KEY".into(), ..Default::default() };
        let mut draft = previous.clone();
        draft.endpoint = "http://127.0.0.1:11434/v1/".into();
        draft.discard_inherited_env(&previous);
        assert_eq!(draft.api_key_env, "FIRST_KEY");
        draft.endpoint = "http://127.0.0.1:1234/v1".into();
        draft.discard_inherited_env(&previous);
        assert!(draft.api_key_env.is_empty());
        draft.api_key_env = "SECOND_KEY".into();
        draft.discard_inherited_env(&previous);
        assert_eq!(draft.api_key_env, "SECOND_KEY");
    }

    #[test]
    fn ollama_accepts_loopback_and_rejects_remote_or_https() {
        let ok = AiPolishConfig::default();
        assert!(validate_endpoint(&ok).is_ok());

        let bad_https = AiPolishConfig {
            endpoint: String::from("https://127.0.0.1:11434/v1/chat/completions"),
            ..AiPolishConfig::default()
        };
        assert!(validate_endpoint(&bad_https).is_err());

        let bad_remote = AiPolishConfig {
            endpoint: String::from("http://192.168.1.5:11434/v1/chat/completions"),
            ..AiPolishConfig::default()
        };
        assert!(validate_endpoint(&bad_remote).is_err());
    }

    #[test]
    fn openai_compat_requires_https_and_blocks_private_loopback_ips() {
        let http = AiPolishConfig {
            provider: AiProvider::OpenAiCompat,
            endpoint: String::from("http://127.0.0.1:8080/v1/chat/completions"),
            ..AiPolishConfig::default()
        };
        assert!(validate_endpoint(&http).is_err());

        let loopback_https = AiPolishConfig {
            provider: AiProvider::OpenAiCompat,
            endpoint: String::from("https://127.0.0.1/v1/chat/completions"),
            ..AiPolishConfig::default()
        };
        assert!(validate_endpoint(&loopback_https).is_err());

        let private_https = AiPolishConfig {
            provider: AiProvider::OpenAiCompat,
            endpoint: String::from("https://10.0.0.1/v1/chat/completions"),
            ..AiPolishConfig::default()
        };
        assert!(validate_endpoint(&private_https).is_err());
    }

    #[test]
    fn parses_standard_chat_completion_response() {
        let sample = r#"{"choices":[{"message":{"content":"سلام آقای رضایی."}}]}"#.as_bytes();
        assert_eq!(parse_chat_completion(sample).unwrap(), "سلام آقای رضایی.");
    }

    #[test]
    fn normalizes_base_urls_and_full_endpoints() {
        assert_eq!(
            normalize_chat_url("https://api.openai.com/v1"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            normalize_chat_url("https://openrouter.ai/api/v1/"),
            "https://openrouter.ai/api/v1/chat/completions"
        );
        assert_eq!(
            normalize_chat_url("https://api.groq.com/openai/v1"),
            "https://api.groq.com/openai/v1/chat/completions"
        );
        assert_eq!(
            normalize_chat_url("https://api.deepseek.com"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            normalize_chat_url("http://127.0.0.1:11434"),
            "http://127.0.0.1:11434/v1/chat/completions"
        );
        assert_eq!(
            normalize_chat_url("http://127.0.0.1:1234/v1"),
            "http://127.0.0.1:1234/v1/chat/completions"
        );
        assert_eq!(
            normalize_chat_url("https://example.com/v1/chat/completions"),
            "https://example.com/v1/chat/completions"
        );
    }
}
