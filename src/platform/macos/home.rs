// SPDX-License-Identifier: GPL-3.0-or-later
//
// Walkie Signal — Native macOS AppKit Studio Window (`960×664`).
//
// Architecture (per Opus 5.5 High design & AppKit blueprint):
// - Unified single header via `FullSizeContentView` + transparent hidden titlebar
//   (macOS traffic lights sit seamlessly left of the Walkie signal mark).
// - Flipped (`isFlipped = true`) root canvas, panes, and cards + one single-source
//   `layout_studio` pass so permission banner show/hide can NEVER overflow children.
// - Adaptive Light & Dark "Walkie Signal" tokens: tinted canvas separating borderless
//   cards by elevation rather than outlining every box; AA-contrast Studio Teal
//   (`#0B7C72` / `#2DD4BF`), Semantic Emerald Green for Ready/Installed, Amber only
//   for actionable warnings.
// - 100% cohesive custom native controls (zero clashing system-blue stock buttons,
//   segmented controls, or checkboxes): `PillButtonView`, `SegmentedPillView`,
//   `ToggleSwitchView`, `TopNavItemView`, `KeycapStripView`, `HistoryRowView` — all
//   with `NSTrackingArea` hover states and proper RTL/LTR Persian+English alignment.

use std::cell::{Cell, RefCell};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Weak};

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAccessibility, NSAccessibilityButtonRole, NSAccessibilityCheckBoxRole, NSAccessibilityRadioButtonRole,
    NSAccessibilityRadioGroupRole, NSAccessibilityRole, NSAccessibilityStaticTextRole, NSAccessibilitySwitchSubrole,
    NSAccessibilityTabButtonSubrole, NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSBackingStoreType, NSBezierPath, NSColor, NSControlTextEditingDelegate, NSCursor, NSEvent,
    NSEventModifierFlags, NSEventType, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSLineBreakMode, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSPopUpButton, NSScrollView, NSScrollerStyle,
    NSSecureTextField, NSTextAlignment, NSTextField, NSTextFieldDelegate, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSViewBoundsDidChangeNotification, NSWindow, NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility, NSWritingDirection,
};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSNotification, NSNotificationCenter, NSNumber, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};

use crate::ai_polish::{
    self, AI_PRESETS, AiPolishConfig, AiProvider, AiRequestStatus, MAX_POLISH_TIMEOUT_SECS,
    MIN_POLISH_TIMEOUT_SECS, format_duration_ms, parse_timeout_secs,
};
use crate::app::{Cmd, Event, SmartRule, View};
use crate::config::{self, DeliveryMode, ThemeMode};
use crate::history::{self, HistoryEntry, WeeklyStats};
use crate::langs;
use crate::platform::macos::hotkey::{self, CaptureOutcome, Chord};
use crate::platform::macos::permissions::{self, MicStatus};
use crate::polish::{self, AppCategory, VOCAB_PACKS, WritingStyle};
use crate::translation::{self, TranslationConfig};

const WIN_W: f64 = 960.0;
const WIN_H: f64 = 664.0;
const HEADER_H: f64 = 58.0;
const PAD_X: f64 = 20.0;
const CONTENT_Y: f64 = HEADER_H + 14.0;
const CONTENT_W: f64 = WIN_W - PAD_X * 2.0; // 920
const CONTENT_H: f64 = WIN_H - CONTENT_Y - 18.0; // 574

const TOP_TABS: &[&str] = &[
    "Studio",
    "History",
    "Smart Text",
    "AI & Translate",
    "Languages",
    "Settings",
];

pub const TAB_HISTORY: usize = 1;
pub const TAB_AI: usize = 3;
pub const TAB_LANGUAGES: usize = 4;
pub const TAB_SETTINGS: usize = 5;

const SHORTCUT_PRESETS: &[(&str, &str)] = &[
    ("Ctrl + Opt + D (Default)", "ctrl+opt+d"),
    ("Fn / Globe (single key — disable macOS Emoji on Fn)", "fn"),
    ("Right Option (single key)", "rightopt"),
    ("Right Command (single key)", "rightcmd"),
    ("Ctrl + Shift + Space", "ctrl+shift+space"),
    ("Mouse 4 (Side Back)", "mouse4"),
    ("Mouse 5 (Side Forward)", "mouse5"),
];

// ---------------------------------------------------------------------------
// Walkie Signal Adaptive Palette (Light & Dark)
// ---------------------------------------------------------------------------

struct Palette {
    canvas: Retained<NSColor>,
    surface: Retained<NSColor>,
    surface_inset: Retained<NSColor>,
    surface_hover: Retained<NSColor>,
    hairline: Retained<NSColor>,
    text_primary: Retained<NSColor>,
    text_secondary: Retained<NSColor>,
    text_tertiary: Retained<NSColor>,
    accent_text: Retained<NSColor>,
    accent_fill: Retained<NSColor>,
    ready_text: Retained<NSColor>,
    ready_dot: Retained<NSColor>,
    warn_text: Retained<NSColor>,
    warn_dot: Retained<NSColor>,
    danger: Retained<NSColor>,
    dark: bool,
}

fn rgba(r: f64, g: f64, b: f64, a: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)
}

fn is_dark_view(view: &NSView) -> bool {
    view.effectiveAppearance().name().to_string().contains("Dark")
}

fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            canvas: rgba(0.055, 0.075, 0.106, 1.0),        // #0E131B
            surface: rgba(0.082, 0.110, 0.153, 1.0),       // #151C27
            surface_inset: rgba(0.063, 0.090, 0.133, 1.0), // #101722
            surface_hover: rgba(0.118, 0.161, 0.231, 1.0), // #1E293B
            hairline: rgba(1.0, 1.0, 1.0, 0.07),
            text_primary: rgba(0.957, 0.969, 0.980, 1.0),   // #F4F7FA
            text_secondary: rgba(0.580, 0.639, 0.722, 1.0), // #94A3B8
            text_tertiary: rgba(0.392, 0.455, 0.545, 1.0),  // #64748B
            accent_text: rgba(0.176, 0.831, 0.749, 1.0),    // #2DD4BF
            accent_fill: rgba(0.078, 0.722, 0.651, 1.0),    // #14B8A6
            ready_text: rgba(0.133, 0.773, 0.369, 1.0),     // #22C55E
            ready_dot: rgba(0.133, 0.773, 0.369, 1.0),
            warn_text: rgba(0.961, 0.620, 0.043, 1.0),      // #F59E0B
            warn_dot: rgba(0.961, 0.620, 0.043, 1.0),
            danger: rgba(0.973, 0.443, 0.443, 1.0),         // #F87171
            dark: true,
        }
    } else {
        Palette {
            canvas: rgba(0.957, 0.965, 0.969, 1.0),        // #F4F6F7
            surface: rgba(1.0, 1.0, 1.0, 1.0),             // #FFFFFF
            surface_inset: rgba(0.929, 0.945, 0.949, 1.0), // #EDF1F2
            surface_hover: rgba(0.906, 0.925, 0.933, 1.0), // #E7ECEE
            hairline: rgba(0.059, 0.090, 0.165, 0.07),
            text_primary: rgba(0.059, 0.106, 0.129, 1.0),   // #0F1B21
            text_secondary: rgba(0.333, 0.396, 0.424, 1.0), // #55656C
            text_tertiary: rgba(0.541, 0.592, 0.616, 1.0),  // #8A979D
            accent_text: rgba(0.043, 0.486, 0.447, 1.0),    // #0B7C72 (AA 5.4:1)
            accent_fill: rgba(0.055, 0.580, 0.533, 1.0),    // #0E9488
            ready_text: rgba(0.059, 0.478, 0.263, 1.0),     // #0F7A43 (AA)
            ready_dot: rgba(0.086, 0.639, 0.290, 1.0),      // #16A34A
            warn_text: rgba(0.604, 0.306, 0.024, 1.0),      // #9A4E06 (AA)
            warn_dot: rgba(0.961, 0.620, 0.043, 1.0),       // #F59E0B
            danger: rgba(0.706, 0.137, 0.094, 1.0),         // #B42318
            dark: false,
        }
    }
}

fn install_hover_tracking(view: &NSView) {
    let opts = NSTrackingAreaOptions::MouseEnteredAndExited
        | NSTrackingAreaOptions::ActiveAlways
        | NSTrackingAreaOptions::InVisibleRect;
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
            opts,
            Some(view),
            None,
        )
    };
    view.addTrackingArea(&area);
}

fn draw_text(
    text: &str,
    rect: NSRect,
    font: &NSFont,
    color: &NSColor,
    align: NSTextAlignment,
    rtl_auto: bool,
    truncate: bool,
) {
    let para = NSMutableParagraphStyle::new();
    if rtl_auto {
        let rtl = polish::is_rtl(text);
        para.setBaseWritingDirection(if rtl {
            NSWritingDirection::RightToLeft
        } else {
            NSWritingDirection::LeftToRight
        });
        para.setAlignment(if rtl { NSTextAlignment::Right } else { NSTextAlignment::Left });
    } else {
        para.setAlignment(align);
    }
    if truncate {
        para.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    }
    let persian_override = if rtl_auto && polish::has_persian(text) {
        Some(crate::platform::macos::persian_font(font.pointSize()))
    } else {
        None
    };
    let active_font: &NSFont = persian_override.as_deref().unwrap_or(font);
    let ns = NSString::from_str(text);
    unsafe {
        let keys = [
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSParagraphStyleAttributeName,
        ];
        let font_obj: &AnyObject = active_font.as_ref();
        let color_obj: &AnyObject = color.as_ref();
        let para_obj: &AnyObject = para.as_ref();
        let vals = [font_obj, color_obj, para_obj];
        let attrs = NSDictionary::from_slices(&keys, &vals);
        let attr = NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &ns,
            Some(&attrs),
        );
        use objc2_app_kit::NSAttributedStringNSStringDrawing;
        attr.drawInRect(rect);
    }
}

fn set_bidi_label(field: &NSTextField, text: &str, size: f64) {
    let rtl = polish::is_rtl(text);
    let align = if rtl { NSTextAlignment::Right } else { NSTextAlignment::Left };
    let para = NSMutableParagraphStyle::new();
    para.setBaseWritingDirection(if rtl {
        NSWritingDirection::RightToLeft
    } else {
        NSWritingDirection::LeftToRight
    });
    para.setAlignment(align);
    para.setLineSpacing(2.5);
    let font = if polish::has_persian(text) {
        crate::platform::macos::persian_font(size)
    } else {
        NSFont::systemFontOfSize(size)
    };
    let color = NSColor::labelColor();
    let ns = NSString::from_str(text);
    field.setAlignment(align);
    unsafe {
        let keys = [
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSParagraphStyleAttributeName,
        ];
        let font_obj: &AnyObject = font.as_ref();
        let color_obj: &AnyObject = color.as_ref();
        let para_obj: &AnyObject = para.as_ref();
        let vals = [font_obj, color_obj, para_obj];
        let attrs = NSDictionary::from_slices(&keys, &vals);
        let attr = NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &ns,
            Some(&attrs),
        );
        field.setAttributedStringValue(&attr);
    }
}

// ---------------------------------------------------------------------------
// Flipped Containers (top-down y = 0 at top — eliminates AppKit y-math bugs)
// ---------------------------------------------------------------------------

struct CanvasIvars {
    dark: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = CanvasIvars]
    struct CanvasView;

    impl CanvasView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let p = palette(is_dark_view(self));
            p.canvas.setFill();
            NSBezierPath::fillRect(self.bounds());
        }

        #[unsafe(method(viewDidChangeEffectiveAppearance))]
        fn appearance_changed(&self) {
            let _: () = unsafe { msg_send![super(self), viewDidChangeEffectiveAppearance] };
            // `apply_view` itself sets the window appearance, so react only to a real
            // light/dark flip and only after the current call has unwound.
            let dark = is_dark_view(self);
            if self.ivars().dark.replace(dark) != dark {
                DispatchQueue::main().exec_async(reapply_last_view);
            }
        }
    }
);

impl CanvasView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(CanvasIvars { dark: Cell::new(false) });
        let v: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        v.ivars().dark.set(is_dark_view(&v));
        v
    }
}

struct FlippedIvars;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = FlippedIvars]
    struct FlippedView;

    impl FlippedView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

impl FlippedView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(FlippedIvars);
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CardTone {
    Surface,
    Inset,
    WarningBanner,
}

struct SurfaceCardIvars {
    tone: CardTone,
    radius: f64,
    hairline_y: RefCell<Vec<f64>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SurfaceCardIvars]
    struct SurfaceCardView;

    impl SurfaceCardView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            let r = self.ivars().radius;

            match self.ivars().tone {
                CardTone::Surface => {
                    p.surface.setFill();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, r, r).fill();
                    if p.dark {
                        p.hairline.setStroke();
                        let inset = NSRect::new(
                            NSPoint::new(0.5, 0.5),
                            NSSize::new((b.size.width - 1.0).max(1.0), (b.size.height - 1.0).max(1.0)),
                        );
                        let bp = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, r - 0.5, r - 0.5);
                        bp.setLineWidth(1.0);
                        bp.stroke();
                    }
                }
                CardTone::Inset => {
                    p.surface_inset.setFill();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, r, r).fill();
                }
                CardTone::WarningBanner => {
                    p.warn_dot.colorWithAlphaComponent(if p.dark { 0.14 } else { 0.10 }).setFill();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, r, r).fill();
                    // Small warning indicator dot on left
                    p.warn_dot.setFill();
                    let dy = (b.size.height - 7.0) * 0.5;
                    NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                        NSPoint::new(14.0, dy),
                        NSSize::new(7.0, 7.0),
                    ))
                    .fill();
                }
            }

            p.hairline.setFill();
            for &hy in self.ivars().hairline_y.borrow().iter() {
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(16.0, hy),
                    NSSize::new((b.size.width - 32.0).max(1.0), 1.0),
                ));
            }
        }
    }
);

impl SurfaceCardView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        Self::with_tone(mtm, frame, CardTone::Surface, 14.0)
    }

    fn with_tone(mtm: MainThreadMarker, frame: NSRect, tone: CardTone, radius: f64) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SurfaceCardIvars {
            tone,
            radius,
            hairline_y: RefCell::new(Vec::new()),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn set_hairlines(&self, ys: Vec<f64>) {
        *self.ivars().hairline_y.borrow_mut() = ys;
        self.setNeedsDisplay(true);
    }
}

struct HeaderBarIvars;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HeaderBarIvars]
    struct HeaderBarView;

    impl HeaderBarView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            p.surface.setFill();
            NSBezierPath::fillRect(b);
            p.hairline.setFill();
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(0.0, b.size.height - 1.0),
                NSSize::new(b.size.width, 1.0),
            ));
        }
    }
);

impl HeaderBarView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(HeaderBarIvars);
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

// ---------------------------------------------------------------------------
// Custom Controls (Brand Mark, Nav Tabs, Status Badge, Keycap, Pill Button,
// Segmented Pill, Toggle Switch, Bars, History Row)
// ---------------------------------------------------------------------------

struct BrandMarkIvars;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = BrandMarkIvars]
    struct BrandMarkView;

    impl BrandMarkView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            rgba(0.055, 0.075, 0.106, 1.0).setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 8.0, 8.0).fill();

            let (tr, tg, tb) = config::WALKIE_TEAL_RGB;
            rgba(tr as f64 / 255.0, tg as f64 / 255.0, tb as f64 / 255.0, 1.0).setFill();
            let cy = b.size.height * 0.5;
            for (x, h) in [(5.0, 8.0), (10.5, 16.0), (16.0, 10.0)] {
                let r = NSRect::new(NSPoint::new(x, cy - h * 0.5), NSSize::new(3.4, h));
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, 1.7, 1.7).fill();
            }
            // Cursor I-beam
            for r in [
                NSRect::new(NSPoint::new(21.2, cy - 8.0), NSSize::new(4.4, 2.0)),
                NSRect::new(NSPoint::new(22.4, cy - 8.0), NSSize::new(2.0, 16.0)),
                NSRect::new(NSPoint::new(21.2, cy + 6.0), NSSize::new(4.4, 2.0)),
            ] {
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, 0.9, 0.9).fill();
            }
        }
    }
);

impl BrandMarkView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(BrandMarkIvars);
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

const KEY_RETURN: u16 = 36;
const KEY_SPACE: u16 = 49;
const KEY_ENTER: u16 = 76;
const KEY_LEFT: u16 = 123;
const KEY_RIGHT: u16 = 124;

/// Same rule as stock AppKit buttons: reachable by Tab when macOS "Keyboard navigation"
/// is on, and a mouse click never takes focus away from a text field.
fn keyboard_focus_allowed(mtm: MainThreadMarker) -> bool {
    let app = NSApplication::sharedApplication(mtm);
    app.isFullKeyboardAccessEnabled()
        && app.currentEvent().is_none_or(|e| e.r#type() != NSEventType::LeftMouseDown)
}

fn has_command_modifier(event: &NSEvent) -> bool {
    event.modifierFlags().intersects(
        NSEventModifierFlags::Command | NSEventModifierFlags::Control | NSEventModifierFlags::Option,
    )
}

fn ax_setup(view: &NSView, role: &NSAccessibilityRole, label: &str) {
    view.setAccessibilityElement(true);
    view.setAccessibilityRole(Some(role));
    view.setAccessibilityLabel(Some(&NSString::from_str(label)));
    view.setAccessibilityEnabled(true);
}

fn ax_set_on(view: &NSView, on: bool) {
    unsafe { view.setAccessibilityValue(Some(&NSNumber::new_bool(on))) };
}

fn ax_set_selected(view: &NSView, selected: bool) {
    ax_set_on(view, selected);
    view.setAccessibilitySelected(selected);
}

// Shared base of the custom controls: focus ring plus Space/Return, which run the
// same `accessibilityPerformPress` that VoiceOver uses.
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct ControlView;

    impl ControlView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            self.isAccessibilityEnabled() && keyboard_focus_allowed(self.mtm())
        }

        #[unsafe(method(focusRingMaskBounds))]
        fn focus_ring_mask_bounds(&self) -> NSRect {
            self.bounds()
        }

        #[unsafe(method(drawFocusRingMask))]
        fn draw_focus_ring_mask(&self) {
            let b = self.bounds();
            let rad = (b.size.height * 0.5).min(9.0);
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, rad, rad).fill();
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let press = matches!(event.keyCode(), KEY_RETURN | KEY_SPACE | KEY_ENTER) && !has_command_modifier(event);
            if press && self.accessibilityPerformPress() {
                return;
            }
            let _: () = unsafe { msg_send![super(self), keyDown: event] };
        }
    }
);

struct TopNavItemIvars {
    idx: usize,
    title: &'static str,
    selected: Cell<bool>,
    hovered: Cell<bool>,
}

define_class!(
    #[unsafe(super(ControlView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TopNavItemIvars]
    struct TopNavItemView;

    impl TopNavItemView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            let sel = self.ivars().selected.get();
            let hov = self.ivars().hovered.get();

            if hov && !sel {
                p.surface_inset.setFill();
                let bg = NSRect::new(NSPoint::new(2.0, 11.0), NSSize::new(b.size.width - 4.0, b.size.height - 22.0));
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bg, 7.0, 7.0).fill();
            }

            let font = if sel {
                NSFont::systemFontOfSize_weight(13.0, 0.25)
            } else {
                NSFont::systemFontOfSize(13.0)
            };
            let color = if sel || hov { &p.text_primary } else { &p.text_secondary };
            draw_text(
                self.ivars().title,
                NSRect::new(NSPoint::new(4.0, (b.size.height - 17.0) * 0.5), NSSize::new(b.size.width - 8.0, 18.0)),
                &font,
                color,
                NSTextAlignment::Center,
                false,
                true,
            );

            if sel {
                p.accent_fill.setFill();
                let line = NSRect::new(NSPoint::new(14.0, 0.0), NSSize::new(b.size.width - 28.0, 2.5));
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(line, 1.25, 1.25).fill();
            }
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            self.press();
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn ax_press(&self) -> bool {
            self.press()
        }
    }
);

impl TopNavItemView {
    fn new(mtm: MainThreadMarker, frame: NSRect, idx: usize, title: &'static str) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(TopNavItemIvars {
            idx,
            title,
            selected: Cell::new(false),
            hovered: Cell::new(false),
        });
        let v: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        install_hover_tracking(&v);
        ax_setup(&v, unsafe { NSAccessibilityRadioButtonRole }, title);
        v.setAccessibilitySubrole(Some(unsafe { NSAccessibilityTabButtonSubrole }));
        ax_set_selected(&v, false);
        v
    }

    fn press(&self) -> bool {
        let idx = self.ivars().idx;
        HOME.with(|cell| {
            if let Some(state) = cell.borrow().as_ref() {
                state.target.ivars().tab.set(idx);
                apply_tab(state, idx);
            }
        });
        true
    }

    fn set_selected(&self, selected: bool) {
        if self.ivars().selected.replace(selected) != selected {
            ax_set_selected(self, selected);
            self.setNeedsDisplay(true);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BadgeTone {
    Ready,
    Listening,
    Warning,
    Neutral,
}

struct StatusBadgeIvars {
    text: RefCell<String>,
    tone: Cell<BadgeTone>,
    action: Option<PillAction>,
    clickable: Cell<bool>,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
}

define_class!(
    #[unsafe(super(ControlView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = StatusBadgeIvars]
    struct StatusBadgeView;

    impl StatusBadgeView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            let tone = self.ivars().tone.get();
            let interactive = self.ivars().action.is_some() && self.ivars().clickable.get();
            let hov = interactive && self.ivars().hovered.get();
            let prs = interactive && self.ivars().pressed.get();
            let (dot_col, text_col, fill_col) = match tone {
                BadgeTone::Ready => (
                    &p.ready_dot,
                    &p.ready_text,
                    p.ready_dot.colorWithAlphaComponent(if p.dark { 0.16 } else { 0.11 }),
                ),
                BadgeTone::Listening => (
                    &p.accent_fill,
                    &p.accent_text,
                    p.accent_fill.colorWithAlphaComponent(if p.dark { 0.18 } else { 0.11 }),
                ),
                BadgeTone::Warning => {
                    let alpha = if prs {
                        if p.dark { 0.30 } else { 0.24 }
                    } else if hov {
                        if p.dark { 0.24 } else { 0.18 }
                    } else if p.dark {
                        0.16
                    } else {
                        0.11
                    };
                    (&p.warn_dot, &p.warn_text, p.warn_dot.colorWithAlphaComponent(alpha))
                }
                BadgeTone::Neutral => (&p.text_tertiary, &p.text_secondary, p.surface_inset.clone()),
            };
            let rad = b.size.height * 0.5;
            fill_col.setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, rad, rad).fill();
            if interactive && tone == BadgeTone::Warning {
                let border_alpha = if hov || prs { 0.55 } else { 0.28 };
                let inset = NSRect::new(
                    NSPoint::new(b.origin.x + 0.5, b.origin.y + 0.5),
                    NSSize::new((b.size.width - 1.0).max(1.0), (b.size.height - 1.0).max(1.0)),
                );
                let stroke = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    inset,
                    (rad - 0.5).max(1.0),
                    (rad - 0.5).max(1.0),
                );
                stroke.setLineWidth(1.0);
                p.warn_dot.colorWithAlphaComponent(border_alpha).setStroke();
                stroke.stroke();
            }

            dot_col.setFill();
            NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(10.0, (b.size.height - 6.5) * 0.5),
                NSSize::new(6.5, 6.5),
            ))
            .fill();

            let font = NSFont::systemFontOfSize_weight(11.5, 0.25);
            let text = self.ivars().text.borrow();
            draw_text(
                &text,
                NSRect::new(
                    NSPoint::new(22.0, (b.size.height - 15.0) * 0.5),
                    NSSize::new((b.size.width - 26.0).max(20.0), 16.0),
                ),
                &font,
                text_col,
                NSTextAlignment::Left,
                false,
                true,
            );
        }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            if self.ivars().action.is_some() && self.ivars().clickable.get() {
                let cursor = NSCursor::pointingHandCursor();
                self.addCursorRect_cursor(self.bounds(), &cursor);
            }
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            if self.ivars().action.is_some() && self.ivars().clickable.get() {
                self.ivars().hovered.set(true);
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            if self.ivars().hovered.replace(false) || self.ivars().pressed.replace(false) {
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            if self.ivars().action.is_some() && self.ivars().clickable.get() {
                self.ivars().pressed.set(true);
                self.setNeedsDisplay(true);
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            let was_pressed = self.ivars().pressed.replace(false);
            let is_hov = self.ivars().hovered.get();
            self.setNeedsDisplay(true);
            if was_pressed && is_hov {
                self.press();
            }
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            self.ivars().action.is_some() && self.ivars().clickable.get() && keyboard_focus_allowed(self.mtm())
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn ax_press(&self) -> bool {
            self.press()
        }
    }
);

impl StatusBadgeView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        Self::build(mtm, frame, None)
    }

    fn new_clickable(mtm: MainThreadMarker, frame: NSRect, action: PillAction) -> Retained<Self> {
        Self::build(mtm, frame, Some(action))
    }

    fn build(mtm: MainThreadMarker, frame: NSRect, action: Option<PillAction>) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(StatusBadgeIvars {
            text: RefCell::new(String::from("Ready · Auto")),
            tone: Cell::new(BadgeTone::Ready),
            action,
            clickable: Cell::new(false),
            hovered: Cell::new(false),
            pressed: Cell::new(false),
        });
        let v: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        if action.is_some() {
            install_hover_tracking(&v);
        }
        ax_setup(&v, unsafe { NSAccessibilityStaticTextRole }, "Ready · Auto");
        v
    }

    fn press(&self) -> bool {
        if self.ivars().clickable.get()
            && let Some(action) = self.ivars().action
        {
            dispatch_pill_action(action);
            return true;
        }
        false
    }

    fn update(&self, text: String, tone: BadgeTone) {
        self.setAccessibilityLabel(Some(&NSString::from_str(&text)));
        *self.ivars().text.borrow_mut() = text;
        self.ivars().tone.set(tone);
        self.setNeedsDisplay(true);
    }

    fn set_clickable(&self, clickable: bool) {
        let prev = self.ivars().clickable.replace(clickable);
        if !clickable {
            self.ivars().hovered.set(false);
            self.ivars().pressed.set(false);
        }
        if prev != clickable {
            self.setAccessibilityRole(Some(unsafe {
                if clickable { NSAccessibilityButtonRole } else { NSAccessibilityStaticTextRole }
            }));
            if let Some(win) = self.window() {
                win.invalidateCursorRectsForView(self);
            }
            self.setNeedsDisplay(true);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonKind {
    Primary,
    Quiet,
    Ghost,
    DangerGhost,
}

#[derive(Clone, Copy)]
enum PillAction {
    OpenOffline,
    OpenSettings,
    RecheckPermissions,
    CopyLast,
    OpenHistory,
    OpenAi,
    ClearHistory,
    CopySelectedHistory,
    DeleteSelectedHistory,
    AiPreset(usize),
    TestAi,
    SaveAi,
    ApplyAiTimeout,
    ClearAiKey,
    ClearAiActivity,
    ApplySuggestedAiTimeout,
    AddVocab,
    RemoveVocab(usize),
    AddSnippet,
    RemoveSnippet(usize),
    DownloadPack(usize),
    RemovePack(usize),
    CheckUpdates,
    CheckModelUpdates,
    UpdateModels,
    CopyRecent(usize),
    // Inline Profiles tab actions
    ProfMoveUp,
    ProfMoveDown,
    ProfAdd,
    ProfReset,
    ProfRecordCycle,
    ProfRecordDirect,
    ProfClearDirect,
    ProfTest,
    ProfSave,
    // Inline Settings tab actions
    SetRecordShortcut,
    SetApplyShortcut,
    SetGrantMic,
    SetGrantAx,
    StatusBadgePermissions,
    SetIconColor(usize),
}

struct PillButtonIvars {
    title: RefCell<String>,
    kind: ButtonKind,
    action: PillAction,
    hovered: Cell<bool>,
    pressed: Cell<bool>,
    enabled: Cell<bool>,
}

define_class!(
    #[unsafe(super(ControlView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PillButtonIvars]
    struct PillButtonView;

    impl PillButtonView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            let enabled = self.ivars().enabled.get();
            let hov = enabled && self.ivars().hovered.get();
            let prs = enabled && self.ivars().pressed.get();
            let alpha = if enabled { 1.0 } else { 0.45 };

            let (fill, text_col, bold) = match self.ivars().kind {
                ButtonKind::Primary => {
                    let f = if prs {
                        p.accent_text.colorWithAlphaComponent(alpha)
                    } else if hov {
                        p.accent_fill.colorWithAlphaComponent(0.88 * alpha)
                    } else {
                        p.accent_fill.colorWithAlphaComponent(alpha)
                    };
                    (Some(f), rgba(1.0, 1.0, 1.0, alpha), true)
                }
                ButtonKind::Quiet => {
                    let f = if prs || hov {
                        p.surface_hover.colorWithAlphaComponent(alpha)
                    } else {
                        p.surface_inset.colorWithAlphaComponent(alpha)
                    };
                    (Some(f), p.text_primary.colorWithAlphaComponent(alpha), true)
                }
                ButtonKind::Ghost => {
                    let f = if prs || hov {
                        Some(p.accent_fill.colorWithAlphaComponent(0.10))
                    } else {
                        None
                    };
                    (f, p.accent_text.colorWithAlphaComponent(alpha), true)
                }
                ButtonKind::DangerGhost => {
                    let f = if prs || hov {
                        Some(p.danger.colorWithAlphaComponent(0.12))
                    } else {
                        None
                    };
                    (f, p.danger.colorWithAlphaComponent(alpha), true)
                }
            };

            if let Some(f) = fill {
                f.setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 9.0, 9.0).fill();
            }

            let font = if bold {
                NSFont::systemFontOfSize_weight(12.5, 0.25)
            } else {
                NSFont::systemFontOfSize(12.5)
            };
            let title = self.ivars().title.borrow();
            draw_text(
                &title,
                NSRect::new(
                    NSPoint::new(6.0, (b.size.height - 16.0) * 0.5),
                    NSSize::new((b.size.width - 12.0).max(10.0), 17.0),
                ),
                &font,
                &text_col,
                NSTextAlignment::Center,
                false,
                true,
            );
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.ivars().pressed.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            if !self.ivars().enabled.get() {
                return;
            }
            self.ivars().pressed.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let was_pressed = self.ivars().pressed.replace(false);
            let is_hov = self.ivars().hovered.get();
            self.setNeedsDisplay(true);
            // The list moves up after a removal, so the second half of a double-click
            // would land on the next rule's Remove button.
            let repeat_remove = event.clickCount() > 1
                && matches!(self.ivars().action, PillAction::RemoveVocab(_) | PillAction::RemoveSnippet(_));
            if was_pressed && is_hov && !repeat_remove {
                self.press();
            }
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn ax_press(&self) -> bool {
            self.press()
        }
    }
);

