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
use walkie::polish::{self, PolishOptions, SnippetRule, VocabRule};
use walkie::ptt::{self, End, Utterance};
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
    if loaded.first_run || loaded.note.is_some() {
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
             models\\en-fa.tzf must sit next to Walkie.exe. If it is not there, put the \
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
            .spawn(move || {
                for ptt in hook_rx {
                    if tx.send(Event::Ptt(ptt)).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| format!("could not start the hook relay: {e}"))?
    };
    let _hook = hotkey::spawn(chord, cfg.hands_free_double_tap, hook_tx)?;

    let tip = format!("Walkie — hold {}", chord.describe());
    let mut tray: Option<Tray> = if args.no_tray {
        None
    } else {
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

    let history = HistoryStore::load(
        cfg.history_enabled,
        cfg.store_raw_text,
        cfg.history_retention_days,
    );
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
        session_seq: 0,
    };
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
    let mut queued: Vec<Event> = Vec::new();
    loop {
        let event = match queued.pop() {
            Some(e) => e,
            None => match rx.recv() {
                Ok(e) => e,
                Err(_) => break,
            },
        };

        match event {
            Event::Ptt(Ptt::Up(_) | Ptt::Cancel | Ptt::PendingGap(_) | Ptt::HandsFree) => continue,
            Event::Ptt(Ptt::Down) => {
                app.session_seq = app.session_seq.wrapping_add(1);
                let session_id = app.session_seq;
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
                    pill.set_lang_badge(&badge_owned);
                    pill.show();
                }
                tray::set_active(true);
                sound::play(Cue::Start, app.cfg.sound_cues);
                home::update(|v| {
                    v.status = String::from("Listening…");
                    v.detail = format!("Release {} to write it · Esc cancels", app.chord.describe());
                });

                let mut deferred: Vec<Event> = Vec::new();
                let mut quit_requested = false;
                let sound_enabled = app.cfg.sound_cues;
                let strip = overlay.as_ref();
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
                            Ok(Event::Ptt(Ptt::Down)) => {}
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
                            strip.show(text);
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
                );
                if let Some(pill) = pill {
                    pill.hide();
                }
                if let Some(strip) = overlay.as_ref() {
                    strip.hide();
                }
                tray::set_active(false);

                if quit_requested {
                    break;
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
                    Ok(u) => {
                        if matches!(u.end, End::Capped | End::DeviceLost) {
                            hotkey::notify_session_ended();
                        }
                        if app.cfg.start_pack.as_deref() != Some(u.pack.as_str()) {
                            app.cfg.start_pack = Some(u.pack.clone());
                            app.persisted_cfg.start_pack = Some(u.pack.clone());
                            app.ptt_cfg.start_pack = app.cfg.start_pack.clone();
                            let _ = config::save(&app.persisted_cfg);
                        }
                        let (detail, typed, final_text, style, ai_note) =
                            deliver(&u, session_id, &target, args.dry_run, &app.cfg);
                        if typed {
                            sound::play(Cue::Stop, app.cfg.sound_cues);
                        } else if !u.text.trim().is_empty() {
                            sound::play(Cue::Cancel, app.cfg.sound_cues);
                        }
                        let is_protected = detail.contains("Administrator");
                        if !args.dry_run && !is_protected && !final_text.trim().is_empty() {
                            app.history.record(
                                target.app_name.clone(),
                                target.category,
                                langs::label(&u.lang).to_owned(),
                                style,
                                &u.text,
                                final_text,
                                u.words,
                                u.held_ms / 1000.0,
                                u.release_to_text_ms,
                                typed,
                                ai_note.unwrap_or_default(),
                            );
                        }
                        publish_app(
                            &pools,
                            &app,
                            if u.end == End::DeviceLost { "Microphone disconnected" } else { "Ready" },
                            &detail,
                            detector.is_some(),
                        );
                        if !u.text.trim().is_empty() {
                            home::add_log(home::LogRow {
                                lang: langs::label(&u.lang).to_owned(),
                                words: u.words,
                                spoke_s: u.held_ms / 1000.0,
                                wrote_ms: u.release_to_text_ms,
                                ok: typed,
                            });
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
                queued.extend(deferred.into_iter().rev());
                if args.once {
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
                    home::update(|v| v.download = None);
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
            Event::Cmd(cmd) => match cmd {
                Cmd::Quit => break,
                Cmd::OpenHome => home.show(),
                Cmd::OpenHistory => home::open_history(),
                Cmd::OpenLanguages => home::open_languages(),
                Cmd::OpenSettings | Cmd::OpenAiSettings => {
                    let mode = if matches!(cmd, Cmd::OpenAiSettings) {
                        settings::SettingsMode::AiPolish
                    } else {
                        settings::SettingsMode::ShortcutMic
                    };
                    if app.window.as_ref().is_some_and(SettingsWindow::is_open) {
                        if let Some(window) = app.window.take() {
                            window.close();
                        }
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
                        ai_api_key_update: None,
                        clear_ai_api_key: false,
                    };
                    let devices = capture::devices().unwrap_or_default();
                    match settings::open(app.tx.clone(), values, devices, app.cfg.theme, mode) {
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
                    let _ = config::save(&app.persisted_cfg);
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
                        Err(e) => tell(&format!("Could not change the start-up setting.\n\n{e}"), true),
                    }
                    let _ = config::save(&app.persisted_cfg);
                    publish(
                        &pools,
                        &app.cfg,
                        "Ready",
                        &mode_line(app.live),
                        detector.is_some(),
                        app.download_progress.clone(),
                    );
                }
                Cmd::ApplySettings(next) => {
                    match Chord::parse(&next.chord) {
                        Ok(parsed) => {
                            hotkey::set_chord(parsed);
                            app.chord = parsed;
                            let saved = parsed.describe().to_lowercase();
                            app.cfg.chord = saved.clone();
                            app.persisted_cfg.chord = saved;
                            app.persisted_cfg.onboarding_done = true;
                        }
                        Err(e) => tell(&format!("The shortcut was not changed: {e}"), true),
                    }
                    app.cfg.device = next.device.clone();
                    app.persisted_cfg.device = next.device.clone();
                    app.ptt_cfg.device = next.device.clone();
                    app.live = next.live;
                    app.cfg.set_realtime(next.live);
                    app.persisted_cfg.set_realtime(next.live);
                    app.ptt_cfg.live = next.live;
                    app.cfg.hands_free_double_tap = next.hands_free_double_tap;
                    app.persisted_cfg.hands_free_double_tap = next.hands_free_double_tap;
                    hotkey::set_hands_free(next.hands_free_double_tap);
                    app.cfg.delivery_mode = next.delivery_mode;
                    app.persisted_cfg.delivery_mode = next.delivery_mode;
                    app.cfg.sound_cues = next.sound_cues;
                    app.persisted_cfg.sound_cues = next.sound_cues;
                    app.cfg.latinize_english_terms = next.latinize_english_terms;
                    app.persisted_cfg.latinize_english_terms = next.latinize_english_terms;
                    tray::set_live(next.live);
                    if next.autostart != autostart::is_enabled() {
                        match autostart::set(next.autostart) {
                            Ok(now) => {
                                app.cfg.autostart = now;
                                app.persisted_cfg.autostart = now;
                            }
                            Err(e) => tell(&format!("Could not change the start-up setting.\n\n{e}"), true),
                        }
                    } else {
                        app.cfg.autostart = next.autostart;
                        app.persisted_cfg.autostart = next.autostart;
                    }
                    if let Some(ai) = next.ai_polish.clone() {
                        if ai.enabled {
                            if let Err(e) = ai_polish::validate_endpoint(&ai) {
                                tell(&format!("AI Polish endpoint not saved: {e}"), true);
                            } else {
                                app.cfg.ai_polish = ai.clone();
                                app.persisted_cfg.ai_polish = ai;
                            }
                        } else {
                            app.cfg.ai_polish = ai.clone();
                            app.persisted_cfg.ai_polish = ai;
                        }
                    }
                    if next.clear_ai_api_key {
                        if let Err(e) = walkie::secret::clear_ai_api_key() {
                            tell(&format!("Could not clear API key: {e}"), true);
                        }
                    } else if let Some(ref key) = next.ai_api_key_update
                        && !key.trim().is_empty()
                        && let Err(e) = walkie::secret::save_ai_api_key(key)
                    {
                        tell(&format!("API key not saved: {e}"), true);
                    }
                    let _ = config::save(&app.persisted_cfg);
                    publish_app(
                        &pools,
                        &app,
                        "Ready",
                        "Settings saved",
                        detector.is_some(),
                    );
                }
                Cmd::DownloadPack(file) => {
                    if pools.installed(&file) || app.downloading.is_some() {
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
                    pools.forget(&file);
                    if let Err(e) = langs::remove(&file) {
                        tell(&format!("Could not remove {file}.\n\n{e}"), true);
                    }
                    publish_app(&pools, &app, "Ready", "Language removed", detector.is_some());
                }
                Cmd::RecheckPermissions => {}
                Cmd::CopyText(text) => {
                    let _ = inject::copy_to_clipboard(&text);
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
                    let _ = app.history.delete(id);
                    publish_app(&pools, &app, "Ready", "History updated", detector.is_some());
                }
                Cmd::ClearHistory => {
                    let _ = app.history.clear();
                    publish_app(&pools, &app, "Ready", "History cleared", detector.is_some());
                }
                Cmd::SetHistoryPolicy { enabled, store_raw, retention_days } => {
                    app.cfg.history_enabled = enabled;
                    app.cfg.store_raw_text = store_raw;
                    app.cfg.history_retention_days = retention_days;
                    app.persisted_cfg.history_enabled = enabled;
                    app.persisted_cfg.store_raw_text = store_raw;
                    app.persisted_cfg.history_retention_days = retention_days;
                    app.history.set_policy(enabled, store_raw, retention_days);
                    let _ = config::save(&app.persisted_cfg);
                    publish_app(&pools, &app, "Ready", "History setting saved", detector.is_some());
                }
                Cmd::SetLatinize(on) => {
                    app.cfg.latinize_english_terms = on;
                    app.persisted_cfg.latinize_english_terms = on;
                    let _ = config::save(&app.persisted_cfg);
                    publish_app(&pools, &app, "Ready", "English Latinization updated", detector.is_some());
                }
                Cmd::ToggleVocabPack(id) => {
                    if let Some(pos) = app.cfg.enabled_vocab_packs.iter().position(|x| x == &id) {
                        app.cfg.enabled_vocab_packs.remove(pos);
                    } else {
                        app.cfg.enabled_vocab_packs.push(id);
                    }
                    app.persisted_cfg.enabled_vocab_packs = app.cfg.enabled_vocab_packs.clone();
                    let _ = config::save(&app.persisted_cfg);
                    publish_app(&pools, &app, "Ready", "Vocabulary packs updated", detector.is_some());
                }
                Cmd::AddVocab { from, to } => {
                    app.cfg.custom_vocab.push(VocabRule { from, to, enabled: true });
                    app.persisted_cfg.custom_vocab = app.cfg.custom_vocab.clone();
                    let _ = config::save(&app.persisted_cfg);
                    publish_app(&pools, &app, "Ready", "Custom vocabulary updated", detector.is_some());
                }
                Cmd::RemoveVocab(idx) => {
                    if idx < app.cfg.custom_vocab.len() {
                        app.cfg.custom_vocab.remove(idx);
                        app.persisted_cfg.custom_vocab = app.cfg.custom_vocab.clone();
                        let _ = config::save(&app.persisted_cfg);
                        publish_app(&pools, &app, "Ready", "Vocabulary rule removed", detector.is_some());
                    }
                }
                Cmd::AddSnippet { trigger, expansion } => {
                    app.cfg.snippets.push(SnippetRule { trigger, expansion, enabled: true });
                    app.persisted_cfg.snippets = app.cfg.snippets.clone();
                    let _ = config::save(&app.persisted_cfg);
                    publish_app(&pools, &app, "Ready", "Voice snippet added", detector.is_some());
                }
                Cmd::RemoveSnippet(idx) => {
                    if idx < app.cfg.snippets.len() {
                        app.cfg.snippets.remove(idx);
                        app.persisted_cfg.snippets = app.cfg.snippets.clone();
                        let _ = config::save(&app.persisted_cfg);
                        publish_app(&pools, &app, "Ready", "Voice snippet removed", detector.is_some());
                    }
                }
                Cmd::SetAppStyle { category, style } => {
                    app.cfg.styles.set(category, style);
                    app.persisted_cfg.styles.set(category, style);
                    let _ = config::save(&app.persisted_cfg);
                    publish_app(&pools, &app, "Ready", "Writing style updated", detector.is_some());
                }
                Cmd::SetLangMode(mode) => {
                    app.cfg.lang_mode = mode.clone();
                    app.persisted_cfg.lang_mode = mode.clone();
                    app.ptt_cfg.lang_lock = if mode.eq_ignore_ascii_case("auto") { None } else { Some(mode) };
                    let _ = config::save(&app.persisted_cfg);
                    publish_app(&pools, &app, "Ready", "Language mode updated", detector.is_some());
                }
                Cmd::SetTheme(theme) => {
                    app.cfg.theme = theme;
                    app.persisted_cfg.theme = theme;
                    let _ = config::save(&app.persisted_cfg);
                    publish_app(&pools, &app, "Ready", "Appearance updated", detector.is_some());
                }
                Cmd::SetDeliveryMode(mode) => {
                    app.cfg.delivery_mode = mode;
                    app.persisted_cfg.delivery_mode = mode;
                    let _ = config::save(&app.persisted_cfg);
                    publish_app(&pools, &app, "Ready", "Text delivery updated", detector.is_some());
                }
                Cmd::SetHandsFree(on) => {
                    app.cfg.hands_free_double_tap = on;
                    app.persisted_cfg.hands_free_double_tap = on;
                    hotkey::set_hands_free(on);
                    let _ = config::save(&app.persisted_cfg);
                    publish_app(&pools, &app, "Ready", "Hands-Free double-tap updated", detector.is_some());
                }
                Cmd::SetSoundCues(on) => {
                    app.cfg.sound_cues = on;
                    app.persisted_cfg.sound_cues = on;
                    let _ = config::save(&app.persisted_cfg);
                    publish_app(&pools, &app, "Ready", "Sound cues updated", detector.is_some());
                }
                Cmd::SaveAiPolish { config: ai, api_key_update, clear_api_key } => {
                    if ai.enabled
                        && let Err(e) = ai_polish::validate_endpoint(&ai)
                    {
                        app.ai_test_status = Some(format!("Error: {e}"));
                        publish_app(&pools, &app, "Ready", "Invalid AI endpoint", detector.is_some());
                        tell(&format!("Invalid AI Polish endpoint.\n\n{e}"), true);
                        continue;
                    }
                    if clear_api_key {
                        let _ = walkie::secret::clear_ai_api_key();
                    } else if let Some(ref key) = api_key_update
                        && !key.trim().is_empty()
                        && let Err(e) = walkie::secret::save_ai_api_key(key)
                    {
                        tell(&format!("Invalid API key.\n\n{e}"), true);
                        continue;
                    }
                    app.cfg.ai_polish = (*ai).clone();
                    app.persisted_cfg.ai_polish = *ai;
                    let _ = config::save(&app.persisted_cfg);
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
                Cmd::CheckUpdates => {
                    let worker = app.tx.clone();
                    let _ = thread::Builder::new().name(String::from("walkie-update")).spawn(move || {
                        let _ = worker.send(Event::UpdateChecked(update::check_latest()));
                    });
                }
            },
        }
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
    session_seq: u64,
}

fn mode_line(live: bool) -> String {
    if live {
        String::from("Live preview is on")
    } else {
        String::from("Nothing is shown while you speak")
    }
}

fn publish_app(pools: &Pools, app: &App, status: &str, detail: &str, detecting: bool) {
    let entries = app.history.entries().to_vec();
    let weekly = app.history.weekly_stats();
    let history_enabled = app.cfg.history_enabled;
    let store_raw_text = app.cfg.store_raw_text;
    let retention_days = app.cfg.history_retention_days;
    let latinize = app.cfg.latinize_english_terms;
    let packs = app.cfg.enabled_vocab_packs.clone();
    let custom_vocab = app.cfg.custom_vocab.clone();
    let snippets = app.cfg.snippets.clone();
    let styles = app.cfg.styles.clone();
    let style = app.cfg.styles.get(walkie::polish::AppCategory::Other);
    let lang_mode = app.cfg.lang_mode.clone();
    let hands_free = app.cfg.hands_free_double_tap;
    let sound_cues = app.cfg.sound_cues;
    let delivery_mode = app.cfg.delivery_mode;
    let theme = app.cfg.theme;
    let removable: Vec<String> = pools
        .installed_packs()
        .iter()
        .filter(|p| langs::dir().join(p.file).exists())
        .map(|p| p.file.to_owned())
        .collect();
    let ai_polish = app.cfg.ai_polish.clone();
    let ai_has_saved_key = walkie::secret::has_ai_api_key();
    let ai_test_status = app.ai_test_status.clone();
    let update_status = app.update_status.clone();
    publish(pools, &app.cfg, status, detail, detecting, app.download_progress.clone());
    home::update(move |v| {
        v.history = entries;
        v.weekly = weekly;
        v.history_enabled = history_enabled;
        v.store_raw_text = store_raw_text;
        v.retention_days = retention_days;
        v.latinize_english_terms = latinize;
        v.enabled_vocab_packs = packs;
        v.custom_vocab = custom_vocab;
        v.snippets = snippets;
        v.styles = styles;
        v.default_style = style;
        v.lang_mode = lang_mode;
        v.hands_free = hands_free;
        v.sound_cues = sound_cues;
        v.delivery_mode = delivery_mode;
        v.theme = theme;
        v.removable = removable;
        v.ai_polish = ai_polish;
        v.ai_has_saved_key = ai_has_saved_key;
        v.ai_test_status = ai_test_status;
        v.update_status = update_status;
    });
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

/// Polish and deliver the words where the caret was, and say in the window what happened.
fn deliver(
    u: &Utterance,
    session_id: u64,
    target: &inject::Target,
    dry_run: bool,
    cfg: &Config,
) -> (String, bool, String, polish::WritingStyle, Option<String>) {
    let style = cfg.styles.get(target.category);
    if u.text.is_empty() {
        return (
            format!("{} — nothing heard, try again", langs::label(&u.lang)),
            false,
            String::new(),
            style,
            None,
        );
    }
    let opts = PolishOptions {
        style,
        category: target.category,
        latinize_english_terms: cfg.latinize_english_terms,
        enabled_vocab_packs: &cfg.enabled_vocab_packs,
        custom_vocab: &cfg.custom_vocab,
        snippets: &cfg.snippets,
    };
    let offline = polish::apply_offline(&u.text, &opts);
    // Keep `--dry-run` strictly local and validate target BEFORE calling AI polish.
    let mut ai_note: Option<String> = None;
    let final_clean = if !dry_run && ai_polish::should_run(&cfg.ai_polish, style) {
        if let Err(reason) = inject::validate_target(target, 0) {
            return (
                format!("{} · could not type it: {reason}", langs::label(&u.lang)),
                false,
                offline,
                style,
                Some(reason),
            );
        }
        match ai_polish::polish_bounded(session_id, &offline, style, target.category, &cfg.ai_polish) {
            Ok(polished) => polished,
            Err(reason) => {
                ai_note = Some(reason);
                offline
            }
        }
    } else {
        offline
    };
    let mut text = final_clean.clone();
    if cfg.trailing_space {
        text.push(' ');
    }
    if dry_run {
        return (format!("{} · {text}", langs::label(&u.lang)), true, final_clean, style, ai_note);
    }
    match inject::deliver(&text, target, cfg.delivery_mode) {
        Ok((n, note)) => {
            let extra = note.map(|s| format!(" · {s}")).unwrap_or_default();
            (
                format!(
                    "{} · {n} character(s) · {:.0} ms{extra}",
                    langs::label(&u.lang),
                    u.release_to_text_ms
                ),
                true,
                final_clean,
                style,
                ai_note,
            )
        }
        Err(e) => (
            format!("{} · could not type it: {e}", langs::label(&u.lang)),
            false,
            final_clean,
            style,
            ai_note,
        ),
    }
}
}

