// SPDX-License-Identifier: GPL-3.0-or-later
//
// Language packs: what the engine can recognize, where the files live, how one is
// downloaded, and how the spoken language is found without the user saying so.
//
// A tinyasr model file names the languages it can write (`en`, `fa`, `zh-Hans`,
// ...). One file holds one or two of them, because that is how the models are
// trained. So "any language" is a set of packs, and the question this module
// answers is: which pack, and which of its languages, for the audio just heard.
//
// tinylid answers that from the audio alone: a 4.4 MB encoder that returns a
// probability per language. It knows 58 languages and no packs, so the mapping
// from its codes to a pack lives here (`pack_for`). Nothing about the user's
// keyboard layout is involved — that is the point: Persian speech is written in
// Persian with the layout on English.
//
// Downloads are pinned to exact upstream commits, verified against their SHA-256
// digests before decompression, bounded against oversized payloads, gunzipped
// through flate2, and placed atomically via a `.part` file so a half file never
// looks installed.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tinyasr::Models;

use crate::config;
use crate::engine;

/// One downloadable model file and the languages it writes.
pub struct Pack {
    /// The file name inside `models/`; also the key everything else uses.
    pub file: &'static str,
    /// What the language list calls it.
    pub name: &'static str,
    /// The codes the model declares, as tinyasr spells them.
    pub langs: &'static [&'static str],
    /// Download size in MB (gzip), for the button label.
    pub mb: f32,
    /// Expected SHA-256 hex digest of the compressed `.gz` download at the pinned commit.
    pub gz_sha256: &'static str,
}

/// Every pack the engine can load, smallest first so the useful ones are on top:
/// Persian and English ship with the app, the rest are one click each.
pub const PACKS: &[Pack] = &[
    Pack {
        file: "en-fa.tzf",
        name: "Persian + English",
        langs: &["en", "fa"],
        mb: 30.1,
        gz_sha256: "026ec5da9f9eede7619f2c18e1fe2766a389dd6368f998572d2edc7cb9e36411",
    },
    Pack {
        file: "zh.tzf",
        name: "Chinese — Simplified and Traditional",
        langs: &["zh-Hans", "zh-Hant"],
        mb: 37.2,
        gz_sha256: "5c381dab6ed388ac485c957835e3fe0d67edaebf00c98163b0666dabab478eea",
    },
    Pack {
        file: "en-ru-uk.tzf",
        name: "English, Russian, Ukrainian",
        langs: &["en", "ru", "uk"],
        mb: 33.4,
        gz_sha256: "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53",
    },
    Pack {
        file: "en-es-it-pt.tzf",
        name: "English, Spanish, Italian, Portuguese",
        langs: &["en", "es", "it", "pt"],
        mb: 32.2,
        gz_sha256: "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20",
    },
    Pack {
        file: "fr-de.tzf",
        name: "French, German",
        langs: &["fr", "de"],
        mb: 32.3,
        gz_sha256: "bad824503ae2250abab9004e36e863746e540209e01200a2294314e185a6b226",
    },
    Pack {
        file: "ar.tzf",
        name: "Arabic — standard and 11 dialects",
        langs: &["ar"],
        mb: 31.3,
        gz_sha256: "5fe1ead077de58c3ad899b9ca8f25bf64797872ca8f8a380d41a8ed927e8cbb4",
    },
    Pack {
        file: "id-ms.tzf",
        name: "Indonesian, Malay",
        langs: &["id", "ms"],
        mb: 31.3,
        gz_sha256: "6182c427226c7ac59e92690fb86cde8414eba8ecb41af1d048bfb19d0e552756",
    },
    Pack {
        file: "hi-mr-ur.tzf",
        name: "Hindi, Marathi, Urdu",
        langs: &["hi", "mr", "ur"],
        mb: 30.4,
        gz_sha256: "5f537351717b1770462a9d5b5c073e02a8f861b7610afcf517f7b7127cff3840",
    },
    Pack {
        file: "tr-az.tzf",
        name: "Turkish, Azerbaijani",
        langs: &["tr", "az"],
        mb: 29.9,
        gz_sha256: "84120b4649fa4d0d44888ef149d03cac9e4cdfd895d3dd17739f07cc63c85f67",
    },
    Pack {
        file: "en-km.tzf",
        name: "English, Khmer",
        langs: &["en", "km"],
        mb: 30.1,
        gz_sha256: "3c967ecf85208ef859f8610084df306b844f01a82f072aeda1413f960774d590",
    },
    Pack {
        file: "uz.tzf",
        name: "Uzbek — Latin and Cyrillic",
        langs: &["uz-Latn", "uz-Latin-Russian", "uz-Cyrl"],
        mb: 34.2,
        gz_sha256: "525696fb30a35ca5adb5615faec55553f451b9c2aa5401b33fa15bec2ae833b6",
    },
];

