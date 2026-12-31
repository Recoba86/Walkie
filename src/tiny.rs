// SPDX-License-Identifier: GPL-3.0-or-later
//! Local translation. Only the five compressed, content-checked components of
//! the requested direction are needed. File names always come from the build,
//! never from user input. All network and inference calls belong on a worker.
mod catalog;

use crate::{config, langs};
pub use catalog::LANGUAGES;
use catalog::{PARTS, REVISION};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tinytranslate::{SharedCore, TranslateOptions, Translator};

/// Name, compressed length and pinned Git blob ID.
#[derive(Clone, Copy, Debug)]
struct Part(&'static str, u64, &'static str);

impl Part {
    fn present(self, dir: &Path) -> bool {
        fs::symlink_metadata(dir.join(self.0)).is_ok_and(|m| m.is_file() && m.len() == self.1)
    }

    fn verify(self, body: &[u8]) -> Result<(), String> {
        if body.len() as u64 == self.1 && langs::git_blob_sha1_hex(body) == self.2 {
            Ok(())
        } else {
            Err(format!(
                "Integrity check failed for {}. Download the pair again.",
                self.0
            ))
        }
    }

    fn read(self, dir: &Path) -> Result<Option<Vec<u8>>, String> {
        if !self.present(dir) {
            return Ok(None);
        }
        let mut bytes = Vec::with_capacity(self.1 as usize);
        fs::File::open(dir.join(self.0))
            .and_then(|f| f.take(self.1 + 1).read_to_end(&mut bytes))
            .map_err(|e| format!("Cannot read {}: {e}", self.0))?;
        // Never feed unchecked weights to the native parser, even on a cache hit.
        Ok(self.verify(&bytes).is_ok().then_some(bytes))
    }
}

/// Map speech model codes (including zh-Hans, zh-Hant and uz-Latin-Russian)
/// and aliases declared in upstream models.json onto actual pack names.
pub fn normalize(code: &str) -> Option<&'static str> {
    let code = code.trim();
    if !code
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    let base = code.split(['-', '_']).next()?.to_ascii_lowercase();
    let code = match base.as_str() {
        "in" => "id",
        "iw" => "he",
        "nb" | "nn" => "no",
        "kmr" => "ku",
        "ory" => "or",
        "fil" => "tl",
        other => other,
    };
    LANGUAGES
        .iter()
        .find(|(lang, _)| *lang == code)
        .map(|p| p.0)
}

fn part(stem: &str) -> Result<Part, String> {
    let file = format!("{stem}.ttpack.gz");
    PARTS
        .binary_search_by_key(&file.as_str(), |part| part.0)
        .map(|index| PARTS[index])
        .map_err(|_| format!("Unknown translation component {stem}"))
}

fn pair(source: &str, target: &str) -> Result<[Part; 5], String> {
    let src = normalize(source).ok_or("Unsupported source language")?;
    let dst = normalize(target).ok_or("Unsupported target language")?;
    if src == dst {
        return Err("Choose a different target language".into());
    }
    Ok([
        part("core")?,
        part(src)?,
        part(&format!("{src}_in"))?,
        part(dst)?,
        part(&format!("{dst}_out"))?,
    ])
}

fn directory() -> PathBuf {
    config::local_data_dir().join("tinytranslate")
}

/// Cheap directional inventory for settings. Cryptographic checks happen on
/// the worker each time a component is used, never on a UI thread.
pub fn installed(code: &str) -> (bool, bool) {
    let Some(code) = normalize(code) else {
        return (false, false);
    };
    let dir = directory();
    let present = |name| part(name).is_ok_and(|p| p.present(&dir));
    if !present("core") || !present(code) {
        return (false, false);
    }
    (
        present(&format!("{code}_in")),
        present(&format!("{code}_out")),
    )
}

pub fn storage() -> u64 {
    let dir = directory();
    PARTS
        .iter()
        .filter_map(|p| fs::symlink_metadata(dir.join(p.0)).ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

// Don't queue model loads or block the UI during a competing removal.
fn exclusive() -> Result<MutexGuard<'static, ()>, String> {
    static BUSY: Mutex<()> = Mutex::new(());
    BUSY.try_lock()
        .map_err(|_| "Translation models are in use. Try again shortly.".into())
}

pub fn remove(code: &str) -> Result<(), String> {
    let _guard = exclusive()?;
    remove_in(&directory(), code)
}

fn remove_in(dir: &Path, code: &str) -> Result<(), String> {
    let code = normalize(code).ok_or("Unsupported language")?;
    let delete = |p: Part| match fs::remove_file(dir.join(p.0)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Cannot delete {}: {e}", p.0)),
    };
    for stem in [format!("{code}_in"), format!("{code}_out"), code.to_owned()] {
        delete(part(&stem)?)?;
    }
    let core = part("core")?;
    if !PARTS
        .iter()
        .any(|p| p.0 != core.0 && dir.join(p.0).exists())
    {
        delete(core)?;
    }
    Ok(())
}

fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Translation cancelled".into())
    } else {
        Ok(())
    }
}

