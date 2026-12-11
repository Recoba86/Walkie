// SPDX-License-Identifier: GPL-3.0-or-later
//
// macOS platform integration and application entry point (`run_app`).
//
// Threading model:
// - Thread 0 (main thread): owns `NSApplication`, `NSStatusBar` menu, floating
//   `NSPanel`s, Home window, Settings/Onboarding window, `NSAlert`, and
//   `IsSecureEventInputEnabled()`.
// - `walkie-core` thread: owns `Pools`, `Detector`, `Config`, `ptt::record`,
//   and dispatches UI refreshes onto `DispatchQueue::main()`.
// - `walkie-macos-tap` thread: owns `kCGSessionEventTap` on a `CFRunLoop` plus
//   the 200 ms watchdog timer.

pub mod autostart;
pub mod home;
pub mod hotkey;
pub mod http;
pub mod inject;
pub mod panels;
pub mod permissions;
pub mod settings;
pub mod tray;

use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAlert, NSAlertStyle, NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate,
    NSApplicationTerminateReply,
};
use objc2_foundation::{NSBundle, NSObject, NSObjectProtocol, NSString};

use crate::app::{Cmd, Event, LogRow, Ptt, Settings, View};
use crate::capture;
use crate::config::{self, Config};
use crate::langs::{self, Detector, Pools};
use crate::platform::macos::hotkey::{Chord, Hook};
use crate::ptt::{self, Utterance};
use crate::sysinfo::physical_cores;

const USAGE: &str = "\
Walkie — hold to talk (macOS)

USAGE:
    Walkie [OPTIONS]

    Starts resident in the menu bar: the shortcut works from any application,
    and spoken words are typed at the cursor when you release the shortcut.

OPTIONS (override the config file for this run only):
    --models <DIR>      folder holding the model files
                        [default: app bundle Resources/models, ./models, or beside exe]
    --vad <NAME>        Silero VAD file inside --models   [default: silero_vad.onnx]
    --pack <FILE>       the model to start in             [default: the last one used]
    --beam <N>          beam width                        [default: 4]
    --threads <N>       engine threads  [default: min(physical cores - 1, 6)]
    --device <TEXT>     input device by part of its name  [default: system default]
    --chord <CHORD>     hold-to-talk shortcut             [default: ctrl+opt+d]
    --blocks-ms <N>     audio per Session::push, ms       [default: 20]
    --max-hold <S>      safety cap on one hold, seconds   [default: 180]
    --mode <MODE>       realtime | release                [default: realtime]
    --dry-run           show the text in the window instead of typing it
    --once              stop after one utterance
    --no-tray           no menu bar icon
    --background        start without showing the window
    --help              show this message
";

struct Args {
    models_dir: PathBuf,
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
    show_help: bool,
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
            show_help: false,
        };

        let mut i = 0;
        while i < argv.len() {
            let flag = argv[i].as_str();
            // macOS LaunchServices sometimes passes `-psn_0_...` to bundled apps.
            if flag.starts_with("-psn_") {
                i += 1;
                continue;
            }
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
                    a.beam = Some(
                        value("--beam")?
                            .parse()
                            .map_err(|_| String::from("--beam wants a number"))?,
                    )
                }
                "--threads" => {
                    a.threads = Some(
                        value("--threads")?
                            .parse()
                            .map_err(|_| String::from("--threads wants a number"))?,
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
                        value("--max-hold")?
                            .parse()
                            .map_err(|_| String::from("--max-hold wants a number"))?,
                    )
                }
                "--mode" => a.mode = Some(value("--mode")?),
                "--dry-run" => a.dry_run = true,
                "--once" => a.once = true,
                "--no-tray" => a.no_tray = true,
                "--background" => a.background = true,
                "--help" | "-h" => {
                    a.show_help = true;
                    return Ok(a);
                }
                other => return Err(format!("unknown option {other:?}\n\n{USAGE}")),
            }
            i += 1;
        }
        Ok(a)
    }
}