/// Pinned to the exact `tinyasr` and `tinylid` commits in `Cargo.toml`.
pub const MODELS_BASE: &str =
    "https://raw.githubusercontent.com/dkaraush/tinyasr/5ee3fa3c24119d34ef9789da3b27111e1c1d40c8/models/";
pub const LID_URL: &str =
    "https://raw.githubusercontent.com/dkaraush/tinylid/64739ceb84a49d2b57bf2b017ac5a70cb6659a4f/tinylid.bin.gz";
pub const LID_GZ_SHA256: &str = "bdbe2aa4284e50a3e925e9d691288dfc1a5e30ae17a4239683029a191ba773c5";
pub const VAD_GZ_SHA256: &str = "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13";

/// Upper bounds protecting against oversized remote payloads and gzip bombs.
pub const MAX_DOWNLOAD_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_UNCOMPRESSED_BYTES: u64 = 256 * 1024 * 1024;

/// The detector's model file, as the row and the download name it.
pub const DETECTOR: &str = "tinylid.bin";
const LID_FILE: &str = DETECTOR;

/// The pack with this file name.
pub fn pack(file: &str) -> Option<&'static Pack> {
    PACKS.iter().find(|p| p.file.eq_ignore_ascii_case(file))
}

/// Platform user models folder (`%APPDATA%\Walkie\models` on Windows,
/// `~/Library/Application Support/Walkie/models` on macOS).
pub fn dir() -> PathBuf {
    config::data_dir().join("models")
}

/// The language code without its region or script: `zh-Hans` -> `zh`.
fn base(code: &str) -> &str {
    code.split(['-', '_']).next().unwrap_or(code)
}

/// The code tinylid gives, as a model declares it. `zh` is `zh-Hans` in the
/// Chinese pack: tinylid says which language, the pack says which script, and the
/// model writes Simplified unless the audio is clearly Traditional.
pub fn declared(models: &[String], lang: &str) -> Option<String> {
    models
        .iter()
        .find(|m| m.eq_ignore_ascii_case(lang))
        .or_else(|| models.iter().find(|m| base(m).eq_ignore_ascii_case(base(lang))))
        .cloned()
}

/// Does `pack` declare `lang` (matching exact code or base subtag)?
pub fn pack_supports(pack: &Pack, lang: &str) -> bool {
    pack.langs
        .iter()
        .any(|l| l.eq_ignore_ascii_case(lang) || base(l).eq_ignore_ascii_case(base(lang)))
}

/// The first catalogue pack that writes `lang`, if the engine has one.
pub fn pack_for(lang: &str) -> Option<&'static Pack> {
    PACKS.iter().find(|p| pack_supports(p, lang))
}

