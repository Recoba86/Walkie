// SPDX-License-Identifier: GPL-3.0-or-later
//
// One push-to-talk utterance: open the microphone, feed the decoder while the
// chord is held, and finish when it is released.
//
// This is Phase 2's whole audio job, and it contains no new audio code: the
// device, the ring, the downmix and the 48k → 16k resampler are `capture`, and
// the engine driving is the same `Options` the gate runs used. What is new here
// is only the shape — capture starts on key-down and the decoder is fed as the
// audio arrives, instead of running over a finished buffer.
//
// Only `Commit` and `finish()` text is ever returned for injection. `Partial`
// events reach the caller only through `on_live` — the live preview strip — and
// never the text that is typed: a re-decode legitimately rewrites the open
// sentence, and typing it into the user's document would mean backspacing there.
//
// The language is not chosen by the user. A model file writes one or two
// languages, and the session starts in the model that wrote the last sentence.
// When tinylid hears a language another model writes, the hold is decoded again
// with that model before `finish()` decides the text: the words are written by the
// model that matches what was said, and the keyboard layout is never consulted.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use tinyasr::{Models, Session};

use crate::SR;
use crate::capture;
use crate::engine::{self, Streamed};
use crate::langs::{self, Detector, Pools};

/// What the caller wants done with the recording.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Signal {
    Continue,
    /// Short tap released at the exact hook-edge `Instant`: buffer incoming
    /// audio past that boundary into `gap_buf` (do not push to ASR yet) pending
    /// a possible second tap within 350 ms.
    HoldGap(Instant),
    /// Second tap latched Hands-Free: flush `gap_buf` into the active ASR
    /// session and keep recording with a finite Hands-Free cap.
    ResumeFromGap,
    /// End recording normally at the exact hook-edge `Instant` and decode. If
    /// stopped while in `HoldGap`, discards `gap_buf` so ASR finishes at the
    /// exact original key-up boundary.
    Stop(Instant),
    /// Cancel recording immediately: close capture and discard without decoding,
    /// polishing, delivering, or saving to history.
    Cancel,
}

/// How long to wait between rings-empty polls. Not an audio block: it only bounds
/// how late the Up event is noticed.
const POLL: Duration = Duration::from_millis(3);

/// After key-up, how long to wait for audio captured before it that is still in
/// the device's buffer or the resampler. Normally one buffer (10-20 ms).
const TAIL_WAIT: Duration = Duration::from_millis(150);

/// 16 kHz samples captured before `at`, for a stream whose first sample was
/// captured at `from`.
fn samples_until(at: Instant, from: Instant) -> usize {
    (at.saturating_duration_since(from).as_secs_f64() * SR as f64).round() as usize
}

/// Wait until `arrived` reaches `need`, the source closes, or `limit` passes.
fn await_tail(need: usize, limit: Duration, mut arrived: impl FnMut() -> (usize, bool)) {
    let deadline = Instant::now() + limit;
    loop {
        let (have, closed) = arrived();
        if have >= need || closed || Instant::now() >= deadline {
            return;
        }
        thread::sleep(POLL);
    }
}

pub struct Config {
    pub beam: usize,
    pub blocks_ms: usize,
    pub device: Option<String>,
    /// Safety cap: a hold longer than this is ended and decoded (§7.4).
    pub max_hold_s: f64,
    /// Report the words heard so far to `on_live` as they change (the realtime
    /// mode). Off means nothing is computed for the preview at all.
    pub live: bool,
    /// The model the session starts in: the one that wrote the last sentence, so
    /// the common case needs no second decode.
    pub start_pack: Option<String>,
    /// Optional explicit language lock (`Some("fa")`, `Some("en")`, ...). When
    /// set and covered by an installed pack, selects that pack before
    /// `Session::new` and skips `tinylid` second-pass re-decode.
    pub lang_lock: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The chord was released.
    Released,
    /// The max-hold cap ended it.
    Capped,
    /// The device stopped delivering audio.
    DeviceLost,
    /// Interrupted or cancelled (`Esc`, Secure Event Input, tap timeout, quit).
    Cancelled,
}

pub struct Utterance {
    pub text: String,
    pub words: usize,
    pub commits: usize,
    pub lang: String,
    /// The model file that wrote the text.
    pub pack: String,

    /// What the device turned out to be, and how long it took to open.
    pub device: String,
    pub open_ms: f64,
    pub blocks_ms: usize,

    /// Capture accounting over the whole utterance.
    pub capture_s: f64,
    pub callbacks: u64,
    pub frames: u64,
    pub dropped: u64,