impl PillButtonView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        title: &str,
        kind: ButtonKind,
        action: PillAction,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(PillButtonIvars {
            title: RefCell::new(title.to_owned()),
            kind,
            action,
            hovered: Cell::new(false),
            pressed: Cell::new(false),
            enabled: Cell::new(true),
        });
        let v: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        install_hover_tracking(&v);
        ax_setup(&v, unsafe { NSAccessibilityButtonRole }, title);
        v
    }

    fn press(&self) -> bool {
        if !self.ivars().enabled.get() {
            return false;
        }
        dispatch_pill_action(self.ivars().action);
        true
    }

    fn set_title(&self, title: &str) {
        *self.ivars().title.borrow_mut() = title.to_owned();
        self.setAccessibilityLabel(Some(&NSString::from_str(title)));
        self.setNeedsDisplay(true);
    }

    fn set_enabled(&self, enabled: bool) {
        if self.ivars().enabled.replace(enabled) != enabled {
            self.setAccessibilityEnabled(enabled);
            self.setNeedsDisplay(true);
        }
    }
}

#[derive(Clone, Copy)]
enum SegAction {
    QuickStyle,
    SmartSubtab,
    AiSubtab,
    ProfileEngine,
    CategoryStyle(usize),
    HistoryFilter,
}

fn seg_action_label(action: SegAction) -> &'static str {
    match action {
        SegAction::QuickStyle => "Writing style",
        SegAction::SmartSubtab => "Smart Text section",
        SegAction::AiSubtab => "AI & Translate section",
        SegAction::ProfileEngine => "Translation engine",
        SegAction::CategoryStyle(idx) => AppCategory::ALL.get(idx).map_or("Writing style", |c| c.short_label()),
        SegAction::HistoryFilter => "History filter",
    }
}

struct SegmentIvars {
    idx: usize,
}

// Invisible accessibility child for one segment; mouse events fall through to the pill.
define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SegmentIvars]
    struct SegmentView;

    impl SegmentView {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn ax_press(&self) -> bool {
            self.press()
        }
    }
);

impl SegmentView {
    fn new(mtm: MainThreadMarker, frame: NSRect, idx: usize, label: &str, selected: bool) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SegmentIvars { idx });
        let v: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        ax_setup(&v, unsafe { NSAccessibilityRadioButtonRole }, label);
        ax_set_selected(&v, selected);
        v
    }

    fn press(&self) -> bool {
        let parent = unsafe { self.superview() };
        let Some(pill) = parent.and_then(|v| v.downcast::<SegmentedPillView>().ok()) else { return false };
        pill.choose(self.ivars().idx);
        true
    }
}

struct SegmentedPillIvars {
    segments: RefCell<Vec<Retained<SegmentView>>>,
    labels: Vec<&'static str>,
    selected: Cell<usize>,
    action: SegAction,
}

define_class!(
    #[unsafe(super(ControlView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SegmentedPillIvars]
    struct SegmentedPillView;

    impl SegmentedPillView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            let count = self.ivars().labels.len().max(1);
            let sel = self.ivars().selected.get().min(count - 1);

            p.surface_inset.setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 9.0, 9.0).fill();

            let pad = 3.0;
            let seg_w = (b.size.width - pad * 2.0) / count as f64;
            let seg_h = (b.size.height - pad * 2.0).max(16.0);

            for (i, &lbl) in self.ivars().labels.iter().enumerate() {
                let x = pad + (i as f64) * seg_w;
                let rc = NSRect::new(NSPoint::new(x, pad), NSSize::new(seg_w, seg_h));
                if i == sel {
                    p.surface.setFill();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rc, 6.5, 6.5).fill();
                    p.hairline.setStroke();
                    let bp = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rc, 6.5, 6.5);
                    bp.setLineWidth(1.0);
                    bp.stroke();
                }
                let font = if i == sel {
                    NSFont::systemFontOfSize_weight(12.0, 0.25)
                } else {
                    NSFont::systemFontOfSize(12.0)
                };
                let col = if i == sel { &p.accent_text } else { &p.text_secondary };
                draw_text(
                    lbl,
                    NSRect::new(NSPoint::new(x + 2.0, pad + (seg_h - 15.0) * 0.5), NSSize::new(seg_w - 4.0, 16.0)),
                    &font,
                    col,
                    NSTextAlignment::Center,
                    false,
                    true,
                );
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let pt = self.convertPoint_fromView(event.locationInWindow(), None);
            let count = self.ivars().labels.len().max(1);
            let idx = ((pt.x / self.bounds().size.width.max(1.0)) * count as f64)
                .floor()
                .clamp(0.0, (count - 1) as f64) as usize;
            self.choose(idx);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let sel = self.ivars().selected.get();
            let next = match event.keyCode() {
                KEY_LEFT => sel.checked_sub(1),
                KEY_RIGHT => Some(sel + 1).filter(|&i| i < self.ivars().labels.len()),
                _ => {
                    let _: () = unsafe { msg_send![super(self), keyDown: event] };
                    return;
                }
            };
            if let Some(idx) = next {
                self.choose(idx);
            }
        }
    }
);

impl SegmentedPillView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        labels: Vec<&'static str>,
        initial: usize,
        action: SegAction,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SegmentedPillIvars {
            segments: RefCell::new(Vec::new()),
            labels,
            selected: Cell::new(initial),
            action,
        });
        let v: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        ax_setup(&v, unsafe { NSAccessibilityRadioGroupRole }, seg_action_label(action));
        let seg_w = frame.size.width / v.ivars().labels.len().max(1) as f64;
        for (i, &lbl) in v.ivars().labels.iter().enumerate() {
            let rc = NSRect::new(NSPoint::new(i as f64 * seg_w, 0.0), NSSize::new(seg_w, frame.size.height));
            let seg = SegmentView::new(mtm, rc, i, lbl, i == initial);
            v.addSubview(&seg);
            v.ivars().segments.borrow_mut().push(seg);
        }
        v
    }

    fn choose(&self, idx: usize) {
        self.set_selected(idx);
        dispatch_seg_action(self.ivars().action, idx);
    }

    fn set_selected(&self, idx: usize) {
        if self.ivars().selected.replace(idx) != idx {
            for (i, seg) in self.ivars().segments.borrow().iter().enumerate() {
                ax_set_selected(seg, i == idx);
            }
            self.setNeedsDisplay(true);
        }
    }
}

#[derive(Clone, Copy)]
enum SwitchAction {
    HandsFree,
    LivePreview,
    Latinize,
    SoundCues,
    Autostart,
    HistoryPersist,
    HistoryRaw,
    AiEnable,
    AiClean,
    VocabPack(usize),
    ProfEnable,
    ProfRemember,
    ProfActive,
    ProfInCycle,
}

struct ToggleSwitchIvars {
    on: Cell<bool>,
    enabled: Cell<bool>,
    hovered: Cell<bool>,
    action: SwitchAction,
}

define_class!(
    #[unsafe(super(ControlView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ToggleSwitchIvars]
    struct ToggleSwitchView;

    impl ToggleSwitchView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            let on = self.ivars().on.get();
            let enabled = self.ivars().enabled.get();
            let hov = enabled && self.ivars().hovered.get();
            let alpha = if enabled { 1.0 } else { 0.40 };

            let track = if on {
                if hov {
                    p.accent_fill.colorWithAlphaComponent(0.86 * alpha)
                } else {
                    p.accent_fill.colorWithAlphaComponent(alpha)
                }
            } else if hov {
                p.surface_hover.colorWithAlphaComponent(alpha)
            } else {
                p.surface_inset.colorWithAlphaComponent(alpha)
            };
            let rad = b.size.height * 0.5;
            track.setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, rad, rad).fill();

            if !on {
                p.hairline.setStroke();
                let bp = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, rad, rad);
                bp.setLineWidth(1.0);
                bp.stroke();
            }

            let knob_d = (b.size.height - 4.0).max(10.0);
            let kx = if on { b.size.width - knob_d - 2.0 } else { 2.0 };
            let ky = (b.size.height - knob_d) * 0.5;
            rgba(1.0, 1.0, 1.0, alpha).setFill();
            NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(kx, ky),
                NSSize::new(knob_d, knob_d),
            ))
            .fill();
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            self.press();
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn ax_press(&self) -> bool {
            self.press()
        }
    }
);

impl ToggleSwitchView {
    fn new(mtm: MainThreadMarker, x: f64, y: f64, label: &str, action: SwitchAction) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ToggleSwitchIvars {
            on: Cell::new(false),
            enabled: Cell::new(true),
            hovered: Cell::new(false),
            action,
        });
        let v: Retained<Self> = unsafe {
            msg_send![super(this), initWithFrame: NSRect::new(NSPoint::new(x, y), NSSize::new(36.0, 20.0))]
        };
        install_hover_tracking(&v);
        ax_setup(&v, unsafe { NSAccessibilityCheckBoxRole }, label);
        v.setAccessibilitySubrole(Some(unsafe { NSAccessibilitySwitchSubrole }));
        ax_set_on(&v, false);
        v
    }

    fn press(&self) -> bool {
        if !self.ivars().enabled.get() {
            return false;
        }
        let next = !self.ivars().on.get();
        self.set_on(next);
        dispatch_switch_action(self.ivars().action, next);
        true
    }

    fn is_on(&self) -> bool {
        self.ivars().on.get()
    }

    fn set_on(&self, on: bool) {
        if self.ivars().on.replace(on) != on {
            ax_set_on(self, on);
            self.setNeedsDisplay(true);
        }
    }

    fn set_enabled(&self, enabled: bool) {
        if self.ivars().enabled.replace(enabled) != enabled {
            self.setAccessibilityEnabled(enabled);
            self.setNeedsDisplay(true);
        }
    }
}

// Tactile mechanical keycap strip: splits `Ctrl+Opt+D` into `⌃` `⌥` `D` or renders `Fn`.
struct KeycapStripIvars {
    chord: RefCell<String>,
    listening: Cell<bool>,
}

fn split_keycaps(chord: &str) -> Vec<(bool, String)> {
    chord
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "ctrl" => (false, String::from("⌃")),
            "opt" | "alt" => (false, String::from("⌥")),
            "shift" => (false, String::from("⇧")),
            "cmd" => (false, String::from("⌘")),
            "fn" => (true, String::from("Fn")),
            "rightopt" => (false, String::from("Right ⌥")),
            "rightcmd" => (false, String::from("Right ⌘")),
            "rightctrl" => (false, String::from("Right ⌃")),
            other => {
                let mut cs = other.chars();
                match cs.next() {
                    Some(c) => (false, format!("{}{}", c.to_uppercase(), cs.as_str())),
                    None => (false, String::new()),
                }
            }
        })
        .collect()
}

fn draw_vector_globe(cx: f64, cy: f64, r: f64, color: &NSColor) {
    color.setStroke();
    let outer = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
        NSPoint::new(cx - r, cy - r),
        NSSize::new(r * 2.0, r * 2.0),
    ));
    outer.setLineWidth(1.25);
    outer.stroke();

    let meridian = NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
        NSPoint::new(cx - r * 0.46, cy - r),
        NSSize::new(r * 0.92, r * 2.0),
    ));
    meridian.setLineWidth(1.1);
    meridian.stroke();

    let eq = NSBezierPath::bezierPath();
    eq.setLineWidth(1.1);
    eq.moveToPoint(NSPoint::new(cx - r, cy));
    eq.lineToPoint(NSPoint::new(cx + r, cy));
    eq.stroke();
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = KeycapStripIvars]
    struct KeycapStripView;

    impl KeycapStripView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            let listening = self.ivars().listening.get();

            // Inset key well
            p.surface_inset.setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 12.0, 12.0).fill();

            let chord = self.ivars().chord.borrow();
            let caps = split_keycaps(&chord);
            if caps.is_empty() {
                return;
            }
            let cap_h = 44.0;
            let gap = 8.0;
            let widths: Vec<f64> = caps
                .iter()
                .map(|(has_globe, c)| {
                    if *has_globe {
                        84.0
                    } else {
                        let chars = c.chars().count();
                        if chars <= 2 { 48.0 } else { (34.0 + chars as f64 * 10.5).clamp(64.0, 148.0) }
                    }
                })
                .collect();
            let total_w: f64 = widths.iter().sum::<f64>() + (caps.len().saturating_sub(1) as f64) * gap;
            let mut x = (b.size.width - total_w) * 0.5;
            let base_y = (b.size.height - cap_h) * 0.5;

            for ((has_globe, label), w) in caps.iter().zip(widths.iter()) {
                // Bottom 2pt shadow lip for tactile depth
                rgba(0.0, 0.0, 0.0, if p.dark { 0.38 } else { 0.12 }).setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    NSRect::new(NSPoint::new(x, base_y - 2.0), NSSize::new(*w, cap_h)),
                    9.0,
                    9.0,
                )
                .fill();

                // Elevated keycap face
                let face = NSRect::new(NSPoint::new(x, base_y + 1.0), NSSize::new(*w, cap_h - 1.0));
                p.surface.setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(face, 8.5, 8.5).fill();

                // Subtle border (teal glow while actively listening)
                let stroke = if listening {
                    p.accent_fill.colorWithAlphaComponent(0.85)
                } else {
                    p.hairline.clone()
                };
                stroke.setStroke();
                let bp = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(face, 8.5, 8.5);
                bp.setLineWidth(if listening { 1.5 } else { 1.0 });
                bp.stroke();

                // Crisp 1px top highlight
                rgba(1.0, 1.0, 1.0, if p.dark { 0.09 } else { 0.70 }).setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(x + 8.0, base_y + cap_h - 1.5),
                    NSSize::new((*w - 16.0).max(4.0), 1.0),
                ));

                let font = NSFont::systemFontOfSize_weight(16.0, 0.3);
                let ink = if listening { &p.accent_text } else { &p.text_primary };
                if *has_globe {
                    draw_vector_globe(x + 25.0, base_y + cap_h * 0.5, 7.2, if listening { &p.accent_text } else { &p.text_secondary });
                    draw_text(
                        label,
                        NSRect::new(NSPoint::new(x + 38.0, base_y + (cap_h - 22.0) * 0.5 - 1.0), NSSize::new(*w - 44.0, 22.0)),
                        &font,
                        ink,
                        NSTextAlignment::Left,
                        false,
                        true,
                    );
                } else {
                    draw_text(
                        label,
                        NSRect::new(NSPoint::new(x + 4.0, base_y + (cap_h - 22.0) * 0.5 - 1.0), NSSize::new(*w - 8.0, 22.0)),
                        &font,
                        ink,
                        NSTextAlignment::Center,
                        false,
                        true,
                    );
                }
                x += *w + gap;
            }
        }
    }
);

impl KeycapStripView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(KeycapStripIvars {
            chord: RefCell::new(String::from("Fn")),
            listening: Cell::new(false),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn update(&self, chord: &str, listening: bool) {
        *self.ivars().chord.borrow_mut() = chord.to_owned();
        self.ivars().listening.set(listening);
        self.setNeedsDisplay(true);
    }
}

struct HistoryRowIvars {
    entry_id: u64,
    meta: String,
    preview: String,
    ok: bool,
    selected: Cell<bool>,
    hovered: Cell<bool>,
}

define_class!(
    #[unsafe(super(ControlView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HistoryRowIvars]
    struct HistoryRowView;

    impl HistoryRowView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            let sel = self.ivars().selected.get();
            let hov = self.ivars().hovered.get();

            let fill = if sel {
                p.accent_fill.colorWithAlphaComponent(if p.dark { 0.16 } else { 0.10 })
            } else if hov {
                p.surface_hover.clone()
            } else {
                p.surface.clone()
            };
            fill.setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 10.0, 10.0).fill();

            if sel {
                p.accent_fill.colorWithAlphaComponent(0.65).setStroke();
                let inset = NSRect::new(
                    NSPoint::new(0.5, 0.5),
                    NSSize::new((b.size.width - 1.0).max(1.0), (b.size.height - 1.0).max(1.0)),
                );
                let bp = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, 9.5, 9.5);
                bp.setLineWidth(1.2);
                bp.stroke();
            }

            let dot_col = if self.ivars().ok { &p.ready_dot } else { &p.warn_dot };
            dot_col.setFill();
            NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(12.0, b.size.height - 19.0),
                NSSize::new(6.0, 6.0),
            ))
            .fill();

            let meta_font = NSFont::systemFontOfSize(11.0);
            draw_text(
                &self.ivars().meta,
                NSRect::new(NSPoint::new(23.0, b.size.height - 23.0), NSSize::new(b.size.width - 34.0, 15.0)),
                &meta_font,
                &p.text_secondary,
                NSTextAlignment::Left,
                false,
                true,
            );

            let prev_font = NSFont::systemFontOfSize(13.0);
            draw_text(
                &self.ivars().preview,
                NSRect::new(NSPoint::new(12.0, 8.0), NSSize::new(b.size.width - 24.0, 20.0)),
                &prev_font,
                &p.text_primary,
                NSTextAlignment::Natural,
                true,
                true,
            );
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            self.press();
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn ax_press(&self) -> bool {
            self.press()
        }
    }
);

impl HistoryRowView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        entry_id: u64,
        meta: String,
        preview: String,
        ok: bool,
        selected: bool,
    ) -> Retained<Self> {
        let label = format!("{meta}. {preview}");
        let this = mtm.alloc::<Self>().set_ivars(HistoryRowIvars {
            entry_id,
            meta,
            preview,
            ok,
            selected: Cell::new(selected),
            hovered: Cell::new(false),
        });
        let v: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        install_hover_tracking(&v);
        ax_setup(&v, unsafe { NSAccessibilityButtonRole }, &label);
        v.setAccessibilitySelected(selected);
        v
    }

    fn press(&self) -> bool {
        let id = self.ivars().entry_id;
        HOME.with(|cell| {
            if let Some(state) = cell.borrow().as_ref() {
                select_history(state, Some(id));
            }
        });
        true
    }

    fn set_selected(&self, selected: bool) {
        if self.ivars().selected.replace(selected) != selected {
            self.setAccessibilitySelected(selected);
            self.setNeedsDisplay(true);
        }
    }
}

// Each day owns the full column, including the label and empty space above a
// short bar. Native tracking areas avoid polling the mouse or rebuilding the
// entire Studio page on each move.
struct ActivityDayIvars {
    index: usize,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ActivityDayIvars]
    struct ActivityDayView;

    impl ActivityDayView {
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.highlight(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.highlight(false);
        }

        #[unsafe(method(accessibilityPerformShowAlternateUI))]
        fn show_details(&self) -> bool {
            self.highlight(true)
        }

        #[unsafe(method(accessibilityPerformShowDefaultUI))]
        fn restore_today(&self) -> bool {
            self.highlight(false)
        }
    }
);

impl ActivityDayView {
    fn highlight(&self, active: bool) -> bool {
        let parent = unsafe { self.superview() };
        let Some(chart) = parent.and_then(|v| v.downcast::<WeeklyBarsView>().ok()) else { return false };
        let day = self.ivars().index;
        // AppKit can enter the next tracking area before exiting the old one.
        if active || chart.ivars().hover.get() == Some(day) {
            chart.set_hover(active.then_some(day));
        }
        true
    }
}

struct BarsIvars {
    stats: RefCell<WeeklyStats>,
    hover: Cell<Option<usize>>,
    columns: [Retained<ActivityDayView>; 7],
}

const ACTIVITY_HEADER: f64 = 46.0;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = BarsIvars]
    struct WeeklyBarsView;

    impl WeeklyBarsView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let size = self.bounds().size;
            let p = palette(is_dark_view(self));
            let stats = self.ivars().stats.borrow();
            let hover = self.ivars().hover.get();
            let day = hover.unwrap_or(6);
            let rect = |x, y, w, h| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
            let heading = NSFont::systemFontOfSize_weight(13.5, 0.3);
            let medium = NSFont::systemFontOfSize_weight(11.0, 0.23);
            let regular = NSFont::systemFontOfSize(11.0);
            draw_text("7-Day Activity", rect(4.0, size.height - 20.0, 119.0, 18.0), &heading,
                &p.text_primary, NSTextAlignment::Left, false, false);
            draw_text(&stats.date(day), rect(120.0, size.height - 20.0, size.width - 124.0, 16.0),
                &medium, &p.accent_text, NSTextAlignment::Right, false, true);
            draw_text(&stats.details(day), rect(4.0, size.height - 39.0, size.width - 8.0, 16.0),
                &regular, &p.text_secondary, NSTextAlignment::Left, false, true);

            let muted = p.text_tertiary.colorWithAlphaComponent(if p.dark { 0.60 } else { 0.39 });
            let track = p.accent_fill.colorWithAlphaComponent(if p.dark { 0.15 } else { 0.09 });
            for (i, column) in self.ivars().columns.iter().enumerate() {
                let frame = column.frame();
                let x = frame.origin.x;
                let w = frame.size.width;
                let active = day == i;
                if hover == Some(i) {
                    track.setFill();
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                        rect(x + 1.0, 0.0, w - 2.0, frame.size.height), 7.0, 7.0,
                    ).fill();
                }
                if stats.daily_words[i] > 0 {
                    let h = (stats.fraction(i) * (frame.size.height - 23.0)).max(3.0);
                    if active { p.accent_fill.setFill() } else { muted.setFill() }
                    let radius = (h * 0.5).min(4.5);
                    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                        rect(x + (w - 22.0) * 0.5, 18.0, 22.0, h), radius, radius,
                    ).fill();
                }
                draw_text(&stats.daily_labels[i], rect(x, 1.0, w, 15.0),
                    if active || i == 6 { &medium } else { &regular },
                    if active || i == 6 { &p.accent_text } else { &p.text_secondary },
                    NSTextAlignment::Center, false, false);
            }
        }
    }
);

impl WeeklyBarsView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let w = frame.size.width / 7.0;
        let columns = std::array::from_fn(|index| {
            let slot = NSRect::new(NSPoint::new(index as f64 * w, 0.0),
                NSSize::new(w, frame.size.height - ACTIVITY_HEADER));
            let this = mtm.alloc::<ActivityDayView>().set_ivars(ActivityDayIvars { index });
            let column: Retained<ActivityDayView> = unsafe { msg_send![super(this), initWithFrame: slot] };
            ax_setup(&column, unsafe { NSAccessibilityStaticTextRole }, "");
            install_hover_tracking(&column);
            column
        });
        let this = mtm.alloc::<Self>().set_ivars(BarsIvars {
            stats: RefCell::default(),
            hover: Cell::new(None),
            columns,
        });
        let chart: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        for column in &chart.ivars().columns {
            chart.addSubview(column);
        }
        chart
    }

    fn set_hover(&self, day: Option<usize>) {
        if self.ivars().hover.replace(day) != day {
            self.setNeedsDisplay(true);
        }
    }

    fn update(&self, stats: &WeeklyStats) {
        if *self.ivars().stats.borrow() == *stats { return; }
        for (i, column) in self.ivars().columns.iter().enumerate() {
            let label = format!("{}, {}", stats.date(i), stats.details(i));
            column.setAccessibilityLabel(Some(&NSString::from_str(&label)));
        }
        self.ivars().stats.borrow_mut().clone_from(stats);
        self.setNeedsDisplay(true);
    }
}

// ---------------------------------------------------------------------------
// Active Tray Icon Color Swatch Control
// ---------------------------------------------------------------------------

struct ColorSwatchIvars {
    index: usize,
    label: &'static str,
    rgb: Option<(u8, u8, u8)>,
    selected: Cell<bool>,
    hovered: Cell<bool>,
}

define_class!(
    #[unsafe(super(ControlView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ColorSwatchIvars]
    struct ColorSwatchView;

    impl ColorSwatchView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            let sel = self.ivars().selected.get();
            let hov = self.ivars().hovered.get();

            let bg = if sel {
                p.accent_fill.colorWithAlphaComponent(0.16)
            } else if hov {
                p.surface_hover.clone()
            } else {
                p.surface_inset.clone()
            };
            bg.setFill();
            let pill = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 8.0, 8.0);
            pill.fill();

            if sel {
                p.accent_fill.setStroke();
                pill.setLineWidth(1.5);
                pill.stroke();
            } else {
                p.hairline.setStroke();
                pill.setLineWidth(1.0);
                pill.stroke();
            }

            let dot_col = match self.ivars().rgb {
                Some((r, g, b)) => rgba(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, 1.0),
                None => {
                    let (r, g, b) = super::tray::system_accent_rgb();
                    rgba(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, 1.0)
                }
            };
            let dot_rect = NSRect::new(NSPoint::new(8.0, (b.size.height - 12.0) * 0.5), NSSize::new(12.0, 12.0));
            dot_col.setFill();
            let dot = NSBezierPath::bezierPathWithOvalInRect(dot_rect);
            dot.fill();
            p.hairline.setStroke();
            dot.setLineWidth(0.8);
            dot.stroke();

            let font = if sel {
                NSFont::systemFontOfSize_weight(11.5, 0.3)
            } else {
                NSFont::systemFontOfSize(11.5)
            };
            let tc = if sel { &p.accent_text } else { &p.text_primary };
            draw_text(
                self.ivars().label,
                NSRect::new(NSPoint::new(24.0, (b.size.height - 15.0) * 0.5), NSSize::new((b.size.width - 30.0).max(12.0), 16.0)),
                &font,
                tc,
                NSTextAlignment::Left,
                false,
                true,
            );
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _event: &NSEvent) {
            self.ivars().hovered.set(true);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            self.ivars().hovered.set(false);
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            if self.ivars().hovered.get() {
                self.press();
            }
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn ax_press(&self) -> bool {
            self.press()
        }
    }
);

