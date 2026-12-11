// SPDX-License-Identifier: GPL-3.0-or-later
//
// Walkie — Phase 1: capture device enumeration and the live loopback test.
//
// The pipeline (§6.2) opens the default input device in whatever format WASAPI
// hands it, downmixes it, resamples it to tinyasr's audio contract (mono f32,
// exactly 16 000 Hz) and pushes it into a ring the decoder drains in 20 ms
// blocks. `devices` reports what this machine offers; `--loopback-test` runs the
// whole path against the real microphone.
//
// The loopback test is also Gate 1's instrument. It writes the exact samples it
// fed to `Session` to a 32-bit float WAV as it goes, then decodes that WAV in the
// same process with the same settings, so "live" and "WAV" differ only in how the
// audio arrived — not in sample rate, channel layout, resampler or block sizes.
// The tap sits after resampling, on the ring's output, which is the only place
// where that claim is true.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{SampleFormat, SupportedBufferSize, SupportedStreamConfigRange};
use tinyasr::Session;

use walkie::SR;
use walkie::capture;
use walkie::engine::{self, Streamed};
use walkie::report::{pct, wrap};
use walkie::sysinfo::physical_cores;
use walkie::wav::{read_wav, write_f32_wav};

const USAGE: &str = "\
walkie-phase1 — Walkie Phase 1 (audio capture pipeline)

USAGE:
    walkie-phase1 devices                      list input devices and formats
    walkie-phase1 --loopback-test [OPTIONS]    capture, transcribe live, compare
    walkie-phase1 --help                       show this message

OPTIONS (--loopback-test):
    --models <DIR>      directory holding the model files     [default: models]
    --asr <NAME>        recogniser file name inside --models  [default: en-fa.tzf]
    --vad <NAME>        Silero VAD file name inside --models  [default: silero_vad.onnx]
    --langs <A,B>       languages to allow                    [default: en]
    --beam <N>          beam width                            [default: 4]
    --threads <N>       threads for the engine  [default: min(physical cores - 1, 6)]
    --seconds <S>       capture for S seconds; 0 waits for Enter   [default: 10]
    --blocks-ms <N>     audio fed to Session::push per call, ms    [default: 20]
    --device <TEXT>     pick the input device by part of its name  [default: system default]
    --tap <PATH>        where to write the captured 16 kHz audio  [default: .scratch/loopback-tap.wav]
    --fixed-clock       run both sides with a constant clock (gate rule G1-a)
    --help              show this message

THE LOOPBACK TEST
    Captures from the microphone, feeds tinyasr::Session in 20 ms blocks while the
    audio arrives, and writes every sample it pushed to --tap as a 32-bit float
    WAV. It then decodes that WAV through the same code path and compares the two
    word by word: text, join flags, commit boundaries and language per commit.

    --fixed-clock makes both sides read 0.0 from the engine's clock. That removes
    the re-decode schedule, which is the engine's only external input, so any
    remaining difference is in the capture path. This is G1-a: it must match
    exactly, and it is how you tell a pipeline bug from the engine's own timing
    sensitivity (see walkie-phase0 --determinism).

    Without --fixed-clock both sides run as the product will (measured clock):
    G1-b. There the words must be identical too, except that on audio longer than
    10 s a single trailing word may differ — the engine is known to add or drop
    one there (PHASE1-PLAN.md, finding 4).

EXIT CODES:
    0  the run completed and the applicable gate rule passed
    1  the run completed but live and WAV disagreed
    2  the models, the device or the tap could not be used
";

// ---------------------------------------------------------------------------
// Command line
// ---------------------------------------------------------------------------

struct LoopArgs {
    models_dir: PathBuf,
    asr: String,
    vad: String,
    langs: Vec<String>,
    beam: usize,
    threads: Option<usize>,
    seconds: f64,
    blocks_ms: usize,
    device: Option<String>,
    tap: PathBuf,
    fixed_clock: bool,
}

