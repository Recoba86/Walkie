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
    NSBitmapFormat, NSBitmapImageRep, NSColor, NSColorSpace, NSControlStateValueOff,
    NSControlStateValueOn, NSDeviceRGBColorSpace, NSImage, NSMenu, NSMenuItem, NSStatusBar,
    NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSSize, NSString};

use crate::app::{Cmd, Event};
use crate::config;
use crate::platform::png::{self, Rgba};
use crate::translation::{Switch, TranslationConfig};

fn ns_image_from_bgra(mut bytes: Vec<u8>, px: usize, pt_size: f64) -> Option<Retained<NSImage>> {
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

/// Build a Retina `@2x` `NSImage` of `pt_size` × `pt_size` points from a decoded
/// Walkie PNG. Shared by the menu bar icon and the Home window header.
pub fn ns_image_from_rgba(rgba: &Rgba, pt_size: f64) -> Option<Retained<NSImage>> {
    let px = ((pt_size * 2.0).round() as usize).max(16);
    let bytes = rgba.scaled_bgra(px);
    ns_image_from_bgra(bytes, px, pt_size)
}

/// Build a dynamically tinted Retina `@2x` `NSImage` using the silhouette alpha
/// of `rgba` so the active menu bar mark follows OS accent or user choice.
pub fn ns_image_tinted(rgba: &Rgba, pt_size: f64, rgb: (u8, u8, u8)) -> Option<Retained<NSImage>> {
    let px = ((pt_size * 2.0).round() as usize).max(16);
    let bytes = rgba.scaled_tinted_bgra(px, rgb);
    ns_image_from_bgra(bytes, px, pt_size)
}

/// Read macOS's current Accent Color from `NSColor.controlAccentColor` in sRGB.
pub fn system_accent_rgb() -> (u8, u8, u8) {
    let accent = NSColor::controlAccentColor();
    let srgb = NSColorSpace::sRGBColorSpace();
    if let Some(rgb) = accent.colorUsingColorSpace(&srgb) {
        let r = (rgb.redComponent().clamp(0.0, 1.0) * 255.0).round() as u8;
        let g = (rgb.greenComponent().clamp(0.0, 1.0) * 255.0).round() as u8;
        let b = (rgb.blueComponent().clamp(0.0, 1.0) * 255.0).round() as u8;
        return (r, g, b);
    }
    (0x25, 0x63, 0xEB)
}

pub fn resolve_active_rgb(color: &str) -> (u8, u8, u8) {
    let norm = config::normalize_active_icon_color(color);
    if norm == "system" {
        system_accent_rgb()
    } else {
        config::parse_hex_rgb(&norm).unwrap_or_else(system_accent_rgb)
    }
}

fn build_active_image(color: &str) -> Option<Retained<NSImage>> {
    let rgb = resolve_active_rgb(color);
    png::idle()
        .and_then(|r| ns_image_tinted(r, 18.0, rgb))
        .or_else(|| png::active().and_then(|r| ns_image_from_rgba(r, 18.0)))
}

struct TrayIvars {
    tx: Sender<Event>,
    selections: RefCell<Vec<Switch>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TrayIvars]
    struct TrayTarget;

    unsafe impl NSObjectProtocol for TrayTarget {}

    impl TrayTarget {
        #[unsafe(method(onSelectMode:))]
        fn select_mode(&self, sender: &NSMenuItem) {
            if let Some(&request) = self.ivars().selections.borrow().get(sender.tag() as usize) {
                let _ = self.ivars().tx.send(Event::SelectProfile(request));
            }
        }

        #[unsafe(method(onOpenHome:))]
        fn on_open_home(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::OpenHome));
        }

        #[unsafe(method(onOpenTranslate:))]
        fn on_open_translate(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::OpenTranslations));
        }

        #[unsafe(method(onOpenHistory:))]
        fn on_open_history(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::OpenHistory));
        }

        #[unsafe(method(onCopyLast:))]
        fn on_copy_last(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::CopyLast));
        }

        #[unsafe(method(onRetryTranslation:))]
        fn on_retry_translation(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::RetryTranslation));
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
        let this = mtm.alloc::<Self>().set_ivars(TrayIvars { tx, selections: RefCell::default() });
        unsafe { msg_send![super(this), init] }
    }
}