fn find_models() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    // 1. macOS .app bundle Resources/models
    let bundle = NSBundle::mainBundle();
    if let Some(res) = bundle.resourcePath() {
        candidates.push(PathBuf::from(res.to_string()).join("models"));
    }
    // 2. Working directory
    candidates.push(PathBuf::from("models"));
    // 3. Executable directory and up to 4 parents (covers target/release & bundle MacOS)
    if let Ok(exe) = std::env::current_exe() {
        if let Some(macos_dir) = exe.parent()
            && let Some(contents_dir) = macos_dir.parent()
        {
            candidates.push(contents_dir.join("Resources").join("models"));
        }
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

/// Exclusive non-blocking advisory lock held for process lifetime to enforce
/// single-instance execution per user account.
struct InstanceLock(#[allow(dead_code)] File);

fn acquire_instance_lock() -> Result<Option<InstanceLock>, String> {
    let dir = config::data_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let lock_path = dir.join("walkie.lock");
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|e| format!("could not open {}: {e}", lock_path.display()))?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EWOULDBLOCK)
            || err.raw_os_error() == Some(libc::EAGAIN)
        {
            return Ok(None);
        }
        return Err(format!("could not lock {}: {err}", lock_path.display()));
    }
    Ok(Some(InstanceLock(file)))
}

/// Display a native `NSAlert` safely on the main thread.
pub fn show_alert(title: &str, body: &str, error: bool) {
    let title = title.to_owned();
    let body = body.to_owned();
    let run = move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(&title));
        alert.setInformativeText(&NSString::from_str(&body));
        alert.setAlertStyle(if error {
            NSAlertStyle::Critical
        } else {
            NSAlertStyle::Informational
        });
        let app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        alert.runModal();
    };
    if MainThreadMarker::new().is_some() {
        run();
    } else {
        DispatchQueue::main().exec_async(run);
    }
}

struct AppDelegateIvars {
    tx: Sender<Event>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppDelegateIvars]
    struct WalkieAppDelegate;

    unsafe impl NSObjectProtocol for WalkieAppDelegate {}

    unsafe impl NSApplicationDelegate for WalkieAppDelegate {
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_reopen(&self, _sender: &NSApplication, _has_visible: bool) -> bool {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::OpenHome));
            true
        }

        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _sender: &NSApplication) -> NSApplicationTerminateReply {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::Quit));
            NSApplicationTerminateReply::TerminateNow
        }
    }
);

impl WalkieAppDelegate {
    fn new(mtm: MainThreadMarker, tx: Sender<Event>) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(AppDelegateIvars { tx });
        unsafe { msg_send![super(this), init] }
    }
}

