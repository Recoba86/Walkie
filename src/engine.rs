// SPDX-License-Identifier: GPL-3.0-or-later
//
// Driving tinyasr: loading the model files, decoding 16 kHz audio through
// `Session` and `Transcription`, and the fixed-clock determinism pre-check.
//
// The engine's audio contract is mono f32, exactly 16 000 Hz, range [-1, 1].
// Nothing here resamples: a buffer that is not at that rate never reaches it.

use std::fs;
use std::path::Path;
use std::time::Instant;

use tinyasr::{Event, Files, Models, Options, Session, Transcription};

use crate::SR;
use crate::report::{mb, wrap};
use crate::sysinfo::physical_cores;
use crate::text::{append_words, Text};
use crate::wav::{clip_audio, read_wav};

// ---------------------------------------------------------------------------
// Model loading
// ---------------------------------------------------------------------------

pub struct LoadStats {
    pub asr_len: u64,
    pub vad_len: u64,
    pub read_ms: f64,
    pub load_ms: f64,
    pub langs: Vec<String>,
    pub chunk_ms: u32,
}

pub fn load_models(
    dir: &Path,
    asr_name: &str,
    vad_name: &str,
) -> Result<(Models, LoadStats), String> {
    load_models_at(&dir.join(asr_name), &dir.join(vad_name))
}

