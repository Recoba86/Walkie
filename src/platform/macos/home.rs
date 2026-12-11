// SPDX-License-Identifier: GPL-3.0-or-later
//
// Native macOS AppKit Home window (Home / Log / Languages tabs) with dark
// appearance, live download progress, pack install/remove, and a permissions
// banner when Microphone or Accessibility access is missing.
//
// Closing the window hides it (`orderOut`) so Walkie stays resident in the
// menu bar.

use std::cell::{Cell, RefCell};
use std::sync::mpsc::Sender;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSApplication,
    NSBackingStoreType, NSBezelStyle, NSButton, NSButtonType, NSColor, NSControlStateValueOff,
    NSControlStateValueOn, NSFont, NSImageView, NSLineBreakMode, NSScrollView, NSSegmentedControl,
    NSTextField, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};

use crate::app::{Cmd, Event, View};
use crate::langs;
use crate::platform::macos::tray::ns_image_from_rgba;
use crate::platform::png;

const WIN_W: f64 = 560.0;
const WIN_H: f64 = 620.0;

struct HomeTargetIvars {
    tx: Sender<Event>,
    tab: Cell<usize>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HomeTargetIvars]
    struct HomeTarget;

    unsafe impl NSObjectProtocol for HomeTarget {}

    unsafe impl NSWindowDelegate for HomeTarget {
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, sender: &NSWindow) -> bool {
            sender.orderOut(None);
            false
        }
    }

    impl HomeTarget {
        #[unsafe(method(onTabChanged:))]
        fn on_tab_changed(&self, sender: Option<&NSSegmentedControl>) {
            let idx = sender.map(|s| s.selectedSegment().max(0) as usize).unwrap_or(0);
            self.ivars().tab.set(idx);
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    apply_tab(state, idx);
                }
            });
        }

        #[unsafe(method(onToggleLive:))]
        fn on_toggle_live(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::ToggleLive));
        }

        #[unsafe(method(onToggleAutostart:))]
        fn on_toggle_autostart(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::ToggleAutostart));
        }

        #[unsafe(method(onOpenSettings:))]
        fn on_open_settings(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::OpenSettings));
        }

        #[unsafe(method(onRecheckPermissions:))]
        fn on_recheck_permissions(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::RecheckPermissions));
        }

        #[unsafe(method(onDownloadPack:))]
        fn on_download_pack(&self, sender: Option<&NSButton>) {
            if let Some(btn) = sender {
                let idx = btn.tag();
                if idx >= 0 && (idx as usize) < langs::PACKS.len() {
                    let file = langs::PACKS[idx as usize].file.to_owned();
                    let _ = self.ivars().tx.send(Event::Cmd(Cmd::DownloadPack(file)));
                }
            }
        }

        #[unsafe(method(onRemovePack:))]
        fn on_remove_pack(&self, sender: Option<&NSButton>) {
            if let Some(btn) = sender {
                let idx = btn.tag();
                if idx >= 0 && (idx as usize) < langs::PACKS.len() {
                    let file = langs::PACKS[idx as usize].file.to_owned();
                    let _ = self.ivars().tx.send(Event::Cmd(Cmd::RemovePack(file)));
                }
            }
        }
    }
);

impl HomeTarget {
    fn new(mtm: MainThreadMarker, tx: Sender<Event>) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(HomeTargetIvars { tx, tab: Cell::new(0) });
        unsafe { msg_send![super(this), init] }
    }
}

struct PackRowWidgets {
    file: &'static str,
    status_label: Retained<NSTextField>,
    download_btn: Retained<NSButton>,
    remove_btn: Retained<NSButton>,
}