impl ColorSwatchView {
    fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        index: usize,
        label: &'static str,
        rgb: Option<(u8, u8, u8)>,
    ) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ColorSwatchIvars {
            index,
            label,
            rgb,
            selected: Cell::new(false),
            hovered: Cell::new(false),
        });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        let opts = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::ActiveAlways
            | NSTrackingAreaOptions::InVisibleRect;
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::new(NSPoint::new(0.0, 0.0), frame.size),
                opts,
                Some(&view),
                None,
            )
        };
        view.addTrackingArea(&area);
        ax_setup(&view, unsafe { NSAccessibilityRadioButtonRole }, &format!("Active icon color: {label}"));
        ax_set_selected(&view, false);
        view
    }

    fn press(&self) -> bool {
        dispatch_pill_action(PillAction::SetIconColor(self.ivars().index));
        true
    }

    fn set_selected(&self, sel: bool) {
        if self.ivars().selected.replace(sel) != sel {
            ax_set_selected(self, sel);
            self.setNeedsDisplay(true);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecordTarget {
    None,
    PrimaryShortcut,
    CycleShortcut,
    ProfileShortcut,
}

// ---------------------------------------------------------------------------
// Action Dispatchers & Delegate
// ---------------------------------------------------------------------------

struct HomeTargetIvars {
    tx: Sender<Event>,
    // The window is kept alive after Close so drafts and scroll positions survive.
    closed: Cell<bool>,
    tab: Cell<usize>,
    smart_subtab: Cell<usize>,
    ai_subtab: Cell<usize>,
    hist_category: Cell<usize>,
    selected_history_id: Cell<Option<u64>>,
    // Pairs of stable id and index in the current immutable snapshot.
    filtered_rows: RefCell<Vec<(u64, usize)>>,
    history_row_views: RefCell<Vec<Retained<HistoryRowView>>>,
    history_key: RefCell<Option<HistoryListKey>>,
    // Fingerprints of the data each rebuilt list currently shows.
    recent_key: Cell<Option<u64>>,
    detail_key: Cell<Option<u64>>,
    activity_key: Cell<Option<u64>>,
    vocab_key: Cell<Option<u64>>,
    snippets_key: Cell<Option<u64>>,
    // A Remove was sent and its row is still on screen: indexes are stale until the refresh.
    vocab_removing: Cell<bool>,
    snippet_removing: Cell<bool>,
    /// API key draft sent with Save AI, kept until the save result arrives.
    ai_key_sent: RefCell<Option<String>>,
    ai_fields_loaded: Cell<bool>,
    ai_timeout_loaded: Cell<Option<u64>>,
    // Inline Profiles state
    prof_draft: RefCell<Option<TranslationConfig>>,
    prof_index: Cell<usize>,
    prof_dirty: Cell<bool>,
    prof_saving: RefCell<Option<(u64, TranslationConfig)>>,
    prof_revision: Cell<u64>,
    prof_status_ok: Cell<Option<bool>>,
    capture_revision: Cell<u64>,
    // Inline Settings state
    set_chord_loaded: RefCell<Option<String>>,
    /// Titles and devices of the rows in the microphone popup.
    mic_rows: RefCell<Vec<(String, Option<String>)>>,
    recording: Cell<RecordTarget>,
    ax_prompted: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HomeTargetIvars]
    struct HomeTarget;

    unsafe impl NSObjectProtocol for HomeTarget {}

    unsafe impl NSControlTextEditingDelegate for HomeTarget {
        #[unsafe(method(controlTextDidChange:))]
        fn control_text_did_change(&self, _notification: &NSNotification) {
            self.ivars().prof_dirty.set(true);
            self.invalidate_sample();
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    set_prof_status(state, "Unsaved changes — click Save Profiles to apply.", None);
                }
            });
        }
    }

    unsafe impl NSTextFieldDelegate for HomeTarget {}

    unsafe impl NSWindowDelegate for HomeTarget {
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, sender: &NSWindow) -> bool {
            self.ivars().closed.set(true);
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    state.weekly_bars.set_hover(None);
                    cancel_active_capture(state);
                }
            });
            sender.orderOut(None);
            false
        }
    }

    impl HomeTarget {
        #[unsafe(method(historyScrolled:))]
        fn history_scrolled(&self, _notification: &NSNotification) {
            if self.ivars().tab.get() == TAB_HISTORY && !self.ivars().closed.get() {
                with_open_window(update_visible_history);
            }
        }

        #[unsafe(method(onHistorySearch:))]
        fn on_history_search(&self, _sender: Option<&AnyObject>) {
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    LAST_VIEW.with(|v| rebuild_history_list(state, &v.borrow(), false));
                }
            });
        }

        #[unsafe(method(onLangModeChanged:))]
        fn on_lang_mode_changed(&self, sender: Option<&NSPopUpButton>) {
            let Some(pop) = sender else { return };
            let code = match pop.indexOfSelectedItem() {
                1 => "fa",
                2 => "en",
                3 => "ar",
                4 => "ru",
                5 => "zh-Hans",
                6 => "es",
                7 => "fr",
                8 => "de",
                9 => "tr",
                _ => "auto",
            };
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::SetLangMode(code.to_owned())));
        }

        #[unsafe(method(onDeliveryChanged:))]
        fn on_delivery_changed(&self, sender: Option<&NSPopUpButton>) {
            let mode = if sender.is_some_and(|p| p.indexOfSelectedItem() == 1) {
                DeliveryMode::ClipboardPaste
            } else {
                DeliveryMode::DirectType
            };
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::SetDeliveryMode(mode)));
        }

        #[unsafe(method(onThemeChanged:))]
        fn on_theme_changed(&self, sender: Option<&NSPopUpButton>) {
            let theme = match sender.map(|p| p.indexOfSelectedItem()).unwrap_or(0) {
                1 => ThemeMode::Light,
                2 => ThemeMode::Dark,
                _ => ThemeMode::System,
            };
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::SetTheme(theme)));
        }

        #[unsafe(method(onProfileSelected:))]
        fn on_profile_selected(&self, sender: Option<&NSPopUpButton>) {
            let Some(pop) = sender else { return };
            let idx = pop.indexOfSelectedItem().max(0) as usize;
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    read_profile_form(state);
                    show_profile_index(state, idx);
                    set_prof_status(state, "Test Sample uses the selected engine. Nothing is pasted or saved to history.", None);
                }
            });
        }

        #[unsafe(method(onShortcutPresetChanged:))]
        fn on_shortcut_preset_changed(&self, sender: Option<&NSPopUpButton>) {
            let Some(pop) = sender else { return };
            let idx = pop.indexOfSelectedItem();
            if idx <= 0 {
                return;
            }
            if let Some((_, cfg_str)) = SHORTCUT_PRESETS.get((idx - 1) as usize)
                && let Ok(chord) = Chord::parse(cfg_str)
            {
                HOME.with(|cell| {
                    if let Some(state) = cell.borrow().as_ref() {
                        state.set_chord_field.setStringValue(&NSString::from_str(&chord.describe()));
                        let hint = if *cfg_str == "fn" {
                            "Selected Fn — tip: set macOS Keyboard → Press 🌐 key to → Do Nothing, then click Apply."
                        } else {
                            "Preset selected — click Apply to activate."
                        };
                        state.set_chord_hint.setStringValue(&NSString::from_str(hint));
                        state.set_preset_pop.selectItemAtIndex(0);
                    }
                });
            }
        }

        #[unsafe(method(onMicChanged:))]
        fn on_mic_changed(&self, _sender: Option<&NSPopUpButton>) {
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    let _ = self.ivars().tx.send(Event::Cmd(Cmd::SetMicrophone(selected_microphone(state))));
                }
            });
        }
    }
);

impl HomeTarget {
    fn invalidate_sample(&self) -> u64 {
        let revision = self.ivars().prof_revision.get().wrapping_add(1);
        self.ivars().prof_revision.set(revision);
        revision
    }

    fn new(mtm: MainThreadMarker, tx: Sender<Event>) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(HomeTargetIvars {
            tx,
            closed: Cell::new(false),
            tab: Cell::new(0),
            smart_subtab: Cell::new(0),
            ai_subtab: Cell::new(0),
            hist_category: Cell::new(0),
            selected_history_id: Cell::new(None),
            filtered_rows: RefCell::new(Vec::new()),
            history_row_views: RefCell::new(Vec::new()),
            history_key: RefCell::new(None),
            recent_key: Cell::new(None),
            detail_key: Cell::new(None),
            activity_key: Cell::new(None),
            vocab_key: Cell::new(None),
            snippets_key: Cell::new(None),
            vocab_removing: Cell::new(false),
            snippet_removing: Cell::new(false),
            ai_key_sent: RefCell::new(None),
            ai_fields_loaded: Cell::new(false),
            ai_timeout_loaded: Cell::new(None),
            prof_draft: RefCell::new(None),
            prof_index: Cell::new(0),
            prof_dirty: Cell::new(false),
            prof_saving: RefCell::new(None),
            prof_revision: Cell::new(0),
            prof_status_ok: Cell::new(None),
            capture_revision: Cell::new(0),
            set_chord_loaded: RefCell::new(None),
            mic_rows: RefCell::new(Vec::new()),
            recording: Cell::new(RecordTarget::None),
            ax_prompted: Cell::new(false),
        });
        unsafe { msg_send![super(this), init] }
    }
}

fn dispatch_pill_action(action: PillAction) {
    HOME.with(|cell| {
        let guard = cell.borrow();
        let Some(s) = guard.as_ref() else { return };
        let tx = &s.target.ivars().tx;
        match action {
            PillAction::OpenOffline => { let _ = tx.send(Event::Cmd(Cmd::OpenOffline)); }
            PillAction::OpenSettings => {
                s.target.ivars().tab.set(TAB_SETTINGS);
                apply_tab(s, TAB_SETTINGS);
            }
            PillAction::RecheckPermissions => {
                refresh_inline_permissions(s);
                let _ = tx.send(Event::Cmd(Cmd::RecheckPermissions));
            }
            PillAction::CopyLast => {
                let _ = tx.send(Event::Cmd(Cmd::CopyLast));
            }
            PillAction::OpenHistory => {
                s.target.ivars().tab.set(TAB_HISTORY);
                apply_tab(s, TAB_HISTORY);
            }
            PillAction::OpenAi => {
                s.target.ivars().tab.set(TAB_AI);
                s.target.ivars().ai_subtab.set(0);
                apply_tab(s, TAB_AI);
                apply_ai_subtab(s, 0);
            }
            PillAction::ClearHistory => {
                s.target.ivars().selected_history_id.set(None);
                s.target.ivars().history_key.take();
                let _ = tx.send(Event::Cmd(Cmd::ClearHistory));
            }
            PillAction::CopySelectedHistory => {
                LAST_VIEW.with_borrow(|v| {
                    if let Some(e) = selected_history(s, v) {
                        let _ = tx.send(Event::Cmd(Cmd::CopyText(e.final_text.clone())));
                    }
                });
            }
            PillAction::DeleteSelectedHistory => {
                if let Some(id) = s.target.ivars().selected_history_id.get() {
                    let next = {
                        let mut ids = s.target.ivars().filtered_rows.borrow_mut();
                        let next = neighbour_id(&ids, id);
                        ids.retain(|&(item, _)| item != id);
                        next
                    };
                    s.target.ivars().history_key.take();
                    select_history(s, next);
                    let _ = tx.send(Event::Cmd(Cmd::DeleteHistory(id)));
                }
            }
            PillAction::AiPreset(idx) => {
                if let Some(preset) = AI_PRESETS.get(idx) {
                    s.ai_provider_pop.selectItemAtIndex(match preset.provider {
                        AiProvider::OpenAiCompat => 0,
                        AiProvider::Ollama => 1,
                    });
                    s.ai_endpoint_field.setStringValue(&NSString::from_str(preset.base_url));
                    s.ai_key_field.setStringValue(&NSString::from_str(""));
                    s.ai_env_field.setStringValue(&NSString::from_str(""));
                    s.ai_model_field.setStringValue(&NSString::from_str(preset.model));
                    s.ai_test_lbl.setStringValue(&NSString::from_str(&format!(
                        "Loaded {} template — edit URL/Model or paste API key, then Test or Save.",
                        preset.label
                    )));
                    s.ai_test_lbl.setTextColor(Some(&NSColor::secondaryLabelColor()));
                }
            }
            PillAction::TestAi => {
                let cfg = match read_ai_form(s) {
                    Ok(cfg) => cfg,
                    Err(err) => {
                        let p = palette(is_dark_view(&s.console_card));
                        s.ai_test_lbl.setStringValue(&NSString::from_str(&format!("✕ {err}")));
                        s.ai_test_lbl.setTextColor(Some(&p.danger));
                        return;
                    }
                };
                let draft = s.ai_key_field.stringValue().to_string();
                let draft_api_key = if draft.trim().is_empty() { None } else { Some(draft) };
                let _ = tx.send(Event::Cmd(Cmd::TestAiPolish {
                    config: Box::new(cfg),
                    draft_api_key,
                }));
            }
            PillAction::SaveAi => {
                let cfg = match read_ai_form(s) {
                    Ok(cfg) => cfg,
                    Err(err) => {
                        let p = palette(is_dark_view(&s.console_card));
                        s.ai_test_lbl.setStringValue(&NSString::from_str(&format!("✕ {err}")));
                        s.ai_test_lbl.setTextColor(Some(&p.danger));
                        return;
                    }
                };
                let draft = s.ai_key_field.stringValue().to_string();
                let api_key_update = if draft.trim().is_empty() {
                    None
                } else {
                    // Cleared by `handle_save_result` once the save is confirmed.
                    *s.target.ivars().ai_key_sent.borrow_mut() = Some(draft.clone());
                    Some(draft)
                };
                LAST_VIEW.with(|view| view.borrow_mut().ai_polish = cfg.clone());
                let _ = tx.send(Event::Cmd(Cmd::SaveAiPolish {
                    config: Box::new(cfg),
                    api_key_update,
                    clear_api_key: false,
                }));
            }
            PillAction::ApplyAiTimeout => {
                let raw = s.ai_timeout_field.stringValue().to_string();
                match parse_timeout_secs(&raw) {
                    Ok(secs) => {
                        s.ai_timeout_field.setStringValue(&NSString::from_str(&secs.to_string()));
                        save_ai_behavior(s, Some(secs), false);
                    }
                    Err(err) => {
                        let p = palette(is_dark_view(&s.console_card));
                        s.ai_test_lbl.setStringValue(&NSString::from_str(&format!("✕ {err}")));
                        s.ai_test_lbl.setTextColor(Some(&p.danger));
                    }
                }
            }
            PillAction::ClearAiKey => {
                s.ai_key_field.setStringValue(&NSString::from_str(""));
                save_ai_behavior(s, None, true);
            }
            PillAction::ClearAiActivity => {
                let _ = tx.send(Event::Cmd(Cmd::ClearAiActivity));
            }
            PillAction::ApplySuggestedAiTimeout => {
                let suggested = LAST_VIEW.with(|v| v.borrow().ai_activity_stats.recommended_timeout_secs);
                if let Some(secs) = suggested {
                    save_ai_behavior(s, Some(secs.clamp(MIN_POLISH_TIMEOUT_SECS, MAX_POLISH_TIMEOUT_SECS)), false);
                }
            }
            PillAction::AddVocab => {
                let from = s.vocab_from_field.stringValue().to_string();
                let to = s.vocab_to_field.stringValue().to_string();
                if let Some(command) = SmartRule::Vocabulary.command(&from, &to) {
                    s.vocab_from_field.setStringValue(&NSString::from_str(""));
                    s.vocab_to_field.setStringValue(&NSString::from_str(""));
                    let _ = tx.send(Event::Cmd(command));
                }
            }
            PillAction::RemoveVocab(idx) => {
                if !s.target.ivars().vocab_removing.replace(true) {
                    let _ = tx.send(Event::Cmd(Cmd::RemoveVocab(idx)));
                }
            }
            PillAction::AddSnippet => {
                let trigger = s.snip_trigger_field.stringValue().to_string();
                let expansion = s.snip_expand_field.stringValue().to_string();
                if let Some(command) = SmartRule::Snippet.command(&trigger, &expansion) {
                    s.snip_trigger_field.setStringValue(&NSString::from_str(""));
                    s.snip_expand_field.setStringValue(&NSString::from_str(""));
                    let _ = tx.send(Event::Cmd(command));
                }
            }
            PillAction::RemoveSnippet(idx) => {
                if !s.target.ivars().snippet_removing.replace(true) {
                    let _ = tx.send(Event::Cmd(Cmd::RemoveSnippet(idx)));
                }
            }
            PillAction::DownloadPack(idx) => {
                if let Some(pack) = langs::PACKS.get(idx) {
                    let _ = tx.send(Event::Cmd(Cmd::DownloadPack(pack.file.to_owned())));
                }
            }
            PillAction::RemovePack(idx) => {
                if let Some(pack) = langs::PACKS.get(idx) {
                    let _ = tx.send(Event::Cmd(Cmd::RemovePack(pack.file.to_owned())));
                }
            }
            PillAction::CheckUpdates => {
                let _ = tx.send(Event::Cmd(Cmd::CheckUpdates));
            }
            PillAction::CheckModelUpdates => {
                let _ = tx.send(Event::Cmd(Cmd::CheckModelUpdates));
            }
            PillAction::UpdateModels => {
                let _ = tx.send(Event::Cmd(Cmd::UpdateModels));
            }
            PillAction::CopyRecent(idx) => {
                LAST_VIEW.with(|v| {
                    let view = v.borrow();
                    if let Some(entry) = view.history.iter().rev().nth(idx) {
                        let _ = tx.send(Event::Cmd(Cmd::CopyText(entry.final_text.clone())));
                    }
                });
            }
            PillAction::ProfMoveUp => move_selected_profile(s, -1),
            PillAction::ProfMoveDown => move_selected_profile(s, 1),
            PillAction::ProfAdd => add_new_profile(s),
            PillAction::ProfReset => reset_selected_profile(s),
            PillAction::ProfRecordCycle => start_inline_capture(s, RecordTarget::CycleShortcut),
            PillAction::ProfRecordDirect => start_inline_capture(s, RecordTarget::ProfileShortcut),
            PillAction::ProfClearDirect => {
                s.target.invalidate_sample();
                s.prof_shortcut_field.setStringValue(&NSString::from_str(""));
                s.target.ivars().prof_dirty.set(true);
                read_profile_form(s);
                set_prof_status(s, "Direct shortcut cleared. Click Save Profiles to apply.", None);
            }
            PillAction::ProfTest => test_selected_profile(s),
            PillAction::ProfSave => save_profiles_form(s),
            PillAction::SetRecordShortcut => start_inline_capture(s, RecordTarget::PrimaryShortcut),
            PillAction::SetApplyShortcut => apply_shortcut_and_mic(s),
            PillAction::SetGrantMic => {
                let tx_c = tx.clone();
                match permissions::microphone_status() {
                    MicStatus::NotDetermined => {
                        permissions::request_microphone(move |_| {
                            let _ = tx_c.send(Event::Cmd(Cmd::RecheckPermissions));
                        });
                    }
                    MicStatus::Authorized => {
                        let _ = tx_c.send(Event::Cmd(Cmd::RecheckPermissions));
                    }
                    MicStatus::Denied | MicStatus::Restricted => {
                        permissions::open_microphone_settings();
                    }
                }
            }
            PillAction::SetGrantAx => {
                if !permissions::accessibility_trusted(false) {
                    if !s.target.ivars().ax_prompted.replace(true) {
                        let _ = permissions::accessibility_trusted(true);
                    } else {
                        permissions::open_accessibility_settings();
                    }
                }
                let _ = tx.send(Event::Cmd(Cmd::RecheckPermissions));
            }
            PillAction::StatusBadgePermissions => {
                s.target.ivars().tab.set(TAB_SETTINGS);
                apply_tab(s, TAB_SETTINGS);
                if !permissions::accessibility_trusted(false) {
                    permissions::open_accessibility_settings();
                } else {
                    let tx_c = tx.clone();
                    match permissions::microphone_status() {
                        MicStatus::NotDetermined => {
                            permissions::request_microphone(move |_| {
                                let _ = tx_c.send(Event::Cmd(Cmd::RecheckPermissions));
                            });
                        }
                        MicStatus::Denied | MicStatus::Restricted => {
                            permissions::open_microphone_settings();
                        }
                        MicStatus::Authorized => {}
                    }
                }
                let _ = tx.send(Event::Cmd(Cmd::RecheckPermissions));
            }
            PillAction::SetIconColor(idx) => {
                if let Some((_, val, _)) = config::ACTIVE_ICON_PRESETS.get(idx) {
                    let _ = tx.send(Event::Cmd(Cmd::SetActiveIconColor((*val).to_owned())));
                }
            }
        }
    });
}

fn dispatch_seg_action(action: SegAction, idx: usize) {
    HOME.with(|cell| {
        let guard = cell.borrow();
        let Some(s) = guard.as_ref() else { return };
        let tx = &s.target.ivars().tx;
        match action {
            SegAction::QuickStyle => {
                let _ = tx.send(Event::Cmd(Cmd::SetAppStyle {
                    category: AppCategory::Other,
                    style: WritingStyle::from_index(idx),
                }));
            }
            SegAction::SmartSubtab => {
                s.target.ivars().smart_subtab.set(idx);
                apply_smart_subtab(s, idx);
            }
            SegAction::AiSubtab => {
                s.target.ivars().ai_subtab.set(idx);
                apply_ai_subtab(s, idx);
            }
            SegAction::ProfileEngine => {
                s.target.invalidate_sample();
                s.target.ivars().prof_dirty.set(true);
                read_profile_form(s);
                set_profile_engine(s, idx == 1);
                set_prof_status(s, "Unsaved changes — click Save Profiles to apply.", None);
            }
            SegAction::CategoryStyle(cat_idx) => {
                if let Some(&category) = AppCategory::ALL.get(cat_idx) {
                    let _ = tx.send(Event::Cmd(Cmd::SetAppStyle {
                        category,
                        style: WritingStyle::from_index(idx),
                    }));
                }
            }
            SegAction::HistoryFilter => {
                s.target.ivars().hist_category.set(idx);
                LAST_VIEW.with(|v| rebuild_history_list(s, &v.borrow(), false));
            }
        }
    });
}

fn dispatch_switch_action(action: SwitchAction, on: bool) {
    HOME.with(|cell| {
        let guard = cell.borrow();
        let Some(s) = guard.as_ref() else { return };
        let tx = &s.target.ivars().tx;
        match action {
            SwitchAction::HandsFree => {
                let _ = tx.send(Event::Cmd(Cmd::SetHandsFree(on)));
            }
            SwitchAction::LivePreview => {
                let _ = tx.send(Event::Cmd(Cmd::ToggleLive));
            }
            SwitchAction::Latinize => {
                let _ = tx.send(Event::Cmd(Cmd::SetLatinize(on)));
            }
            SwitchAction::SoundCues => {
                let _ = tx.send(Event::Cmd(Cmd::SetSoundCues(on)));
            }
            SwitchAction::Autostart => {
                let _ = tx.send(Event::Cmd(Cmd::ToggleAutostart));
            }
            SwitchAction::HistoryPersist | SwitchAction::HistoryRaw => {
                let enabled = s.hist_enable_sw.is_on();
                let store_raw = s.hist_raw_sw.is_on();
                let retention_days = LAST_VIEW.with(|v| v.borrow().retention_days);
                let _ = tx.send(Event::Cmd(Cmd::SetHistoryPolicy {
                    enabled,
                    store_raw,
                    retention_days,
                }));
            }
            SwitchAction::AiEnable | SwitchAction::AiClean => save_ai_behavior(s, None, false),
            SwitchAction::VocabPack(idx) => {
                if let Some(pack) = VOCAB_PACKS.get(idx) {
                    let _ = tx.send(Event::Cmd(Cmd::ToggleVocabPack(pack.id.to_owned())));
                }
            }
            SwitchAction::ProfEnable
            | SwitchAction::ProfRemember
            | SwitchAction::ProfActive
            | SwitchAction::ProfInCycle => {
                s.target.invalidate_sample();
                s.target.ivars().prof_dirty.set(true);
                read_profile_form(s);
                update_prof_badge_and_list(s);
                set_prof_status(s, "Unsaved changes — click Save Profiles to apply.", None);
            }
        }
    });
}

/// Save the polish switches (and optionally the timeout) without the connection drafts.
/// The result is also written to `LAST_VIEW`, so a second edit made before the next
/// refresh builds on this one instead of reverting it.
fn save_ai_behavior(s: &HomeState, timeout_secs: Option<u64>, clear_api_key: bool) {
    let cfg = LAST_VIEW.with(|view| {
        let cfg = &mut view.borrow_mut().ai_polish;
        cfg.enabled = s.ai_enable_sw.is_on();
        cfg.enhance_clean = s.ai_clean_sw.is_on();
        if let Some(secs) = timeout_secs {
            cfg.timeout_secs = secs;
        }
        cfg.clone()
    });
    let _ = s.target.ivars().tx.send(Event::Cmd(Cmd::SaveAiPolish {
        config: Box::new(cfg),
        api_key_update: None,
        clear_api_key,
    }));
}

fn ai_form_provider(s: &HomeState) -> AiProvider {
    if s.ai_provider_pop.indexOfSelectedItem() == 1 {
        AiProvider::Ollama
    } else {
        AiProvider::OpenAiCompat
    }
}

/// Whether the visible connection fields differ from what is saved.
fn ai_connection_pending(s: &HomeState, saved: &AiPolishConfig) -> bool {
    connection_differs(
        saved,
        ai_form_provider(s),
        &s.ai_endpoint_field.stringValue().to_string(),
        &s.ai_model_field.stringValue().to_string(),
        &s.ai_env_field.stringValue().to_string(),
        &s.ai_key_field.stringValue().to_string(),
    )
}

fn connection_differs(
    saved: &AiPolishConfig,
    provider: AiProvider,
    endpoint: &str,
    model: &str,
    key_env: &str,
    key_draft: &str,
) -> bool {
    provider != saved.provider
        || endpoint.trim() != saved.endpoint.trim()
        || model.trim() != saved.model.trim()
        || key_env.trim() != saved.api_key_env.trim()
        || !key_draft.trim().is_empty()
}

const AI_EDITS_PENDING: &str = "Connection edits not saved yet — click Save AI Settings.";

/// Never show a "saved" message while the connection fields still hold unsaved edits.
fn ai_status_line(status: &str, edits_pending: bool) -> &str {
    let saved = status.starts_with("✓ Saved") || status.starts_with("✓ AI Polish settings saved");
    if saved && edits_pending { AI_EDITS_PENDING } else { status }
}

/// Outcome of a Save AI that carried an API key, read from the refresh that follows it.
/// `None` means this refresh was caused by something else.
fn key_save_outcome(status: &str, detail: &str, ai_status: Option<&str>) -> Option<bool> {
    if status == "Not saved" {
        Some(false)
    } else if detail == "AI Polish settings saved" && ai_status.is_some_and(|s| s.starts_with("✓ Saved with API key")) {
        Some(true)
    } else {
        None
    }
}

/// `Some(true)` for success messages, `Some(false)` for errors, `None` for plain text.
fn message_ok(text: &str) -> Option<bool> {
    if text.starts_with('✓') {
        Some(true)
    } else if text.starts_with('✕') || text.starts_with("Error") {
        Some(false)
    } else {
        None
    }
}

fn read_ai_form(s: &HomeState) -> Result<AiPolishConfig, String> {
    let enabled = s.ai_enable_sw.is_on();
    let enhance_clean = s.ai_clean_sw.is_on();
    let provider = ai_form_provider(s);
    let endpoint = s.ai_endpoint_field.stringValue().to_string().trim().to_owned();
    let model = s.ai_model_field.stringValue().to_string().trim().to_owned();
    let api_key_env = s.ai_env_field.stringValue().to_string().trim().to_owned();
    let raw_timeout = s.ai_timeout_field.stringValue().to_string();
    let timeout_secs = if raw_timeout.trim().is_empty() {
        LAST_VIEW.with(|view| view.borrow().ai_polish.effective_timeout_secs())
    } else {
        parse_timeout_secs(&raw_timeout)?
    };
    s.ai_timeout_field
        .setStringValue(&NSString::from_str(&timeout_secs.to_string()));
    let mut draft = AiPolishConfig {
        enabled,
        provider,
        endpoint,
        model,
        api_key_env,
        enhance_clean,
        timeout_secs,
    };
    LAST_VIEW.with(|view| draft.discard_inherited_env(&view.borrow().ai_polish));
    if draft.api_key_env.is_empty() {
        s.ai_env_field.setStringValue(&NSString::from_str(""));
    }
    Ok(draft)
}

// ---------------------------------------------------------------------------
// Window State & Helpers
// ---------------------------------------------------------------------------

struct PackRowWidgets {
    file: &'static str,
    status_label: Retained<NSTextField>,
    download_btn: Retained<PillButtonView>,
    remove_btn: Retained<PillButtonView>,
}

pub(super) fn progress_text(got: u64, total: u64) -> String {
    if total == 0 {
        format!("{:.1} MB", got as f64 / (1024.0 * 1024.0))
    } else {
        format!("{}%", (u128::from(got) * 100 / u128::from(total)).min(100))
    }
}

impl PackRowWidgets {
    fn show_progress(&self, got: u64, total: u64) {
        let label = format!("Downloading {}", progress_text(got, total));
        self.status_label.setStringValue(&NSString::from_str(&label));
    }
}

struct HomeState {
    window: Retained<NSWindow>,
    target: Retained<HomeTarget>,
    nav_items: Vec<Retained<TopNavItemView>>,
    status_badge: Retained<StatusBadgeView>,
    accent_labels: Vec<Retained<NSTextField>>,
    panes: Vec<Retained<FlippedView>>,

    // Studio pane widgets (all positioned exclusively by `layout_studio`)
    perm_banner: Retained<SurfaceCardView>,
    perm_label: Retained<NSTextField>,
    console_card: Retained<SurfaceCardView>,
    keycap_strip: Retained<KeycapStripView>,
    console_detail_lbl: Retained<NSTextField>,
    console_copy_btn: Retained<PillButtonView>,
    console_cfg_btn: Retained<PillButtonView>,
    console_hf_sw: Retained<ToggleSwitchView>,
    console_live_sw: Retained<ToggleSwitchView>,
    console_lat_sw: Retained<ToggleSwitchView>,
    console_snd_sw: Retained<ToggleSwitchView>,
    kpi_cards: Vec<Retained<SurfaceCardView>>,
    stat_words_lbl: Retained<NSTextField>,
    stat_dicts_lbl: Retained<NSTextField>,
    stat_wpm_lbl: Retained<NSTextField>,
    activity_card: Retained<SurfaceCardView>,
    weekly_bars: Retained<WeeklyBarsView>,
    quick_style_seg: Retained<SegmentedPillView>,
    studio_ai_btn: Retained<PillButtonView>,
    recent_card: Retained<SurfaceCardView>,
    recent_empty_lbl: Retained<NSTextField>,
    recent_scroll: Retained<NSScrollView>,

    // History pane
    hist_summary: Retained<NSTextField>,
    hist_enable_sw: Retained<ToggleSwitchView>,
    hist_raw_sw: Retained<ToggleSwitchView>,
    hist_search_field: Retained<NSTextField>,
    hist_scroll: Retained<NSScrollView>,
    hist_detail_meta: Retained<NSTextField>,
    hist_detail_text: Retained<NSTextField>,
    hist_detail_scroll: Retained<NSScrollView>,
    hist_detail_note: Retained<NSTextField>,

