// SPDX-License-Identifier: GPL-3.0-or-later
//
// macOS platform integration and application entry point (`run_app`).

pub mod autostart;
pub mod home;
pub mod hotkey;
pub mod http;
pub mod inject;
pub mod panels;
pub mod permissions;
pub mod sound;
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
    NSApplicationTerminateReply, NSFont, NSMenu, NSMenuItem, NSWorkspace,
};
use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};
use objc2_foundation::{NSBundle, NSNotification, NSObject, NSObjectProtocol, NSString, NSURL};

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C" {
    fn CTFontManagerRegisterFontsForURL(
        font_url: *const std::ffi::c_void,
        scope: u32,
        error: *mut *mut std::ffi::c_void,
    ) -> bool;
}

/// Register the bundled static Vazirmatn-Regular.ttf once for this process so
/// `NSFont` renders Persian & mixed Persian-English dictation text crisply.
pub fn persian_font(size: f64) -> Retained<NSFont> {
    static REGISTERED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let ok = *REGISTERED.get_or_init(|| {
        let font_path = config::data_dir().join("fonts").join("Vazirmatn-Regular.ttf");
        let need_write = fs::metadata(&font_path)
            .map(|m| m.len() != crate::platform::VAZIRMATN_TTF.len() as u64)
            .unwrap_or(true);
        if need_write {
            if let Some(parent) = font_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if fs::write(&font_path, crate::platform::VAZIRMATN_TTF).is_err() {
                return false;
            }
        }
        let Some(path_str) = font_path.to_str() else {
            return false;
        };
        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath(&ns_path);
        let url_ptr: *const NSURL = &*url;
        // kCTFontManagerScopeProcess = 1; pass NULL for error to avoid leaking CFErrorRef.
        unsafe { CTFontManagerRegisterFontsForURL(url_ptr.cast(), 1, std::ptr::null_mut()) }
    });
    if ok
        && let Some(f) = NSFont::fontWithName_size(&NSString::from_str("Vazirmatn-Regular"), size)
    {
        return f;
    }
    NSFont::systemFontOfSize(size)
}

use crate::ai_polish;
use crate::dictation;
use crate::translation;
use crate::app::{Cmd, Event, Ptt, View};
use crate::capture;
use crate::config::{self, Config};
use crate::history::HistoryStore;
use crate::langs::{self, Detector, Pools};
use crate::platform::macos::hotkey::{Chord, Hook};
use crate::platform::macos::sound::Cue;
use crate::polish::{SnippetRule, VocabRule};
use crate::ptt::{self, End};
use crate::sysinfo::physical_cores;
use crate::update::{self, UpdateCheck};

const USAGE: &str = "\
Walkie — hold to talk (macOS)

USAGE:
    Walkie [OPTIONS]

    Starts resident in the menu bar: hold your shortcut (or double-tap for
    Hands-Free mode) from any app, speak, and Walkie types at your cursor.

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
    let bundle = NSBundle::mainBundle();
    if let Some(res) = bundle.resourcePath() {
        candidates.push(PathBuf::from(res.to_string()).join("models"));
    }
    candidates.push(PathBuf::from("models"));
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

struct InstanceLock(#[allow(dead_code)] File);

fn acquire_instance_lock() -> Result<Option<InstanceLock>, String> {
    let dir = config::data_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let lock_path = dir.join("walkie.lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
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
    } else if let Some(main) = CFRunLoop::main() {
        // Not a GCD block: `runModal` inside one would keep the main queue from
        // draining until the alert is closed. Default mode shows alerts one by one.
        let block = block2::RcBlock::new(run);
        unsafe { main.perform_block(kCFRunLoopDefaultMode.map(|mode| mode.as_ref()), Some(&block)) };
        main.wake_up();
    }
}

pub fn open_browser_url(url_str: &str) {
    let owned = url_str.to_owned();
    DispatchQueue::main().exec_async(move || {
        let ns = NSString::from_str(&owned);
        if let Some(url) = NSURL::URLWithString(&ns) {
            NSWorkspace::sharedWorkspace().openURL(&url);
        }
    });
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
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            autostart::note_launch();
        }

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

fn install_edit_menu(mtm: MainThreadMarker, app: &NSApplication) {
    let main_menu = NSMenu::new(mtm);
    let app_item = NSMenuItem::new(mtm);
    let app_sub = NSMenu::new(mtm);
    let quit_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str("Quit Walkie"),
            Some(objc2::sel!(terminate:)),
            &NSString::from_str("q"),
        )
    };
    let close_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str("Close"),
            Some(objc2::sel!(performClose:)),
            &NSString::from_str("w"),
        )
    };
    app_sub.addItem(&close_item);
    app_sub.addItem(&quit_item);
    app_item.setSubmenu(Some(&app_sub));
    main_menu.addItem(&app_item);

    let edit_item = NSMenuItem::new(mtm);
    let edit_sub = NSMenu::initWithTitle(mtm.alloc(), &NSString::from_str("Edit"));
    for (title, action, key) in [
        ("Undo", objc2::sel!(undo:), "z"),
        ("Cut", objc2::sel!(cut:), "x"),
        ("Copy", objc2::sel!(copy:), "c"),
        ("Paste", objc2::sel!(paste:), "v"),
        ("Select All", objc2::sel!(selectAll:), "a"),
    ] {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            )
        };
        edit_sub.addItem(&item);
    }
    edit_item.setSubmenu(Some(&edit_sub));
    main_menu.addItem(&edit_item);
    app.setMainMenu(Some(&main_menu));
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
    install_edit_menu(mtm, &app);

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
        && !loaded.keep_file
        && let Err(e) = config::save(&persisted_cfg)
    {
        show_alert("Could not save configuration", &e, true);
    }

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
            "Walkie could not find fa.tzf and silero_vad.onnx.\n\n\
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
        tray::init(mtm, tx.clone(), &tip, live, autostart::is_enabled(), &cfg.active_icon_color);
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
    history: HistoryStore,
    update_status: Option<String>,
    model_update_status: Option<String>,
    pending_model_updates: Vec<langs::ModelUpdateItem>,
    model_checking: bool,
    model_updating: bool,
    ai_test_status: Option<String>,
    devices: Vec<String>,
}