/// Keep incomplete pairs out of the inventory. On cancellation or network
/// failure, drop only staging files created by this request.
#[derive(Default)]
struct Staged(Vec<(PathBuf, PathBuf)>);

impl Drop for Staged {
    fn drop(&mut self) {
        for (temp, _) in &self.0 {
            let _ = fs::remove_file(temp);
        }
    }
}

impl Staged {
    fn write(&mut self, dir: &Path, part: Part, bytes: &[u8]) -> std::io::Result<()> {
        fs::create_dir_all(dir)?;
        let temp = dir.join(format!("{}.part", part.0));
        match fs::remove_file(&temp) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut f = fs::File::create_new(&temp)?;
        self.0.push((temp, dir.join(part.0)));
        f.write_all(bytes)?;
        f.sync_all()
    }

    fn commit(self) -> Result<(), String> {
        for (temp, path) in &self.0 {
            fs::rename(temp, path).map_err(|e| format!("Cannot install translation model: {e}"))?;
        }
        Ok(())
    }
}

type Fetch = fn(&str, &mut dyn FnMut(u64, u64), &AtomicBool) -> Result<Vec<u8>, String>;

fn prepare(
    dir: &Path,
    parts: [Part; 5],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(String),
    fetch: Fetch,
    load: bool,
) -> Result<Option<Translator>, String> {
    let mut staged = Staged::default();
    let mut core = None;
    let mut packs: [Vec<u8>; 4] = Default::default();
    for (i, p) in parts.iter().copied().enumerate() {
        check(cancel)?;
        progress(format!("Checking models · {}/5", i + 1));
        check(cancel)?;
        let bytes = if let Some(bytes) = p.read(dir)? {
            bytes
        } else {
            check(cancel)?;
            let url = format!(
                "https://raw.githubusercontent.com/dkaraush/tinytranslate/{REVISION}/models/{}",
                p.0
            );
            let report = &mut |got: u64, _| {
                progress(format!("Downloading · {}/5 · {}%", i + 1, got * 100 / p.1));
            };
            report(0, p.1);
            check(cancel)?;
            let bytes = fetch(&url, report, cancel)
                .map_err(|e| format!("Cannot download {}: {}", p.0, e.replace(&url, "GitHub")))?;
            check(cancel)?;
            p.verify(&bytes)?;
            staged
                .write(dir, p, &bytes)
                .map_err(|e| format!("Cannot save {}: {e}", p.0))?;
            bytes
        };
        check(cancel)?;
        if load {
            let raw = langs::gunzip_with_limit(&bytes, 40 * 1024 * 1024)?;
            drop(bytes);
            check(cancel)?;
            if i == 0 {
                // Release the unpacked core before reading either language.
                core = Some(Arc::new(SharedCore::from_bytes(&raw)?));
            } else {
                packs[i - 1] = raw;
            }
        }
    }
    check(cancel)?;
    staged.commit()?;
    let Some(core) = core else {
        return Ok(None);
    };
    progress("Loading translator…".into());
    check(cancel)?;
    Translator::from_shared_and_bytes(core, &packs[0], &packs[1], &packs[2], &packs[3]).map(Some)
}

pub fn download(
    source: &str,
    target: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(String),
) -> Result<(), String> {
    let _guard = exclusive()?;
    prepare(
        &directory(),
        pair(source, target)?,
        cancel,
        progress,
        langs::http_get_cancellable,
        false,
    )?;
    Ok(())
}

pub fn translate(
    source: &str,
    target: &str,
    text: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(String),
) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("No text to translate".into());
    }
    let _guard = exclusive()?;
    let translator = prepare(
        &directory(),
        pair(source, target)?,
        cancel,
        progress,
        langs::http_get_cancellable,
        true,
    )?
    .ok_or("Could not load translation models")?;
    let result = infer(translator, target, text, cancel, progress);
    // StreamSession clears scratch buffers on completion, but not cancellation.
    tinytranslate::pool::clear();
    result
}

