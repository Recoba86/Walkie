// SPDX-License-Identifier: GPL-3.0-or-later
//
// Native macOS Settings & First-Run Shortcut Onboarding window.
//
// On first interactive launch (`!onboarding_done`), opens in onboarding mode so
// the user can confirm the default `Ctrl+Opt+D` shortcut, pick a preset, or
// record their own custom shortcut — plus grant Microphone and Accessibility
// permissions right from the same screen.

use std::cell::{Cell, RefCell};
use std::sync::mpsc::Sender;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSBackingStoreType, NSBezelStyle, NSButton, NSButtonType, NSColor, NSControlStateValueOff,
    NSControlStateValueOn, NSFont, NSPopUpButton, NSTextField, NSView, NSWindow, NSWindowDelegate,
    NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

use crate::app::{Cmd, Event, Settings};
use crate::platform::macos::hotkey::{self, CaptureOutcome, Chord};
use crate::platform::macos::permissions::{self, MicStatus};

const WIN_W: f64 = 520.0;
const WIN_H: f64 = 520.0;

const PRESETS: &[(&str, &str)] = &[
    ("Ctrl + Opt + D (Default)", "ctrl+opt+d"),
    ("Right Option (single key)", "rightopt"),
    ("Right Command (single key)", "rightcmd"),
    ("Ctrl + Shift + Space", "ctrl+shift+space"),
    ("Mouse 4 (Side Back)", "mouse4"),
    ("Mouse 5 (Side Forward)", "mouse5"),
];