pub fn run_app() -> ExitCode {
    let mut args = match Args::parse(std::env::args().skip(1).collect()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    if args.show_help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if !args.models_given {
        args.models_dir = find_models();
    }

    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("Walkie must be launched on the main thread");
        return ExitCode::from(2);
    };

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let _lock = match acquire_instance_lock() {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            show_alert(
                "Walkie is already running",
                "Look for Walkie's icon in the menu bar at the top of your screen.",
                false,
            );
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            show_alert("Walkie could not start", &e, true);
            return ExitCode::from(2);
        }
    };

    let loaded = config::load_detailed();
    let persisted_cfg = loaded.config;
    if let Some(msg) = &loaded.note {
        show_alert("Walkie configuration reset", msg, false);
    }
    if (loaded.first_run || loaded.note.is_some())
        && let Err(e) = config::save(&persisted_cfg)
    {
        show_alert("Could not save configuration", &e, true);
    }

    // Apply one-run CLI overrides without mutating `persisted_cfg`.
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
        cfg.chord = chord.config_string();
    }
    if let Some(blocks) = args.blocks_ms {
        cfg.blocks_ms = blocks.clamp(10, 1000);
    }
    if let Some(hold) = args.max_hold_s {
        if !hold.is_finite() || hold < 0.0 {
            show_alert(
                "Invalid option",
                &format!("--max-hold wants a non-negative finite number, not {hold}"),
                true,
            );
            return ExitCode::from(2);
        }
        cfg.max_hold_s = hold;
    }
    if let Some(mode) = args.mode.as_deref() {
        let live = match mode.to_ascii_lowercase().as_str() {
            "realtime" | "live" => true,
            "release" | "off" => false,
            other => {
                show_alert(
                    "Invalid option",
                    &format!("--mode wants realtime or release, not {other:?}"),
                    true,
                );
                return ExitCode::from(2);
            }
        };
        cfg.set_realtime(live);
    }

    let live = cfg.is_realtime();
    let chord = Chord::parse(&cfg.chord)
        .unwrap_or_else(|_| Chord::parse(config::default_chord()).expect("default macOS chord"));
    let threads = if cfg.threads == 0 {
        physical_cores().saturating_sub(1).clamp(1, 6)
    } else {
        cfg.threads
    };

    let mut pools = Pools::new(args.models_dir.clone(), args.vad.clone(), threads);
    let Some(start) = pools.start_pack(cfg.start_pack.as_deref()) else {
        show_alert(
            "No speech model is installed",
            "Walkie could not find en-fa.tzf and silero_vad.onnx.\n\n\
             Make sure the bundled models folder is intact inside Walkie.app/Contents/Resources/models.",
            true,
        );
        return ExitCode::from(2);
    };
    cfg.start_pack = Some(start.file.to_owned());
    if let Err(e) = pools.get(start.file) {
        show_alert("Could not load speech model", &e, true);
        return ExitCode::from(2);
    }

    let (tx, rx) = mpsc::channel::<Event>();
    let delegate = WalkieAppDelegate::new(mtm, tx.clone());
    app.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*delegate)));

    let tip = format!("Walkie — hold {}", chord.describe());
    if !args.no_tray {
        tray::init(mtm, tx.clone(), &tip, live, autostart::is_enabled());
    }
    panels::init(mtm);

    let worker_tx = tx.clone();
    let worker = thread::Builder::new()
        .name(String::from("walkie-core"))
        .spawn(move || {
            run_core_loop(args, cfg, persisted_cfg, chord, pools, worker_tx, rx);
            tray::teardown();
            panels::teardown();
            home::teardown();
            settings::teardown();
            DispatchQueue::main().exec_async(|| {
                if let Some(mtm) = MainThreadMarker::new() {
                    NSApplication::sharedApplication(mtm).terminate(None);
                }
            });
        });

    if let Err(e) = worker {
        show_alert("Walkie could not start", &format!("could not spawn core thread: {e}"), true);
        return ExitCode::from(2);
    }

    app.run();
    ExitCode::SUCCESS
}

struct CoreApp {
    cfg: Config,
    persisted_cfg: Config,
    ptt_cfg: ptt::Config,
    chord: Chord,
    live: bool,
    tx: Sender<Event>,
    downloading: Option<String>,
    download_progress: Option<(String, u64, u64)>,
    log: Vec<LogRow>,
}