/// Resolve a requested language lock (e.g. `"fa"`, `"en"`, `"zh"`, `"zh-Hans"`)
/// to a single declared language code in `declared`. Returns `None` if no
/// matching code exists. Unlike `session_langs`, this NEVER adds a second
/// bilingual language.
pub fn resolve_locked_code<'a>(declared_langs: &'a [String], requested: &str) -> Option<&'a str> {
    let req = requested.trim();
    if req.is_empty() {
        return None;
    }
    if let Some(exact) = declared_langs.iter().find(|d| d.eq_ignore_ascii_case(req)) {
        return Some(exact.as_str());
    }
    let req_lower = req.to_ascii_lowercase();
    let prefix = format!("{req_lower}-");
    declared_langs
        .iter()
        .find(|d| d.to_ascii_lowercase().starts_with(&prefix))
        .map(String::as_str)
}

/// The languages one session should allow for `lang` in `pack`: the language
/// itself, plus English when the pack has it, so an English sentence inside a
/// Persian hold still comes out in English. The language itself is first, which
/// is where the session starts.
pub fn session_langs(declared_langs: &[String], lang: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(2);
    if let Some(own) = declared(declared_langs, lang) {
        out.push(own);
    }
    if let Some(en) = declared(declared_langs, "en")
        && !out.iter().any(|l| l.eq_ignore_ascii_case(&en))
    {
        out.push(en);
    }
    if out.is_empty() {
        out = declared_langs.to_vec();
    }
    out
}

/// A code as a person reads it: `fa` -> Persian, `zh-Hans` -> Chinese.
pub fn label(code: &str) -> &'static str {
    match base(code).to_ascii_lowercase().as_str() {
        "en" => "English",
        "fa" => "Persian",
        "zh" => "Chinese",
        "ru" => "Russian",
        "uk" => "Ukrainian",
        "es" => "Spanish",
        "it" => "Italian",
        "pt" => "Portuguese",
        "fr" => "French",
        "de" => "German",
        "ar" => "Arabic",
        "id" => "Indonesian",
        "ms" => "Malay",
        "hi" => "Hindi",
        "mr" => "Marathi",
        "ur" => "Urdu",
        "tr" => "Turkish",
        "az" => "Azerbaijani",
        "km" => "Khmer",
        "uz" => "Uzbek",
        "yue" => "Cantonese",
        "other" => "unknown",
        _ => "",
    }
}