    // Smart Text subpanes
    smart_subpanes: Vec<Retained<FlippedView>>,
    style_segs: Vec<Retained<SegmentedPillView>>,
    styles_ai_summary: Retained<NSTextField>,
    latinize_sw: Retained<ToggleSwitchView>,
    pack_sws: Vec<Retained<ToggleSwitchView>>,
    vocab_packs_note: Retained<NSTextField>,
    vocab_from_field: Retained<NSTextField>,
    vocab_to_field: Retained<NSTextField>,
    vocab_scroll: Retained<NSScrollView>,
    snip_trigger_field: Retained<NSTextField>,
    snip_expand_field: Retained<NSTextField>,
    snip_scroll: Retained<NSScrollView>,

    // AI & Translate pane (3 subtabs: Provider & Polish | Translation | Activity)
    ai_sub_seg: Retained<SegmentedPillView>,
    ai_subpanes: Vec<Retained<FlippedView>>,
    ai_status_badge: Retained<StatusBadgeView>,
    ai_enable_sw: Retained<ToggleSwitchView>,
    ai_clean_sw: Retained<ToggleSwitchView>,
    ai_latinize_sw: Retained<ToggleSwitchView>,
    ai_timeout_field: Retained<NSTextField>,
    ai_provider_pop: Retained<NSPopUpButton>,
    ai_endpoint_field: Retained<NSTextField>,
    ai_model_field: Retained<NSTextField>,
    ai_key_field: Retained<NSSecureTextField>,
    ai_key_badge: Retained<NSTextField>,
    ai_clear_key_btn: Retained<PillButtonView>,
    ai_env_field: Retained<NSTextField>,
    ai_test_lbl: Retained<NSTextField>,

    // Activity subpane (inside AI & Translate)
    act_avg_val: Retained<NSTextField>,
    act_avg_sub: Retained<NSTextField>,
    act_rate_val: Retained<NSTextField>,
    act_rate_sub: Retained<NSTextField>,
    act_fail_val: Retained<NSTextField>,
    act_fail_sub: Retained<NSTextField>,
    act_to_val: Retained<NSTextField>,
    act_to_sub: Retained<NSTextField>,
    act_apply_to_btn: Retained<PillButtonView>,
    act_clear_btn: Retained<PillButtonView>,
    act_scroll: Retained<NSScrollView>,

    // Translation subpane (inside AI & Translate)
    prof_intro_lbl: Retained<NSTextField>,
    prof_enable_sw: Retained<ToggleSwitchView>,
    prof_remember_sw: Retained<ToggleSwitchView>,
    prof_cycle_field: Retained<NSTextField>,
    prof_record_cycle_btn: Retained<PillButtonView>,
    prof_timeout_field: Retained<NSTextField>,
    prof_provider_lbl: Retained<NSTextField>,
    prof_select_pop: Retained<NSPopUpButton>,
    prof_reset_btn: Retained<PillButtonView>,
    prof_guide_tip: Retained<NSTextField>,
    prof_badge_lbl: Retained<NSTextField>,
    prof_active_sw: Retained<ToggleSwitchView>,
    prof_in_cycle_sw: Retained<ToggleSwitchView>,
    prof_name_field: Retained<NSTextField>,
    prof_target_field: Retained<NSTextField>,
    prof_shortcut_field: Retained<NSTextField>,
    prof_record_direct_btn: Retained<PillButtonView>,
    prof_engine: Retained<SegmentedPillView>,
    prof_timeout_lbl: Retained<NSTextField>,
    prof_instr_lbl: Retained<NSTextField>,
    prof_offline_hint: Retained<NSTextField>,
    prof_instr_field: Retained<NSTextField>,
    prof_status_lbl: Retained<NSTextField>,

    // Languages pane
    lang_mode_pop: Retained<NSPopUpButton>,
    pack_rows: Vec<PackRowWidgets>,

    // Settings pane (inline — shortcut, mic, permissions, tray color, behavior)
    set_chord_field: Retained<NSTextField>,
    set_record_btn: Retained<PillButtonView>,
    set_preset_pop: Retained<NSPopUpButton>,
    set_mic_pop: Retained<NSPopUpButton>,
    set_chord_hint: Retained<NSTextField>,
    set_mic_perm_lbl: Retained<NSTextField>,
    set_mic_ok_lbl: Retained<NSTextField>,
    set_grant_mic_btn: Retained<PillButtonView>,
    set_ax_perm_lbl: Retained<NSTextField>,
    set_ax_ok_lbl: Retained<NSTextField>,
    set_grant_ax_btn: Retained<PillButtonView>,
    set_recheck_btn: Retained<PillButtonView>,
    set_hands_free_sw: Retained<ToggleSwitchView>,
    set_delivery_pop: Retained<NSPopUpButton>,
    set_sound_sw: Retained<ToggleSwitchView>,
    set_theme_pop: Retained<NSPopUpButton>,
    set_color_swatches: Vec<Retained<ColorSwatchView>>,
    set_live_sw: Retained<ToggleSwitchView>,
    set_autostart_sw: Retained<ToggleSwitchView>,
    set_update_lbl: Retained<NSTextField>,
    set_model_check_btn: Retained<PillButtonView>,
    set_model_update_btn: Retained<PillButtonView>,
    set_model_update_lbl: Retained<NSTextField>,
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
    weight: f64,
    color: &NSColor,
) -> Retained<NSTextField> {
    let f = NSTextField::initWithFrame(mtm.alloc(), frame);
    f.setStringValue(&NSString::from_str(text));
    f.setEditable(false);
    f.setSelectable(false);
    f.setBezeled(false);
    f.setDrawsBackground(false);
    let font = NSFont::systemFontOfSize_weight(size, weight);
    f.setFont(Some(&font));
    f.setTextColor(Some(color));
    f
}

fn make_metric_label(mtm: MainThreadMarker, frame: NSRect, text: &str) -> Retained<NSTextField> {
    let f = NSTextField::initWithFrame(mtm.alloc(), frame);
    f.setStringValue(&NSString::from_str(text));
    f.setEditable(false);
    f.setSelectable(false);
    f.setBezeled(false);
    f.setDrawsBackground(false);
    let font = NSFont::monospacedDigitSystemFontOfSize_weight(26.0, 0.3);
    f.setFont(Some(&font));
    f.setTextColor(Some(&NSColor::labelColor()));
    f
}