fn infer(
    mut translator: Translator,
    target: &str,
    text: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(String),
) -> Result<String, String> {
    check(cancel)?;
    // Bound thread use and release the entire pair when this worker finishes.
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    translator.set_threads(threads.min(4));
    let options = TranslateOptions {
        ctrl_mask: tinytranslate::ctrl_mask_for_locale(target),
        ..Default::default()
    };
    progress("Translating on this device…".into());
    check(cancel)?;
    let mut stream = translator.start_stream(text, options);
    let mut last = Instant::now();
    let mut result = String::new();
    loop {
        check(cancel)?;
        let Some(next) = stream.next_step() else {
            break;
        };
        result = next;
        if last.elapsed() >= Duration::from_millis(150) {
            progress(format!("Translating · {} tokens", stream.token_count()));
            last = Instant::now();
        }
    }
    check(cancel)?;
    if result.trim().is_empty() || result.contains('\0') {
        return Err("The local translator returned no usable text".into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn scratch() -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "walkie-tiny-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        path
    }

    fn offline(_: &str, _: &mut dyn FnMut(u64, u64), _: &AtomicBool) -> Result<Vec<u8>, String> {
        panic!("cached translations must not make any network request")
    }

    #[test]
    fn catalog_has_every_directed_pair_and_script_aliases() {
        assert_eq!(LANGUAGES.len(), 82);
        assert_eq!(PARTS.len(), 1 + 3 * LANGUAGES.len());
        assert_eq!(normalize("zh-Hans"), Some("zh"));
        assert_eq!(normalize("ZH_Hant"), Some("zh"));
        assert_eq!(normalize("uz-Latin-Russian"), Some("uz"));
        assert_eq!(normalize("fa-IR"), Some("fa"));
        assert_eq!(normalize("../fa"), None);
        assert!(pair("en", "en-gb").is_err());
        assert!(pair("en", "unknown").is_err());
        for &(src, _) in LANGUAGES {
            for &(dst, _) in LANGUAGES.iter().filter(|(lang, _)| *lang != src) {
                let p = pair(src, dst).unwrap();
                assert_eq!(p[0].0, "core.ttpack.gz");
                assert_eq!(p[1].0, format!("{src}.ttpack.gz"));
                assert_eq!(p[2].0, format!("{src}_in.ttpack.gz"));
                assert_eq!(p[3].0, format!("{dst}.ttpack.gz"));
                assert_eq!(p[4].0, format!("{dst}_out.ttpack.gz"));
            }
        }
    }

    fn fixture() -> [Part; 5] {
        pair("en", "fa")
            .unwrap()
            .map(|p| Part(p.0, 5, "b6fc4c620b67d95f953a5c1c1230aaab5db5a1b0"))
    }

    #[test]
    fn integrity_cache_and_directional_removal() {
        let dir = scratch();
        let cancel = AtomicBool::new(false);
        let parts = fixture();
        let fetch: Fetch = |url, _, _| {
            assert!(url.starts_with(&format!(
                "https://raw.githubusercontent.com/dkaraush/tinytranslate/{REVISION}/models/"
            )));
            Ok(b"hello".to_vec())
        };
        prepare(&dir, parts, &cancel, &mut |_| {}, fetch, false).unwrap();
        prepare(&dir, parts, &cancel, &mut |_| {}, offline, false).unwrap();

        // Same-size corruption must trigger verification and a repair.
        let damaged = dir.join(parts[2].0);
        fs::write(&damaged, b"wrong").unwrap();
        let bad: Fetch = |_, _, _| Ok(b"wrong".to_vec());
        assert!(prepare(&dir, parts, &cancel, &mut |_| {}, bad, false).is_err());
        prepare(&dir, parts, &cancel, &mut |_| {}, fetch, false).unwrap();
        assert_eq!(fs::read(damaged).unwrap(), b"hello");
        assert!(remove_in(&dir, "../../fa").is_err());
        remove_in(&dir, "fa").unwrap();
        assert!(parts[0].present(&dir));
        assert!(parts[2].present(&dir));
        assert!(!parts[4].present(&dir));
        remove_in(&dir, "en").unwrap();
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn interrupted_pair_leaves_no_staging_files() {
        let dir = scratch();
        let cancel = AtomicBool::new(false);
        let parts = fixture();
        let fetch: Fetch = |url, _, cancel| {
            if url.ends_with("en_in.ttpack.gz") {
                cancel.store(true, Ordering::Relaxed);
            }
            Ok(b"hello".to_vec())
        };
        assert!(prepare(&dir, parts, &cancel, &mut |_| {}, fetch, false).is_err());
        assert!(cancel.load(Ordering::Relaxed));
        assert!(prepare(&dir, parts, &cancel, &mut |_| {}, offline, false).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let broken: Fetch = |url, _, _| {
            if url.ends_with("fa_out.ttpack.gz") {
                return Err("interrupted".into());
            }
            Ok(b"hello".to_vec())
        };
        cancel.store(false, Ordering::Relaxed);
        assert!(prepare(&dir, parts, &cancel, &mut |_| {}, broken, false).is_err());
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    #[ignore = "set WALKIE_TINY_MODELS to a directory containing the five en -> fa gzip files"]
    fn real_translation_without_network() {
        let dir =
            PathBuf::from(std::env::var_os("WALKIE_TINY_MODELS").expect("missing model path"));
        let cancel = AtomicBool::new(false);
        let tr = prepare(
            &dir,
            pair("en", "fa").unwrap(),
            &cancel,
            &mut |_| {},
            offline,
            true,
        )
        .unwrap()
        .unwrap();
        let result = infer(tr, "fa", "Hello, how are you today?", &cancel, &mut |_| {}).unwrap();
        assert!(
            result
                .chars()
                .any(|c| ('\u{0600}'..='\u{06ff}').contains(&c))
        );
    }
}