    /// Decode accounting.
    pub pushes: usize,
    pub push_ms: Vec<f64>,
    pub finish_ms: f64,

    /// Milliseconds from key-down to the release being noticed.
    pub held_ms: f64,
    /// Milliseconds from noticing the release (or cap) to `finish()` returning.
    pub release_to_text_ms: f64,
    pub end: End,
}

fn refs(langs: &[String]) -> Vec<&str> {
    langs.iter().map(String::as_str).collect()
}

fn declared(models: &Models) -> Vec<String> {
    models.langs().iter().map(|l| l.to_string()).collect()
}

/// What the languages one session allows should be: the pack's own list, minus
/// anything the file does not carry. A catalogue entry the model lacks would make
/// the engine fall back to every language, which costs more for no gain.
fn session_codes(models: &Models, listed: &[&str]) -> Vec<String> {
    let declared = declared(models);
    let mut out: Vec<String> = listed
        .iter()
        .filter(|l| declared.iter().any(|d| d.eq_ignore_ascii_case(l)))
        .map(|l| (*l).to_owned())
        .collect();
    if out.is_empty() {
        out = declared;
    }
    out
}

/// Decode a finished recording in `pack` for `lang`.
///
/// This is the second pass: it exists because a model file can only write its own
/// languages, and it runs over the whole hold, so it is only paid when the
/// language of this hold is not covered by the pack the session started in.
fn decode_whole(
    pools: &mut Pools,
    cfg: &Config,
    audio: &[f32],
    pack: &'static langs::Pack,
    lang: &str,
) -> Result<(String, Streamed, Vec<f64>, String, String, f64), String> {
    let models = pools.get(pack.file)?;
    let declared: Vec<String> = models.langs().iter().map(|l| l.to_string()).collect();
    let active = langs::session_langs(&declared, lang);
    let block = (SR * cfg.blocks_ms / 1000).max(1);
    let mut session = Session::new(&models, &refs(&active), engine::options(cfg.beam, false));
    let mut acc = Streamed::default();
    acc.set_lang(session.lang());
    let mut push_ms = Vec::with_capacity(audio.len() / block + 1);
    for chunk in audio.chunks(block) {
        let t = Instant::now();
        let events = session.push(chunk);
        push_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        acc.absorb(events);
    }
    let t = Instant::now();
    let events = session.finish();
    let finish_ms = t.elapsed().as_secs_f64() * 1000.0;
    acc.absorb(events);
    Ok((
        cleanup(&acc.text()),
        acc,
        push_ms,
        String::from(pack.file),
        session.lang().to_string(),
        finish_ms,
    ))
}