fn make_scroll(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSScrollView> {
    let s = NSScrollView::initWithFrame(mtm.alloc(), frame);
    s.setHasVerticalScroller(true);
    s.setAutohidesScrollers(true);
    s.setScrollerStyle(NSScrollerStyle::Overlay);
    s.setDrawsBackground(false);
    s
}

fn add_switch_row(
    mtm: MainThreadMarker,
    parent: &NSView,
    x: f64,
    y: f64,
    w: f64,
    title: &str,
    action: SwitchAction,
) -> Retained<ToggleSwitchView> {
    let lbl = make_label(
        mtm,
        NSRect::new(NSPoint::new(x, y + 1.0), NSSize::new(w - 48.0, 20.0)),
        title,
        13.0,
        0.0,
        &NSColor::labelColor(),
    );
    let sw = ToggleSwitchView::new(mtm, x + w - 36.0, y, title, action);
    parent.addSubview(&lbl);
    parent.addSubview(&sw);
    sw
}

// ---------------------------------------------------------------------------
// Single-Source-of-Truth Studio Layout (flipped top-down coordinates!)
// ---------------------------------------------------------------------------

fn layout_studio(state: &HomeState, has_banner: bool) {
    let top_y = if has_banner { 48.0 } else { 0.0 };
    let body_h = CONTENT_H - top_y;
    let left_w = 352.0;
    let gap = 16.0;
    let right_x = left_w + gap;
    let right_w = CONTENT_W - right_x; // 552

    state.perm_banner.setHidden(!has_banner);
    state
        .perm_banner
        .setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(CONTENT_W, 38.0)));

    // Left Console card (top-down children stay anchored to y = 18..430; bottom buttons sit at body_h - 48)
    state
        .console_card
        .setFrame(NSRect::new(NSPoint::new(0.0, top_y), NSSize::new(left_w, body_h)));
    let btn_y = (body_h - 46.0).max(400.0);
    let btn_w = (left_w - 32.0 - 10.0) * 0.5;
    state
        .console_copy_btn
        .setFrame(NSRect::new(NSPoint::new(16.0, btn_y), NSSize::new(btn_w, 30.0)));
    state
        .console_cfg_btn
        .setFrame(NSRect::new(NSPoint::new(16.0 + btn_w + 10.0, btn_y), NSSize::new(btn_w, 30.0)));

    // Right column: KPIs (h=82), Activity+Style (h=168), Recent (remainder)
    let kpi_h = 82.0;
    let kpi_gap = 12.0;
    let kpi_w = (right_w - kpi_gap * 2.0) / 3.0;
    for (i, card) in state.kpi_cards.iter().enumerate() {
        let x = right_x + (i as f64) * (kpi_w + kpi_gap);
        card.setFrame(NSRect::new(NSPoint::new(x, top_y), NSSize::new(kpi_w, kpi_h)));
    }

    let act_y = top_y + kpi_h + 12.0;
    let act_h = 168.0;
    state
        .activity_card
        .setFrame(NSRect::new(NSPoint::new(right_x, act_y), NSSize::new(right_w, act_h)));

    let rec_y = act_y + act_h + 12.0;
    let rec_h = (CONTENT_H - rec_y).max(160.0);
    state
        .recent_card
        .setFrame(NSRect::new(NSPoint::new(right_x, rec_y), NSSize::new(right_w, rec_h)));
    state.recent_scroll.setFrame(NSRect::new(
        NSPoint::new(12.0, 48.0),
        NSSize::new(right_w - 24.0, (rec_h - 58.0).max(60.0)),
    ));
    state.recent_empty_lbl.setFrame(NSRect::new(
        NSPoint::new(24.0, 48.0 + ((rec_h - 58.0) - 38.0) * 0.5),
        NSSize::new(right_w - 48.0, 38.0),
    ));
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
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::FullSizeContentView;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc(),
                rect,
                mask,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str(""));
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setTitlebarAppearsTransparent(true);
        window.setMovableByWindowBackground(true);
        window.setAutorecalculatesKeyViewLoop(true);
        unsafe { window.setReleasedWhenClosed(false) };
        window.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*target)));
        window.center();

        let root = CanvasView::new(mtm, rect);
        let primary = NSColor::labelColor();
        let muted = NSColor::secondaryLabelColor();
        let accent = rgba(0.043, 0.486, 0.447, 1.0); // #0B7C72 AA-safe overline (updated dynamically in apply_view)
        let warn_txt = rgba(0.604, 0.306, 0.024, 1.0);
        let mut accent_labels: Vec<Retained<NSTextField>> = Vec::new();

        // ===================================================================
        // UNIFIED SINGLE STUDIO HEADER (traffic lights left, brand at x=78)
        // ===================================================================
        let header = HeaderBarView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(WIN_W, HEADER_H)),
        );
        let brand_mark = BrandMarkView::new(
            mtm,
            NSRect::new(NSPoint::new(78.0, 14.0), NSSize::new(30.0, 30.0)),
        );
        header.addSubview(&brand_mark);
        header.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(116.0, 12.0), NSSize::new(82.0, 20.0)),
            "Walkie",
            15.0,
            0.35,
            &primary,
        ));
        header.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(116.0, 31.0), NSSize::new(82.0, 14.0)),
            concat!("v", env!("CARGO_PKG_VERSION")),
            10.5,
            0.0,
            &muted,
        ));

        let mut nav_items = Vec::with_capacity(TOP_TABS.len());
        let nav_start_x = 194.0;
        let nav_w = 94.0;
        let nav_gap = 2.0;
        for (i, title) in TOP_TABS.iter().enumerate() {
            let x = nav_start_x + (i as f64) * (nav_w + nav_gap);
            let item = TopNavItemView::new(
                mtm,
                NSRect::new(NSPoint::new(x, 0.0), NSSize::new(nav_w, HEADER_H)),
                i,
                title,
            );
            header.addSubview(&item);
            nav_items.push(item);
        }

        let status_badge = StatusBadgeView::new_clickable(
            mtm,
            NSRect::new(NSPoint::new(WIN_W - 186.0, 16.0), NSSize::new(168.0, 26.0)),
            PillAction::StatusBadgePermissions,
        );
        header.addSubview(&status_badge);
        root.addSubview(&header);

        let pane_rect = NSRect::new(NSPoint::new(PAD_X, CONTENT_Y), NSSize::new(CONTENT_W, CONTENT_H));
        let pw = CONTENT_W;
        let ph = CONTENT_H;

        // ===================================================================
        // PANE 0: STUDIO (ALL TOP-DOWN FLIPPED COORDINATES)
        // ===================================================================
        let p_studio = FlippedView::new(mtm, pane_rect);

        // Permission warning band (laid-out row, never overlaps)
        let perm_banner = SurfaceCardView::with_tone(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, 38.0)),
            CardTone::WarningBanner,
            10.0,
        );
        let perm_label = make_label(
            mtm,
            NSRect::new(NSPoint::new(28.0, 10.0), NSSize::new(pw - 246.0, 18.0)),
            "",
            12.0,
            0.25,
            &warn_txt,
        );
        let perm_fix = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 204.0, 5.0), NSSize::new(116.0, 28.0)),
            "Fix Permissions",
            ButtonKind::Ghost,
            PillAction::OpenSettings,
        );
        let perm_recheck = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 82.0, 5.0), NSSize::new(72.0, 28.0)),
            "Recheck",
            ButtonKind::Ghost,
            PillAction::RecheckPermissions,
        );
        perm_banner.addSubview(&perm_label);
        perm_banner.addSubview(&perm_fix);
        perm_banner.addSubview(&perm_recheck);
        perm_banner.setHidden(true);
        p_studio.addSubview(&perm_banner);

        let left_w = 352.0;
        let right_x = left_w + 16.0;
        let right_w = pw - right_x;

        // Left Console Card (top-down coordinates inside flipped SurfaceCardView!)
        let console_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(left_w, ph)),
        );
        console_card.set_hairlines(vec![228.0]);

        let overline_ptt = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 16.0), NSSize::new(left_w - 32.0, 16.0)),
            "PUSH-TO-TALK CONSOLE",
            10.5,
            0.35,
            &accent,
        );
        console_card.addSubview(&overline_ptt);
        accent_labels.push(overline_ptt);
        let keycap_strip = KeycapStripView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 42.0), NSSize::new(left_w - 32.0, 76.0)),
        );
        console_card.addSubview(&keycap_strip);

        let guide1 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 128.0), NSSize::new(left_w - 32.0, 20.0)),
            "Hold to dictate · Release to type",
            13.5,
            0.3,
            &primary,
        );
        guide1.setAlignment(NSTextAlignment::Center);
        let guide2 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 150.0), NSSize::new(left_w - 32.0, 18.0)),
            "Double-tap for Hands-Free · Esc cancels",
            11.5,
            0.0,
            &muted,
        );
        guide2.setAlignment(NSTextAlignment::Center);
        let console_detail_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 178.0), NSSize::new(left_w - 32.0, 38.0)),
            "Ready to dictate in Persian & English.",
            11.5,
            0.0,
            &muted,
        );
        console_detail_lbl.setAlignment(NSTextAlignment::Center);
        console_detail_lbl.setMaximumNumberOfLines(2);
        console_card.addSubview(&guide1);
        console_card.addSubview(&guide2);
        console_card.addSubview(&console_detail_lbl);

        let overline_quick = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 242.0), NSSize::new(left_w - 32.0, 16.0)),
            "QUICK CONTROLS",
            10.5,
            0.35,
            &accent,
        );
        console_card.addSubview(&overline_quick);
        accent_labels.push(overline_quick);
        let console_hf_sw = add_switch_row(
            mtm,
            &console_card,
            16.0,
            268.0,
            left_w - 32.0,
            "Double-tap Hands-Free lock",
            SwitchAction::HandsFree,
        );
        let console_live_sw = add_switch_row(
            mtm,
            &console_card,
            16.0,
            302.0,
            left_w - 32.0,
            "Live preview card while speaking",
            SwitchAction::LivePreview,
        );
        let console_lat_sw = add_switch_row(
            mtm,
            &console_card,
            16.0,
            336.0,
            left_w - 32.0,
            "English tech terms → Latin",
            SwitchAction::Latinize,
        );
        let console_snd_sw = add_switch_row(
            mtm,
            &console_card,
            16.0,
            370.0,
            left_w - 32.0,
            "Subtle sound cues",
            SwitchAction::SoundCues,
        );

        let console_copy_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, ph - 46.0), NSSize::new(155.0, 30.0)),
            "Copy Last",
            ButtonKind::Quiet,
            PillAction::CopyLast,
        );
        let console_cfg_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(181.0, ph - 46.0), NSSize::new(155.0, 30.0)),
            "Shortcut & Mic…",
            ButtonKind::Primary,
            PillAction::OpenSettings,
        );
        console_card.addSubview(&console_copy_btn);
        console_card.addSubview(&console_cfg_btn);
        p_studio.addSubview(&console_card);

        // Right Column Top: 3 Tabular KPI Cards
        let kpi_gap = 12.0;
        let kpi_w = (right_w - kpi_gap * 2.0) / 3.0;
        let mut kpi_cards = Vec::new();
        let stat_words_lbl = make_metric_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 34.0), NSSize::new(kpi_w - 32.0, 34.0)),
            "0",
        );
        let stat_dicts_lbl = make_metric_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 34.0), NSSize::new(kpi_w - 32.0, 34.0)),
            "0",
        );
        let stat_wpm_lbl = make_metric_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 34.0), NSSize::new(kpi_w - 32.0, 34.0)),
            "0",
        );
        for (i, (title, val)) in [
            ("WORDS (7 DAYS)", &stat_words_lbl),
            ("DICTATIONS", &stat_dicts_lbl),
            ("AVG PACE (WPM)", &stat_wpm_lbl),
        ]
        .into_iter()
        .enumerate()
        {
            let x = right_x + (i as f64) * (kpi_w + kpi_gap);
            let card = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(x, 0.0), NSSize::new(kpi_w, 82.0)),
            );
            card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(kpi_w - 32.0, 15.0)),
                title,
                10.5,
                0.3,
                &muted,
            ));
            card.addSubview(val);
            p_studio.addSubview(&card);
            kpi_cards.push(card);
        }

        // Right Column Mid: 7-Day Activity + Default Writing Style
        let activity_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(right_x, 94.0), NSSize::new(right_w, 168.0)),
        );
        let weekly_bars = WeeklyBarsView::new(
            mtm,
            NSRect::new(NSPoint::new(12.0, 12.0), NSSize::new(240.0, 144.0)),
        );
        activity_card.addSubview(&weekly_bars);

        let st_x = 272.0;
        let st_w = right_w - st_x - 16.0;
        activity_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(st_x, 14.0), NSSize::new(st_w, 18.0)),
            "Default Writing Style",
            13.5,
            0.3,
            &primary,
        ));
        let quick_style_seg = SegmentedPillView::new(
            mtm,
            NSRect::new(NSPoint::new(st_x, 42.0), NSSize::new(st_w, 32.0)),
            vec!["As spoken", "Clean", "Formal"],
            1,
            SegAction::QuickStyle,
        );
        activity_card.addSubview(&quick_style_seg);

        let st_hint = make_label(
            mtm,
            NSRect::new(NSPoint::new(st_x, 82.0), NSSize::new(st_w, 34.0)),
            "Clean fixes Persian ZWNJ & converts English tech terms offline.",
            11.5,
            0.0,
            &muted,
        );
        st_hint.setMaximumNumberOfLines(2);
        activity_card.addSubview(&st_hint);

        let studio_ai_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(st_x, 124.0), NSSize::new(st_w, 30.0)),
            "AI Polish: Off →",
            ButtonKind::Quiet,
            PillAction::OpenAi,
        );
        activity_card.addSubview(&studio_ai_btn);
        p_studio.addSubview(&activity_card);

        // Right Column Bottom: Recent Dictations (top-anchored header at y=14 — NEVER overflows!)
        let recent_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(right_x, 274.0), NSSize::new(right_w, 300.0)),
        );
        recent_card.set_hairlines(vec![44.0]);
        recent_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(220.0, 20.0)),
            "Recent Dictations",
            13.5,
            0.3,
            &primary,
        ));
        let open_hist_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(right_w - 134.0, 9.0), NSSize::new(124.0, 26.0)),
            "Open History →",
            ButtonKind::Ghost,
            PillAction::OpenHistory,
        );
        recent_card.addSubview(&open_hist_btn);

        let recent_empty_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(24.0, 130.0), NSSize::new(right_w - 48.0, 38.0)),
            "No dictations yet — hold your shortcut in any app and speak.",
            13.0,
            0.0,
            &muted,
        );
        recent_empty_lbl.setAlignment(NSTextAlignment::Center);
        recent_empty_lbl.setMaximumNumberOfLines(2);
        recent_card.addSubview(&recent_empty_lbl);

        let recent_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(12.0, 48.0), NSSize::new(right_w - 24.0, 240.0)),
        );
        recent_scroll.setHidden(true);
        recent_card.addSubview(&recent_scroll);
        p_studio.addSubview(&recent_card);

        // ===================================================================
        // PANE 1: HISTORY (FLIPPED TOP-DOWN)
        // ===================================================================
        let p_hist = FlippedView::new(mtm, pane_rect);
        p_hist.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(260.0, 28.0)),
            "Dictation History",
            21.0,
            0.35,
            &primary,
        ));
        p_hist.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 114.0, 0.0), NSSize::new(114.0, 28.0)),
            "Clear History",
            ButtonKind::DangerGhost,
            PillAction::ClearHistory,
        ));

        let hist_summary = make_label(
            mtm,
            NSRect::new(NSPoint::new(214.0, 7.0), NSSize::new(pw - 350.0, 19.0)),
            "",
            12.5,
            0.0,
            &muted,
        );
        p_hist.addSubview(&hist_summary);
        let hist_policy = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 38.0), NSSize::new(pw, 44.0)),
        );
        let hist_enable_sw = add_switch_row(
            mtm,
            &hist_policy,
            16.0,
            12.0,
            400.0,
            "Save history locally on this Mac (opt-in, stays offline)",
            SwitchAction::HistoryPersist,
        );
        let hist_raw_sw = add_switch_row(
            mtm,
            &hist_policy,
            456.0,
            12.0,
            340.0,
            "Also keep raw pre-polish text",
            SwitchAction::HistoryRaw,
        );
        p_hist.addSubview(&hist_policy);

        let hist_search_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 94.0), NSSize::new(270.0, 28.0)),
        );
        hist_search_field.setPlaceholderString(Some(&NSString::from_str("Search dictations…")));
        unsafe {
            hist_search_field.setTarget(Some(&target));
            hist_search_field.setAction(Some(sel!(onHistorySearch:)));
        }
        p_hist.addSubview(&hist_search_field);

        let hist_filter = SegmentedPillView::new(
            mtm,
            NSRect::new(NSPoint::new(282.0, 92.0), NSSize::new(pw - 282.0, 32.0)),
            vec!["All", "Email", "Chat", "Notes", "Code", "Term", "Other"],
            0,
            SegAction::HistoryFilter,
        );
        p_hist.addSubview(&hist_filter);

        let list_w = (pw - 16.0) * 0.50;
        let det_w = pw - 16.0 - list_w;
        let body_y = 136.0;
        let body_h = ph - body_y;

        let hist_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(0.0, body_y), NSSize::new(list_w, body_h)),
        );
        p_hist.addSubview(&hist_scroll);
        let clip = hist_scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        // Notifications are scoped to this clip view and delivered on the main thread.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &target, sel!(historyScrolled:), Some(NSViewBoundsDidChangeNotification), Some(&clip),
            );
        }

        let detail_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(list_w + 16.0, body_y), NSSize::new(det_w, body_h)),
        );
        detail_card.set_hairlines(vec![48.0, body_h - 54.0]);
        let hist_detail_meta = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(det_w - 32.0, 24.0)),
            "Select a dictation to inspect or copy.",
            12.0,
            0.25,
            &muted,
        );
        let hist_detail_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(16.0, 62.0), NSSize::new(det_w - 20.0, body_h - 170.0)),
        );
        // 12 pt narrower than the scroll view so the overlay scroller never covers Persian text.
        let hist_detail_text = make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(det_w - 32.0, body_h - 170.0)),
            "",
            14.5,
            0.0,
            &primary,
        );
        hist_detail_text.setMaximumNumberOfLines(0);
        hist_detail_text.setSelectable(true);
        hist_detail_scroll.setDocumentView(Some(&hist_detail_text));
        let hist_detail_note = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, body_h - 98.0), NSSize::new(det_w - 32.0, 34.0)),
            "",
            11.5,
            0.0,
            &muted,
        );
        hist_detail_note.setMaximumNumberOfLines(2);
        detail_card.addSubview(&hist_detail_meta);
        detail_card.addSubview(&hist_detail_scroll);
        detail_card.addSubview(&hist_detail_note);
        detail_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, body_h - 42.0), NSSize::new(det_w - 122.0, 30.0)),
            "Copy Text",
            ButtonKind::Primary,
            PillAction::CopySelectedHistory,
        ));
        detail_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(det_w - 96.0, body_h - 42.0), NSSize::new(80.0, 30.0)),
            "Delete",
            ButtonKind::DangerGhost,
            PillAction::DeleteSelectedHistory,
        ));
        p_hist.addSubview(&detail_card);
        p_hist.setHidden(true);

        // ===================================================================
        // PANE 2: SMART TEXT (SUB-TABS: STYLES | VOCABULARY | SNIPPETS)
        // ===================================================================
        let p_smart = FlippedView::new(mtm, pane_rect);
        p_smart.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(260.0, 28.0)),
            "Smart Text",
            21.0,
            0.35,
            &primary,
        ));
        let smart_seg = SegmentedPillView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 430.0, 0.0), NSSize::new(430.0, 32.0)),
            vec!["Per-App Styles", "Vocabulary & Packs", "Voice Snippets"],
            0,
            SegAction::SmartSubtab,
        );
        p_smart.addSubview(&smart_seg);

        let sub_rect = NSRect::new(NSPoint::new(0.0, 44.0), NSSize::new(pw, ph - 44.0));
        let sh = sub_rect.size.height;

        // Subpane 0: Per-App Styles (ONE clean grouped card with hairlines!)
        let sp_styles = FlippedView::new(mtm, sub_rect);
        sp_styles.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, 18.0)),
            "Walkie detects the app category. AI Polish is optional for Formal and Clean. As Spoken skips polishing.",
            12.0,
            0.0,
            &muted,
        ));

        let cat_w = (pw - 16.0) * 0.57;
        let ex_w = pw - 16.0 - cat_w;
        let cat_row_h = 66.0;
        let cat_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 28.0), NSSize::new(cat_w, cat_row_h * 6.0)),
        );
        cat_card.set_hairlines((1..6).map(|i| i as f64 * cat_row_h).collect());
        let mut style_segs = Vec::new();
        for (i, cat) in AppCategory::ALL.iter().enumerate() {
            let y = (i as f64) * cat_row_h;
            cat_card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(16.0, y + 12.0), NSSize::new(220.0, 18.0)),
                cat.label(),
                13.0,
                0.3,
                &primary,
            ));
            cat_card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(16.0, y + 34.0), NSSize::new(cat_w - 250.0, 18.0)),
                cat.subtitle(),
                11.0,
                0.0,
                &muted,
            ));
            let seg = SegmentedPillView::new(
                mtm,
                NSRect::new(NSPoint::new(cat_w - 224.0, y + 17.0), NSSize::new(208.0, 30.0)),
                vec!["As spoken", "Clean", "Formal"],
                1,
                SegAction::CategoryStyle(i),
            );
            cat_card.addSubview(&seg);
            style_segs.push(seg);
        }
        sp_styles.addSubview(&cat_card);

        let ex_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(cat_w + 16.0, 28.0), NSSize::new(ex_w, 260.0)),
        );
        ex_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(ex_w - 32.0, 18.0)),
            "Formatting Comparison",
            13.5,
            0.3,
            &primary,
        ));
        let ex_well = SurfaceCardView::with_tone(
            mtm,
            NSRect::new(NSPoint::new(14.0, 42.0), NSSize::new(ex_w - 28.0, 204.0)),
            CardTone::Inset,
            10.0,
        );
        let ex_body = make_label(
            mtm,
            NSRect::new(NSPoint::new(12.0, 10.0), NSSize::new(ex_w - 52.0, 184.0)),
            "",
            12.0,
            0.0,
            &primary,
        );
        ex_body.setMaximumNumberOfLines(0);
        set_bidi_label(
            &ex_body,
            "سلام می تونیم کد رو روی گیت هاب بذاریم\n\nClean (آفلاین):\nسلام، می‌تونیم کد رو روی GitHub بذاریم\n\nFormal (با AI اختیاری):\nسلام، آیا می‌توانیم کد را روی GitHub قرار دهیم؟",
            12.0,
        );
        ex_well.addSubview(&ex_body);
        ex_card.addSubview(&ex_well);
        sp_styles.addSubview(&ex_card);

        let ai_link_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(cat_w + 16.0, 302.0), NSSize::new(ex_w, 122.0)),
        );
        let overline_opt_ai = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(ex_w - 32.0, 16.0)),
            "OPTIONAL CUSTOM AI POLISH",
            10.5,
            0.35,
            &accent,
        );
        ai_link_card.addSubview(&overline_opt_ai);
        accent_labels.push(overline_opt_ai);
        let styles_ai_summary = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 36.0), NSSize::new(ex_w - 32.0, 38.0)),
            "Ordinary polish is off. Translation Profiles use their own switch.",
            11.5,
            0.0,
            &muted,
        );
        styles_ai_summary.setMaximumNumberOfLines(3);
        ai_link_card.addSubview(&styles_ai_summary);
        ai_link_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 80.0), NSSize::new(ex_w - 32.0, 30.0)),
            "Open AI & Translate →",
            ButtonKind::Quiet,
            PillAction::OpenAi,
        ));
        sp_styles.addSubview(&ai_link_card);

        // Subpane 1: Vocabulary & Packs
        let sp_vocab = FlippedView::new(mtm, sub_rect);
        let lat_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, 46.0)),
        );
        let latinize_sw = add_switch_row(
            mtm,
            &lat_card,
            16.0,
            13.0,
            pw - 32.0,
            "Convert English tech terms & proper nouns to Latin script (AI handles this when enabled; offline packs otherwise)",
            SwitchAction::Latinize,
        );
        sp_vocab.addSubview(&lat_card);

        let overline_packs = make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 60.0), NSSize::new(460.0, 16.0)),
            "BUILT-IN VOCABULARY PACKS (OFFLINE & AI FALLBACK)",
            10.5,
            0.35,
            &accent,
        );
        sp_vocab.addSubview(&overline_packs);
        accent_labels.push(overline_packs);
        let pack_col_w = (pw - 14.0) * 0.5;
        let mut pack_sws = Vec::new();
        for (i, pack) in VOCAB_PACKS.iter().enumerate() {
            let col = i % 2;
            let row = i / 2;
            let x = (col as f64) * (pack_col_w + 14.0);
            let y = 84.0 + (row as f64) * 68.0;
            let card = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(x, y), NSSize::new(pack_col_w, 58.0)),
            );
            card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(14.0, 10.0), NSSize::new(pack_col_w - 70.0, 18.0)),
                &format!("{} ({} terms)", pack.name, pack.entries.len()),
                12.5,
                0.3,
                &primary,
            ));
            card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(14.0, 31.0), NSSize::new(pack_col_w - 70.0, 16.0)),
                pack.description,
                11.0,
                0.0,
                &muted,
            ));
            let sw = ToggleSwitchView::new(mtm, pack_col_w - 50.0, 19.0, pack.name, SwitchAction::VocabPack(i));
            card.addSubview(&sw);
            sp_vocab.addSubview(&card);
            pack_sws.push(sw);
        }

        let vocab_packs_note = make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 215.0), NSSize::new(pw, 16.0)),
            "Running offline — enabled built-in packs above convert Persian-transcribed English terms locally.",
            11.0,
            0.0,
            &muted,
        );
        sp_vocab.addSubview(&vocab_packs_note);

        let overline_vocab = make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 242.0), NSSize::new(500.0, 16.0)),
            "CUSTOM VOCABULARY (CLEAN & FORMAL · OFFLINE AND BEFORE AI)",
            10.5,
            0.35,
            &accent,
        );
        sp_vocab.addSubview(&overline_vocab);
        accent_labels.push(overline_vocab);
        let vocab_from_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 264.0), NSSize::new(260.0, 28.0)),
        );
        vocab_from_field.setPlaceholderString(Some(&NSString::from_str("Spoken (e.g. واکی)")));
        let vocab_to_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(268.0, 264.0), NSSize::new(pw - 368.0, 28.0)),
        );
        vocab_to_field.setPlaceholderString(Some(&NSString::from_str("Write as (e.g. Walkie)")));
        sp_vocab.addSubview(&vocab_from_field);
        sp_vocab.addSubview(&vocab_to_field);
        sp_vocab.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 90.0, 263.0), NSSize::new(90.0, 30.0)),
            "Add",
            ButtonKind::Primary,
            PillAction::AddVocab,
        ));

        let vocab_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(0.0, 304.0), NSSize::new(pw, sh - 304.0)),
        );
        sp_vocab.addSubview(&vocab_scroll);
        sp_vocab.setHidden(true);

        // Subpane 2: Voice Snippets
        let sp_snip = FlippedView::new(mtm, sub_rect);
        sp_snip.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, 18.0)),
            "Say a short trigger phrase and Walkie expands it automatically (e.g. \"ایمیل من\" → your@email.com).",
            12.0,
            0.0,
            &muted,
        ));
        let snip_trigger_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 28.0), NSSize::new(260.0, 28.0)),
        );
        snip_trigger_field.setPlaceholderString(Some(&NSString::from_str("Trigger phrase…")));
        let snip_expand_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(268.0, 28.0), NSSize::new(pw - 368.0, 28.0)),
        );
        snip_expand_field.setPlaceholderString(Some(&NSString::from_str("Expanded text…")));
        sp_snip.addSubview(&snip_trigger_field);
        sp_snip.addSubview(&snip_expand_field);
        sp_snip.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 90.0, 27.0), NSSize::new(90.0, 30.0)),
            "Add",
            ButtonKind::Primary,
            PillAction::AddSnippet,
        ));

        let snip_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(0.0, 68.0), NSSize::new(pw, sh - 68.0)),
        );
        sp_snip.addSubview(&snip_scroll);
        sp_snip.setHidden(true);

        p_smart.addSubview(&sp_styles);
        p_smart.addSubview(&sp_vocab);
        p_smart.addSubview(&sp_snip);
        p_smart.setHidden(true);

        // ===================================================================
        // PANE 3: AI & TRANSLATE (UNIFIED TAB WITH 3 SUBTABS)
        // ===================================================================
        let p_ai = FlippedView::new(mtm, pane_rect);
        p_ai.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(196.0, 28.0)),
            "AI & Translate",
            21.0,
            0.35,
            &primary,
        ));
        let ai_sub_seg = SegmentedPillView::new(
            mtm,
            NSRect::new(NSPoint::new(204.0, 0.0), NSSize::new(378.0, 30.0)),
            vec!["Provider & Polish", "Translation", "Activity"],
            0,
            SegAction::AiSubtab,
        );
        p_ai.addSubview(&ai_sub_seg);
        let ai_status_badge = StatusBadgeView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 216.0, 2.0), NSSize::new(216.0, 26.0)),
        );
        p_ai.addSubview(&ai_status_badge);

        let ai_sub_h = ph - 38.0;
        let ai_sub_rect = NSRect::new(NSPoint::new(0.0, 38.0), NSSize::new(pw, ai_sub_h));

        // --- Subpane 0: Provider & Polish ---
        let sp_ai_polish = FlippedView::new(mtm, ai_sub_rect);
        sp_ai_polish.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, 18.0)),
            "AI Polish and AI profiles share a provider. Offline profiles use tinytranslate and need no API key.",
            12.0,
            0.0,
            &muted,
        ));

        // Card 1: Connection & Credentials
        let ai_conn = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 22.0), NSSize::new(pw, 314.0)),
        );
        let overline_conn = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 12.0), NSSize::new(320.0, 16.0)),
            "CONNECTION & CREDENTIALS",
            10.5,
            0.35,
            &accent,
        );
        ai_conn.addSubview(&overline_conn);
        accent_labels.push(overline_conn);

        ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 39.0), NSSize::new(112.0, 18.0)),
            "Quick presets",
            12.0,
            0.25,
            &muted,
        ));
        let preset_w = (pw - 144.0 - (AI_PRESETS.len() as f64 - 1.0) * 8.0) / AI_PRESETS.len() as f64;
        for (i, preset) in AI_PRESETS.iter().enumerate() {
            let x = 128.0 + (i as f64) * (preset_w + 8.0);
            ai_conn.addSubview(&PillButtonView::new(
                mtm,
                NSRect::new(NSPoint::new(x, 34.0), NSSize::new(preset_w, 26.0)),
                preset.label,
                ButtonKind::Quiet,
                PillAction::AiPreset(i),
            ));
        }

        ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 72.0), NSSize::new(112.0, 18.0)),
            "Connection",
            12.5,
            0.25,
            &primary,
        ));
        let ai_provider_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, 68.0), NSSize::new(pw - 144.0, 26.0)),
            false,
        );
        ai_provider_pop.addItemWithTitle(&NSString::from_str(AiProvider::OpenAiCompat.label()));
        ai_provider_pop.addItemWithTitle(&NSString::from_str(AiProvider::Ollama.label()));
        ai_conn.addSubview(&ai_provider_pop);

        ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 106.0), NSSize::new(112.0, 18.0)),
            "Base URL",
            12.5,
            0.25,
            &primary,
        ));
        let ai_endpoint_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, 102.0), NSSize::new(pw - 144.0, 26.0)),
        );
        ai_endpoint_field.setPlaceholderString(Some(&NSString::from_str(
            "https://api.openai.com/v1  or  https://your-custom-gateway.com/v1",
        )));
        ai_conn.addSubview(&ai_endpoint_field);
        ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(128.0, 131.0), NSSize::new(pw - 144.0, 15.0)),
            "Enter any OpenAI-compatible Base URL — /chat/completions is normalized automatically.",
            11.0,
            0.0,
            &muted,
        ));

        ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 156.0), NSSize::new(112.0, 18.0)),
            "Model",
            12.5,
            0.25,
            &primary,
        ));
        let ai_model_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, 152.0), NSSize::new(pw - 144.0, 26.0)),
        );
        ai_model_field.setPlaceholderString(Some(&NSString::from_str(
            "e.g. gpt-4o-mini, deepseek-chat, qwen2.5:3b, or custom model ID",
        )));
        ai_conn.addSubview(&ai_model_field);

        ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 190.0), NSSize::new(112.0, 18.0)),
            "API Key",
            12.5,
            0.25,
            &primary,
        ));
        let ai_key_field = NSSecureTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, 186.0), NSSize::new(pw - 252.0, 26.0)),
        );
        ai_key_field.setPlaceholderString(Some(&NSString::from_str(
            "Paste API key (leave empty to keep existing saved key)",
        )));
        let ai_clear_key_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 114.0, 185.0), NSSize::new(98.0, 28.0)),
            "Clear Key",
            ButtonKind::DangerGhost,
            PillAction::ClearAiKey,
        );
        let ai_key_badge = make_label(
            mtm,
            NSRect::new(NSPoint::new(128.0, 216.0), NSSize::new(pw - 144.0, 15.0)),
            "No API key saved yet (optional for local Ollama).",
            11.0,
            0.0,
            &muted,
        );
        ai_conn.addSubview(&ai_key_field);
        ai_conn.addSubview(&ai_clear_key_btn);
        ai_conn.addSubview(&ai_key_badge);

        ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 242.0), NSSize::new(112.0, 18.0)),
            "Env fallback",
            12.0,
            0.0,
            &muted,
        ));
        let ai_env_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, 238.0), NSSize::new(pw - 144.0, 24.0)),
        );
        ai_env_field.setPlaceholderString(Some(&NSString::from_str(
            "Optional environment variable name (e.g. OPENAI_API_KEY)",
        )));
        ai_conn.addSubview(&ai_env_field);

        ai_conn.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 272.0), NSSize::new(144.0, 30.0)),
            "Test Connection",
            ButtonKind::Quiet,
            PillAction::TestAi,
        ));
        ai_conn.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(170.0, 272.0), NSSize::new(148.0, 30.0)),
            "Save AI Settings",
            ButtonKind::Primary,
            PillAction::SaveAi,
        ));
        let ai_test_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(330.0, 272.0), NSSize::new(pw - 346.0, 32.0)),
            "Click Test Connection to verify your Base URL, model, and key.",
            11.5,
            0.0,
            &muted,
        );
        ai_test_lbl.setMaximumNumberOfLines(2);
        ai_conn.addSubview(&ai_test_lbl);
        sp_ai_polish.addSubview(&ai_conn);

        // Card 2: Dictation Polish (same language) & Privacy
        let ai_beh = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 346.0), NSSize::new(pw, 186.0)),
        );
        ai_beh.set_hairlines(vec![126.0]);
        let overline_pol = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 11.0), NSSize::new(360.0, 16.0)),
            "DICTATION POLISH (SAME LANGUAGE · DICT MODE)",
            10.5,
            0.35,
            &accent,
        );
        ai_beh.addSubview(&overline_pol);
        accent_labels.push(overline_pol);
        ai_beh.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(pw - 224.0, 10.0), NSSize::new(80.0, 17.0)),
            "Timeout (s)",
            11.5,
            0.25,
            &muted,
        ));
        let ai_timeout_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(pw - 144.0, 7.0), NSSize::new(52.0, 22.0)),
        );
        ai_timeout_field.setAlignment(NSTextAlignment::Center);
        ai_timeout_field.setPlaceholderString(Some(&NSString::from_str("8")));
        ai_beh.addSubview(&ai_timeout_field);
        ai_beh.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 84.0, 6.0), NSSize::new(68.0, 24.0)),
            "Apply",
            ButtonKind::Quiet,
            PillAction::ApplyAiTimeout,
        ));
        let ai_enable_sw = add_switch_row(
            mtm,
            &ai_beh,
            16.0,
            34.0,
            pw - 32.0,
            "Enable optional AI Polish on ordinary dictation (automatic offline Clean fallback on timeout)",
            SwitchAction::AiEnable,
        );
        let ai_clean_sw = add_switch_row(
            mtm,
            &ai_beh,
            16.0,
            64.0,
            pw - 32.0,
            "Also enhance Clean style with AI (otherwise only Formal calls AI)",
            SwitchAction::AiClean,
        );
        let ai_latinize_sw = add_switch_row(
            mtm,
            &ai_beh,
            16.0,
            94.0,
            pw - 32.0,
            "Write English technical terms & proper nouns in Latin script (synced with Smart Text)",
            SwitchAction::Latinize,
        );
        let priv_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 134.0), NSSize::new(pw - 32.0, 44.0)),
            "Polish and AI profiles share this provider, with separate switches and timeouts. Only text is sent; your API key stays in an owner-only file outside config.json. Secure Event Input blocks sending.",
            11.5,
            0.0,
            &muted,
        );
        priv_lbl.setMaximumNumberOfLines(3);
        ai_beh.addSubview(&priv_lbl);
        sp_ai_polish.addSubview(&ai_beh);

        // --- Subpane 1: Translation Profiles ---
        let sp_ai_trans = FlippedView::new(mtm, ai_sub_rect);
        let prof_intro_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 2.0), NSSize::new(pw - 278.0, 30.0)),
            "Choose AI or Offline for each profile. Translation happens before typing.",
            11.5,
            0.0,
            &muted,
        );
        prof_intro_lbl.setMaximumNumberOfLines(2);
        sp_ai_trans.addSubview(&prof_intro_lbl);
        sp_ai_trans.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 264.0, 0.0), NSSize::new(124.0, 30.0)),
            "Test Sample",
            ButtonKind::Quiet,
            PillAction::ProfTest,
        ));
        sp_ai_trans.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 130.0, 0.0), NSSize::new(130.0, 30.0)),
            "Save Profiles",
            ButtonKind::Primary,
            PillAction::ProfSave,
        ));

        // Card 1: Switching & Cycle settings
        let prof_top = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 38.0), NSSize::new(pw, 108.0)),
        );
        prof_top.set_hairlines(vec![62.0]);
        let overline_p1 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 10.0), NSSize::new(280.0, 16.0)),
            "SWITCHING & CYCLE",
            10.5,
            0.35,
            &accent,
        );
        prof_top.addSubview(&overline_p1);
        accent_labels.push(overline_p1);

        let prof_enable_sw = add_switch_row(
            mtm,
            &prof_top,
            16.0,
            34.0,
            420.0,
            "Enable profile switching & translation",
            SwitchAction::ProfEnable,
        );
        let prof_remember_sw = add_switch_row(
            mtm,
            &prof_top,
            468.0,
            34.0,
            pw - 484.0,
            "Remember active profile on restart",
            SwitchAction::ProfRemember,
        );

        prof_top.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 75.0), NSSize::new(108.0, 18.0)),
            "Switch shortcut",
            12.5,
            0.25,
            &primary,
        ));
        let prof_cycle_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(124.0, 71.0), NSSize::new(112.0, 26.0)),
        );
        prof_cycle_field.setPlaceholderString(Some(&NSString::from_str("Optional")));
        let prof_record_cycle_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(244.0, 70.0), NSSize::new(82.0, 28.0)),
            "Record…",
            ButtonKind::Quiet,
            PillAction::ProfRecordCycle,
        );
        prof_top.addSubview(&prof_cycle_field);
        prof_top.addSubview(&prof_record_cycle_btn);

        let prof_timeout_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(342.0, 75.0), NSSize::new(76.0, 18.0)),
            "Timeout (s)",
            12.5,
            0.25,
            &primary,
        );
        prof_top.addSubview(&prof_timeout_lbl);
        let prof_timeout_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(420.0, 71.0), NSSize::new(54.0, 26.0)),
        );
        prof_top.addSubview(&prof_timeout_field);

        let prof_provider_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(488.0, 75.0), NSSize::new(pw - 504.0, 18.0)),
            "Shared provider · Configure in Provider & Polish",
            11.5,
            0.0,
            &muted,
        );
        prof_provider_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        prof_top.addSubview(&prof_provider_lbl);
        sp_ai_trans.addSubview(&prof_top);

        // Left column: Profile Selector & Order + Menu Bar Badge Guide
        let pl_w = 348.0;
        let pr_x = pl_w + 14.0;
        let pr_w = pw - pr_x;

        let prof_list_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 156.0), NSSize::new(pl_w, 166.0)),
        );
        let overline_p2 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 10.0), NSSize::new(pl_w - 32.0, 16.0)),
            "PROFILES & CYCLE ORDER",
            10.5,
            0.35,
            &accent,
        );
        prof_list_card.addSubview(&overline_p2);
        accent_labels.push(overline_p2);

        let prof_select_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(16.0, 32.0), NSSize::new(pl_w - 32.0, 26.0)),
            false,
        );
        unsafe {
            prof_select_pop.setTarget(Some(&target));
            prof_select_pop.setAction(Some(sel!(onProfileSelected:)));
        }
        prof_list_card.addSubview(&prof_select_pop);

        let half_w = (pl_w - 42.0) / 2.0;
        prof_list_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 68.0), NSSize::new(half_w, 28.0)),
            "Move Up",
            ButtonKind::Quiet,
            PillAction::ProfMoveUp,
        ));
        prof_list_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(26.0 + half_w, 68.0), NSSize::new(half_w, 28.0)),
            "Move Down",
            ButtonKind::Quiet,
            PillAction::ProfMoveDown,
        ));
        prof_list_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 104.0), NSSize::new(half_w, 28.0)),
            "+ Add Profile",
            ButtonKind::Quiet,
            PillAction::ProfAdd,
        ));
        let prof_reset_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(26.0 + half_w, 104.0), NSSize::new(half_w, 28.0)),
            "Reset",
            ButtonKind::DangerGhost,
            PillAction::ProfReset,
        );
        prof_list_card.addSubview(&prof_reset_btn);
        let order_hint = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 140.0), NSSize::new(pl_w - 32.0, 18.0)),
            "Cycle order sets your switch shortcut sequence.",
            11.0,
            0.0,
            &muted,
        );
        prof_list_card.addSubview(&order_hint);
        sp_ai_trans.addSubview(&prof_list_card);

        // Card 2B: Menu Bar Badge Guide
        let guide_y = 332.0;
        let guide_h = ai_sub_h - guide_y;
        let prof_guide = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, guide_y), NSSize::new(pl_w, guide_h)),
        );
        prof_guide.set_hairlines(vec![156.0]);
        let overline_p3 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 10.0), NSSize::new(pl_w - 32.0, 16.0)),
            "MENU BAR BADGE GUIDE",
            10.5,
            0.35,
            &accent,
        );
        prof_guide.addSubview(&overline_p3);
        accent_labels.push(overline_p3);

        let badge_rows: &[(&str, &str)] = &[
            ("DICT", "Normal dictation (no translation)"),
            ("EN", "Natural everyday English"),
            ("PRO", "Polite & professional business"),
            ("DEV", "Technical & developer terms"),
            ("AI", "Clean structured AI prompt"),
            ("S", "Short & direct summary"),
            ("C1", "Custom user profile"),
        ];
        for (i, (code, desc)) in badge_rows.iter().enumerate() {
            let y = 30.0 + (i as f64) * 17.5;
            let code_lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(16.0, y), NSSize::new(46.0, 15.0)),
                code,
                11.0,
                0.4,
                &accent,
            );
            accent_labels.push(code_lbl.clone());
            prof_guide.addSubview(&code_lbl);
            prof_guide.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(66.0, y), NSSize::new(pl_w - 82.0, 15.0)),
                desc,
                11.5,
                0.0,
                &primary,
            ));
        }
        let prof_guide_tip = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 164.0), NSSize::new(pl_w - 32.0, 34.0)),
            "Press Fn+B to cycle profiles, then hold Fn to speak.",
            11.0,
            0.25,
            &muted,
        );
        prof_guide_tip.setMaximumNumberOfLines(2);
        prof_guide.addSubview(&prof_guide_tip);
        sp_ai_trans.addSubview(&prof_guide);

        // Right column: Edit Selected Profile
        let edit_h = ai_sub_h - 156.0;
        let prof_edit = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(pr_x, 156.0), NSSize::new(pr_w, edit_h)),
        );
        prof_edit.set_hairlines(vec![64.0, 294.0]);
        let overline_p4 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 10.0), NSSize::new(260.0, 16.0)),
            "EDIT SELECTED PROFILE",
            10.5,
            0.35,
            &accent,
        );
        prof_edit.addSubview(&overline_p4);
        accent_labels.push(overline_p4);

        let prof_badge_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(pr_w - 170.0, 10.0), NSSize::new(154.0, 16.0)),
            "Menu badge: EN",
            11.5,
            0.3,
            &muted,
        );
        prof_badge_lbl.setAlignment(NSTextAlignment::Right);
        prof_edit.addSubview(&prof_badge_lbl);

        let prof_active_sw = add_switch_row(
            mtm,
            &prof_edit,
            16.0,
            34.0,
            244.0,
            "Profile enabled",
            SwitchAction::ProfActive,
        );
        let prof_in_cycle_sw = add_switch_row(
            mtm,
            &prof_edit,
            284.0,
            34.0,
            pr_w - 300.0,
            "Include in cycle",
            SwitchAction::ProfInCycle,
        );

        prof_edit.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 78.0), NSSize::new(116.0, 18.0)),
            "Profile name",
            12.5,
            0.25,
            &primary,
        ));
        let prof_name_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(136.0, 74.0), NSSize::new(pr_w - 152.0, 26.0)),
        );
        prof_edit.addSubview(&prof_name_field);

        prof_edit.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 112.0), NSSize::new(116.0, 18.0)),
            "Target language",
            12.5,
            0.25,
            &primary,
        ));
        let prof_target_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(136.0, 108.0), NSSize::new(pr_w - 152.0, 26.0)),
        );
        prof_edit.addSubview(&prof_target_field);

        prof_edit.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 146.0), NSSize::new(116.0, 18.0)),
            "Direct shortcut",
            12.5,
            0.25,
            &primary,
        ));
        let prof_shortcut_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(136.0, 142.0), NSSize::new(pr_w - 322.0, 26.0)),
        );
        prof_shortcut_field.setPlaceholderString(Some(&NSString::from_str("Optional (e.g. Fn+I)")));
        let prof_record_direct_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pr_w - 178.0, 141.0), NSSize::new(84.0, 28.0)),
            "Record…",
            ButtonKind::Quiet,
            PillAction::ProfRecordDirect,
        );
        prof_edit.addSubview(&prof_shortcut_field);
        prof_edit.addSubview(&prof_record_direct_btn);
        prof_edit.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pr_w - 86.0, 141.0), NSSize::new(70.0, 28.0)),
            "Clear",
            ButtonKind::DangerGhost,
            PillAction::ProfClearDirect,
        ));

        prof_edit.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 182.0), NSSize::new(116.0, 18.0)),
            "Engine",
            12.5,
            0.25,
            &primary,
        ));
        let prof_engine = SegmentedPillView::new(
            mtm,
            NSRect::new(NSPoint::new(136.0, 178.0), NSSize::new(pr_w - 152.0, 26.0)),
            vec!["AI", "Offline · tinytranslate"],
            0,
            SegAction::ProfileEngine,
        );
        prof_edit.addSubview(&prof_engine);
        let prof_offline_hint = make_label(
            mtm,
            NSRect::new(NSPoint::new(136.0, 212.0), NSSize::new(pr_w - 152.0, 72.0)),
            "Enter a language name or code, such as Persian or fa. Missing packs download on first use. Manage packs in Settings → Offline Translation.",
            12.0,
            0.0,
            &muted,
        );
        prof_offline_hint.setMaximumNumberOfLines(4);
        prof_offline_hint.setHidden(true);
        prof_edit.addSubview(&prof_offline_hint);
        let prof_instr_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 216.0), NSSize::new(116.0, 18.0)),
            "Instruction",
            12.5,
            0.25,
            &primary,
        );
        prof_edit.addSubview(&prof_instr_lbl);
        let prof_instr_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(136.0, 212.0), NSSize::new(pr_w - 152.0, 72.0)),
        );
        prof_instr_field.setMaximumNumberOfLines(5);
        for field in [&prof_cycle_field, &prof_timeout_field, &prof_name_field,
                      &prof_target_field, &prof_shortcut_field, &prof_instr_field] {
            unsafe { field.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*target))) };
        }
        prof_edit.addSubview(&prof_instr_field);

        let prof_status_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 304.0), NSSize::new(pr_w - 32.0, 68.0)),
            "Test Sample uses the selected engine. Nothing is pasted or saved to history.",
            11.5,
            0.0,
            &muted,
        );
        prof_status_lbl.setMaximumNumberOfLines(4);
        prof_edit.addSubview(&prof_status_lbl);
        sp_ai_trans.addSubview(&prof_edit);
        sp_ai_trans.setHidden(true);

        // --- Subpane 2: AI Activity (Latency, Success Rate & Timeout History) ---
        let sp_ai_activity = FlippedView::new(mtm, ai_sub_rect);
        sp_ai_activity.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 4.0), NSSize::new(pw - 266.0, 18.0)),
            "Latency & status of recent AI Polish, Translation, and Test calls (metadata only — no spoken text or keys stored).",
            12.0,
            0.0,
            &muted,
        ));
        let act_apply_to_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 254.0, 0.0), NSSize::new(142.0, 26.0)),
            "Use Suggested",
            ButtonKind::Quiet,
            PillAction::ApplySuggestedAiTimeout,
        );
        act_apply_to_btn.setHidden(true);
        sp_ai_activity.addSubview(&act_apply_to_btn);
        let act_clear_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 102.0, 0.0), NSSize::new(102.0, 26.0)),
            "Clear Log",
            ButtonKind::DangerGhost,
            PillAction::ClearAiActivity,
        );
        sp_ai_activity.addSubview(&act_clear_btn);

        let kpi4_w = (pw - 36.0) / 4.0;
        let mk_act_kpi = |x: f64, title: &str| -> (Retained<NSTextField>, Retained<NSTextField>) {
            let card = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(x, 34.0), NSSize::new(kpi4_w, 78.0)),
            );
            card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(14.0, 11.0), NSSize::new(kpi4_w - 28.0, 14.0)),
                title,
                10.0,
                0.35,
                &muted,
            ));
            let val = make_label(
                mtm,
                NSRect::new(NSPoint::new(14.0, 28.0), NSSize::new(kpi4_w - 28.0, 26.0)),
                "—",
                21.0,
                0.4,
                &primary,
            );
            let sub = make_label(
                mtm,
                NSRect::new(NSPoint::new(14.0, 56.0), NSSize::new(kpi4_w - 28.0, 15.0)),
                "No requests yet",
                11.0,
                0.0,
                &muted,
            );
            card.addSubview(&val);
            card.addSubview(&sub);
            sp_ai_activity.addSubview(&card);
            (val, sub)
        };
        let (act_avg_val, act_avg_sub) = mk_act_kpi(0.0, "AVG LATENCY");
        let (act_rate_val, act_rate_sub) = mk_act_kpi(kpi4_w + 12.0, "SUCCESS RATE");
        let (act_fail_val, act_fail_sub) = mk_act_kpi((kpi4_w + 12.0) * 2.0, "TIMEOUTS & ERRORS");
        let (act_to_val, act_to_sub) = mk_act_kpi((kpi4_w + 12.0) * 3.0, "POLISH TIMEOUT");

        let act_list_y = 124.0;
        let act_list_h = ai_sub_h - act_list_y;
        let act_list_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, act_list_y), NSSize::new(pw, act_list_h)),
        );
        act_list_card.set_hairlines(vec![34.0]);
        let overline_act = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 10.0), NSSize::new(360.0, 16.0)),
            "RECENT AI REQUESTS (NEWEST FIRST)",
            10.5,
            0.35,
            &accent,
        );
        act_list_card.addSubview(&overline_act);
        accent_labels.push(overline_act);
        let col_hint = make_label(
            mtm,
            NSRect::new(NSPoint::new(pw - 220.0, 10.0), NSSize::new(204.0, 16.0)),
            "DURATION · LIMIT",
            10.0,
            0.3,
            &muted,
        );
        col_hint.setAlignment(NSTextAlignment::Right);
        act_list_card.addSubview(&col_hint);

        let act_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(8.0, 38.0), NSSize::new(pw - 16.0, act_list_h - 46.0)),
        );
        act_list_card.addSubview(&act_scroll);
        sp_ai_activity.addSubview(&act_list_card);
        sp_ai_activity.setHidden(true);

        p_ai.addSubview(&sp_ai_polish);
        p_ai.addSubview(&sp_ai_trans);
        p_ai.addSubview(&sp_ai_activity);
        p_ai.setHidden(true);

        // ===================================================================
        // PANE 4: LANGUAGES (ONE CLEAN GROUPED LIST)
        // ===================================================================
        let p_langs = FlippedView::new(mtm, pane_rect);
        p_langs.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(300.0, 28.0)),
            "Languages & Model Packs",
            21.0,
            0.35,
            &primary,
        ));
        p_langs.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(pw - 460.0, 6.0), NSSize::new(112.0, 18.0)),
            "Language mode:",
            12.5,
            0.25,
            &muted,
        ));
        let lang_mode_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(pw - 344.0, 1.0), NSSize::new(344.0, 26.0)),
            false,
        );
        for title in [
            "Automatic (detect spoken language)",
            "Lock to Persian (fa)",
            "Lock to English (en)",
            "Lock to Arabic (ar)",
            "Lock to Russian (ru)",
            "Lock to Chinese (zh)",
            "Lock to Spanish (es)",
            "Lock to French (fr)",
            "Lock to German (de)",
            "Lock to Turkish (tr)",
        ] {
            lang_mode_pop.addItemWithTitle(&NSString::from_str(title));
        }
        unsafe {
            lang_mode_pop.setTarget(Some(&target));
            lang_mode_pop.setAction(Some(sel!(onLangModeChanged:)));
        }
        p_langs.addSubview(&lang_mode_pop);

        let langs_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(0.0, 42.0), NSSize::new(pw, ph - 42.0)),
        );
        let row_h = 62.0;
        let total_h = (langs::PACKS.len() as f64 * row_h).max(ph - 42.0);
        let doc_w = pw;
        let langs_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(doc_w, total_h)),
        );
        langs_card.set_hairlines((1..langs::PACKS.len()).map(|i| i as f64 * row_h).collect());
        let mut pack_rows = Vec::with_capacity(langs::PACKS.len());
        for (i, pack) in langs::PACKS.iter().enumerate() {
            let y = (i as f64) * row_h;
            langs_card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(16.0, y + 11.0), NSSize::new(440.0, 20.0)),
                pack.name,
                13.5,
                0.3,
                &primary,
            ));
            langs_card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(16.0, y + 33.0), NSSize::new(440.0, 16.0)),
                &format!("{} · {} MB", pack.langs.join(", "), pack.mb),
                11.5,
                0.0,
                &muted,
            ));
            let status_label = make_label(
                mtm,
                NSRect::new(NSPoint::new(doc_w - 260.0, y + 21.0), NSSize::new(124.0, 18.0)),
                "",
                12.0,
                0.25,
                &rgba(0.059, 0.478, 0.263, 1.0),
            );
            status_label.setAlignment(NSTextAlignment::Right);
            let download_btn = PillButtonView::new(
                mtm,
                NSRect::new(NSPoint::new(doc_w - 128.0, y + 16.0), NSSize::new(96.0, 30.0)),
                "Download",
                ButtonKind::Quiet,
                PillAction::DownloadPack(i),
            );
            let remove_btn = PillButtonView::new(
                mtm,
                NSRect::new(NSPoint::new(doc_w - 128.0, y + 16.0), NSSize::new(96.0, 30.0)),
                "Remove",
                ButtonKind::DangerGhost,
                PillAction::RemovePack(i),
            );
            remove_btn.setHidden(true);
            langs_card.addSubview(&status_label);
            langs_card.addSubview(&download_btn);
            langs_card.addSubview(&remove_btn);
            pack_rows.push(PackRowWidgets { file: pack.file, status_label, download_btn, remove_btn });
        }
        langs_scroll.setDocumentView(Some(&langs_card));
        p_langs.addSubview(&langs_scroll);
        p_langs.setHidden(true);

        // ===================================================================
        // PANE 6: SETTINGS (UNIFIED INLINE — SHORTCUT, MIC, PERMISSIONS, ICON)
        // ===================================================================
        let p_set = FlippedView::new(mtm, pane_rect);
        p_set.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(260.0, 28.0)),
            "Settings",
            21.0,
            0.35,
            &primary,
        ));

        p_set.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 192.0, 0.0), NSSize::new(192.0, 30.0)),
            "Offline Translation…",
            ButtonKind::Quiet,
            PillAction::OpenOffline,
        ));
        let set_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(0.0, 36.0), NSSize::new(pw, ph - 36.0)),
        );
        let sw_w = pw - 10.0;
        let set_doc = FlippedView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(sw_w, 766.0)),
        );

        // Card 1: Shortcut & Microphone (aligned symmetric 2-column grid, flush right!)
        let set_c1 = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(sw_w, 154.0)),
        );
        let overline_s1 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 12.0), NSSize::new(280.0, 16.0)),
            "SHORTCUT & MICROPHONE",
            10.5,
            0.35,
            &accent,
        );
        set_c1.addSubview(&overline_s1);
        accent_labels.push(overline_s1);

        set_c1.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 42.0), NSSize::new(108.0, 18.0)),
            "Hold-to-Talk",
            12.5,
            0.25,
            &primary,
        ));
        let set_chord_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(124.0, 38.0), NSSize::new(sw_w - 404.0, 26.0)),
        );
        set_chord_field.setPlaceholderString(Some(&NSString::from_str("Fn, RightOpt, Ctrl+Opt+D…")));
        let set_record_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(sw_w - 270.0, 37.0), NSSize::new(146.0, 28.0)),
            "Record Shortcut…",
            ButtonKind::Quiet,
            PillAction::SetRecordShortcut,
        );
        let set_apply_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(sw_w - 114.0, 37.0), NSSize::new(98.0, 28.0)),
            "Apply",
            ButtonKind::Primary,
            PillAction::SetApplyShortcut,
        );
        set_c1.addSubview(&set_chord_field);
        set_c1.addSubview(&set_record_btn);
        set_c1.addSubview(&set_apply_btn);

        set_c1.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 82.0), NSSize::new(108.0, 18.0)),
            "Quick preset",
            12.5,
            0.25,
            &primary,
        ));
        let set_preset_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(124.0, 78.0), NSSize::new(344.0, 26.0)),
            false,
        );
        set_preset_pop.addItemWithTitle(&NSString::from_str("Choose a preset shortcut…"));
        for (title, _) in SHORTCUT_PRESETS {
            set_preset_pop.addItemWithTitle(&NSString::from_str(title));
        }
        unsafe {
            set_preset_pop.setTarget(Some(&target));
            set_preset_pop.setAction(Some(sel!(onShortcutPresetChanged:)));
        }
        set_c1.addSubview(&set_preset_pop);

        set_c1.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(488.0, 82.0), NSSize::new(86.0, 18.0)),
            "Microphone",
            12.5,
            0.25,
            &primary,
        ));
        let set_mic_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(578.0, 78.0), NSSize::new(sw_w - 594.0, 26.0)),
            false,
        );
        set_mic_pop.addItemWithTitle(&NSString::from_str("System Default"));
        unsafe {
            set_mic_pop.setTarget(Some(&target));
            set_mic_pop.setAction(Some(sel!(onMicChanged:)));
        }
        set_c1.addSubview(&set_mic_pop);

        let set_chord_hint = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 118.0), NSSize::new(sw_w - 32.0, 22.0)),
            "Click Record Shortcut, pick a preset (Fn / RightOpt / Mouse4), or type a chord and click Apply.",
            11.5,
            0.0,
            &muted,
        );
        set_c1.addSubview(&set_chord_hint);
        set_doc.addSubview(&set_c1);

        // Card 2: macOS Permissions (action buttons shown ONLY when a permission is missing!)
        let set_perm = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 166.0), NSSize::new(sw_w, 118.0)),
        );
        set_perm.set_hairlines(vec![74.0]);
        let overline_sp = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 12.0), NSSize::new(280.0, 16.0)),
            "MACOS PERMISSIONS",
            10.5,
            0.35,
            &accent,
        );
        set_perm.addSubview(&overline_sp);
        accent_labels.push(overline_sp);

        let set_mic_perm_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 44.0), NSSize::new(520.0, 18.0)),
            "Microphone: Checking…",
            13.0,
            0.25,
            &primary,
        );
        set_perm.addSubview(&set_mic_perm_lbl);
        let set_mic_ok_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(sw_w - 156.0, 44.0), NSSize::new(140.0, 18.0)),
            "✓ Active",
            12.0,
            0.3,
            &muted,
        );
        set_mic_ok_lbl.setAlignment(NSTextAlignment::Right);
        set_mic_ok_lbl.setHidden(true);
        set_perm.addSubview(&set_mic_ok_lbl);
        let set_grant_mic_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(sw_w - 156.0, 39.0), NSSize::new(140.0, 28.0)),
            "Grant / Settings",
            ButtonKind::Quiet,
            PillAction::SetGrantMic,
        );
        set_perm.addSubview(&set_grant_mic_btn);

        let set_ax_perm_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 86.0), NSSize::new(520.0, 18.0)),
            "Accessibility: Checking…",
            13.0,
            0.25,
            &primary,
        );
        set_perm.addSubview(&set_ax_perm_lbl);
        let set_ax_ok_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(sw_w - 156.0, 86.0), NSSize::new(140.0, 18.0)),
            "✓ Active",
            12.0,
            0.3,
            &muted,
        );
        set_ax_ok_lbl.setAlignment(NSTextAlignment::Right);
        set_ax_ok_lbl.setHidden(true);
        set_perm.addSubview(&set_ax_ok_lbl);
        let set_grant_ax_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(sw_w - 306.0, 81.0), NSSize::new(140.0, 28.0)),
            "Grant / Settings",
            ButtonKind::Quiet,
            PillAction::SetGrantAx,
        );
        set_perm.addSubview(&set_grant_ax_btn);
        let set_recheck_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(sw_w - 156.0, 81.0), NSSize::new(140.0, 28.0)),
            "Recheck Permissions",
            ButtonKind::Primary,
            PillAction::RecheckPermissions,
        );
        set_perm.addSubview(&set_recheck_btn);
        set_doc.addSubview(&set_perm);

        // Card 3: Dictation & Delivery
        let set_c2 = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 296.0), NSSize::new(sw_w, 186.0)),
        );
        set_c2.set_hairlines(vec![74.0, 108.0, 142.0]);
        let overline_s2 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(280.0, 16.0)),
            "DICTATION & DELIVERY",
            10.5,
            0.35,
            &accent,
        );
        set_c2.addSubview(&overline_s2);
        accent_labels.push(overline_s2);
        let set_hands_free_sw = add_switch_row(
            mtm,
            &set_c2,
            16.0,
            44.0,
            sw_w - 32.0,
            "Double-tap shortcut to latch Hands-Free mode (Esc cancels)",
            SwitchAction::HandsFree,
        );
        let set_sound_sw = add_switch_row(
            mtm,
            &set_c2,
            16.0,
            81.0,
            sw_w - 32.0,
            "Play subtle sound cues on start / hands-free / finish / cancel",
            SwitchAction::SoundCues,
        );
        let set_live_sw = add_switch_row(
            mtm,
            &set_c2,
            16.0,
            115.0,
            sw_w - 32.0,
            "Show live preview card while speaking",
            SwitchAction::LivePreview,
        );
        set_c2.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 154.0), NSSize::new(130.0, 20.0)),
            "Text delivery",
            13.0,
            0.25,
            &primary,
        ));
        let set_delivery_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(sw_w - 360.0, 150.0), NSSize::new(344.0, 26.0)),
            false,
        );
        set_delivery_pop.addItemWithTitle(&NSString::from_str(DeliveryMode::DirectType.label()));
        set_delivery_pop.addItemWithTitle(&NSString::from_str(DeliveryMode::ClipboardPaste.label()));
        unsafe {
            set_delivery_pop.setTarget(Some(&target));
            set_delivery_pop.setAction(Some(sel!(onDeliveryChanged:)));
        }
        set_c2.addSubview(&set_delivery_pop);
        set_doc.addSubview(&set_c2);

        // Card 4: Appearance, Active Tray Color & Updates
        let set_c3 = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 494.0), NSSize::new(sw_w, 248.0)),
        );
        set_c3.set_hairlines(vec![74.0, 112.0, 156.0, 200.0]);
        let overline_s3 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(320.0, 16.0)),
            "APPEARANCE, TRAY ICON & UPDATES",
            10.5,
            0.35,
            &accent,
        );
        set_c3.addSubview(&overline_s3);
        accent_labels.push(overline_s3);
        let set_autostart_sw = add_switch_row(
            mtm,
            &set_c3,
            16.0,
            44.0,
            sw_w - 32.0,
            "Start Walkie at login",
            SwitchAction::Autostart,
        );
        set_c3.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 84.0), NSSize::new(130.0, 20.0)),
            "Appearance",
            13.0,
            0.25,
            &primary,
        ));
        let set_theme_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(sw_w - 220.0, 80.0), NSSize::new(204.0, 26.0)),
            false,
        );
        set_theme_pop.addItemWithTitle(&NSString::from_str("System (Auto)"));
        set_theme_pop.addItemWithTitle(&NSString::from_str("Light"));
        set_theme_pop.addItemWithTitle(&NSString::from_str("Dark"));
        unsafe {
            set_theme_pop.setTarget(Some(&target));
            set_theme_pop.setAction(Some(sel!(onThemeChanged:)));
        }
        set_c3.addSubview(&set_theme_pop);

        set_c3.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 124.0), NSSize::new(166.0, 20.0)),
            "Active icon color",
            13.0,
            0.25,
            &primary,
        ));
        let mut set_color_swatches = Vec::with_capacity(config::ACTIVE_ICON_PRESETS.len());
        let swatch_count = config::ACTIVE_ICON_PRESETS.len() as f64;
        let swatch_gap = 6.0;
        let swatch_start = 186.0;
        let swatch_w = (sw_w - swatch_start - 16.0 - (swatch_count - 1.0) * swatch_gap) / swatch_count;
        for (i, (label, _, rgb)) in config::ACTIVE_ICON_PRESETS.iter().enumerate() {
            let x = swatch_start + (i as f64) * (swatch_w + swatch_gap);
            let sw = ColorSwatchView::new(
                mtm,
                NSRect::new(NSPoint::new(x, 120.0), NSSize::new(swatch_w, 28.0)),
                i,
                label,
                *rgb,
            );
            set_c3.addSubview(&sw);
            set_color_swatches.push(sw);
        }

        set_c3.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 166.0), NSSize::new(156.0, 28.0)),
            "Check for Updates",
            ButtonKind::Quiet,
            PillAction::CheckUpdates,
        ));
        let set_update_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(186.0, 170.0), NSSize::new(sw_w - 202.0, 20.0)),
            concat!("Installed version: v", env!("CARGO_PKG_VERSION")),
            12.0,
            0.0,
            &muted,
        );
        set_c3.addSubview(&set_update_lbl);
        let set_model_check_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 208.0), NSSize::new(156.0, 28.0)),
            "Check Model Updates",
            ButtonKind::Quiet,
            PillAction::CheckModelUpdates,
        );
        let set_model_update_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(186.0, 212.0), NSSize::new(sw_w - 338.0, 20.0)),
            "Speech models: dkaraush/tinyasr (GitHub)",
            12.0,
            0.0,
            &muted,
        );
        let set_model_update_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(sw_w - 142.0, 208.0), NSSize::new(126.0, 28.0)),
            "Update Models",
            ButtonKind::Primary,
            PillAction::UpdateModels,
        );
        set_model_update_btn.setHidden(true);
        set_c3.addSubview(&set_model_check_btn);
        set_c3.addSubview(&set_model_update_lbl);
        set_c3.addSubview(&set_model_update_btn);
        set_doc.addSubview(&set_c3);

        set_scroll.setDocumentView(Some(&set_doc));
        p_set.addSubview(&set_scroll);
        p_set.setHidden(true);

        root.addSubview(&p_studio);
        root.addSubview(&p_hist);
        root.addSubview(&p_smart);
        root.addSubview(&p_ai);
        root.addSubview(&p_langs);
        root.addSubview(&p_set);
        window.setContentView(Some(&root));

        let panes = vec![p_studio, p_hist, p_smart, p_ai, p_langs, p_set];
        let smart_subpanes = vec![sp_styles, sp_vocab, sp_snip];
        let ai_subpanes = vec![sp_ai_polish, sp_ai_trans, sp_ai_activity];
        let state = HomeState {
            window,
            target,
            nav_items,
            status_badge,
            accent_labels,
            panes,
            perm_banner,
            perm_label,
            console_card,
            keycap_strip,
            console_detail_lbl,
            console_copy_btn,
            console_cfg_btn,
            console_hf_sw,
            console_live_sw,
            console_lat_sw,
            console_snd_sw,
            kpi_cards,
            stat_words_lbl,
            stat_dicts_lbl,
            stat_wpm_lbl,
            activity_card,
            weekly_bars,
            quick_style_seg,
            studio_ai_btn,
            recent_card,
            recent_empty_lbl,
            recent_scroll,
            hist_summary,
            hist_enable_sw,
            hist_raw_sw,
            hist_search_field,
            hist_scroll,
            hist_detail_meta,
            hist_detail_text,
            hist_detail_scroll,
            hist_detail_note,
            smart_subpanes,
            style_segs,
            styles_ai_summary,
            latinize_sw,
            pack_sws,
            vocab_packs_note,
            vocab_from_field,
            vocab_to_field,
            vocab_scroll,
            snip_trigger_field,
            snip_expand_field,
            snip_scroll,
            ai_sub_seg,
            ai_subpanes,
            ai_status_badge,
            ai_enable_sw,
            ai_clean_sw,
            ai_latinize_sw,
            ai_timeout_field,
            ai_provider_pop,
            ai_endpoint_field,
            ai_model_field,
            ai_key_field,
            ai_key_badge,
            ai_clear_key_btn,
            ai_env_field,
            ai_test_lbl,
            act_avg_val,
            act_avg_sub,
            act_rate_val,
            act_rate_sub,
            act_fail_val,
            act_fail_sub,
            act_to_val,
            act_to_sub,
            act_apply_to_btn,
            act_clear_btn,
            act_scroll,
            prof_intro_lbl,
            prof_enable_sw,
            prof_remember_sw,
            prof_cycle_field,
            prof_record_cycle_btn,
            prof_timeout_field,
            prof_provider_lbl,
            prof_select_pop,
            prof_reset_btn,
            prof_guide_tip,
            prof_badge_lbl,
            prof_active_sw,
            prof_in_cycle_sw,
            prof_name_field,
            prof_target_field,
            prof_shortcut_field,
            prof_record_direct_btn,
            prof_engine,
            prof_timeout_lbl,
            prof_instr_lbl,
            prof_offline_hint,
            prof_instr_field,
            prof_status_lbl,
            lang_mode_pop,
            pack_rows,
            set_chord_field,
            set_record_btn,
            set_preset_pop,
            set_mic_pop,
            set_chord_hint,
            set_mic_perm_lbl,
            set_mic_ok_lbl,
            set_grant_mic_btn,
            set_ax_perm_lbl,
            set_ax_ok_lbl,
            set_grant_ax_btn,
            set_recheck_btn,
            set_hands_free_sw,
            set_delivery_pop,
            set_sound_sw,
            set_theme_pop,
            set_color_swatches,
            set_live_sw,
            set_autostart_sw,
            set_update_lbl,
            set_model_check_btn,
            set_model_update_btn,
            set_model_update_lbl,
        };
        apply_tab(&state, 0);
        apply_smart_subtab(&state, 0);
        apply_ai_subtab(&state, 0);
        LAST_VIEW.with(|v| apply_view(mtm, &state, &v.borrow()));
        *cell.borrow_mut() = Some(state);
    });
}

