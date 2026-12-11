// SPDX-License-Identifier: GPL-3.0-or-later
//
// macOS menu bar (`NSStatusBar`) icon and menu.
//
// All AppKit objects live exclusively on thread 0 (the main thread) inside a
// `thread_local!` slot; callers from the worker thread dispatch state updates
// onto `DispatchQueue::main()`.

use std::cell::RefCell;
use std::sync::mpsc::Sender;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBitmapFormat, NSBitmapImageRep, NSControlStateValueOff, NSControlStateValueOn,
    NSDeviceRGBColorSpace, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSSize, NSString};

use crate::app::{Cmd, Event};
use crate::platform::png::{self, Rgba};

/// Build a Retina `@2x` `NSImage` of `pt_size` × `pt_size` points from a decoded
/// Walkie PNG. Shared by the menu bar icon and the Home window header.
pub fn ns_image_from_rgba(rgba: &Rgba, pt_size: f64) -> Option<Retained<NSImage>> {
    let px = ((pt_size * 2.0).round() as usize).max(16);
    let mut bytes = rgba.scaled_bgra(px);
    // `scaled_bgra` outputs premultiplied BGRA; `NSBitmapImageRep` expects
    // premultiplied RGBA when `bitmapFormat` is 0.
    for chunk in bytes.chunks_exact_mut(4) {
        chunk.swap(0, 2);
    }

    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            px as isize,
            px as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            NSBitmapFormat::empty(),
            (px * 4) as isize,
            32,
        )
    }?;

    let dst = rep.bitmapData();
    if dst.is_null() {
        return None;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
    }

    let size = NSSize::new(pt_size, pt_size);
    let img = NSImage::initWithSize(NSImage::alloc(), size);
    img.addRepresentation(&rep);
    img.setTemplate(false);
    Some(img)
}

struct TrayIvars {
    tx: Sender<Event>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TrayIvars]
    struct TrayTarget;

    unsafe impl NSObjectProtocol for TrayTarget {}

    impl TrayTarget {
        #[unsafe(method(onOpenHome:))]
        fn on_open_home(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::OpenHome));
        }

        #[unsafe(method(onOpenHistory:))]
        fn on_open_history(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::OpenHistory));
        }

        #[unsafe(method(onCopyLast:))]
        fn on_copy_last(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::CopyLast));
        }

        #[unsafe(method(onOpenLanguages:))]
        fn on_open_languages(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::OpenLanguages));
        }

        #[unsafe(method(onOpenSettings:))]
        fn on_open_settings(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::OpenSettings));
        }

        #[unsafe(method(onToggleLive:))]
        fn on_toggle_live(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::ToggleLive));
        }

        #[unsafe(method(onToggleAutostart:))]
        fn on_toggle_autostart(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::ToggleAutostart));
        }

        #[unsafe(method(onQuit:))]
        fn on_quit(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::Quit));
        }
    }
);

impl TrayTarget {
    fn new(mtm: MainThreadMarker, tx: Sender<Event>) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TrayIvars { tx });
        unsafe { msg_send![super(this), init] }
    }
}

struct TrayState {
    item: Retained<NSStatusItem>,
    _menu: Retained<NSMenu>,
    _target: Retained<TrayTarget>,
    live_item: Retained<NSMenuItem>,
    autostart_item: Retained<NSMenuItem>,
    idle_img: Option<Retained<NSImage>>,
    active_img: Option<Retained<NSImage>>,
}

thread_local! {
    static TRAY: RefCell<Option<TrayState>> = const { RefCell::new(None) };
}

fn make_item(
    mtm: MainThreadMarker,
    title: &str,
    action: objc2::runtime::Sel,
    target: &TrayTarget,
) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(""),
        )
    };
    unsafe { item.setTarget(Some(target)) };
    item
}

/// Create the menu bar icon and its dropdown menu on the main thread.
pub fn init(mtm: MainThreadMarker, tx: Sender<Event>, tip: &str, live: bool, autostart: bool) {
    let bar = NSStatusBar::systemStatusBar();
    let item = bar.statusItemWithLength(NSVariableStatusItemLength);
    let target = TrayTarget::new(mtm, tx);

    let idle_img = png::idle().and_then(|r| ns_image_from_rgba(r, 18.0));
    let active_img = png::active().and_then(|r| ns_image_from_rgba(r, 18.0));

    if let Some(button) = item.button(mtm) {
        if let Some(img) = idle_img.as_deref() {
            button.setImage(Some(img));
        } else {
            button.setTitle(&NSString::from_str("W"));
        }
        button.setToolTip(Some(&NSString::from_str(tip)));
    }

    let menu = NSMenu::new(mtm);
    let open_home = make_item(mtm, "Open Walkie", sel!(onOpenHome:), &target);
    let open_history = make_item(mtm, "History…", sel!(onOpenHistory:), &target);
    let copy_last = make_item(mtm, "Copy Last Dictation", sel!(onCopyLast:), &target);
    let languages = make_item(mtm, "Languages…", sel!(onOpenLanguages:), &target);
    let settings = make_item(mtm, "Settings & Shortcut…", sel!(onOpenSettings:), &target);
    let live_item = make_item(mtm, "Live preview while speaking", sel!(onToggleLive:), &target);
    live_item.setState(if live { NSControlStateValueOn } else { NSControlStateValueOff });
    let autostart_item = make_item(mtm, "Start at login", sel!(onToggleAutostart:), &target);
    autostart_item
        .setState(if autostart { NSControlStateValueOn } else { NSControlStateValueOff });
    let quit = make_item(mtm, "Quit Walkie", sel!(onQuit:), &target);

    menu.addItem(&open_home);
    menu.addItem(&open_history);
    menu.addItem(&copy_last);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&languages);
    menu.addItem(&settings);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&live_item);
    menu.addItem(&autostart_item);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&quit);

    item.setMenu(Some(&menu));

    TRAY.with(|cell| {
        *cell.borrow_mut() = Some(TrayState {
            item,
            _menu: menu,
            _target: target,
            live_item,
            autostart_item,
            idle_img,
            active_img,
        });
    });
}

pub fn set_active(active: bool) {
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        TRAY.with(|cell| {
            let guard = cell.borrow();
            let Some(state) = guard.as_ref() else { return };
            if let Some(button) = state.item.button(mtm) {
                let img = if active { state.active_img.as_deref() } else { state.idle_img.as_deref() };
                if let Some(img) = img {
                    button.setImage(Some(img));
                }
            }
        });
    });
}

pub fn set_live(live: bool) {
    DispatchQueue::main().exec_async(move || {
        TRAY.with(|cell| {
            let guard = cell.borrow();
            let Some(state) = guard.as_ref() else { return };
            state.live_item.setState(if live {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        });
    });
}

pub fn set_autostart(on: bool) {
    DispatchQueue::main().exec_async(move || {
        TRAY.with(|cell| {
            let guard = cell.borrow();
            let Some(state) = guard.as_ref() else { return };
            state.autostart_item.setState(if on {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        });
    });
}

pub fn set_tooltip(tip: String) {
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        TRAY.with(|cell| {
            let guard = cell.borrow();
            let Some(state) = guard.as_ref() else { return };
            if let Some(button) = state.item.button(mtm) {
                button.setToolTip(Some(&NSString::from_str(&tip)));
            }
        });
    });
}

pub fn teardown() {
    DispatchQueue::main().exec_async(|| {
        TRAY.with(|cell| {
            if let Some(state) = cell.borrow_mut().take() {
                let bar = NSStatusBar::systemStatusBar();
                bar.removeStatusItem(&state.item);
            }
        });
    });
}