struct TrayState {
    item: Retained<NSStatusItem>,
    _menu: Retained<NSMenu>,
    _target: Retained<TrayTarget>,
    live_item: Retained<NSMenuItem>,
    retry_item: Retained<NSMenuItem>,
    profile_item: Retained<NSMenuItem>,
    autostart_item: Retained<NSMenuItem>,
    idle_img: Option<Retained<NSImage>>,
    active_img: Option<Retained<NSImage>>,
    active_color: String,
    active_on: bool,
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
pub fn init(mtm: MainThreadMarker, tx: Sender<Event>, tip: &str, live: bool, autostart: bool, active_color: &str) {
    let bar = NSStatusBar::systemStatusBar();
    let item = bar.statusItemWithLength(NSVariableStatusItemLength);
    let target = TrayTarget::new(mtm, tx);

    let active_color = config::normalize_active_icon_color(active_color);
    let idle_img = png::idle().and_then(|r| ns_image_from_rgba(r, 18.0));
    let active_img = build_active_image(&active_color);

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
    let copy_last = make_item(mtm, "Copy Last Dictation", sel!(onCopyLast:), &target);
    let retry_item = make_item(mtm, "Retry Translation", sel!(onRetryTranslation:), &target);
    retry_item.setHidden(true);
    let profile_item = NSMenuItem::new(mtm);
    profile_item.setHidden(true);
    let open_translate = make_item(mtm, "Translate…", sel!(onOpenTranslate:), &target);
    let open_history = make_item(mtm, "History…", sel!(onOpenHistory:), &target);
    let languages = make_item(mtm, "Speech Languages…", sel!(onOpenLanguages:), &target);
    let settings = make_item(mtm, "Settings…", sel!(onOpenSettings:), &target);
    let live_item = make_item(mtm, "Live preview while speaking", sel!(onToggleLive:), &target);
    live_item.setState(if live { NSControlStateValueOn } else { NSControlStateValueOff });
    let autostart_item = make_item(mtm, "Start at login", sel!(onToggleAutostart:), &target);
    autostart_item
        .setState(if autostart { NSControlStateValueOn } else { NSControlStateValueOff });
    let quit = make_item(mtm, "Quit Walkie", sel!(onQuit:), &target);

    menu.addItem(&open_home);
    menu.addItem(&profile_item);
    menu.addItem(&copy_last);
    menu.addItem(&retry_item);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&open_translate);
    menu.addItem(&open_history);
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
            retry_item,
            profile_item,
            autostart_item,
            idle_img,
            active_img,
            active_color,
            active_on: false,
        });
    });
}

pub fn set_profiles(config: &TranslationConfig) {
    let entries = config.menu();
    let badge = if entries.is_empty() { String::new() } else { format!(" {}", config.badge()) };
    DispatchQueue::main().exec_async(move || TRAY.with(|cell| {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let guard = cell.borrow();
        let Some(state) = guard.as_ref() else { return };
        if let Some(button) = state.item.button(mtm) {
            button.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeft);
            let title = if state.idle_img.is_none() { format!("W{badge}") } else { badge };
            button.setTitle(&NSString::from_str(&title));
        }
        state.profile_item.setHidden(entries.is_empty());
        let menu = NSMenu::new(mtm);
        let mut selections = state._target.ivars().selections.borrow_mut();
        selections.clear();
        for (title, request, checked) in entries {
            let item = make_item(mtm, &title, sel!(onSelectMode:), &state._target);
            item.setTag(selections.len() as isize);
            selections.push(request);
            if checked {
                item.setState(NSControlStateValueOn);
                state.profile_item.setTitle(&NSString::from_str(&format!("Profile: {title}")));
            }
            menu.addItem(&item);
        }
        state.profile_item.setSubmenu(Some(&menu));
    }));
}

pub fn set_retry(available: bool) {
    DispatchQueue::main().exec_async(move || TRAY.with(|cell| {
        super::home::set_retry_available(available);
        if let Some(state) = cell.borrow().as_ref() { state.retry_item.setHidden(!available); }
    }));
}

pub fn set_active_color(color: &str) {
    let next = config::normalize_active_icon_color(color);
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        TRAY.with(|cell| {
            let mut guard = cell.borrow_mut();
            let Some(state) = guard.as_mut() else { return };
            state.active_color = next;
            state.active_img = build_active_image(&state.active_color);
            if state.active_on
                && let Some(button) = state.item.button(mtm)
                && let Some(img) = state.active_img.as_deref()
            {
                button.setImage(Some(img));
            }
        });
    });
}

pub fn set_active(active: bool) {
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        TRAY.with(|cell| {
            let mut guard = cell.borrow_mut();
            let Some(state) = guard.as_mut() else { return };
            state.active_on = active;
            if active && state.active_color == "system" {
                state.active_img = build_active_image(&state.active_color);
            }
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