/// Open the microphone and decode until `poll` says stop.
///
/// The caller owns the control channel and hands in a closure instead: that keeps
/// this module free of the application's event types, lets a command that arrives
/// mid-utterance be kept rather than dropped, and leaves the stop decision — chord
/// released, cap reached, shutdown requested — in one place.
pub fn record(
    pools: &mut Pools,
    cfg: &Config,
    detector: Option<&Detector>,
    mut poll: impl FnMut() -> Signal,
    mut on_live: impl FnMut(&str),
    mut on_level: impl FnMut(f32),
    // Called once, before decoding, when recording ended without the user ending
    // it (cap or lost device): the hook must forget this gesture before the next
    // key-down, or it would disarm the recording that key-down starts.
    mut on_ended_early: impl FnMut(),
) -> Result<Utterance, String> {
    let locked = cfg
        .lang_lock
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));

    let (start, locked_active) = if let Some(code) = locked {
        let preferred = cfg.start_pack.as_deref().unwrap_or("");
        if let Some(pack) = pools.pack_for_installed(code, preferred) {
            (pack, Some(code.to_owned()))
        } else {
            let fallback = pools
                .start_pack(cfg.start_pack.as_deref())
                .ok_or_else(|| String::from("no language model is installed"))?;
            (fallback, None)
        }
    } else {
        let fallback = pools
            .start_pack(cfg.start_pack.as_deref())
            .ok_or_else(|| String::from("no language model is installed"))?;
        (fallback, None)
    };
    let pack_file = String::from(start.file);
    let models = pools.get(&pack_file)?;
    let active = if let Some(ref code) = locked_active {
        // Strict language lock: pass ONLY the single locked language code (never
        // bilingual `session_langs`, and resolving `zh` -> `zh-Hans`).
        let dec = declared(&models);
        if let Some(exact) = langs::resolve_locked_code(&dec, code) {
            vec![exact.to_owned()]
        } else {
            session_codes(&models, start.langs)
        }
    } else {
        session_codes(&models, start.langs)
    };

    let (mut capture, consumer) = capture::start(cfg.device.as_deref())?;
    let open_ms = capture.info.open_ms;
    let device = capture.info.device.clone();

    let mut session = Session::new(&models, &refs(&active), engine::options(cfg.beam, false));
    let mut acc = Streamed::default();
    acc.set_lang(session.lang());

    let block = (SR * cfg.blocks_ms / 1000).max(1);
    let mut pending: Vec<f32> = Vec::with_capacity(block * 4);
    let mut gap_buf: Vec<f32> = Vec::new();
    let mut scratch = vec![0f32; 4096];
    let mut push_ms: Vec<f64> = Vec::new();
    // Everything the microphone gave, at 16 kHz: the language decided at the end
    // is decided on all of it, and a second decode needs all of it.
    let mut history: Vec<f32> = Vec::new();

    let started = Instant::now();
    let mut end = End::Released;
    let mut released_at = started;
    let mut stop_cutoff: Option<usize> = None;
    let mut finished = false;
    let mut cancelled = false;
    let mut in_gap = false;
    let mut hands_free = false;

    // The preview only changes when the decoder says something new, which is far
    // less often than audio arrives; the comparison keeps it to one string build
    // per actual change. A partial is shown, never typed — `finish()` decides the
    // text, and this loop still injects only `acc.text()`.
    let mut shown = String::new();
    macro_rules! preview {
        () => {
            if cfg.live {
                let now = cleanup(&acc.display());
                if now != shown {
                    shown = now.clone();
                    on_live(&shown);
                }
            }
        };
    }

    while !finished {
        // Poll state transitions BEFORE draining/pushing newly arrived audio so
        // `HoldGap`, `Stop`, and `Cancel` are honored at the exact hook-edge timestamp.
        match poll() {
            Signal::Continue => {}
            Signal::HoldGap(at) => {
                if !in_gap {
                    in_gap = true;
                    released_at = at;
                    let max_pre = samples_until(at, capture.first_sample_at().unwrap_or(started));
                    stop_cutoff = Some(max_pre);
                }
            }
            Signal::ResumeFromGap => {
                in_gap = false;
                hands_free = true;
                stop_cutoff = None;
                if !gap_buf.is_empty() {
                    pending.extend_from_slice(&gap_buf);
                    history.extend_from_slice(&gap_buf);
                    gap_buf.clear();
                    while pending.len() >= block {
                        let t = Instant::now();
                        let events = session.push(&pending[..block]);
                        push_ms.push(t.elapsed().as_secs_f64() * 1000.0);
                        acc.absorb(events);
                        preview!();
                        pending.drain(..block);
                    }
                }
            }
            Signal::Stop(at) => {
                if !in_gap {
                    released_at = at;
                    let max_pre = samples_until(at, capture.first_sample_at().unwrap_or(started));
                    stop_cutoff = Some(max_pre);
                }
                finished = true;
            }
            Signal::Cancel => {
                released_at = Instant::now();
                end = End::Cancelled;
                cancelled = true;
                finished = true;
            }
        }

        if finished {
            break;
        }

        let got = consumer.read(&mut scratch);
        if got > 0 {
            let peak = scratch[..got]
                .iter()
                .fold(0.0f32, |loudest, sample| loudest.max(sample.abs()));
            on_level(peak);

            // Re-poll immediately AFTER reading the audio chunk so a key-up
            // (`HoldGap` / `Stop`) or `Cancel` that arrived while reading is
            // honored BEFORE any post-release samples are committed to ASR.
            let mut cutoff_samples: Option<usize> = None;
            match poll() {
                Signal::Continue => {}
                Signal::HoldGap(at) => {
                    if !in_gap {
                        in_gap = true;
                        released_at = at;
                        let max_pre = samples_until(at, capture.first_sample_at().unwrap_or(started));
                        cutoff_samples = Some(max_pre);
                        stop_cutoff = Some(max_pre);
                    }
                }
                Signal::ResumeFromGap => {
                    in_gap = false;
                    hands_free = true;
                    stop_cutoff = None;
                    if !gap_buf.is_empty() {
                        pending.extend_from_slice(&gap_buf);
                        history.extend_from_slice(&gap_buf);
                        gap_buf.clear();
                    }
                }
                Signal::Stop(at) => {
                    if !in_gap {
                        released_at = at;
                        let max_pre = samples_until(at, capture.first_sample_at().unwrap_or(started));
                        cutoff_samples = Some(max_pre);
                        stop_cutoff = Some(max_pre);
                    }
                    finished = true;
                }
                Signal::Cancel => {
                    released_at = Instant::now();
                    end = End::Cancelled;
                    cancelled = true;
                    finished = true;
                }
            }

            if cancelled {
                break;
            }

            // Use `stop_cutoff` uniformly (whether `HoldGap`/`Stop` arrived at
            // the top of the loop or after `consumer.read`) so unread pre-release
            // samples still reach ASR while post-release samples go to `gap_buf`.
            if let Some(max_pre) = cutoff_samples.or(stop_cutoff) {
                let take_pre = max_pre.saturating_sub(history.len()).min(got);
                if take_pre > 0 {
                    pending.extend_from_slice(&scratch[..take_pre]);
                    history.extend_from_slice(&scratch[..take_pre]);
                }
                if in_gap && take_pre < got {
                    gap_buf.extend_from_slice(&scratch[take_pre..got]);
                }
            } else if in_gap {
                // Hold gap audio separately until we know whether tap 2 latches.
                gap_buf.extend_from_slice(&scratch[..got]);
            } else {
                pending.extend_from_slice(&scratch[..got]);
                history.extend_from_slice(&scratch[..got]);
            }

            if !finished && !in_gap {
                while pending.len() >= block {
                    let t = Instant::now();
                    let events = session.push(&pending[..block]);
                    push_ms.push(t.elapsed().as_secs_f64() * 1000.0);
                    acc.absorb(events);
                    preview!();
                    pending.drain(..block);
                }
            }
            if finished {
                break;
            }
        }

        let effective_cap_s = if hands_free {
            if cfg.max_hold_s > 0.0 {
                cfg.max_hold_s
            } else {
                crate::gesture::HANDS_FREE_FALLBACK_CAP_S
            }
        } else {
            cfg.max_hold_s
        };
        if !finished && effective_cap_s > 0.0 && started.elapsed().as_secs_f64() > effective_cap_s {
            released_at = Instant::now();
            end = End::Capped;
            finished = true;
        }
        if !finished && consumer.is_closed() && consumer.available() == 0 {
            released_at = Instant::now();
            end = End::DeviceLost;
            finished = true;
        }
        if !finished {
            thread::sleep(POLL);
        }
    }

    if matches!(end, End::Capped | End::DeviceLost) {
        on_ended_early();
    }
    // The last moments before key-up are still on their way from the device.
    if end == End::Released
        && let Some(need) = stop_cutoff
    {
        await_tail(need.saturating_sub(history.len()), TAIL_WAIT, || {
            (consumer.available(), consumer.is_closed())
        });
    }

    // Close the device cleanly before either discarding or finishing.
    let summary = capture.stop()?;
    if cancelled {
        return Ok(Utterance {
            text: String::new(),
            words: 0,
            commits: 0,
            lang: session.lang().to_string(),
            pack: pack_file,
            device,
            open_ms,
            blocks_ms: cfg.blocks_ms,
            capture_s: summary.elapsed_ms / 1000.0,
            callbacks: summary.callbacks,
            frames: summary.frames,
            dropped: summary.dropped_in + summary.dropped_out,
            pushes: push_ms.len(),
            push_ms,
            finish_ms: 0.0,
            held_ms: released_at.duration_since(started).as_secs_f64() * 1000.0,
            release_to_text_ms: 0.0,
            end: End::Cancelled,
        });
    }

    // Always discard `gap_buf` if stopped on PendingGap expiry, and drain ONLY
    // unread pre-release samples up to `stop_cutoff` so nothing spoken before
    // key-up is lost and nothing spoken after key-up can enter ASR.
    if in_gap {
        gap_buf.clear();
    }
    loop {
        if let Some(max_pre) = stop_cutoff
            && history.len() >= max_pre
        {
            break;
        }
        let got = consumer.read(&mut scratch);
        if got == 0 {
            break;
        }
        let take = match stop_cutoff {
            Some(max_pre) => max_pre.saturating_sub(history.len()).min(got),
            None => got,
        };
        if take == 0 {
            break;
        }
        pending.extend_from_slice(&scratch[..take]);
        history.extend_from_slice(&scratch[..take]);
        if take < got {
            break;
        }
    }
    while pending.len() >= block {
        let t = Instant::now();
        let events = session.push(&pending[..block]);
        push_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        acc.absorb(events);
        preview!();
        pending.drain(..block);
    }
    if !pending.is_empty() {
        let t = Instant::now();
        let events = session.push(&pending);
        push_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        acc.absorb(events);
        preview!();
        pending.clear();
    }

    let t_finish = Instant::now();
    let events = session.finish();
    let mut finish_ms = t_finish.elapsed().as_secs_f64() * 1000.0;
    acc.absorb(events);

    let mut text = cleanup(&acc.text());
    let mut words = acc.word_count();
    let mut commits = acc.commits.len();
    let mut lang = session.lang().to_string();
    let mut pack_used = pack_file;

    // Bypass tinylid second-pass re-decode when the user locked a specific language.
    if locked_active.is_none()
        && let Some(det) = detector
        && let Some((found, _p)) = det.sure(&history, 0.60)
        && let Some(pack) = pools.pack_for_installed(&found, &pack_used)
        && pack.file != pack_used
    {
        match decode_whole(pools, cfg, &history, pack, &found) {
            Ok((again, words2, push_ms2, pack2, lang2, finish2)) => {
                text = again;
                words = words2.word_count();
                commits = words2.commits.len();
                lang = lang2;
                pack_used = pack2;
                push_ms = push_ms2;
                finish_ms = finish2;
            }
            Err(e) => {
                eprintln!("walkie: second-pass decode with {} failed: {e}", pack.file);
            }
        }
    }

    // Measured after the last decode returned, so it contains the drain, the
    // finish and the resampler tail: do not add `finish_ms` on top of it.
    let release_to_text_ms = released_at.elapsed().as_secs_f64() * 1000.0;

    Ok(Utterance {
        text,
        words,
        commits,
        lang,
        pack: pack_used,
        device,
        open_ms,
        blocks_ms: cfg.blocks_ms,
        capture_s: summary.elapsed_ms / 1000.0,
        callbacks: summary.callbacks,
        frames: summary.frames,
        dropped: summary.dropped_in + summary.dropped_out,
        pushes: push_ms.len(),
        push_ms,
        finish_ms,
        held_ms: released_at.duration_since(started).as_secs_f64() * 1000.0,
        release_to_text_ms,
        end,
    })
}