struct SettingsTargetIvars {
    tx: Sender<Event>,
    devices: RefCell<Vec<String>>,
    recording: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SettingsTargetIvars]
    struct SettingsTarget;

    unsafe impl NSObjectProtocol for SettingsTarget {}

    unsafe impl NSWindowDelegate for SettingsTarget {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &objc2_foundation::NSNotification) {
            if self.ivars().recording.replace(false) {
                hotkey::cancel_capture();
            }
        }
    }

    impl SettingsTarget {
        #[unsafe(method(onRecordShortcut:))]
        fn on_record_shortcut(&self, _sender: Option<&AnyObject>) {
            if self.ivars().recording.get() {
                self.ivars().recording.set(false);
                hotkey::cancel_capture();
                update_record_ui(false, None);
                return;
            }
            if !hotkey::is_tap_healthy() {
                update_record_ui(
                    false,
                    Some("Grant Accessibility below first to record live keys, or pick a preset / type a shortcut."),
                );
                return;
            }
            self.ivars().recording.set(true);
            update_record_ui(true, Some("Press your shortcut now (or Esc to cancel)…"));
            let started = hotkey::begin_capture(|outcome| {
                DispatchQueue::main().exec_async(move || {
                    SETTINGS_WIN.with(|cell| {
                        let guard = cell.borrow();
                        let Some(state) = guard.as_ref() else { return };
                        state.target.ivars().recording.set(false);
                        match outcome {
                            CaptureOutcome::Chord(chord) => {
                                state
                                    .chord_field
                                    .setStringValue(&NSString::from_str(&chord.describe()));
                                state.chord_hint.setStringValue(&NSString::from_str(&format!(
                                    "Captured: {}",
                                    chord.describe()
                                )));
                            }
                            CaptureOutcome::Cancelled => {
                                state
                                    .chord_hint
                                    .setStringValue(&NSString::from_str("Recording cancelled."));
                            }
                            CaptureOutcome::NeedsModifier => {
                                state.chord_hint.setStringValue(&NSString::from_str(
                                    "Needs a modifier (e.g. Ctrl+Opt+D), RightOpt/RightCmd, or Mouse3–5.",
                                ));
                            }
                        }
                        state
                            .record_btn
                            .setTitle(&NSString::from_str("Record Shortcut…"));
                    });
                });
            });
            if !started {
                self.ivars().recording.set(false);
                update_record_ui(
                    false,
                    Some("Grant Accessibility below first to record live keys, or pick a preset / type a shortcut."),
                );
            }
        }

        #[unsafe(method(onPresetChanged:))]
        fn on_preset_changed(&self, sender: Option<&NSPopUpButton>) {
            let Some(pop) = sender else { return };
            let idx = pop.indexOfSelectedItem();
            if idx <= 0 {
                return;
            }
            let p_idx = (idx - 1) as usize;
            if let Some((_, cfg_str)) = PRESETS.get(p_idx)
                && let Ok(chord) = Chord::parse(cfg_str)
            {
                SETTINGS_WIN.with(|cell| {
                    if let Some(state) = cell.borrow().as_ref() {
                        state
                            .chord_field
                            .setStringValue(&NSString::from_str(&chord.describe()));
                        state.chord_hint.setStringValue(&NSString::from_str(&format!(
                            "Selected preset: {}",
                            chord.describe()
                        )));
                    }
                });
            }
        }

        #[unsafe(method(onGrantMic:))]
        fn on_grant_mic(&self, _sender: Option<&AnyObject>) {
            let tx = self.ivars().tx.clone();
            match permissions::microphone_status() {
                MicStatus::NotDetermined => {
                    permissions::request_microphone(move |_| {
                        let _ = tx.send(Event::Cmd(Cmd::RecheckPermissions));
                    });
                }
                MicStatus::Authorized => {
                    let _ = tx.send(Event::Cmd(Cmd::RecheckPermissions));
                }
                MicStatus::Denied | MicStatus::Restricted => {
                    permissions::open_microphone_settings();
                }
            }
        }

        #[unsafe(method(onGrantAx:))]
        fn on_grant_ax(&self, _sender: Option<&AnyObject>) {
            if !permissions::accessibility_trusted(true) {
                permissions::open_accessibility_settings();
            }
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::RecheckPermissions));
        }

        #[unsafe(method(onRecheck:))]
        fn on_recheck(&self, _sender: Option<&AnyObject>) {
            refresh_permissions();
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::RecheckPermissions));
        }

        #[unsafe(method(onCancel:))]
        fn on_cancel(&self, _sender: Option<&AnyObject>) {
            if self.ivars().recording.replace(false) {
                hotkey::cancel_capture();
            }
            SETTINGS_WIN.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    state.window.orderOut(None);
                }
            });
        }

        #[unsafe(method(onSave:))]
        fn on_save(&self, _sender: Option<&AnyObject>) {
            if self.ivars().recording.replace(false) {
                hotkey::cancel_capture();
            }
            SETTINGS_WIN.with(|cell| {
                let guard = cell.borrow();
                let Some(state) = guard.as_ref() else { return };

                let raw = state.chord_field.stringValue().to_string();
                let parsed = match Chord::parse(raw.trim()) {
                    Ok(c) => c,
                    Err(e) => {
                        state.chord_hint.setStringValue(&NSString::from_str(&e));
                        return;
                    }
                };
                let dev_idx = state.mic_popup.indexOfSelectedItem();
                let device = if dev_idx <= 0 {
                    None
                } else {
                    self.ivars().devices.borrow().get((dev_idx - 1) as usize).cloned()
                };
                let live = state.live_check.state() == NSControlStateValueOn;
                let autostart = state.autostart_check.state() == NSControlStateValueOn;

                let _ = self.ivars().tx.send(Event::Cmd(Cmd::ApplySettings(Box::new(Settings {
                    device,
                    chord: parsed.config_string(),
                    live,
                    autostart,
                }))));
                state.window.orderOut(None);
            });
        }
    }
);

impl SettingsTarget {
    fn new(mtm: MainThreadMarker, tx: Sender<Event>, devices: Vec<String>) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SettingsTargetIvars {
            tx,
            devices: RefCell::new(devices),
            recording: Cell::new(false),
        });
        unsafe { msg_send![super(this), init] }
    }
}

struct SettingsState {
    window: Retained<NSWindow>,
    target: Retained<SettingsTarget>,
    header_title: Retained<NSTextField>,
    header_sub: Retained<NSTextField>,
    chord_field: Retained<NSTextField>,
    record_btn: Retained<NSButton>,
    preset_popup: Retained<NSPopUpButton>,
    chord_hint: Retained<NSTextField>,
    mic_popup: Retained<NSPopUpButton>,
    live_check: Retained<NSButton>,
    autostart_check: Retained<NSButton>,
    mic_perm_lbl: Retained<NSTextField>,
    ax_perm_lbl: Retained<NSTextField>,
    save_btn: Retained<NSButton>,
}

