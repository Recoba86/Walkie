// SPDX-License-Identifier: GPL-3.0-or-later
//
// Walkie — Phase 0 feasibility spike.
//
// A console binary only: it proves the tinyasr engine loads and decodes on Windows
// x64 and measures how fast. There is deliberately no tray icon, no hotkey, no
// microphone capture and no text injection here — those are later phases of the
// specification.
//
// What it does:
//   1. loads models/en-fa.tzf + models/silero_vad.onnx and reports load time, the
//      languages the model declares, and the streaming chunk size;
//   2. decodes 16 kHz mono WAVs live through `tinyasr::Session` (push in 20-40 ms
//      blocks, then finish), printing committed words and the current language;
//   3. decodes the same audio through `tinyasr::Transcription` for comparison;
//   4. reports, per clip (3 s / 10 s / 30 s) and per thread count (1 and
//      min(physical cores - 1, 6)): model load time, resident memory, full-pass
//      real-time factor, finish() duration and push p95.
//
// With `--determinism` it instead decodes each clip twice and diffs the committed
// words: once under a constant clock, once under the measured one, at 20 and 40 ms
// push sizes, and at one thread and the live path's count. That is the Phase 1
// pre-check — the live-vs-WAV gate can only mean something if this engine answers
// the same buffer the same way twice in the configuration that ships. Only a
// constant-clock disagreement exits nonzero (PHASE1-PLAN.md G1-d).
//
// The engine's audio contract is mono f32, exactly 16 000 Hz, range [-1, 1].
// tinyasr does no resampling and no channel handling, so this program refuses
// anything else rather than silently degrading the transcript.
//
// The WAV reader, engine driving, text bookkeeping, Win32 queries and report
// helpers live in the `walkie` library this binary links against.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use walkie::SR;
use walkie::engine::{load_models, run_determinism, run_session, run_transcription};
use walkie::report::{mb, pct, wrap};
use walkie::sysinfo::{peak_working_set_bytes, physical_cores, working_set_bytes};
use walkie::wav::{clip_audio, read_wav};

/// Phase 0 gate: full-pass real-time factor, 10 s clip, one thread.
const GATE_RTF: f64 = 0.15;
/// Phase 0 gate: finish() duration in milliseconds.
const GATE_FINISH_MS: f64 = 700.0;

// ---------------------------------------------------------------------------
// Command line
// ---------------------------------------------------------------------------

struct Args {
    models_dir: PathBuf,
    clips_dir: PathBuf,
    asr_name: String,
    vad_name: String,
    blocks_ms: usize,
    beam: usize,
    langs: Vec<String>,
    seconds: Vec<u32>,
    threads: Option<usize>,
    determinism: bool,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            models_dir: PathBuf::from("models"),
            clips_dir: PathBuf::from("clips"),
            asr_name: String::from("en-fa.tzf"),
            vad_name: String::from("silero_vad.onnx"),
            blocks_ms: 20,
            beam: tinyasr::DEFAULT_BEAM,
            langs: vec![String::from("en"), String::from("fa")],
            seconds: vec![3, 10, 30],
            threads: None,
            determinism: false,
        }
    }
}

const USAGE: &str = "\
walkie-phase0 — Walkie Phase 0 feasibility spike (console only)

USAGE:
    walkie-phase0 [OPTIONS]

OPTIONS:
    --models <DIR>      directory holding the model files        [default: models]
    --clips <DIR>       directory holding the clip WAVs          [default: clips]
    --asr <NAME>        recogniser file name inside --models     [default: en-fa.tzf]
    --vad <NAME>        Silero VAD file name inside --models     [default: silero_vad.onnx]
    --blocks-ms <N>     audio fed to Session::push per call, ms  [default: 20]
    --beam <N>          beam width of the full-context pass      [default: 4]
    --langs <A,B>       languages to allow                       [default: en,fa]
    --seconds <A,B>     clip durations to benchmark, seconds     [default: 3,10,30]
    --threads <N>       use exactly N threads, instead of 1 and min(cores-1, 6)
    --determinism       run the fixed-clock determinism pre-check (Phase 1 step 0b)
                        instead of the benchmark
    --help              show this message

DETERMINISM PRE-CHECK (--determinism):
    The Phase 1 gate compares live speech against the same audio decoded from a
    WAV. That comparison can only mean something if this engine produces the same
    text from the same samples twice, so this mode decodes every clip twice and
    diffs the committed word stream. Three variants, for each clip and language
    set ({--langs} and the first language alone):

      fixed/20    constant clock, 20 ms pushes   — a pair of decodes
      fixed/40    constant clock, 40 ms pushes   — a pair, and cross-checked
                                                   against fixed/20
      real/20     measured clock, 20 ms pushes   — a pair, to show whether
                                                   ordinary timing jitter
                                                   changes the text

    fixed/20 and real/20 are then repeated at the live path's thread count
    (min(physical cores - 1, 6)), and that pair is compared with the single-
    thread run: nothing a pass computes may depend on which thread ran it.

    A constant clock removes the only external input the engine has: Session
    reads its clock to space re-decodes by how long they took, and to decide
    whether streaming can keep up. With `clock: None` it falls back to
    `Instant::now()` internally, so a fixed clock has to be passed in.
    Only a constant-clock pair decides the exit status: a measured-clock
    difference is reported as a note, because the re-decode schedule is an input
    of its own and the live-vs-WAV gate holds the clock fixed on both sides
    instead (PHASE1-PLAN.md G1-d).