/// A label for a list of codes, in order, without repeats: "Persian, English".
pub fn list_label(codes: &[String]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for code in codes {
        let name = label(code);
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(", ")
}

// ---------------------------------------------------------------------------
// Model files on disk
// ---------------------------------------------------------------------------

/// The packs loadable on this machine: the user's folder first, then the files
/// that came with the app.
pub struct Pools {
    /// User-writable models folder (`%APPDATA%\Walkie\models` or `~/Library/Application Support/Walkie/models`).
    user_dir: PathBuf,
    /// The folder `--models` / bundled resources named, holding starter pack, VAD, and optionally LID.
    bundled_dir: PathBuf,
    vad: String,
    threads: usize,
    /// Loaded models by file name, oldest first. Two is enough for one utterance
    /// and for the switch a detection may cause; each costs ~46 MB.
    loaded: Vec<(String, Arc<Models>)>,
    cap: usize,
}

impl Pools {
    pub fn new(bundled_dir: PathBuf, vad: String, threads: usize) -> Pools {
        Pools { user_dir: dir(), bundled_dir, vad, threads, loaded: Vec::new(), cap: 2 }
    }

    #[cfg(test)]
    pub(crate) fn with_dirs(
        user_dir: PathBuf,
        bundled_dir: PathBuf,
        vad: String,
        threads: usize,
    ) -> Pools {
        Pools { user_dir, bundled_dir, vad, threads, loaded: Vec::new(), cap: 2 }
    }

    /// Where `file` is, if it is installed anywhere.
    pub fn path(&self, file: &str) -> Option<PathBuf> {
        for dir in [&self.user_dir, &self.bundled_dir] {
            let p = dir.join(file);
            if p.exists() {
                return Some(p);
            }
        }
        None
    }

    /// Where the shared Silero VAD file lives (user folder or bundled folder).
    pub fn vad_path(&self) -> Option<PathBuf> {
        self.path(&self.vad)
    }

    /// Where `tinylid.bin` lives (checking user downloads first, then bundled resources).
    pub fn detector_path(&self) -> Option<PathBuf> {
        self.path(LID_FILE)
    }

    /// Whether `file` exists in the user-writable folder (and can be removed by the user).
    pub fn is_user_installed(&self, file: &str) -> bool {
        self.user_dir.join(file).exists()
    }

    pub fn installed(&self, file: &str) -> bool {
        self.path(file).is_some()
    }

    /// Every installed pack, in catalogue order.
    pub fn installed_packs(&self) -> Vec<&'static Pack> {
        PACKS.iter().filter(|p| self.installed(p.file)).collect()
    }

    /// The file a session should start in: the one the config remembers, else
    /// whatever is installed.
    pub fn start_pack(&self, remembered: Option<&str>) -> Option<&'static Pack> {
        remembered
            .and_then(pack)
            .filter(|p| self.installed(p.file))
            .or_else(|| self.installed_packs().into_iter().next())
    }

    /// Pick the best installed pack that writes `lang`, preferring `current`
    /// when it already supports `lang` so bilingual holds avoid redundant decodes.
    pub fn pack_for_installed(&self, lang: &str, current: &str) -> Option<&'static Pack> {
        if let Some(cur) = pack(current)
            && pack_supports(cur, lang)
            && self.installed(cur.file)
        {
            return Some(cur);
        }
        PACKS.iter().find(|p| pack_supports(p, lang) && self.installed(p.file))
    }

    /// Load `file` and keep it. Resolves the ASR pack and VAD independently so a
    /// downloaded pack in `user_dir` pairs cleanly with bundled `silero_vad.onnx`.
    pub fn get(&mut self, file: &str) -> Result<Arc<Models>, String> {
        if let Some(i) = self.loaded.iter().position(|(f, _)| f == file) {
            let entry = self.loaded.remove(i);
            let models = entry.1.clone();
            self.loaded.push(entry);
            return Ok(models);
        }
        let asr_path = self.path(file).ok_or_else(|| format!("{file} is not installed"))?;
        let vad_path = self.vad_path().ok_or_else(|| {
            format!(
                "VAD model {} not found in {} or {}",
                self.vad,
                self.user_dir.display(),
                self.bundled_dir.display()
            )
        })?;
        let (mut models, stats) = engine::load_models_at(&asr_path, &vad_path)?;
        models.set_threads(self.threads);
        if stats.langs.is_empty() {
            return Err(format!("{file} declares no languages"));
        }
        let models = Arc::new(models);
        self.loaded.push((file.to_owned(), models.clone()));
        while self.loaded.len() > self.cap {
            self.loaded.remove(0);
        }
        Ok(models)
    }

    /// Forget a pack that was just removed, so the next `get` reads the disk.
    pub fn forget(&mut self, file: &str) {
        self.loaded.retain(|(f, _)| f != file);
    }

    /// Whether the shared VAD file is present in either directory.
    pub fn vad_installed(&self) -> bool {
        self.vad_path().is_some()
    }
}

// ---------------------------------------------------------------------------
// Downloads & SHA-256 verification
// ---------------------------------------------------------------------------

/// Download and install one pack from the pinned catalogue.
pub fn install(file: &str, progress: impl FnMut(u64, u64)) -> Result<(), String> {
    let pack = pack(file).ok_or_else(|| format!("unknown language pack {file:?}"))?;
    let url = format!("{MODELS_BASE}{}.gz", pack.file);
    download(&url, &dir(), pack.file, pack.gz_sha256, true, progress)
}

/// Download the language detector model into the user folder if not present there.
pub fn ensure_detector(progress: impl FnMut(u64, u64)) -> Result<(), String> {
    let target = dir().join(LID_FILE);
    if target.exists() {
        return Ok(());
    }
    download(LID_URL, &dir(), LID_FILE, LID_GZ_SHA256, true, progress)
}