fn apply_tab(state: &HomeState, idx: usize) {
    state.weekly_bars.set_hover(None);
    cancel_active_capture(state);
    let clamped = idx.min(state.panes.len().saturating_sub(1));
    for (i, pane) in state.panes.iter().enumerate() {
        pane.setHidden(i != clamped);
    }
    for (i, item) in state.nav_items.iter().enumerate() {
        item.set_selected(i == clamped);
    }
    if clamped == TAB_SETTINGS {
        let _ = state.target.ivars().tx.send(Event::Cmd(Cmd::RefreshDevices));
        refresh_inline_permissions(state);
    } else if clamped == TAB_HISTORY && !state.target.ivars().closed.get() {
        LAST_VIEW.with_borrow(|v| rebuild_history_list(state, v, true));
    }
}

fn cancel_active_capture(state: &HomeState) {
    if state.target.ivars().recording.replace(RecordTarget::None) != RecordTarget::None {
        hotkey::cancel_capture();
        state.set_record_btn.set_title("Record Shortcut…");
        state.prof_record_cycle_btn.set_title("Record…");
        state.prof_record_direct_btn.set_title("Record…");
    }
}

fn start_inline_capture(state: &HomeState, which: RecordTarget) {
    if state.target.ivars().recording.get() == which {
        cancel_active_capture(state);
        match which {
            RecordTarget::PrimaryShortcut => {
                state.set_chord_hint.setStringValue(&NSString::from_str("Recording cancelled."));
            }
            RecordTarget::CycleShortcut | RecordTarget::ProfileShortcut => {
                set_prof_status(state, "Shortcut unchanged.", None);
            }
            RecordTarget::None => {}
        }
        return;
    }
    cancel_active_capture(state);
    if !hotkey::is_tap_healthy() {
        match which {
            RecordTarget::PrimaryShortcut => {
                state.set_chord_hint.setStringValue(&NSString::from_str(
                    "Grant Accessibility below first to record live keys, or pick a preset / type a shortcut.",
                ));
            }
            _ => set_prof_status(
                state,
                "Type a shortcut or grant Accessibility in Settings to record it.",
                Some(false),
            ),
        }
        return;
    }
    state.target.ivars().recording.set(which);
    if which != RecordTarget::PrimaryShortcut {
        state.target.invalidate_sample();
    }
    let rev = state.target.ivars().capture_revision.get().wrapping_add(1);
    state.target.ivars().capture_revision.set(rev);
    match which {
        RecordTarget::PrimaryShortcut => {
            state.set_record_btn.set_title("Press keys… (Esc)");
            state.set_chord_hint.setStringValue(&NSString::from_str(
                "Press your new shortcut now (or Esc to cancel)…",
            ));
        }
        RecordTarget::CycleShortcut => {
            state.prof_record_cycle_btn.set_title("Listening…");
            set_prof_status(state, "Press a switch shortcut now. Esc cancels.", None);
        }
        RecordTarget::ProfileShortcut => {
            state.prof_record_direct_btn.set_title("Listening…");
            set_prof_status(state, "Press a direct profile shortcut now. Esc cancels.", None);
        }
        RecordTarget::None => return,
    }
    let started = hotkey::begin_capture(move |outcome| {
        DispatchQueue::main().exec_async(move || {
            HOME.with(|cell| {
                let guard = cell.borrow();
                let Some(s) = guard.as_ref() else { return };
                if s.target.ivars().recording.get() != which || s.target.ivars().capture_revision.get() != rev {
                    return;
                }
                s.target.ivars().recording.set(RecordTarget::None);
                s.set_record_btn.set_title("Record Shortcut…");
                s.prof_record_cycle_btn.set_title("Record…");
                s.prof_record_direct_btn.set_title("Record…");
                match (which, outcome) {
                    (RecordTarget::PrimaryShortcut, CaptureOutcome::Chord(chord)) => {
                        s.set_chord_field.setStringValue(&NSString::from_str(&chord.describe()));
                        s.set_chord_hint.setStringValue(&NSString::from_str(&format!(
                            "Captured: {} — click Apply to save.",
                            chord.describe()
                        )));
                    }
                    (RecordTarget::PrimaryShortcut, CaptureOutcome::Cancelled) => {
                        s.set_chord_hint.setStringValue(&NSString::from_str("Recording cancelled."));
                    }
                    (RecordTarget::PrimaryShortcut, CaptureOutcome::NeedsModifier) => {
                        s.set_chord_hint.setStringValue(&NSString::from_str(
                            "Needs a modifier (e.g. Ctrl+Opt+D), Fn/RightOpt/RightCmd, or Mouse3–5.",
                        ));
                    }
                    (RecordTarget::CycleShortcut, CaptureOutcome::Chord(chord)) => {
                        s.prof_cycle_field.setStringValue(&NSString::from_str(&chord.describe()));
                        s.target.ivars().prof_dirty.set(true);
                        read_profile_form(s);
                        set_prof_status(s, "Switch shortcut captured. Click Save Profiles to apply.", Some(true));
                    }
                    (RecordTarget::ProfileShortcut, CaptureOutcome::Chord(chord)) => {
                        s.prof_shortcut_field.setStringValue(&NSString::from_str(&chord.describe()));
                        s.target.ivars().prof_dirty.set(true);
                        read_profile_form(s);
                        set_prof_status(s, "Profile shortcut captured. Click Save Profiles to apply.", Some(true));
                    }
                    (_, CaptureOutcome::Cancelled) => {
                        set_prof_status(s, "Shortcut unchanged.", None);
                    }
                    (_, CaptureOutcome::NeedsModifier) => {
                        set_prof_status(s, "Left and right clicks need a modifier.", Some(false));
                    }
                    (RecordTarget::None, _) => {}
                }
            });
        });
    });
    if !started {
        cancel_active_capture(state);
    }
}

/// Rows of the microphone popup and the selected one. A saved microphone that is not
/// connected keeps its own row, so applying another setting never replaces it.
fn mic_choices(devices: &[String], saved: Option<&str>) -> (Vec<(String, Option<String>)>, usize) {
    let mut rows = vec![(String::from("System Default"), None)];
    for dev in devices {
        // `NSPopUpButton` drops an earlier row with the same title.
        if !rows.iter().any(|(title, _)| title == dev) {
            rows.push((dev.clone(), Some(dev.clone())));
        }
    }
    let Some(saved) = saved else { return (rows, 0) };
    if let Some(idx) = rows.iter().position(|(_, dev)| dev.as_deref() == Some(saved)) {
        return (rows, idx);
    }
    rows.push((format!("{saved} (not connected)"), Some(saved.to_owned())));
    let last = rows.len() - 1;
    (rows, last)
}

fn selected_microphone(state: &HomeState) -> Option<String> {
    let row = usize::try_from(state.set_mic_pop.indexOfSelectedItem())
        .ok()
        .and_then(|idx| state.target.ivars().mic_rows.borrow().get(idx).cloned());
    match row {
        Some((_, device)) => device,
        None => LAST_VIEW.with(|v| v.borrow().device.clone()),
    }
}

fn apply_shortcut_and_mic(state: &HomeState) {
    let chord_text = state.set_chord_field.stringValue().to_string().trim().to_owned();
    let device = selected_microphone(state);
    match Chord::parse(&chord_text) {
        Ok(parsed) => {
            state.set_chord_field.setStringValue(&NSString::from_str(&parsed.describe()));
            state.set_chord_hint.setStringValue(&NSString::from_str(&format!(
                "Requested shortcut: {}",
                parsed.describe()
            )));
            let _ = state.target.ivars().tx.send(Event::Cmd(Cmd::SetShortcutAndDevice {
                chord: parsed.config_string(),
                device,
            }));
        }
        Err(e) => {
            state.set_chord_hint.setStringValue(&NSString::from_str(&e));
        }
    }
}

fn refresh_inline_permissions(state: &HomeState) {
    let p = palette(is_dark_view(&state.console_card));
    let (mic_txt, mic_ok) = match permissions::microphone_status() {
        MicStatus::Authorized => ("Microphone: Granted", true),
        MicStatus::NotDetermined => ("Microphone: Not requested yet", false),
        MicStatus::Denied | MicStatus::Restricted => ("Microphone: Denied — enable in System Settings", false),
    };
    state.set_mic_perm_lbl.setStringValue(&NSString::from_str(mic_txt));
    state.set_mic_perm_lbl.setTextColor(Some(if mic_ok { &p.ready_text } else { &p.warn_text }));
    state.set_mic_ok_lbl.setTextColor(Some(&p.ready_text));
    state.set_mic_ok_lbl.setHidden(!mic_ok);
    state.set_grant_mic_btn.setHidden(mic_ok);

    let ax_ok = permissions::accessibility_trusted(false);
    let ax_txt = if ax_ok {
        "Accessibility: Granted"
    } else {
        "Accessibility: Required for global shortcut & typing"
    };
    state.set_ax_perm_lbl.setStringValue(&NSString::from_str(ax_txt));
    state.set_ax_perm_lbl.setTextColor(Some(if ax_ok { &p.ready_text } else { &p.warn_text }));
    state.set_ax_ok_lbl.setTextColor(Some(&p.ready_text));
    state.set_ax_ok_lbl.setHidden(!ax_ok);
    state.set_grant_ax_btn.setHidden(ax_ok);
    state.set_recheck_btn.setHidden(mic_ok && ax_ok);
}

fn set_prof_status(state: &HomeState, text: &str, ok: Option<bool>) {
    state.prof_status_lbl.setStringValue(&NSString::from_str(text));
    state.target.ivars().prof_status_ok.set(ok);
    tint_prof_status(state, &palette(is_dark_view(&state.console_card)));
}