/// `%APPDATA%\Walkie\models`: where a download lands. Re-exported so a caller that
/// only opens a folder does not need the whole module.
pub fn models_dir() -> std::path::PathBuf {
    langs::dir()
}

/// The engine's sample rate, for callers that build their own buffers.
pub const RATE: usize = SR;

/// One loaded model, shared: the caller keeps the count of them, not this module.
pub type Loaded = Arc<Models>;

/// §8.5, minus everything that rewrites content: collapse whitespace runs, trim,
/// and drop control characters. Nothing here changes a word, a punctuation mark or
/// the script — Persian punctuation from the model passes through untouched.
pub fn cleanup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        // Whitespace first: `\n` and `\r` are control characters too, and they mean
        // a space here, not nothing.
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_keeps_words_and_collapses_spaces() {
        assert_eq!(cleanup("  hello   world  "), "hello world");
        assert_eq!(cleanup("a\r\nb"), "a b");
        assert_eq!(cleanup("سلام دنیا"), "سلام دنیا");
        // Persian punctuation from the model is content, not whitespace.
        assert_eq!(cleanup("سلام، دنیا؟"), "سلام، دنیا؟");
        assert_eq!(cleanup("   "), "");
    }

    #[test]
    fn the_tail_before_key_up_is_waited_for_but_not_forever() {
        // Two buffers arrive after key-up before the cutoff is covered.
        let mut have = 0;
        await_tail(320, Duration::from_secs(5), || {
            have += 160;
            (have, false)
        });
        assert_eq!(have, 320);
        // A device that delivers nothing more, or is gone, cannot hold the text back.
        let started = Instant::now();
        await_tail(320, Duration::from_millis(20), || (0, false));
        await_tail(320, Duration::from_secs(5), || (0, true));
        assert!(started.elapsed() < Duration::from_secs(2));

        let from = Instant::now();
        assert_eq!(samples_until(from + Duration::from_millis(500), from), SR / 2);
        assert_eq!(samples_until(from, from + Duration::from_millis(500)), 0);
    }

    #[test]
    fn chinese_text_survives_cleanup_unchanged() {
        // No spaces are inserted between characters, and the full stop the model
        // writes is content.
        assert_eq!(cleanup("你好，世界。"), "你好，世界。");
    }
}