thread_local! {
    static SETTINGS_WIN: RefCell<Option<SettingsState>> = const { RefCell::new(None) };
}

fn update_record_ui(recording: bool, hint: Option<&str>) {
    SETTINGS_WIN.with(|cell| {
        if let Some(state) = cell.borrow().as_ref() {
            let label = if recording { "Listening… (Esc cancels)" } else { "Record Shortcut…" };
            state.record_btn.setTitle(&NSString::from_str(label));
            if let Some(h) = hint {
                state.chord_hint.setStringValue(&NSString::from_str(h));
            }
        }
    });
}

fn make_label(
    mtm: MainThreadMarker,
    frame: NSRect,
    text: &str,
    size: f64,
    bold: bool,
    color: &NSColor,
) -> Retained<NSTextField> {
    let f = NSTextField::initWithFrame(mtm.alloc(), frame);
    f.setStringValue(&NSString::from_str(text));
    f.setEditable(false);
    f.setSelectable(false);
    f.setBezeled(false);
    f.setDrawsBackground(false);
    let font = if bold { NSFont::boldSystemFontOfSize(size) } else { NSFont::systemFontOfSize(size) };
    f.setFont(Some(&font));
    f.setTextColor(Some(color));
    f
}

fn make_btn(
    mtm: MainThreadMarker,
    frame: NSRect,
    title: &str,
    target: &SettingsTarget,
    action: objc2::runtime::Sel,
) -> Retained<NSButton> {
    let b = NSButton::initWithFrame(mtm.alloc(), frame);
    b.setTitle(&NSString::from_str(title));
    b.setBezelStyle(NSBezelStyle::Push);
    unsafe {
        b.setTarget(Some(target));
        b.setAction(Some(action));
    }
    b
}

/// Open the Settings / First-Run Onboarding window on the main thread.
pub fn open(tx: Sender<Event>, values: Settings, devices: Vec<String>, onboarding: bool) {
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        SETTINGS_WIN.with(|cell| {
            if cell.borrow().is_none() {
                let state = build_window(mtm, tx.clone(), devices.clone());
                *cell.borrow_mut() = Some(state);
            }
            let guard = cell.borrow();
            let Some(state) = guard.as_ref() else { return };

            // Populate values
            if onboarding {
                state.window.setTitle(&NSString::from_str("Welcome to Walkie"));
                state
                    .header_title
                    .setStringValue(&NSString::from_str("Choose Your Hold-to-Talk Shortcut"));
                state.header_sub.setStringValue(&NSString::from_str(
                    "Hold your shortcut in any app to speak, then release to type. You can change it anytime in Settings.",
                ));
                state.save_btn.setTitle(&NSString::from_str("Save & Start Walkie"));
            } else {
                state.window.setTitle(&NSString::from_str("Walkie Settings"));
                state.header_title.setStringValue(&NSString::from_str("Walkie Settings"));
                state.header_sub.setStringValue(&NSString::from_str(
                    "Configure your shortcut, microphone, behavior, and macOS permissions.",
                ));
                state.save_btn.setTitle(&NSString::from_str("Save"));
            }

            let shown_chord = Chord::parse(&values.chord)
                .map(|c| c.describe())
                .unwrap_or_else(|_| values.chord.clone());
            state.chord_field.setStringValue(&NSString::from_str(&shown_chord));
            state.chord_hint.setStringValue(&NSString::from_str(
                "Click Record Shortcut, choose a preset, or type a chord (e.g. Ctrl+Opt+D, RightOpt, Mouse4).",
            ));
            state.preset_popup.selectItemAtIndex(0);

            *state.target.ivars().devices.borrow_mut() = devices.clone();
            state.mic_popup.removeAllItems();
            state
                .mic_popup
                .addItemWithTitle(&NSString::from_str("System Default"));
            let mut selected_idx = 0isize;
            for (i, d) in devices.iter().enumerate() {
                state.mic_popup.addItemWithTitle(&NSString::from_str(d));
                if values.device.as_deref().is_some_and(|want| d.contains(want) || want == d) {
                    selected_idx = (i + 1) as isize;
                }
            }
            state.mic_popup.selectItemAtIndex(selected_idx);

            state.live_check.setState(if values.live {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            state.autostart_check.setState(if values.autostart {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });

            update_perm_labels(state);

            let app = NSApplication::sharedApplication(mtm);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
            state.window.makeKeyAndOrderFront(None);
        });
    });
}