impl Default for LoopArgs {
    fn default() -> Self {
        LoopArgs {
            models_dir: PathBuf::from("models"),
            asr: String::from("en-fa.tzf"),
            vad: String::from("silero_vad.onnx"),
            langs: vec![String::from("en")],
            beam: tinyasr::DEFAULT_BEAM,
            threads: None,
            seconds: 10.0,
            blocks_ms: 20,
            device: None,
            tap: PathBuf::from(".scratch/loopback-tap.wav"),
            fixed_clock: false,
        }
    }
}

enum Cmd {
    Devices,
    Loopback(LoopArgs),
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<bool, String> {
    match parse()? {
        None => {
            print!("{USAGE}");
            Ok(true)
        }
        Some(Cmd::Devices) => devices().map(|()| true),
        Some(Cmd::Loopback(args)) => loopback(args),
    }
}

fn parse() -> Result<Option<Cmd>, String> {
    let mut it = env::args().skip(1);
    let Some(first) = it.next() else {
        return Ok(None);
    };
    match first.as_str() {
        "--help" | "-h" => Ok(None),
        "devices" => Ok(Some(Cmd::Devices)),
        "--loopback-test" => {
            let mut a = LoopArgs::default();
            while let Some(flag) = it.next() {
                let mut value = || it.next().ok_or_else(|| format!("{flag} needs a value"));
                match flag.as_str() {
                    "--help" | "-h" => return Ok(None),
                    "--models" => a.models_dir = PathBuf::from(value()?),
                    "--asr" => a.asr = value()?,
                    "--vad" => a.vad = value()?,
                    "--langs" => {
                        a.langs = value()?
                            .split(',')
                            .map(|s| s.trim().to_owned())
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                    "--beam" => a.beam = value()?.parse().map_err(|e| format!("--beam: {e}"))?,
                    "--threads" => {
                        a.threads = Some(value()?.parse().map_err(|e| format!("--threads: {e}"))?)
                    }
                    "--seconds" => {
                        a.seconds = value()?.parse().map_err(|e| format!("--seconds: {e}"))?;
                    }
                    "--blocks-ms" => {
                        a.blocks_ms = value()?.parse().map_err(|e| format!("--blocks-ms: {e}"))?;
                        if !(10..=40).contains(&a.blocks_ms) {
                            return Err(format!(
                                "--blocks-ms {} is outside 10..=40; the engine works in 40 ms frames",
                                a.blocks_ms
                            ));
                        }
                    }
                    "--device" => a.device = Some(value()?),
                    "--tap" => a.tap = PathBuf::from(value()?),
                    "--fixed-clock" => a.fixed_clock = true,
                    other => return Err(format!("unknown argument {other:?} (try --help)")),
                }
            }
            if a.langs.is_empty() {
                return Err(String::from("--langs is empty"));
            }
            if !a.seconds.is_finite() || a.seconds < 0.0 {
                return Err(String::from("--seconds must be a non-negative finite number"));
            }
            Ok(Some(Cmd::Loopback(a)))
        }
        other => Err(format!("unknown command {other:?}\n  try `walkie-phase1 --help`")),
    }
}

// ---------------------------------------------------------------------------
// devices
// ---------------------------------------------------------------------------

fn devices() -> Result<(), String> {
    let host = cpal::default_host();

    let t = Instant::now();
    let default = host.default_input_device();
    // cpal 0.15 has no stable device identifier (DeviceId arrives in 0.16), so
    // the default device is recognised by name. Phase 1 only prints it; storing
    // an identity is a Phase 3 config concern.
    let default_name = default.as_ref().and_then(|d| d.name().ok());
    let all: Vec<cpal::Device> = host
        .input_devices()
        .map_err(|e| format!("could not enumerate input devices: {e}"))?
        .collect();
    let enum_ms = t.elapsed().as_secs_f64() * 1000.0;

    println!("Walkie Phase 1 — capture devices");
    println!();
    println!("host api        : {}", host.id().name());
    println!("input devices   : {}", all.len());
    println!("enumeration     : {enum_ms:.0} ms (default lookup + device names)");
    match &default_name {
        Some(name) => println!("default input   : {name}"),
        None => println!("default input   : none"),
    }
    println!();

    if all.is_empty() {
        println!("No input devices were enumerated.");
        println!("  If a microphone is connected, Windows may be blocking access:");
        println!("  Settings > Privacy & security > Microphone  (ms-settings:privacy-microphone)");
        return Ok(());
    }
    if default_name.is_none() {
        println!("A device exists but none is set as the default input.");
        println!("  The pipeline falls back to the first enumerated device in that case.");
        println!();
    }

    for (i, dev) in all.iter().enumerate() {
        let name = dev.name().unwrap_or_else(|e| format!("<unnamed: {e}>"));
        let is_default = default_name.as_deref() == Some(name.as_str());
        println!("[{i}] {name}{}", if is_default { "   <- default" } else { "" });
        match dev.default_input_config() {
            Ok(cfg) => println!(
                "    default format : {} Hz, {} channel(s), {}, buffer {}",
                cfg.sample_rate().0,
                cfg.channels(),
                sample_format(cfg.sample_format()),
                buffer_size(cfg.buffer_size().to_owned()),
            ),
            Err(e) => println!("    default format : unavailable ({e})"),
        }
        match dev.supported_input_configs() {
            Ok(ranges) => {
                let ranges: Vec<SupportedStreamConfigRange> = ranges.collect();
                let native_16k = ranges.iter().any(|r| {
                    r.channels() == 1
                        && r.min_sample_rate().0 <= 16_000
                        && 16_000 <= r.max_sample_rate().0
                });
                println!(
                    "    supported      : {} config range(s), 16 kHz mono: {}",
                    ranges.len(),
                    if native_16k { "yes" } else { "no (must resample)" }
                );
                const SHOWN: usize = 8;
                for r in ranges.iter().take(SHOWN) {
                    println!(
                        "      {:>6}-{:<6} Hz, {} ch, {}, buffer {}",
                        r.min_sample_rate().0,
                        r.max_sample_rate().0,
                        r.channels(),
                        sample_format(r.sample_format()),
                        buffer_size(r.buffer_size().to_owned()),
                    );
                }
                if ranges.len() > SHOWN {
                    println!("      ... {} more", ranges.len() - SHOWN);
                }
            }
            Err(e) => println!("    supported      : unavailable ({e})"),
        }
        println!();
    }

    Ok(())
}

/// cpal has no `Display` for `SampleFormat`; `Debug` is already `F32`, `I16`, ...
fn sample_format(f: SampleFormat) -> String {
    format!("{f:?}").to_lowercase()
}

fn buffer_size(b: SupportedBufferSize) -> String {
    match b {
        SupportedBufferSize::Range { min, max } => format!("{min}-{max} frames"),
        SupportedBufferSize::Unknown => "unspecified".to_owned(),
    }
}

// ---------------------------------------------------------------------------
// --loopback-test
// ---------------------------------------------------------------------------

fn loopback(a: LoopArgs) -> Result<bool, String> {
    let cores = physical_cores();
    let logical = thread::available_parallelism().map(|n| n.get()).unwrap_or(0);
    let threads = a.threads.unwrap_or_else(|| cores.saturating_sub(1).clamp(1, 6)).max(1);

    println!("Walkie Phase 1 — live loopback test");
    println!(
        "cpu             : {}",
        env::var("PROCESSOR_IDENTIFIER").unwrap_or_else(|_| "unknown".into())
    );
    println!("cores           : {cores} physical, {logical} logical");
    println!("threads         : {threads}");
    println!("beam            : {}", a.beam);
    println!("languages       : {}", a.langs.join(", "));
    println!("push blocks     : {} ms", a.blocks_ms);
    println!(
        "clock           : {}",
        if a.fixed_clock {
            "constant, both sides (G1-a)"
        } else {
            "measured, both sides (G1-b, what ships)"
        }
    );

    let t_models = Instant::now();
    let (mut models, stats) = engine::load_models(&a.models_dir, &a.asr, &a.vad)?;
    println!(
        "model load      : {:.0} ms, {} languages declared ({})",
        t_models.elapsed().as_secs_f64() * 1000.0,
        stats.langs.len(),
        stats.langs.join(", ")
    );
    for want in &a.langs {
        if !stats.langs.iter().any(|l| l.eq_ignore_ascii_case(want)) {
            return Err(format!(
                "this model declares {:?}, not {want:?} — ask for --langs {}",
                stats.langs,
                stats.langs.join(",")
            ));
        }
    }
    // set_threads must run while no session is alive.
    models.set_threads(threads);

    // ---- capture ----------------------------------------------------------
    let (mut capture, consumer) = capture::start(a.device.as_deref())?;
    let info = capture.info.clone();
    println!();
    println!("device          : {} ({})", info.device, info.host);
    println!("format          : {} Hz, {} channel(s), {}, buffer default", info.rate, info.channels, info.format);
    println!("device open     : {:.0} ms to playing", info.open_ms);
    if info.resampled {
        println!(
            "resample        : {} Hz -> {} Hz, {} frame chunks, tail flushed at stop",
            info.rate, SR, info.chunk
        );
    } else {
        println!("resample        : none — the device is already at {SR} Hz");
    }
    println!(
        "rings           : {:.0} s device-rate, {:.0} s at {SR} Hz",
        capture::RAW_RING_SECONDS as f64,
        capture::OUT_RING_SECONDS as f64
    );

    let block = (SR * a.blocks_ms / 1000).max(1);
    let mut blockbuf = vec![0.0f32; block];
    let mut filled = 0usize;
    let mut tap: Vec<f32> = Vec::new();
    let mut acc = Streamed::default();
    let mut push_ms: Vec<f64> = Vec::new();

    let langs: Vec<&str> = a.langs.iter().map(String::as_str).collect();
    let mut session = Session::new(&models, &langs, engine::options(a.beam, a.fixed_clock));
    acc.set_lang(session.lang());

    println!();
    if a.seconds > 0.0 {
        println!("Speak now — capturing for {:.0} s …", a.seconds);
    } else {
        println!("Speak now — press Enter in this window to stop …");
    }

    let stop_now = Arc::new(AtomicBool::new(false));
    if a.seconds <= 0.0 {
        let flag = stop_now.clone();
        thread::spawn(move || {
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            flag.store(true, Ordering::Relaxed);
        });
    }
    let deadline = Instant::now() + Duration::from_secs_f64(a.seconds.max(0.0));

    while !stop_now.load(Ordering::Relaxed) && (a.seconds <= 0.0 || Instant::now() < deadline) {
        let n = consumer.read(&mut blockbuf[filled..]);
        if n == 0 {
            thread::sleep(Duration::from_millis(2));
            continue;
        }
        filled += n;
        if filled == block {
            let t = Instant::now();
            // The tap and the session get the same bytes in the same order.
            tap.extend_from_slice(&blockbuf);
            acc.absorb(session.push(&blockbuf));
            push_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            filled = 0;
        }
    }

    // ---- stop, drain, finish ----------------------------------------------
    let summary = capture.stop()?;
    loop {
        let n = consumer.read(&mut blockbuf[filled..]);
        if n == 0 {
            if consumer.is_closed() && consumer.available() == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(1));
            continue;
        }
        filled += n;
        if filled == block {
            let t = Instant::now();
            tap.extend_from_slice(&blockbuf);
            acc.absorb(session.push(&blockbuf));
            push_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            filled = 0;
        }
    }
    // A last partial block is still audio: ship it rather than lose it.
    if filled > 0 {
        let t = Instant::now();
        tap.extend_from_slice(&blockbuf[..filled]);
        acc.absorb(session.push(&blockbuf[..filled]));
        push_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let t_finish = Instant::now();
    acc.absorb(session.finish());
    acc.finish_ms = t_finish.elapsed().as_secs_f64() * 1000.0;
    acc.end_lang = session.lang().to_owned();
    drop(session);

    let audio_s = tap.len() as f64 / SR as f64;
    let decode_s = push_ms.iter().sum::<f64>() / 1000.0 + acc.finish_ms / 1000.0;
    acc.wall_s = decode_s;

    println!();
    println!(
        "capture         : {:.2} s — {} callbacks, {} frames ({:.1} ms each), first callback {:.0} ms after start with {} frames, max {}",
        summary.elapsed_ms / 1000.0,
        summary.callbacks,
        summary.frames,
        if summary.callbacks > 0 {
            summary.frames as f64 / summary.callbacks as f64 / info.rate as f64 * 1000.0
        } else {
            0.0
        },
        summary.first_ms,
        summary.first_frames,
        summary.max_frames
    );
    println!(
        "ring            : {} sample(s) dropped before resampling, {} after; {} samples at {SR} Hz produced",
        summary.dropped_in, summary.dropped_out, summary.written_out
    );
    if summary.errors > 0 {
        println!(
            "stream errors   : {} ({})",
            summary.errors,
            summary.error.as_deref().unwrap_or("no message")
        );
    }
    if summary.dropped_in > 0 || summary.dropped_out > 0 {
        println!(
            "  NOTE: audio was dropped, so this run did not transcribe everything the microphone\n  \
                captured. The live/WAV comparison still holds — both sides see the tap — but the\n  \
                device-open latency or a stalled decoder is worth looking at."
        );
    }

    // ---- the tap ----------------------------------------------------------
    if let Some(dir) = a.tap.parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
    }
    write_f32_wav(&a.tap, &tap, SR as u32)?;

    let mut sorted = push_ms.clone();
    sorted.sort_by(|x, y| x.partial_cmp(y).unwrap());
    println!();
    println!(
        "live            : {} word(s) in {} commit(s), {} push(es) (mean {:.1} ms, p95 {:.1} ms, max {:.1} ms), decode {:.2} s ({:.3} of real time), finish {:.0} ms",
        acc.word_count(),
        acc.commits.len(),
        push_ms.len(),
        if push_ms.is_empty() { 0.0 } else { push_ms.iter().sum::<f64>() / push_ms.len() as f64 },
        pct(&sorted, 0.95),
        sorted.last().copied().unwrap_or(0.0),
        decode_s,
        if audio_s > 0.0 { decode_s / audio_s } else { 0.0 },
        acc.finish_ms
    );
    println!(
        "tap             : {} — {} sample(s) at {SR} Hz ({:.2} s), 32-bit float so the WAV is bit-exact",
        a.tap.display(),
        tap.len(),
        audio_s
    );

    // ---- the same audio, from a file --------------------------------------
    let wav = read_wav(&a.tap)?;
    let t_wav = Instant::now();
    let from_wav = engine::stream(&models, &wav.samples, a.blocks_ms, a.beam, &a.langs, a.fixed_clock);
    let wav_s = t_wav.elapsed().as_secs_f64();
    println!(
        "wav             : {} word(s) in {} commit(s), decode {:.2} s ({:.3} of real time)",
        from_wav.word_count(),
        from_wav.commits.len(),
        wav_s,
        if audio_s > 0.0 { wav_s / audio_s } else { 0.0 }
    );

    // ---- comparison -------------------------------------------------------
    let diff = engine::compare(&acc, &from_wav);
    println!();
    println!("Live vs WAV");
    println!("{}", "-".repeat(118));
    println!(
        "  compared      : {} live word(s), {} from the WAV — text, join flags, commit boundaries, language per commit",
        acc.word_count(),
        from_wav.word_count()
    );
    if diff.same_words {
        println!("  words         : identical");
    } else {
        println!("  words         : differ");
        for line in diff.detail.lines() {
            println!("    {line}");
        }
    }
    if diff.same_words && !diff.same_cuts {
        println!("  commits       : the same words cut into different commits");
        println!("    {}", diff.detail);
    }
    if diff.same_words && !diff.same_langs {
        println!("  language      : the same words, different language events");
        println!("    {}", diff.detail);
    }
    println!("  last words    : live …{}", tail_text(&acc, 8));
    println!("                  wav  …{}", tail_text(&from_wav, 8));

    if !diff.same_words {
        println!();
        println!("  live text     :");
        print!("{}", wrap(&body(&acc.text()), 96, "    "));
        println!();
        println!("  wav text      :");
        print!("{}", wrap(&body(&from_wav.text()), 96, "    "));
        println!();
    }

    // ---- gate 1, for this run --------------------------------------------
    let lang_ok = asked_language(&acc, &a.langs) && asked_language(&from_wav, &a.langs);
    let tail = one_word_tail(&acc, &from_wav);
    // PHASE1-PLAN.md G1-b: only clips longer than 10 s get the tolerance, because
    // that is the only length where the engine's flake was ever observed.
    let tolerance_applies = audio_s > 10.5;

    let (pass, rule, verdict) = if a.fixed_clock {
        (
            diff.same_words && diff.same_cuts && diff.same_langs && lang_ok,
            "G1-a pipeline fidelity (constant clock, strict)",
            if diff.same_words && diff.same_cuts && diff.same_langs {
                String::from("identical words, commit boundaries and language")
            } else {
                String::from("the two arrivals of the same samples did not decode identically")
            },
        )
    } else if diff.same_words {
        (lang_ok, "G1-b shipping configuration (measured clock)", String::from("identical words"))
    } else if tolerance_applies {
        match &tail {
            Some(word) => (
                lang_ok,
                "G1-b shipping configuration (measured clock)",
                format!("one trailing word differs ({word:?}) — the tolerance PHASE1-PLAN.md allows past 10 s"),
            ),
            None => (
                false,
                "G1-b shipping configuration (measured clock)",
                String::from("the difference is not a single trailing word"),
            ),
        }
    } else {
        (
            false,
            "G1-b shipping configuration (measured clock)",
            String::from("audio under 10 s must match exactly; no tolerance applies"),
        )
    };

    println!();
    println!("Gate 1 — this run");
    println!("{}", "-".repeat(118));
    println!(
        "  G1-c language : {} — asked for {:?}; live {:?} → {}, wav {:?} → {}",
        if lang_ok { "PASS" } else { "FAIL" },
        a.langs.first().map(String::as_str).unwrap_or(""),
        acc.langs,
        acc.end_lang,
        from_wav.langs,
        from_wav.end_lang
    );
    println!("  {rule:<24}: {} — {}", if pass { "PASS" } else { "FAIL" }, verdict);
    println!("  overall       : {}", if pass { "PASS" } else { "FAIL" });
    if audio_s < 1.0 {
        println!();
        println!("  NOTE: less than a second of audio was captured, which proves little. Gate 1 wants");
        println!("  3 s, 10 s and 30 s clips on three machines, with real speech in each.");
    }

    Ok(pass)
}

/// The last `n` committed words, spaced by the library's join rule.
fn tail_text(s: &Streamed, n: usize) -> String {
    let words = s.words();
    let lo = words.len().saturating_sub(n);
    let mut out = String::new();
    for w in &words[lo..] {
        if !out.is_empty() && !w.1 {
            out.push(' ');
        }
        out.push_str(&w.0);
    }
    if out.is_empty() { String::from("(nothing)") } else { out }
}

/// Some text, or a marker when the engine committed nothing.
fn body(text: &str) -> String {
    if text.trim().is_empty() { String::from("(nothing recognized)") } else { text.trim().to_owned() }
}

/// G1-c: every commit, and the session at the end, is in the one language asked.
fn asked_language(s: &Streamed, asked: &[String]) -> bool {
    if asked.is_empty() {
        return false;
    }
    let allowed = |lang: &str| asked.iter().any(|w| lang.eq_ignore_ascii_case(w));
    s.langs.iter().all(|l| allowed(l)) && allowed(&s.end_lang)
}

/// `Some(word)` when the two streams differ by exactly one trailing word, which
/// is the only difference the engine has ever been measured to produce.
fn one_word_tail(a: &Streamed, b: &Streamed) -> Option<String> {
    let (wa, wb) = (a.words(), b.words());
    let (long, short) = if wa.len() == wb.len() + 1 {
        (&wa, &wb)
    } else if wb.len() == wa.len() + 1 {
        (&wb, &wa)
    } else {
        return None;
    };
    let same = short.iter().zip(long.iter()).all(|(x, y)| x.0 == y.0 && x.1 == y.1);
    if !same {
        return None;
    }
    long.last().map(|w| w.0.clone())
}
