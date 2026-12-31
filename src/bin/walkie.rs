// SPDX-License-Identifier: GPL-3.0-or-later
//
// Walkie — hold to talk, text at the caret.
//
// The application is a window now, not a console banner. A double-click shows the
// window; the tray icon stays; the chord works from any application. Nothing a
// person needs to do requires a terminal, and no option below is needed: the
// window has the settings, the languages and the switches.
//
// One channel carries everything: the hook posts Down/Up, the tray and the window
// post commands, a download posts its progress, and this loop is the only reader.
// That is why the state machine lives in exactly one place, and why a language
// change or a new shortcut needs no restart — the next `Session` is built from the
// config as it stands when the key goes down.
//
// Two modes (§11.3). `realtime` draws the words the engine has heard so far in a
// strip near the bottom of the screen while the chord is held, so a wrong
// transcription is visible while speaking rather than after the fact; `release`
// shows only the recording pill and types on release. The injected text is the
// committed text in both modes — a partial is never typed.
//
// The language is not chosen. The audio decides which model writes it (see
// `langs` and `ptt`), so Persian is written in Persian and Chinese in Chinese
// with the keyboard left in English.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    walkie::platform::macos::run_app()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() -> ExitCode {
    eprintln!("Walkie desktop UI supports Windows and macOS.");
    ExitCode::from(2)
}

#[cfg(windows)]
fn main() -> ExitCode {
    win_app::main()
}

#[cfg(windows)]
mod win_app {
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;
use std::thread;

use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, GetLastError};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MessageBoxW};

use walkie::ai_polish;
use walkie::dictation;
use walkie::translation;
use walkie::app::{Cmd, Event, Settings};
use walkie::capture;
use walkie::config::{self, Config};
use walkie::history::HistoryStore;
use walkie::langs::{self, Detector, Pools};
use walkie::platform::autostart;
use walkie::platform::home;
use walkie::platform::hotkey::{self, Chord, Ptt};
use walkie::platform::indicator::{self, Indicator};
use walkie::platform::inject;
use walkie::platform::overlay::{self, Overlay};
use walkie::platform::settings::{self, SettingsWindow};
use walkie::platform::sound::{self, Cue};
use walkie::platform::tray::{self, Tray};
use walkie::polish::{SnippetRule, VocabRule};
use walkie::ptt::{self, End};
use walkie::sysinfo::physical_cores;
use walkie::update::{self, UpdateCheck};

const USAGE: &str = "\
Walkie — hold to talk

USAGE:
    Walkie [OPTIONS]

    Starts resident: the window opens, a tray icon appears, the chord is armed,
    and text is typed into whatever window has focus when you release the chord.
    The languages and the settings are in the window; no option below is needed.

OPTIONS (override the config file for this run only):
    --models <DIR>      folder holding the model files
                        [default: models next to the exe, then the working folder]
    --vad <NAME>        Silero VAD file inside --models   [default: silero_vad.onnx]
    --pack <FILE>       the model to start in             [default: the last one used]
    --beam <N>          beam width                        [default: 4]
    --threads <N>       engine threads  [default: min(physical cores - 1, 6)]
    --device <TEXT>     input device by part of its name  [default: system default]
    --chord <CHORD>     hold-to-talk chord                [default: ctrl+alt+d]
    --blocks-ms <N>     audio per Session::push, ms       [default: 20]
    --max-hold <S>      safety cap on one hold, seconds   [default: 180]
    --mode <MODE>       realtime | release                [default: realtime]
    --dry-run           show the text in the window instead of typing it
    --once              stop after one utterance
    --no-tray           no tray icon
    --background        start without showing the window (the autostart value)
    --help              show this message

LANGUAGE
    The spoken language is detected from the audio and the matching model file is
    loaded. With no model for that language, the last one used is kept. Downloads
    are one click each in the window's language list.
";

struct Args {
    models_dir: PathBuf,
    /// `--models` was given, so the default search must not replace it.
    models_given: bool,
    vad: String,
    pack: Option<String>,
    beam: Option<usize>,
    threads: Option<usize>,
    device: Option<String>,
    chord: Option<Chord>,
    blocks_ms: Option<usize>,
    max_hold_s: Option<f64>,
    mode: Option<String>,
    dry_run: bool,
    once: bool,
    no_tray: bool,
    background: bool,
}

impl Args {
    fn parse(argv: Vec<String>) -> Result<Args, String> {
        let mut a = Args {
            models_dir: PathBuf::from("models"),
            models_given: false,
            vad: String::from("silero_vad.onnx"),
            pack: None,
            beam: None,
            threads: None,
            device: None,
            chord: None,
            blocks_ms: None,
            max_hold_s: None,
            mode: None,
            dry_run: false,
            once: false,
            no_tray: false,
            background: false,
        };

        let mut i = 0;
        while i < argv.len() {
            let flag = argv[i].as_str();
            let mut value = |name: &str| -> Result<String, String> {
                i += 1;
                argv.get(i).cloned().ok_or_else(|| format!("{name} needs a value"))
            };
            match flag {
                "--models" => {
                    a.models_dir = PathBuf::from(value("--models")?);
                    a.models_given = true;
                }
                "--vad" => a.vad = value("--vad")?,
                "--pack" => a.pack = Some(value("--pack")?),
                "--beam" => {
                    a.beam = Some(value("--beam")?.parse().map_err(|_| String::from("--beam wants a number"))?)
                }
                "--threads" => {
                    a.threads = Some(
                        value("--threads")?.parse().map_err(|_| String::from("--threads wants a number"))?,
                    )
                }
                "--device" => a.device = Some(value("--device")?),
                "--chord" => a.chord = Some(Chord::parse(&value("--chord")?)?),
                "--blocks-ms" => {
                    a.blocks_ms = Some(
                        value("--blocks-ms")?
                            .parse()
                            .map_err(|_| String::from("--blocks-ms wants a number"))?,
                    )
                }
                "--max-hold" => {
                    a.max_hold_s = Some(
                        value("--max-hold")?.parse().map_err(|_| String::from("--max-hold wants a number"))?,
                    )
                }
                "--mode" => a.mode = Some(value("--mode")?),
                "--dry-run" => a.dry_run = true,
                "--once" => a.once = true,
                "--no-tray" => a.no_tray = true,
                "--background" => a.background = true,
                "--help" | "-h" => {
                    // No console is attached to a GUI process, so the help text
                    // goes where the rest of the app's messages go.
                    tell(USAGE, false);
                    std::process::exit(0);
                }
                other => return Err(format!("unknown option {other:?}\n\n{USAGE}")),
            }
            i += 1;
        }
        Ok(a)
    }
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

/// Say something the user must see. The process has no console: a message box is
/// the only place a start-up failure or `--help` can be read.
fn tell(message: &str, error: bool) {
    tell_long(message, error);
}

fn tell_long(message: &str, error: bool) {
    let text = wide(message);
    let caption = wide("Walkie");
    let icon = if error { MB_ICONERROR } else { MB_ICONINFORMATION };
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), MB_OK | icon) };
}