/// Load an ASR model and its VAD model from independent paths (e.g., a
/// user-downloaded pack in `%APPDATA%\Walkie\models` paired with the bundled
/// `silero_vad.onnx`).
pub fn load_models_at(
    asr_path: &Path,
    vad_path: &Path,
) -> Result<(Models, LoadStats), String> {
    for p in [asr_path, vad_path] {
        if !p.exists() {
            return Err(format!(
                "model file not found: {}\n  \
                 fetch the model files once with:\n  \
                 powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/fetch_models.ps1\n  \
                 (en-fa.tzf is shipped gzipped — it must be decompressed to this path)",
                p.display()
            ));
        }
    }

    let t_read = Instant::now();
    let asr = fs::read(asr_path).map_err(|e| format!("{}: {e}", asr_path.display()))?;
    let vad = fs::read(vad_path).map_err(|e| format!("{}: {e}", vad_path.display()))?;
    let read_ms = t_read.elapsed().as_secs_f64() * 1000.0;

    let t_load = Instant::now();
    let models = Models::load(Files { asr: &asr, vad: &vad }).map_err(|e| {
        format!(
            "tinyasr::Models::load rejected {} + {}:\n  {e}\n  \
             the file is missing, corrupt, or in a format version this engine build does not \
             read — re-fetch it with tools/fetch_models.ps1",
            asr_path.display(),
            vad_path.display()
        )
    })?;
    let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;

    let stats = LoadStats {
        asr_len: asr.len() as u64,
        vad_len: vad.len() as u64,
        read_ms,
        load_ms,
        langs: models.langs().iter().map(|s| s.to_string()).collect(),
        chunk_ms: models.chunk_ms(),
    };
    drop(asr);
    drop(vad);
    Ok((models, stats))
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

pub struct Run {
    pub mode: &'static str,
    pub audio_s: f64,
    pub wall_s: f64,
    pub rtf: f64,
    pub push_ms: Vec<f64>,
    pub finish_ms: f64,
    pub text: Text,
}

fn langs_ref(langs: &[String]) -> Vec<&str> {
    langs.iter().map(String::as_str).collect()
}

pub fn run_session(
    models: &Models,
    audio: &[f32],
    blocks_ms: usize,
    beam: usize,
    langs: &[String],
) -> Run {
    let langs = langs_ref(langs);
    // A measured clock lets the engine space re-decodes by how long they took,
    // which is the behaviour the product will run with.
    let mut session = Session::new(models, &langs, options(beam, false));

    let block = (SR * blocks_ms / 1000).max(1);
    let t_all = Instant::now();
    let mut push_ms = Vec::with_capacity(audio.len() / block + 1);
    let mut acc = Text::default();

    for chunk in audio.chunks(block) {
        let t = Instant::now();
        let events = session.push(chunk);
        push_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        acc.take(events);
    }

    let t = Instant::now();
    let events = session.finish();
    let finish_ms = t.elapsed().as_secs_f64() * 1000.0;
    acc.take(events);

    let wall_s = t_all.elapsed().as_secs_f64();
    acc.lang = session.lang().to_string();
    let audio_s = audio.len() as f64 / SR as f64;

    Run {
        mode: "session",
        audio_s,
        wall_s,
        rtf: wall_s / audio_s,
        push_ms,
        finish_ms,
        text: acc,
    }
}

pub fn run_transcription(models: &Models, audio: &[f32], beam: usize, langs: &[String]) -> Run {
    let langs = langs_ref(langs);
    let t_all = Instant::now();
    // Construction runs the VAD pass, so it is inside the measurement.
    let mut transcription = Transcription::new(models, audio, &langs, beam);
    let mut acc = Text::default();
    for piece in &mut transcription {
        acc.commits += 1;
        acc.words += piece.len();
        append_words(&mut acc.text, &piece);
    }
    let wall_s = t_all.elapsed().as_secs_f64();
    acc.lang = transcription.lang().to_string();
    let audio_s = audio.len() as f64 / SR as f64;

    Run {
        mode: "transcription",
        audio_s,
        wall_s,
        rtf: wall_s / audio_s,
        push_ms: Vec::new(),
        finish_ms: 0.0,
        text: acc,
    }
}

// ---------------------------------------------------------------------------
// Fixed-clock determinism pre-check (Phase 1 step 0b)
//
// The Phase 1 gate says "the same audio decoded from a WAV transcribes to the
// same text as live speech". If this engine's own output wobbles between two
// decodes of one buffer, that gate would fail for a reason that has nothing to
// do with capture, downmix or resampling — so the wobble is measured first, on
// the WAV, with time taken out of the picture.
//
// Time enters Session in exactly two places: the re-decode gap (`gap`, spaced by
// how long the last re-decode took) and the streaming-speed guard. Both read
// `Options::clock`; with `clock: None` Session falls back to `Instant::now()`,
// so "no clock" is not a fixed clock — a constant one has to be supplied.
//
// Only a constant-clock disagreement is a failure (PHASE1-PLAN.md G1-d): that is
// the engine on identical samples and identical scheduling. The measured clock is
// reported because it is what ships, but the schedule it leaves behind is an
// input of its own, and the gate holds the clock fixed on both sides instead.
// ---------------------------------------------------------------------------

/// What one streaming decode committed, word by word, and what it cost.
///
/// The Phase 0 pre-check compares two of these for the same buffer. The Phase 1
/// live-vs-WAV gate compares one built live from the microphone against one
/// built from the WAV holding the very same samples, so the comparison is about
/// how the audio arrived and nothing else.
#[derive(Clone, Default)]
pub struct Streamed {
    /// Committed words per `Commit` event: text and the library's join flag.
    pub commits: Vec<Vec<(String, bool)>>,
    /// Language in force at each commit, and at the end of the audio.
    pub langs: Vec<String>,
    pub end_lang: String,
    pub partials: usize,
    pub wall_s: f64,
    pub finish_ms: f64,
    /// The open sentence as the engine last saw it (`Event::Partial`): the words
    /// after the last commit, never final, rewritten on every re-decode. Only
    /// ever shown in the live preview — never typed.
    pub partial: String,
    /// Whether the first word of `partial` joins onto the preceding word without a space.
    partial_join: bool,
    /// Language currently in force; committed words are recorded under it.
    cur_lang: String,
}

impl Streamed {
    /// Record the language the session started in, so words committed before the
    /// engine emits an `Event::Language` are attributed to the right language.
    pub fn set_lang(&mut self, lang: &str) {
        self.cur_lang = lang.to_owned();
        self.end_lang = lang.to_owned();
    }

    pub fn words(&self) -> Vec<&(String, bool)> {
        self.commits.iter().flatten().collect()
    }

    pub fn word_count(&self) -> usize {
        self.commits.iter().map(Vec::len).sum()
    }

    pub fn text(&self) -> String {
        let mut s = String::new();
        for (t, join) in self.commits.iter().flatten() {
            if !s.is_empty() && !*join {
                s.push(' ');
            }
            s.push_str(t);
        }
        s
    }

    /// Start over: a different model now writes the same audio, so every word the
    /// last one committed is no longer evidence of anything.
    pub fn reset(&mut self) {
        self.commits.clear();
        self.partials = 0;
        self.partial.clear();
        self.partial_join = false;
        self.langs.clear();
        self.cur_lang.clear();
        self.end_lang.clear();
    }

    pub fn absorb(&mut self, events: Vec<Event>) {
        for e in events {
            match e {
                Event::Commit(words) => {
                    self.langs.push(self.cur_lang.clone());
                    self.commits.push(words.iter().map(|w| (w.text.clone(), w.join)).collect());
                    // Those words are final, so the open sentence starts again.
                    self.partial.clear();
                    self.partial_join = false;
                }
                // Emitted only when tinypar is bound; never here.
                Event::Replace(_) => {}
                // The whole open sentence, replacing the previous one: `open` from
                // the full-context re-decode, `tail` its streaming continuation.
                Event::Partial { open, tail } => {
                    self.partials += 1;
                    self.partial_join = open
                        .first()
                        .or_else(|| tail.first())
                        .is_some_and(|w| w.join);
                    let mut s = String::with_capacity(self.partial.capacity());
                    for w in open.iter().chain(tail.iter()) {
                        if !s.is_empty() && !w.join {
                            s.push(' ');
                        }
                        s.push_str(&w.text);
                    }
                    self.partial = s;
                }
                Event::Language(l) => self.cur_lang = l,
                Event::Eou { .. } => {}
            }
        }
    }

    /// Committed words plus the open sentence: what the live preview shows. This
    /// is deliberately separate from `text()`, which is what may be typed — a
    /// partial is never final and is still free to change.
    pub fn display(&self) -> String {
        if self.partial.is_empty() {
            return self.text();
        }
        let mut s = self.text();
        if !s.is_empty() && !self.partial_join {
            s.push(' ');
        }
        s.push_str(&self.partial);
        s
    }
}

/// The engine's only external input: its clock.
///
/// A measured clock is what ships — `Session` spaces re-decodes by how long they
/// took, and drops streaming when it falls behind. A constant clock removes that
/// decision entirely, so identical samples always take the identical path; the
/// live-vs-WAV gate uses it to compare two arrivals of one signal (G1-a).
pub fn options(beam: usize, fixed_clock: bool) -> Options {
    let clock: Box<dyn Fn() -> f64> = if fixed_clock {
        Box::new(|| 0.0)
    } else {
        let start = Instant::now();
        Box::new(move || start.elapsed().as_secs_f64())
    };
    Options { beam, clock: Some(clock), ..Default::default() }
}

/// Decode `audio` once, keeping every committed word.
///
/// `fixed_clock`: pass a clock that always reads 0.0, so the re-decode gap is 0
/// and the streaming-speed guard never trips — the whole schedule is then a
/// function of the audio alone. Anything else uses the real clock, which is what
/// the product runs with.
pub fn stream(
    models: &Models,
    audio: &[f32],
    blocks_ms: usize,
    beam: usize,
    langs: &[String],
    fixed_clock: bool,
) -> Streamed {
    let langs = langs_ref(langs);
    let mut session = Session::new(models, &langs, options(beam, fixed_clock));

    let block = (SR * blocks_ms / 1000).max(1);
    let mut d = Streamed::default();
    d.set_lang(session.lang());
    let t_all = Instant::now();
    for chunk in audio.chunks(block) {
        let events = session.push(chunk);
        d.absorb(events);
    }
    let t_fin = Instant::now();
    let events = session.finish();
    d.finish_ms = t_fin.elapsed().as_secs_f64() * 1000.0;
    d.absorb(events);
    d.wall_s = t_all.elapsed().as_secs_f64();
    d.end_lang = session.lang().to_string();
    d
}

pub struct Diff {
    /// The committed word streams (text + join flag) agree.
    pub same_words: bool,
    /// The commits are cut in the same places.
    pub same_cuts: bool,
    /// The language chosen by each commit agrees.
    pub same_langs: bool,
    /// A human-readable account of the first difference.
    pub detail: String,
}

impl Diff {
    /// The gate compares text: this is the pass criterion.
    pub fn ok(&self) -> bool {
        self.same_words
    }
}

pub fn compare(a: &Streamed, b: &Streamed) -> Diff {
    let (wa, wb) = (a.words(), b.words());
    let same_words = wa.len() == wb.len()
        && wa.iter().zip(&wb).all(|(x, y)| x.0 == y.0 && x.1 == y.1);
    let same_cuts = a.commits.iter().map(Vec::len).eq(b.commits.iter().map(Vec::len));
    let same_langs = a.langs == b.langs && a.end_lang == b.end_lang;

    let mut detail = String::new();
    if !same_words {
        let at = wa.iter().zip(&wb).position(|(x, y)| x.0 != y.0 || x.1 != y.1);
        match at {
            Some(i) => {
                let lo = i.saturating_sub(4);
                let hi = (i + 5).min(wa.len().max(wb.len()));
                let ctx = |w: &[&(String, bool)]| {
                    let end = hi.min(w.len());
                    if lo >= end {
                        String::from("<end of stream>")
                    } else {
                        w[lo..end].iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join(" ")
                    }
                };
                detail = format!(
                    "word {i} of {} / {}: run1 has {:?}, run2 has {:?}\n      run1: …{}\n      run2: …{}",
                    wa.len(),
                    wb.len(),
                    wa.get(i).map(|w| w.0.as_str()).unwrap_or("<end>"),
                    wb.get(i).map(|w| w.0.as_str()).unwrap_or("<end>"),
                    ctx(&wa),
                    ctx(&wb)
                );
            }
            None => {
                detail = format!(
                    "the same words as far as they go, but {} vs {} of them",
                    wa.len(),
                    wb.len()
                );
            }
        }
    } else if !same_cuts {
        detail = format!(
            "the same words in a different number of commits ({:?} vs {:?} words per commit)",
            a.commits.iter().map(Vec::len).collect::<Vec<_>>(),
            b.commits.iter().map(Vec::len).collect::<Vec<_>>()
        );
    } else if !same_langs {
        detail = format!(
            "the same words, but the language differs: {:?} → {} vs {:?} → {}",
            a.langs, a.end_lang, b.langs, b.end_lang
        );
    }

    Diff { same_words, same_cuts, same_langs, detail }
}

/// How the pre-check went. Only `fixed` decides the exit status.
pub struct DeterminismOutcome {
    pub fixed: usize,
    pub real: usize,
}

impl DeterminismOutcome {
    pub fn passes(&self) -> bool {
        self.fixed == 0
    }
}

pub fn run_determinism(
    models: &mut Models,
    clips_dir: &Path,
    seconds: &[u32],
    beam: usize,
    langs: &[String],
    rss_after_load: u64,
) -> Result<DeterminismOutcome, String> {
    if langs.is_empty() {
        return Err(String::from("--langs is empty; the determinism check needs at least one language"));
    }
    // The language sets the gate will run in: everything asked, and the first one alone.
    let all = langs.to_vec();
    let single = vec![langs[0].clone()];
    let mut langsets: Vec<(String, Vec<String>)> = vec![(all.join("+"), all)];
    if single.len() != langs.len() {
        langsets.push((single[0].clone(), single));
    }

    // The live path's thread count: the same rule Phase 0's benchmark uses. The
    // gate runs the shipping configuration, so the pre-check covers it too.
    let live_threads = physical_cores().saturating_sub(1).clamp(1, 6);
    let mut thread_sets: Vec<usize> = vec![1];
    if live_threads > 1 {
        thread_sets.push(live_threads);
    }

    println!();
    println!("Fixed-clock determinism pre-check");
    println!("{}", "-".repeat(118));
    println!(
        "threads         : {} (the last is the live path's count)",
        thread_sets.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(" and ")
    );
    println!("working set     : {}", mb(rss_after_load));
    println!(
        "measured        : the committed word stream of two decodes of one buffer, word by word,\n                  \
         including each commit's boundary, its language, and whether a word is joined to the last"
    );
    println!();
    println!(
        "{:>2} {:<6} {:<8} {:<10} {:>6} {:>5} {:>5} {:>7} {:>7} {:<9} {}",
        "t", "clip", "langs", "variant", "blocks", "run1", "run2", "words", "commits", "verdict", "wall"
    );
    println!("{}", "-".repeat(118));

    let mut fixed_fails: Vec<String> = Vec::new();
    let mut real_fails: Vec<String> = Vec::new();
    let mut cells = 0usize;
    let mut cross_notes: Vec<String> = Vec::new();
    let mut transcripts: Vec<(String, String)> = Vec::new();

    for &clip_seconds in seconds {
        let path = clips_dir.join(format!("clip_{clip_seconds}s.wav"));
        let wav = read_wav(&path).map_err(|e| format!("{e}\n  generate clips with tools/gen_clips.ps1"))?;
        let audio = clip_audio(&wav, clip_seconds, &path)?;

        for (label, langset) in &langsets {
            let cell = format!("clip_{clip_seconds}s.wav / {label}");

            // Each variant is a pair of decodes of the identical buffer. The
            // 1-thread set keeps the 40 ms variant; the live-thread set repeats
            // the two that the gate depends on.
            let mut one_thread_20: Option<Streamed> = None;
            let mut one_thread_40: Option<Streamed> = None;
            let mut live_thread_20: Option<Streamed> = None;

            for &threads in &thread_sets {
                models.set_threads(threads);
                let variants: &[(&str, usize, bool)] = if threads == 1 {
                    &[("fixed", 20, true), ("fixed", 40, true), ("real", 20, false)]
                } else {
                    &[("fixed", 20, true), ("real", 20, false)]
                };

                for &(variant, blocks, fixed) in variants {
                    let a = stream(models, &audio, blocks, beam, langset, fixed);
                    let b = stream(models, &audio, blocks, beam, langset, fixed);
                    let d = compare(&a, &b);
                    cells += 1;
                    let verdict = if !d.ok() {
                        "DIFFERS"
                    } else if !d.same_langs {
                        "lang event"
                    } else if !d.same_cuts {
                        "same text"
                    } else {
                        "identical"
                    };
                    println!(
                        "{:>2} {:<6} {:<8} {:<10} {:>6} {:>5} {:>5} {:>7} {:>7} {:<9} {:>5.1}s",
                        threads,
                        format!("{clip_seconds}s"),
                        label,
                        variant,
                        blocks,
                        a.word_count(),
                        b.word_count(),
                        a.word_count(),
                        a.commits.len(),
                        verdict,
                        a.wall_s + b.wall_s
                    );
                    if !d.ok() {
                        let msg = format!(
                            "{cell}, {variant} clock, {blocks} ms blocks, {threads} thread(s):\n    {}",
                            d.detail
                        );
                        if fixed { fixed_fails.push(msg) } else { real_fails.push(msg) }
                    } else if !d.same_langs || !d.same_cuts {
                        cross_notes.push(format!(
                            "{cell}, {variant} clock, {blocks} ms blocks, {threads} thread(s): {}",
                            d.detail
                        ));
                    }
                    if fixed && blocks == 20 {
                        if threads == 1 {
                            transcripts.push((cell.clone(), a.text()));
                            one_thread_20 = Some(a);
                        } else {
                            live_thread_20 = Some(a);
                        }
                    } else if fixed && blocks == 40 {
                        one_thread_40 = Some(a);
                    }
                }
            }

            // The 20 ms and 40 ms runs must also agree with each other: both are
            // cut into 40 ms engine frames before anything reaches the model, so
            // a difference here would mean push granularity leaks into the text.
            if let (Some(a), Some(b)) = (&one_thread_20, &one_thread_40) {
                let d = compare(a, b);
                if !d.ok() {
                    fixed_fails.push(format!(
                        "{cell}: 20 ms and 40 ms pushes disagree — push granularity changes the text\n    {}",
                        d.detail
                    ));
                }
            }

            // ...and so must one thread and the live thread count: nothing in a
            // pass may depend on which thread computed which value. Compared
            // under a constant clock, so a schedule difference cannot mask or
            // fake it.
            if let (Some(a), Some(b)) = (&one_thread_20, &live_thread_20) {
                let d = compare(a, b);
                if !d.ok() {
                    fixed_fails.push(format!(
                        "{cell}: 1 thread and {live_threads} threads disagree — the result depends on the thread count\n    {}",
                        d.detail
                    ));
                } else if !d.same_langs || !d.same_cuts {
                    cross_notes.push(format!(
                        "{cell}: 1 thread and {live_threads} threads agree on the words: {}",
                        d.detail
                    ));
                }
            }
        }
        println!();
    }

    // The transcript the fixed-clock decode produced, once per clip, so the
    // verdict above can be checked against what was actually written.
    println!("Transcripts (fixed clock, 20 ms pushes)");
    println!("{}", "-".repeat(118));
    for (cell, text) in &transcripts {
        println!("{cell}");
        let body = if text.trim().is_empty() { "(nothing recognized)" } else { text.trim() };
        print!("{}", wrap(body, 96, "    "));
        println!();
    }

    println!("Verdict");
    println!("{}", "-".repeat(118));
    println!(
        "  pairs that disagreed: {} fixed clock, {} measured clock ({} pairs run)",
        fixed_fails.len(),
        real_fails.len(),
        cells
    );
    println!();

    if fixed_fails.is_empty() {
        println!(
            "  PASS — with a constant clock every pair of decodes committed the same words: the text is reproducible on identical samples"
        );
        println!(
            "  (20 ms and 40 ms pushes also agree, as they must: both fill 40 ms engine frames)"
        );
        println!(
            "  (1 thread and the live path's thread count also agree, so nothing depends on which thread ran a step)"
        );
        if !cross_notes.is_empty() {
            println!();
            println!("  WARN — the words match, but the event stream around them does not:");
            for n in &cross_notes {
                println!("    {n}");
            }
            println!();
            println!(
                "  A language switch that appears between commits in one run and not the other\n  \
               means the language the engine picks at a re-decode is timing-dependent. The text\n  \
               here is unaffected, but on audio the two languages transcribe differently that\n  \
               could become a text difference — so run the live-vs-WAV gate in one language,\n  \
               or with a constant clock, where it can be held fixed."
            );
        }
        if !real_fails.is_empty() {
            println!();
            println!(
                "  NOTE — not a failure (G1-d): with the measured clock the schedule moved and {} pair(s)\n  \
               committed different words:",
                real_fails.len()
            );
            println!();
            for f in &real_fails {
                println!("  {f}");
            }
            println!();
            println!(
                "  The engine's arithmetic is reproducible: a constant clock gives one answer for one\n  \
               buffer. What is not reproducible is the re-decode schedule — a session keeps words a\n  \
               shorter re-decode would have dropped, so how often it re-decodes is part of its\n  \
               output. Identical audio can therefore commit different words under the wall clock,\n  \
               and a live-vs-WAV text comparison has to hold the clock fixed on both sides to\n  \
               mean anything. That is why only the constant-clock pairs decide this exit status."
            );
        }
    } else {
        println!(
            "  FAIL — with a constant clock, so this is the engine on identical samples and identical scheduling:"
        );
        println!();
        for f in &fixed_fails {
            println!("  {f}");
        }
        println!();
        println!(
            "  A difference under a constant clock is in the engine itself, not in the schedule:\n  \
             the same samples and the same re-decode points produced different words."
        );
        if !real_fails.is_empty() {
            println!();
            println!("  With the measured clock (reported, not gating):");
            println!();
            for f in &real_fails {
                println!("  {f}");
            }
        }
    }

    Ok(DeterminismOutcome { fixed: fixed_fails.len(), real: real_fails.len() })
}