fn run_core_loop(
    args: Args,
    cfg: Config,
    persisted_cfg: Config,
    chord: Chord,
    mut pools: Pools,
    tx: Sender<Event>,
    rx: mpsc::Receiver<Event>,
) {
    let mut detector: Option<Detector> =
        pools.detector_path().and_then(|path| Detector::load(&path).ok());

    let (hook_tx, hook_rx) = mpsc::channel::<Ptt>();
    {
        let relay_tx = tx.clone();
        let _ = thread::Builder::new()
            .name(String::from("walkie-hook-relay"))
            .spawn(move || {
                for ptt in hook_rx {
                    if relay_tx.send(Event::Ptt(ptt)).is_err() {
                        break;
                    }
                }
            });
    }

    let mut hook: Option<Hook> = try_start_hook(chord, &hook_tx);

    // Download the small spoken-language detector once if not bundled/present.
    if detector.is_none() {
        let worker = tx.clone();
        let _ = thread::Builder::new().name(String::from("walkie-detector")).spawn(move || {
            let name = String::from(langs::DETECTOR);
            let progress = worker.clone();
            let result = langs::ensure_detector(move |got, total| {
                let _ = progress.send(Event::Progress { file: name.clone(), got, total });
            });
            let _ = worker.send(Event::Installed {
                file: String::from(langs::DETECTOR),
                error: result.err(),
            });
        });
    }

    let ptt_cfg = ptt::Config {
        beam: cfg.beam,
        blocks_ms: cfg.blocks_ms,
        device: cfg.device.clone(),
        max_hold_s: cfg.max_hold_s,
        live: cfg.is_realtime(),
        start_pack: cfg.start_pack.clone(),
    };
    let mut app = CoreApp {
        live: cfg.is_realtime(),
        cfg,
        persisted_cfg,
        ptt_cfg,
        chord,
        tx: tx.clone(),
        downloading: None,
        download_progress: None,
        log: Vec::new(),
    };

    let initial_status = if hook.is_some() { "Ready" } else { "Permissions needed" };
    let initial_detail = if hook.is_some() {
        format!("Hold {} and speak", app.chord.describe())
    } else {
        String::from("Grant Accessibility in Settings to arm your global shortcut")
    };
    publish(&pools, &app, initial_status, &initial_detail, detector.is_some());

    // Interactive first launch shows the Shortcut Onboarding screen; background
    // launches keep `onboarding_done == false` so the next interactive launch asks.
    if !args.background {
        if !app.persisted_cfg.onboarding_done {
            open_settings_window(&app, true);
        } else {
            home::show(app.tx.clone());
        }
    }

    let mut queued: Vec<Event> = Vec::new();
    loop {
        let event = match queued.pop() {
            Some(e) => e,
            None => {
                // When waiting for Accessibility permission, poll every 2 s so
                // flipping the macOS toggle arms Walkie immediately without restart.
                if hook.is_none() {
                    match rx.recv_timeout(Duration::from_secs(2)) {
                        Ok(e) => e,
                        Err(RecvTimeoutError::Timeout) => {
                            if let Some(h) = try_start_hook(app.chord, &hook_tx) {
                                hook = Some(h);
                                settings::refresh_permissions();
                                publish(
                                    &pools,
                                    &app,
                                    "Ready",
                                    &format!("Hold {} and speak", app.chord.describe()),
                                    detector.is_some(),
                                );
                            }
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    match rx.recv() {
                        Ok(e) => e,
                        Err(_) => break,
                    }
                }
            }
        };

        match event {
            Event::Ptt(Ptt::Up | Ptt::Cancel) => continue,
            Event::Ptt(Ptt::Down) => {
                // Ensure microphone permission is granted before opening capture.
                if permissions::microphone_status() != permissions::MicStatus::Authorized {
                    publish(
                        &pools,
                        &app,
                        "Microphone needed",
                        "Grant Microphone permission in Settings to dictate.",
                        detector.is_some(),
                    );
                    open_settings_window(&app, !app.persisted_cfg.onboarding_done);
                    continue;
                }

                let target = inject::snapshot_target();
                panels::show_pill();
                tray::set_active(true);
                publish(
                    &pools,
                    &app,
                    "Listening…",
                    &format!("Release {} to write it", app.chord.describe()),
                    detector.is_some(),
                );

                let mut deferred: Vec<Event> = Vec::new();
                let mut quit_requested = false;
                let mut cancelled = false;
                let utterance = ptt::record(
                    &mut pools,
                    &app.ptt_cfg,
                    detector.as_ref(),
                    || loop {
                        match rx.try_recv() {
                            Ok(Event::Ptt(Ptt::Up)) => return ptt::Signal::Stop,
                            Ok(Event::Ptt(Ptt::Cancel)) => {
                                cancelled = true;
                                return ptt::Signal::Stop;
                            }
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
                        panels::show_preview(text.to_owned());
                        panels::set_words(text.split_whitespace().count());
                    },
                    |peak| {
                        panels::set_level(peak);
                    },
                );

                panels::hide_pill();
                panels::hide_preview();
                tray::set_active(false);

                if quit_requested {
                    break;
                }
                if cancelled {
                    publish(
                        &pools,
                        &app,
                        "Ready",
                        "Dictation cancelled (shortcut interrupted or Secure Input active)",
                        detector.is_some(),
                    );
                    queued.extend(deferred.into_iter().rev());
                    continue;
                }

                match utterance {
                    Ok(u) => {
                        if app.cfg.start_pack.as_deref() != Some(u.pack.as_str()) {
                            app.cfg.start_pack = Some(u.pack.clone());
                            app.persisted_cfg.start_pack = Some(u.pack.clone());
                            app.ptt_cfg.start_pack = app.cfg.start_pack.clone();
                            let _ = config::save(&app.persisted_cfg);
                        }
                        let (detail, typed) = deliver(&u, &target, args.dry_run, &app.cfg);
                        if !u.text.trim().is_empty() {
                            app.log.push(LogRow {
                                lang: langs::label(&u.lang).to_owned(),
                                words: u.words,
                                spoke_s: u.held_ms / 1000.0,
                                wrote_ms: u.release_to_text_ms,
                                ok: typed,
                            });
                            if app.log.len() > 200 {
                                let drain = app.log.len() - 200;
                                app.log.drain(..drain);
                            }
                        }
                        publish(&pools, &app, "Ready", &detail, detector.is_some());
                    }
                    Err(e) => {
                        publish(&pools, &app, "Could not record", &e, detector.is_some());
                    }
                }

                queued.extend(deferred.into_iter().rev());
                if args.once {
                    break;
                }
            }
            Event::Progress { file, got, total } => {
                app.download_progress = Some((file, got, total));
                publish(&pools, &app, "Ready", "Downloading language pack…", detector.is_some());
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
                        show_alert("Language detector failed", e, true);
                    }
                    publish(&pools, &app, "Ready", &detail, detector.is_some());
                } else {
                    pools.forget(&file);
                    app.downloading = None;
                    app.download_progress = None;
                    if let Some(e) = &error {
                        show_alert(&format!("Could not install {file}"), e, true);
                    }
                    let detail = if error.is_none() {
                        format!("{} added", langs::pack(&file).map_or(file.as_str(), |p| p.name))
                    } else {
                        String::from("The download failed — try again")
                    };
                    publish(&pools, &app, "Ready", &detail, detector.is_some());
                }
            }
            Event::Cmd(cmd) => match cmd {
                Cmd::Quit => break,
                Cmd::OpenHome => home::show(app.tx.clone()),
                Cmd::OpenLanguages => home::open_languages(app.tx.clone()),
                Cmd::OpenSettings => open_settings_window(&app, false),
                Cmd::RecheckPermissions => {
                    if hook.is_none() {
                        hook = try_start_hook(app.chord, &hook_tx);
                    }
                    settings::refresh_permissions();
                    let status = if hook.is_some() { "Ready" } else { "Permissions needed" };
                    let detail = if hook.is_some() {
                        format!("Hold {} and speak", app.chord.describe())
                    } else {
                        String::from("Grant Accessibility in Settings to arm your global shortcut")
                    };
                    publish(&pools, &app, status, &detail, detector.is_some());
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
                        &app,
                        "Ready",
                        if app.live {
                            "Live preview is on"
                        } else {
                            "Nothing is shown while you speak"
                        },
                        detector.is_some(),
                    );
                }
                Cmd::ToggleAutostart => {
                    let want = !autostart::is_enabled();
                    match autostart::set(want) {
                        Ok(now) => {
                            app.cfg.autostart = now;
                            app.persisted_cfg.autostart = now;
                            tray::set_autostart(now);
                        }
                        Err(e) => show_alert("Could not change login item", &e, true),
                    }
                    let _ = config::save(&app.persisted_cfg);
                    publish(&pools, &app, "Ready", "Login setting updated", detector.is_some());
                }
                Cmd::ApplySettings(next) => {
                    match Chord::parse(&next.chord) {
                        Ok(parsed) => {
                            hotkey::set_chord(parsed);
                            app.chord = parsed;
                            let saved = parsed.config_string();
                            app.cfg.chord = saved.clone();
                            app.persisted_cfg.chord = saved;
                            app.persisted_cfg.onboarding_done = true;
                            tray::set_tooltip(format!("Walkie — hold {}", parsed.describe()));
                        }
                        Err(e) => show_alert("Shortcut not changed", &e, true),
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
                                tray::set_autostart(now);
                            }
                            Err(e) => show_alert("Could not change login item", &e, true),
                        }
                    } else {
                        app.cfg.autostart = next.autostart;
                        app.persisted_cfg.autostart = next.autostart;
                    }
                    let _ = config::save(&app.persisted_cfg);
                    if hook.is_none() {
                        hook = try_start_hook(app.chord, &hook_tx);
                    }
                    publish(
                        &pools,
                        &app,
                        if hook.is_some() { "Ready" } else { "Permissions needed" },
                        &format!("Shortcut saved: {}", app.chord.describe()),
                        detector.is_some(),
                    );
                }
                Cmd::DownloadPack(file) => {
                    if pools.installed(&file) || app.downloading.is_some() {
                        continue;
                    }
                    app.downloading = Some(file.clone());
                    app.download_progress = Some((file.clone(), 0, 0));
                    publish(&pools, &app, "Ready", &format!("Downloading {file}…"), detector.is_some());
                    let worker = app.tx.clone();
                    let spawn_res = thread::Builder::new()
                        .name(String::from("walkie-download"))
                        .spawn(move || {
                            let progress = worker.clone();
                            let name = file.clone();
                            let result = langs::install(&file, move |got, total| {
                                let _ = progress.send(Event::Progress {
                                    file: name.clone(),
                                    got,
                                    total,
                                });
                            });
                            let _ = worker.send(Event::Installed { file, error: result.err() });
                        });
                    if let Err(e) = spawn_res {
                        app.downloading = None;
                        app.download_progress = None;
                        show_alert("Download failed to start", &e.to_string(), true);
                        publish(&pools, &app, "Ready", "Could not start download", detector.is_some());
                    }
                }
                Cmd::RemovePack(file) => {
                    pools.forget(&file);
                    if let Err(e) = langs::remove(&file) {
                        show_alert(&format!("Could not remove {file}"), &e, true);
                    }
                    publish(&pools, &app, "Ready", "Language removed", detector.is_some());
                }
            },
        }
    }

    drop(hook);
}