pub fn detector_path() -> PathBuf {
    dir().join(LID_FILE)
}

fn download(
    url: &str,
    dir: &Path,
    name: &str,
    expected_sha256: &str,
    gzip: bool,
    progress: impl FnMut(u64, u64),
) -> Result<(), String> {
    let body = http_get(url, progress)?;
    let actual = sha256_hex(&body);
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(format!(
            "checksum mismatch for {name}: expected {expected_sha256}, got {actual}"
        ));
    }
    let bytes = if gzip { gunzip_with_limit(&body, MAX_UNCOMPRESSED_BYTES)? } else { body };
    write_atomic(dir, name, &bytes)
}

fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let target = dir.join(name);
    let tmp = dir.join(format!("{name}.part"));
    if let Err(e) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("could not write {}: {e}", tmp.display()));
    }
    if let Err(e) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("could not place {}: {e}", target.display()));
    }
    Ok(())
}

fn gunzip_with_limit(bytes: &[u8], max_bytes: u64) -> Result<Vec<u8>, String> {
    let cap = bytes.len().saturating_mul(4).min(16 * 1024 * 1024);
    let mut out = Vec::with_capacity(cap);
    flate2::read::GzDecoder::new(bytes)
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut out)
        .map_err(|e| format!("the download was not valid gzip: {e}"))?;
    if out.len() as u64 > max_bytes {
        return Err(format!("decompressed model exceeded {max_bytes}-byte limit"));
    }
    Ok(out)
}

/// Remove a user-installed pack from the user's folder. Rejects unknown/traversal names.
pub fn remove(file: &str) -> Result<(), String> {
    let pack = pack(file).ok_or_else(|| format!("unknown language pack {file:?}"))?;
    let path = dir().join(pack.file);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("could not remove {}: {e}", path.display())),
    }
}

/// Pure-Rust RFC 6234 SHA-256 returning lowercase 64-char hex (zero extra deps).
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut process = |block: &[u8; 64]| {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    };

    let mut chunks = data.chunks_exact(64);
    for chunk in &mut chunks {
        let block: &[u8; 64] = chunk.try_into().expect("64-byte chunk");
        process(block);
    }
    let rem = chunks.remainder();
    let mut tail = [0u8; 64];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    if rem.len() >= 56 {
        process(&tail);
        tail = [0u8; 64];
    }
    tail[56..64].copy_from_slice(&bit_len.to_be_bytes());
    process(&tail);

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{word:08x}");
    }
    hex
}