EXIT CODES:
    0  everything ran and the Phase 0 gate passed (or every constant-clock pair matched)
    1  everything ran but the Phase 0 gate failed (or a constant-clock pair disagreed)
    2  the models or clips could not be loaded (missing, corrupt, wrong format)
";

fn parse_args() -> Result<Option<Args>, String> {
    let mut a = Args::default();
    let mut it = env::args().skip(1);
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--help" | "-h" => return Ok(None),
            "--models" => a.models_dir = PathBuf::from(value()?),
            "--clips" => a.clips_dir = PathBuf::from(value()?),
            "--asr" => a.asr_name = value()?,
            "--vad" => a.vad_name = value()?,
            "--blocks-ms" => {
                a.blocks_ms = value()?.parse().map_err(|e| format!("--blocks-ms: {e}"))?;
                if !(20..=40).contains(&a.blocks_ms) {
                    return Err(format!(
                        "--blocks-ms {} is outside 10..=40; the benchmark measures push latency of 20-40 ms blocks",
                        a.blocks_ms
                    ));
                }
            }
            "--beam" => a.beam = value()?.parse().map_err(|e| format!("--beam: {e}"))?,
            "--langs" => {
                a.langs = value()?
                    .split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "--seconds" => {
                a.seconds = value()?
                    .split(',')
                    .map(|s| s.trim().parse::<u32>())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| format!("--seconds: {e}"))?;
            }
            "--threads" => {
                a.threads = Some(value()?.parse().map_err(|e| format!("--threads: {e}"))?);
            }
            "--determinism" => a.determinism = true,
            other => return Err(format!("unknown argument {other:?} (try --help)")),
        }
    }
    Ok(Some(a))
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
    let args = match parse_args()? {
        Some(a) => a,
        None => {
            print!("{USAGE}");
            return Ok(true);
        }
    };

    let cores = physical_cores();
    let logical = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0);
    let thread_counts: Vec<usize> = match args.threads {
        Some(n) => vec![n.max(1)],
        None => vec![1, cores.saturating_sub(1).clamp(1, 6)],
    };

    println!("Walkie Phase 0 — tinyasr feasibility spike");
    println!("cpu             : {}", env::var("PROCESSOR_IDENTIFIER").unwrap_or_else(|_| "unknown".into()));
    println!("cores           : {cores} physical, {logical} logical");
    println!(
        "thread configs  : {}",
        thread_counts.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", ")
    );
    println!("push block      : {} ms", args.blocks_ms);
    println!("beam            : {}", args.beam);
    println!("languages asked : {}", args.langs.join(", "));

    let t_models = Instant::now();
    let (mut models, stats) = load_models(&args.models_dir, &args.asr_name, &args.vad_name)?;
    let total_load_ms = t_models.elapsed().as_secs_f64() * 1000.0;
    let rss_after_load = working_set_bytes();

    println!();
    println!("model file      : {} ({})", args.models_dir.join(&args.asr_name).display(), mb(stats.asr_len));
    println!("vad file        : {} ({})", args.models_dir.join(&args.vad_name).display(), mb(stats.vad_len));
    println!("engine version  : {}", tinyasr::version());
    println!("langs declared  : {}", stats.langs.join(", "));
    println!("streaming chunk : {} ms", stats.chunk_ms);
    println!(
        "model load      : {:.0} ms total (read {:.0} ms + parse {:.0} ms)",
        total_load_ms, stats.read_ms, stats.load_ms
    );
    println!("working set     : {} after load", mb(rss_after_load));

    // The model must declare the languages we are about to ask for; otherwise
    // every language-specific measurement would be meaningless.
    for want in &args.langs {
        if !stats.langs.iter().any(|l| l.eq_ignore_ascii_case(want)) {
            return Err(format!(
                "this model declares {:?}, not {want:?} — ask for --langs {}",
                stats.langs,
                stats.langs.join(",")
            ));
        }
    }

    if args.determinism {
        let outcome =
            run_determinism(&mut models, &args.clips_dir, &args.seconds, args.beam, &args.langs, rss_after_load)?;
        return Ok(outcome.passes());
    }

    println!();
    println!(
        "{:<4} {:<6} {:<12} {:>7} {:>7} {:>7} {:>9} {:>9} {:>9} {:>8} {:>6} {:>6}",
        "t", "clip", "path", "wall", "audio", "RTF", "push mean", "push p95", "push max", "finish", "slow", "words"
    );
    println!("{}", "-".repeat(118));
    println!(
        "     RTF: live = streaming + re-decodes as the key is held; full-pass = one full-context pass over the clip."
    );
    println!(
        "     slow = pushes over 100 ms. 20 ms blocks: the engine only decodes whole 40 ms frames, so half the\n     \
         pushes are no-ops and the push distribution is bimodal."
    );

    let mut gate_full_rtf = f64::NAN;
    let mut gate_live_rtf = f64::NAN;
    let mut gate_finish = f64::NAN;
    let mut transcripts: Vec<(usize, u32, &'static str, String, String)> = Vec::new();

    for &threads in &thread_counts {
        // set_threads must run while no session is alive.
        models.set_threads(threads);

        for &seconds in &args.seconds {
            let path = args.clips_dir.join(format!("clip_{seconds}s.wav"));
            let wav = read_wav(&path).map_err(|e| format!("{e}\n  generate clips with tools/gen_clips.ps1"))?;
            let audio = clip_audio(&wav, seconds, &path)?;

            println!(
                "     clip {}: {} Hz, {} channel(s), {} bit, {:.2} s of audio",
                path.file_name().and_then(|n| n.to_str()).unwrap_or("clip"),
                wav.rate,
                wav.channels,
                wav.bits,
                wav.samples.len() as f64 / SR as f64
            );
            if wav.repaired > 0 {
                println!("     note: {} sample(s) in {} were out of range or not finite and were repaired", wav.repaired, path.display());
            }

            let session = run_session(&models, &audio, args.blocks_ms, args.beam, &args.langs);
            let transcription = run_transcription(&models, &audio, args.beam, &args.langs);

            for run in [&session, &transcription] {
                let mut push = run.push_ms.clone();
                push.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let mean = if run.push_ms.is_empty() {
                    0.0
                } else {
                    run.push_ms.iter().sum::<f64>() / run.push_ms.len() as f64
                };
                let slow = run.push_ms.iter().filter(|&&t| t > 100.0).count();
                println!(
                    "{:<4} {:<6} {:<12} {:>6.2}s {:>6.2}s {:>7.3} {:>8.1}ms {:>8.1}ms {:>8.1}ms {:>6.0}ms {:>6} {:>6}",
                    threads,
                    format!("{seconds}s"),
                    run.mode,
                    run.wall_s,
                    run.audio_s,
                    run.rtf,
                    mean,
                    pct(&push, 0.95),
                    push.last().copied().unwrap_or(0.0),
                    run.finish_ms,
                    slow,
                    run.text.words,
                );
                transcripts.push((
                    threads,
                    seconds,
                    run.mode,
                    run.text.lang.clone(),
                    run.text.text.clone(),
                ));
            }

            // The gate's RTF is the full-pass figure (one full-context pass over
            // the clip, as §19 measures the engine); finish() is the live path's.
            if threads == 1 && seconds == 10 {
                gate_full_rtf = transcription.rtf;
                gate_live_rtf = session.rtf;
                gate_finish = session.finish_ms;
            }
        }
        println!();
    }

    println!("Transcripts");
    println!("{}", "-".repeat(110));
    for (threads, seconds, mode, lang, text) in &transcripts {
        let header = format!("[t={threads} {seconds}s {mode} lang={lang}]");
        println!("{header}");
        let body = if text.trim().is_empty() { "(nothing recognized)" } else { text.trim() };
        print!("{}", wrap(body, 96, "    "));
        println!();
    }

    let rss_peak = peak_working_set_bytes();
    println!("working set     : {} now, {} peak", mb(working_set_bytes()), mb(rss_peak));

    // ---- gate -------------------------------------------------------------
    let rtf_ok = gate_full_rtf.is_finite() && gate_full_rtf <= GATE_RTF;
    let finish_ok = gate_finish.is_finite() && gate_finish <= GATE_FINISH_MS;

    println!();
    println!("Phase 0 gate");
    println!("{}", "-".repeat(110));
    println!(
        "  model loads on Windows x64          : yes ({} languages, {} ms chunk, {:.0} ms to load)",
        stats.langs.len(),
        stats.chunk_ms,
        total_load_ms
    );
    println!(
        "  full-pass RTF <= {GATE_RTF:.2} (10 s, 1 thread) : {} ({gate_full_rtf:.3})",
        if rtf_ok { "PASS" } else { "FAIL" }
    );
    println!("  (live session RTF, same run)        : {gate_live_rtf:.3} — CPU spent while the key is held");
    println!(
        "  finish() <= {GATE_FINISH_MS:.0} ms                 : {} ({gate_finish:.0} ms)",
        if finish_ok { "PASS" } else { "FAIL" }
    );
    println!(
        "  overall                             : {}",
        if rtf_ok && finish_ok { "GATE PASSES" } else { "GATE FAILS" }
    );

    Ok(rtf_ok && finish_ok)
}
