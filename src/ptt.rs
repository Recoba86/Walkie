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
// Only final words may reach the caret. In auto mode a confident language
// switch can require a different model. It gets the finished recording in
// one full-context pass, without replaying the live stream or its previews.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use tinyasr::{Models, Session};

use crate::SR;
use crate::capture;
use crate::engine;
use crate::langs::{self, Detector, Pools};
use crate::text::Text;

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

/// Wait until the source has delivered the tail or closed, with a hard deadline.
fn await_tail(limit: Duration, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !ready() && Instant::now() < deadline {
        thread::sleep(POLL);
    }
}

/// Only automatic language detection needs a replay of the whole hold.
/// In that mode the pending decoder blocks are a slice of the replay buffer.
/// Otherwise only an incomplete block survives between reads.
struct AudioBuffer {
    samples: Vec<f32>,
    decoded: usize,
    block: usize,
    replay: bool,
}

impl AudioBuffer {
    fn new(block: usize, replay: bool) -> Self {
        Self { samples: Vec::new(), decoded: 0, block, replay }
    }

    fn accepted(&self) -> usize {
        if self.replay { self.samples.len() } else { self.decoded + self.samples.len() }
    }

    /// The cutoff is absolute, even after a decoded block has been discarded.
    /// Return the suffix so a pending double tap can keep it separate.
    fn append<'a>(&mut self, input: &'a [f32], cutoff: Option<usize>) -> &'a [f32] {
        let take = cutoff.map_or(input.len(), |n| n.saturating_sub(self.accepted()).min(input.len()));
        self.samples.extend_from_slice(&input[..take]);
        &input[take..]
    }

    fn forward(&mut self, flush: bool, push: &mut impl FnMut(&[f32])) {
        let start = if self.replay { self.decoded } else { 0 };
        let pending = &self.samples[start..];
        let consumed = if flush { pending.len() } else { pending.len() / self.block * self.block };
        for block in pending[..consumed].chunks(self.block) {
            push(block);
        }
        self.decoded += consumed;
        if !self.replay && consumed > 0 {
            self.samples.drain(..consumed);
        }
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

    /// Timings of the actual streaming pushes, even if the language switches.
    pub pushes: usize,
    pub push_ms: Vec<f64>,
    /// Time spent finalizing the live stream or transcribing the complete
    /// recording in the detected language, excluding model loading.
    pub finish_ms: f64,

    /// Milliseconds from key-down to the release being noticed.
    pub held_ms: f64,
    /// Milliseconds from the release edge (or cap) to final text.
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

/// A lock only suppresses detection if its pack is actually installed.
fn start_language<'a>(pools: &Pools, cfg: &'a Config) -> Result<(&'static langs::Pack, Option<&'a str>), String> {
    let preferred = cfg.start_pack.as_deref();
    if let Some(code) = cfg.lang_lock.as_deref().map(str::trim)
        && !code.is_empty() && !code.eq_ignore_ascii_case("auto")
        && let Some(pack) = pools.pack_for_installed(code, preferred.unwrap_or(""))
    {
        return Ok((pack, Some(code)));
    }
    pools.start_pack(preferred)
        .map(|pack| (pack, None))
        .ok_or_else(|| String::from("no language model is installed"))
}