fn tint_prof_status(state: &HomeState, p: &Palette) {
    let col = match state.target.ivars().prof_status_ok.get() {
        Some(true) => &p.ready_text,
        Some(false) => &p.danger,
        None => &p.text_secondary,
    };
    state.prof_status_lbl.setTextColor(Some(col));
}

fn badge_for_profile(cfg: &TranslationConfig, index: usize) -> String {
    let mut temp = cfg.clone();
    temp.enabled = true;
    if let Some(prof) = temp.profiles.get_mut(index) {
        prof.enabled = true;
        temp.active_id = Some(prof.id.clone());
    }
    temp.badge()
}

fn read_profile_form(state: &HomeState) {
    let mut guard = state.target.ivars().prof_draft.borrow_mut();
    let Some(cfg) = guard.as_mut() else { return };
    cfg.enabled = state.prof_enable_sw.is_on();
    cfg.remember = state.prof_remember_sw.is_on();
    cfg.cycle_shortcut = state.prof_cycle_field.stringValue().to_string().trim().to_owned();
    cfg.timeout_secs = state.prof_timeout_field.stringValue().to_string().trim().parse().unwrap_or(0);
    let idx = state.target.ivars().prof_index.get().min(cfg.profiles.len().saturating_sub(1));
    if let Some(profile) = cfg.profiles.get_mut(idx) {
        profile.offline = state.prof_engine.ivars().selected.get() == 1;
        profile.enabled = state.prof_active_sw.is_on();
        profile.in_cycle = state.prof_in_cycle_sw.is_on();
        profile.name = state.prof_name_field.stringValue().to_string().trim().to_owned();
        profile.target = state.prof_target_field.stringValue().to_string().trim().to_owned();
        profile.shortcut = state.prof_shortcut_field.stringValue().to_string().trim().to_owned();
        profile.instruction = state.prof_instr_field.stringValue().to_string().trim().to_owned();
    }
}

fn update_prof_badge_and_list(state: &HomeState) {
    let guard = state.target.ivars().prof_draft.borrow();
    let Some(cfg) = guard.as_ref() else { return };
    let idx = state.target.ivars().prof_index.get().min(cfg.profiles.len().saturating_sub(1));
    state.prof_select_pop.removeAllItems();
    for (i, profile) in cfg.profiles.iter().enumerate() {
        let badge = badge_for_profile(cfg, i);
        let mark = if profile.enabled && profile.in_cycle {
            ""
        } else if !profile.enabled {
            " (off)"
        } else {
            " (direct only)"
        };
        state.prof_select_pop.addItemWithTitle(&NSString::from_str(&format!(
            "{}. {} [{}]{}",
            i + 1,
            profile.name,
            badge,
            mark
        )));
    }
    state.prof_select_pop.selectItemAtIndex(idx as isize);
    let badge = badge_for_profile(cfg, idx);
    state.prof_badge_lbl.setStringValue(&NSString::from_str(&format!("Menu badge: {badge}")));
    state.prof_reset_btn.set_title(cfg.reset_label(idx));
}

fn set_profile_engine(state: &HomeState, offline: bool) {
    state.prof_engine.set_selected(usize::from(offline));
    state.prof_instr_lbl.setHidden(offline);
    state.prof_instr_field.setHidden(offline);
    state.prof_offline_hint.setHidden(!offline);
    state.prof_timeout_lbl.setHidden(offline);
    state.prof_timeout_field.setHidden(offline);
    state.prof_provider_lbl.setHidden(offline);
}

fn show_profile_index(state: &HomeState, index: usize) {
    state.target.invalidate_sample();
    cancel_active_capture(state);
    let (clamped, profile) = {
        let guard = state.target.ivars().prof_draft.borrow();
        let Some(cfg) = guard.as_ref() else { return };
        if cfg.profiles.is_empty() {
            return;
        }
        let clamped = index.min(cfg.profiles.len() - 1);
        (clamped, cfg.profiles[clamped].clone())
    };
    state.target.ivars().prof_index.set(clamped);
    update_prof_badge_and_list(state);
    set_profile_engine(state, profile.offline);
    state.prof_active_sw.set_on(profile.enabled);
    state.prof_in_cycle_sw.set_on(profile.in_cycle);
    state.prof_name_field.setStringValue(&NSString::from_str(&profile.name));
    state.prof_target_field.setStringValue(&NSString::from_str(&profile.target));
    state.prof_shortcut_field.setStringValue(&NSString::from_str(&profile.shortcut));
    state.prof_instr_field.setStringValue(&NSString::from_str(&profile.instruction));
}

fn sync_profiles_from_view(state: &HomeState, v: &View) {
    state.prof_provider_lbl.setStringValue(&NSString::from_str(&format!(
        "Shared provider · {} · {}",
        v.ai_polish.model, v.ai_polish.endpoint
    )));
    let hint = v.translation.switch_hint(&v.chord);
    state.prof_intro_lbl.setStringValue(&NSString::from_str(&format!(
        "Choose AI or Offline for each profile. Translation happens before typing. {hint}"
    )));
    state.prof_guide_tip.setStringValue(&NSString::from_str(&hint));

    let dirty = state.target.ivars().prof_dirty.get();
    let saving = state.target.ivars().prof_saving.borrow().is_some();
    if !dirty && !saving && state.target.ivars().recording.get() == RecordTarget::None {
        let mut cfg = v.translation.clone();
        if cfg.profiles.is_empty() {
            cfg.profiles = TranslationConfig::default().profiles;
        }
        if let Some(draft) = state.target.ivars().prof_draft.borrow_mut().as_mut() {
            draft.active_id.clone_from(&cfg.active_id);
            if *draft == cfg { return; }
        }
        state.prof_enable_sw.set_on(cfg.enabled);
        state.prof_remember_sw.set_on(cfg.remember);
        state.prof_cycle_field.setStringValue(&NSString::from_str(&cfg.cycle_shortcut));
        state.prof_timeout_field.setStringValue(&NSString::from_str(&cfg.timeout_secs.to_string()));
        let idx = state.target.ivars().prof_index.get().min(cfg.profiles.len().saturating_sub(1));
        *state.target.ivars().prof_draft.borrow_mut() = Some(cfg);
        show_profile_index(state, idx);
    }
}

fn move_selected_profile(state: &HomeState, delta: isize) {
    read_profile_form(state);
    let next_idx = {
        let mut guard = state.target.ivars().prof_draft.borrow_mut();
        let Some(cfg) = guard.as_mut() else { return };
        let cur = state.target.ivars().prof_index.get().min(cfg.profiles.len().saturating_sub(1));
        cfg.move_profile(cur, delta)
    };
    state.target.ivars().prof_dirty.set(true);
    show_profile_index(state, next_idx);
    set_prof_status(state, "Order updated — click Save Profiles to apply.", None);
}

fn add_new_profile(state: &HomeState) {
    read_profile_form(state);
    let next_idx = {
        let mut guard = state.target.ivars().prof_draft.borrow_mut();
        let Some(cfg) = guard.as_mut() else { return };
        cfg.add()
    };
    state.target.ivars().prof_dirty.set(true);
    show_profile_index(state, next_idx);
    set_prof_status(state, "New profile added — edit details and click Save Profiles.", None);
}

fn reset_selected_profile(state: &HomeState) {
    read_profile_form(state);
    let next_idx = {
        let mut guard = state.target.ivars().prof_draft.borrow_mut();
        let Some(cfg) = guard.as_mut() else { return };
        let cur = state.target.ivars().prof_index.get().min(cfg.profiles.len().saturating_sub(1));
        cfg.reset_or_delete(cur)
    };
    state.target.ivars().prof_dirty.set(true);
    show_profile_index(state, next_idx);
    set_prof_status(state, "Profile updated — click Save Profiles to apply.", None);
}

fn test_selected_profile(state: &HomeState) {
    let rev = state.target.invalidate_sample();
    cancel_active_capture(state);
    read_profile_form(state);
    let (primary, provider) = LAST_VIEW.with(|v| {
        let view = v.borrow();
        (view.chord.clone(), view.ai_polish.clone())
    });
    let (profile, seconds) = {
        let guard = state.target.ivars().prof_draft.borrow();
        let Some(cfg) = guard.as_ref() else { return };
        if let Err(error) = cfg.validated_bindings(&primary) {
            set_prof_status(state, &error, Some(false));
            return;
        }
        let idx = state.target.ivars().prof_index.get().min(cfg.profiles.len().saturating_sub(1));
        (cfg.profiles[idx].clone(), cfg.timeout_secs)
    };
    set_prof_status(state, "Translating a sample…", None);
    let worker = std::thread::Builder::new().name(String::from("walkie-profile-test"));
    let worker = if profile.offline { worker.stack_size(8 * 1024 * 1024) } else { worker };
    let _ = worker.spawn(move || {
        let result = translation::test_profile(&provider, &profile, seconds);
        DispatchQueue::main().exec_async(move || {
            HOME.with(|cell| {
                let guard = cell.borrow();
                let Some(s) = guard.as_ref() else { return };
                if s.target.ivars().prof_revision.get() == rev {
                    let ok = result.is_ok();
                    set_prof_status(s, &result.unwrap_or_else(|error| error), Some(ok));
                }
            });
        });
    });
}

fn save_profiles_form(state: &HomeState) {
    state.target.invalidate_sample();
    if state.target.ivars().prof_saving.borrow().is_some() {
        return;
    }
    cancel_active_capture(state);
    read_profile_form(state);
    let primary = LAST_VIEW.with(|v| v.borrow().chord.clone());
    let cfg = {
        let guard = state.target.ivars().prof_draft.borrow();
        let Some(cfg) = guard.as_ref() else { return };
        if let Err(error) = cfg.validated_bindings(&primary) {
            set_prof_status(state, &error, Some(false));
            return;
        }
        cfg.clone()
    };
    match cfg.submit(&state.target.ivars().tx) {
        Ok(id) => {
            *state.target.ivars().prof_saving.borrow_mut() = Some((id, cfg));
            set_prof_status(state, "Saving…", None);
        }
        Err(error) => set_prof_status(state, &error, Some(false)),
    }
}

pub fn refresh_permissions() {
    DispatchQueue::main().exec_async(|| {
        HOME.with(|cell| {
            if let Some(state) = cell.borrow().as_ref() {
                refresh_inline_permissions(state);
            }
        });
    });
}

pub fn profiles_saved(id: u64, result: Result<(), String>) {
    DispatchQueue::main().exec_async(move || {
        HOME.with(|cell| {
            let guard = cell.borrow();
            let Some(s) = guard.as_ref() else { return };
            let matches = matches!(s.target.ivars().prof_saving.borrow().as_ref(), Some((pending, _)) if *pending == id);
            if !matches {
                return;
            }
            let (_, snapshot) = s.target.ivars().prof_saving.borrow_mut().take().unwrap();
            read_profile_form(s);
            let same = s.target.ivars().prof_draft.borrow().as_ref() == Some(&snapshot);
            match result {
                Err(error) => set_prof_status(s, &error, Some(false)),
                Ok(()) if same => {
                    s.target.ivars().prof_dirty.set(false);
                    set_prof_status(s, "✓ Translation profiles saved.", Some(true));
                }
                Ok(()) => {
                    s.target.ivars().prof_dirty.set(true);
                    set_prof_status(s, "Saved. Newer edits have not been saved yet.", None);
                }
            }
        });
    });
}

fn apply_smart_subtab(state: &HomeState, idx: usize) {
    let clamped = idx.min(state.smart_subpanes.len().saturating_sub(1));
    for (i, sp) in state.smart_subpanes.iter().enumerate() {
        sp.setHidden(i != clamped);
    }
}

fn apply_ai_subtab(state: &HomeState, idx: usize) {
    cancel_active_capture(state);
    let clamped = idx.min(state.ai_subpanes.len().saturating_sub(1));
    state.ai_sub_seg.set_selected(clamped);
    for (i, sp) in state.ai_subpanes.iter().enumerate() {
        sp.setHidden(i != clamped);
    }
    if clamped == 2
        && let Some(mtm) = MainThreadMarker::new()
    {
        let (entries, stats) = ai_polish::activity_snapshot();
        LAST_VIEW.with(|cell| {
            let mut v = cell.borrow_mut();
            v.ai_activity = entries;
            v.ai_activity_stats = stats;
            let p = palette(is_dark_view(&state.console_card));
            rebuild_ai_activity_list(mtm, state, &v, &p);
        });
    }
}

fn apply_theme(window: &NSWindow, theme: ThemeMode) {
    match theme {
        ThemeMode::System => window.setAppearance(None),
        ThemeMode::Light => {
            if let Some(a) = unsafe { NSAppearance::appearanceNamed(NSAppearanceNameAqua) } {
                window.setAppearance(Some(&a));
            }
        }
        ThemeMode::Dark => {
            if let Some(a) = unsafe { NSAppearance::appearanceNamed(NSAppearanceNameDarkAqua) } {
                window.setAppearance(Some(&a));
            }
        }
    }
}

/// Badge tone for a published status: failures must never look like a green "Ready".
fn status_tone(status: &str, needs_permission: bool) -> BadgeTone {
    const PROBLEMS: &[&str] = &[
        "Permissions", "Could not", "disconnected", "needed", "Not saved", "stopped", "error",
    ];
    if needs_permission || PROBLEMS.iter().any(|p| status.contains(p)) {
        BadgeTone::Warning
    } else if status.starts_with("Listening") {
        BadgeTone::Listening
    } else {
        BadgeTone::Ready
    }
}

fn apply_status(state: &HomeState, v: &View) {
    let lang_tag = if v.lang_mode.eq_ignore_ascii_case("auto") {
        "Auto"
    } else {
        v.lang_mode.as_str()
    };
    let tone = status_tone(&v.status, v.permission_note.is_some());
    let perm_clickable = tone == BadgeTone::Warning && v.permission_note.is_some();
    let short_status = if perm_clickable {
        String::from("Permissions needed ›")
    } else {
        format!("{} · {}", v.status, lang_tag)
    };
    state.status_badge.update(short_status, tone);
    state.status_badge.set_clickable(perm_clickable);
    state.keycap_strip.update(&v.chord, tone == BadgeTone::Listening);

    // Keep the console detail focused on dictation state (don't repeat the permission banner).
    let console_msg = if v.permission_note.is_some() {
        "Click Permissions needed to review access in Settings."
    } else {
        &v.detail
    };
    state.console_detail_lbl.setStringValue(&NSString::from_str(console_msg));
}

fn apply_weekly(state: &HomeState, v: &View) {
    state
        .stat_words_lbl
        .setStringValue(&NSString::from_str(&v.weekly.total_words.to_string()));
    state
        .stat_dicts_lbl
        .setStringValue(&NSString::from_str(&v.weekly.total_dictations.to_string()));
    state
        .stat_wpm_lbl
        .setStringValue(&NSString::from_str(&v.weekly.avg_wpm.to_string()));
    state.weekly_bars.update(&v.weekly);
}

pub(super) fn refresh_weekly(stats: WeeklyStats) {
    DispatchQueue::main().exec_async(move || {
        LAST_VIEW.with_borrow_mut(|v| v.weekly = stats);
        with_open_window(apply_weekly);
    });
}

fn apply_view(mtm: MainThreadMarker, state: &HomeState, v: &View) {
    apply_theme(&state.window, v.theme);
    apply_status(state, v);

    let has_perm = v.permission_note.is_some();
    if let Some(note) = &v.permission_note {
        state.perm_label.setStringValue(&NSString::from_str(note));
    }
    layout_studio(state, has_perm);

    state.console_hf_sw.set_on(v.hands_free_double_tap);
    state.console_live_sw.set_on(v.live);
    state.console_lat_sw.set_on(v.latinize_english_terms);
    state.console_snd_sw.set_on(v.sound_cues);

    apply_weekly(state, v);

    state
        .quick_style_seg
        .set_selected(v.styles.get(AppCategory::Other).to_index());
    let ai_btn_lbl = if v.ai_polish.enabled {
        format!("AI Polish: On ({}) →", v.ai_polish.model)
    } else {
        String::from("AI Polish: Off (Configure) →")
    };
    state.studio_ai_btn.set_title(&ai_btn_lbl);

    rebuild_recent_list(mtm, state, v);

    // History
    state.hist_enable_sw.set_on(v.history_enabled);
    state.hist_raw_sw.set_on(v.store_raw_text);
    // Each history row owns a native view and hover tracking area. Only build
    // the list when it is visible, using the latest snapshot on tab entry.
    if state.target.ivars().tab.get() == TAB_HISTORY {
        rebuild_history_list(state, v, true);
    }

    // Styles & AI summary
    for (i, cat) in AppCategory::ALL.iter().enumerate() {
        if let Some(seg) = state.style_segs.get(i) {
            seg.set_selected(v.styles.get(*cat).to_index());
        }
    }
    let styles_ai_txt = if v.ai_polish.enabled {
        format!(
            "Active: {} ({}). Formal{} dictations use your custom AI endpoint.",
            v.ai_polish.model,
            match v.ai_polish.provider {
                AiProvider::OpenAiCompat => "Custom HTTPS API",
                AiProvider::Ollama => "Local Server",
            },
            if v.ai_polish.enhance_clean { " & Clean" } else { "" }
        )
    } else {
        String::from(
            "Ordinary polish is off. Translation Profiles use their own switch.",
        )
    };
    state.styles_ai_summary.setStringValue(&NSString::from_str(&styles_ai_txt));

    // AI Polish page
    let active = v.translation.active_index().and_then(|i| v.translation.profiles.get(i));
    if v.translation_enabled && active.is_some_and(|profile| profile.offline) {
        state.ai_status_badge.update("Offline · tinytranslate".into(), BadgeTone::Ready);
    } else if v.ai_polish.enabled || (v.translation_enabled && active.is_some()) {
        let mode_lbl = match v.ai_polish.provider {
            AiProvider::OpenAiCompat => "Active · Custom API",
            AiProvider::Ollama => "Active · Local Server",
        };
        state.ai_status_badge.update(mode_lbl.to_owned(), BadgeTone::Ready);
    } else {
        state
            .ai_status_badge
            .update(String::from("Off · 100% Offline"), BadgeTone::Neutral);
    }
    state.ai_enable_sw.set_on(v.ai_polish.enabled);
    state.ai_clean_sw.set_on(v.ai_polish.enhance_clean);
    state.ai_latinize_sw.set_on(v.latinize_english_terms);
    if !state.target.ivars().ai_fields_loaded.replace(true) {
        state.ai_provider_pop.selectItemAtIndex(match v.ai_polish.provider {
            AiProvider::OpenAiCompat => 0,
            AiProvider::Ollama => 1,
        });
        state
            .ai_endpoint_field
            .setStringValue(&NSString::from_str(&v.ai_polish.endpoint));
        state
            .ai_model_field
            .setStringValue(&NSString::from_str(&v.ai_polish.model));
        state
            .ai_env_field
            .setStringValue(&NSString::from_str(&v.ai_polish.api_key_env));
    }
    let saved_timeout = v.ai_polish.effective_timeout_secs();
    if state.target.ivars().ai_timeout_loaded.get() != Some(saved_timeout) {
        state.target.ivars().ai_timeout_loaded.set(Some(saved_timeout));
        state
            .ai_timeout_field
            .setStringValue(&NSString::from_str(&saved_timeout.to_string()));
    }
    let p = palette(is_dark_view(&state.console_card));
    state.perm_label.setTextColor(Some(&p.warn_text));
    for lbl in &state.accent_labels {
        lbl.setTextColor(Some(&p.accent_text));
    }
    tint_prof_status(state, &p);
    if v.ai_has_saved_key {
        state
            .ai_key_badge
            .setStringValue(&NSString::from_str("✓ API key saved securely (0600 outside config.json)."));
        state.ai_key_badge.setTextColor(Some(&p.ready_text));
        state.ai_clear_key_btn.set_enabled(true);
    } else {
        state.ai_key_badge.setStringValue(&NSString::from_str(
            "No API key saved yet (optional for local Ollama; paste key above and Save).",
        ));
        state.ai_key_badge.setTextColor(Some(&NSColor::secondaryLabelColor()));
        state.ai_clear_key_btn.set_enabled(false);
    }
    if let Some(status) = &v.ai_test_status {
        let line = ai_status_line(status, ai_connection_pending(state, &v.ai_polish));
        state.ai_test_lbl.setStringValue(&NSString::from_str(line));
    }
    let shown = state.ai_test_lbl.stringValue().to_string();
    if shown == AI_EDITS_PENDING {
        state.ai_test_lbl.setTextColor(Some(&p.warn_text));
    } else {
        set_message_color(&state.ai_test_lbl, message_ok(&shown), &p);
    }

    // AI Activity subtab
    rebuild_ai_activity_list(mtm, state, v, &p);

    // Vocabulary & Snippets
    state.latinize_sw.set_on(v.latinize_english_terms);
    let packs_note = v.ai_polish.vocabulary_note(v.latinize_english_terms);
    state
        .vocab_packs_note
        .setStringValue(&NSString::from_str(packs_note));
    for (i, pack) in VOCAB_PACKS.iter().enumerate() {
        if let Some(sw) = state.pack_sws.get(i) {
            let on = v.enabled_vocab_packs.iter().any(|id| id == pack.id);
            sw.set_on(on);
            sw.set_enabled(v.latinize_english_terms);
        }
    }
    rebuild_vocab_list(mtm, state, v);
    rebuild_snippets_list(mtm, state, v);

    // Languages
    let lm_idx = match v.lang_mode.to_ascii_lowercase().as_str() {
        "fa" => 1,
        "en" => 2,
        "ar" => 3,
        "ru" => 4,
        "zh" | "zh-hans" | "zh-hant" => 5,
        "es" => 6,
        "fr" => 7,
        "de" => 8,
        "tr" => 9,
        _ => 0,
    };
    state.lang_mode_pop.selectItemAtIndex(lm_idx);
    let downloading_any = v.download.is_some();
    let can_remove_any = v.installed.len() > 1;
    for row in &state.pack_rows {
        let is_installed = v.installed.iter().any(|f| f == row.file);
        let is_removable = can_remove_any && v.removable.iter().any(|f| f == row.file);
        if let Some((file, got, total)) = &v.download && file == row.file {
            row.show_progress(*got, *total);
            row.status_label.setTextColor(Some(&p.accent_text));
            row.download_btn.setHidden(true);
            row.remove_btn.setHidden(true);
        } else if is_installed {
            row.download_btn.setHidden(true);
            row.status_label.setTextColor(Some(&p.ready_text));
            if is_removable {
                row.status_label.setStringValue(&NSString::from_str("Installed"));
                row.remove_btn.setHidden(false);
            } else {
                let updated = v.updated_builtins.iter().any(|f| f == row.file);
                row.status_label
                    .setStringValue(&NSString::from_str(if updated { "Updated" } else { "Built-in" }));
                row.remove_btn.setHidden(true);
            }
        } else {
            row.status_label.setStringValue(&NSString::from_str(""));
            row.download_btn.setHidden(false);
            row.download_btn.set_enabled(!downloading_any);
            row.remove_btn.setHidden(true);
        }
    }

    // Profiles (inline)
    sync_profiles_from_view(state, v);

    // Settings (inline)
    if state.target.ivars().recording.get() != RecordTarget::PrimaryShortcut
        && crate::app::shortcut_changed(&mut state.target.ivars().set_chord_loaded.borrow_mut(), &v.chord)
    {
        state.set_chord_field.setStringValue(&NSString::from_str(&v.chord));
    }
    let (mic_rows, mic_sel) = mic_choices(&v.devices, v.device.as_deref());
    if *state.target.ivars().mic_rows.borrow() != mic_rows {
        state.set_mic_pop.removeAllItems();
        for (title, _) in &mic_rows {
            state.set_mic_pop.addItemWithTitle(&NSString::from_str(title));
        }
        *state.target.ivars().mic_rows.borrow_mut() = mic_rows;
    }
    state.set_mic_pop.selectItemAtIndex(mic_sel as isize);
    if state.target.ivars().tab.get() == TAB_SETTINGS {
        refresh_inline_permissions(state);
    }
    state.set_hands_free_sw.set_on(v.hands_free_double_tap);
    state.set_sound_sw.set_on(v.sound_cues);
    state.set_live_sw.set_on(v.live);
    state.set_autostart_sw.set_on(v.autostart);
    state.set_delivery_pop.selectItemAtIndex(match v.delivery_mode {
        DeliveryMode::DirectType => 0,
        DeliveryMode::ClipboardPaste => 1,
    });
    state.set_theme_pop.selectItemAtIndex(match v.theme {
        ThemeMode::System => 0,
        ThemeMode::Light => 1,
        ThemeMode::Dark => 2,
    });
    let norm_color = config::normalize_active_icon_color(&v.active_icon_color);
    for (i, (_, preset_val, _)) in config::ACTIVE_ICON_PRESETS.iter().enumerate() {
        if let Some(sw) = state.set_color_swatches.get(i) {
            sw.set_selected(norm_color.eq_ignore_ascii_case(preset_val));
        }
    }
    if let Some(upd) = &v.update_status {
        state.set_update_lbl.setStringValue(&NSString::from_str(upd));
    }
    state
        .set_model_check_btn
        .set_enabled(!v.model_updating && v.download.is_none());
    let show_model_update = v.model_updates_ready > 0 && !v.model_updating && v.download.is_none();
    state.set_model_update_btn.setHidden(!show_model_update);
    state.set_model_update_btn.set_enabled(show_model_update);
    if let Some(upd) = &v.model_update_status {
        state.set_model_update_lbl.setStringValue(&NSString::from_str(upd));
        set_message_color(&state.set_model_update_lbl, message_ok(upd), &p);
    } else {
        state
            .set_model_update_lbl
            .setStringValue(&NSString::from_str("Speech models: dkaraush/tinyasr (GitHub)"));
        state
            .set_model_update_lbl
            .setTextColor(Some(&NSColor::secondaryLabelColor()));
    }
}

fn set_message_color(field: &NSTextField, ok: Option<bool>, p: &Palette) {
    match ok {
        Some(true) => field.setTextColor(Some(&p.ready_text)),
        Some(false) => field.setTextColor(Some(&p.danger)),
        None => field.setTextColor(Some(&NSColor::secondaryLabelColor())),
    }
}

fn fingerprint(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Everything the window shows about one dictation.
fn entry_fingerprint(e: &HistoryEntry) -> u64 {
    fingerprint((
        e.id, e.ts, &e.app_name, e.category, e.style, &e.raw_text, &e.final_text, e.words, e.ok, &e.note,
    ))
}

/// Swap a rebuilt list in, keeping the reader's scroll position when asked.
fn replace_document(scroll: &NSScrollView, doc: &NSView, keep_scroll: bool) {
    let clip = scroll.contentView();
    let old_y = if keep_scroll { clip.bounds().origin.y } else { 0.0 };
    scroll.setDocumentView(Some(doc));
    let max_y = (doc.frame().size.height - clip.bounds().size.height).max(0.0);
    clip.scrollToPoint(NSPoint::new(0.0, old_y.clamp(0.0, max_y)));
    scroll.reflectScrolledClipView(&clip);
}

/// The row that takes the selection when `removed` goes away: the one below, else the one above.
fn neighbour_id(rows: &[(u64, usize)], removed: u64) -> Option<u64> {
    let pos = rows.iter().position(|&(id, _)| id == removed)?;
    rows.get(pos + 1).or_else(|| pos.checked_sub(1).and_then(|i| rows.get(i))).map(|r| r.0)
}

/// `spoken → written` for a left-to-right label. The isolates keep a Persian side from
/// reordering the arrow or the other side.
fn rule_text(spoken: &str, written: &str) -> String {
    let isolate = |s: &str| format!("\u{2068}{}\u{2069}", s.replace(['\r', '\n'], " "));
    format!("{}  →  {}", isolate(spoken), isolate(written))
}

fn make_rule_label(mtm: MainThreadMarker, frame: NSRect, spoken: &str, written: &str) -> Retained<NSTextField> {
    let text = rule_text(spoken, written);
    let lbl = make_label(mtm, frame, &text, 13.0, 0.0, &NSColor::labelColor());
    if polish::has_persian(&text) {
        lbl.setFont(Some(&crate::platform::macos::persian_font(13.0)));
    }
    lbl.setBaseWritingDirection(NSWritingDirection::LeftToRight);
    lbl.setAlignment(NSTextAlignment::Left);
    lbl
}

fn select_history(state: &HomeState, id: Option<u64>) {
    state.target.ivars().selected_history_id.set(id);
    for row in state.target.ivars().history_row_views.borrow().iter() {
        row.set_selected(Some(row.ivars().entry_id) == id);
    }
    refresh_history_detail(state);
}

fn rebuild_recent_list(mtm: MainThreadMarker, state: &HomeState, v: &View) {
    if v.history.is_empty() {
        state.recent_empty_lbl.setStringValue(&NSString::from_str(&format!(
            "No dictations yet — hold {} in any app and speak.",
            v.chord
        )));
        state.recent_empty_lbl.setHidden(false);
        state.recent_scroll.setHidden(true);
        return;
    }
    state.recent_empty_lbl.setHidden(true);
    state.recent_scroll.setHidden(false);

    let items: Vec<&HistoryEntry> = v.history.iter().rev().take(10).map(Arc::as_ref).collect();
    let row_h = 52.0;
    let size = state.recent_scroll.frame().size;
    let key = fingerprint((
        size.width.to_bits(),
        size.height.to_bits(),
        items.iter().map(|e| entry_fingerprint(e)).collect::<Vec<_>>(),
    ));
    if state.target.ivars().recent_key.replace(Some(key)) == Some(key) {
        return;
    }
    let w = size.width;
    let total_h = ((items.len() as f64) * row_h).max(state.recent_scroll.frame().size.height);
    let doc = SurfaceCardView::with_tone(
        mtm,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, total_h)),
        CardTone::Surface,
        0.0,
    );
    doc.set_hairlines((1..items.len()).map(|i| i as f64 * row_h).collect());
    let muted = NSColor::secondaryLabelColor();
    for (i, e) in items.iter().enumerate() {
        let y = (i as f64) * row_h;
        let meta = format!("{} · {} · {}", e.app_name, history::format_hhmm(e.ts), e.style.label());
        doc.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(6.0, y + 6.0), NSSize::new(w - 102.0, 15.0)),
            &meta,
            11.0,
            0.0,
            &muted,
        ));
        let txt = make_label(
            mtm,
            NSRect::new(NSPoint::new(6.0, y + 23.0), NSSize::new(w - 102.0, 22.0)),
            "",
            13.0,
            0.0,
            &NSColor::labelColor(),
        );
        txt.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        set_bidi_label(&txt, &e.final_text.chars().take(160).collect::<String>(), 13.0);
        doc.addSubview(&txt);
        doc.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(w - 84.0, y + 12.0), NSSize::new(60.0, 26.0)),
            "Copy",
            ButtonKind::Quiet,
            PillAction::CopyRecent(i),
        ));
    }
    replace_document(&state.recent_scroll, &doc, true);
}