fn lang_lock_from_mode(mode: &str) -> Option<String> {
    let m = mode.trim();
    if m.is_empty() || m.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(m.to_ascii_lowercase())
    }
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
            .spawn(move || translation::relay(hook_rx, relay_tx));
    }

    {
        let wake = tx.clone();
        hotkey::on_tap_lost(move || {
            let _ = wake.send(Event::Cmd(Cmd::RecheckPermissions));
        });
    }
    let mut hook: Option<Hook> = try_start_hook(chord, cfg.hands_free_double_tap, &hook_tx);

    if !args.dry_run && detector.is_none() {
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

    let mut history = HistoryStore::load(
        cfg.history_enabled,
        cfg.store_raw_text,
        cfg.history_retention_days,
    );
    if let Some(error) = history.take_error() {
        show_alert("History storage error", &error, true);
    }
    let ptt_cfg = ptt::Config {
        beam: cfg.beam,
        blocks_ms: cfg.blocks_ms,
        device: cfg.device.clone(),
        max_hold_s: cfg.max_hold_s,
        live: cfg.is_realtime(),
        start_pack: cfg.start_pack.clone(),
        lang_lock: lang_lock_from_mode(&cfg.lang_mode),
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
        history,
        update_status: None,
        model_update_status: None,
        pending_model_updates: Vec::new(),
        model_checking: false,
        model_updating: false,
        ai_test_status: None,
        devices: Vec::new(),
    };
    spawn_device_refresh(&app.tx);
    let translation_err = translation::configure(&mut app.cfg).err();

    let initial_status = if hook.is_some() { "Ready" } else { "Permissions needed" };
    let initial_detail = if hook.is_some() {
        format!("Hold {} and speak (tap twice for Hands-Free)", app.chord.describe())
    } else {
        String::from("Grant Accessibility in Settings to arm your global shortcut")
    };
    publish(&pools, &app, initial_status, &initial_detail, detector.is_some());

    if !args.background {
        let at_login = autostart::launched_at_login();
        if !app.persisted_cfg.onboarding_done {
            home::open_tab(app.tx.clone(), home::TAB_HOME);
        } else if hook.is_none() || (at_login && permissions::missing_summary().is_some()) {
            home::open_tab(app.tx.clone(), home::TAB_SETTINGS);
        } else if !at_login {
            home::show(app.tx.clone());
        }
    }

    macro_rules! persist_settings {
        () => {
            if let Err(error) = config::save(&app.persisted_cfg) {
                publish(&pools, &app, "Not saved", &error, detector.is_some());
                show_alert("Settings not saved", &error, true);
                continue;
            }
        };
    }
    use crate::offline;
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
    if let Some(error) = translation_err {
        show_alert("Translation profiles", &error, true);
    }
    let mut queued = std::collections::VecDeque::new();
    let mut shown_day = crate::history::calendar_wait().0;
    loop {
        offline_work.configure(&app.cfg);
        let (day, wait) = crate::history::calendar_wait();
        let wait = offline_work.limit_wait(wait);
        if day != shown_day {
            shown_day = day;
            home::refresh_weekly(app.history.weekly_stats());
        }
        let event = match queued.pop_front() {
            Some(e) => e,
            None => {
                if hook.is_none() {
                    match rx.recv_timeout(Duration::from_secs(2)) {
                        Ok(e) => e,
                        Err(RecvTimeoutError::Timeout) => {
                            if let Some(h) =
                                try_start_hook(app.chord, app.cfg.hands_free_double_tap, &hook_tx)
                            {
                                hook = Some(h);
                                home::refresh_permissions();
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
                    match rx.recv_timeout(wait) {
                        Ok(e) => e,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            }
        };

        // Drop a hook whose tap stayed dead; `RecheckPermissions` below starts a new one.
        if matches!(event, Event::Cmd(Cmd::RecheckPermissions))
            && hook.as_ref().is_some_and(Hook::needs_respawn)
        {
            hook = None;
        }

        match event {
            Event::Offline(action) => offline_work.handle(action, &mut app.cfg, &mut app.persisted_cfg, &app.tx),
            Event::Ptt(Ptt::Offline(id)) => offline_work.show(id, &app.cfg, &app.tx),
            // Typed after the older dictation it would otherwise overtake.
            Event::Translated(generation, result) if dictations.busy() => {
                held_translation = Some(Event::Translated(generation, result));
            }
            Event::Translated(generation, result) => {
                if let Some(outcome) = translations.finish(generation, result, &app.cfg, &mut app.history, &app.tx) {
                    panels::hide_preview();
                    let (status, detail, cue) = match outcome {
                        Ok(detail) => ("Ready", detail, Cue::Stop),
                        Err(error) => ("Translation stopped", error, Cue::Cancel),
                    };
                    sound::play(cue, app.cfg.sound_cues);
                    publish(&pools, &app, status, &detail, detector.is_some());
                    if let Some(error) = app.history.take_error() { show_alert("Translation profiles", &error, true); }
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
                    panels::hide_preview();
                }
                sound::play(Cue::Cancel, app.cfg.sound_cues);
                publish(&pools, &app, "Ready", "Dictation cancelled", detector.is_some());
                if args.once { break; }
            }
            Event::Ptt(Ptt::Cancel) if translations.busy() => {
                translations.reset();
                panels::hide_preview();
                publish(&pools, &app, "Ready", "Translation cancelled", detector.is_some());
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
                        panels::show_profile(label.clone());
                        let (status, detail) = if translations.busy() {
                            ("Translating…", "Esc to cancel")
                        } else if dictations.busy() {
                            ("Polishing…", "Esc to cancel")
                        } else {
                            (if hook.is_some() { "Ready" } else { "Permissions needed" }, label.as_str())
                        };
                        publish(&pools, &app, status, detail, detector.is_some());
                    }
                    result => {
                        panels::hide_pill();
                        let (status, detail) = if translations.busy() {
                            ("Translating…", "Esc to cancel")
                        } else if dictations.busy() {
                            ("Polishing…", "Esc to cancel")
                        } else {
                            (if hook.is_some() { "Ready" } else { "Permissions needed" }, "Profile not changed")
                        };
                        publish(&pools, &app, status, detail, detector.is_some());
                        if let Err(error) = result { show_alert("Profile not changed", &error, true); }
                    }
                }
            }
            Event::Ptt(Ptt::BlockedSelector | Ptt::Prefix) => continue,
            Event::Ptt(Ptt::Down) => {
                offline_work.cancel_selection();
                if translations.busy() { panels::hide_preview(); }
                translations.reset();
                let selected = app.cfg.translation.recording();
                if permissions::microphone_status() != permissions::MicStatus::Authorized {
                    if let Some(selection) = selected { selection.session.retire(); }
                    publish(
                        &pools,
                        &app,
                        "Microphone needed",
                        "Grant Microphone permission in Settings to dictate.",
                        detector.is_some(),
                    );
                    home::open_tab(app.tx.clone(), home::TAB_SETTINGS);
                    hotkey::notify_session_ended();
                    continue;
                }

                let target = inject::snapshot_target();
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
                panels::set_lang_badge(&selected.map_or(badge_owned, |_| app.cfg.translation.badge()));
                panels::show_pill();
                tray::set_active(true);
                sound::play(Cue::Start, app.cfg.sound_cues);
                // Keep model discovery, history and settings queries off the path
                // between the shortcut and opening the microphone.
                let detail = match selected.and_then(|s| app.cfg.translation.profiles.get(s.index)) {
                    Some(profile) => format!("{} → {}", profile.name, profile.target),
                    None => format!("Release {} to write it · Esc cancels", app.chord.describe()),
                };
                home::listening(detail);
                let mut deferred: Vec<Event> = Vec::new();
                let mut quit_requested = false;
                let sound_enabled = app.cfg.sound_cues;
                let mut switching = None;
                let utterance = ptt::record(
                    &mut pools,
                    &app.ptt_cfg,
                    detector.as_ref(),
                    || loop {
                        match rx.try_recv() {
                            Ok(Event::Ptt(Ptt::PendingGap(at))) => return ptt::Signal::HoldGap(at),
                            Ok(Event::Ptt(Ptt::HandsFree)) => {
                                panels::set_hands_free(true);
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
                        if selected.is_some() {
                            panels::show_preview(&format!("Source · {text}"));
                        } else {
                            panels::show_preview(text);
                        }
                        panels::set_words(text.split_whitespace().count());
                    },
                    |peak| {
                        panels::set_level(peak);
                    },
                    hotkey::notify_session_ended,
                );

                if switching.is_none() { panels::hide_pill(); }
                panels::hide_preview();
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
                    if let Err(error) = config::save(&app.persisted_cfg) {
                        show_alert("Settings not saved", &error, true);
                    }
                }
                match utterance {
                    Ok(u) if u.end == End::Cancelled => {
                        sound::play(Cue::Cancel, app.cfg.sound_cues);
                        publish(
                            &pools,
                            &app,
                            "Ready",
                            "Dictation cancelled",
                            detector.is_some(),
                        );
                    }
                    Ok(utterance) if selected.is_some() => {
                        match translations.start(selected.unwrap(), utterance, target, &app.cfg, &mut app.history, &app.tx, args.dry_run) {
                            Ok(()) => {
                                panels::show_preview("Translating… · Esc to cancel");
                                publish(&pools, &app, "Translating…", "Esc to cancel", detector.is_some());
                            }
                            Err(error) => {
                                sound::play(Cue::Cancel, app.cfg.sound_cues);
                                publish(&pools, &app, "Translation stopped", &error, detector.is_some());
                            }
                        }
                    }
                    Ok(u) => {
                        let lost = u.end == End::DeviceLost;
                        dictations.push(u, target, args.dry_run, &app.cfg);
                        deliver_ready!();
                        if dictations.busy() {
                            let status = if lost { "Microphone disconnected" } else { "Polishing…" };
                            publish(&pools, &app, status, "Esc to cancel", detector.is_some());
                        }
                    }
                    Err(e) => {
                        hotkey::notify_session_ended();
                        sound::play(Cue::Cancel, app.cfg.sound_cues);
                        publish(&pools, &app, "Could not record", &e, detector.is_some());
                    }
                }

                if !translations.busy() && let Some(selection) = selected { selection.session.retire(); }
                queued.extend(deferred);
                if args.once && !translations.busy() && !dictations.busy() {
                    break;
                }
            }
            Event::Progress { file, got, total } => {
                // Only a change of file can affect the other rows and buttons.
                // The detector can start automatically without Cmd::DownloadPack.
                let same_file = app.download_progress.as_ref().is_some_and(|(f, _, _)| f == &file);
                app.download_progress = Some((file.clone(), got, total));
                if same_file {
                    home::pack_progress(file, got, total);
                } else {
                    publish(&pools, &app, "Ready", "Downloading language pack…", detector.is_some());
                }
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
            Event::UpdateChecked(res) => match res {
                Ok(UpdateCheck::UpToDate { current }) => {
                    app.update_status = Some(format!("Up to date (v{current})"));
                    publish(&pools, &app, "Ready", "Walkie is up to date", detector.is_some());
                }
                Ok(UpdateCheck::Available { current, latest, url }) => {
                    app.update_status = Some(format!("Update available: {latest} (current v{current})"));
                    open_browser_url(&url);
                    publish(
                        &pools,
                        &app,
                        "Update available",
                        &format!("Walkie {latest} is available — opened GitHub Releases"),
                        detector.is_some(),
                    );
                }
                Err(e) => {
                    app.update_status = Some(format!("Update check failed: {e}"));
                    publish(&pools, &app, "Ready", "Could not check for updates", detector.is_some());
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
                            "✓ Models are up to date (commit {short_sha}{date})"
                        ));
                        publish(&pools, &app, "Ready", "Speech models are up to date", detector.is_some());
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
                        publish(&pools, &app, "Ready", "Model updates available", detector.is_some());
                    }
                    Err(e) => {
                        app.pending_model_updates.clear();
                        app.model_update_status = Some(format!("✕ Model update check failed: {e}"));
                        publish(&pools, &app, "Ready", "Could not check model updates", detector.is_some());
                    }
                }
            }
            Event::ModelUpdateProgress { index, total, file, got, bytes_total } => {
                if app.model_updating {
                    let pct = home::progress_text(got, bytes_total);
                    let status = format!("Updating {file} ({index}/{total}) · {pct}");
                    if app.model_update_status.as_ref() != Some(&status) {
                        app.model_update_status = Some(status.clone());
                        home::model_progress(status);
                    }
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
                            "✓ Updated {} model(s) ({}) — active now",
                            files.len(),
                            files.join(", ")
                        ));
                        publish(&pools, &app, "Ready", "Speech models updated and reloaded", detector.is_some());
                    }
                    Some(e) => {
                        app.model_update_status = Some(format!("✕ Model update failed: {e}"));
                        publish(&pools, &app, "Ready", "Model update failed", detector.is_some());
                        show_alert("Model update failed", &e, true);
                    }
                }
            }
            Event::AiTested(res) => match res {
                Ok(msg) => {
                    app.ai_test_status = Some(format!("✓ {msg}"));
                    publish(&pools, &app, "Ready", "AI endpoint connected", detector.is_some());
                }
                Err(e) => {
                    app.ai_test_status = Some(format!("✕ {e}"));
                    publish(&pools, &app, "Ready", "AI connection test failed", detector.is_some());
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
                    let status = if hook.is_some() { "Ready" } else { "Permissions needed" };
                    (status, format!("Hold {} and speak", app.chord.describe()))
                };
                publish(&pools, &app, status, &detail, detector.is_some());
            }
            Event::Cmd(cmd) => match cmd {
                Cmd::OpenOffline => offline_work.settings(&app.cfg, &app.tx),
                Cmd::RetryTranslation => {
                    match translations.retry(&app.cfg, &app.tx) {
                        Ok(()) => {
                            panels::show_preview("Translating… · Esc to cancel");
                            publish(&pools, &app, "Translating…", "Esc to cancel", detector.is_some());
                        }
                        Err(error) => publish(&pools, &app, "Could not retry", &error, detector.is_some()),
                    }
                }
                Cmd::SaveTranslations(id, next) => {
                    let result = translation::save(next, &mut app.cfg, &mut app.persisted_cfg);
                    home::profiles_saved(id, result.clone());
                    match result {
                        Ok(()) => {
                            if translations.busy() { panels::hide_preview(); }
                            translations.reset();
                            publish(&pools, &app, "Ready", "Translation profiles saved", detector.is_some());
                        }
                        Err(error) => publish(&pools, &app, "Not saved", &error, detector.is_some()),
                    }
                }
                Cmd::Quit => break,
                Cmd::OpenHome => home::show(app.tx.clone()),
                Cmd::OpenHistory => home::open_tab(app.tx.clone(), home::TAB_HISTORY),
                Cmd::OpenLanguages => home::open_tab(app.tx.clone(), home::TAB_LANGUAGES),
                // Entering the Settings tab already requests a fresh device list.
                Cmd::OpenSettings => home::open_tab(app.tx.clone(), home::TAB_SETTINGS),
                Cmd::OpenAiSettings => home::open_ai_subtab(app.tx.clone(), 0),
                Cmd::OpenTranslations => home::open_ai_subtab(app.tx.clone(), 1),
                Cmd::RecheckPermissions => {
                    if hook.is_none() {
                        hook = try_start_hook(app.chord, app.cfg.hands_free_double_tap, &hook_tx);
                    }
                    home::refresh_permissions();
                    let status = if hook.is_some() { "Ready" } else { "Permissions needed" };
                    let detail = if hook.is_some() {
                        format!("Hold {} and speak", app.chord.describe())
                    } else {
                        String::from("Grant Accessibility in Settings to arm your global shortcut")
                    };
                    publish(&pools, &app, status, &detail, detector.is_some());
                }
                Cmd::CopyText(text) => {
                    let detail = match inject::copy_to_clipboard(&text) {
                        Ok(()) => "Copied dictation to clipboard",
                        Err(_) => "Could not copy to clipboard",
                    };
                    publish(&pools, &app, "Ready", detail, detector.is_some());
                }
                Cmd::CopyLast => {
                    let detail = match app.history.last_text() {
                        Some(last) => match inject::copy_to_clipboard(last) {
                            Ok(()) => "Copied last dictation to clipboard",
                            Err(_) => "Could not copy to clipboard",
                        },
                        None => "No dictation to copy yet",
                    };
                    publish(&pools, &app, "Ready", detail, detector.is_some());
                }
                Cmd::DeleteHistory(id) => {
                    match app.history.delete(id) {
                        Ok(_) => publish(&pools, &app, "Ready", "History entry removed", detector.is_some()),
                        Err(error) => {
                            publish(&pools, &app, "History storage error", &error, detector.is_some());
                            show_alert("Could not remove history entry", &error, true);
                        }
                    }
                }
                Cmd::ClearHistory => {
                    match app.history.clear() {
                        Ok(()) => publish(&pools, &app, "Ready", "History cleared", detector.is_some()),
                        Err(error) => {
                            publish(&pools, &app, "History storage error", &error, detector.is_some());
                            show_alert("Could not clear history", &error, true);
                        }
                    }
                }
                Cmd::SetHistoryPolicy { enabled, store_raw, retention_days } => {
                    if let Err(error) = app.history.save_policy(
                        &mut app.cfg, &mut app.persisted_cfg, enabled, store_raw, retention_days, config::save,
                    ) {
                        publish(&pools, &app, "History storage error", &error, detector.is_some());
                        show_alert("History storage error", &error, true);
                        continue;
                    }
                    publish(
                        &pools,
                        &app,
                        "Ready",
                        if enabled {
                            "Local disk history enabled"
                        } else {
                            "Local disk history paused (session-only)"
                        },
                        detector.is_some(),
                    );
                }
                Cmd::SetLatinize(on) => {
                    app.cfg.latinize_english_terms = on;
                    app.persisted_cfg.latinize_english_terms = on;
                    persist_settings!();
                    publish(&pools, &app, "Ready", "English Latinization updated", detector.is_some());
                }
                Cmd::ToggleVocabPack(id) => {
                    if let Some(pos) = app.cfg.enabled_vocab_packs.iter().position(|x| x == &id) {
                        app.cfg.enabled_vocab_packs.remove(pos);
                    } else {
                        app.cfg.enabled_vocab_packs.push(id);
                    }
                    app.persisted_cfg.enabled_vocab_packs = app.cfg.enabled_vocab_packs.clone();
                    persist_settings!();
                    publish(&pools, &app, "Ready", "Vocabulary packs updated", detector.is_some());
                }
                Cmd::AddVocab { from, to } => {
                    let f = from.trim().to_owned();
                    let t = to.trim().to_owned();
                    if !f.is_empty() && !t.is_empty() {
                        app.cfg.custom_vocab.push(VocabRule { from: f, to: t, enabled: true });
                        app.persisted_cfg.custom_vocab = app.cfg.custom_vocab.clone();
                        persist_settings!();
                        publish(&pools, &app, "Ready", "Vocabulary rule added", detector.is_some());
                    }
                }
                Cmd::RemoveVocab(idx) => {
                    if idx < app.cfg.custom_vocab.len() {
                        app.cfg.custom_vocab.remove(idx);
                        app.persisted_cfg.custom_vocab = app.cfg.custom_vocab.clone();
                        persist_settings!();
                        publish(&pools, &app, "Ready", "Vocabulary rule removed", detector.is_some());
                    }
                }
                Cmd::AddSnippet { trigger, expansion } => {
                    let tr = trigger.trim().to_owned();
                    let ex = expansion.trim().to_owned();
                    if !tr.is_empty() && !ex.is_empty() {
                        app.cfg.snippets.push(SnippetRule { trigger: tr, expansion: ex, enabled: true });
                        app.persisted_cfg.snippets = app.cfg.snippets.clone();
                        persist_settings!();
                        publish(&pools, &app, "Ready", "Snippet added", detector.is_some());
                    }
                }
                Cmd::RemoveSnippet(idx) => {
                    if idx < app.cfg.snippets.len() {
                        app.cfg.snippets.remove(idx);
                        app.persisted_cfg.snippets = app.cfg.snippets.clone();
                        persist_settings!();
                        publish(&pools, &app, "Ready", "Snippet removed", detector.is_some());
                    }
                }
                Cmd::SetAppStyle { category, style } => {
                    app.cfg.styles.set(category, style);
                    app.persisted_cfg.styles.set(category, style);
                    persist_settings!();
                    publish(
                        &pools,
                        &app,
                        "Ready",
                        &format!("{} style set to {}", category.short_label(), style.label()),
                        detector.is_some(),
                    );
                }
                Cmd::SetLangMode(mode) => {
                    app.cfg.lang_mode = mode.clone();
                    app.persisted_cfg.lang_mode = mode.clone();
                    app.ptt_cfg.lang_lock = lang_lock_from_mode(&mode);
                    persist_settings!();
                    publish(&pools, &app, "Ready", &format!("Language mode: {mode}"), detector.is_some());
                }
                Cmd::SetTheme(theme) => {
                    app.cfg.theme = theme;
                    app.persisted_cfg.theme = theme;
                    persist_settings!();
                    publish(&pools, &app, "Ready", &format!("Theme: {}", theme.label()), detector.is_some());
                }
                Cmd::SetActiveIconColor(color) => {
                    let norm = config::normalize_active_icon_color(&color);
                    app.cfg.active_icon_color = norm.clone();
                    app.persisted_cfg.active_icon_color = norm.clone();
                    tray::set_active_color(&norm);
                    persist_settings!();
                    let label = config::ACTIVE_ICON_PRESETS
                        .iter()
                        .find(|(_, v, _)| v.eq_ignore_ascii_case(&norm))
                        .map(|(l, _, _)| *l)
                        .unwrap_or(&norm);
                    publish(
                        &pools,
                        &app,
                        "Ready",
                        &format!("Active icon color: {label}"),
                        detector.is_some(),
                    );
                }
                Cmd::RefreshDevices => spawn_device_refresh(&app.tx),
                Cmd::SetMicrophone(device) => {
                    let candidate = Config { device: device.clone(), ..app.persisted_cfg.clone() };
                    if let Err(error) = config::save(&candidate) {
                        show_alert("Microphone not saved", &error, true);
                        publish(&pools, &app, "Not saved", &error, detector.is_some());
                        continue;
                    }
                    app.persisted_cfg = candidate;
                    app.cfg.device = device.clone();
                    app.ptt_cfg.device = device;
                    publish(&pools, &app, "Ready", "Microphone saved", detector.is_some());
                }
                Cmd::SetShortcutAndDevice { chord: next_chord, device: next_device } => {
                    match Chord::parse(&next_chord).and_then(|parsed| {
                        if parsed != app.chord {
                            app.cfg.translation.bindings(&next_chord)?;
                            offline::check_primary(&app.cfg, &next_chord)?;
                        }
                        Ok(parsed)
                    }) {
                        Ok(parsed) => {
                            let changed = parsed != app.chord;
                            let saved = parsed.config_string();
                            let candidate = app.persisted_cfg.with_shortcut(saved.clone(), next_device.clone());
                            if let Err(error) = config::save(&candidate) {
                                show_alert("Shortcut not saved", &error, true);
                                continue;
                            }
                            app.persisted_cfg = candidate;
                            hotkey::set_chord(parsed);
                            app.chord = parsed;
                            app.cfg.chord = saved;
                            app.cfg.onboarding_done = app.persisted_cfg.onboarding_done;
                            if changed && let Err(error) = translation::configure(&mut app.cfg) {
                                show_alert("Translation profiles", &error, true);
                            }
                            app.cfg.device = next_device.clone();
                            app.ptt_cfg.device = next_device;
                            tray::set_tooltip(format!("Walkie — hold {}", parsed.describe()));
                            let detail = if hook.is_some() {
                                format!("Hold {} and speak", app.chord.describe())
                            } else {
                                String::from("Grant Accessibility in Settings to arm your global shortcut")
                            };
                            publish(&pools, &app, if hook.is_some() { "Ready" } else { "Permissions needed" }, &detail, detector.is_some());
                        }
                        Err(e) => {
                            show_alert("Shortcut not saved", &e, true);
                        }
                    }
                }
                Cmd::SetDeliveryMode(mode) => {
                    app.cfg.delivery_mode = mode;
                    app.persisted_cfg.delivery_mode = mode;
                    persist_settings!();
                    publish(&pools, &app, "Ready", mode.label(), detector.is_some());
                }
                Cmd::SetHandsFree(on) => {
                    app.cfg.hands_free_double_tap = on;
                    app.persisted_cfg.hands_free_double_tap = on;
                    hotkey::set_hands_free(on);
                    persist_settings!();
                    publish(&pools, &app, "Ready", "Hands-Free double-tap updated", detector.is_some());
                }
                Cmd::SetSoundCues(on) => {
                    app.cfg.sound_cues = on;
                    app.persisted_cfg.sound_cues = on;
                    persist_settings!();
                    publish(&pools, &app, "Ready", "Sound cues updated", detector.is_some());
                }
                Cmd::SaveAiPolish { config: ai, api_key_update, clear_api_key } => {
                    if let Err(error) = config::save_ai(
                        &mut app.persisted_cfg, *ai, api_key_update.as_deref(), clear_api_key,
                    ) {
                        app.ai_test_status = Some(format!("Error: {error}"));
                        publish(&pools, &app, "Not saved", &error, detector.is_some());
                        show_alert("AI settings not saved", &error, true);
                        continue;
                    }
                    app.cfg.ai_polish = app.persisted_cfg.ai_polish.clone();
                    if translations.invalidated_by_ai_save(
                        &app.cfg.ai_polish,
                        api_key_update.as_deref(),
                        clear_api_key,
                    ) {
                        if translations.busy() { panels::hide_preview(); }
                        translations.reset();
                    }
                    app.ai_test_status = Some(if clear_api_key {
                        String::from("✓ Saved (API key cleared)")
                    } else if api_key_update.as_deref().is_some_and(|k| !k.trim().is_empty()) {
                        String::from("✓ Saved with API key stored securely")
                    } else {
                        String::from("✓ AI Polish settings saved")
                    });
                    publish(&pools, &app, "Ready", "AI Polish settings saved", detector.is_some());
                }
                Cmd::TestAiPolish { config: ai, draft_api_key } => {
                    app.ai_test_status = Some(String::from("Testing connection…"));
                    publish(&pools, &app, "Ready", "Testing AI endpoint…", detector.is_some());
                    let worker = app.tx.clone();
                    let _ = thread::Builder::new().name(String::from("walkie-ai-test")).spawn(move || {
                        let res = ai_polish::test_connection(&ai, draft_api_key.as_deref());
                        let _ = worker.send(Event::AiTested(res));
                    });
                }
                Cmd::ClearAiActivity => {
                    ai_polish::clear_activity();
                    publish(&pools, &app, "Ready", "AI request activity cleared", detector.is_some());
                }
                Cmd::CheckUpdates => {
                    app.update_status = Some(String::from("Checking GitHub Releases…"));
                    publish(&pools, &app, "Ready", "Checking for updates…", detector.is_some());
                    let worker = app.tx.clone();
                    let _ = thread::Builder::new().name(String::from("walkie-update")).spawn(move || {
                        let res = update::check_latest();
                        let _ = worker.send(Event::UpdateChecked(res));
                    });
                }
                Cmd::CheckModelUpdates => {
                    if app.downloading.is_some() || app.model_checking || app.model_updating {
                        continue;
                    }
                    app.model_checking = true;
                    app.pending_model_updates.clear();
                    app.model_update_status = Some(String::from("Checking tinyasr on GitHub…"));
                    publish(&pools, &app, "Ready", "Checking model updates…", detector.is_some());
                    let installed = pools.installed_model_files();
                    let worker = app.tx.clone();
                    if let Err(e) = thread::Builder::new().name(String::from("walkie-model-check")).spawn(move || {
                        let res = langs::check_model_updates(&installed);
                        let _ = worker.send(Event::ModelUpdatesChecked(res));
                    }) {
                        app.model_checking = false;
                        app.model_update_status = Some(format!("✕ Could not check model updates: {e}"));
                        publish(&pools, &app, "Ready", "Could not check model updates", detector.is_some());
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
                    publish(&pools, &app, "Ready", "Updating speech models…", detector.is_some());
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
                        app.model_update_status = Some(format!("✕ Could not start model update: {e}"));
                        publish(&pools, &app, "Ready", "Could not start model update", detector.is_some());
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
                        Err(e) => {
                            publish(&pools, &app, "Not saved", &e, detector.is_some());
                            show_alert("Could not change login item", &e, true);
                            continue;
                        }
                    }
                    persist_settings!();
                    publish(&pools, &app, "Ready", "Login setting updated", detector.is_some());
                }
                Cmd::ApplySettings(next) => {
                    match Chord::parse(&next.chord).and_then(|parsed| {
                        if parsed != app.chord { app.cfg.translation.bindings(&next.chord)?; offline::check_primary(&app.cfg, &next.chord)?; }
                        Ok(parsed)
                    }) {
                        Ok(parsed) => {
                            let changed = parsed != app.chord;
                            hotkey::set_chord(parsed);
                            app.chord = parsed;
                            let saved = parsed.config_string();
                            app.cfg.chord = saved.clone();
                            app.persisted_cfg.chord = saved;
                            if changed && let Err(error) = translation::configure(&mut app.cfg) {
                                show_alert("Translation profiles", &error, true);
                            }
                            app.persisted_cfg.onboarding_done = true;
                            app.cfg.onboarding_done = true;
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
                                tray::set_autostart(now);
                            }
                            Err(e) => {
                                publish(&pools, &app, "Not saved", &e, detector.is_some());
                                show_alert("Could not change login item", &e, true);
                                continue;
                            }
                        }
                    } else {
                        app.cfg.autostart = next.autostart;
                        app.persisted_cfg.autostart = next.autostart;
                    }
                    persist_settings!();
                    if hook.is_none() {
                        hook = try_start_hook(app.chord, app.cfg.hands_free_double_tap, &hook_tx);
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
                    if pools.installed(&file) || app.downloading.is_some() || app.model_checking || app.model_updating {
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
                    if let Err(e) = pools.remove_pack(&file) {
                        publish(&pools, &app, "Ready", "Could not remove language", detector.is_some());
                        show_alert(&format!("Could not remove {file}"), &e, true);
                        continue;
                    }
                    app.pending_model_updates.retain(|u| u.file != file);
                    // If locked language's pack was removed, gracefully fall back to auto.
                    if let Some(ref locked) = app.ptt_cfg.lang_lock
                        && pools.pack_for_installed(locked, "").is_none()
                    {
                        app.cfg.lang_mode = String::from("auto");
                        app.persisted_cfg.lang_mode = String::from("auto");
                        app.ptt_cfg.lang_lock = None;
                        persist_settings!();
                    }
                    publish(&pools, &app, "Ready", "Language removed", detector.is_some());
                }
            },
        }
    }

    for done in dictations.abandon() {
        finish_dictation(&mut app, &pools, detector.is_some(), args.dry_run, done);
    }
    drop(hook);
}