// ---------------------------------------------------------------------------
// HTTPS transport (Windows WinHTTP / macOS ureq native-tls)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn http_get(url: &str, mut progress: impl FnMut(u64, u64)) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_CONTENT_LENGTH,
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
        WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders,
        WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }
    /// A WinHTTP handle, closed on the way out whatever happened.
    struct Handle(*mut core::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { WinHttpCloseHandle(self.0) };
            }
        }
    }

    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| format!("only https is fetched, not {url}"))?;
    let (host, object) = rest
        .split_once('/')
        .ok_or_else(|| format!("{url} has no path"))?;

    let agent = wide("Walkie/0.1");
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
        return Err(String::from("could not start WinHTTP"));
    }
    unsafe { WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 30_000) };

    let host_wide = wide(host);
    let connect = Handle(unsafe { WinHttpConnect(session.0, host_wide.as_ptr(), 443, 0) });
    if connect.0.is_null() {
        return Err(format!("could not connect to {host}"));
    }
    let get = wide("GET");
    let path = wide(&format!("/{object}"));
    let request = Handle(unsafe {
        WinHttpOpenRequest(
            connect.0,
            get.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    });
    if request.0.is_null() {
        return Err(format!("could not open a request to {host}"));
    }
    if unsafe { WinHttpSendRequest(request.0, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) } == 0
    {
        return Err(format!("could not send the request to {host}"));
    }
    if unsafe { WinHttpReceiveResponse(request.0, std::ptr::null_mut()) } == 0 {
        return Err(format!("{host} did not answer"));
    }

    let mut status: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            (&mut status) as *mut u32 as *mut core::ffi::c_void,
            &mut len,
            std::ptr::null_mut(),
        )
    };
    if status != 200 {
        return Err(format!("{url} answered {status}"));
    }
    let mut total: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    let has_len = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            (&mut total) as *mut u32 as *mut core::ffi::c_void,
            &mut len,
            std::ptr::null_mut(),
        )
    } != 0;
    let total = if has_len { total as u64 } else { 0 };
    if total > MAX_DOWNLOAD_BYTES as u64 {
        return Err(format!("{url} reported size {total} bytes, exceeding limit"));
    }

    let mut body = Vec::with_capacity((total as usize).min(4 * 1024 * 1024));
    let mut chunk = vec![0u8; 64 * 1024];
    let mut last_reported = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(1))
        .unwrap_or_else(std::time::Instant::now);
    loop {
        let mut available: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(request.0, &mut available) } == 0 {
            return Err(String::from("the connection dropped while downloading"));
        }
        if available == 0 {
            break;
        }
        let want = (available as usize).min(chunk.len());
        let mut read: u32 = 0;
        if unsafe {
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr() as *mut core::ffi::c_void,
                want as u32,
                &mut read,
            )
        } == 0
        {
            return Err(String::from("could not read the download"));
        }
        if read == 0 {
            break;
        }
        if body.len().saturating_add(read as usize) > MAX_DOWNLOAD_BYTES {
            return Err(format!("{url} exceeded maximum download size ({MAX_DOWNLOAD_BYTES} bytes)"));
        }
        body.extend_from_slice(&chunk[..read as usize]);
        if last_reported.elapsed() >= std::time::Duration::from_millis(100)
            || (total > 0 && body.len() as u64 >= total)
        {
            last_reported = std::time::Instant::now();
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

#[cfg(not(windows))]
fn http_get(url: &str, mut progress: impl FnMut(u64, u64)) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "macos")]
    {
        return crate::platform::http_get(url, &mut progress);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (url, &mut progress);
        Err(String::from("downloads are supported on Windows and macOS"))
    }
}

// ---------------------------------------------------------------------------
// Spoken language identification
// ---------------------------------------------------------------------------

/// The detector: tinylid's model, which says what language the audio is in.
pub struct Detector {
    model: tinylid::Model,
}

impl Detector {
    pub fn load(path: &Path) -> Result<Detector, String> {
        let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let model = tinylid::Model::from_bytes(&bytes)
            .map_err(|e| format!("{} is not a language model: {e}", path.display()))?;
        Ok(Detector { model })
    }

    /// The most likely languages for this audio, best first, with probabilities.
    /// Pauses are cut out first: room noise is what makes a short clip unsure.
    pub fn top(&self, audio: &[f32], count: usize) -> Vec<(String, f32)> {
        let speech = speech_only(audio);
        if speech.len() < 16_000 / 4 {
            return Vec::new();
        }
        let probs = self.model.predict(&speech, tinylid::Mode::Fast);
        self.model
            .top(&probs, count)
            .into_iter()
            .map(|(lang, p)| (lang.to_owned(), p))
            .collect()
    }

    /// The one language the audio is in, when the model is sure enough.
    pub fn sure(&self, audio: &[f32], min_p: f32) -> Option<(String, f32)> {
        self.top(audio, 5)
            .into_iter()
            .find(|(lang, p)| !lang.eq_ignore_ascii_case("other") && *p >= min_p)
    }
}