// The store publishes immutable snapshots. A weak reference lets us skip
// filtering and hashing unchanged transcripts without retaining deleted text.
struct HistoryListKey {
    source: Weak<Vec<Arc<HistoryEntry>>>,
    query: String,
    category: usize,
    enabled: bool,
    retention_days: u32,
}

impl HistoryListKey {
    fn new(v: &View, query: String, category: usize) -> Self {
        Self {
            source: Arc::downgrade(&v.history), query, category,
            enabled: v.history_enabled, retention_days: v.retention_days,
        }
    }

    fn matches(&self, v: &View, query: &str, category: usize) -> bool {
        self.enabled == v.history_enabled
            && self.retention_days == v.retention_days
            && self.category == category
            && self.query == query
            && self.source.ptr_eq(&Arc::downgrade(&v.history))
    }
}

const HISTORY_ROW_HEIGHT: f64 = 60.0;

fn history_viewport(y: f64, height: f64, count: usize) -> std::ops::Range<usize> {
    let first = (y.max(0.0) / HISTORY_ROW_HEIGHT).floor() as usize;
    let end = ((y + height).max(0.0) / HISTORY_ROW_HEIGHT).ceil() as usize;
    // Include two rows of overscan on each side during continuous scrolling.
    first.saturating_sub(2).min(count)..end.saturating_add(2).min(count)
}

// Keep the full scroll range and search index, but create AppKit controls and
// tracking areas only for the visible rows. Scrolling reuses overlapping rows.
fn update_visible_history(state: &HomeState, v: &View) {
    let iv = state.target.ivars();
    let key = iv.history_key.borrow();
    let Some(key) = key.as_ref() else { return };
    if !key.source.ptr_eq(&Arc::downgrade(&v.history)) { return; }
    let Some(doc) = state.hist_scroll.documentView() else { return };
    let rows = iv.filtered_rows.borrow();
    let clip = state.hist_scroll.contentView().bounds();
    let visible = history_viewport(clip.origin.y, clip.size.height, rows.len());
    let Ok(mut views) = iv.history_row_views.try_borrow_mut() else { return };
    views.retain(|row| {
        let keep = rows[visible.clone()].iter().any(|&(id, _)| id == row.ivars().entry_id);
        if !keep { row.removeFromSuperview(); }
        keep
    });
    for i in visible {
        let (id, index) = rows[i];
        if views.iter().any(|row| row.ivars().entry_id == id) { continue; }
        let e = &v.history[index];
        let status = if e.ok { "" } else { " · Not typed" };
        let meta = format!("{} · {} · {}{status}", e.app_name, history::history_time(e.ts), e.style.label());
        let frame = NSRect::new(
            NSPoint::new(0.0, i as f64 * HISTORY_ROW_HEIGHT),
            NSSize::new(doc.frame().size.width - 18.0, HISTORY_ROW_HEIGHT - 6.0),
        );
        let row = HistoryRowView::new(
            state.window.mtm(), frame, id, meta, e.final_text.chars().take(160).collect(),
            e.ok, iv.selected_history_id.get() == Some(id),
        );
        doc.addSubview(&row);
        views.push(row);
    }
}

fn rebuild_history_list(state: &HomeState, v: &View, keep_scroll: bool) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let query = state.hist_search_field.stringValue().to_string().trim().to_ascii_lowercase();
    let cat_idx = state.target.ivars().hist_category.get();
    let key = &state.target.ivars().history_key;
    if key.borrow().as_ref().is_some_and(|k| k.matches(v, &query, cat_idx)) {
        return;
    }
    let cat_filter = if cat_idx == 0 {
        None
    } else {
        AppCategory::ALL.get(cat_idx - 1).copied()
    };

    let filtered: Vec<_> = v.history.iter().enumerate().rev()
        .filter(|(_, e)| cat_filter.is_none_or(|c| e.category == c))
        .filter(|(_, e)| {
            query.is_empty()
                || e.final_text.to_ascii_lowercase().contains(&query)
                || e.app_name.to_ascii_lowercase().contains(&query)
        })
        .map(|(i, e)| (e.id, i))
        .collect();

    let iv = state.target.ivars();
    let active = iv.selected_history_id.get()
        .filter(|id| filtered.iter().any(|r| r.0 == *id))
        .or_else(|| filtered.first().map(|r| r.0));
    iv.selected_history_id.set(active);
    let count = filtered.len();
    state.hist_summary.setStringValue(&NSString::from_str(&history::history_summary(
        count, v.history.len(), v.history_enabled, v.retention_days,
    )));
    // Swapping documents triggers synchronous bounds changes. Don't use the
    // old index with a new document while AppKit restores the scroll offset.
    key.take();
    *iv.filtered_rows.borrow_mut() = filtered;
    iv.history_row_views.borrow_mut().clear();
    let frame_w = state.hist_scroll.frame().size.width;
    let total_h = ((count.max(1) as f64) * HISTORY_ROW_HEIGHT + 6.0).max(state.hist_scroll.frame().size.height);
    let doc = FlippedView::new(
        mtm,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(frame_w, total_h)),
    );
    if count == 0 {
        let msg = if v.history_enabled {
            "No matching dictations."
        } else {
            "Local disk history is off (only current session dictations appear here)."
        };
        let lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(8.0, 14.0), NSSize::new(frame_w - 16.0, 36.0)),
            msg,
            12.5,
            0.0,
            &NSColor::secondaryLabelColor(),
        );
        lbl.setMaximumNumberOfLines(2);
        doc.addSubview(&lbl);
    }
    replace_document(&state.hist_scroll, &doc, keep_scroll);
    *key.borrow_mut() = Some(HistoryListKey::new(v, query, cat_idx));
    update_visible_history(state, v);
    refresh_history_detail(state);
}

fn rebuild_ai_activity_list(mtm: MainThreadMarker, state: &HomeState, v: &View, p: &Palette) {
    let st = &v.ai_activity_stats;
    if let Some(avg) = st.avg_ok_ms {
        state
            .act_avg_val
            .setStringValue(&NSString::from_str(&format_duration_ms(avg)));
        let max_txt = st
            .max_ok_ms
            .map(|mx| format!("Max {}", format_duration_ms(mx)))
            .unwrap_or_default();
        state.act_avg_sub.setStringValue(&NSString::from_str(&max_txt));
    } else {
        state.act_avg_val.setStringValue(&NSString::from_str("—"));
        state
            .act_avg_sub
            .setStringValue(&NSString::from_str("No successful calls yet"));
    }

    let completed = st.ok + st.timeouts + st.errors;
    if let Some(pct) = (st.ok * 100).checked_div(completed) {
        state
            .act_rate_val
            .setStringValue(&NSString::from_str(&format!("{pct}%")));
        state
            .act_rate_val
            .setTextColor(Some(if pct >= 85 {
                &p.ready_text
            } else if pct >= 50 {
                &p.warn_text
            } else {
                &p.danger
            }));
        let rate_sub = if st.cancelled > 0 {
            format!("{} / {} ok · {} cancelled", st.ok, completed, st.cancelled)
        } else {
            format!("{} / {} succeeded", st.ok, completed)
        };
        state.act_rate_sub.setStringValue(&NSString::from_str(&rate_sub));
    } else {
        state.act_rate_val.setStringValue(&NSString::from_str("—"));
        state
            .act_rate_val
            .setTextColor(Some(&NSColor::labelColor()));
        state
            .act_rate_sub
            .setStringValue(&NSString::from_str("No completed requests yet"));
    }

    let fails = st.timeouts + st.errors;
    state
        .act_fail_val
        .setStringValue(&NSString::from_str(&fails.to_string()));
    state.act_fail_val.setTextColor(Some(if fails == 0 {
        &p.ready_text
    } else if st.errors > 0 {
        &p.danger
    } else {
        &p.warn_text
    }));
    state.act_fail_sub.setStringValue(&NSString::from_str(&format!(
        "{} timeout · {} error",
        st.timeouts, st.errors
    )));

    let cur_to = v.ai_polish.effective_timeout_secs();
    state
        .act_to_val
        .setStringValue(&NSString::from_str(&format!("{cur_to} s")));
    if let Some(rec) = st.recommended_timeout_secs {
        if rec > cur_to {
            state
                .act_to_sub
                .setStringValue(&NSString::from_str(&format!("Suggested: {rec} s (raise)")));
            state.act_to_sub.setTextColor(Some(&p.warn_text));
            state
                .act_apply_to_btn
                .set_title(&format!("Set Polish to {rec} s"));
            state.act_apply_to_btn.setHidden(false);
        } else {
            state
                .act_to_sub
                .setStringValue(&NSString::from_str(&format!("Within budget (rec. {rec} s)")));
            state.act_to_sub.setTextColor(Some(&p.ready_text));
            state.act_apply_to_btn.setHidden(true);
        }
    } else {
        state
            .act_to_sub
            .setStringValue(&NSString::from_str("Adjustable in Provider & Polish"));
        state
            .act_to_sub
            .setTextColor(Some(&NSColor::secondaryLabelColor()));
        state.act_apply_to_btn.setHidden(true);
    }
    state.act_clear_btn.set_enabled(!v.ai_activity.is_empty());

    let key = fingerprint((p.dark, format!("{:?}", v.ai_activity)));
    if state.target.ivars().activity_key.replace(Some(key)) == Some(key) {
        return;
    }
    let frame_w = state.act_scroll.frame().size.width;
    let row_h = 54.0;
    let total_h = ((v.ai_activity.len().max(1) as f64) * row_h + 6.0)
        .max(state.act_scroll.frame().size.height);
    let doc = FlippedView::new(
        mtm,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(frame_w, total_h)),
    );
    if v.ai_activity.is_empty() {
        let lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(10.0, 14.0), NSSize::new(frame_w - 20.0, 36.0)),
            "No AI requests recorded yet. Dictate with AI Polish or Translation enabled, or click Test Connection.",
            12.5,
            0.0,
            &NSColor::secondaryLabelColor(),
        );
        lbl.setMaximumNumberOfLines(2);
        doc.addSubview(&lbl);
    } else {
        for (i, entry) in v.ai_activity.iter().enumerate() {
            let y = (i as f64) * row_h;
            let row = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(2.0, y + 2.0), NSSize::new(frame_w - 18.0, row_h - 6.0)),
            );
            let rw = frame_w - 18.0;
            let (badge_txt, badge_col) = match entry.status {
                AiRequestStatus::Ok => ("● OK", &p.ready_text),
                AiRequestStatus::Timeout => ("● Timeout", &p.warn_text),
                AiRequestStatus::Error => ("● Error", &p.danger),
                AiRequestStatus::Cancelled => ("● Cancelled", &p.text_secondary),
            };
            row.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(12.0, 8.0), NSSize::new(86.0, 17.0)),
                badge_txt,
                11.5,
                0.35,
                badge_col,
            ));
            let title = format!(
                "{} · {}   ·   {}",
                entry.kind.label(),
                entry.label,
                history::format_hhmmss(entry.ts)
            );
            row.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(100.0, 7.0), NSSize::new(rw - 260.0, 18.0)),
                &title,
                12.5,
                0.25,
                &NSColor::labelColor(),
            ));
            let dur_txt = format!(
                "{} / {} s",
                format_duration_ms(entry.duration_ms),
                entry.timeout_secs
            );
            let dur_lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(rw - 154.0, 7.0), NSSize::new(142.0, 18.0)),
                &dur_txt,
                12.5,
                0.35,
                if entry.status == AiRequestStatus::Ok {
                    &p.text_primary
                } else {
                    badge_col
                },
            );
            dur_lbl.setAlignment(NSTextAlignment::Right);
            row.addSubview(&dur_lbl);

            let sub_txt = if entry.detail.is_empty() {
                if entry.model.is_empty() {
                    String::from("Completed")
                } else {
                    entry.model.clone()
                }
            } else if entry.model.is_empty() {
                entry.detail.clone()
            } else {
                format!("{}  ·  {}", entry.model, entry.detail)
            };
            let sub_lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(12.0, 27.0), NSSize::new(rw - 24.0, 16.0)),
                &sub_txt,
                11.0,
                0.0,
                if entry.status == AiRequestStatus::Ok {
                    &p.text_secondary
                } else {
                    badge_col
                },
            );
            sub_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            row.addSubview(&sub_lbl);
            doc.addSubview(&row);
        }
    }
    replace_document(&state.act_scroll, &doc, true);
}

fn selected_history<'a>(state: &HomeState, v: &'a View) -> Option<&'a HistoryEntry> {
    let id = state.target.ivars().selected_history_id.get()?;
    // An optimistic deletion has already removed its id from the displayed list.
    let rows = state.target.ivars().filtered_rows.borrow();
    let &(_, index) = rows.iter().find(|r| r.0 == id)?;
    v.history.get(index).filter(|e| e.id == id).map(Arc::as_ref)
}

fn refresh_history_detail(state: &HomeState) {
    LAST_VIEW.with_borrow(|v| render_history_detail(state, selected_history(state, v)));
}

fn render_history_detail(state: &HomeState, entry: Option<&HistoryEntry>) {
    // Leave the text (scroll position, selection) alone while it shows the same entry.
    let key = fingerprint(entry.map(entry_fingerprint));
    if state.target.ivars().detail_key.replace(Some(key)) == Some(key) {
        return;
    }
    if let Some(e) = entry {
        let meta = format!(
            "{} ({}) · {} · {} word(s) · {}",
            e.app_name,
            e.category.short_label(),
            history::history_time(e.ts),
            e.words,
            e.style.label()
        );
        state.hist_detail_meta.setStringValue(&NSString::from_str(&meta));
        set_bidi_label(&state.hist_detail_text, &e.final_text, 14.5);
        let note = if let Some(raw) = &e.raw_text {
            format!("Raw: {raw}")
        } else {
            e.note.clone()
        };
        state.hist_detail_note.setStringValue(&NSString::from_str(&note));
    } else {
        state
            .hist_detail_meta
            .setStringValue(&NSString::from_str("Select a dictation to inspect or copy."));
        state.hist_detail_text.setStringValue(&NSString::from_str(""));
        state.hist_detail_note.setStringValue(&NSString::from_str(""));
    }
    let clip = state.hist_detail_scroll.contentView();
    let width = state.hist_detail_text.frame().size.width;
    let fit = state.hist_detail_text.sizeThatFits(NSSize::new(width, 1.0e6)).height.ceil();
    state
        .hist_detail_text
        .setFrameSize(NSSize::new(width, fit.max(clip.bounds().size.height)));
    clip.scrollToPoint(NSPoint::new(0.0, 0.0));
    state.hist_detail_scroll.reflectScrolledClipView(&clip);
}

fn rebuild_vocab_list(mtm: MainThreadMarker, state: &HomeState, v: &View) {
    let row_h = 44.0;
    let key = fingerprint(format!("{:?}", v.custom_vocab));
    if state.target.ivars().vocab_key.replace(Some(key)) == Some(key) {
        return;
    }
    state.target.ivars().vocab_removing.set(false);
    let w = state.vocab_scroll.frame().size.width;
    let total_h = ((v.custom_vocab.len().max(1) as f64) * row_h + 4.0).max(state.vocab_scroll.frame().size.height);
    let doc = SurfaceCardView::new(
        mtm,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, total_h)),
    );
    if v.custom_vocab.is_empty() {
        doc.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(w - 32.0, 20.0)),
            "No custom vocabulary rules yet. Add personal names or project terms above.",
            12.0,
            0.0,
            &NSColor::secondaryLabelColor(),
        ));
    } else {
        doc.set_hairlines((1..v.custom_vocab.len()).map(|i| i as f64 * row_h).collect());
        for (i, rule) in v.custom_vocab.iter().enumerate() {
            let y = (i as f64) * row_h;
            doc.addSubview(&make_rule_label(
                mtm,
                NSRect::new(NSPoint::new(16.0, y + 12.0), NSSize::new(w - 132.0, 20.0)),
                &rule.from,
                &rule.to,
            ));
            doc.addSubview(&PillButtonView::new(
                mtm,
                NSRect::new(NSPoint::new(w - 106.0, y + 8.0), NSSize::new(76.0, 28.0)),
                "Remove",
                ButtonKind::DangerGhost,
                PillAction::RemoveVocab(i),
            ));
        }
    }
    replace_document(&state.vocab_scroll, &doc, true);
}

fn rebuild_snippets_list(mtm: MainThreadMarker, state: &HomeState, v: &View) {
    let row_h = 46.0;
    let key = fingerprint(format!("{:?}", v.snippets));
    if state.target.ivars().snippets_key.replace(Some(key)) == Some(key) {
        return;
    }
    state.target.ivars().snippet_removing.set(false);
    let w = state.snip_scroll.frame().size.width;
    let total_h = ((v.snippets.len().max(1) as f64) * row_h + 4.0).max(state.snip_scroll.frame().size.height);
    let doc = SurfaceCardView::new(
        mtm,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, total_h)),
    );
    if v.snippets.is_empty() {
        doc.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(w - 32.0, 20.0)),
            "No voice snippets yet. Add one above (e.g. \"ایمیل من\" → your@email.com).",
            12.0,
            0.0,
            &NSColor::secondaryLabelColor(),
        ));
    } else {
        doc.set_hairlines((1..v.snippets.len()).map(|i| i as f64 * row_h).collect());
        for (i, rule) in v.snippets.iter().enumerate() {
            let y = (i as f64) * row_h;
            doc.addSubview(&make_rule_label(
                mtm,
                NSRect::new(NSPoint::new(16.0, y + 13.0), NSSize::new(w - 132.0, 20.0)),
                &rule.trigger,
                &rule.expansion,
            ));
            doc.addSubview(&PillButtonView::new(
                mtm,
                NSRect::new(NSPoint::new(w - 106.0, y + 9.0), NSSize::new(76.0, 28.0)),
                "Remove",
                ButtonKind::DangerGhost,
                PillAction::RemoveSnippet(i),
            ));
        }
    }
    replace_document(&state.snip_scroll, &doc, true);
}

pub fn open_tab(tx: Sender<Event>, tab: usize) {
    open_tab_opt(tx, Some(tab), None);
}

pub fn open_ai_subtab(tx: Sender<Event>, subtab: usize) {
    open_tab_opt(tx, Some(TAB_AI), Some(subtab));
}

pub fn show(tx: Sender<Event>) {
    open_tab_opt(tx, None, None);
}

fn open_tab_opt(tx: Sender<Event>, tab: Option<usize>, ai_subtab: Option<usize>) {
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        ensure_window(mtm, tx);
        HOME.with(|cell| {
            let guard = cell.borrow();
            let Some(state) = guard.as_ref() else { return };
            if let Some(t) = tab {
                state.target.ivars().tab.set(t);
                apply_tab(state, t);
            }
            if state.target.ivars().closed.replace(false) {
                LAST_VIEW.with_borrow(|v| apply_view(mtm, state, v));
            }
            if let Some(sub) = ai_subtab {
                state.target.ivars().ai_subtab.set(sub);
                apply_ai_subtab(state, sub);
            }
            let app = NSApplication::sharedApplication(mtm);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
            state.window.makeKeyAndOrderFront(None);
        });
    });
}

// Save acknowledgements must be consumed exactly once, even if the window
// closed while the command was in flight. Repainting must never replay them.
fn handle_save_result(state: &HomeState, v: &View) {
    if v.status == "Not saved" {
        state.target.ivars().vocab_removing.set(false);
        state.target.ivars().snippet_removing.set(false);
    }
    if let Some(saved) = key_save_outcome(&v.status, &v.detail, v.ai_test_status.as_deref()) {
        let sent = state.target.ivars().ai_key_sent.borrow_mut().take();
        // Keep the field if the save failed or another key was typed meanwhile.
        if saved && sent.is_some_and(|key| state.ai_key_field.stringValue().to_string() == key) {
            state.ai_key_field.setStringValue(&NSString::from_str(""));
        }
    }
}

pub fn refresh(view: View) {
    DispatchQueue::main().exec_async(move || {
        HOME.with_borrow(|home| {
            if let Some(state) = home {
                handle_save_result(state, &view);
            }
        });
        LAST_VIEW.set(view);
        reapply_last_view();
    });
}

fn with_open_window(update: impl FnOnce(&HomeState, &View)) {
    HOME.with_borrow(|home| {
        if let Some(state) = home && !state.target.ivars().closed.get() {
            LAST_VIEW.with_borrow(|v| update(state, v));
        }
    });
}

fn reapply_last_view() {
    with_open_window(|state, v| apply_view(state.window.mtm(), state, v));
}

/// Key-down changes just the console and badge. The next full refresh still
/// carries the final outcome and any changes to history or settings.
pub(super) fn listening(detail: String) {
    DispatchQueue::main().exec_async(move || {
        let warning = LAST_VIEW.with_borrow_mut(|v| {
            v.status = String::from("Listening…");
            v.detail = detail;
            // The user may have just granted permission in System Settings.
            let warning = v.permission_note.is_some();
            if warning {
                v.permission_note = permissions::missing_summary();
            }
            warning
        });
        if warning {
            reapply_last_view();
            return;
        }
        with_open_window(apply_status);
    });
}

// Progress updates follow the initial full snapshot on the same serial queue.
// Do not overwrite the current dictation status with a background download.
pub(super) fn pack_progress(file: String, got: u64, total: u64) {
    DispatchQueue::main().exec_async(move || {
        LAST_VIEW.with_borrow_mut(|v| v.download = Some((file, got, total)));
        with_open_window(|state, v| {
            if let Some((file, _, _)) = &v.download
                && let Some(row) = state.pack_rows.iter().find(|row| row.file == file)
            {
                row.show_progress(got, total);
            }
        });
    });
}

pub(super) fn model_progress(status: String) {
    DispatchQueue::main().exec_async(move || {
        LAST_VIEW.with_borrow_mut(|v| v.model_update_status = Some(status));
        with_open_window(|state, v| {
            if let Some(status) = &v.model_update_status {
                state.set_model_update_lbl.setStringValue(&NSString::from_str(status));
            }
        });
    });
}

pub fn teardown() {
    DispatchQueue::main().exec_async(|| {
        HOME.with(|cell| {
            if let Some(state) = cell.borrow_mut().take() {
                unsafe { NSNotificationCenter::defaultCenter().removeObserver(&state.target) };
                state.window.orderOut(None);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_progress_handles_unknown_and_large_totals() {
        assert_eq!(progress_text(1_572_864, 0), "1.5 MB");
        assert_eq!(progress_text(1, 3), "33%");
        assert_eq!(progress_text(4, 3), "100%");
        assert_eq!(progress_text(u64::MAX, u64::MAX), "100%");
    }

    #[test]
    fn history_rows_only_reuse_the_same_snapshot_and_filters() {
        let mut v = View::default();
        let key = HistoryListKey::new(&v, "term".into(), 2);
        v.detail = "Listening".into();
        assert!(key.matches(&v, "term", 2));
        assert!(!key.matches(&v, "other", 2));
        assert!(!key.matches(&v, "term", 1));
        v.history_enabled = true;
        assert!(!key.matches(&v, "term", 2));
        v.history_enabled = false;
        v.history = Arc::new(Vec::new());
        assert!(!key.matches(&v, "term", 2));
        assert!(key.source.upgrade().is_none());
    }

    #[test]
    fn a_disconnected_saved_microphone_stays_selected() {
        let devices = vec![String::from("Built-in"), String::from("USB"), String::from("USB")];
        let (rows, sel) = mic_choices(&devices, Some("AirPods"));
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[sel], ("AirPods (not connected)".into(), Some("AirPods".into())));
        let (rows, sel) = mic_choices(&devices, Some("USB"));
        assert_eq!((rows.len(), sel), (3, 2));
        assert_eq!(rows[sel].1.as_deref(), Some("USB"));
        let (rows, sel) = mic_choices(&devices, None);
        assert_eq!(rows[sel], ("System Default".into(), None));
    }

    #[test]
    fn history_scrolling_reaches_oldest_entry_without_building_the_entire_archive() {
        assert_eq!(history_viewport(0.0, 438.0, 0), 0..0);
        assert_eq!(history_viewport(-12.0, 438.0, 1), 0..1);
        assert_eq!(history_viewport(0.0, 438.0, 100_000), 0..10);
        assert_eq!(history_viewport(60_001.0, 438.0, 100_000), 998..1_010);
        assert_eq!(history_viewport(6_000_006.0 - 438.0, 438.0, 100_000), 99_990..100_000);
        assert_eq!(history_viewport(6_000_000.0, 438.0, 4), 4..4);
    }

    #[test]
    fn deleting_history_selects_the_adjacent_row() {
        assert_eq!(neighbour_id(&[(9, 8), (7, 6), (5, 4)], 7), Some(5));
        assert_eq!(neighbour_id(&[(9, 8), (7, 6), (5, 4)], 9), Some(7));
        assert_eq!(neighbour_id(&[(9, 8), (7, 6), (5, 4)], 5), Some(7));
        assert_eq!(neighbour_id(&[(9, 8)], 9), None);
        assert_eq!(neighbour_id(&[(9, 8), (7, 6)], 1), None);
    }

    #[test]
    fn problem_statuses_never_look_ready() {
        for (status, permission, tone) in [
            ("Ready", false, BadgeTone::Ready),
            ("Translating…", false, BadgeTone::Ready),
            ("Listening…", false, BadgeTone::Listening),
            ("Ready", true, BadgeTone::Warning),
            ("Not saved", false, BadgeTone::Warning),
            ("Translation stopped", false, BadgeTone::Warning),
            ("History storage error", false, BadgeTone::Warning),
            ("Could not record", false, BadgeTone::Warning),
            ("Could not retry", false, BadgeTone::Warning),
            ("Microphone needed", false, BadgeTone::Warning),
            ("Microphone disconnected", false, BadgeTone::Warning),
            ("Permissions needed", false, BadgeTone::Warning),
        ] {
            assert_eq!(status_tone(status, permission), tone, "{status}");
        }
    }

    #[test]
    fn rules_isolate_both_sides() {
        assert_eq!(rule_text("واکی", "Walkie"), "\u{2068}واکی\u{2069}  →  \u{2068}Walkie\u{2069}");
        assert_eq!(rule_text("امضا", "a\nb"), "\u{2068}امضا\u{2069}  →  \u{2068}a b\u{2069}");
    }

    #[test]
    fn unsaved_connection_edits_are_reported() {
        let saved = AiPolishConfig::default();
        let differs = |provider, endpoint: &str, model: &str, key: &str| {
            connection_differs(&saved, provider, endpoint, model, "", key)
        };
        assert!(!differs(saved.provider, &format!(" {} ", saved.endpoint), &saved.model, " "));
        assert!(differs(AiProvider::OpenAiCompat, &saved.endpoint, &saved.model, ""));
        assert!(differs(saved.provider, "https://example.com", &saved.model, ""));
        assert!(differs(saved.provider, &saved.endpoint, "other", ""));
        assert!(differs(saved.provider, &saved.endpoint, &saved.model, "sk-draft"));

        assert_eq!(ai_status_line("✓ AI Polish settings saved", true), AI_EDITS_PENDING);
        assert_eq!(ai_status_line("✓ AI Polish settings saved", false), "✓ AI Polish settings saved");
        assert_eq!(ai_status_line("Error: disk full", true), "Error: disk full");
        assert_eq!(message_ok("Error: disk full"), Some(false));
        assert_eq!(message_ok("✕ bad key"), Some(false));
        assert_eq!(message_ok("Testing connection…"), None);
    }

    #[test]
    fn only_a_confirmed_save_clears_the_key_draft() {
        let ok = Some("✓ Saved with API key stored securely");
        assert_eq!(key_save_outcome("Ready", "AI Polish settings saved", ok), Some(true));
        assert_eq!(key_save_outcome("Not saved", "disk full", Some("Error: disk full")), Some(false));
        // An unrelated refresh may still carry an older success message.
        assert_eq!(key_save_outcome("Ready", "Downloading language pack…", ok), None);
        assert_eq!(key_save_outcome("Ready", "AI Polish settings saved", Some("✓ AI Polish settings saved")), None);
    }
}