struct HomeState {
    window: Retained<NSWindow>,
    target: Retained<HomeTarget>,
    tabs: Retained<NSSegmentedControl>,
    // Header & status
    status_label: Retained<NSTextField>,
    detail_label: Retained<NSTextField>,
    chord_badge: Retained<NSTextField>,
    perm_banner: Retained<NSView>,
    perm_label: Retained<NSTextField>,
    // Tab containers
    home_pane: Retained<NSView>,
    log_pane: Retained<NSScrollView>,
    log_text: Retained<NSTextField>,
    langs_pane: Retained<NSScrollView>,
    // Home tab controls
    home_chord_info: Retained<NSTextField>,
    detect_label: Retained<NSTextField>,
    live_check: Retained<NSButton>,
    autostart_check: Retained<NSButton>,
    // Languages rows
    pack_rows: Vec<PackRowWidgets>,
}

thread_local! {
    static HOME: RefCell<Option<HomeState>> = const { RefCell::new(None) };
    static LAST_VIEW: RefCell<View> = RefCell::new(View::default());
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

fn make_button(
    mtm: MainThreadMarker,
    frame: NSRect,
    title: &str,
    target: &HomeTarget,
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

fn make_checkbox(
    mtm: MainThreadMarker,
    frame: NSRect,
    title: &str,
    target: &HomeTarget,
    action: objc2::runtime::Sel,
) -> Retained<NSButton> {
    let b = NSButton::initWithFrame(mtm.alloc(), frame);
    b.setButtonType(NSButtonType::Switch);
    b.setTitle(&NSString::from_str(title));
    unsafe {
        b.setTarget(Some(target));
        b.setAction(Some(action));
    }
    b
}

fn ensure_window(mtm: MainThreadMarker, tx: Sender<Event>) {
    HOME.with(|cell| {
        if cell.borrow().is_some() {
            return;
        }
        let target = HomeTarget::new(mtm, tx);
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIN_W, WIN_H));
        let mask = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                rect,
                mask,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str("Walkie"));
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

        // Header (y = WIN_H - 86 .. WIN_H - 16)
        if let Some(img) = png::idle().and_then(|r| ns_image_from_rgba(r, 40.0)) {
            let iv = NSImageView::initWithFrame(
                mtm.alloc(),
                NSRect::new(NSPoint::new(22.0, WIN_H - 68.0), NSSize::new(40.0, 40.0)),
            );
            iv.setImage(Some(&img));
            root.addSubview(&iv);
        }

        let title = make_label(
            mtm,
            NSRect::new(NSPoint::new(72.0, WIN_H - 46.0), NSSize::new(140.0, 24.0)),
            "Walkie",
            19.0,
            true,
            &white,
        );
        root.addSubview(&title);

        let status_label = make_label(
            mtm,
            NSRect::new(NSPoint::new(72.0, WIN_H - 68.0), NSSize::new(260.0, 20.0)),
            "Ready",
            13.0,
            true,
            &accent,
        );
        root.addSubview(&status_label);

        let chord_badge = make_label(
            mtm,
            NSRect::new(NSPoint::new(WIN_W - 210.0, WIN_H - 54.0), NSSize::new(188.0, 22.0)),
            "Hold Ctrl+Opt+D",
            12.5,
            true,
            &white,
        );
        chord_badge.setAlignment(objc2_app_kit::NSTextAlignment::Right);
        root.addSubview(&chord_badge);

        let detail_label = make_label(
            mtm,
            NSRect::new(NSPoint::new(22.0, WIN_H - 96.0), NSSize::new(WIN_W - 44.0, 20.0)),
            "Hold your shortcut and speak",
            12.5,
            false,
            &muted,
        );
        detail_label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        root.addSubview(&detail_label);

        // Permissions warning banner (hidden unless needed)
        let perm_banner = NSView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(22.0, WIN_H - 144.0), NSSize::new(WIN_W - 44.0, 42.0)),
        );
        let perm_label = make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 6.0), NSSize::new(WIN_W - 220.0, 30.0)),
            "",
            12.0,
            true,
            &accent,
        );
        perm_label.setMaximumNumberOfLines(2);
        perm_banner.addSubview(&perm_label);
        let fix_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(WIN_W - 210.0, 7.0), NSSize::new(96.0, 28.0)),
            "Open Settings",
            &target,
            sel!(onOpenSettings:),
        );
        let recheck_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(WIN_W - 110.0, 7.0), NSSize::new(66.0, 28.0)),
            "Recheck",
            &target,
            sel!(onRecheckPermissions:),
        );
        perm_banner.addSubview(&fix_btn);
        perm_banner.addSubview(&recheck_btn);
        perm_banner.setHidden(true);
        root.addSubview(&perm_banner);

        // Segmented tabs: Home | Log | Languages
        let tabs = NSSegmentedControl::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(22.0, WIN_H - 182.0), NSSize::new(WIN_W - 44.0, 28.0)),
        );
        tabs.setSegmentCount(3);
        tabs.setLabel_forSegment(&NSString::from_str("Home"), 0);
        tabs.setLabel_forSegment(&NSString::from_str("Log"), 1);
        tabs.setLabel_forSegment(&NSString::from_str("Languages"), 2);
        let seg_w = (WIN_W - 50.0) / 3.0;
        tabs.setWidth_forSegment(seg_w, 0);
        tabs.setWidth_forSegment(seg_w, 1);
        tabs.setWidth_forSegment(seg_w, 2);
        tabs.setSelectedSegment(0);
        unsafe {
            tabs.setTarget(Some(&target));
            tabs.setAction(Some(sel!(onTabChanged:)));
        }
        root.addSubview(&tabs);

        let pane_rect = NSRect::new(NSPoint::new(22.0, 22.0), NSSize::new(WIN_W - 44.0, WIN_H - 218.0));

        // --- Pane 0: Home ---
        let home_pane = NSView::initWithFrame(mtm.alloc(), pane_rect);
        let ph = pane_rect.size.height;

        let home_chord_info = make_label(
            mtm,
            NSRect::new(NSPoint::new(4.0, ph - 48.0), NSSize::new(pane_rect.size.width - 8.0, 42.0)),
            "Hold Ctrl+Opt+D in any app, speak Persian or English, then release to type at the cursor.",
            13.5,
            false,
            &white,
        );
        home_chord_info.setMaximumNumberOfLines(2);
        home_pane.addSubview(&home_chord_info);

        let detect_label = make_label(
            mtm,
            NSRect::new(NSPoint::new(4.0, ph - 82.0), NSSize::new(pane_rect.size.width - 8.0, 22.0)),
            "Automatic language detection: ready",
            12.5,
            false,
            &muted,
        );
        home_pane.addSubview(&detect_label);

        let live_check = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(4.0, ph - 126.0), NSSize::new(340.0, 24.0)),
            "Show live preview while speaking",
            &target,
            sel!(onToggleLive:),
        );
        home_pane.addSubview(&live_check);

        let autostart_check = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(4.0, ph - 158.0), NSSize::new(340.0, 24.0)),
            "Start Walkie at login",
            &target,
            sel!(onToggleAutostart:),
        );
        home_pane.addSubview(&autostart_check);

        let settings_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(4.0, ph - 210.0), NSSize::new(200.0, 32.0)),
            "Settings & Shortcut…",
            &target,
            sel!(onOpenSettings:),
        );
        home_pane.addSubview(&settings_btn);
        root.addSubview(&home_pane);

        // --- Pane 1: Log ---
        let log_pane = NSScrollView::initWithFrame(mtm.alloc(), pane_rect);
        log_pane.setHasVerticalScroller(true);
        log_pane.setDrawsBackground(false);
        let log_doc = NSView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pane_rect.size.width - 16.0, 600.0)),
        );
        let log_text = make_label(
            mtm,
            NSRect::new(NSPoint::new(4.0, 8.0), NSSize::new(pane_rect.size.width - 24.0, 584.0)),
            "No dictations yet — hold your shortcut and speak.",
            12.5,
            false,
            &muted,
        );
        log_text.setMaximumNumberOfLines(0);
        log_doc.addSubview(&log_text);
        log_pane.setDocumentView(Some(&log_doc));
        log_pane.setHidden(true);
        root.addSubview(&log_pane);

        // --- Pane 2: Languages ---
        let langs_pane = NSScrollView::initWithFrame(mtm.alloc(), pane_rect);
        langs_pane.setHasVerticalScroller(true);
        langs_pane.setDrawsBackground(false);
        let row_h = 54.0;
        let total_h = (langs::PACKS.len() as f64 * row_h + 16.0).max(pane_rect.size.height);
        let doc_w = pane_rect.size.width - 18.0;
        let langs_doc = NSView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(doc_w, total_h)),
        );
        let mut pack_rows = Vec::with_capacity(langs::PACKS.len());
        for (i, pack) in langs::PACKS.iter().enumerate() {
            // AppKit y=0 is bottom, so place index 0 at the top of the document view.
            let y = total_h - ((i + 1) as f64) * row_h - 4.0;
            let name_lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(6.0, y + 26.0), NSSize::new(260.0, 20.0)),
                pack.name,
                13.0,
                true,
                &white,
            );
            let sub = format!("{} · {} MB", pack.langs.join(", "), pack.mb);
            let sub_lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(6.0, y + 6.0), NSSize::new(260.0, 18.0)),
                &sub,
                11.5,
                false,
                &muted,
            );
            let status_label = make_label(
                mtm,
                NSRect::new(NSPoint::new(doc_w - 230.0, y + 16.0), NSSize::new(118.0, 20.0)),
                "",
                11.5,
                false,
                &accent,
            );
            status_label.setAlignment(objc2_app_kit::NSTextAlignment::Right);

            let download_btn = make_button(
                mtm,
                NSRect::new(NSPoint::new(doc_w - 104.0, y + 11.0), NSSize::new(98.0, 28.0)),
                "Download",
                &target,
                sel!(onDownloadPack:),
            );
            download_btn.setTag(i as isize);

            let remove_btn = make_button(
                mtm,
                NSRect::new(NSPoint::new(doc_w - 104.0, y + 11.0), NSSize::new(98.0, 28.0)),
                "Remove",
                &target,
                sel!(onRemovePack:),
            );
            remove_btn.setTag(i as isize);
            remove_btn.setHidden(true);

            langs_doc.addSubview(&name_lbl);
            langs_doc.addSubview(&sub_lbl);
            langs_doc.addSubview(&status_label);
            langs_doc.addSubview(&download_btn);
            langs_doc.addSubview(&remove_btn);
            pack_rows.push(PackRowWidgets {
                file: pack.file,
                status_label,
                download_btn,
                remove_btn,
            });
        }
        langs_pane.setDocumentView(Some(&langs_doc));
        // Scroll Languages view to top on initial display.
        if let Some(doc) = langs_pane.documentView() {
            doc.scrollPoint(NSPoint::new(0.0, total_h));
        }
        langs_pane.setHidden(true);
        root.addSubview(&langs_pane);

        window.setContentView(Some(&root));

        let state = HomeState {
            window,
            target,
            tabs,
            status_label,
            detail_label,
            chord_badge,
            perm_banner,
            perm_label,
            home_pane,
            log_pane,
            log_text,
            langs_pane,
            home_chord_info,
            detect_label,
            live_check,
            autostart_check,
            pack_rows,
        };
        LAST_VIEW.with(|v| apply_view(&state, &v.borrow()));
        *cell.borrow_mut() = Some(state);
    });
}