/// Only the speech, as tinylid wants it: 30 ms frames louder than the recording's
/// own noise floor +12 dB (never below -55 dBFS), plus 200 ms each side. Pauses
/// and room noise never reach the model.
pub fn speech_only(audio: &[f32]) -> Vec<f32> {
    const HOP: usize = 480; // 30 ms at 16 kHz
    let frames = audio.len() / HOP;
    if frames == 0 {
        return audio.to_vec();
    }
    let mut energy = Vec::with_capacity(frames);
    for f in 0..frames {
        let s = &audio[f * HOP..(f + 1) * HOP];
        let mean = s.iter().map(|v| v * v).sum::<f32>() / HOP as f32;
        energy.push(10.0 * ((mean as f64) + 1e-12).log10());
    }
    let mut sorted = energy.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p10 = sorted[((frames as f32 * 0.10) as usize).min(frames - 1)];
    let threshold = (p10 + 12.0).max(-55.0);

    let mut keep = vec![false; frames];
    for (i, e) in energy.iter().enumerate() {
        if *e > threshold {
            // 200 ms each side, so the first and last phoneme is whole.
            let lo = i.saturating_sub(7);
            let hi = (i + 7).min(frames - 1);
            for k in lo..=hi {
                keep[k] = true;
            }
        }
    }
    let kept = keep.iter().filter(|k| **k).count();
    if kept == 0 {
        return audio.to_vec();
    }
    let mut out = Vec::with_capacity(kept * HOP + HOP);
    for (f, k) in keep.iter().enumerate() {
        if *k {
            out.extend_from_slice(&audio[f * HOP..(f + 1) * HOP]);
        }
    }
    out
}

/// The pack file of each installed pack, keyed by language code, for the UI.
pub fn installed_langs(pools: &Pools) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for pack in pools.installed_packs() {
        for lang in pack.langs {
            if !out.iter().any(|l| l.eq_ignore_ascii_case(lang)) {
                out.push((*lang).to_owned());
            }
        }
    }
    out
}