/// When another pack is needed, the whole recording is available. Replaying
/// it through a second live Session would repeatedly decode partial sentences
/// that nobody will see. The file decoder uses the same beam and language set.
fn transcribe_switch(
    pools: &mut Pools,
    current: &str,
    detected: &str,
    audio: &[f32],
    beam: usize,
) -> Option<(&'static str, engine::Run)> {
    let pack = pools.pack_for_installed(detected, current)?;
    if pack.file == current {
        return None;
    }
    let models = match pools.get(pack.file) {
        Ok(models) => models,
        Err(e) => {
            eprintln!("walkie: second-pass decode with {} failed: {e}", pack.file);
            return None;
        }
    };
    let active = langs::session_langs(&declared(&models), detected);
    Some((pack.file, engine::run_transcription(&models, audio, beam, &active)))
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
    let (start, locked_active) = start_language(pools, cfg)?;
    let models = pools.get(start.file)?;
    let active = if let Some(code) = locked_active {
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
    let mut acc = Text::default();

    let block = (SR * cfg.blocks_ms / 1000).max(1);
    // A language lock or a single installed model leaves no alternative
    // decoder. In both cases, bound the buffer to the unprocessed tail.
    let detector = detector.filter(|_| locked_active.is_none() && pools.can_switch_from(start));
    let mut audio = AudioBuffer::new(block, detector.is_some());
    let mut gap_buf: Vec<f32> = Vec::new();
    let mut scratch = vec![0f32; 4096];
    let mut push_ms: Vec<f64> = Vec::new();

    let started = Instant::now();
    let mut end = End::Released;
    let mut released_at = started;
    let mut stop_at = None;
    let mut finished = false;
    let mut hands_free = false;

    // Most blocks produce no events. Rebuilding the entire transcript on each
    // one would make the live preview steadily more expensive during long holds.
    let mut preview = String::new();
    let mut shown = String::new();
    let mut decode = |chunk: &[f32]| {
        let t = Instant::now();
        let events = session.push(chunk);
        push_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        if events.is_empty() {
            return;
        }
        if acc.take_with_preview(events, cfg.live.then_some(&mut preview)) {
            let now = cleanup(&preview);
            if now != shown {
                shown = now;
                on_live(&shown);
            }
        }
    };

    while !finished {
        // Apply the same transitions before and after each read. A release
        // arriving during the read must take effect before this audio reaches ASR.
        let mut check_signal = || {
            match poll() {
                Signal::Continue => {}
                Signal::HoldGap(at) => {
                    stop_at.get_or_insert(at);
                }
                Signal::ResumeFromGap => {
                    hands_free = true;
                    stop_at = None;
                    if !gap_buf.is_empty() {
                        audio.append(&gap_buf, None);
                        gap_buf.clear();
                        audio.forward(false, &mut decode);
                    }
                }
                Signal::Stop(at) => {
                    // A pending double tap keeps the original key-up boundary.
                    released_at = *stop_at.get_or_insert(at);
                    finished = true;
                }
                Signal::Cancel => {
                    released_at = Instant::now();
                    end = End::Cancelled;
                    finished = true;
                }
            }
            finished
        };

        if check_signal() {
            break;
        }
        let got = consumer.read(&mut scratch);
        if got > 0 {
            let peak = scratch[..got]
                .iter()
                .fold(0.0f32, |loudest, sample| loudest.max(sample.abs()));
            on_level(peak);

            if check_signal() && end == End::Cancelled {
                break;
            }

            let cutoff = stop_at.map(|at| samples_until(at, capture.first_sample_at().unwrap_or(started)));
            let after = audio.append(&scratch[..got], cutoff);
            if finished {
                break;
            }
            if stop_at.is_some() {
                gap_buf.extend_from_slice(after);
            } else {
                audio.forward(false, &mut decode);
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
        if !finished && consumer.available() == 0 {
            thread::sleep(POLL);
        }
    }

    if matches!(end, End::Capped | End::DeviceLost) {
        on_ended_early();
    }
    // A quick tap can end before the first callback. Once it arrives, use
    // its actual start time rather than the time the stream was opened.
    if end == End::Released
        && let Some(at) = stop_at
    {
        await_tail(TAIL_WAIT, || {
            let need = samples_until(at, capture.first_sample_at().unwrap_or(started));
            consumer.is_closed() || consumer.available() >= need.saturating_sub(audio.accepted())
        });
    }

    // Close the device cleanly before either discarding or finishing.
    let summary = capture.stop()?;
    if end == End::Cancelled {
        return Ok(Utterance {
            text: String::new(),
            words: 0,
            commits: 0,
            lang: session.lang().to_string(),
            pack: start.file.to_owned(),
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

    // The last callback may have arrived during shutdown. Clamp the drain to
    // the original release edge and never forward an unconfirmed double-tap gap.
    let cutoff = stop_at.map(|at| samples_until(at, capture.first_sample_at().unwrap_or(started)));
    while cutoff.is_none_or(|limit| audio.accepted() < limit) {
        let got = consumer.read(&mut scratch);
        if got == 0 {
            break;
        }
        audio.append(&scratch[..got], cutoff);
        if !audio.replay {
            audio.forward(false, &mut decode);
        }
    }

    // Decide before paying for the original model's final decode. Keep that
    // session intact as a fallback if the detected pack cannot be loaded.
    let switched = detector
        .and_then(|det| det.sure(&audio.samples, 0.60))
        .and_then(|(found, _)| {
            transcribe_switch(pools, start.file, &found, &audio.samples, cfg.beam)
        });
    let (pack_used, result, finish_ms) = match switched {
        Some((file, run)) => (file, run.text, run.wall_s * 1000.0),
        None => {
            audio.forward(true, &mut decode);
            let t_finish = Instant::now();
            let events = session.finish();
            let ms = t_finish.elapsed().as_secs_f64() * 1000.0;
            acc.take(events);
            acc.lang = session.lang().to_owned();
            (start.file, acc, ms)
        }
    };
    let text = cleanup(&result.text);

    // Measured after the last decode returned, so it contains the drain, the
    // finish and the resampler tail: do not add `finish_ms` on top of it.
    let release_to_text_ms = released_at.elapsed().as_secs_f64() * 1000.0;

    Ok(Utterance {
        text,
        words: result.words,
        commits: result.commits,
        lang: result.lang,
        pack: pack_used.to_owned(),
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
    use std::fs;
    use std::path::Path;

    #[test]
    fn only_installed_locks_can_override_auto_and_a_failed_switch_preserves_the_session() {
        let dir = std::env::temp_dir().join(format!("walkie-ptt-packs-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mut pools = Pools::with_dirs(dir.clone(), dir.join("bundle"), langs::VAD_FILE.into(), 1);
        let mut cfg = Config {
            beam: 4, blocks_ms: 20, device: None, live: true, max_hold_s: 10.0,
            start_pack: Some("fa.tzf".into()), lang_lock: Some(" en ".into()),
        };
        assert!(start_language(&pools, &cfg).is_err());
        fs::write(dir.join("fa.tzf"), []).unwrap();
        let (start, locked) = start_language(&pools, &cfg).unwrap();
        assert_eq!((start.file, locked), ("fa.tzf", None));
        assert!(transcribe_switch(&mut pools, start.file, "en", &[], 4).is_none());
        fs::write(dir.join("en-ru-uk.tzf"), b"corrupt pack").unwrap();
        fs::write(dir.join(langs::VAD_FILE), b"corrupt VAD").unwrap();
        let (start, locked) = start_language(&pools, &cfg).unwrap();
        assert_eq!((start.file, locked), ("en-ru-uk.tzf", Some("en")));
        cfg.lang_lock = Some("AUTO".into());
        let (start, locked) = start_language(&pools, &cfg).unwrap();
        assert_eq!((start.file, locked), ("fa.tzf", None));
        assert!(transcribe_switch(&mut pools, start.file, "fa", &[], 4).is_none());
        assert!(transcribe_switch(&mut pools, start.file, "en", &[0.1; 4000], 4).is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "needs local starter models and a spoken English clips/clip_3s.wav"]
    fn a_detected_switch_transcribes_the_complete_clip_once_in_the_new_language() {
        let dir = Path::new("models");
        let mut pools = Pools::with_dirs(dir.join("unused"), dir.to_owned(), langs::VAD_FILE.into(), 2);
        let detector = Detector::load(&dir.join(langs::DETECTOR)).unwrap();
        let wav = crate::wav::read_wav(Path::new("clips/clip_3s.wav")).unwrap();
        assert_eq!(wav.rate as usize, SR);
        let (lang, _) = detector.sure(&wav.samples, 0.60).expect("confident language");
        let (pack, result) = transcribe_switch(&mut pools, "fa.tzf", &lang, &wav.samples, 4).unwrap();
        assert_eq!(pack, "en-ru-uk.tzf");
        assert_eq!(result.text.lang, "en");
        assert_eq!(result.mode, "transcription");
        assert!(result.push_ms.is_empty());
        assert!(!result.text.text.trim().is_empty() && result.text.words > 0);
        assert!(transcribe_switch(&mut pools, pack, &lang, &wav.samples, 4).is_none());
    }

    #[test]
    fn recording_preserves_block_boundaries_and_only_retains_audio_for_replay() {
        let input: Vec<f32> = (0..16_123).map(|n| n as f32).collect();
        for replay in [false, true] {
            let mut audio = AudioBuffer::new(320, replay);
            let mut blocks = Vec::new();
            for part in input.chunks(341) {
                audio.append(part, None);
                audio.forward(false, &mut |chunk| blocks.push(chunk.to_vec()));
                if !replay {
                    assert!(audio.samples.len() < 320);
                }
            }
            audio.forward(true, &mut |chunk| blocks.push(chunk.to_vec()));
            assert_eq!(blocks, input.chunks(320).collect::<Vec<_>>());
            assert_eq!(audio.accepted(), input.len());
            assert_eq!(audio.samples, if replay { &input[..] } else { &[] });
        }
    }

    #[test]
    fn a_gap_can_resume_or_end_at_an_absolute_cutoff_after_decoded_blocks() {
        let input: Vec<f32> = (0..25).map(|n| n as f32).collect();
        for replay in [false, true] {
            for resume in [false, true] {
                let mut audio = AudioBuffer::new(4, replay);
                let mut output = Vec::new();
                let mut push = |chunk: &[f32]| output.extend_from_slice(chunk);
                audio.append(&input[..9], None);
                audio.forward(false, &mut push);
                let mut gap = audio.append(&input[9..18], Some(13)).to_vec();
                gap.extend_from_slice(audio.append(&input[18..], Some(13)));
                assert_eq!(audio.accepted(), 13);
                assert_eq!(gap, input[13..]);
                if resume {
                    audio.append(&gap, None);
                }
                audio.forward(true, &mut push);
                assert_eq!(output, if resume { &input[..] } else { &input[..13] });
            }
        }
    }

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
        await_tail(Duration::from_secs(5), || {
            have += 160;
            have >= 320
        });
        assert_eq!(have, 320);
        // A device that delivers nothing more, or is gone, cannot hold the text back.
        let started = Instant::now();
        await_tail(Duration::from_millis(20), || false);
        await_tail(Duration::from_secs(5), || true);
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