fn apply_tab(state: &HomeState, idx: usize) {
    state.home_pane.setHidden(idx != 0);
    state.log_pane.setHidden(idx != 1);
    state.langs_pane.setHidden(idx != 2);
}

fn apply_view(state: &HomeState, v: &View) {
    state.status_label.setStringValue(&NSString::from_str(&v.status));
    state.detail_label.setStringValue(&NSString::from_str(&v.detail));
    state.chord_badge.setStringValue(&NSString::from_str(&format!("Hold {}", v.chord)));
    state.home_chord_info.setStringValue(&NSString::from_str(&format!(
        "Hold {} in any app, speak naturally, then release to type at the cursor.",
        v.chord
    )));
    let detect_txt = if v.detecting {
        "Automatic language detection: active"
    } else {
        "Automatic language detection: downloading detector…"
    };
    state.detect_label.setStringValue(&NSString::from_str(detect_txt));
    state.live_check.setState(if v.live {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    state.autostart_check.setState(if v.autostart {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });

    if let Some(note) = &v.permission_note {
        state.perm_label.setStringValue(&NSString::from_str(note));
        state.perm_banner.setHidden(false);
    } else {
        state.perm_banner.setHidden(true);
    }

    if v.log.is_empty() {
        state
            .log_text
            .setStringValue(&NSString::from_str("No dictations yet — hold your shortcut and speak."));
    } else {
        let mut lines = String::new();
        for row in v.log.iter().rev() {
            let mark = if row.ok { "✓" } else { "×" };
            lines.push_str(&format!(
                "{mark}  {} · {} word(s) · {:.1} s spoke · {:.0} ms\n",
                row.lang, row.words, row.spoke_s, row.wrote_ms
            ));
        }
        state.log_text.setStringValue(&NSString::from_str(&lines));
    }

    let downloading_any = v.download.is_some();
    let can_remove_any = v.installed.len() > 1;
    for row in &state.pack_rows {
        let is_installed = v.installed.iter().any(|f| f == row.file);
        let is_removable = can_remove_any && v.removable.iter().any(|f| f == row.file);
        let is_downloading = v.download.as_ref().is_some_and(|(f, _, _)| f == row.file);

        if is_downloading {
            let (_, got, total) = v.download.as_ref().unwrap();
            let pct = if *total > 0 {
                format!("Downloading {}%", (*got * 100 / *total).min(100))
            } else {
                format!("Downloading {:.1} MB", *got as f64 / (1024.0 * 1024.0))
            };
            row.status_label.setStringValue(&NSString::from_str(&pct));
            row.download_btn.setHidden(true);
            row.remove_btn.setHidden(true);
        } else if is_installed {
            row.download_btn.setHidden(true);
            if is_removable {
                row.status_label.setStringValue(&NSString::from_str("Installed"));
                row.remove_btn.setHidden(false);
            } else {
                row.status_label.setStringValue(&NSString::from_str("Built-in"));
                row.remove_btn.setHidden(true);
            }
        } else {
            row.status_label.setStringValue(&NSString::from_str(""));
            row.download_btn.setHidden(false);
            row.download_btn.setEnabled(!downloading_any);
            row.remove_btn.setHidden(true);
        }
    }
}

/// Show the Home window (creating it lazily on the main thread) and focus it.
pub fn show(tx: Sender<Event>) {
    show_tab(tx, None);
}

/// Show the Home window switched directly to the Languages tab.
pub fn open_languages(tx: Sender<Event>) {
    show_tab(tx, Some(2));
}

fn show_tab(tx: Sender<Event>, tab: Option<usize>) {
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        ensure_window(mtm, tx);
        HOME.with(|cell| {
            let guard = cell.borrow();
            let Some(state) = guard.as_ref() else { return };
            if let Some(t) = tab {
                state.target.ivars().tab.set(t);
                state.tabs.setSelectedSegment(t as isize);
                apply_tab(state, t);
            }
            let app = NSApplication::sharedApplication(mtm);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
            state.window.makeKeyAndOrderFront(None);
        });
    });
}

/// Update the Home window's displayed snapshot.
pub fn refresh(view: View) {
    DispatchQueue::main().exec_async(move || {
        LAST_VIEW.with(|v| *v.borrow_mut() = view.clone());
        HOME.with(|cell| {
            if let Some(state) = cell.borrow().as_ref() {
                apply_view(state, &view);
            }
        });
    });
}

pub fn teardown() {
    DispatchQueue::main().exec_async(|| {
        HOME.with(|cell| {
            if let Some(state) = cell.borrow_mut().take() {
                state.window.orderOut(None);
            }
        });
    });
}