/// A quick lookup of `file` -> pack, for the window.
pub fn table() -> HashMap<&'static str, &'static Pack> {
    PACKS.iter().map(|p| (p.file, p)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("walkie-langs-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("temp dir");
        p
    }

    #[test]
    fn a_language_finds_its_pack_and_the_script_it_is_written_in() {
        let zh = pack_for("zh").expect("Chinese has a pack");
        assert_eq!(zh.file, "zh.tzf");
        let codes = vec![String::from("zh-Hans"), String::from("zh-Hant")];
        assert_eq!(declared(&codes, "zh-Hans").as_deref(), Some("zh-Hans"));
        let langs = session_langs(&codes, "zh");
        assert_eq!(langs, vec![String::from("zh-Hans")]);
        assert!(pack_for("fa").is_some());
        assert!(pack_for("yue").is_none());
    }

    #[test]
    fn persian_keeps_english_beside_it_so_one_sentence_can_mix() {
        let en_fa = vec![String::from("en"), String::from("fa")];
        assert_eq!(session_langs(&en_fa, "fa"), vec![String::from("fa"), String::from("en")]);
        assert_eq!(session_langs(&en_fa, "en"), vec![String::from("en")]);
        let fr_de = vec![String::from("fr"), String::from("de")];
        assert_eq!(session_langs(&fr_de, "de"), vec![String::from("de")]);
    }

    #[test]
    fn codes_read_as_language_names() {
        assert_eq!(label("fa"), "Persian");
        assert_eq!(label("zh-Hant"), "Chinese");
        assert_eq!(label("uz-Cyrl"), "Uzbek");
        assert_eq!(label("other"), "unknown");
        let codes = vec![String::from("fa"), String::from("en"), String::from("en")];
        assert_eq!(list_label(&codes), "Persian, English");
    }

    #[test]
    fn pauses_are_cut_out_and_speech_is_kept_whole() {
        let mut audio = vec![0.0f32; 16_000];
        audio.extend((0..8_000).map(|i| (i as f32 * 0.05).sin() * 0.3));
        audio.extend(std::iter::repeat_n(0.0f32, 16_000));
        let speech = speech_only(&audio);
        assert!(speech.len() < audio.len(), "silence must be dropped");
        assert!(speech.len() >= 8_000, "the speech must all be there");
    }

    #[test]
    fn a_silent_clip_does_not_become_an_empty_one() {
        let audio = vec![0.0f32; 16_000];
        assert_eq!(speech_only(&audio).len(), audio.len());
    }

    #[test]
    fn sha256_matches_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn pools_resolves_user_asr_with_bundled_vad_and_prefers_current_pack() {
        let root = temp_dir("pools");
        let user = root.join("user");
        let bundled = root.join("bundled");
        fs::create_dir_all(&user).unwrap();
        fs::create_dir_all(&bundled).unwrap();

        fs::write(user.join("zh.tzf"), b"not-a-real-model").unwrap();
        fs::write(user.join("en-es-it-pt.tzf"), b"not-a-real-model").unwrap();
        fs::write(bundled.join("en-fa.tzf"), b"not-a-real-model").unwrap();
        fs::write(bundled.join("silero_vad.onnx"), b"not-a-real-vad").unwrap();

        let mut pools = Pools::with_dirs(user.clone(), bundled.clone(), String::from("silero_vad.onnx"), 1);
        assert_eq!(pools.path("zh.tzf"), Some(user.join("zh.tzf")));
        assert_eq!(pools.vad_path(), Some(bundled.join("silero_vad.onnx")));
        // Must reach tinyasr::Models::load rather than failing "model file not found" on VAD.
        let err = pools.get("zh.tzf").err().expect("dummy bytes must fail model parsing");
        assert!(err.contains("tinyasr::Models::load rejected"), "unexpected error: {err}");

        // Prefer active pack when it already supports "en".
        assert_eq!(
            pools.pack_for_installed("en", "en-es-it-pt.tzf").map(|p| p.file),
            Some("en-es-it-pt.tzf")
        );
        // When active pack does not support "en", pick an installed English pack.
        assert_eq!(pools.pack_for_installed("en", "zh.tzf").map(|p| p.file), Some("en-fa.tzf"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_and_remove_reject_traversal_names_and_atomic_write_cleans_part() {
        assert!(install("../evil.tzf", |_, _| {}).is_err());
        assert!(remove("../config.json").is_err());
        assert!(remove("unknown.tzf").is_err());

        let root = temp_dir("atomic");
        write_atomic(&root, "ok.bin", b"hello").expect("write_atomic");
        assert_eq!(fs::read(root.join("ok.bin")).unwrap(), b"hello");
        assert!(!root.join("ok.bin.part").exists());

        // Directory at target forces rename failure; `.part` must be removed.
        fs::create_dir_all(root.join("dir_target")).unwrap();
        assert!(write_atomic(&root, "dir_target", b"hello").is_err());
        assert!(!root.join("dir_target.part").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gunzip_rejects_oversized_payload() {
        use flate2::Compression;
        use flate2::write::GzEncoder;
        use std::io::Write;
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&vec![b'A'; 1024]).unwrap();
        let gz = enc.finish().unwrap();
        assert!(gunzip_with_limit(&gz, 256).is_err());
        assert_eq!(gunzip_with_limit(&gz, 1024).unwrap().len(), 1024);
    }

    #[test]
    #[ignore = "needs tinylid.bin and clips/clip_3s.wav; run with --ignored"]
    fn a_spoken_english_clip_is_detected_as_english() {
        let model = detector_path();
        let clip = Path::new("clips/clip_3s.wav");
        if !model.exists() || !clip.exists() {
            return;
        }
        let detector = Detector::load(&model).expect("the model loads");
        let wav = crate::wav::read_wav(clip).expect("the clip reads");
        assert_eq!(wav.rate, 16_000);
        let top = detector.top(&wav.samples, 3);
        eprintln!("tinylid: {top:?}");
        assert_eq!(top[0].0, "en", "English must be first: {top:?}");
        assert!(top[0].1 > 0.6, "and it must be sure: {top:?}");
        assert_eq!(pack_for(&top[0].0).map(|p| p.file), Some("en-fa.tzf"));
    }
}
