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

use walkie::app::{Cmd, Event, Settings};
use walkie::capture;
use walkie::config::{self, Config};
use walkie::langs::{self, Detector, Pools};
use walkie::platform::autostart;
use walkie::platform::home;
use walkie::platform::hotkey::{self, Chord, Ptt};
use walkie::platform::indicator::{self, Indicator};
use walkie::platform::inject;
use walkie::platform::overlay::{self, Overlay};
use walkie::platform::settings::{self, SettingsWindow};
use walkie::platform::tray::{self, Tray};
use walkie::ptt::{self, Utterance};
use walkie::sysinfo::physical_cores;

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
    let _hook = hotkey::spawn(chord, hook_tx)?;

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
    if detector.is_none() {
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

    let ptt_cfg = ptt::Config {
        beam: cfg.beam,
        blocks_ms: cfg.blocks_ms,
        device: cfg.device.clone(),
        max_hold_s: cfg.max_hold_s,
        live,
        start_pack: cfg.start_pack.clone(),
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
    };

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
            Event::Ptt(Ptt::Up | Ptt::Cancel) => continue,
            Event::Ptt(Ptt::Down) => {
                let target = inject::foreground();
                // Up before the microphone opens, so a hold shows its sign at once.
                let pill = indicator.as_ref();
                if let Some(pill) = pill {
                    pill.show();
                }
                // The tray icon lights up for the whole hold, so the state of the
                // app is readable without opening the window.
                tray::set_active(true);
                home::update(|v| {
                    v.status = String::from("Listening…");
                    v.detail = format!("Release {} to write it", app.chord.describe());
                });

                // A command or a download can finish while the chord is held. Quit
                // cancels the hold immediately; other commands are deferred until
                // after delivery.
                let mut deferred: Vec<Event> = Vec::new();
                let mut quit_requested = false;
                let strip = overlay.as_ref();
                let utterance = ptt::record(
                    &mut pools,
                    &app.ptt_cfg,
                    detector.as_ref(),
                    || loop {
                        match rx.try_recv() {
                            Ok(Event::Ptt(Ptt::Up | Ptt::Cancel)) => return ptt::Signal::Stop,
                            Ok(Event::Ptt(Ptt::Down)) => {}
                            Ok(Event::Cmd(Cmd::Quit)) => {
                                quit_requested = true;
                                return ptt::Signal::Stop;
                            }
                            Ok(other) => deferred.push(other),
                            Err(mpsc::TryRecvError::Empty) => return ptt::Signal::Continue,
                            Err(mpsc::TryRecvError::Disconnected) => {
                                quit_requested = true;
                                return ptt::Signal::Stop;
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
                // Down before the text goes in: neither the strip nor the pill may
                // sit over the line it is about to type into.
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
                    Ok(u) => {
                        if app.cfg.start_pack.as_deref() != Some(u.pack.as_str()) {
                            app.cfg.start_pack = Some(u.pack.clone());
                            app.persisted_cfg.start_pack = Some(u.pack.clone());
                            app.ptt_cfg.start_pack = app.cfg.start_pack.clone();
                            let _ = config::save(&app.persisted_cfg);
                        }
                        let (detail, typed) = deliver(&u, target, args.dry_run, &app.cfg);
                        publish(
                            &pools,
                            &app.cfg,
                            "Ready",
                            &detail,
                            detector.is_some(),
                            app.download_progress.clone(),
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
                    publish(&pools, &app.cfg, "Ready", &detail, detector.is_some(), None);
                }
            }
            Event::Cmd(cmd) => match cmd {
                Cmd::Quit => break,
                Cmd::OpenHome => home.show(),
                Cmd::OpenLanguages => home::open_languages(),
                Cmd::OpenSettings => {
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
                    };
                    let devices = capture::devices().unwrap_or_default();
                    match settings::open(app.tx.clone(), values, devices) {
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
                    let _ = config::save(&app.persisted_cfg);
                    publish(
                        &pools,
                        &app.cfg,
                        "Ready",
                        "Settings saved",
                        detector.is_some(),
                        app.download_progress.clone(),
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
                    publish(
                        &pools,
                        &app.cfg,
                        "Ready",
                        "Language removed",
                        detector.is_some(),
                        app.download_progress.clone(),
                    );
                }
                Cmd::RecheckPermissions => {}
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
}

fn mode_line(live: bool) -> String {
    if live {
        String::from("Live preview is on")
    } else {
        String::from("Nothing is shown while you speak")
    }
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

/// Put the words where the caret was, and say in the window what happened.
fn deliver(u: &Utterance, target: isize, dry_run: bool, cfg: &Config) -> (String, bool) {
    if u.text.is_empty() {
        return (format!("{} — nothing heard, try again", langs::label(&u.lang)), false);
    }
    let mut text = u.text.clone();
    if cfg.trailing_space {
        text.push(' ');
    }
    if dry_run {
        return (format!("{} · {text}", langs::label(&u.lang)), true);
    }
    match inject::insert(&text, target) {
        Ok(n) => (
            format!(
                "{} · {n} character(s) · {:.0} ms",
                langs::label(&u.lang),
                u.release_to_text_ms
            ),
            true,
        ),
        Err(e) => (format!("{} · could not type it: {e}", langs::label(&u.lang)), false),
    }
}
}