/// Where the model files are when `--models` is not given.
///
/// A double-click starts the exe in its own folder, so `models` relative to the
/// working directory is not the one beside the sources. The exe's own folder and
/// its parents are searched too, which covers `target\release` inside the project.
fn find_models() -> PathBuf {
    let mut candidates: Vec<PathBuf> = vec![PathBuf::from("models")];
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(Path::to_path_buf);
        for _ in 0..4 {
            let Some(d) = dir else { break };
            candidates.push(d.join("models"));
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    candidates
        .iter()
        .find(|p| {
            p.join("silero_vad.onnx").exists()
                || langs::PACKS.iter().any(|pack| p.join(pack.file).exists())
        })
        .cloned()
        .unwrap_or_else(|| PathBuf::from("models"))
}

/// One running instance per user session, so a double-click cannot install two
/// hooks and open the microphone twice (§10.2).
fn already_running() -> bool {
    let name = wide("Local\\Walkie");
    // SAFETY: a named mutex with no security descriptor; the handle is held for the
    // life of the process and released by exit.
    let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
    if handle.is_null() {
        return unsafe { GetLastError() == ERROR_ACCESS_DENIED };
    }
    unsafe { GetLastError() == ERROR_ALREADY_EXISTS }
}

pub fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tell(&e, true);
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = Args::parse(std::env::args().skip(1).collect::<Vec<_>>())?;
    if !args.models_given {
        args.models_dir = find_models();
    }

    if already_running() {
        tell("Walkie is already running — use its tray icon.", false);
        return Ok(());
    }

    let loaded = config::load_detailed();
    let persisted_cfg = loaded.config;
    if let Some(msg) = &loaded.note {
        tell(msg, false);
    }
    if (loaded.first_run || loaded.note.is_some()) && !loaded.keep_file {
        if let Err(e) = config::save(&persisted_cfg) {
            tell(&e, true);
        }
    }

    // Apply CLI overrides to a runtime copy so one-run flags never mutate config.json.
    let mut cfg = persisted_cfg.clone();
    if let Some(pack) = args.pack.clone() {
        cfg.start_pack = Some(pack);
    }
    if let Some(beam) = args.beam {
        cfg.beam = beam.clamp(1, 32);
    }
    if let Some(threads) = args.threads {
        cfg.threads = threads;
    }
    if let Some(device) = args.device.clone() {
        cfg.device = Some(device);
    }
    if let Some(chord) = args.chord {
        cfg.chord = chord.describe().to_lowercase();
    }
    if let Some(blocks) = args.blocks_ms {
        cfg.blocks_ms = blocks.clamp(10, 1000);
    }
    if let Some(hold) = args.max_hold_s {
        if !hold.is_finite() || hold < 0.0 {
            return Err(format!("--max-hold wants a non-negative finite number, not {hold}"));
        }
        cfg.max_hold_s = hold;
    }
    if let Some(mode) = args.mode.as_deref() {
        cfg.set_realtime(match mode.to_ascii_lowercase().as_str() {
            "realtime" | "live" => true,
            "release" | "off" => false,
            other => return Err(format!("--mode wants realtime or release, not {other:?}")),
        });
    }
    let live = cfg.is_realtime();
    let chord = Chord::parse(&cfg.chord)
        .unwrap_or_else(|_| Chord::parse(config::default_chord()).expect("default"));

    let threads = if cfg.threads == 0 {
        physical_cores().saturating_sub(1).clamp(1, 6)
    } else {
        cfg.threads
    };
    let mut pools = Pools::new(args.models_dir.clone(), args.vad.clone(), threads);

    // A model must load before anything claims to be ready: a missing or corrupt
    // file is a message now, not a hold that types nothing.
    let start = pools.start_pack(cfg.start_pack.as_deref()).ok_or_else(|| {
        String::from(
            "No speech model is installed.\n\n\
             models\\fa.tzf must sit next to Walkie.exe. If it is not there, put the \
             models folder back beside the program and start Walkie again.",
        )
    })?;
    cfg.start_pack = Some(start.file.to_owned());
    drop(pools.get(start.file)?);

    let mut detector: Option<Detector> =
        pools.detector_path().and_then(|path| Detector::load(&path).ok());

    let (tx, rx) = mpsc::channel::<Event>();
    let (hook_tx, hook_rx) = mpsc::channel::<Ptt>();
    let relay = {
        let tx = tx.clone();
        thread::Builder::new()
            .name(String::from("walkie-hook-relay"))
            .spawn(move || translation::relay(hook_rx, tx))
            .map_err(|e| format!("could not start the hook relay: {e}"))?
    };
    let _hook = hotkey::spawn(chord, cfg.hands_free_double_tap, hook_tx)?;

    let tip = format!("Walkie — hold {}", chord.describe());
    let mut tray: Option<Tray> = if args.no_tray {
        None
    } else {
        walkie::platform::icon::set_active_color(&cfg.active_icon_color);
        Some(tray::spawn(tx.clone(), &tip, live)?)
    };

    // The strip exists whether or not the realtime mode is on, so switching mode
    // from the window needs no window creation mid-utterance.
    let mut overlay: Option<Overlay> = overlay::spawn().ok();
    let mut indicator: Option<Indicator> = indicator::spawn().ok();
    let home = home::spawn(tx.clone(), args.background)?;

    publish(&pools, &cfg, "Ready", &format!("Hold {} and speak", chord.describe()), detector.is_some(), None);

    // The detector is what makes the language automatic, so it is fetched once,
    // quietly, instead of asking before the app can be used.
    if !args.dry_run && detector.is_none() {
        let worker = tx.clone();
        thread::Builder::new()
            .name(String::from("walkie-detector"))
            .spawn(move || {
                let name = String::from(langs::DETECTOR);
                let progress = worker.clone();
                let result = langs::ensure_detector(move |got, total| {
                    let _ = progress.send(Event::Progress { file: name.clone(), got, total });
                });
                let _ = worker.send(Event::Installed {
                    file: String::from(langs::DETECTOR),
                    error: result.err(),
                });
            })
            .map_err(|e| format!("could not start the detector download: {e}"))?;
    }

    let mut history = HistoryStore::load(
        cfg.history_enabled,
        cfg.store_raw_text,
        cfg.history_retention_days,
    );
    if let Some(error) = history.take_error() {
        tell(&format!("History storage error:\n{error}"), true);
    }
    let lang_lock = {
        let m = cfg.lang_mode.trim();
        if m.is_empty() || m.eq_ignore_ascii_case("auto") {
            None
        } else {
            Some(m.to_ascii_lowercase())
        }
    };
    let ptt_cfg = ptt::Config {
        beam: cfg.beam,
        blocks_ms: cfg.blocks_ms,
        device: cfg.device.clone(),
        max_hold_s: cfg.max_hold_s,
        live,
        start_pack: cfg.start_pack.clone(),
        lang_lock,
    };
    let mut app = App {
        cfg,
        persisted_cfg,
        ptt_cfg,
        chord,
        live,
        tx: tx.clone(),
        window: None,
        downloading: None,
        download_progress: None,
        history,
        ai_test_status: None,
        update_status: None,
        model_update_status: None,
        pending_model_updates: Vec::new(),
        model_checking: false,
        model_updating: false,
        devices: Vec::new(),
    };
    spawn_device_refresh(&app.tx);
    publish_app(
        &pools,
        &app,
        "Ready",
        &format!("Hold {} and speak (tap twice for Hands-Free)", app.chord.describe()),
        detector.is_some(),
    );

    // First-run shortcut confirmation on interactive launch.
    if !args.background && !app.persisted_cfg.onboarding_done {
        let _ = tx.send(Event::Cmd(Cmd::OpenSettings));
    }

    // Events that arrived while the microphone was open, oldest first.
    macro_rules! persist_settings {
        () => {
            if let Err(error) = config::save(&app.persisted_cfg) {
                publish_app(&pools, &app, "Not saved", &error, detector.is_some());
                tell(&error, true);
                continue;
            }
        };
    }
    use walkie::offline;
    let mut offline_work = offline::Controller::default();
    let mut translations = translation::Pipeline::default();
    let mut dictations = dictation::Queue::default();
    let mut held_translation: Option<Event> = None;
    macro_rules! deliver_ready {
        () => {
            while let Some(done) = dictations.advance(&app.cfg, &app.tx, args.dry_run) {
                finish_dictation(&mut app, &pools, detector.is_some(), args.dry_run, done);
            }
        };
    }
    if let Err(error) = translation::configure(&mut app.cfg) {
        tell(&error, true);
    }
    let mut queued = std::collections::VecDeque::new();
    let mut shown_day = walkie::history::calendar_wait().0;
    loop {
        offline_work.configure(&app.cfg);
        let (day, wait) = walkie::history::calendar_wait();
        let wait = offline_work.limit_wait(wait);
        if day != shown_day {
            shown_day = day;
            let stats = app.history.weekly_stats();
            home::update(|v| v.weekly = stats);
        }
        let event = match queued.pop_front() {
            Some(e) => e,
            None => match rx.recv_timeout(wait) {
                Ok(e) => e,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
        };

        match event {
            Event::Offline(action) => offline_work.handle(action, &mut app.cfg, &mut app.persisted_cfg, &app.tx),
            Event::Ptt(Ptt::Offline(id)) => offline_work.show(id, &app.cfg, &app.tx),
            // Typed after the older dictation it would otherwise overtake.
            Event::Translated(generation, result) if dictations.busy() => {
                held_translation = Some(Event::Translated(generation, result));
            }
            Event::Translated(generation, result) => {
                if let Some(outcome) = translations.finish(generation, result, &app.cfg, &mut app.history, &app.tx) {
                    if let Some(strip) = overlay.as_ref() { strip.hide(); }
                    let (status, detail, cue) = match outcome {
                        Ok(detail) => ("Ready", detail, Cue::Stop),
                        Err(error) => ("Translation stopped", error, Cue::Cancel),
                    };
                    sound::play(cue, app.cfg.sound_cues);
                    publish_app(&pools, &app, status, &detail, detector.is_some());
                    if let Some(error) = app.history.take_error() { tell(&error, true); }
                    if args.once { break; }
                }
            }
            Event::ExpireTranslation(generation) => translations.expire(generation),
            Event::Polished(id, result) => {
                dictations.polished(id, result);
                deliver_ready!();
                if !dictations.busy() {
                    queued.extend(held_translation.take());
                    if args.once && !translations.busy() { break; }
                }
            }
            Event::Ptt(Ptt::Cancel) if dictations.busy() => {
                dictations.clear();
                // `Esc` withdraws a translation that waited behind the dictation too.
                held_translation = None;
                if translations.busy() {
                    translations.reset();
                    if let Some(strip) = overlay.as_ref() { strip.hide(); }
                }
                sound::play(Cue::Cancel, app.cfg.sound_cues);
                publish_app(&pools, &app, "Ready", "Dictation cancelled", detector.is_some());
                if args.once { break; }
            }
            Event::Ptt(Ptt::Cancel) if translations.busy() => {
                translations.reset();
                if let Some(strip) = overlay.as_ref() { strip.hide(); }
                publish_app(&pools, &app, "Ready", "Translation cancelled", detector.is_some());
                if args.once { break; }
            }
            // The second tap of a gesture whose recording never started: without this
            // the hook would wait for a press that ends it, and swallow that one.
            Event::Ptt(Ptt::HandsFree) => {
                hotkey::notify_session_ended();
                continue;
            }
            Event::Ptt(Ptt::Up(_) | Ptt::Cancel | Ptt::PendingGap(_)) => continue,
            Event::Ptt(Ptt::Switch(request)) | Event::SelectProfile(request) => {
                match translation::switch(request, &mut app.cfg, &mut app.persisted_cfg) {
                    Ok(true) => {
                        let label = app.cfg.translation.label();
                        if let Some(pill) = indicator.as_ref() { pill.show_profile(label.clone()); }
                        if !translations.busy() { publish_app(&pools, &app, "Ready", &label, detector.is_some()); }
                    }
                    result => {
                        if let Some(pill) = indicator.as_ref() { pill.hide(); }
                        if !translations.busy() { publish_app(&pools, &app, "Ready", "Profile not changed", detector.is_some()); }
                        if let Err(error) = result { tell(&error, true); }
                    }
                }
            }
            Event::Ptt(Ptt::BlockedSelector | Ptt::Prefix) => continue,
            Event::Ptt(Ptt::Down) => {
                offline_work.cancel_selection();
                if translations.busy() { if let Some(strip) = overlay.as_ref() { strip.hide(); } }
                translations.reset();
                let selected = app.cfg.translation.recording();
                let target = inject::snapshot_target();
                let pill = indicator.as_ref();
                if let Some(pill) = pill {
                    let badge_owned: String = if let Some(ref locked) = app.ptt_cfg.lang_lock {
                        if let Some(pack) = pools.pack_for_installed(locked, "") {
                            let pack_langs: Vec<String> =
                                pack.langs.iter().map(|s| (*s).to_owned()).collect();
                            langs::resolve_locked_code(&pack_langs, locked)
                                .unwrap_or("AUTO")
                                .to_owned()
                        } else {
                            String::from("AUTO")
                        }
                    } else {
                        String::from("AUTO")
                    };
                    pill.set_lang_badge(&selected.map_or(badge_owned, |_| app.cfg.translation.badge()));
                    pill.show();
                }
                tray::set_active(true);
                sound::play(Cue::Start, app.cfg.sound_cues);
                let detail = match selected.and_then(|s| app.cfg.translation.profiles.get(s.index)) {
                    Some(profile) => format!("{} → {}", profile.name, profile.target),
                    None => format!("Release {} to write it · Esc cancels", app.chord.describe()),
                };
                home::update(|v| {
                    v.status = String::from("Listening…");
                    v.detail = detail;
                });
                let mut deferred: Vec<Event> = Vec::new();
                let mut quit_requested = false;
                let sound_enabled = app.cfg.sound_cues;
                let strip = overlay.as_ref();
                let mut switching = None;
                let utterance = ptt::record(
                    &mut pools,
                    &app.ptt_cfg,
                    detector.as_ref(),
                    || loop {
                        match rx.try_recv() {
                            Ok(Event::Ptt(Ptt::PendingGap(at))) => return ptt::Signal::HoldGap(at),
                            Ok(Event::Ptt(Ptt::HandsFree)) => {
                                sound::play(Cue::HandsFree, sound_enabled);
                                return ptt::Signal::ResumeFromGap;
                            }
                            Ok(Event::Ptt(Ptt::Up(at))) => return ptt::Signal::Stop(at),
                            Ok(Event::Ptt(Ptt::Cancel)) => return ptt::Signal::Cancel,
                            Ok(Event::Ptt(Ptt::Switch(request))) => {
                                switching = Some(request);
                                return ptt::Signal::Cancel;
                            }
                            Ok(Event::Ptt(Ptt::Down)) => {}
                            Ok(Event::Ptt(Ptt::Offline(id))) => { offline::discard_shortcut(id); }
                            Ok(Event::Cmd(Cmd::Quit)) => {
                                quit_requested = true;
                                return ptt::Signal::Cancel;
                            }
                            Ok(other) => deferred.push(other),
                            Err(mpsc::TryRecvError::Empty) => return ptt::Signal::Continue,
                            Err(mpsc::TryRecvError::Disconnected) => {
                                quit_requested = true;
                                return ptt::Signal::Cancel;
                            }
                        }
                    },
                    |text| {
                        if let Some(strip) = strip {
                            if selected.is_some() { strip.show(&format!("Source · {text}")); } else { strip.show(text); }
                        }
                        if let Some(pill) = pill {
                            pill.words(text.split_whitespace().count());
                        }
                    },
                    |peak| {
                        if let Some(pill) = pill {
                            pill.level(peak);
                        }
                    },
                    hotkey::notify_session_ended,
                );
                if switching.is_none() && let Some(pill) = pill {
                    pill.hide();
                }
                if let Some(strip) = overlay.as_ref() {
                    strip.hide();
                }
                tray::set_active(false);

                if let Some(request) = switching {
                    if let Some(selection) = selected { selection.session.retire(); }
                    queued.extend(deferred);
                    queued.push_back(Event::Ptt(Ptt::Switch(request)));
                    continue;
                }

                if quit_requested {
                    break;
                }

                if let Ok(result) = &utterance
                    && (selected.is_none() && result.end != End::Cancelled
                        || !args.dry_run && result.end == End::Released && !result.text.trim().is_empty())
                    && app.cfg.start_pack.as_deref() != Some(result.pack.as_str())
                {
                    app.cfg.start_pack = Some(result.pack.clone());
                    app.persisted_cfg.start_pack = app.cfg.start_pack.clone();
                    app.ptt_cfg.start_pack = app.cfg.start_pack.clone();
                    if let Err(error) = config::save(&app.persisted_cfg) { tell(&error, true); }
                }
                match utterance {
                    Ok(u) if u.end == End::Cancelled => {
                        sound::play(Cue::Cancel, app.cfg.sound_cues);
                        publish(
                            &pools,
                            &app.cfg,
                            "Ready",
                            "Dictation cancelled",
                            detector.is_some(),
                            app.download_progress.clone(),
                        );
                    }
                    Ok(utterance) if selected.is_some() => {
                        match translations.start(selected.unwrap(), utterance, target, &app.cfg, &mut app.history, &app.tx, args.dry_run) {
                            Ok(()) => {
                                if let Some(strip) = overlay.as_ref() { strip.show("Translating… · Esc to cancel"); }
                                publish_app(&pools, &app, "Translating…", "Esc to cancel", detector.is_some());
                            }
                            Err(error) => {
                                sound::play(Cue::Cancel, app.cfg.sound_cues);
                                publish_app(&pools, &app, "Translation stopped", &error, detector.is_some());
                            }
                        }
                    }
                    Ok(u) => {
                        let lost = u.end == End::DeviceLost;
                        dictations.push(u, target, args.dry_run, &app.cfg);
                        deliver_ready!();
                        if dictations.busy() {
                            let status = if lost { "Microphone disconnected" } else { "Polishing…" };
                            publish_app(&pools, &app, status, "Esc to cancel", detector.is_some());
                        }
                    }
                    Err(e) => {
                        hotkey::notify_session_ended();
                        sound::play(Cue::Cancel, app.cfg.sound_cues);
                        publish(
                            &pools,
                            &app.cfg,
                            "Could not record",
                            &e,
                            detector.is_some(),
                            app.download_progress.clone(),
                        );
                    }
                }

                // Oldest first, so two commands keep the order they were clicked.
                if !translations.busy() && let Some(selection) = selected { selection.session.retire(); }
                queued.extend(deferred);
                if args.once && !translations.busy() && !dictations.busy() {
                    break;
                }
            }
            Event::Progress { file, got, total } => {
                app.download_progress = Some((file.clone(), got, total));
                home::update(|v| v.download = Some((file, got, total)));
            }
            Event::Installed { file, error } => {
                if file == langs::DETECTOR {
                    detector = pools.detector_path().and_then(|p| Detector::load(&p).ok());
                    if app.download_progress.as_ref().is_some_and(|(f, _, _)| f == &file) {
                        app.download_progress = None;
                    }
                    let detail = match (&error, &detector) {
                        (_, Some(_)) => String::from("Spoken language is detected automatically"),
                        (Some(e), _) => format!("Language detection is off: {e}"),
                        (None, None) => String::from("Language detection is off"),
                    };
                    if let Some(e) = &error {
                        tell(&format!("The language detector could not be installed.\n\n{e}"), true);
                    }
                    publish(
                        &pools,
                        &app.cfg,
                        "Ready",
                        &detail,
                        detector.is_some(),
                        app.download_progress.clone(),
                    );
                } else {
                    pools.forget(&file);
                    app.downloading = None;
                    app.download_progress = None;
                    if let Some(e) = &error {
                        tell(&format!("{file} could not be installed.\n\n{e}"), true);
                    }
                    let detail = if error.is_none() {
                        format!("{} added", langs::pack(&file).map_or(file.as_str(), |p| p.name))
                    } else {
                        String::from("The download failed — try again")
                    };
                    publish_app(&pools, &app, "Ready", &detail, detector.is_some());
                }
            }
            Event::UpdateChecked(res) => match res {
                Ok(UpdateCheck::UpToDate { current }) => {
                    let msg = format!("Walkie v{current} is up to date.");
                    app.update_status = Some(msg.clone());
                    publish_app(&pools, &app, "Ready", &msg, detector.is_some());
                    tell(&msg, false);
                }
                Ok(UpdateCheck::Available { current, latest, url }) => {
                    let msg = format!("Walkie {latest} is available (installed: v{current}).");
                    app.update_status = Some(msg.clone());
                    publish_app(&pools, &app, "Ready", &msg, detector.is_some());
                    tell(&format!("{msg}\n\nDownload at:\n{url}"), false);
                }
                Err(e) => {
                    app.update_status = Some(format!("Update check failed: {e}"));
                    publish_app(&pools, &app, "Ready", "Could not check for updates", detector.is_some());
                    tell(&format!("Could not check for updates.\n\n{e}"), true);
                }
            },
            Event::ModelUpdatesChecked(res) => {
                app.model_checking = false;
                match res {
                    Ok(report) if report.updates.is_empty() => {
                        app.pending_model_updates.clear();
                        let short_sha: String = report.commit.chars().take(7).collect();
                        let date = if report.commit_date.is_empty() {
                            String::new()
                        } else {
                            format!(" · {}", report.commit_date)
                        };
                        app.model_update_status = Some(format!(
                            "OK: Models are up to date (commit {short_sha}{date})"
                        ));
                        publish_app(&pools, &app, "Ready", "Speech models are up to date", detector.is_some());
                    }
                    Ok(report) => {
                        let total_mb: f64 = report
                            .updates
                            .iter()
                            .map(|u| u.size_bytes as f64)
                            .sum::<f64>()
                            / (1024.0 * 1024.0);
                        let names: Vec<&str> = report.updates.iter().map(|u| u.file.as_str()).collect();
                        app.model_update_status = Some(format!(
                            "{} model update(s) available ({:.1} MB): {}",
                            report.updates.len(),
                            total_mb,
                            names.join(", ")
                        ));
                        app.pending_model_updates = report.updates;
                        publish_app(&pools, &app, "Ready", "Model updates available", detector.is_some());
                    }
                    Err(e) => {
                        app.pending_model_updates.clear();
                        app.model_update_status = Some(format!("Error: Model update check failed: {e}"));
                        publish_app(&pools, &app, "Ready", "Could not check model updates", detector.is_some());
                    }
                }
            }
            Event::ModelUpdateProgress { index, total, file, got, bytes_total } => {
                if app.model_updating {
                    let pct = if bytes_total > 0 {
                        format!("{}%", (got * 100 / bytes_total).min(100))
                    } else {
                        format!("{:.1} MB", got as f64 / (1024.0 * 1024.0))
                    };
                    let msg = format!("Updating {file} ({index}/{total}) · {pct}");
                    app.model_update_status = Some(msg.clone());
                    home::update(|v| v.model_update_status = Some(msg));
                }
            }
            Event::ModelsUpdated { files, error } => {
                app.model_updating = false;
                if files.iter().any(|f| f == langs::VAD_FILE) {
                    pools.forget_all();
                } else {
                    for f in &files {
                        if f.ends_with(".tzf") {
                            pools.forget(f);
                        }
                    }
                }
                if files.iter().any(|f| f == langs::DETECTOR) {
                    detector = pools.detector_path().and_then(|p| Detector::load(&p).ok());
                }
                if files.iter().any(|f| f == "fa.tzf")
                    && app.cfg.start_pack.as_deref() == Some("en-fa.tzf")
                {
                    app.cfg.start_pack = Some(String::from("fa.tzf"));
                    app.persisted_cfg.start_pack = app.cfg.start_pack.clone();
                    app.ptt_cfg.start_pack = app.cfg.start_pack.clone();
                    let _ = config::save(&app.persisted_cfg);
                }
                app.pending_model_updates.retain(|item| !files.contains(&item.file));
                match error {
                    None => {
                        app.pending_model_updates.clear();
                        app.model_update_status = Some(format!(
                            "OK: Updated {} model(s) ({}) — active now",
                            files.len(),
                            files.join(", ")
                        ));
                        publish_app(&pools, &app, "Ready", "Speech models updated and reloaded", detector.is_some());
                    }
                    Some(e) => {
                        app.model_update_status = Some(format!("Error: Model update failed: {e}"));
                        publish_app(&pools, &app, "Ready", "Model update failed", detector.is_some());
                        tell(&format!("Model update failed.\n\n{e}"), true);
                    }
                }
            }
            Event::AiTested(res) => match res {
                Ok(msg) => {
                    app.ai_test_status = Some(format!("OK: {msg}"));
                    publish_app(&pools, &app, "Ready", "AI endpoint connected", detector.is_some());
                }
                Err(e) => {
                    app.ai_test_status = Some(format!("Error: {e}"));
                    publish_app(&pools, &app, "Ready", "AI connection test failed", detector.is_some());
                }
            },
            Event::DevicesLoaded(devices) => {
                app.devices = devices;
                // Opening Settings lists the devices again: a request in progress keeps
                // its status line.
                let (status, detail) = if translations.busy() {
                    ("Translating…", String::from("Esc to cancel"))
                } else if dictations.busy() {
                    ("Polishing…", String::from("Esc to cancel"))
                } else {
                    ("Ready", format!("Hold {} and speak", app.chord.describe()))
                };
                publish_app(&pools, &app, status, &detail, detector.is_some());
            }
            Event::Cmd(cmd) => match cmd {
                Cmd::OpenOffline => offline_work.settings(&app.cfg, &app.tx),
                Cmd::RetryTranslation => {
                    match translations.retry(&app.cfg, &app.tx) {
                        Ok(()) => {
                            if let Some(strip) = overlay.as_ref() { strip.show("Translating… · Esc to cancel"); }
                            publish_app(&pools, &app, "Translating…", "Esc to cancel", detector.is_some());
                        }
                        Err(error) => publish_app(&pools, &app, "Could not retry", &error, detector.is_some()),
                    }
                }
                Cmd::SaveTranslations(id, next) => {
                    let result = translation::save(next, &mut app.cfg, &mut app.persisted_cfg);
                    home::profiles_saved(id, result.clone());
                    settings::profiles_saved(id, result.clone());
                    match result {
                        Ok(()) => {
                            if translations.busy() { if let Some(strip) = overlay.as_ref() { strip.hide(); } }
                            translations.reset();
                            publish_app(&pools, &app, "Ready", "Translation profiles saved", detector.is_some());
                        }
                        Err(error) => publish_app(&pools, &app, "Not saved", &error, detector.is_some()),
                    }
                }
                Cmd::Quit => break,
                Cmd::OpenHome => home.show(),
                Cmd::OpenHistory => home::open_history(),
                Cmd::OpenLanguages => home::open_languages(),
                Cmd::OpenSettings => {
                    spawn_device_refresh(&app.tx);
                    home::open_settings();
                }
                Cmd::OpenTranslations => home::open_profiles(),
                Cmd::OpenAiSettings | Cmd::OpenSmartRule(_) => {
                    let mode = match cmd {
                        Cmd::OpenAiSettings => settings::SettingsMode::AiPolish,
                        Cmd::OpenSmartRule(kind) => settings::SettingsMode::Smart(kind),
                        _ => settings::SettingsMode::ShortcutMic,
                    };
                    if let Some(window) = app.window.take() {
                        window.close();
                    }
                    let values = Settings {
                        device: app.cfg.device.clone(),
                        chord: app.cfg.chord.clone(),
                        live: app.live,
                        autostart: autostart::is_enabled(),
                        hands_free_double_tap: app.cfg.hands_free_double_tap,
                        delivery_mode: app.cfg.delivery_mode,
                        sound_cues: app.cfg.sound_cues,
                        latinize_english_terms: app.cfg.latinize_english_terms,
                        ai_polish: Some(app.cfg.ai_polish.clone()),
                        translation: app.cfg.translation.clone(),
                    };
                    match settings::open(app.tx.clone(), values, Vec::new(), app.cfg.theme, mode) {
                        Ok(window) => app.window = Some(window),
                        Err(e) => tell(&format!("The settings window could not open: {e}"), true),
                    }
                }
                Cmd::ToggleLive => {
                    app.live = !app.live;
                    app.cfg.set_realtime(app.live);
                    app.persisted_cfg.set_realtime(app.live);
                    app.ptt_cfg.live = app.live;
                    tray::set_live(app.live);
                    persist_settings!();
                    publish(
                        &pools,
                        &app.cfg,
                        "Ready",
                        &mode_line(app.live),
                        detector.is_some(),
                        app.download_progress.clone(),
                    );
                }
                Cmd::ToggleAutostart => {
                    let want = !autostart::is_enabled();
                    match autostart::set(want) {
                        Ok(now) => {
                            app.cfg.autostart = now;
                            app.persisted_cfg.autostart = now;
                        }
                        Err(e) => {
                            tell(&format!("Could not change the start-up setting.\n\n{e}"), true);
                            continue;
                        }
                    }
                    persist_settings!();
                    publish(
                        &pools,
                        &app.cfg,
                        "Ready",
                        &mode_line(app.live),
                        detector.is_some(),
                        app.download_progress.clone(),
                    );
                }
                Cmd::ApplySettings { device, chord } => {
                    let parsed = match Chord::parse(&chord) {
                        Ok(parsed) => parsed,
                        Err(error) => {
                            tell(&format!("The shortcut was not changed: {error}"), true);
                            continue;
                        }
                    };
                    let saved = parsed.describe().to_lowercase();
                    if parsed != app.chord && let Err(error) = app.cfg.translation.bindings(&saved).and_then(|_| offline::check_primary(&app.cfg, &saved)) {
                        tell(&error, true);
                        continue;
                    }
                    let candidate = app.persisted_cfg.with_shortcut(saved.clone(), device.clone());
                    if let Err(error) = config::save(&candidate) {
                        tell(&error, true);
                        continue;
                    }
                    app.persisted_cfg = candidate;
                    app.cfg.chord = saved;
                    app.cfg.onboarding_done = true;
                    app.cfg.device = device.clone();
                    app.ptt_cfg.device = device;
                    let changed = parsed != app.chord;
                    app.chord = parsed;
                    hotkey::set_chord(parsed);
                    tray::set_tooltip(format!("Walkie — hold {}", parsed.describe()));
                    if changed && let Err(error) = translation::configure(&mut app.cfg) { tell(&error, true); }
                    publish_app(&pools, &app, "Ready", "Shortcut and microphone saved", detector.is_some());
                }
                Cmd::DownloadPack(file) => {
                    if pools.installed(&file) || app.downloading.is_some() || app.model_checking || app.model_updating {
                        continue;
                    }
                    app.downloading = Some(file.clone());
                    app.download_progress = Some((file.clone(), 0, 0));
                    home::update(|v| v.download = Some((file.clone(), 0, 0)));
                    let worker = app.tx.clone();
                    let spawn_res = thread::Builder::new()
                        .name(String::from("walkie-download"))
                        .spawn(move || {
                            let progress = worker.clone();
                            let name = file.clone();
                            let result = langs::install(&file, move |got, total| {
                                let _ = progress.send(Event::Progress { file: name.clone(), got, total });
                            });
                            let _ = worker.send(Event::Installed { file, error: result.err() });
                        });
                    if let Err(e) = spawn_res {
                        app.downloading = None;
                        app.download_progress = None;
                        home::update(|v| v.download = None);
                        tell(&format!("Could not start the download: {e}"), true);
                    }
                }
                Cmd::RemovePack(file) => {
                    if let Err(e) = pools.remove_pack(&file) {
                        publish_app(&pools, &app, "Ready", "Could not remove language", detector.is_some());
                        tell(&format!("Could not remove {file}.\n\n{e}"), true);
                        continue;
                    }
                    app.pending_model_updates.retain(|u| u.file != file);
                    if let Some(ref locked) = app.ptt_cfg.lang_lock
                        && pools.pack_for_installed(locked, "").is_none()
                    {
                        app.cfg.lang_mode = String::from("auto");
                        app.persisted_cfg.lang_mode = String::from("auto");
                        app.ptt_cfg.lang_lock = None;
                        persist_settings!();
                    }
                    publish_app(&pools, &app, "Ready", "Language removed", detector.is_some());
                }
                Cmd::RecheckPermissions => {}
                Cmd::CopyText(text) => {
                    if let Err(error) = inject::copy_to_clipboard(&text) {
                        tell(&error, true);
                        continue;
                    }
                }
                Cmd::CopyLast => {
                    let detail = match app.history.last_text() {
                        Some(last) => match inject::copy_to_clipboard(last) {
                            Ok(()) => "Copied last dictation to clipboard",
                            Err(_) => "Could not copy to clipboard",
                        },
                        None => "No dictation to copy yet",
                    };
                    publish(&pools, &app.cfg, "Ready", detail, detector.is_some(), app.download_progress.clone());
                }
                Cmd::DeleteHistory(id) => {
                    if let Err(error) = app.history.delete(id) {
                        tell(&error, true);
                        continue;
                    }
                    publish_app(&pools, &app, "Ready", "History updated", detector.is_some());
                }
                Cmd::ClearHistory => {
                    if let Err(error) = app.history.clear() {
                        tell(&error, true);
                        continue;
                    }
                    publish_app(&pools, &app, "Ready", "History cleared", detector.is_some());
                }
                Cmd::SetHistoryPolicy { enabled, store_raw, retention_days } => {
                    if let Err(error) = app.history.save_policy(
                        &mut app.cfg, &mut app.persisted_cfg, enabled, store_raw, retention_days, config::save,
                    ) {
                        publish_app(&pools, &app, "History storage error", &error, detector.is_some());
                        tell(&format!("History storage error:\n{error}"), true);
                        continue;
                    }
                    publish_app(&pools, &app, "Ready", "History setting saved", detector.is_some());
                }
                Cmd::SetLatinize(on) => {
                    app.cfg.latinize_english_terms = on;
                    app.persisted_cfg.latinize_english_terms = on;
                    persist_settings!();
                    publish_app(&pools, &app, "Ready", "English Latinization updated", detector.is_some());
                }
                Cmd::ToggleVocabPack(id) => {
                    if let Some(pos) = app.cfg.enabled_vocab_packs.iter().position(|x| x == &id) {
                        app.cfg.enabled_vocab_packs.remove(pos);
                    } else {
                        app.cfg.enabled_vocab_packs.push(id);
                    }
                    app.persisted_cfg.enabled_vocab_packs = app.cfg.enabled_vocab_packs.clone();
                    persist_settings!();
                    publish_app(&pools, &app, "Ready", "Vocabulary packs updated", detector.is_some());
                }
                Cmd::AddVocab { from, to } => {
                    app.cfg.custom_vocab.push(VocabRule { from, to, enabled: true });
                    app.persisted_cfg.custom_vocab = app.cfg.custom_vocab.clone();
                    persist_settings!();
                    publish_app(&pools, &app, "Ready", "Custom vocabulary updated", detector.is_some());
                }
                Cmd::RemoveVocab(idx) => {
                    if idx < app.cfg.custom_vocab.len() {
                        app.cfg.custom_vocab.remove(idx);
                        app.persisted_cfg.custom_vocab = app.cfg.custom_vocab.clone();
                        persist_settings!();
                        publish_app(&pools, &app, "Ready", "Vocabulary rule removed", detector.is_some());
                    }
                }
                Cmd::AddSnippet { trigger, expansion } => {
                    app.cfg.snippets.push(SnippetRule { trigger, expansion, enabled: true });
                    app.persisted_cfg.snippets = app.cfg.snippets.clone();
                    persist_settings!();
                    publish_app(&pools, &app, "Ready", "Voice snippet added", detector.is_some());
                }
                Cmd::RemoveSnippet(idx) => {
                    if idx < app.cfg.snippets.len() {
                        app.cfg.snippets.remove(idx);
                        app.persisted_cfg.snippets = app.cfg.snippets.clone();
                        persist_settings!();
                        publish_app(&pools, &app, "Ready", "Voice snippet removed", detector.is_some());
                    }
                }
                Cmd::SetAppStyle { category, style } => {
                    app.cfg.styles.set(category, style);
                    app.persisted_cfg.styles.set(category, style);
                    persist_settings!();
                    publish_app(&pools, &app, "Ready", "Writing style updated", detector.is_some());
                }
                Cmd::SetLangMode(mode) => {
                    app.cfg.lang_mode = mode.clone();
                    app.persisted_cfg.lang_mode = mode.clone();
                    app.ptt_cfg.lang_lock = if mode.eq_ignore_ascii_case("auto") { None } else { Some(mode) };
                    persist_settings!();
                    publish_app(&pools, &app, "Ready", "Language mode updated", detector.is_some());
                }
                Cmd::SetTheme(theme) => {
                    app.cfg.theme = theme;
                    app.persisted_cfg.theme = theme;
                    persist_settings!();
                    publish_app(&pools, &app, "Ready", "Appearance updated", detector.is_some());
                }
                Cmd::SetActiveIconColor(color) => {
                    let norm = config::normalize_active_icon_color(&color);
                    app.cfg.active_icon_color = norm.clone();
                    app.persisted_cfg.active_icon_color = norm.clone();
                    tray::set_active_color(&norm);
                    persist_settings!();
                    publish_app(&pools, &app, "Ready", "Active icon color updated", detector.is_some());
                }
                Cmd::RefreshDevices => spawn_device_refresh(&app.tx),
                Cmd::SetMicrophone(device) => {
                    let candidate = Config { device: device.clone(), ..app.persisted_cfg.clone() };
                    if let Err(error) = config::save(&candidate) {
                        publish_app(&pools, &app, "Not saved", &error, detector.is_some());
                        tell(&error, true);
                        continue;
                    }
                    app.persisted_cfg = candidate;
                    app.cfg.device = device.clone();
                    app.ptt_cfg.device = device;
                    publish_app(&pools, &app, "Ready", "Microphone saved", detector.is_some());
                }
                Cmd::SetShortcutAndDevice { chord: next_chord, device: next_device } => {
                    let parsed = match Chord::parse(&next_chord).and_then(|parsed| {
                        if parsed != app.chord {
                            app.cfg.translation.bindings(&next_chord)?;
                            offline::check_primary(&app.cfg, &next_chord)?;
                        }
                        Ok(parsed)
                    }) {
                        Ok(c) => c,
                        Err(e) => {
                            tell(&e, true);
                            continue;
                        }
                    };
                    let changed = parsed != app.chord;
                    let saved = parsed.describe().to_lowercase();
                    let next_persisted = app.persisted_cfg.with_shortcut(saved.clone(), next_device.clone());
                    if let Err(error) = config::save(&next_persisted) {
                        tell(&error, true);
                        continue;
                    }
                    app.persisted_cfg = next_persisted;
                    hotkey::set_chord(parsed);
                    app.chord = parsed;
                    app.cfg.chord = saved;
                    app.cfg.onboarding_done = true;
                    app.cfg.device = next_device.clone();
                    app.ptt_cfg.device = next_device;
                    if changed && let Err(error) = translation::configure(&mut app.cfg) {
                        tell(&error, true);
                    }
                    tray::set_tooltip(format!("Walkie — hold {}", parsed.describe()));
                    publish_app(&pools, &app, "Ready", "Shortcut and microphone saved", detector.is_some());
                }
                Cmd::SetDeliveryMode(mode) => {
                    app.cfg.delivery_mode = mode;
                    app.persisted_cfg.delivery_mode = mode;
                    persist_settings!();
                    publish_app(&pools, &app, "Ready", "Text delivery updated", detector.is_some());
                }
                Cmd::SetHandsFree(on) => {
                    app.cfg.hands_free_double_tap = on;
                    app.persisted_cfg.hands_free_double_tap = on;
                    hotkey::set_hands_free(on);
                    persist_settings!();
                    publish_app(&pools, &app, "Ready", "Hands-Free double-tap updated", detector.is_some());
                }
                Cmd::SetSoundCues(on) => {
                    app.cfg.sound_cues = on;
                    app.persisted_cfg.sound_cues = on;
                    persist_settings!();
                    publish_app(&pools, &app, "Ready", "Sound cues updated", detector.is_some());
                }
                Cmd::SaveAiPolish { config: ai, api_key_update, clear_api_key } => {
                    if let Err(error) = config::save_ai(
                        &mut app.persisted_cfg, *ai, api_key_update.as_deref(), clear_api_key,
                    ) {
                        app.ai_test_status = Some(format!("Error: {error}"));
                        publish_app(&pools, &app, "Not saved", &error, detector.is_some());
                        tell(&error, true);
                        continue;
                    }
                    app.cfg.ai_polish = app.persisted_cfg.ai_polish.clone();
                    if translations.uses_ai() {
                        if translations.busy() && let Some(strip) = overlay.as_ref() { strip.hide(); }
                        translations.reset();
                    }
                    app.ai_test_status = Some(String::from("Saved"));
                    publish_app(&pools, &app, "Ready", "AI Polish settings saved", detector.is_some());
                }
                Cmd::TestAiPolish { config: ai, draft_api_key } => {
                    app.ai_test_status = Some(String::from("Testing connection…"));
                    publish_app(&pools, &app, "Ready", "Testing AI endpoint…", detector.is_some());
                    let worker = app.tx.clone();
                    let _ = thread::Builder::new().name(String::from("walkie-ai-test")).spawn(move || {
                        let res = ai_polish::test_connection(&ai, draft_api_key.as_deref());
                        let _ = worker.send(Event::AiTested(res));
                    });
                }
                Cmd::ClearAiActivity => {
                    ai_polish::clear_activity();
                    publish_app(&pools, &app, "Ready", "AI request activity cleared", detector.is_some());
                }
                Cmd::CheckUpdates => {
                    let worker = app.tx.clone();
                    let _ = thread::Builder::new().name(String::from("walkie-update")).spawn(move || {
                        let _ = worker.send(Event::UpdateChecked(update::check_latest()));
                    });
                }
                Cmd::CheckModelUpdates => {
                    if app.downloading.is_some() || app.model_checking || app.model_updating {
                        continue;
                    }
                    app.model_checking = true;
                    app.pending_model_updates.clear();
                    app.model_update_status = Some(String::from("Checking tinyasr on GitHub…"));
                    publish_app(&pools, &app, "Ready", "Checking model updates…", detector.is_some());
                    let installed = pools.installed_model_files();
                    let worker = app.tx.clone();
                    if let Err(e) = thread::Builder::new().name(String::from("walkie-model-check")).spawn(move || {
                        let res = langs::check_model_updates(&installed);
                        let _ = worker.send(Event::ModelUpdatesChecked(res));
                    }) {
                        app.model_checking = false;
                        app.model_update_status = Some(format!("Error: Could not check model updates: {e}"));
                        publish_app(&pools, &app, "Ready", "Could not check model updates", detector.is_some());
                    }
                }
                Cmd::UpdateModels => {
                    if app.downloading.is_some()
                        || app.model_checking
                        || app.model_updating
                        || app.pending_model_updates.is_empty()
                    {
                        continue;
                    }
                    app.model_updating = true;
                    let updates = app.pending_model_updates.clone();
                    let vad_path = pools.vad_path();
                    let asr_path = app
                        .cfg
                        .start_pack
                        .as_deref()
                        .and_then(|f| pools.path(f))
                        .or_else(|| pools.installed_packs().first().and_then(|p| pools.path(p.file)));
                    app.model_update_status = Some(format!("Downloading {} model update(s)…", updates.len()));
                    publish_app(&pools, &app, "Ready", "Updating speech models…", detector.is_some());
                    let worker = app.tx.clone();
                    if let Err(e) = thread::Builder::new().name(String::from("walkie-model-update")).spawn(move || {
                        let progress_tx = worker.clone();
                        let (files, error) = langs::apply_model_updates(
                            &updates,
                            vad_path.as_deref(),
                            asr_path.as_deref(),
                            move |index, total, file, got, bytes_total| {
                                let _ = progress_tx.send(Event::ModelUpdateProgress {
                                    index,
                                    total,
                                    file: file.to_owned(),
                                    got,
                                    bytes_total,
                                });
                            },
                        );
                        let _ = worker.send(Event::ModelsUpdated { files, error });
                    }) {
                        app.model_updating = false;
                        app.model_update_status = Some(format!("Error: Could not start model update: {e}"));
                        publish_app(&pools, &app, "Ready", "Could not start model update", detector.is_some());
                    }
                }
            },
        }
    }

    for done in dictations.abandon() {
        finish_dictation(&mut app, &pools, detector.is_some(), args.dry_run, done);
    }
    if let Some(w) = app.window.take() {
        w.close();
    }
    home.close();
    if let Some(pill) = indicator.take() {
        pill.quit();
    }
    if let Some(strip) = overlay.take() {
        strip.quit();
    }
    if let Some(tray) = tray.take() {
        tray.quit();
    }
    drop(relay);
    Ok(())
}

/// Everything the loop may change: the config file, the values the next utterance
/// is built from, and the settings window when one is open.
struct App {
    cfg: Config,
    persisted_cfg: Config,
    ptt_cfg: ptt::Config,
    chord: Chord,
    live: bool,
    tx: mpsc::Sender<Event>,
    window: Option<SettingsWindow>,
    /// The pack whose download is running, so a second click cannot start another.
    downloading: Option<String>,
    download_progress: Option<(String, u64, u64)>,
    history: HistoryStore,
    ai_test_status: Option<String>,
    update_status: Option<String>,
    model_update_status: Option<String>,
    pending_model_updates: Vec<langs::ModelUpdateItem>,
    model_checking: bool,
    model_updating: bool,
    devices: Vec<String>,
}

fn spawn_device_refresh(tx: &mpsc::Sender<Event>) {
    let worker = tx.clone();
    let _ = thread::Builder::new().name(String::from("walkie-devices")).spawn(move || {
        if let Ok(list) = capture::devices() {
            let _ = worker.send(Event::DevicesLoaded(list));
        }
    });
}

fn mode_line(live: bool) -> String {
    if live {
        String::from("Live preview is on")
    } else {
        String::from("Nothing is shown while you speak")
    }
}

fn publish_app(pools: &Pools, app: &App, status: &str, detail: &str, detecting: bool) {
    // Build the snapshot outside the window lock and publish it atomically.
    let cfg = &app.cfg;
    let packs = pools.pack_inventory();
    let (ai_activity, ai_activity_stats) = ai_polish::activity_snapshot();
    let view = home::View {
        status: status.to_owned(),
        detail: detail.to_owned(),
        chord: app.chord.describe(),
        live: app.live,
        autostart: autostart::is_enabled(),
        detecting,
        installed: packs.installed,
        removable: packs.removable,
        updated_builtins: packs.updated_builtins,
        download: app.download_progress.clone(),
        history: app.history.snapshot(),
        weekly: app.history.weekly_stats(),
        history_enabled: cfg.history_enabled,
        store_raw_text: cfg.store_raw_text,
        retention_days: cfg.history_retention_days,
        latinize_english_terms: cfg.latinize_english_terms,
        enabled_vocab_packs: cfg.enabled_vocab_packs.clone(),
        custom_vocab: cfg.custom_vocab.clone(),
        snippets: cfg.snippets.clone(),
        styles: cfg.styles.clone(),
        default_style: cfg.styles.get(walkie::polish::AppCategory::Other),
        lang_mode: cfg.lang_mode.clone(),
        hands_free: cfg.hands_free_double_tap,
        sound_cues: cfg.sound_cues,
        delivery_mode: cfg.delivery_mode,
        theme: cfg.theme,
        active_icon_color: cfg.active_icon_color.clone(),
        device: cfg.device.clone(),
        devices: app.devices.clone(),
        ai_polish: cfg.ai_polish.clone(),
        translation: cfg.translation.clone(),
        translation_enabled: cfg.translation.enabled,
        onboarding_done: cfg.onboarding_done,
        ai_has_saved_key: walkie::secret::has_ai_api_key(&cfg.ai_polish),
        ai_test_status: app.ai_test_status.clone(),
        ai_activity,
        ai_activity_stats,
        update_status: app.update_status.clone(),
        model_update_status: app.model_update_status.clone(),
        model_updates_ready: app.pending_model_updates.len(),
        model_updating: app.model_checking || app.model_updating,
    };
    home::update(move |v| *v = view);
}

/// Mirror the application's state into the window in one go: every value it shows
/// comes from here, so the screen cannot claim something the app is not doing.
fn publish(
    pools: &Pools,
    cfg: &Config,
    status: &str,
    detail: &str,
    detecting: bool,
    download: Option<(String, u64, u64)>,
) {
    let installed: Vec<String> = pools.installed_packs().iter().map(|p| p.file.to_owned()).collect();
    let chord = Chord::parse(&cfg.chord).map(|c| c.describe()).unwrap_or_else(|_| cfg.chord.clone());
    let live = cfg.is_realtime();
    let autostart = autostart::is_enabled();
    let status = status.to_owned();
    let detail = detail.to_owned();
    home::update(move |v| {
        v.status = status;
        v.detail = detail;
        v.chord = chord;
        v.live = live;
        v.autostart = autostart;
        v.detecting = detecting;
        v.installed = installed;
        v.download = download;
    });
}

/// Say what became of a dictation, and keep it in History.
fn finish_dictation(app: &mut App, pools: &Pools, detecting: bool, dry_run: bool, done: dictation::Outcome) {
    let u = &done.utterance;
    if done.typed {
        sound::play(Cue::Stop, app.cfg.sound_cues);
    } else if !u.text.trim().is_empty() {
        sound::play(Cue::Cancel, app.cfg.sound_cues);
    }
    // Persist only non-empty, non-dry-run, non-protected utterances.
    let keep = !dry_run && !done.text.trim().is_empty() && done.target.allows_history();
    if keep {
        let note = match done.note {
            Some(note) => note,
            None if !done.typed => done.detail.clone(),
            None => String::new(),
        };
        app.history.record(
            done.target.app_name.clone(),
            done.target.category,
            langs::label(&u.lang).to_owned(),
            done.style,
            &u.text,
            done.text,
            u.words,
            u.held_ms / 1000.0,
            u.release_to_text_ms,
            done.typed,
            note,
        );
        if let Some(error) = app.history.take_error() {
            tell(&format!("History storage error:\n{error}"), true);
        }
    }
    let status = if u.end == End::DeviceLost { "Microphone disconnected" } else { "Ready" };
    publish_app(pools, app, status, &done.detail, detecting);
}
}
