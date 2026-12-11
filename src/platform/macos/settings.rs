// SPDX-License-Identifier: GPL-3.0-or-later
//
// Native macOS Settings & First-Run Shortcut Onboarding window.
//
// Supports `Fn` (Globe), `RightOpt`, `RightCmd`, chords, and Mouse3–5, plus
// Double-Tap Hands-Free, Delivery mode, Sound cues, English Latinization,
// Microphone picker, and live Microphone / Accessibility permissions.

use std::cell::{Cell, RefCell};
use std::sync::mpsc::Sender;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSBezelStyle, NSButton, NSButtonType, NSColor,
    NSControlStateValueOff, NSControlStateValueOn, NSFont, NSPopUpButton, NSTextField, NSView,
    NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

use crate::app::{Cmd, Event, Settings};
use crate::config::DeliveryMode;
use crate::platform::macos::hotkey::{self, CaptureOutcome, Chord};
use crate::platform::macos::permissions::{self, MicStatus};

const WIN_W: f64 = 540.0;
const WIN_H: f64 = 610.0;

const PRESETS: &[(&str, &str)] = &[
    ("Ctrl + Opt + D (Default)", "ctrl+opt+d"),
    ("Fn / Globe (single key — disable macOS Emoji on Fn)", "fn"),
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
    ax_prompted: Cell<bool>,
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
                                    "Needs a modifier (e.g. Ctrl+Opt+D), Fn/RightOpt/RightCmd, or Mouse3–5.",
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
                        let hint = if *cfg_str == "fn" {
                            "Selected Fn: set System Settings → Keyboard → Press 🌐 key to → Do Nothing."
                        } else {
                            "Preset selected — click Save to apply."
                        };
                        state.chord_hint.setStringValue(&NSString::from_str(hint));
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
            if !permissions::accessibility_trusted(false) {
                if !self.ivars().ax_prompted.replace(true) {
                    // First click: show only macOS's native prompt (which includes its
                    // own "Open System Settings" button) — never open both at once.
                    let _ = permissions::accessibility_trusted(true);
                } else {
                    // Follow-up click if the native prompt was already dismissed: open
                    // System Settings directly without showing a duplicate alert.
                    permissions::open_accessibility_settings();
                }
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
                let hands_free_double_tap = state.hands_free_check.state() == NSControlStateValueOn;
                let sound_cues = state.sound_check.state() == NSControlStateValueOn;
                let latinize_english_terms = state.latinize_check.state() == NSControlStateValueOn;
                let delivery_mode = if state.delivery_popup.indexOfSelectedItem() == 1 {
                    DeliveryMode::ClipboardPaste
                } else {
                    DeliveryMode::DirectType
                };

                let _ = self.ivars().tx.send(Event::Cmd(Cmd::ApplySettings(Box::new(Settings {
                    device,
                    chord: parsed.config_string(),
                    live,
                    autostart,
                    hands_free_double_tap,
                    delivery_mode,
                    sound_cues,
                    latinize_english_terms,
                    ai_polish: None,
                    ai_api_key_update: None,
                    clear_ai_api_key: false,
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
            ax_prompted: Cell::new(false),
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
    delivery_popup: Retained<NSPopUpButton>,
    hands_free_check: Retained<NSButton>,
    latinize_check: Retained<NSButton>,
    sound_check: Retained<NSButton>,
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

            if onboarding {
                state.window.setTitle(&NSString::from_str("Welcome to Walkie"));
                state
                    .header_title
                    .setStringValue(&NSString::from_str("Set Up Your Hold-to-Talk Shortcut"));
                state.header_sub.setStringValue(&NSString::from_str(
                    "Hold your shortcut to speak, or tap twice quickly for Hands-Free mode. Change anytime in Settings.",
                ));
                state.save_btn.setTitle(&NSString::from_str("Save & Start Walkie"));
            } else {
                state.window.setTitle(&NSString::from_str("Walkie Shortcut & Permissions"));
                state.header_title.setStringValue(&NSString::from_str("Shortcut & Permissions"));
                state.header_sub.setStringValue(&NSString::from_str(
                    "Record or pick your push-to-talk shortcut, microphone, delivery mode, and macOS permissions.",
                ));
                state.save_btn.setTitle(&NSString::from_str("Save"));
            }

            let shown_chord = Chord::parse(&values.chord)
                .map(|c| c.describe())
                .unwrap_or_else(|_| values.chord.clone());
            state.chord_field.setStringValue(&NSString::from_str(&shown_chord));
            state.chord_hint.setStringValue(&NSString::from_str(
                "Click Record Shortcut, choose a preset (including Fn / RightOpt / Mouse4), or type a chord.",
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

            state.delivery_popup.selectItemAtIndex(match values.delivery_mode {
                DeliveryMode::DirectType => 0,
                DeliveryMode::ClipboardPaste => 1,
            });
            state.hands_free_check.setState(if values.hands_free_double_tap {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            state.latinize_check.setState(if values.latinize_english_terms {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            state.sound_check.setState(if values.sound_cues {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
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
    window.center();

    let root = NSView::initWithFrame(mtm.alloc(), rect);
    let primary = NSColor::labelColor();
    let muted = NSColor::secondaryLabelColor();
    let accent = NSColor::colorWithSRGBRed_green_blue_alpha(0.055, 0.580, 0.533, 1.0);

    let header_title = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 46.0), NSSize::new(WIN_W - 48.0, 24.0)),
        "Shortcut & Permissions",
        17.0,
        true,
        &primary,
    );
    let header_sub = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 84.0), NSSize::new(WIN_W - 48.0, 34.0)),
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
        NSRect::new(NSPoint::new(24.0, WIN_H - 116.0), NSSize::new(260.0, 20.0)),
        "Hold-to-Talk Shortcut",
        13.0,
        true,
        &accent,
    );
    root.addSubview(&s1);

    let chord_field = NSTextField::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(24.0, WIN_H - 148.0), NSSize::new(230.0, 26.0)),
    );
    chord_field.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
    root.addSubview(&chord_field);

    let record_btn = make_btn(
        mtm,
        NSRect::new(NSPoint::new(264.0, WIN_H - 150.0), NSSize::new(252.0, 30.0)),
        "Record Shortcut…",
        &target,
        sel!(onRecordShortcut:),
    );
    root.addSubview(&record_btn);

    let preset_lbl = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 184.0), NSSize::new(100.0, 20.0)),
        "Quick preset:",
        12.0,
        false,
        &muted,
    );
    root.addSubview(&preset_lbl);

    let preset_popup = NSPopUpButton::initWithFrame_pullsDown(
        mtm.alloc(),
        NSRect::new(NSPoint::new(124.0, WIN_H - 188.0), NSSize::new(392.0, 26.0)),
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
        NSRect::new(NSPoint::new(24.0, WIN_H - 226.0), NSSize::new(WIN_W - 48.0, 34.0)),
        "",
        11.5,
        false,
        &muted,
    );
    chord_hint.setMaximumNumberOfLines(2);
    root.addSubview(&chord_hint);

    // Section 2: Audio, Delivery & Behavior
    let s2 = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 256.0), NSSize::new(260.0, 20.0)),
        "Audio, Typing & Behavior",
        13.0,
        true,
        &accent,
    );
    root.addSubview(&s2);

    let mic_lbl = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 286.0), NSSize::new(96.0, 20.0)),
        "Microphone:",
        12.5,
        false,
        &primary,
    );
    root.addSubview(&mic_lbl);

    let mic_popup = NSPopUpButton::initWithFrame_pullsDown(
        mtm.alloc(),
        NSRect::new(NSPoint::new(124.0, WIN_H - 290.0), NSSize::new(392.0, 26.0)),
        false,
    );
    root.addSubview(&mic_popup);

    let del_lbl = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 320.0), NSSize::new(96.0, 20.0)),
        "Text delivery:",
        12.5,
        false,
        &primary,
    );
    root.addSubview(&del_lbl);

    let delivery_popup = NSPopUpButton::initWithFrame_pullsDown(
        mtm.alloc(),
        NSRect::new(NSPoint::new(124.0, WIN_H - 324.0), NSSize::new(392.0, 26.0)),
        false,
    );
    delivery_popup.addItemWithTitle(&NSString::from_str(DeliveryMode::DirectType.label()));
    delivery_popup.addItemWithTitle(&NSString::from_str(DeliveryMode::ClipboardPaste.label()));
    root.addSubview(&delivery_popup);

    let make_chk = |y: f64, title: &str| {
        let b = NSButton::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(24.0, y), NSSize::new(480.0, 22.0)),
        );
        b.setButtonType(NSButtonType::Switch);
        b.setTitle(&NSString::from_str(title));
        root.addSubview(&b);
        b
    };

    let hands_free_check = make_chk(
        WIN_H - 356.0,
        "Double-tap shortcut to latch Hands-Free mode (Esc cancels)",
    );
    let latinize_check = make_chk(
        WIN_H - 382.0,
        "Convert English tech terms & proper nouns to Latin (GitHub, GPT, Skill…)",
    );
    let sound_check = make_chk(WIN_H - 408.0, "Play subtle sound cues on start / finish / cancel");
    let live_check = make_chk(WIN_H - 434.0, "Show live preview card while speaking");
    let autostart_check = make_chk(WIN_H - 460.0, "Start Walkie at login");

    // Section 3: macOS Permissions
    let s3 = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 494.0), NSSize::new(260.0, 20.0)),
        "macOS Permissions",
        13.0,
        true,
        &accent,
    );
    root.addSubview(&s3);

    let mic_perm_lbl = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 522.0), NSSize::new(330.0, 20.0)),
        "Microphone: checking…",
        12.0,
        false,
        &primary,
    );
    root.addSubview(&mic_perm_lbl);
    let mic_btn = make_btn(
        mtm,
        NSRect::new(NSPoint::new(364.0, WIN_H - 526.0), NSSize::new(152.0, 26.0)),
        "Grant / Settings",
        &target,
        sel!(onGrantMic:),
    );
    root.addSubview(&mic_btn);

    let ax_perm_lbl = make_label(
        mtm,
        NSRect::new(NSPoint::new(24.0, WIN_H - 552.0), NSSize::new(330.0, 20.0)),
        "Accessibility: checking…",
        12.0,
        false,
        &primary,
    );
    root.addSubview(&ax_perm_lbl);
    let ax_btn = make_btn(
        mtm,
        NSRect::new(NSPoint::new(364.0, WIN_H - 556.0), NSSize::new(152.0, 26.0)),
        "Grant / Settings",
        &target,
        sel!(onGrantAx:),
    );
    root.addSubview(&ax_btn);

    let recheck_btn = make_btn(
        mtm,
        NSRect::new(NSPoint::new(24.0, 16.0), NSSize::new(148.0, 30.0)),
        "Recheck Permissions",
        &target,
        sel!(onRecheck:),
    );
    root.addSubview(&recheck_btn);

    let cancel_btn = make_btn(
        mtm,
        NSRect::new(NSPoint::new(272.0, 16.0), NSSize::new(84.0, 30.0)),
        "Cancel",
        &target,
        sel!(onCancel:),
    );
    root.addSubview(&cancel_btn);

    let save_btn = make_btn(
        mtm,
        NSRect::new(NSPoint::new(362.0, 16.0), NSSize::new(154.0, 30.0)),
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
        delivery_popup,
        hands_free_check,
        latinize_check,
        sound_check,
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