fn update_perm_labels(state: &SettingsState) {
    let mic = permissions::microphone_status();
    state
        .mic_perm_lbl
        .setStringValue(&NSString::from_str(&format!("Microphone: {}", mic.label())));
    let ax = permissions::accessibility_trusted(false);
    let ax_text = if ax {
        "Accessibility: Granted"
    } else {
        "Accessibility: Required for global shortcut & typing"
    };
    state.ax_perm_lbl.setStringValue(&NSString::from_str(ax_text));
}

pub fn refresh_permissions() {
    DispatchQueue::main().exec_async(|| {
        SETTINGS_WIN.with(|cell| {
            if let Some(state) = cell.borrow().as_ref() {
                update_perm_labels(state);
            }
        });
    });
}

fn build_window(mtm: MainThreadMarker, tx: Sender<Event>, devices: Vec<String>) -> SettingsState {
    let target = SettingsTarget::new(mtm, tx, devices);
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIN_W, WIN_H));
    let mask = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable;
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            rect,
            mask,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*target)));
    if let Some(dark) = unsafe { NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua) } {
        window.setAppearance(Some(&dark));
    }
    window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(
        0.09, 0.09, 0.115, 1.0,
    )));
    window.center();

    let root = NSView::initWithFrame(mtm.alloc(), rect);
    let white = NSColor::colorWithSRGBRed_green_blue_alpha(0.95, 0.96, 0.98, 1.0);
    let muted = NSColor::colorWithSRGBRed_green_blue_alpha(0.66, 0.68, 0.74, 1.0);
    let accent = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.48, 0.18, 1.0);

    // Header
    let header_title = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 48.0), NSSize::new(WIN_W - 48.0, 24.0)),
        "Walkie Settings",
        17.0,
        true,
        &white,
    );
    let header_sub = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 86.0), NSSize::new(WIN_W - 48.0, 34.0)),
        "",
        12.0,
        false,
        &muted,
    );
    header_sub.setMaximumNumberOfLines(2);
    root.addSubview(&header_title);
    root.addSubview(&header_sub);

    // Section 1: Shortcut
    let s1 = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 120.0), NSSize::new(240.0, 20.0)),
        "Hold-to-Talk Shortcut",
        13.0,
        true,
        &accent,
    );
    root.addSubview(&s1);

    let chord_field = NSTextField::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(24.0, WIN_H - 154.0), NSSize::new(220.0, 26.0)),
    );
    chord_field.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
    root.addSubview(&chord_field);

    let record_btn = make_btn(
        mtm,
        NSRect::new(NSPoint::new(254.0, WIN_H - 156.0), NSSize::new(242.0, 30.0)),
        "Record Shortcut…",
        &target,
        sel!(onRecordShortcut:),
    );
    root.addSubview(&record_btn);

    let preset_lbl = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 190.0), NSSize::new(110.0, 20.0)),
        "Quick preset:",
        12.0,
        false,
        &muted,
    );
    root.addSubview(&preset_lbl);

    let preset_popup = NSPopUpButton::initWithFrame_pullsDown(
        mtm.alloc(),
        NSRect::new(NSPoint::new(124.0, WIN_H - 194.0), NSSize::new(372.0, 26.0)),
        false,
    );
    preset_popup.addItemWithTitle(&NSString::from_str("Choose a preset shortcut…"));
    for (title, _) in PRESETS {
        preset_popup.addItemWithTitle(&NSString::from_str(title));
    }
    unsafe {
        preset_popup.setTarget(Some(&target));
        preset_popup.setAction(Some(sel!(onPresetChanged:)));
    }
    root.addSubview(&preset_popup);

    let chord_hint = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 234.0), NSSize::new(WIN_W - 48.0, 34.0)),
        "",
        11.5,
        false,
        &muted,
    );
    chord_hint.setMaximumNumberOfLines(2);
    root.addSubview(&chord_hint);

    // Section 2: Microphone & Behavior
    let s2 = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 266.0), NSSize::new(240.0, 20.0)),
        "Microphone & Behavior",
        13.0,
        true,
        &accent,
    );
    root.addSubview(&s2);

    let mic_lbl = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 296.0), NSSize::new(90.0, 20.0)),
        "Microphone:",
        12.5,
        false,
        &white,
    );
    root.addSubview(&mic_lbl);

    let mic_popup = NSPopUpButton::initWithFrame_pullsDown(
        mtm.alloc(),
        NSRect::new(NSPoint::new(124.0, WIN_H - 300.0), NSSize::new(372.0, 26.0)),
        false,
    );
    root.addSubview(&mic_popup);

    let live_check = NSButton::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(24.0, WIN_H - 334.0), NSSize::new(360.0, 22.0)),
    );
    live_check.setButtonType(NSButtonType::Switch);
    live_check.setTitle(&NSString::from_str("Show live preview while speaking"));
    root.addSubview(&live_check);

    let autostart_check = NSButton::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(24.0, WIN_H - 362.0), NSSize::new(360.0, 22.0)),
    );
    autostart_check.setButtonType(NSButtonType::Switch);
    autostart_check.setTitle(&NSString::from_str("Start Walkie at login"));
    root.addSubview(&autostart_check);

    // Section 3: macOS Permissions
    let s3 = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 398.0), NSSize::new(260.0, 20.0)),
        "macOS Permissions",
        13.0,
        true,
        &accent,
    );
    root.addSubview(&s3);

    let mic_perm_lbl = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 426.0), NSSize::new(320.0, 20.0)),
        "Microphone: checking…",
        12.0,
        false,
        &white,
    );
    root.addSubview(&mic_perm_lbl);
    let mic_btn = make_btn(
        mtm,
        NSRect::new(NSPoint::new(352.0, WIN_H - 430.0), NSSize::new(144.0, 26.0)),
        "Grant / Settings",
        &target,
        sel!(onGrantMic:),
    );
    root.addSubview(&mic_btn);

    let ax_perm_lbl = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 458.0), NSSize::new(320.0, 20.0)),
        "Accessibility: checking…",
        12.0,
        false,
        &white,
    );
    root.addSubview(&ax_perm_lbl);
    let ax_btn = make_btn(
        mtm,
        NSRect::new(NSPoint::new(352.0, WIN_H - 462.0), NSSize::new(144.0, 26.0)),
        "Grant / Settings",
        &target,
        sel!(onGrantAx:),
    );
    root.addSubview(&ax_btn);

    // Footer buttons
    let recheck_btn = make_btn(
        mtm,
        NSRect::new(NSPoint::new(24.0, 18.0), NSSize::new(142.0, 30.0)),
        "Recheck Permissions",
        &target,
        sel!(onRecheck:),
    );
    root.addSubview(&recheck_btn);

    let cancel_btn = make_btn(
        mtm,
        NSRect::new(NSPoint::new(258.0, 18.0), NSSize::new(84.0, 30.0)),
        "Cancel",
        &target,
        sel!(onCancel:),
    );
    root.addSubview(&cancel_btn);

    let save_btn = make_btn(
        mtm,
        NSRect::new(NSPoint::new(348.0, 18.0), NSSize::new(148.0, 30.0)),
        "Save",
        &target,
        sel!(onSave:),
    );
    save_btn.setKeyEquivalent(&NSString::from_str("\r"));
    root.addSubview(&save_btn);

    window.setContentView(Some(&root));

    SettingsState {
        window,
        target,
        header_title,
        header_sub,
        chord_field,
        record_btn,
        preset_popup,
        chord_hint,
        mic_popup,
        live_check,
        autostart_check,
        mic_perm_lbl,
        ax_perm_lbl,
        save_btn,
    }
}

pub fn teardown() {
    DispatchQueue::main().exec_async(|| {
        SETTINGS_WIN.with(|cell| {
            if let Some(state) = cell.borrow_mut().take() {
                if state.target.ivars().recording.replace(false) {
                    hotkey::cancel_capture();
                }
                state.window.orderOut(None);
            }
        });
    });
}