fn try_start_hook(chord: Chord, hands_free: bool, tx: &Sender<Ptt>) -> Option<Hook> {
    if !permissions::accessibility_trusted(false) {
        return None;
    }
    hotkey::spawn(chord, hands_free, tx.clone()).ok()
}

fn spawn_device_refresh(tx: &Sender<Event>) {
    let worker = tx.clone();
    let _ = thread::Builder::new().name(String::from("walkie-devices")).spawn(move || {
        if let Ok(list) = capture::devices() {
            let _ = worker.send(Event::DevicesLoaded(list));
        }
    });
}

fn publish(pools: &Pools, app: &CoreApp, status: &str, detail: &str, detecting: bool) {
    let packs = pools.pack_inventory();
    let (ai_activity, ai_activity_stats) = ai_polish::activity_snapshot();
    let view = View {
        status: status.to_owned(),
        detail: detail.to_owned(),
        chord: app.chord.describe(),
        live: app.live,
        autostart: autostart::is_enabled(),
        detecting,
        installed: packs.installed,
        removable: packs.removable,
        download: app.download_progress.clone(),
        permission_note: permissions::missing_summary(),
        history: app.history.snapshot(),
        weekly: app.history.weekly_stats(),
        history_enabled: app.cfg.history_enabled,
        store_raw_text: app.cfg.store_raw_text,
        retention_days: app.cfg.history_retention_days,
        latinize_english_terms: app.cfg.latinize_english_terms,
        enabled_vocab_packs: app.cfg.enabled_vocab_packs.clone(),
        custom_vocab: app.cfg.custom_vocab.clone(),
        snippets: app.cfg.snippets.clone(),
        styles: app.cfg.styles.clone(),
        translation: app.cfg.translation.clone(),
        translation_enabled: app.cfg.translation.enabled,
        voice_outputs: translation::output_rows(&app.cfg),
        onboarding_done: app.persisted_cfg.onboarding_done,
        ai_polish: app.cfg.ai_polish.clone(),
        ai_has_saved_key: crate::secret::has_ai_api_key(&app.cfg.ai_polish),
        ai_test_status: app.ai_test_status.clone(),
        ai_activity,
        ai_activity_stats,
        lang_mode: app.cfg.lang_mode.clone(),
        theme: app.cfg.theme,
        active_icon_color: app.cfg.active_icon_color.clone(),
        delivery_mode: app.cfg.delivery_mode,
        hands_free_double_tap: app.cfg.hands_free_double_tap,
        sound_cues: app.cfg.sound_cues,
        update_status: app.update_status.clone(),
        updated_builtins: packs.updated_builtins,
        model_update_status: app.model_update_status.clone(),
        model_updates_ready: app.pending_model_updates.len(),
        model_updating: app.model_checking || app.model_updating,
        device: app.cfg.device.clone(),
        devices: app.devices.clone(),
    };
    home::refresh(view);
}

/// Say what became of a dictation, and keep it in History.
fn finish_dictation(app: &mut CoreApp, pools: &Pools, detecting: bool, dry_run: bool, done: dictation::Outcome) {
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
            show_alert("History storage error", &error, true);
        }
    }
    let status = if u.end == End::DeviceLost { "Microphone disconnected" } else { "Ready" };
    publish(pools, app, status, &done.detail, detecting);
}