fn try_start_hook(chord: Chord, tx: &Sender<Ptt>) -> Option<Hook> {
    if !permissions::accessibility_trusted(false) {
        return None;
    }
    hotkey::spawn(chord, tx.clone()).ok()
}

fn open_settings_window(app: &CoreApp, onboarding: bool) {
    let values = Settings {
        device: app.cfg.device.clone(),
        chord: app.cfg.chord.clone(),
        live: app.live,
        autostart: autostart::is_enabled(),
    };
    let devices = capture::devices().unwrap_or_default();
    settings::open(app.tx.clone(), values, devices, onboarding);
}

fn publish(pools: &Pools, app: &CoreApp, status: &str, detail: &str, detecting: bool) {
    let installed: Vec<String> = pools.installed_packs().iter().map(|p| p.file.to_owned()).collect();
    let removable: Vec<String> =
        installed.iter().filter(|f| langs::dir().join(f).exists()).cloned().collect();
    let view = View {
        status: status.to_owned(),
        detail: detail.to_owned(),
        chord: app.chord.describe(),
        live: app.live,
        autostart: autostart::is_enabled(),
        detecting,
        installed,
        removable,
        download: app.download_progress.clone(),
        log: app.log.clone(),
        permission_note: permissions::missing_summary(),
    };
    home::refresh(view);
}

fn deliver(u: &Utterance, target: &inject::Target, dry_run: bool, cfg: &Config) -> (String, bool) {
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
                "{} · {n} unit(s) · {:.0} ms",
                langs::label(&u.lang),
                u.release_to_text_ms
            ),
            true,
        ),
        Err(e) => (format!("{} — could not type: {e}", langs::label(&u.lang)), false),
    }
}
