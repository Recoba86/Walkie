// SPDX-License-Identifier: GPL-3.0-or-later
//
// Walkie Signal — Native macOS AppKit Studio Window (`960×664`).
//
// Architecture (per Opus 5.5 High design & AppKit blueprint):
// - Unified single header via `FullSizeContentView` + transparent hidden titlebar
//   (macOS traffic lights sit seamlessly left of the Walkie signal mark).
// - Flipped (`isFlipped = true`) root canvas, panes, and cards + one single-source
//   `layout_home` pass so permission/onboarding banners can NEVER overflow children.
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
    "Home",
    "Writing",
    "Translate",
    "History",
    "Settings",
];

pub const TAB_HOME: usize = 0;
pub const TAB_WRITING: usize = 1;
pub const TAB_TRANSLATE: usize = 2;
pub const TAB_HISTORY: usize = 3;
pub const TAB_SETTINGS: usize = 4;

// Legacy deep-link constants kept public for existing callers.
// Values outside 0..5 distinguish them cleanly from visible top-tab indices.
pub const TAB_LANGUAGES: usize = 100;
pub const TAB_AI: usize = 101;

const WRITING_SUB_STYLES: usize = 0;

const HISTORY_SUB_LIST: usize = 0;
const HISTORY_SUB_STATS: usize = 1;

const SETTINGS_SUB_GENERAL: usize = 0;
const SETTINGS_SUB_LANGUAGES: usize = 1;
const SETTINGS_SUB_AI_CONN: usize = 2;
const SETTINGS_SUB_AI_DIAG: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NavDestination {
    tab: usize,
    writing_subtab: Option<usize>,
    history_subtab: Option<usize>,
    settings_subtab: Option<usize>,
}

impl NavDestination {
    const fn tab(tab: usize) -> Self {
        Self {
            tab,
            writing_subtab: None,
            history_subtab: None,
            settings_subtab: None,
        }
    }
}

fn resolve_open_tab(tab: usize) -> NavDestination {
    match tab {
        TAB_HOME => NavDestination::tab(TAB_HOME),
        TAB_WRITING => NavDestination::tab(TAB_WRITING),
        TAB_TRANSLATE => NavDestination::tab(TAB_TRANSLATE),
        TAB_HISTORY => NavDestination {
            tab: TAB_HISTORY,
            writing_subtab: None,
            history_subtab: Some(HISTORY_SUB_LIST),
            settings_subtab: None,
        },
        TAB_SETTINGS => NavDestination {
            tab: TAB_SETTINGS,
            writing_subtab: None,
            history_subtab: None,
            settings_subtab: Some(SETTINGS_SUB_GENERAL),
        },
        TAB_LANGUAGES => NavDestination {
            tab: TAB_SETTINGS,
            writing_subtab: None,
            history_subtab: None,
            settings_subtab: Some(SETTINGS_SUB_LANGUAGES),
        },
        TAB_AI => NavDestination {
            tab: TAB_SETTINGS,
            writing_subtab: None,
            history_subtab: None,
            settings_subtab: Some(SETTINGS_SUB_AI_CONN),
        },
        other => NavDestination::tab(other.min(TOP_TABS.len().saturating_sub(1))),
    }
}

fn resolve_ai_subtab(subtab: usize) -> NavDestination {
    match subtab {
        1 => NavDestination::tab(TAB_TRANSLATE),
        2 => NavDestination {
            tab: TAB_SETTINGS,
            writing_subtab: None,
            history_subtab: None,
            settings_subtab: Some(SETTINGS_SUB_AI_DIAG),
        },
        _ => NavDestination {
            tab: TAB_SETTINGS,
            writing_subtab: None,
            history_subtab: None,
            settings_subtab: Some(SETTINGS_SUB_AI_CONN),
        },
    }
}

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
    AccentLead,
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
                CardTone::Surface | CardTone::AccentLead => {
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
                    if self.ivars().tone == CardTone::AccentLead {
                        p.accent_fill.setFill();
                        let bar = NSRect::new(
                            NSPoint::new(5.0, 10.0),
                            NSSize::new(3.5, (b.size.height - 20.0).max(8.0)),
                        );
                        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bar, 1.75, 1.75).fill();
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BadgeChipTone {
    Active,
    Available,
    Muted,
}

struct BadgeChipIvars {
    text: RefCell<String>,
    tone: Cell<BadgeChipTone>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = BadgeChipIvars]
    struct BadgeChipView;

    impl BadgeChipView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            let (fill, ink) = match self.ivars().tone.get() {
                BadgeChipTone::Active => (p.accent_fill.clone(), rgba(1.0, 1.0, 1.0, 1.0)),
                BadgeChipTone::Available => (
                    p.accent_fill.colorWithAlphaComponent(if p.dark { 0.20 } else { 0.12 }),
                    p.accent_text.clone(),
                ),
                BadgeChipTone::Muted => (p.surface_inset.clone(), p.text_secondary.clone()),
            };
            fill.setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 8.0, 8.0).fill();

            let font = NSFont::systemFontOfSize_weight(11.0, 0.35);
            let text = self.ivars().text.borrow();
            draw_text(
                &text,
                NSRect::new(
                    NSPoint::new(3.0, (b.size.height - 15.0) * 0.5),
                    NSSize::new((b.size.width - 6.0).max(8.0), 16.0),
                ),
                &font,
                &ink,
                NSTextAlignment::Center,
                false,
                true,
            );
        }
    }
);

impl BadgeChipView {
    fn new(mtm: MainThreadMarker, frame: NSRect, text: &str, tone: BadgeChipTone) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(BadgeChipIvars {
            text: RefCell::new(text.to_owned()),
            tone: Cell::new(tone),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn update(&self, text: &str, tone: BadgeChipTone) {
        let changed_text = *self.ivars().text.borrow() != text;
        let changed_tone = self.ivars().tone.replace(tone) != tone;
        if changed_text {
            *self.ivars().text.borrow_mut() = text.to_owned();
        }
        if changed_text || changed_tone {
            self.setNeedsDisplay(true);
        }
    }
}

struct VoiceOutputRowIvars {
    active: bool,
    show_divider: bool,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = VoiceOutputRowIvars]
    struct VoiceOutputRowView;

    impl VoiceOutputRowView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            if self.ivars().active {
                p.accent_fill
                    .colorWithAlphaComponent(if p.dark { 0.14 } else { 0.08 })
                    .setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 10.0, 10.0).fill();
                let inset = NSRect::new(
                    NSPoint::new(0.5, 0.5),
                    NSSize::new((b.size.width - 1.0).max(1.0), (b.size.height - 1.0).max(1.0)),
                );
                let border = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, 9.5, 9.5);
                border.setLineWidth(1.0);
                p.accent_fill
                    .colorWithAlphaComponent(if p.dark { 0.38 } else { 0.24 })
                    .setStroke();
                border.stroke();
                p.accent_fill.setFill();
                let bar = NSRect::new(
                    NSPoint::new(5.0, 9.0),
                    NSSize::new(3.5, (b.size.height - 18.0).max(8.0)),
                );
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bar, 1.75, 1.75).fill();
            } else if self.ivars().show_divider {
                p.hairline.setFill();
                NSBezierPath::fillRect(NSRect::new(
                    NSPoint::new(14.0, b.size.height - 1.0),
                    NSSize::new((b.size.width - 28.0).max(1.0), 1.0),
                ));
            }
        }
    }
);

impl VoiceOutputRowView {
    fn new(mtm: MainThreadMarker, frame: NSRect, active: bool, show_divider: bool) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(VoiceOutputRowIvars { active, show_divider });
        unsafe { msg_send![super(this), initWithFrame: frame] }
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
    ActiveBadge,
}

#[derive(Clone, Copy)]
enum PillAction {
    OpenOffline,
    FinishOnboarding,
    OpenSettings,
    OpenSpeechLanguages,
    OpenSettingsAi,
    OpenSettingsAiDiagnostics,
    OpenWriting,
    OpenWritingStyles,
    OpenTranslate,
    OpenHistory,
    OpenHistoryStats,
    RecheckPermissions,
    CopyLast,
    RetryTranslation,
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
    CopyRecent(u64),
    // Inline Translation / Profiles tab actions
    ProfNoop,
    ProfQuickEnable,
    ProfUseOutput(translation::Switch),
    ProfEditSaved(usize),
    ProfResumeEdit,
    ProfBack,
    ProfCancel,
    ProfDiscard,
    ProfMoveUp,
    ProfMoveDown,
    ProfAdd,
    ProfReset,
    ProfRecordCycle,
    ProfRecordDirect,
    ProfClearDirect,
    ProfTest,
    ProfSave,
    // Inline Selected Text & Offline Packs actions
    OfflineBack,
    OfflineRecord,
    OfflineSave,
    OfflineDownload,
    OfflineFavorite,
    OfflinePreferred,
    OfflineRemove,
    OfflineCancel,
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
                ButtonKind::ActiveBadge => {
                    let f = p.accent_fill.colorWithAlphaComponent(if p.dark { 0.22 } else { 0.14 });
                    (Some(f), p.accent_text.clone(), true)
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

    fn set_accessibility_label(&self, label: &str) {
        self.setAccessibilityLabel(Some(&NSString::from_str(label)));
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
    WritingSubtab,
    AiPolishMode,
    SettingsSubtab,
    HistorySubtab,
    ProfileEngine,
    CategoryStyle(usize),
    HistoryFilter,
}

fn seg_action_label(action: SegAction) -> &'static str {
    match action {
        SegAction::WritingSubtab => "Writing section",
        SegAction::AiPolishMode => "Optional AI Polish",
        SegAction::SettingsSubtab => "Settings section",
        SegAction::HistorySubtab => "History view",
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

fn segment_spans(total_w: f64, pad: f64, weights: &[f64]) -> Vec<(f64, f64)> {
    let usable = (total_w - pad * 2.0).max(0.0);
    let sum: f64 = weights.iter().copied().filter(|w| *w > 0.0).sum();
    if weights.is_empty() || sum <= 0.0 {
        return Vec::new();
    }
    let mut x = pad;
    let mut spans = Vec::with_capacity(weights.len());
    for (i, &w) in weights.iter().enumerate() {
        let seg_w = if i + 1 == weights.len() {
            (pad + usable - x).max(0.0)
        } else {
            usable * (w.max(0.0) / sum)
        };
        spans.push((x, seg_w));
        x += seg_w;
    }
    spans
}

fn segment_index_at_x(x: f64, total_w: f64, pad: f64, weights: &[f64]) -> usize {
    let spans = segment_spans(total_w, pad, weights);
    if spans.is_empty() {
        return 0;
    }
    for (i, &(start, width)) in spans.iter().enumerate() {
        if x < start + width {
            return i;
        }
    }
    spans.len() - 1
}

struct SegmentedPillIvars {
    segments: RefCell<Vec<Retained<SegmentView>>>,
    labels: Vec<&'static str>,
    weights: Vec<f64>,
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
            let seg_h = (b.size.height - pad * 2.0).max(16.0);
            let spans = segment_spans(b.size.width, pad, &self.ivars().weights);

            for (i, (&lbl, &(x, seg_w))) in self.ivars().labels.iter().zip(spans.iter()).enumerate() {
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
                    NSRect::new(
                        NSPoint::new(x + 2.0, pad + (seg_h - 15.0) * 0.5),
                        NSSize::new((seg_w - 4.0).max(4.0), 16.0),
                    ),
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
            let idx = segment_index_at_x(pt.x, self.bounds().size.width, 3.0, &self.ivars().weights);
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
        let weights = vec![1.0; labels.len()];
        Self::new_weighted(mtm, frame, labels, weights, initial, action)
    }

    fn new_weighted(
        mtm: MainThreadMarker,
        frame: NSRect,
        labels: Vec<&'static str>,
        weights: Vec<f64>,
        initial: usize,
        action: SegAction,
    ) -> Retained<Self> {
        let weights = if weights.len() == labels.len() {
            weights
        } else {
            vec![1.0; labels.len()]
        };
        let this = mtm.alloc::<Self>().set_ivars(SegmentedPillIvars {
            segments: RefCell::new(Vec::new()),
            labels,
            weights,
            selected: Cell::new(initial),
            action,
        });
        let v: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        ax_setup(&v, unsafe { NSAccessibilityRadioGroupRole }, seg_action_label(action));
        let spans = segment_spans(frame.size.width, 3.0, &v.ivars().weights);
        for (i, (&lbl, &(x, seg_w))) in v.ivars().labels.iter().zip(spans.iter()).enumerate() {
            let rc = NSRect::new(NSPoint::new(x, 0.0), NSSize::new(seg_w, frame.size.height));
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
    VocabPack(usize),
    ProfEnable,
    ProfRemember,
    ProfActive,
    ProfInCycle,
    OfflineEnable,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TranslateView {
    Picker,
    Editor,
    Offline,
}

#[derive(Clone)]
pub struct OfflineSnapshot {
    pub prefs: crate::offline::Preferences,
    pub status: String,
    pub compatibility: String,
    pub busy: bool,
    pub packs: Vec<(bool, bool)>,
    pub bytes: u64,
    pub summary: String,
    pub labels: Vec<String>,
    pub pair_status: Arc<dyn Fn(usize, usize) -> String + Send + Sync>,
}

impl OfflineSnapshot {
    pub fn pair(&self, a: usize, b: usize) -> String {
        (self.pair_status)(a, b)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecordTarget {
    None,
    PrimaryShortcut,
    CycleShortcut,
    ProfileShortcut,
    OfflineShortcut,
}

// ---------------------------------------------------------------------------
// Action Dispatchers & Delegate
// ---------------------------------------------------------------------------

struct PendingProfileSave {
    id: u64,
    snapshot: TranslationConfig,
    quick_enable: bool,
}

struct HomeTargetIvars {
    tx: Sender<Event>,
    // The window is kept alive after Close so drafts and scroll positions survive.
    closed: Cell<bool>,
    tab: Cell<usize>,
    writing_subtab: Cell<usize>,
    history_subtab: Cell<usize>,
    settings_subtab: Cell<usize>,
    hist_category: Cell<usize>,
    selected_history_id: Cell<Option<u64>>,
    confirm_clear_history: Cell<bool>,
    // Pairs of stable id and index in the current immutable snapshot.
    filtered_rows: RefCell<Vec<(u64, usize)>>,
    history_row_views: RefCell<Vec<Retained<HistoryRowView>>>,
    history_key: RefCell<Option<HistoryListKey>>,
    // Fingerprints of the data each rebuilt list currently shows.
    home_last_key: Cell<Option<u64>>,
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
    /// Fingerprint of the AI connection form last submitted to Test Connection.
    ai_tested_fingerprint: Cell<Option<u64>>,
    ai_fields_loaded: Cell<bool>,
    ai_timeout_loaded: Cell<Option<u64>>,
    comparison_key: Cell<Option<(bool, usize, bool)>>,
    // Inline Profiles state
    prof_draft: RefCell<Option<TranslationConfig>>,
    prof_edit_snapshot: RefCell<Option<TranslationConfig>>,
    prof_index: Cell<usize>,
    translate_view: Cell<TranslateView>,
    offline_return_to_editor: Cell<bool>,
    offline_snapshot: RefCell<Option<OfflineSnapshot>>,
    offline_shortcut_dirty: Cell<bool>,
    offline_compat_warn: Cell<bool>,
    offline_pair_tone: Cell<Option<bool>>,
    offline_status_ok: Cell<Option<bool>>,
    prof_dirty: Cell<bool>,
    prof_close_editor_on_save: Cell<bool>,
    prof_saving: RefCell<Option<PendingProfileSave>>,
    prof_revision: Cell<u64>,
    prof_status_ok: Cell<Option<bool>>,
    prof_picker_status_ok: Cell<Option<bool>>,
    prof_picker_status_custom: Cell<bool>,
    prof_outputs_key: Cell<Option<u64>>,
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
        fn control_text_did_change(&self, notification: &NSNotification) {
            let sender = notification.object();
            HOME.with(|cell| {
                let guard = cell.borrow();
                let Some(state) = guard.as_ref() else { return };
                if sender.as_deref().is_some_and(|obj| is_ai_connection_field(state, obj)) {
                    refresh_ai_connection_status(state);
                    return;
                }
                if sender.as_deref().is_some_and(|obj| is_offline_shortcut_field(state, obj)) {
                    self.ivars().offline_shortcut_dirty.set(true);
                    set_offline_status(state, "Click Save to apply shortcut changes.", None);
                    return;
                }
                self.ivars().prof_dirty.set(true);
                self.invalidate_sample();
                read_profile_form(state);
                sync_prof_dirty_ui(state);
                if is_prof_editing(state) {
                    update_prof_editor_meta(state);
                    set_prof_status(state, "Unsaved changes — click Save Changes to apply.", None);
                } else {
                    set_prof_picker_status(state, "Unsaved changes — click Save Settings to apply.", None);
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
                    reset_clear_history_confirm(state);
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
            if self.ivars().tab.get() == TAB_HISTORY
                && self.ivars().history_subtab.get() == HISTORY_SUB_LIST
                && !self.ivars().closed.get()
            {
                with_open_window(update_visible_history);
            }
        }

        #[unsafe(method(onHistorySearch:))]
        fn on_history_search(&self, _sender: Option<&AnyObject>) {
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    reset_clear_history_confirm(state);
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

        #[unsafe(method(onAiProviderChanged:))]
        fn on_ai_provider_changed(&self, _sender: Option<&NSPopUpButton>) {
            HOME.with(|cell| {
                let guard = cell.borrow();
                if let Some(state) = guard.as_ref() {
                    refresh_ai_connection_status(state);
                }
            });
        }

        #[unsafe(method(onOfflineLangChanged:))]
        fn on_offline_lang_changed(&self, _sender: Option<&AnyObject>) {
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    update_offline_selection(state);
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
            tab: Cell::new(TAB_HOME),
            writing_subtab: Cell::new(WRITING_SUB_STYLES),
            history_subtab: Cell::new(HISTORY_SUB_LIST),
            settings_subtab: Cell::new(SETTINGS_SUB_GENERAL),
            hist_category: Cell::new(0),
            selected_history_id: Cell::new(None),
            confirm_clear_history: Cell::new(false),
            filtered_rows: RefCell::new(Vec::new()),
            history_row_views: RefCell::new(Vec::new()),
            history_key: RefCell::new(None),
            home_last_key: Cell::new(None),
            recent_key: Cell::new(None),
            detail_key: Cell::new(None),
            activity_key: Cell::new(None),
            vocab_key: Cell::new(None),
            snippets_key: Cell::new(None),
            vocab_removing: Cell::new(false),
            snippet_removing: Cell::new(false),
            ai_key_sent: RefCell::new(None),
            ai_tested_fingerprint: Cell::new(None),
            ai_fields_loaded: Cell::new(false),
            ai_timeout_loaded: Cell::new(None),
            comparison_key: Cell::new(None),
            prof_draft: RefCell::new(None),
            prof_edit_snapshot: RefCell::new(None),
            prof_index: Cell::new(0),
            translate_view: Cell::new(TranslateView::Picker),
            offline_return_to_editor: Cell::new(false),
            offline_snapshot: RefCell::new(None),
            offline_shortcut_dirty: Cell::new(false),
            offline_compat_warn: Cell::new(false),
            offline_pair_tone: Cell::new(None),
            offline_status_ok: Cell::new(None),
            prof_dirty: Cell::new(false),
            prof_close_editor_on_save: Cell::new(false),
            prof_saving: RefCell::new(None),
            prof_revision: Cell::new(0),
            prof_status_ok: Cell::new(None),
            prof_picker_status_ok: Cell::new(None),
            prof_picker_status_custom: Cell::new(false),
            prof_outputs_key: Cell::new(None),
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
        if !matches!(action, PillAction::ClearHistory) {
            reset_clear_history_confirm(s);
        }
        let tx = &s.target.ivars().tx;
        match action {
            PillAction::OpenOffline => { let _ = tx.send(Event::Cmd(Cmd::OpenOffline)); }
            PillAction::FinishOnboarding => {
                LAST_VIEW.with_borrow(|v| {
                    if let Some(cmd) = finish_onboarding_cmd(v) {
                        let _ = tx.send(Event::Cmd(cmd));
                    }
                });
            }
            PillAction::OpenSettings => {
                apply_destination(s, resolve_open_tab(TAB_SETTINGS));
            }
            PillAction::OpenSpeechLanguages => {
                apply_destination(s, resolve_open_tab(TAB_LANGUAGES));
            }
            PillAction::OpenSettingsAi => {
                apply_destination(s, resolve_ai_subtab(0));
            }
            PillAction::OpenSettingsAiDiagnostics => {
                apply_destination(s, resolve_ai_subtab(2));
            }
            PillAction::OpenWriting => {
                apply_destination(s, resolve_open_tab(TAB_WRITING));
            }
            PillAction::OpenWritingStyles => {
                apply_destination(
                    s,
                    NavDestination {
                        tab: TAB_WRITING,
                        writing_subtab: Some(WRITING_SUB_STYLES),
                        history_subtab: None,
                        settings_subtab: None,
                    },
                );
            }
            PillAction::OpenTranslate => {
                apply_destination(s, resolve_open_tab(TAB_TRANSLATE));
            }
            PillAction::RecheckPermissions => {
                refresh_inline_permissions(s);
                let _ = tx.send(Event::Cmd(Cmd::RecheckPermissions));
            }
            PillAction::CopyLast => {
                let _ = tx.send(Event::Cmd(Cmd::CopyLast));
            }
            PillAction::RetryTranslation => {
                let _ = tx.send(Event::Cmd(Cmd::RetryTranslation));
            }
            PillAction::OpenHistory => {
                apply_destination(s, resolve_open_tab(TAB_HISTORY));
            }
            PillAction::OpenHistoryStats => {
                apply_destination(
                    s,
                    NavDestination {
                        tab: TAB_HISTORY,
                        writing_subtab: None,
                        history_subtab: Some(HISTORY_SUB_STATS),
                        settings_subtab: None,
                    },
                );
            }
            PillAction::ClearHistory => {
                let mut confirming = s.target.ivars().confirm_clear_history.get();
                let should_clear = step_clear_history_confirm(&mut confirming);
                s.target.ivars().confirm_clear_history.set(confirming);
                if should_clear {
                    s.target.ivars().selected_history_id.set(None);
                    s.target.ivars().history_key.take();
                    s.hist_copy_btn.set_enabled(false);
                    s.hist_delete_btn.set_enabled(false);
                    LAST_VIEW.with_borrow(|v| sync_clear_history_ui(s, v));
                    let _ = tx.send(Event::Cmd(Cmd::ClearHistory));
                } else {
                    LAST_VIEW.with_borrow(|v| sync_clear_history_ui(s, v));
                }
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
                    s.target.ivars().ai_tested_fingerprint.set(None);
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
                        s.target.ivars().ai_tested_fingerprint.set(None);
                        let p = palette(is_dark_view(&s.console_card));
                        s.ai_test_lbl.setStringValue(&NSString::from_str(&format!("✕ {err}")));
                        s.ai_test_lbl.setTextColor(Some(&p.danger));
                        return;
                    }
                };
                let draft = s.ai_key_field.stringValue().to_string();
                let draft_api_key = if draft.trim().is_empty() { None } else { Some(draft) };
                let has_saved_key = LAST_VIEW.with(|v| v.borrow().ai_has_saved_key);
                let fp = ai_connection_fingerprint(
                    cfg.provider,
                    &cfg.endpoint,
                    &cfg.model,
                    &cfg.api_key_env,
                    draft_api_key.as_deref().unwrap_or(""),
                    has_saved_key,
                );
                s.target.ivars().ai_tested_fingerprint.set(Some(fp));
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
                s.target.ivars().ai_tested_fingerprint.set(None);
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
                s.target.ivars().ai_tested_fingerprint.set(None);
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
                if LAST_VIEW.with(|v| pack_download_busy(&v.borrow())) {
                    return;
                }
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
            PillAction::CopyRecent(id) => {
                LAST_VIEW.with_borrow(|v| {
                    if let Some(text) = recent_entry_text(v, id) {
                        let _ = tx.send(Event::Cmd(Cmd::CopyText(text.to_owned())));
                    }
                });
            }
            PillAction::ProfNoop => {}
            PillAction::ProfQuickEnable => quick_enable_translation(s),
            PillAction::ProfUseOutput(request) => {
                if !s.target.ivars().prof_dirty.get() {
                    s.target.ivars().prof_picker_status_custom.set(false);
                }
                let _ = tx.send(Event::SelectProfile(request));
            }
            PillAction::ProfEditSaved(saved_idx) => open_editor_for_saved(s, saved_idx),
            PillAction::ProfResumeEdit => resume_profile_editor(s),
            PillAction::ProfBack => leave_profile_editor_keep_draft(s),
            PillAction::ProfCancel => cancel_profile_editor(s),
            PillAction::ProfDiscard => discard_profile_draft(s),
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
                sync_prof_dirty_ui(s);
                set_prof_status(s, "Direct shortcut cleared. Click Save Changes to apply.", None);
            }
            PillAction::ProfTest => test_selected_profile(s),
            PillAction::ProfSave => save_profiles_form(s),
            PillAction::OfflineBack => leave_offline_view(s),
            PillAction::OfflineRecord => start_inline_capture(s, RecordTarget::OfflineShortcut),
            PillAction::OfflineSave => {
                cancel_active_capture(s);
                let enabled = s.offline_enable_sw.is_on();
                let key = s.offline_key_field.stringValue().to_string();
                let _ = tx.send(Event::Offline(crate::offline::Action::Save(enabled, key)));
            }
            PillAction::OfflineDownload => {
                if let Some((a, b)) = offline_selected_indices(s) {
                    let from = crate::tiny::LANGUAGES[a].0.to_owned();
                    let to = crate::tiny::LANGUAGES[b].0.to_owned();
                    let _ = tx.send(Event::Offline(crate::offline::Action::Download(from, to)));
                }
            }
            PillAction::OfflineFavorite => {
                if let Some((_, b)) = offline_selected_indices(s) {
                    let to = crate::tiny::LANGUAGES[b].0.to_owned();
                    let _ = tx.send(Event::Offline(crate::offline::Action::Favorite(to)));
                }
            }
            PillAction::OfflinePreferred => {
                if let Some((_, b)) = offline_selected_indices(s) {
                    let to = crate::tiny::LANGUAGES[b].0.to_owned();
                    let _ = tx.send(Event::Offline(crate::offline::Action::Preferred(to)));
                }
            }
            PillAction::OfflineRemove => {
                if let Some((_, b)) = offline_selected_indices(s) {
                    let to = crate::tiny::LANGUAGES[b].0.to_owned();
                    let _ = tx.send(Event::Offline(crate::offline::Action::Remove(to)));
                }
            }
            PillAction::OfflineCancel => {
                let _ = tx.send(Event::Offline(crate::offline::Action::Cancel));
            }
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
                apply_destination(s, resolve_open_tab(TAB_SETTINGS));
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
        reset_clear_history_confirm(s);
        let tx = &s.target.ivars().tx;
        match action {
            SegAction::WritingSubtab => {
                s.target.ivars().writing_subtab.set(idx);
                apply_writing_subtab(s, idx);
            }
            SegAction::AiPolishMode => {
                save_ai_polish_mode(s, idx);
            }
            SegAction::SettingsSubtab => {
                s.target.ivars().settings_subtab.set(idx);
                apply_settings_subtab(s, idx);
            }
            SegAction::HistorySubtab => {
                s.target.ivars().history_subtab.set(idx);
                apply_history_subtab(s, idx);
            }
            SegAction::ProfileEngine => {
                s.target.invalidate_sample();
                s.target.ivars().prof_dirty.set(true);
                read_profile_form(s);
                set_profile_engine(s, idx == 1);
                update_prof_editor_meta(s);
                sync_prof_dirty_ui(s);
                set_prof_status(s, "Unsaved changes — click Save Changes to apply.", None);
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
        reset_clear_history_confirm(s);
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
                let current_enabled = s.hist_enable_sw.is_on();
                let current_raw = s.hist_raw_sw.is_on();
                if matches!(action, SwitchAction::HistoryPersist) {
                    s.hist_raw_sw.set_enabled(on);
                    let raw_color = if on {
                        NSColor::labelColor()
                    } else {
                        NSColor::secondaryLabelColor()
                    };
                    s.hist_raw_lbl.setTextColor(Some(&raw_color));
                }
                let retention_days = LAST_VIEW.with(|v| v.borrow().retention_days);
                if let Some(cmd) =
                    history_policy_command(action, on, current_enabled, current_raw, retention_days)
                {
                    let _ = tx.send(Event::Cmd(cmd));
                }
            }
            SwitchAction::VocabPack(idx) => {
                if let Some(pack) = VOCAB_PACKS.get(idx) {
                    let _ = tx.send(Event::Cmd(Cmd::ToggleVocabPack(pack.id.to_owned())));
                }
            }
            SwitchAction::ProfEnable | SwitchAction::ProfRemember => {
                s.target.invalidate_sample();
                s.target.ivars().prof_dirty.set(true);
                read_shared_profile_form(s);
                sync_prof_dirty_ui(s);
                set_prof_picker_status(s, "Unsaved changes — click Save Settings to apply.", None);
            }
            SwitchAction::ProfActive | SwitchAction::ProfInCycle => {
                s.target.invalidate_sample();
                s.target.ivars().prof_dirty.set(true);
                read_profile_form(s);
                update_prof_editor_meta(s);
                sync_prof_dirty_ui(s);
                set_prof_status(s, "Unsaved changes — click Save Changes to apply.", None);
            }
            SwitchAction::OfflineEnable => {
                s.target.ivars().offline_shortcut_dirty.set(true);
                set_offline_status(s, "Click Save to apply shortcut changes.", None);
            }
        }
    });
}

const AI_POLISH_MODE_LABELS: [&str; 4] = ["Off", "Normal", "Formal only", "Clean + Formal"];
const AI_POLISH_MODE_WEIGHTS: [f64; 4] = [1.0, 1.45, 2.05, 2.50];

fn ai_polish_mode_label(mode_idx: usize) -> &'static str {
    match mode_idx {
        0 => "Off",
        1 => "Normal",
        2 => "Formal only",
        _ => "Clean + Formal",
    }
}

fn app_style_counts(styles: &polish::StyleMap) -> (usize, usize, usize) {
    let mut as_spoken = 0;
    let mut clean = 0;
    let mut formal = 0;
    for &cat in AppCategory::ALL {
        match styles.get(cat) {
            WritingStyle::AsSpoken => as_spoken += 1,
            WritingStyle::Clean => clean += 1,
            WritingStyle::Formal => formal += 1,
        }
    }
    (as_spoken, clean, formal)
}

fn ai_polish_zero_match_tag(cfg: &AiPolishConfig, styles: &polish::StyleMap) -> Option<&'static str> {
    let (_, clean, formal) = app_style_counts(styles);
    match cfg.mode_index() {
        1 if clean == 0 => Some("no Clean apps"),
        2 if formal == 0 => Some("no Formal apps"),
        3 if clean + formal == 0 => Some("no matching apps"),
        _ => None,
    }
}

fn ai_polish_help_summary(cfg: &AiPolishConfig, styles: &polish::StyleMap) -> (String, bool) {
    let (_, clean, formal) = app_style_counts(styles);
    let missing_model = cfg.model.trim().is_empty() || cfg.endpoint.trim().is_empty();
    match cfg.mode_index() {
        0 => (
            String::from("Off — ordinary dictation stays on device. Translation profiles keep their own setting."),
            false,
        ),
        1 => {
            if clean == 0 {
                (
                    String::from("Normal won't run yet — no app is set to Clean. Set an app to Clean on the left (Formal and As spoken stay offline)."),
                    true,
                )
            } else if missing_model {
                (
                    String::from("Normal — configure an AI provider in Settings → AI Connection. Applies conservative ASR, punctuation & spacing fixes on Clean apps only."),
                    true,
                )
            } else {
                (
                    String::from("Normal fixes clear transcription errors and spacing in Clean apps. It keeps your tone and repetitions. Formal and As spoken stay offline."),
                    false,
                )
            }
        }
        2 => {
            if formal == 0 {
                (
                    String::from("AI is idle because no app is set to Formal. Choose Formal for a category such as Email."),
                    true,
                )
            } else if missing_model {
                (
                    String::from("Formal only — configure an AI provider in Settings → AI Connection. Polishes Formal apps only; Clean stays offline."),
                    true,
                )
            } else {
                (
                    String::from("AI rewrites dictation in Formal apps. Clean and As spoken stay offline."),
                    false,
                )
            }
        }
        _ => {
            if clean + formal == 0 {
                (
                    String::from("Clean + Formal won't run yet — all apps are set to As spoken. Set an app to Clean or Formal on the left."),
                    true,
                )
            } else if missing_model {
                (
                    String::from("Clean + Formal — configure an AI provider in Settings → AI Connection. Full AI polish on Clean and Formal apps."),
                    true,
                )
            } else {
                (
                    String::from("Clean + Formal cleans up phrasing in Clean apps and rewrites text in Formal apps. As spoken stays offline."),
                    false,
                )
            }
        }
    }
}

fn formatting_comparison_text(mode: usize, latinize: bool) -> String {
    let name = if latinize { "GitHub" } else { "گیت هاب" };
    let original = "گفتار خام\nخب خب می تونیم کدو روی گیت هاب بذاریم";
    let clean = match mode {
        1 => format!("اصلاح حداقلی (Normal)\nخب خب، می‌تونیم کد رو روی {name} بذاریم؟"),
        3 => format!("ویرایش روان (Clean)\nمی‌تونیم کد رو روی {name} بذاریم؟"),
        _ => format!("اصلاح آفلاین (Clean)\nخب خب می‌تونیم کدو روی {name} بذاریم"),
    };
    let formal = if matches!(mode, 2 | 3) {
        format!("نگارش رسمی (Formal)\nآیا می‌توانیم کد را روی {name} قرار دهیم؟")
    } else {
        String::from("در این حالت، سبک رسمی هم آفلاین است.")
    };
    format!("{original}\n\n{clean}\n\n{formal}")
}

fn save_ai_polish_mode(s: &HomeState, mode_idx: usize) {
    let cfg = LAST_VIEW.with(|view| {
        let cfg = &mut view.borrow_mut().ai_polish;
        cfg.set_mode_index(mode_idx);
        cfg.clone()
    });
    let _ = s.target.ivars().tx.send(Event::Cmd(Cmd::SaveAiPolish {
        config: Box::new(cfg),
        api_key_update: None,
        clear_api_key: false,
    }));
}

/// Save timeout or key clear without overwriting connection drafts or AI Polish mode.
/// The result is also written to `LAST_VIEW`, so a second edit made before the next
/// refresh builds on this one instead of reverting it.
fn save_ai_behavior(s: &HomeState, timeout_secs: Option<u64>, clear_api_key: bool) {
    let cfg = LAST_VIEW.with(|view| {
        let cfg = &mut view.borrow_mut().ai_polish;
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

fn ai_connection_fingerprint(
    provider: AiProvider,
    endpoint: &str,
    model: &str,
    key_env: &str,
    key_draft: &str,
    has_saved_key: bool,
) -> u64 {
    let key_norm = if key_draft.trim().is_empty() { "" } else { key_draft };
    fingerprint((
        matches!(provider, AiProvider::Ollama),
        endpoint.trim(),
        model.trim(),
        key_env.trim(),
        key_norm,
        has_saved_key,
    ))
}

fn current_ai_connection_fingerprint(s: &HomeState, has_saved_key: bool) -> u64 {
    ai_connection_fingerprint(
        ai_form_provider(s),
        &s.ai_endpoint_field.stringValue().to_string(),
        &s.ai_model_field.stringValue().to_string(),
        &s.ai_env_field.stringValue().to_string(),
        &s.ai_key_field.stringValue().to_string(),
        has_saved_key,
    )
}

const AI_EDITS_PENDING: &str = "Connection edits not saved yet — click Save AI Settings.";
const AI_TEST_DEFAULT: &str = "Click Test Connection to verify your Base URL, model, and key.";

fn is_ai_save_success(status: &str) -> bool {
    status.starts_with("✓ Saved") || status.starts_with("✓ AI Polish settings saved")
}

/// Never show a stale "saved" or "connected" success while the visible draft differs.
/// Preserve a Test Connection outcome when it belongs to the current (even unsaved) draft.
fn ai_status_line(status: &str, edits_pending: bool, matches_tested: bool) -> &str {
    if is_ai_save_success(status) {
        if edits_pending { AI_EDITS_PENDING } else { status }
    } else if status.starts_with('✓') || status == "Testing connection…" {
        if matches_tested {
            status
        } else if edits_pending {
            AI_EDITS_PENDING
        } else {
            AI_TEST_DEFAULT
        }
    } else {
        status
    }
}

fn is_ai_connection_field(state: &HomeState, obj: &AnyObject) -> bool {
    let ptr = (obj as *const AnyObject).cast::<()>();
    ptr == Retained::as_ptr(&state.ai_endpoint_field).cast()
        || ptr == Retained::as_ptr(&state.ai_model_field).cast()
        || ptr == Retained::as_ptr(&state.ai_key_field).cast()
        || ptr == Retained::as_ptr(&state.ai_env_field).cast()
}

fn is_offline_shortcut_field(state: &HomeState, obj: &AnyObject) -> bool {
    let ptr = (obj as *const AnyObject).cast::<()>();
    ptr == Retained::as_ptr(&state.offline_key_field).cast()
}

fn update_ai_test_label(state: &HomeState, v: &View, p: &Palette) {
    if let Some(status) = &v.ai_test_status {
        let edits_pending = ai_connection_pending(state, &v.ai_polish);
        let matches_tested = state.target.ivars().ai_tested_fingerprint.get()
            == Some(current_ai_connection_fingerprint(state, v.ai_has_saved_key));
        let line = ai_status_line(status, edits_pending, matches_tested);
        state.ai_test_lbl.setStringValue(&NSString::from_str(line));
    }
    let shown = state.ai_test_lbl.stringValue().to_string();
    if shown == AI_EDITS_PENDING {
        state.ai_test_lbl.setTextColor(Some(&p.warn_text));
    } else {
        set_message_color(&state.ai_test_lbl, message_ok(&shown), &p);
    }
}

fn refresh_ai_connection_status(state: &HomeState) {
    let p = palette(is_dark_view(&state.console_card));
    LAST_VIEW.with(|v| update_ai_test_label(state, &v.borrow(), &p));
}

/// A pack or model download is running, so the app would ignore another one. The
/// language detector downloads on its own and blocks nothing.
fn pack_download_busy(view: &View) -> bool {
    view.model_updating || view.download.as_ref().is_some_and(|(file, _, _)| file != langs::DETECTOR)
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

fn build_ai_connection_draft(
    saved: &AiPolishConfig,
    provider: AiProvider,
    endpoint: &str,
    model: &str,
    api_key_env: &str,
    raw_timeout: &str,
) -> Result<AiPolishConfig, String> {
    let timeout_secs = if raw_timeout.trim().is_empty() {
        saved.effective_timeout_secs()
    } else {
        parse_timeout_secs(raw_timeout)?
    };
    let mut draft = saved.clone();
    draft.provider = provider;
    draft.endpoint = endpoint.trim().to_owned();
    draft.model = model.trim().to_owned();
    draft.api_key_env = api_key_env.trim().to_owned();
    draft.timeout_secs = timeout_secs;
    draft.discard_inherited_env(saved);
    Ok(draft)
}

fn read_ai_form(s: &HomeState) -> Result<AiPolishConfig, String> {
    let provider = ai_form_provider(s);
    let endpoint = s.ai_endpoint_field.stringValue().to_string();
    let model = s.ai_model_field.stringValue().to_string();
    let api_key_env = s.ai_env_field.stringValue().to_string();
    let raw_timeout = s.ai_timeout_field.stringValue().to_string();
    let draft = LAST_VIEW.with(|view| {
        build_ai_connection_draft(
            &view.borrow().ai_polish,
            provider,
            &endpoint,
            &model,
            &api_key_env,
            &raw_timeout,
        )
    })?;
    s.ai_timeout_field
        .setStringValue(&NSString::from_str(&draft.timeout_secs.to_string()));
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

    // Home pane widgets (all positioned exclusively by `layout_home`)
    perm_banner: Retained<SurfaceCardView>,
    perm_label: Retained<NSTextField>,
    onboarding_banner: Retained<SurfaceCardView>,
    onboarding_title_lbl: Retained<NSTextField>,
    onboarding_body_lbl: Retained<NSTextField>,
    onboarding_action_btn: Retained<PillButtonView>,
    console_card: Retained<SurfaceCardView>,
    keycap_strip: Retained<KeycapStripView>,
    console_guide: Retained<NSTextField>,
    console_detail_lbl: Retained<NSTextField>,
    home_mic_lbl: Retained<NSTextField>,
    home_perm_status_lbl: Retained<NSTextField>,
    home_lang_lbl: Retained<NSTextField>,
    console_cfg_btn: Retained<PillButtonView>,
    console_hf_sw: Retained<ToggleSwitchView>,
    console_live_sw: Retained<ToggleSwitchView>,
    console_snd_sw: Retained<ToggleSwitchView>,
    home_next_card: Retained<SurfaceCardView>,
    home_next_badge: Retained<BadgeChipView>,
    home_next_title: Retained<NSTextField>,
    home_next_detail: Retained<NSTextField>,
    home_writing_summary: Retained<NSTextField>,
    home_last_card: Retained<SurfaceCardView>,
    home_last_meta: Retained<NSTextField>,
    home_last_text: Retained<NSTextField>,
    home_retry_btn: Retained<PillButtonView>,
    home_copy_last_btn: Retained<PillButtonView>,
    recent_card: Retained<SurfaceCardView>,
    recent_empty_lbl: Retained<NSTextField>,
    recent_scroll: Retained<NSScrollView>,

    // Writing pane (Styles & Polish | Vocabulary & Packs | Voice Snippets)
    writing_seg: Retained<SegmentedPillView>,
    writing_subpanes: Vec<Retained<FlippedView>>,
    style_segs: Vec<Retained<SegmentedPillView>>,
    writing_ai_polish_seg: Retained<SegmentedPillView>,
    styles_ai_summary: Retained<NSTextField>,
    writing_ai_provider_lbl: Retained<NSTextField>,
    ex_body: Retained<NSTextField>,
    latinize_sw: Retained<ToggleSwitchView>,
    writing_latinize_note: Retained<NSTextField>,
    vocab_latinize_status_lbl: Retained<NSTextField>,
    pack_sws: Vec<Retained<ToggleSwitchView>>,
    vocab_packs_note: Retained<NSTextField>,
    vocab_from_field: Retained<NSTextField>,
    vocab_to_field: Retained<NSTextField>,
    vocab_scroll: Retained<NSScrollView>,
    snip_trigger_field: Retained<NSTextField>,
    snip_expand_field: Retained<NSTextField>,
    snip_scroll: Retained<NSScrollView>,

    // Translate pane (Voice outputs picker/editor + Selected text & offline packs)
    trans_status_badge: Retained<StatusBadgeView>,
    prof_picker_view: Retained<FlippedView>,
    prof_editor_view: Retained<FlippedView>,
    prof_offline_view: Retained<FlippedView>,
    offline_back_btn: Retained<PillButtonView>,
    offline_enable_sw: Retained<ToggleSwitchView>,
    offline_key_field: Retained<NSTextField>,
    offline_record_btn: Retained<PillButtonView>,
    offline_compat_lbl: Retained<NSTextField>,
    offline_summary_lbl: Retained<NSTextField>,
    offline_from_pop: Retained<NSPopUpButton>,
    offline_to_pop: Retained<NSPopUpButton>,
    offline_pair_lbl: Retained<NSTextField>,
    offline_download_btn: Retained<PillButtonView>,
    offline_favorite_btn: Retained<PillButtonView>,
    offline_default_btn: Retained<PillButtonView>,
    offline_remove_btn: Retained<PillButtonView>,
    offline_cancel_btn: Retained<PillButtonView>,
    offline_status_lbl: Retained<NSTextField>,
    prof_lead_badge: Retained<BadgeChipView>,
    prof_lead_title: Retained<NSTextField>,
    prof_lead_detail: Retained<NSTextField>,
    prof_quick_enable_btn: Retained<PillButtonView>,
    prof_outputs_note: Retained<NSTextField>,
    prof_resume_btn: Retained<PillButtonView>,
    prof_outputs_scroll: Retained<NSScrollView>,
    prof_enable_sw: Retained<ToggleSwitchView>,
    prof_remember_sw: Retained<ToggleSwitchView>,
    prof_cycle_field: Retained<NSTextField>,
    prof_record_cycle_btn: Retained<PillButtonView>,
    prof_timeout_field: Retained<NSTextField>,
    prof_provider_lbl: Retained<NSTextField>,
    prof_discard_btn: Retained<PillButtonView>,
    prof_picker_status_lbl: Retained<NSTextField>,
    prof_editor_heading: Retained<NSTextField>,
    prof_badge_lbl: Retained<NSTextField>,
    prof_pos_lbl: Retained<NSTextField>,
    prof_edit_hint_lbl: Retained<NSTextField>,
    prof_active_sw: Retained<ToggleSwitchView>,
    prof_in_cycle_sw: Retained<ToggleSwitchView>,
    prof_cycle_note_lbl: Retained<NSTextField>,
    prof_name_field: Retained<NSTextField>,
    prof_target_field: Retained<NSTextField>,
    prof_shortcut_field: Retained<NSTextField>,
    prof_record_direct_btn: Retained<PillButtonView>,
    prof_engine: Retained<SegmentedPillView>,
    prof_instr_lbl: Retained<NSTextField>,
    prof_instr_field: Retained<NSTextField>,
    prof_editor_route_lbl: Retained<NSTextField>,
    prof_offline_hint: Retained<NSTextField>,
    prof_editor_offline_btn: Retained<PillButtonView>,
    prof_move_up_btn: Retained<PillButtonView>,
    prof_move_down_btn: Retained<PillButtonView>,
    prof_reset_btn: Retained<PillButtonView>,
    prof_cancel_btn: Retained<PillButtonView>,
    prof_status_lbl: Retained<NSTextField>,

    // History pane (Dictations | Weekly Stats)
    hist_sub_seg: Retained<SegmentedPillView>,
    hist_subpanes: Vec<Retained<FlippedView>>,
    hist_summary: Retained<NSTextField>,
    hist_clear_btn: Retained<PillButtonView>,
    hist_enable_sw: Retained<ToggleSwitchView>,
    hist_raw_lbl: Retained<NSTextField>,
    hist_raw_sw: Retained<ToggleSwitchView>,
    hist_search_field: Retained<NSTextField>,
    hist_scroll: Retained<NSScrollView>,
    hist_detail_meta: Retained<NSTextField>,
    hist_detail_text: Retained<NSTextField>,
    hist_detail_scroll: Retained<NSScrollView>,
    hist_detail_note: Retained<NSTextField>,
    hist_copy_btn: Retained<PillButtonView>,
    hist_delete_btn: Retained<PillButtonView>,
    stat_words_lbl: Retained<NSTextField>,
    stat_dicts_lbl: Retained<NSTextField>,
    stat_wpm_lbl: Retained<NSTextField>,
    weekly_bars: Retained<WeeklyBarsView>,
    stats_note_lbl: Retained<NSTextField>,

    // Settings pane (General | Speech Languages | AI Connection | AI Diagnostics)
    settings_sub_seg: Retained<SegmentedPillView>,
    settings_subpanes: Vec<Retained<FlippedView>>,
    ai_status_badge: Retained<StatusBadgeView>,
    // General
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
    // Speech Languages
    lang_mode_pop: Retained<NSPopUpButton>,
    pack_rows: Vec<PackRowWidgets>,
    // AI Connection
    ai_timeout_field: Retained<NSTextField>,
    ai_provider_pop: Retained<NSPopUpButton>,
    ai_endpoint_field: Retained<NSTextField>,
    ai_model_field: Retained<NSTextField>,
    ai_key_field: Retained<NSSecureTextField>,
    ai_key_badge: Retained<NSTextField>,
    ai_clear_key_btn: Retained<PillButtonView>,
    ai_env_field: Retained<NSTextField>,
    ai_test_lbl: Retained<NSTextField>,
    ai_scope_summary_lbl: Retained<NSTextField>,
    // AI Diagnostics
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
}

thread_local! {
    static RETRY_AVAILABLE: Cell<bool> = const { Cell::new(false) };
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
// Single-Source-of-Truth Home Layout (flipped top-down coordinates!)
// ---------------------------------------------------------------------------

fn layout_home(state: &HomeState, has_perm: bool, show_onboarding: bool) {
    let mut top_y = 0.0;
    state.perm_banner.setHidden(!has_perm);
    if has_perm {
        state
            .perm_banner
            .setFrame(NSRect::new(NSPoint::new(0.0, top_y), NSSize::new(CONTENT_W, 38.0)));
        top_y += 44.0;
    }

    state.onboarding_banner.setHidden(!show_onboarding);
    if show_onboarding {
        state
            .onboarding_banner
            .setFrame(NSRect::new(NSPoint::new(0.0, top_y), NSSize::new(CONTENT_W, 46.0)));
        top_y += 54.0;
    }

    let body_h = CONTENT_H - top_y;
    let left_w = 368.0;
    let gap = 16.0;
    let right_x = left_w + gap;
    let right_w = CONTENT_W - right_x; // 536

    // Left Console card (hotkey, mic/status/permissions, quick controls, action buttons)
    state
        .console_card
        .setFrame(NSRect::new(NSPoint::new(0.0, top_y), NSSize::new(left_w, body_h)));
    let btn_y = (body_h - 44.0).max(422.0);
    state
        .console_cfg_btn
        .setFrame(NSRect::new(NSPoint::new(16.0, btn_y), NSSize::new(left_w - 32.0, 30.0)));

    // Right column: Next Dictation (110), Last Dictation (144), Recent (remainder)
    let next_h = 110.0;
    state
        .home_next_card
        .setFrame(NSRect::new(NSPoint::new(right_x, top_y), NSSize::new(right_w, next_h)));

    let last_y = top_y + next_h + 12.0;
    let last_h = 144.0;
    state
        .home_last_card
        .setFrame(NSRect::new(NSPoint::new(right_x, last_y), NSSize::new(right_w, last_h)));

    let rec_y = last_y + last_h + 12.0;
    let rec_h = (CONTENT_H - rec_y).max(160.0);
    state
        .recent_card
        .setFrame(NSRect::new(NSPoint::new(right_x, rec_y), NSSize::new(right_w, rec_h)));
    state.recent_scroll.setFrame(NSRect::new(
        NSPoint::new(12.0, 46.0),
        NSSize::new(right_w - 24.0, (rec_h - 56.0).max(60.0)),
    ));
    state.recent_empty_lbl.setFrame(NSRect::new(
        NSPoint::new(24.0, 46.0 + ((rec_h - 56.0) - 38.0) * 0.5),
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
        let nav_start_x = 206.0;
        let nav_w = 104.0;
        let nav_gap = 6.0;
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
        // PANE 0: HOME (NEXT DICTATION, HOTKEY, MIC/STATUS, LAST RESULT)
        // ===================================================================
        let p_home = FlippedView::new(mtm, pane_rect);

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
        p_home.addSubview(&perm_banner);

        // First-run guidance band (shown only when `!View.onboarding_done`)
        let onboarding_banner = SurfaceCardView::with_tone(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, 46.0)),
            CardTone::AccentLead,
            10.0,
        );
        let onboarding_title_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(18.0, 6.0), NSSize::new(pw - 226.0, 17.0)),
            "Welcome to Walkie",
            12.5,
            0.35,
            &primary,
        );
        let onboarding_body_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(18.0, 24.0), NSSize::new(pw - 226.0, 16.0)),
            "Hold your shortcut in any app and speak a test sentence. Your result appears below.",
            11.5,
            0.0,
            &muted,
        );
        onboarding_body_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let onboarding_action_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 200.0, 9.0), NSSize::new(186.0, 28.0)),
            "Start dictating",
            ButtonKind::Primary,
            PillAction::FinishOnboarding,
        );
        onboarding_banner.addSubview(&onboarding_title_lbl);
        onboarding_banner.addSubview(&onboarding_body_lbl);
        onboarding_banner.addSubview(&onboarding_action_btn);
        onboarding_banner.setHidden(true);
        p_home.addSubview(&onboarding_banner);

        let left_w = 368.0;
        let right_x = left_w + 16.0;
        let right_w = pw - right_x;

        // Left Console Card: Hotkey, Microphone & Status/Permissions, Quick Controls
        let console_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(left_w, ph)),
        );
        console_card.set_hairlines(vec![192.0, 295.0]);

        let overline_ptt = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(left_w - 32.0, 15.0)),
            "DICTATION SHORTCUT",
            10.5,
            0.35,
            &accent,
        );
        console_card.addSubview(&overline_ptt);
        accent_labels.push(overline_ptt);
        let keycap_strip = KeycapStripView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 35.0), NSSize::new(left_w - 32.0, 68.0)),
        );
        console_card.addSubview(&keycap_strip);

        let guide1 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 111.0), NSSize::new(left_w - 32.0, 19.0)),
            "Hold to dictate · Release to type",
            13.0,
            0.3,
            &primary,
        );
        guide1.setAlignment(NSTextAlignment::Center);
        let guide2 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 131.0), NSSize::new(left_w - 32.0, 16.0)),
            "Double-tap for Hands-Free · Esc cancels",
            11.5,
            0.0,
            &muted,
        );
        guide2.setAlignment(NSTextAlignment::Center);
        let console_detail_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 152.0), NSSize::new(left_w - 32.0, 34.0)),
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

        let overline_mic = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 202.0), NSSize::new(left_w - 32.0, 15.0)),
            "MICROPHONE & STATUS",
            10.5,
            0.35,
            &accent,
        );
        console_card.addSubview(&overline_mic);
        accent_labels.push(overline_mic);

        let home_mic_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 223.0), NSSize::new(left_w - 32.0, 18.0)),
            "Microphone: System Default",
            12.5,
            0.25,
            &primary,
        );
        home_mic_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        console_card.addSubview(&home_mic_lbl);

        let home_perm_status_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 245.0), NSSize::new(left_w - 32.0, 18.0)),
            "Permissions: Ready",
            12.0,
            0.25,
            &muted,
        );
        home_perm_status_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        console_card.addSubview(&home_perm_status_lbl);

        let home_lang_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 267.0), NSSize::new(left_w - 114.0, 18.0)),
            "Speech language: Auto-detect",
            11.5,
            0.0,
            &muted,
        );
        home_lang_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        console_card.addSubview(&home_lang_lbl);
        console_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(left_w - 92.0, 263.0), NSSize::new(76.0, 24.0)),
            "Change",
            ButtonKind::Ghost,
            PillAction::OpenSpeechLanguages,
        ));

        let overline_quick = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 305.0), NSSize::new(left_w - 32.0, 15.0)),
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
            328.0,
            left_w - 32.0,
            "Double-tap Hands-Free lock",
            SwitchAction::HandsFree,
        );
        let console_live_sw = add_switch_row(
            mtm,
            &console_card,
            16.0,
            358.0,
            left_w - 32.0,
            "Live preview card while speaking",
            SwitchAction::LivePreview,
        );
        let console_snd_sw = add_switch_row(
            mtm,
            &console_card,
            16.0,
            388.0,
            left_w - 32.0,
            "Subtle sound cues",
            SwitchAction::SoundCues,
        );

        let console_cfg_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, ph - 44.0), NSSize::new(left_w - 32.0, 30.0)),
            "Shortcut & Mic…",
            ButtonKind::Primary,
            PillAction::OpenSettings,
        );
        console_card.addSubview(&console_cfg_btn);
        p_home.addSubview(&console_card);

        // Right Column Top: Next Dictation Card (active output, target & actual processing route)
        let home_next_card = SurfaceCardView::with_tone(
            mtm,
            NSRect::new(NSPoint::new(right_x, 0.0), NSSize::new(right_w, 110.0)),
            CardTone::AccentLead,
            14.0,
        );
        let overline_home_next = make_label(
            mtm,
            NSRect::new(NSPoint::new(18.0, 11.0), NSSize::new(220.0, 15.0)),
            "NEXT DICTATION",
            10.5,
            0.35,
            &accent,
        );
        home_next_card.addSubview(&overline_home_next);
        accent_labels.push(overline_home_next);

        let home_next_badge = BadgeChipView::new(
            mtm,
            NSRect::new(NSPoint::new(18.0, 30.0), NSSize::new(56.0, 24.0)),
            "DICT",
            BadgeChipTone::Available,
        );
        home_next_card.addSubview(&home_next_badge);

        let home_next_title = make_label(
            mtm,
            NSRect::new(NSPoint::new(82.0, 30.0), NSSize::new(right_w - 232.0, 24.0)),
            "Dictation",
            16.5,
            0.35,
            &primary,
        );
        home_next_title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        home_next_card.addSubview(&home_next_title);

        let home_next_detail = make_label(
            mtm,
            NSRect::new(NSPoint::new(18.0, 58.0), NSSize::new(right_w - 168.0, 18.0)),
            "Same language · On device",
            12.5,
            0.2,
            &primary,
        );
        home_next_detail.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        home_next_card.addSubview(&home_next_detail);

        let home_writing_summary = make_label(
            mtm,
            NSRect::new(NSPoint::new(18.0, 80.0), NSSize::new(right_w - 168.0, 18.0)),
            "Style: Clean · English → Latin: On · AI Polish: Off",
            11.5,
            0.0,
            &muted,
        );
        home_writing_summary.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        home_next_card.addSubview(&home_writing_summary);

        home_next_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(right_w - 138.0, 24.0), NSSize::new(122.0, 30.0)),
            "Change…",
            ButtonKind::Primary,
            PillAction::OpenTranslate,
        ));
        home_next_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(right_w - 138.0, 64.0), NSSize::new(122.0, 26.0)),
            "Writing →",
            ButtonKind::Ghost,
            PillAction::OpenWriting,
        ));
        p_home.addSubview(&home_next_card);

        // Right Column Mid: Last Dictation Result & Copy
        let home_last_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(right_x, 122.0), NSSize::new(right_w, 144.0)),
        );
        home_last_card.set_hairlines(vec![40.0]);
        let overline_last = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 12.0), NSSize::new(108.0, 16.0)),
            "LAST DICTATION",
            10.5,
            0.35,
            &accent,
        );
        home_last_card.addSubview(&overline_last);
        accent_labels.push(overline_last);

        let home_last_meta = make_label(
            mtm,
            NSRect::new(NSPoint::new(128.0, 12.0), NSSize::new(right_w - 340.0, 16.0)),
            "No dictations yet",
            11.5,
            0.0,
            &muted,
        );
        home_last_meta.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        home_last_card.addSubview(&home_last_meta);

        let home_retry_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(right_w - 206.0, 7.0), NSSize::new(88.0, 26.0)),
            "Retry",
            ButtonKind::Ghost,
            PillAction::RetryTranslation,
        );
        home_retry_btn.setHidden(true);
        home_last_card.addSubview(&home_retry_btn);

        let home_copy_last_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(right_w - 110.0, 7.0), NSSize::new(94.0, 26.0)),
            "Copy Last",
            ButtonKind::Quiet,
            PillAction::CopyLast,
        );
        home_last_card.addSubview(&home_copy_last_btn);

        let home_last_well = SurfaceCardView::with_tone(
            mtm,
            NSRect::new(NSPoint::new(14.0, 48.0), NSSize::new(right_w - 28.0, 84.0)),
            CardTone::Inset,
            10.0,
        );
        let home_last_text = make_label(
            mtm,
            NSRect::new(NSPoint::new(12.0, 10.0), NSSize::new(right_w - 52.0, 64.0)),
            "Hold your shortcut in any app and speak. Your latest dictation will appear here.",
            13.0,
            0.0,
            &muted,
        );
        home_last_text.setMaximumNumberOfLines(3);
        home_last_text.setSelectable(true);
        home_last_text.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        home_last_well.addSubview(&home_last_text);
        home_last_card.addSubview(&home_last_well);
        p_home.addSubview(&home_last_card);

        // Right Column Bottom: Recent Dictations (with jump to Weekly Stats & History)
        let recent_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(right_x, 278.0), NSSize::new(right_w, 296.0)),
        );
        recent_card.set_hairlines(vec![42.0]);
        recent_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 13.0), NSSize::new(190.0, 18.0)),
            "Earlier Dictations",
            13.5,
            0.3,
            &primary,
        ));
        recent_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(right_w - 238.0, 8.0), NSSize::new(104.0, 26.0)),
            "Weekly Stats",
            ButtonKind::Ghost,
            PillAction::OpenHistoryStats,
        ));
        let open_hist_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(right_w - 128.0, 8.0), NSSize::new(116.0, 26.0)),
            "Open History →",
            ButtonKind::Ghost,
            PillAction::OpenHistory,
        );
        recent_card.addSubview(&open_hist_btn);

        let recent_empty_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(24.0, 130.0), NSSize::new(right_w - 48.0, 38.0)),
            "Earlier dictations will appear here.",
            13.0,
            0.0,
            &muted,
        );
        recent_empty_lbl.setAlignment(NSTextAlignment::Center);
        recent_empty_lbl.setMaximumNumberOfLines(2);
        recent_card.addSubview(&recent_empty_lbl);

        let recent_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(12.0, 46.0), NSSize::new(right_w - 24.0, 240.0)),
        );
        recent_scroll.setHidden(true);
        recent_card.addSubview(&recent_scroll);
        p_home.addSubview(&recent_card);

        // ===================================================================
        // PANE 1: WRITING (STYLES & POLISH | VOCABULARY & PACKS | SNIPPETS)
        // ===================================================================
        let p_writing = FlippedView::new(mtm, pane_rect);
        p_writing.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(220.0, 28.0)),
            "Writing",
            21.0,
            0.35,
            &primary,
        ));
        let writing_seg = SegmentedPillView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 430.0, 0.0), NSSize::new(430.0, 32.0)),
            vec!["Styles & Polish", "Vocabulary & Packs", "Voice Snippets"],
            0,
            SegAction::WritingSubtab,
        );
        p_writing.addSubview(&writing_seg);

        let sub_rect = NSRect::new(NSPoint::new(0.0, 42.0), NSSize::new(pw, ph - 42.0));
        let sh = sub_rect.size.height;

        // Subpane 0: Styles, Optional AI Polish & English Terms
        let sp_styles = FlippedView::new(mtm, sub_rect);
        sp_styles.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, 18.0)),
            "Walkie detects the active app category. As spoken never calls AI Polish.",
            12.0,
            0.0,
            &muted,
        ));

        let cat_w = 492.0;
        let ex_w = pw - 16.0 - cat_w;
        let cat_row_h = 65.0;
        let cat_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 26.0), NSSize::new(cat_w, cat_row_h * 6.0)),
        );
        cat_card.set_hairlines((1..6).map(|i| i as f64 * cat_row_h).collect());
        let mut style_segs = Vec::new();
        for (i, cat) in AppCategory::ALL.iter().enumerate() {
            let y = (i as f64) * cat_row_h;
            cat_card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(16.0, y + 11.0), NSSize::new(220.0, 18.0)),
                cat.label(),
                13.0,
                0.3,
                &primary,
            ));
            cat_card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(16.0, y + 33.0), NSSize::new(cat_w - 246.0, 18.0)),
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

        // Single canonical English words / Latinize control
        let latinize_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 428.0), NSSize::new(cat_w, 98.0)),
        );
        let overline_eng = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 11.0), NSSize::new(cat_w - 32.0, 15.0)),
            "ENGLISH WORDS",
            10.5,
            0.35,
            &accent,
        );
        latinize_card.addSubview(&overline_eng);
        accent_labels.push(overline_eng);
        let latinize_sw = add_switch_row(
            mtm,
            &latinize_card,
            16.0,
            33.0,
            cat_w - 32.0,
            "Convert English tech terms & proper nouns to Latin script",
            SwitchAction::Latinize,
        );
        let writing_latinize_note = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 61.0), NSSize::new(cat_w - 32.0, 28.0)),
            "Enabled built-in packs convert Persian-transcribed English terms offline.",
            11.0,
            0.0,
            &muted,
        );
        writing_latinize_note.setMaximumNumberOfLines(2);
        latinize_card.addSubview(&writing_latinize_note);
        sp_styles.addSubview(&latinize_card);

        // Right top: Single segmented AI Polish control (Off | Normal | Formal only | Clean + Formal)
        let ai_polish_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(cat_w + 16.0, 26.0), NSSize::new(ex_w, 228.0)),
        );
        ai_polish_card.set_hairlines(vec![174.0]);
        let overline_opt_ai = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 11.0), NSSize::new(ex_w - 32.0, 15.0)),
            "OPTIONAL AI POLISH (SAME LANGUAGE)",
            10.5,
            0.35,
            &accent,
        );
        ai_polish_card.addSubview(&overline_opt_ai);
        accent_labels.push(overline_opt_ai);

        let writing_ai_polish_seg = SegmentedPillView::new_weighted(
            mtm,
            NSRect::new(NSPoint::new(16.0, 32.0), NSSize::new(ex_w - 32.0, 32.0)),
            AI_POLISH_MODE_LABELS.to_vec(),
            AI_POLISH_MODE_WEIGHTS.to_vec(),
            0,
            SegAction::AiPolishMode,
        );
        ai_polish_card.addSubview(&writing_ai_polish_seg);

        let styles_ai_summary = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 70.0), NSSize::new(ex_w - 32.0, 50.0)),
            "Off — ordinary dictation stays on device. Translation profiles keep their own setting.",
            11.5,
            0.0,
            &muted,
        );
        styles_ai_summary.setMaximumNumberOfLines(3);
        ai_polish_card.addSubview(&styles_ai_summary);

        let writing_ai_provider_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 126.0), NSSize::new(ex_w - 32.0, 16.0)),
            "Shared AI provider · Not configured",
            11.5,
            0.25,
            &primary,
        );
        writing_ai_provider_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        ai_polish_card.addSubview(&writing_ai_provider_lbl);

        ai_polish_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 146.0), NSSize::new(ex_w - 32.0, 16.0)),
            "If AI Polish fails, Walkie uses offline Clean.",
            11.0,
            0.0,
            &muted,
        ));

        ai_polish_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 186.0), NSSize::new(230.0, 30.0)),
            "AI Connection in Settings →",
            ButtonKind::Quiet,
            PillAction::OpenSettingsAi,
        ));
        ai_polish_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(256.0, 186.0), NSSize::new(ex_w - 272.0, 30.0)),
            "Diagnostics",
            ButtonKind::Ghost,
            PillAction::OpenSettingsAiDiagnostics,
        ));
        sp_styles.addSubview(&ai_polish_card);

        // Right bottom: Formatting Comparison
        let ex_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(cat_w + 16.0, 264.0), NSSize::new(ex_w, 262.0)),
        );
        ex_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 12.0), NSSize::new(ex_w - 32.0, 18.0)),
            "Formatting Comparison",
            13.5,
            0.3,
            &primary,
        ));
        let ex_well = SurfaceCardView::with_tone(
            mtm,
            NSRect::new(NSPoint::new(14.0, 36.0), NSSize::new(ex_w - 28.0, 214.0)),
            CardTone::Inset,
            10.0,
        );
        let ex_body = make_label(
            mtm,
            NSRect::new(NSPoint::new(12.0, 8.0), NSSize::new(ex_w - 52.0, 198.0)),
            "",
            11.5,
            0.0,
            &primary,
        );
        ex_body.setMaximumNumberOfLines(0);
        set_bidi_label(&ex_body, &formatting_comparison_text(0, true), 11.5);
        ex_well.addSubview(&ex_body);
        ex_card.addSubview(&ex_well);
        sp_styles.addSubview(&ex_card);

        // Subpane 1: Vocabulary & Packs
        let sp_vocab = FlippedView::new(mtm, sub_rect);
        let lat_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, 46.0)),
        );
        let vocab_latinize_status_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(pw - 196.0, 18.0)),
            "English tech terms → Latin: On (manage in Styles & Polish)",
            12.5,
            0.25,
            &primary,
        );
        vocab_latinize_status_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        lat_card.addSubview(&vocab_latinize_status_lbl);
        lat_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 170.0, 9.0), NSSize::new(154.0, 28.0)),
            "Styles & Polish →",
            ButtonKind::Ghost,
            PillAction::OpenWritingStyles,
        ));
        sp_vocab.addSubview(&lat_card);

        let overline_packs = make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 58.0), NSSize::new(460.0, 16.0)),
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
            let y = 80.0 + (row as f64) * 68.0;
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
            NSRect::new(NSPoint::new(0.0, 214.0), NSSize::new(pw, 16.0)),
            "Running offline — enabled built-in packs above convert Persian-transcribed English terms locally.",
            11.0,
            0.0,
            &muted,
        );
        sp_vocab.addSubview(&vocab_packs_note);

        let overline_vocab = make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 240.0), NSSize::new(500.0, 16.0)),
            "CUSTOM VOCABULARY (CLEAN & FORMAL · OFFLINE AND BEFORE AI)",
            10.5,
            0.35,
            &accent,
        );
        sp_vocab.addSubview(&overline_vocab);
        accent_labels.push(overline_vocab);
        let vocab_from_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 262.0), NSSize::new(260.0, 28.0)),
        );
        vocab_from_field.setPlaceholderString(Some(&NSString::from_str("Spoken (e.g. واکی)")));
        let vocab_to_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(268.0, 262.0), NSSize::new(pw - 368.0, 28.0)),
        );
        vocab_to_field.setPlaceholderString(Some(&NSString::from_str("Write as (e.g. Walkie)")));
        sp_vocab.addSubview(&vocab_from_field);
        sp_vocab.addSubview(&vocab_to_field);
        sp_vocab.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 90.0, 261.0), NSSize::new(90.0, 30.0)),
            "Add",
            ButtonKind::Primary,
            PillAction::AddVocab,
        ));

        let vocab_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(0.0, 302.0), NSSize::new(pw, sh - 302.0)),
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

        p_writing.addSubview(&sp_styles);
        p_writing.addSubview(&sp_vocab);
        p_writing.addSubview(&sp_snip);
        p_writing.setHidden(true);

        // ===================================================================
        // PANE 2: TRANSLATE (VOICE OUTPUTS + SELECTED TEXT & OFFLINE PACKS)
        // ===================================================================
        let p_translate = FlippedView::new(mtm, pane_rect);
        p_translate.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(112.0, 28.0)),
            "Translate",
            21.0,
            0.35,
            &primary,
        ));
        p_translate.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(116.0, 7.0), NSSize::new(pw - 394.0, 18.0)),
            "Choose your next dictation output, or translate selected text.",
            12.0,
            0.0,
            &muted,
        ));
        let trans_status_badge = StatusBadgeView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 266.0, 2.0), NSSize::new(266.0, 26.0)),
        );
        p_translate.addSubview(&trans_status_badge);

        let trans_sub_h = ph - 38.0;
        let trans_sub_rect = NSRect::new(NSPoint::new(0.0, 38.0), NSSize::new(pw, trans_sub_h));
        let sp_translate_body = FlippedView::new(mtm, trans_sub_rect);
        let trans_local_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, trans_sub_h));

        // 2A. Picker View (Phase 1 Voice outputs + dedicated Selected text & offline packs card)
        let prof_picker_view = FlippedView::new(mtm, trans_local_rect);

        // Lead card: explicit Next dictation / current output + quick enable + AI Connection link
        let prof_lead_card = SurfaceCardView::with_tone(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, 78.0)),
            CardTone::AccentLead,
            14.0,
        );
        let overline_next = make_label(
            mtm,
            NSRect::new(NSPoint::new(18.0, 9.0), NSSize::new(220.0, 15.0)),
            "NEXT DICTATION",
            10.5,
            0.35,
            &accent,
        );
        prof_lead_card.addSubview(&overline_next);
        accent_labels.push(overline_next);

        let prof_lead_badge = BadgeChipView::new(
            mtm,
            NSRect::new(NSPoint::new(18.0, 28.0), NSSize::new(50.0, 24.0)),
            "DICT",
            BadgeChipTone::Muted,
        );
        prof_lead_card.addSubview(&prof_lead_badge);

        let prof_lead_title = make_label(
            mtm,
            NSRect::new(NSPoint::new(76.0, 28.0), NSSize::new(490.0, 24.0)),
            "Dictation",
            16.5,
            0.35,
            &primary,
        );
        prof_lead_title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        prof_lead_card.addSubview(&prof_lead_title);

        let prof_lead_detail = make_label(
            mtm,
            NSRect::new(NSPoint::new(18.0, 54.0), NSSize::new(548.0, 18.0)),
            "Same language · On device",
            12.0,
            0.0,
            &muted,
        );
        prof_lead_detail.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        prof_lead_card.addSubview(&prof_lead_detail);

        let prof_quick_enable_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 324.0, 25.0), NSSize::new(150.0, 28.0)),
            "Enable Translation",
            ButtonKind::Primary,
            PillAction::ProfQuickEnable,
        );
        prof_lead_card.addSubview(&prof_quick_enable_btn);

        prof_lead_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 166.0, 25.0), NSSize::new(150.0, 28.0)),
            "AI Connection…",
            ButtonKind::Ghost,
            PillAction::OpenSettingsAi,
        ));
        prof_picker_view.addSubview(&prof_lead_card);

        // Middle card: Scrollable list of ALL saved outputs (Dictation first, active indicator, Use now + Edit…)
        let prof_outputs_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 86.0), NSSize::new(pw, 238.0)),
        );
        prof_outputs_card.set_hairlines(vec![42.0]);
        let overline_outputs = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 13.0), NSSize::new(124.0, 16.0)),
            "VOICE OUTPUTS",
            10.5,
            0.35,
            &accent,
        );
        prof_outputs_card.addSubview(&overline_outputs);
        accent_labels.push(overline_outputs);

        let prof_outputs_note = make_label(
            mtm,
            NSRect::new(NSPoint::new(146.0, 13.0), NSSize::new(520.0, 16.0)),
            "Use now selects the next output. Edit… opens its settings.",
            11.5,
            0.0,
            &muted,
        );
        prof_outputs_note.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        prof_outputs_card.addSubview(&prof_outputs_note);

        let prof_resume_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 242.0, 7.0), NSSize::new(108.0, 28.0)),
            "Resume Draft",
            ButtonKind::Ghost,
            PillAction::ProfResumeEdit,
        );
        prof_resume_btn.setHidden(true);
        prof_outputs_card.addSubview(&prof_resume_btn);

        prof_outputs_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 126.0, 7.0), NSSize::new(110.0, 28.0)),
            "+ Add Profile",
            ButtonKind::Quiet,
            PillAction::ProfAdd,
        ));

        let prof_outputs_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(8.0, 46.0), NSSize::new(pw - 16.0, 186.0)),
        );
        prof_outputs_card.addSubview(&prof_outputs_scroll);
        prof_picker_view.addSubview(&prof_outputs_card);

        // Separate card: Selected text & offline packs (explicitly distinct from Voice Outputs)
        let prof_selected_text_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 332.0), NSSize::new(pw, 62.0)),
        );
        let overline_sel_txt = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 10.0), NSSize::new(320.0, 15.0)),
            "SELECTED TEXT & OFFLINE PACKS",
            10.5,
            0.35,
            &accent,
        );
        prof_selected_text_card.addSubview(&overline_sel_txt);
        accent_labels.push(overline_sel_txt);

        let sel_txt_desc = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 30.0), NSSize::new(pw - 278.0, 20.0)),
            "Use a separate shortcut to translate selected text without changing your dictation profile.",
            11.5,
            0.0,
            &muted,
        );
        sel_txt_desc.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        prof_selected_text_card.addSubview(&sel_txt_desc);

        prof_selected_text_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 250.0, 17.0), NSSize::new(234.0, 28.0)),
            "Selected text & offline packs →",
            ButtonKind::Quiet,
            PillAction::OpenOffline,
        ));
        prof_picker_view.addSubview(&prof_selected_text_card);

        // Bottom card: Shared switching, shortcut, remember & AI timeout settings
        let prof_shared_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 402.0), NSSize::new(pw, trans_sub_h - 402.0)),
        );
        prof_shared_card.set_hairlines(vec![60.0]);
        let overline_p1 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 9.0), NSSize::new(240.0, 15.0)),
            "SWITCHING & SHARED SETTINGS",
            10.5,
            0.35,
            &accent,
        );
        prof_shared_card.addSubview(&overline_p1);
        accent_labels.push(overline_p1);

        let prof_provider_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(266.0, 9.0), NSSize::new(pw - 282.0, 15.0)),
            "Shared AI provider · Configure in Settings → AI Connection",
            11.5,
            0.0,
            &muted,
        );
        prof_provider_lbl.setAlignment(NSTextAlignment::Right);
        prof_provider_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        prof_shared_card.addSubview(&prof_provider_lbl);

        let prof_enable_sw = add_switch_row(
            mtm,
            &prof_shared_card,
            16.0,
            32.0,
            412.0,
            "Enable profile switching & translation",
            SwitchAction::ProfEnable,
        );
        let prof_remember_sw = add_switch_row(
            mtm,
            &prof_shared_card,
            468.0,
            32.0,
            pw - 484.0,
            "Remember active profile on restart",
            SwitchAction::ProfRemember,
        );

        prof_shared_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 74.0), NSSize::new(102.0, 18.0)),
            "Switch shortcut",
            12.5,
            0.25,
            &primary,
        ));
        let prof_cycle_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(122.0, 70.0), NSSize::new(122.0, 26.0)),
        );
        prof_cycle_field.setPlaceholderString(Some(&NSString::from_str("Optional")));
        let prof_record_cycle_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(252.0, 69.0), NSSize::new(80.0, 28.0)),
            "Record…",
            ButtonKind::Quiet,
            PillAction::ProfRecordCycle,
        );
        prof_shared_card.addSubview(&prof_cycle_field);
        prof_shared_card.addSubview(&prof_record_cycle_btn);

        prof_shared_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(350.0, 74.0), NSSize::new(88.0, 18.0)),
            "AI timeout (s)",
            12.5,
            0.25,
            &primary,
        ));
        let prof_timeout_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(442.0, 70.0), NSSize::new(52.0, 26.0)),
        );
        prof_timeout_field.setAlignment(NSTextAlignment::Center);
        prof_shared_card.addSubview(&prof_timeout_field);

        let prof_discard_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 236.0, 69.0), NSSize::new(78.0, 28.0)),
            "Discard",
            ButtonKind::DangerGhost,
            PillAction::ProfDiscard,
        );
        prof_discard_btn.setHidden(true);
        prof_shared_card.addSubview(&prof_discard_btn);

        prof_shared_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 150.0, 69.0), NSSize::new(134.0, 28.0)),
            "Save Settings",
            ButtonKind::Primary,
            PillAction::ProfSave,
        ));

        let prof_picker_status_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 102.0), NSSize::new(pw - 32.0, 26.0)),
            "Enable translation and at least one profile to switch modes.",
            11.5,
            0.0,
            &muted,
        );
        prof_picker_status_lbl.setMaximumNumberOfLines(2);
        prof_shared_card.addSubview(&prof_picker_status_lbl);
        prof_picker_view.addSubview(&prof_shared_card);

        // 2B. On-Demand Profile Editor View (Phase 1 editor unchanged)
        let prof_editor_view = FlippedView::new(mtm, trans_local_rect);
        prof_editor_view.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 3.0), NSSize::new(148.0, 28.0)),
            "← Back to Outputs",
            ButtonKind::Quiet,
            PillAction::ProfBack,
        ));
        let prof_editor_heading = make_label(
            mtm,
            NSRect::new(NSPoint::new(162.0, 4.0), NSSize::new(438.0, 26.0)),
            "Edit Profile",
            17.0,
            0.35,
            &primary,
        );
        prof_editor_heading.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        prof_editor_view.addSubview(&prof_editor_heading);

        let prof_badge_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(610.0, 8.0), NSSize::new(144.0, 18.0)),
            "Menu badge: EN",
            11.5,
            0.35,
            &accent,
        );
        prof_badge_lbl.setAlignment(NSTextAlignment::Right);
        prof_editor_view.addSubview(&prof_badge_lbl);
        accent_labels.push(prof_badge_lbl.clone());

        let prof_pos_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(764.0, 8.0), NSSize::new(156.0, 18.0)),
            "Position 1 of 5",
            11.5,
            0.0,
            &muted,
        );
        prof_pos_lbl.setAlignment(NSTextAlignment::Right);
        prof_editor_view.addSubview(&prof_pos_lbl);

        // Editor Left Card: Name, Target, Engine, Instructions / Offline hint, Test Sample output
        let ed_left_w = 566.0;
        let ed_right_x = ed_left_w + 14.0;
        let ed_right_w = pw - ed_right_x; // 340.0
        let ed_card_h = 442.0;

        let prof_edit = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 42.0), NSSize::new(ed_left_w, ed_card_h)),
        );
        prof_edit.set_hairlines(vec![44.0, 344.0]);

        let prof_edit_hint_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 13.0), NSSize::new(ed_left_w - 32.0, 18.0)),
            "Saving will not switch your active output.",
            11.5,
            0.25,
            &muted,
        );
        prof_edit_hint_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        prof_edit.addSubview(&prof_edit_hint_lbl);

        prof_edit.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 58.0), NSSize::new(114.0, 18.0)),
            "Profile name",
            12.5,
            0.25,
            &primary,
        ));
        let prof_name_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(136.0, 54.0), NSSize::new(ed_left_w - 152.0, 26.0)),
        );
        prof_edit.addSubview(&prof_name_field);

        prof_edit.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 94.0), NSSize::new(114.0, 18.0)),
            "Target language",
            12.5,
            0.25,
            &primary,
        ));
        let prof_target_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(136.0, 90.0), NSSize::new(ed_left_w - 152.0, 26.0)),
        );
        prof_edit.addSubview(&prof_target_field);

        prof_edit.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 132.0), NSSize::new(114.0, 18.0)),
            "Process with",
            12.5,
            0.25,
            &primary,
        ));
        let prof_engine = SegmentedPillView::new(
            mtm,
            NSRect::new(NSPoint::new(136.0, 128.0), NSSize::new(ed_left_w - 152.0, 28.0)),
            vec!["AI", "Offline · tinytranslate"],
            0,
            SegAction::ProfileEngine,
        );
        prof_edit.addSubview(&prof_engine);

        let prof_offline_hint = make_label(
            mtm,
            NSRect::new(NSPoint::new(136.0, 170.0), NSSize::new(ed_left_w - 152.0, 84.0)),
            "Text stays on this device via tinytranslate (no API key needed). Enter a supported language name or code such as English, Persian, or fa. Missing packs download on first use.",
            12.0,
            0.0,
            &muted,
        );
        prof_offline_hint.setMaximumNumberOfLines(5);
        prof_offline_hint.setHidden(true);
        prof_edit.addSubview(&prof_offline_hint);

        let prof_editor_offline_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(130.0, 262.0), NSSize::new(228.0, 28.0)),
            "Selected text & offline packs →",
            ButtonKind::Ghost,
            PillAction::OpenOffline,
        );
        prof_editor_offline_btn.setHidden(true);
        prof_edit.addSubview(&prof_editor_offline_btn);

        let prof_instr_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 172.0), NSSize::new(114.0, 18.0)),
            "Instruction",
            12.5,
            0.25,
            &primary,
        );
        prof_edit.addSubview(&prof_instr_lbl);
        let prof_instr_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(136.0, 168.0), NSSize::new(ed_left_w - 152.0, 112.0)),
        );
        prof_instr_field.setMaximumNumberOfLines(6);
        prof_edit.addSubview(&prof_instr_field);

        let prof_editor_route_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(136.0, 288.0), NSSize::new(ed_left_w - 152.0, 44.0)),
            "Uses your shared AI provider. Audio stays on this device.",
            11.5,
            0.0,
            &muted,
        );
        prof_editor_route_lbl.setMaximumNumberOfLines(3);
        prof_edit.addSubview(&prof_editor_route_lbl);

        let prof_status_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 354.0), NSSize::new(ed_left_w - 32.0, 76.0)),
            "Your sample translation will appear here.",
            11.5,
            0.0,
            &muted,
        );
        prof_status_lbl.setMaximumNumberOfLines(4);
        prof_edit.addSubview(&prof_status_lbl);
        prof_editor_view.addSubview(&prof_edit);

        // Editor Right Card: Availability & Cycle, Direct Shortcut, Order & Reset/Delete
        let prof_side = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(ed_right_x, 42.0), NSSize::new(ed_right_w, ed_card_h)),
        );
        prof_side.set_hairlines(vec![128.0, 266.0]);

        let overline_avail = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 12.0), NSSize::new(ed_right_w - 32.0, 16.0)),
            "AVAILABILITY & CYCLE",
            10.5,
            0.35,
            &accent,
        );
        prof_side.addSubview(&overline_avail);
        accent_labels.push(overline_avail);

        let prof_active_sw = add_switch_row(
            mtm,
            &prof_side,
            16.0,
            38.0,
            ed_right_w - 32.0,
            "Profile enabled",
            SwitchAction::ProfActive,
        );
        let prof_in_cycle_sw = add_switch_row(
            mtm,
            &prof_side,
            16.0,
            70.0,
            ed_right_w - 32.0,
            "Include in cycle",
            SwitchAction::ProfInCycle,
        );
        let prof_cycle_note_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 96.0), NSSize::new(ed_right_w - 32.0, 26.0)),
            "Use now works even outside the cycle.",
            11.0,
            0.0,
            &muted,
        );
        prof_cycle_note_lbl.setMaximumNumberOfLines(2);
        prof_side.addSubview(&prof_cycle_note_lbl);

        let overline_direct = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 140.0), NSSize::new(ed_right_w - 32.0, 16.0)),
            "DIRECT SHORTCUT",
            10.5,
            0.35,
            &accent,
        );
        prof_side.addSubview(&overline_direct);
        accent_labels.push(overline_direct);

        let prof_shortcut_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(16.0, 164.0), NSSize::new(ed_right_w - 32.0, 26.0)),
        );
        prof_shortcut_field.setPlaceholderString(Some(&NSString::from_str("Optional (e.g. Fn+I)")));
        prof_side.addSubview(&prof_shortcut_field);

        let prof_record_direct_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 198.0), NSSize::new(150.0, 28.0)),
            "Record…",
            ButtonKind::Quiet,
            PillAction::ProfRecordDirect,
        );
        prof_side.addSubview(&prof_record_direct_btn);
        prof_side.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(176.0, 198.0), NSSize::new(148.0, 28.0)),
            "Clear",
            ButtonKind::DangerGhost,
            PillAction::ProfClearDirect,
        ));
        let direct_hint = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 232.0), NSSize::new(ed_right_w - 32.0, 26.0)),
            "Optional key combo to jump straight to this output.",
            11.0,
            0.0,
            &muted,
        );
        direct_hint.setMaximumNumberOfLines(2);
        prof_side.addSubview(&direct_hint);

        let overline_order = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 278.0), NSSize::new(ed_right_w - 32.0, 16.0)),
            "ORDER & MANAGEMENT",
            10.5,
            0.35,
            &accent,
        );
        prof_side.addSubview(&overline_order);
        accent_labels.push(overline_order);

        let prof_move_up_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 304.0), NSSize::new(150.0, 28.0)),
            "Move Up",
            ButtonKind::Quiet,
            PillAction::ProfMoveUp,
        );
        let prof_move_down_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(176.0, 304.0), NSSize::new(148.0, 28.0)),
            "Move Down",
            ButtonKind::Quiet,
            PillAction::ProfMoveDown,
        );
        prof_side.addSubview(&prof_move_up_btn);
        prof_side.addSubview(&prof_move_down_btn);
        let order_hint = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 338.0), NSSize::new(ed_right_w - 32.0, 28.0)),
            "Cycle order sets your switch shortcut sequence.",
            11.0,
            0.0,
            &muted,
        );
        order_hint.setMaximumNumberOfLines(2);
        prof_side.addSubview(&order_hint);

        let prof_reset_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 382.0), NSSize::new(ed_right_w - 32.0, 30.0)),
            "Reset",
            ButtonKind::DangerGhost,
            PillAction::ProfReset,
        );
        prof_side.addSubview(&prof_reset_btn);
        prof_editor_view.addSubview(&prof_side);

        // Editor Footer Bar: Test Sample | Cancel | Save Changes
        prof_editor_view.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 500.0), NSSize::new(132.0, 30.0)),
            "Test Sample",
            ButtonKind::Quiet,
            PillAction::ProfTest,
        ));
        prof_editor_view.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(144.0, 506.0), NSSize::new(512.0, 18.0)),
            "Tests use a sample sentence and stay out of your history.",
            11.5,
            0.0,
            &muted,
        ));
        let prof_cancel_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 252.0, 500.0), NSSize::new(104.0, 30.0)),
            "Cancel",
            ButtonKind::Quiet,
            PillAction::ProfCancel,
        );
        prof_editor_view.addSubview(&prof_cancel_btn);
        prof_editor_view.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 138.0, 500.0), NSSize::new(138.0, 30.0)),
            "Save Changes",
            ButtonKind::Primary,
            PillAction::ProfSave,
        ));

        for field in [&prof_cycle_field, &prof_timeout_field, &prof_name_field,
                      &prof_target_field, &prof_shortcut_field, &prof_instr_field] {
            unsafe { field.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*target))) };
        }

        // 2C. Inline Selected Text & Offline Packs View (replaces separate NSWindow)
        let prof_offline_view = FlippedView::new(mtm, trans_local_rect);
        let offline_back_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 3.0), NSSize::new(148.0, 28.0)),
            "← Back to Outputs",
            ButtonKind::Quiet,
            PillAction::OfflineBack,
        );
        prof_offline_view.addSubview(&offline_back_btn);

        let offline_title = make_label(
            mtm,
            NSRect::new(NSPoint::new(162.0, 0.0), NSSize::new(340.0, 22.0)),
            "Selected Text & Offline Packs",
            16.0,
            0.35,
            &primary,
        );
        prof_offline_view.addSubview(&offline_title);

        let offline_subtitle = make_label(
            mtm,
            NSRect::new(NSPoint::new(162.0, 21.0), NSSize::new(pw - 162.0, 16.0)),
            "Select text and press shortcut. Double-tap the final key to choose a language.",
            11.5,
            0.0,
            &muted,
        );
        offline_subtitle.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        prof_offline_view.addSubview(&offline_subtitle);

        // Card 1: Selected-text shortcut
        let offline_shortcut_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 46.0), NSSize::new(pw, 146.0)),
        );
        offline_shortcut_card.set_hairlines(vec![36.0]);
        let overline_off_key = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 11.0), NSSize::new(260.0, 16.0)),
            "SELECTED-TEXT SHORTCUT",
            10.5,
            0.35,
            &accent,
        );
        offline_shortcut_card.addSubview(&overline_off_key);
        accent_labels.push(overline_off_key);

        let offline_enable_sw = add_switch_row(
            mtm,
            &offline_shortcut_card,
            16.0,
            52.0,
            210.0,
            "Enable shortcut",
            SwitchAction::OfflineEnable,
        );
        offline_shortcut_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(254.0, 54.0), NSSize::new(62.0, 18.0)),
            "Shortcut",
            12.5,
            0.25,
            &primary,
        ));
        let offline_key_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(322.0, 50.0), NSSize::new(332.0, 26.0)),
        );
        offline_key_field.setPlaceholderString(Some(&NSString::from_str("e.g. Ctrl+Opt+T")));
        unsafe {
            offline_key_field.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*target)));
        }
        offline_shortcut_card.addSubview(&offline_key_field);

        let offline_record_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(664.0, 49.0), NSSize::new(114.0, 28.0)),
            "Record…",
            ButtonKind::Quiet,
            PillAction::OfflineRecord,
        );
        offline_shortcut_card.addSubview(&offline_record_btn);

        offline_shortcut_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 132.0, 49.0), NSSize::new(116.0, 28.0)),
            "Save",
            ButtonKind::Primary,
            PillAction::OfflineSave,
        ));

        let offline_compat_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 92.0), NSSize::new(pw - 32.0, 42.0)),
            "Enable the shortcut to translate selected text. Offline profiles work independently.",
            12.0,
            0.0,
            &muted,
        );
        offline_compat_lbl.setMaximumNumberOfLines(2);
        offline_shortcut_card.addSubview(&offline_compat_lbl);
        prof_offline_view.addSubview(&offline_shortcut_card);

        // Card 2: Offline Language Packs
        let offline_packs_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 206.0), NSSize::new(pw, trans_sub_h - 206.0)),
        );
        offline_packs_card.set_hairlines(vec![40.0, 146.0]);
        let overline_off_packs = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 13.0), NSSize::new(240.0, 16.0)),
            "OFFLINE LANGUAGE PACKS",
            10.5,
            0.35,
            &accent,
        );
        offline_packs_card.addSubview(&overline_off_packs);
        accent_labels.push(overline_off_packs);

        let offline_summary_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(266.0, 12.0), NSSize::new(pw - 282.0, 18.0)),
            "0.0 MiB on disk · Recent: None",
            11.5,
            0.0,
            &muted,
        );
        offline_summary_lbl.setAlignment(NSTextAlignment::Right);
        offline_summary_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        offline_packs_card.addSubview(&offline_summary_lbl);

        let off_col_w = (pw - 52.0) * 0.5;
        offline_packs_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 54.0), NSSize::new(200.0, 18.0)),
            "From",
            12.5,
            0.25,
            &primary,
        ));
        let offline_from_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(14.0, 76.0), NSSize::new(off_col_w + 2.0, 28.0)),
            false,
        );
        unsafe {
            offline_from_pop.setTarget(Some(&target));
            offline_from_pop.setAction(Some(sel!(onOfflineLangChanged:)));
        }
        offline_packs_card.addSubview(&offline_from_pop);

        let off_right_x = 16.0 + off_col_w + 20.0;
        offline_packs_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(off_right_x, 54.0), NSSize::new(200.0, 18.0)),
            "To",
            12.5,
            0.25,
            &primary,
        ));
        let offline_to_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(off_right_x - 2.0, 76.0), NSSize::new(off_col_w + 2.0, 28.0)),
            false,
        );
        unsafe {
            offline_to_pop.setTarget(Some(&target));
            offline_to_pop.setAction(Some(sel!(onOfflineLangChanged:)));
        }
        offline_packs_card.addSubview(&offline_to_pop);

        let offline_pair_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 114.0), NSSize::new(pw - 32.0, 20.0)),
            "",
            12.5,
            0.25,
            &muted,
        );
        offline_pair_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        offline_packs_card.addSubview(&offline_pair_lbl);

        let offline_download_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 162.0), NSSize::new(152.0, 30.0)),
            "Download pair",
            ButtonKind::Primary,
            PillAction::OfflineDownload,
        );
        let offline_favorite_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(178.0, 162.0), NSSize::new(160.0, 30.0)),
            "Favorite target",
            ButtonKind::Quiet,
            PillAction::OfflineFavorite,
        );
        let offline_default_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(348.0, 162.0), NSSize::new(128.0, 30.0)),
            "Set default",
            ButtonKind::Quiet,
            PillAction::OfflinePreferred,
        );
        let offline_remove_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(486.0, 162.0), NSSize::new(144.0, 30.0)),
            "Remove target",
            ButtonKind::DangerGhost,
            PillAction::OfflineRemove,
        );
        let offline_cancel_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 140.0, 162.0), NSSize::new(124.0, 30.0)),
            "Cancel task",
            ButtonKind::Quiet,
            PillAction::OfflineCancel,
        );
        offline_cancel_btn.set_enabled(false);
        offline_packs_card.addSubview(&offline_download_btn);
        offline_packs_card.addSubview(&offline_favorite_btn);
        offline_packs_card.addSubview(&offline_default_btn);
        offline_packs_card.addSubview(&offline_remove_btn);
        offline_packs_card.addSubview(&offline_cancel_btn);

        let offline_status_well = SurfaceCardView::with_tone(
            mtm,
            NSRect::new(
                NSPoint::new(16.0, 210.0),
                NSSize::new(pw - 32.0, (trans_sub_h - 206.0 - 226.0).max(88.0)),
            ),
            CardTone::Inset,
            10.0,
        );
        offline_status_well.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(14.0, 10.0), NSSize::new(220.0, 14.0)),
            "STATUS & PROGRESS",
            10.0,
            0.35,
            &muted,
        ));
        let offline_status_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(14.0, 30.0), NSSize::new(pw - 60.0, 62.0)),
            "Select a language pair to download or manage offline packs.",
            12.5,
            0.0,
            &muted,
        );
        offline_status_lbl.setMaximumNumberOfLines(3);
        offline_status_well.addSubview(&offline_status_lbl);
        offline_packs_card.addSubview(&offline_status_well);
        prof_offline_view.addSubview(&offline_packs_card);

        prof_editor_view.setHidden(true);
        prof_offline_view.setHidden(true);
        sp_translate_body.addSubview(&prof_picker_view);
        sp_translate_body.addSubview(&prof_editor_view);
        sp_translate_body.addSubview(&prof_offline_view);
        p_translate.addSubview(&sp_translate_body);
        p_translate.setHidden(true);

        // ===================================================================
        // PANE 3: HISTORY (DICTATIONS | WEEKLY STATS)
        // ===================================================================
        let p_hist = FlippedView::new(mtm, pane_rect);
        p_hist.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(110.0, 28.0)),
            "History",
            21.0,
            0.35,
            &primary,
        ));
        let hist_summary = make_label(
            mtm,
            NSRect::new(NSPoint::new(110.0, 7.0), NSSize::new(390.0, 19.0)),
            "",
            12.0,
            0.0,
            &muted,
        );
        hist_summary.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        p_hist.addSubview(&hist_summary);

        let hist_sub_seg = SegmentedPillView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 408.0, 0.0), NSSize::new(276.0, 30.0)),
            vec!["Dictations", "Weekly Stats"],
            0,
            SegAction::HistorySubtab,
        );
        p_hist.addSubview(&hist_sub_seg);

        let hist_clear_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 120.0, 1.0), NSSize::new(120.0, 28.0)),
            "Clear History",
            ButtonKind::DangerGhost,
            PillAction::ClearHistory,
        );
        p_hist.addSubview(&hist_clear_btn);

        let hist_sub_h = ph - 38.0;
        let hist_sub_rect = NSRect::new(NSPoint::new(0.0, 38.0), NSSize::new(pw, hist_sub_h));

        // Subpane 0: Dictations list + detail
        let sp_hist_list = FlippedView::new(mtm, hist_sub_rect);
        let hist_policy = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, 44.0)),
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
        let raw_w = pw - 456.0 - 16.0;
        let hist_raw_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(456.0, 13.0), NSSize::new(raw_w - 48.0, 20.0)),
            "Keep raw pre-polish text (saved history only)",
            13.0,
            0.0,
            &primary,
        );
        hist_raw_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let hist_raw_sw = ToggleSwitchView::new(
            mtm,
            456.0 + raw_w - 36.0,
            12.0,
            "Keep raw pre-polish text (saved history only)",
            SwitchAction::HistoryRaw,
        );
        hist_policy.addSubview(&hist_raw_lbl);
        hist_policy.addSubview(&hist_raw_sw);
        sp_hist_list.addSubview(&hist_policy);

        let hist_search_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 54.0), NSSize::new(270.0, 28.0)),
        );
        hist_search_field.setPlaceholderString(Some(&NSString::from_str("Search dictations…")));
        unsafe {
            hist_search_field.setTarget(Some(&target));
            hist_search_field.setAction(Some(sel!(onHistorySearch:)));
        }
        sp_hist_list.addSubview(&hist_search_field);

        let hist_filter = SegmentedPillView::new(
            mtm,
            NSRect::new(NSPoint::new(282.0, 52.0), NSSize::new(pw - 282.0, 32.0)),
            vec!["All", "Email", "Chat", "Notes", "Code", "Term", "Other"],
            0,
            SegAction::HistoryFilter,
        );
        sp_hist_list.addSubview(&hist_filter);

        let list_w = (pw - 16.0) * 0.50;
        let det_w = pw - 16.0 - list_w;
        let body_y = 94.0;
        let body_h = hist_sub_h - body_y;

        let hist_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(0.0, body_y), NSSize::new(list_w, body_h)),
        );
        sp_hist_list.addSubview(&hist_scroll);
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
            NSRect::new(NSPoint::new(16.0, 62.0), NSSize::new(det_w - 20.0, body_h - 178.0)),
        );
        // 12 pt narrower than the scroll view so the overlay scroller never covers Persian text.
        let hist_detail_text = make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(det_w - 32.0, body_h - 178.0)),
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
            NSRect::new(NSPoint::new(16.0, body_h - 106.0), NSSize::new(det_w - 32.0, 46.0)),
            "",
            11.5,
            0.0,
            &muted,
        );
        hist_detail_note.setMaximumNumberOfLines(3);
        hist_detail_note.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let hist_copy_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, body_h - 42.0), NSSize::new(det_w - 122.0, 30.0)),
            "Copy Text",
            ButtonKind::Primary,
            PillAction::CopySelectedHistory,
        );
        hist_copy_btn.set_enabled(false);
        let hist_delete_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(det_w - 96.0, body_h - 42.0), NSSize::new(80.0, 30.0)),
            "Delete",
            ButtonKind::DangerGhost,
            PillAction::DeleteSelectedHistory,
        );
        hist_delete_btn.set_enabled(false);
        detail_card.addSubview(&hist_detail_meta);
        detail_card.addSubview(&hist_detail_scroll);
        detail_card.addSubview(&hist_detail_note);
        detail_card.addSubview(&hist_copy_btn);
        detail_card.addSubview(&hist_delete_btn);
        sp_hist_list.addSubview(&detail_card);

        // Subpane 1: Weekly Stats (moved cleanly out of Home into History)
        let sp_hist_stats = FlippedView::new(mtm, hist_sub_rect);
        let kpi_gap = 12.0;
        let kpi_w = (pw - kpi_gap * 2.0) / 3.0;
        let stat_words_lbl = make_metric_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 36.0), NSSize::new(kpi_w - 32.0, 34.0)),
            "0",
        );
        let stat_dicts_lbl = make_metric_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 36.0), NSSize::new(kpi_w - 32.0, 34.0)),
            "0",
        );
        let stat_wpm_lbl = make_metric_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 36.0), NSSize::new(kpi_w - 32.0, 34.0)),
            "0",
        );
        for (i, (title, val)) in [
            ("WORDS (7 DAYS)", &stat_words_lbl),
            ("DICTATIONS (7 DAYS)", &stat_dicts_lbl),
            ("AVG PACE (WPM)", &stat_wpm_lbl),
        ]
        .into_iter()
        .enumerate()
        {
            let x = (i as f64) * (kpi_w + kpi_gap);
            let card = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(x, 0.0), NSSize::new(kpi_w, 88.0)),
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
            sp_hist_stats.addSubview(&card);
        }

        let activity_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 100.0), NSSize::new(pw, 296.0)),
        );
        let weekly_bars = WeeklyBarsView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(pw - 32.0, 268.0)),
        );
        activity_card.addSubview(&weekly_bars);
        sp_hist_stats.addSubview(&activity_card);

        let stats_info_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 408.0), NSSize::new(pw, 114.0)),
        );
        let overline_stats = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(pw - 32.0, 16.0)),
            "LOCAL ACTIVITY",
            10.5,
            0.35,
            &accent,
        );
        stats_info_card.addSubview(&overline_stats);
        accent_labels.push(overline_stats);
        let stats_note_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 38.0), NSSize::new(pw - 210.0, 56.0)),
            stats_note_text(false),
            12.0,
            0.0,
            &muted,
        );
        stats_note_lbl.setMaximumNumberOfLines(3);
        stats_info_card.addSubview(&stats_note_lbl);
        stats_info_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 178.0, 42.0), NSSize::new(162.0, 30.0)),
            "← Back to Dictations",
            ButtonKind::Quiet,
            PillAction::OpenHistory,
        ));
        sp_hist_stats.addSubview(&stats_info_card);
        sp_hist_stats.setHidden(true);

        p_hist.addSubview(&sp_hist_list);
        p_hist.addSubview(&sp_hist_stats);
        p_hist.setHidden(true);

        // ===================================================================
        // PANE 4: SETTINGS (GENERAL | SPEECH LANGUAGES | AI CONNECTION | AI DIAGNOSTICS)
        // ===================================================================
        let p_set = FlippedView::new(mtm, pane_rect);
        p_set.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(110.0, 28.0)),
            "Settings",
            21.0,
            0.35,
            &primary,
        ));
        let settings_sub_seg = SegmentedPillView::new(
            mtm,
            NSRect::new(NSPoint::new(118.0, 0.0), NSSize::new(592.0, 30.0)),
            vec!["General", "Speech Languages", "AI Connection", "AI Diagnostics"],
            0,
            SegAction::SettingsSubtab,
        );
        p_set.addSubview(&settings_sub_seg);

        let ai_status_badge = StatusBadgeView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 196.0, 2.0), NSSize::new(196.0, 26.0)),
        );
        ai_status_badge.setHidden(true);
        p_set.addSubview(&ai_status_badge);

        let set_sub_h = ph - 40.0;
        let set_sub_rect = NSRect::new(NSPoint::new(0.0, 40.0), NSSize::new(pw, set_sub_h));

        // --- Settings Subpane 0: General (Shortcut, Mic, Permissions, Delivery, Appearance, Updates) ---
        let sp_set_general = FlippedView::new(mtm, set_sub_rect);
        let set_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, set_sub_h)),
        );
        let sw_w = pw - 10.0;
        let set_doc = FlippedView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(sw_w, 756.0)),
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
        sp_set_general.addSubview(&set_scroll);

        // --- Settings Subpane 1: Speech Languages (ASR recognition models) ---
        let sp_set_languages = FlippedView::new(mtm, set_sub_rect);
        sp_set_languages.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 5.0), NSSize::new(pw - 472.0, 18.0)),
            "Speech models only. Find translation packs in Translate.",
            12.0,
            0.0,
            &muted,
        ));
        sp_set_languages.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(pw - 460.0, 5.0), NSSize::new(112.0, 18.0)),
            "Language mode:",
            12.5,
            0.25,
            &muted,
        ));
        let lang_mode_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(pw - 344.0, 0.0), NSSize::new(344.0, 26.0)),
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
        sp_set_languages.addSubview(&lang_mode_pop);

        let langs_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(0.0, 36.0), NSSize::new(pw, set_sub_h - 36.0)),
        );
        let row_h = 62.0;
        let total_h = (langs::PACKS.len() as f64 * row_h).max(set_sub_h - 36.0);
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
        sp_set_languages.addSubview(&langs_scroll);
        sp_set_languages.setHidden(true);

        // --- Settings Subpane 2: AI Connection (Shared provider, credentials, timeout & privacy) ---
        let sp_set_ai_conn = FlippedView::new(mtm, set_sub_rect);
        sp_set_ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, 18.0)),
            "Shared AI provider for optional AI Polish (Writing) and AI Translation profiles (Translate). Offline profiles need no API key.",
            12.0,
            0.0,
            &muted,
        ));

        let ai_conn = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 24.0), NSSize::new(pw, 314.0)),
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
        unsafe {
            ai_provider_pop.setTarget(Some(&target));
            ai_provider_pop.setAction(Some(sel!(onAiProviderChanged:)));
        }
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
        for field in [&ai_endpoint_field, &ai_model_field, &ai_env_field] {
            unsafe { field.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*target))) };
        }
        unsafe { ai_key_field.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*target))) };
        sp_set_ai_conn.addSubview(&ai_conn);

        // Card 2: Timeout, Scope (Writing & Translate impact) & Privacy — no duplicate polish switches
        let ai_scope_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 350.0), NSSize::new(pw, 180.0)),
        );
        ai_scope_card.set_hairlines(vec![112.0]);
        let overline_scope = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 12.0), NSSize::new(360.0, 16.0)),
            "TIMEOUT, SCOPE & PRIVACY",
            10.5,
            0.35,
            &accent,
        );
        ai_scope_card.addSubview(&overline_scope);
        accent_labels.push(overline_scope);

        ai_scope_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 40.0), NSSize::new(176.0, 18.0)),
            "AI Polish timeout (s)",
            12.5,
            0.25,
            &primary,
        ));
        let ai_timeout_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(196.0, 36.0), NSSize::new(56.0, 24.0)),
        );
        ai_timeout_field.setAlignment(NSTextAlignment::Center);
        ai_timeout_field.setPlaceholderString(Some(&NSString::from_str("8")));
        ai_scope_card.addSubview(&ai_timeout_field);
        ai_scope_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(260.0, 35.0), NSSize::new(72.0, 26.0)),
            "Apply",
            ButtonKind::Quiet,
            PillAction::ApplyAiTimeout,
        ));
        ai_scope_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(344.0, 40.0), NSSize::new(pw - 360.0, 18.0)),
            "1–60 s (AI Translation timeout is configured in Translate).",
            11.5,
            0.0,
            &muted,
        ));

        let ai_scope_summary_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 76.0), NSSize::new(pw - 296.0, 20.0)),
            "AI Polish (Writing): Off · AI profiles: configured in Translate.",
            12.0,
            0.0,
            &primary,
        );
        ai_scope_summary_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        ai_scope_card.addSubview(&ai_scope_summary_lbl);
        ai_scope_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 270.0, 72.0), NSSize::new(118.0, 26.0)),
            "Open Writing →",
            ButtonKind::Ghost,
            PillAction::OpenWriting,
        ));
        ai_scope_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 144.0, 72.0), NSSize::new(128.0, 26.0)),
            "Open Translate →",
            ButtonKind::Ghost,
            PillAction::OpenTranslate,
        ));

        let priv_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 122.0), NSSize::new(pw - 32.0, 46.0)),
            "Changing this connection updates both AI Polish (Writing) and AI Translation profiles (Translate). Only transcribed text is sent; audio stays on this device. Your API key stays in an owner-only file outside config.json. Secure Event Input blocks sending.",
            11.5,
            0.0,
            &muted,
        );
        priv_lbl.setMaximumNumberOfLines(3);
        ai_scope_card.addSubview(&priv_lbl);
        sp_set_ai_conn.addSubview(&ai_scope_card);
        sp_set_ai_conn.setHidden(true);

        // --- Settings Subpane 3: AI Diagnostics (Latency, Success Rate & Timeout History) ---
        let sp_set_ai_diag = FlippedView::new(mtm, set_sub_rect);
        sp_set_ai_diag.addSubview(&make_label(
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
        sp_set_ai_diag.addSubview(&act_apply_to_btn);
        let act_clear_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 102.0, 0.0), NSSize::new(102.0, 26.0)),
            "Clear Log",
            ButtonKind::DangerGhost,
            PillAction::ClearAiActivity,
        );
        sp_set_ai_diag.addSubview(&act_clear_btn);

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
            sp_set_ai_diag.addSubview(&card);
            (val, sub)
        };
        let (act_avg_val, act_avg_sub) = mk_act_kpi(0.0, "AVG LATENCY");
        let (act_rate_val, act_rate_sub) = mk_act_kpi(kpi4_w + 12.0, "SUCCESS RATE");
        let (act_fail_val, act_fail_sub) = mk_act_kpi((kpi4_w + 12.0) * 2.0, "TIMEOUTS & ERRORS");
        let (act_to_val, act_to_sub) = mk_act_kpi((kpi4_w + 12.0) * 3.0, "POLISH TIMEOUT");

        let act_list_y = 124.0;
        let act_list_h = set_sub_h - act_list_y;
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
        sp_set_ai_diag.addSubview(&act_list_card);
        sp_set_ai_diag.setHidden(true);

        p_set.addSubview(&sp_set_general);
        p_set.addSubview(&sp_set_languages);
        p_set.addSubview(&sp_set_ai_conn);
        p_set.addSubview(&sp_set_ai_diag);
        p_set.setHidden(true);

        root.addSubview(&p_home);
        root.addSubview(&p_writing);
        root.addSubview(&p_translate);
        root.addSubview(&p_hist);
        root.addSubview(&p_set);
        window.setContentView(Some(&root));

        let panes = vec![p_home, p_writing, p_translate, p_hist, p_set];
        let writing_subpanes = vec![sp_styles, sp_vocab, sp_snip];
        let hist_subpanes = vec![sp_hist_list, sp_hist_stats];
        let settings_subpanes = vec![sp_set_general, sp_set_languages, sp_set_ai_conn, sp_set_ai_diag];
        let state = HomeState {
            window,
            target,
            nav_items,
            status_badge,
            accent_labels,
            panes,
            perm_banner,
            perm_label,
            onboarding_banner,
            onboarding_title_lbl,
            onboarding_body_lbl,
            onboarding_action_btn,
            console_card,
            keycap_strip,
            console_guide: guide2,
            console_detail_lbl,
            home_mic_lbl,
            home_perm_status_lbl,
            home_lang_lbl,
            console_cfg_btn,
            console_hf_sw,
            console_live_sw,
            console_snd_sw,
            home_next_card,
            home_next_badge,
            home_next_title,
            home_next_detail,
            home_writing_summary,
            home_last_card,
            home_last_meta,
            home_last_text,
            home_retry_btn,
            home_copy_last_btn,
            recent_card,
            recent_empty_lbl,
            recent_scroll,
            writing_seg,
            writing_subpanes,
            style_segs,
            writing_ai_polish_seg,
            styles_ai_summary,
            writing_ai_provider_lbl,
            ex_body,
            latinize_sw,
            writing_latinize_note,
            vocab_latinize_status_lbl,
            pack_sws,
            vocab_packs_note,
            vocab_from_field,
            vocab_to_field,
            vocab_scroll,
            snip_trigger_field,
            snip_expand_field,
            snip_scroll,
            trans_status_badge,
            prof_picker_view,
            prof_editor_view,
            prof_offline_view,
            offline_back_btn,
            offline_enable_sw,
            offline_key_field,
            offline_record_btn,
            offline_compat_lbl,
            offline_summary_lbl,
            offline_from_pop,
            offline_to_pop,
            offline_pair_lbl,
            offline_download_btn,
            offline_favorite_btn,
            offline_default_btn,
            offline_remove_btn,
            offline_cancel_btn,
            offline_status_lbl,
            prof_lead_badge,
            prof_lead_title,
            prof_lead_detail,
            prof_quick_enable_btn,
            prof_outputs_note,
            prof_resume_btn,
            prof_outputs_scroll,
            prof_enable_sw,
            prof_remember_sw,
            prof_cycle_field,
            prof_record_cycle_btn,
            prof_timeout_field,
            prof_provider_lbl,
            prof_discard_btn,
            prof_picker_status_lbl,
            prof_editor_heading,
            prof_badge_lbl,
            prof_pos_lbl,
            prof_edit_hint_lbl,
            prof_active_sw,
            prof_in_cycle_sw,
            prof_cycle_note_lbl,
            prof_name_field,
            prof_target_field,
            prof_shortcut_field,
            prof_record_direct_btn,
            prof_engine,
            prof_instr_lbl,
            prof_instr_field,
            prof_editor_route_lbl,
            prof_offline_hint,
            prof_editor_offline_btn,
            prof_move_up_btn,
            prof_move_down_btn,
            prof_reset_btn,
            prof_cancel_btn,
            prof_status_lbl,
            hist_sub_seg,
            hist_subpanes,
            hist_summary,
            hist_clear_btn,
            hist_enable_sw,
            hist_raw_lbl,
            hist_raw_sw,
            hist_search_field,
            hist_scroll,
            hist_detail_meta,
            hist_detail_text,
            hist_detail_scroll,
            hist_detail_note,
            hist_copy_btn,
            hist_delete_btn,
            stat_words_lbl,
            stat_dicts_lbl,
            stat_wpm_lbl,
            weekly_bars,
            stats_note_lbl,
            settings_sub_seg,
            settings_subpanes,
            ai_status_badge,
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
            lang_mode_pop,
            pack_rows,
            ai_timeout_field,
            ai_provider_pop,
            ai_endpoint_field,
            ai_model_field,
            ai_key_field,
            ai_key_badge,
            ai_clear_key_btn,
            ai_env_field,
            ai_test_lbl,
            ai_scope_summary_lbl,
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
        };
        apply_tab(&state, TAB_HOME);
        apply_writing_subtab(&state, WRITING_SUB_STYLES);
        apply_history_subtab(&state, HISTORY_SUB_LIST);
        apply_settings_subtab(&state, SETTINGS_SUB_GENERAL);
        LAST_VIEW.with(|v| apply_view(mtm, &state, &v.borrow()));
        *cell.borrow_mut() = Some(state);
    });
}

fn apply_tab(state: &HomeState, idx: usize) {
    state.weekly_bars.set_hover(None);
    reset_clear_history_confirm(state);
    cancel_active_capture(state);
    let clamped = idx.min(state.panes.len().saturating_sub(1));
    state.target.ivars().tab.set(clamped);
    for (i, pane) in state.panes.iter().enumerate() {
        pane.setHidden(i != clamped);
    }
    for (i, item) in state.nav_items.iter().enumerate() {
        item.set_selected(i == clamped);
    }
    if clamped == TAB_SETTINGS {
        let _ = state.target.ivars().tx.send(Event::Cmd(Cmd::RefreshDevices));
        refresh_inline_permissions(state);
        if state.target.ivars().settings_subtab.get() == SETTINGS_SUB_AI_DIAG {
            refresh_ai_diagnostics_snapshot(state);
        }
    } else if clamped == TAB_HISTORY
        && state.target.ivars().history_subtab.get() == HISTORY_SUB_LIST
        && !state.target.ivars().closed.get()
    {
        LAST_VIEW.with_borrow(|v| rebuild_history_list(state, v, true));
    }
}

fn apply_destination(state: &HomeState, dest: NavDestination) {
    // Explicit shortcuts to the output picker must not reopen an unrelated editor or offline view.
    // Ordinary tab switches go through apply_tab and leave the current subview as it was.
    if dest.tab == TAB_TRANSLATE {
        match state.target.ivars().translate_view.get() {
            TranslateView::Editor => leave_profile_editor_keep_draft(state),
            TranslateView::Offline => {
                cancel_active_capture(state);
                state.target.ivars().offline_return_to_editor.set(false);
                set_translate_view(state, TranslateView::Picker);
            }
            TranslateView::Picker => {}
        }
    }
    if let Some(sub) = dest.writing_subtab {
        state.target.ivars().writing_subtab.set(sub);
        apply_writing_subtab(state, sub);
    }
    if let Some(sub) = dest.history_subtab {
        state.target.ivars().history_subtab.set(sub);
        apply_history_subtab(state, sub);
    }
    if let Some(sub) = dest.settings_subtab {
        state.target.ivars().settings_subtab.set(sub);
        apply_settings_subtab(state, sub);
    }
    apply_tab(state, dest.tab);
}

fn cancel_active_capture(state: &HomeState) {
    if state.target.ivars().recording.replace(RecordTarget::None) != RecordTarget::None {
        hotkey::cancel_capture();
        state.set_record_btn.set_title("Record Shortcut…");
        state.prof_record_cycle_btn.set_title("Record…");
        state.prof_record_direct_btn.set_title("Record…");
        state.offline_record_btn.set_title("Record…");
    }
}

fn inline_capture_failed_note(which: RecordTarget, tap_healthy: bool) -> &'static str {
    if tap_healthy {
        return "Finish or cancel the other shortcut recording first.";
    }
    match which {
        RecordTarget::PrimaryShortcut => {
            "Grant Accessibility below first to record live keys, or pick a preset / type a shortcut."
        }
        _ => "Type a shortcut or grant Accessibility in Settings to record it.",
    }
}

fn start_inline_capture(state: &HomeState, which: RecordTarget) {
    if which == RecordTarget::None {
        return;
    }
    if state.target.ivars().recording.get() == which {
        cancel_active_capture(state);
        match which {
            RecordTarget::PrimaryShortcut => {
                state.set_chord_hint.setStringValue(&NSString::from_str("Recording cancelled."));
            }
            RecordTarget::CycleShortcut => {
                set_prof_picker_status(state, "Shortcut unchanged.", None);
            }
            RecordTarget::ProfileShortcut => {
                set_prof_status(state, "Shortcut unchanged.", None);
            }
            RecordTarget::OfflineShortcut => {
                set_offline_status(state, "Shortcut unchanged.", None);
            }
            RecordTarget::None => {}
        }
        return;
    }
    cancel_active_capture(state);
    if !hotkey::is_tap_healthy() {
        let note = inline_capture_failed_note(which, false);
        match which {
            RecordTarget::PrimaryShortcut => {
                state.set_chord_hint.setStringValue(&NSString::from_str(note));
            }
            RecordTarget::CycleShortcut => set_prof_picker_status(state, note, Some(false)),
            RecordTarget::OfflineShortcut => set_offline_status(state, note, Some(false)),
            _ => set_prof_status(state, note, Some(false)),
        }
        return;
    }
    let rev = state.target.ivars().capture_revision.get().wrapping_add(1);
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
                s.offline_record_btn.set_title("Record…");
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
                        read_shared_profile_form(s);
                        sync_prof_dirty_ui(s);
                        set_prof_picker_status(s, "Switch shortcut captured. Click Save Settings to apply.", Some(true));
                    }
                    (RecordTarget::ProfileShortcut, CaptureOutcome::Chord(chord)) => {
                        s.prof_shortcut_field.setStringValue(&NSString::from_str(&chord.describe()));
                        s.target.ivars().prof_dirty.set(true);
                        read_profile_form(s);
                        sync_prof_dirty_ui(s);
                        set_prof_status(s, "Profile shortcut captured. Click Save Changes to apply.", Some(true));
                    }
                    (RecordTarget::OfflineShortcut, CaptureOutcome::Chord(chord)) => {
                        s.offline_key_field.setStringValue(&NSString::from_str(&chord.describe()));
                        s.target.ivars().offline_shortcut_dirty.set(true);
                        set_offline_status(s, "Click Save to use this shortcut.", None);
                    }
                    (RecordTarget::OfflineShortcut, CaptureOutcome::Cancelled) => {
                        set_offline_status(s, "Shortcut unchanged.", None);
                    }
                    (RecordTarget::OfflineShortcut, CaptureOutcome::NeedsModifier) => {
                        set_offline_status(s, "Include a modifier key.", Some(false));
                    }
                    (RecordTarget::CycleShortcut, CaptureOutcome::Cancelled) => {
                        set_prof_picker_status(s, "Shortcut unchanged.", None);
                    }
                    (RecordTarget::CycleShortcut, CaptureOutcome::NeedsModifier) => {
                        set_prof_picker_status(s, "Left and right clicks need a modifier.", Some(false));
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
        // Never call `hotkey::cancel_capture()` when `begin_capture` failed: another panel may own it.
        let note = inline_capture_failed_note(which, hotkey::is_tap_healthy());
        match which {
            RecordTarget::PrimaryShortcut => {
                state.set_chord_hint.setStringValue(&NSString::from_str(note));
            }
            RecordTarget::CycleShortcut => set_prof_picker_status(state, note, Some(false)),
            RecordTarget::OfflineShortcut => set_offline_status(state, note, Some(false)),
            _ => set_prof_status(state, note, Some(false)),
        }
        return;
    }
    state.target.ivars().recording.set(which);
    state.target.ivars().capture_revision.set(rev);
    if matches!(which, RecordTarget::CycleShortcut | RecordTarget::ProfileShortcut) {
        state.target.invalidate_sample();
    }
    match which {
        RecordTarget::PrimaryShortcut => {
            state.set_record_btn.set_title("Press keys… (Esc)");
            state.set_chord_hint.setStringValue(&NSString::from_str(
                "Press your new shortcut now (or Esc to cancel)…",
            ));
        }
        RecordTarget::CycleShortcut => {
            state.prof_record_cycle_btn.set_title("Listening…");
            set_prof_picker_status(state, "Press a switch shortcut now. Esc cancels.", None);
        }
        RecordTarget::ProfileShortcut => {
            state.prof_record_direct_btn.set_title("Listening…");
            set_prof_status(state, "Press a direct profile shortcut now. Esc cancels.", None);
        }
        RecordTarget::OfflineShortcut => {
            state.offline_record_btn.set_title("Cancel");
            set_offline_status(state, "Press a shortcut or Escape.", None);
        }
        RecordTarget::None => {}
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

fn set_prof_picker_status(state: &HomeState, text: &str, ok: Option<bool>) {
    state.target.ivars().prof_picker_status_custom.set(true);
    state.prof_picker_status_lbl.setStringValue(&NSString::from_str(text));
    state.target.ivars().prof_picker_status_ok.set(ok);
    tint_prof_status(state, &palette(is_dark_view(&state.console_card)));
}

fn set_prof_picker_status_default(state: &HomeState, text: &str) {
    state.prof_picker_status_lbl.setStringValue(&NSString::from_str(text));
    state.target.ivars().prof_picker_status_ok.set(None);
    tint_prof_status(state, &palette(is_dark_view(&state.console_card)));
}

fn set_prof_active_status(state: &HomeState, text: &str, ok: Option<bool>) {
    if is_prof_editing(state) {
        set_prof_status(state, text, ok);
    } else {
        set_prof_picker_status(state, text, ok);
    }
}

fn tint_prof_status(state: &HomeState, p: &Palette) {
    let pick = |ok: Option<bool>| match ok {
        Some(true) => &p.ready_text,
        Some(false) => &p.danger,
        None => &p.text_secondary,
    };
    state
        .prof_status_lbl
        .setTextColor(Some(pick(state.target.ivars().prof_status_ok.get())));
    state
        .prof_picker_status_lbl
        .setTextColor(Some(pick(state.target.ivars().prof_picker_status_ok.get())));
}

/// Extract a safe host (and optional port) from an endpoint URL without ever
/// displaying embedded credentials, paths, or query parameters.
fn safe_endpoint_host(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let after_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    host_port.to_owned()
}

fn provider_summary_line(ai: &AiPolishConfig) -> String {
    let model = ai.model.trim();
    if model.is_empty() {
        return String::from("Shared AI provider · Not configured (offline profiles work without AI)");
    }
    let host = safe_endpoint_host(&ai.endpoint);
    match ai.provider {
        AiProvider::Ollama => {
            if host.is_empty() {
                format!("Local server · {model}")
            } else {
                format!("Local server · {model} · {host}")
            }
        }
        AiProvider::OpenAiCompat => {
            if host.is_empty() {
                format!("Shared API · {model}")
            } else {
                format!("Shared API · {model} · {host}")
            }
        }
    }
}

fn editor_ai_route_note(ai: &AiPolishConfig) -> String {
    let model = ai.model.trim();
    if model.is_empty() {
        return String::from(
            "No AI model configured yet — open Settings → AI Connection to set one, or switch to Offline · tinytranslate.",
        );
    }
    let host = safe_endpoint_host(&ai.endpoint);
    match ai.provider {
        AiProvider::Ollama => format!(
            "Text goes to local server ({}, {model}). Audio stays on this device.",
            if host.is_empty() { "Ollama" } else { &host }
        ),
        AiProvider::OpenAiCompat => format!(
            "Text goes to {} ({model}). Audio stays on this device.",
            if host.is_empty() { "configured API" } else { &host }
        ),
    }
}

fn configs_equal_ignoring_active(a: &TranslationConfig, b: &TranslationConfig) -> bool {
    a.enabled == b.enabled
        && a.timeout_secs == b.timeout_secs
        && a.cycle_shortcut == b.cycle_shortcut
        && a.remember == b.remember
        && a.profiles == b.profiles
}

fn draft_index_for_saved(
    saved: &TranslationConfig,
    draft: &TranslationConfig,
    saved_idx: usize,
) -> Option<usize> {
    let saved_id = &saved.profiles.get(saved_idx)?.id;
    draft.profiles.iter().position(|p| &p.id == saved_id)
}

fn format_translation_badge(
    enabled: bool,
    active_row: Option<(&str, &str, bool)>,
    fallback_badge: &str,
    fallback_name: Option<&str>,
) -> (String, BadgeTone) {
    if let Some((badge, name, is_profile)) = active_row {
        if !enabled {
            return (format!("Next: {badge} · Translation off"), BadgeTone::Neutral);
        }
        let tone = if is_profile { BadgeTone::Listening } else { BadgeTone::Ready };
        return (format!("Next: {badge} · {name}"), tone);
    }
    if !enabled {
        return (String::from("Next: DICT · Translation off"), BadgeTone::Neutral);
    }
    match fallback_name {
        Some(name) => (format!("Next: {fallback_badge} · {name}"), BadgeTone::Listening),
        None => (String::from("Next: DICT · Dictation"), BadgeTone::Ready),
    }
}

fn ai_header_badge(subtab: usize, v: &View) -> (String, BadgeTone) {
    if subtab == 1 {
        let active_row = v
            .voice_outputs
            .iter()
            .find(|r| r.active)
            .map(|r| (r.badge.as_str(), r.name.as_str(), r.index.is_some()));
        let fallback_badge = v.translation.badge();
        let fallback_name = v
            .translation
            .active_index()
            .and_then(|i| v.translation.profiles.get(i))
            .map(|p| p.name.as_str());
        return format_translation_badge(
            v.translation_enabled,
            active_row,
            &fallback_badge,
            fallback_name,
        );
    }
    // Polish and translation use this connection independently.
    let provider = match v.ai_polish.provider {
        AiProvider::OpenAiCompat => "Shared API",
        AiProvider::Ollama => "Ollama",
    };
    (provider.to_owned(), BadgeTone::Neutral)
}

fn update_ai_status_badge(state: &HomeState, v: &View) {
    let (trans_label, trans_tone) = ai_header_badge(1, v);
    state.trans_status_badge.update(trans_label, trans_tone);

    let (ai_label, ai_tone) = ai_header_badge(0, v);
    state.ai_status_badge.update(ai_label, ai_tone);
    let show_ai_badge = matches!(
        state.target.ivars().settings_subtab.get(),
        SETTINGS_SUB_AI_CONN | SETTINGS_SUB_AI_DIAG
    );
    state.ai_status_badge.setHidden(!show_ai_badge);
}

fn ensure_prof_draft(state: &HomeState) {
    let mut guard = state.target.ivars().prof_draft.borrow_mut();
    if guard.is_none() {
        let mut cfg = LAST_VIEW.with(|v| v.borrow().translation.clone());
        if cfg.profiles.is_empty() {
            cfg.profiles = TranslationConfig::default().profiles;
        }
        *guard = Some(cfg);
    }
}

fn read_shared_profile_form(state: &HomeState) {
    ensure_prof_draft(state);
    let mut guard = state.target.ivars().prof_draft.borrow_mut();
    let Some(cfg) = guard.as_mut() else { return };
    cfg.enabled = state.prof_enable_sw.is_on();
    cfg.remember = state.prof_remember_sw.is_on();
    cfg.cycle_shortcut = state.prof_cycle_field.stringValue().to_string().trim().to_owned();
    cfg.timeout_secs = state.prof_timeout_field.stringValue().to_string().trim().parse().unwrap_or(0);
}

fn read_profile_form(state: &HomeState) {
    read_shared_profile_form(state);
    if !is_prof_editing(state) {
        return;
    }
    let mut guard = state.target.ivars().prof_draft.borrow_mut();
    let Some(cfg) = guard.as_mut() else { return };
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

fn is_prof_editing(state: &HomeState) -> bool {
    state.target.ivars().translate_view.get() == TranslateView::Editor
}

fn open_offline_transition(current: TranslateView, prev_return_to_editor: bool) -> (TranslateView, bool) {
    let return_to_editor = match current {
        TranslateView::Editor => true,
        TranslateView::Picker => false,
        TranslateView::Offline => prev_return_to_editor,
    };
    (TranslateView::Offline, return_to_editor)
}

fn close_offline_transition(return_to_editor: bool) -> TranslateView {
    if return_to_editor {
        TranslateView::Editor
    } else {
        TranslateView::Picker
    }
}

pub(crate) fn offline_should_init_on_open(was_visible: bool) -> bool {
    !was_visible
}

pub(crate) fn offline_should_update_status(init: bool, recording: bool, status: &str) -> bool {
    init || (!recording && !status.is_empty())
}

fn offline_compat_is_warning(compat: &str) -> bool {
    let trimmed = compat.trim();
    !trimmed.is_empty()
        && !trimmed.starts_with("Enable the shortcut")
        && !trimmed.starts_with("Select text and press")
}

fn offline_status_tone(status: &str) -> Option<bool> {
    let trimmed = status.trim();
    if trimmed.is_empty() {
        return None;
    }
    if matches!(
        trimmed,
        "Settings saved."
            | "Favorites updated."
            | "Default language saved."
            | "Ready offline."
            | "Language removed."
            | "Translated in place."
    ) || trimmed.starts_with('✓')
    {
        return Some(true);
    }
    const ERRORS: &[&str] = &[
        "conflict",
        "Conflict",
        "Include a modifier",
        "Enter a complete",
        "Use a keyboard",
        "Accessibility",
        "Finish or cancel",
        "Another translation",
        "Close the language picker",
        "Error",
        "failed",
        "Failed",
        "could not",
        "Could not",
        "cannot",
        "Cannot",
        "invalid",
        "Invalid",
    ];
    if ERRORS.iter().any(|needle| trimmed.contains(needle)) {
        Some(false)
    } else {
        None
    }
}

fn set_offline_status(state: &HomeState, text: &str, ok: Option<bool>) {
    state.offline_status_lbl.setStringValue(&NSString::from_str(text));
    state.target.ivars().offline_status_ok.set(ok);
    tint_offline_labels(state, &palette(is_dark_view(&state.console_card)));
}

fn tint_offline_labels(state: &HomeState, p: &Palette) {
    if state.target.ivars().offline_compat_warn.get() {
        state.offline_compat_lbl.setTextColor(Some(&p.warn_text));
    } else {
        state
            .offline_compat_lbl
            .setTextColor(Some(&NSColor::secondaryLabelColor()));
    }
    match state.target.ivars().offline_pair_tone.get() {
        Some(true) => state.offline_pair_lbl.setTextColor(Some(&p.ready_text)),
        Some(false) => state.offline_pair_lbl.setTextColor(Some(&p.warn_text)),
        None => state
            .offline_pair_lbl
            .setTextColor(Some(&NSColor::secondaryLabelColor())),
    }
    set_message_color(
        &state.offline_status_lbl,
        state.target.ivars().offline_status_ok.get(),
        p,
    );
}

fn sync_translate_view(state: &HomeState) {
    let view = state.target.ivars().translate_view.get();
    state.prof_picker_view.setHidden(view != TranslateView::Picker);
    state.prof_editor_view.setHidden(view != TranslateView::Editor);
    state.prof_offline_view.setHidden(view != TranslateView::Offline);
    state.offline_back_btn.set_title(
        if state.target.ivars().offline_return_to_editor.get() {
            "← Back to Profile"
        } else {
            "← Back to Outputs"
        },
    );
}

fn set_translate_view(state: &HomeState, view: TranslateView) {
    state.target.ivars().translate_view.set(view);
    sync_translate_view(state);
    sync_prof_dirty_ui(state);
}

fn leave_offline_view(state: &HomeState) {
    cancel_active_capture(state);
    let next = close_offline_transition(state.target.ivars().offline_return_to_editor.replace(false));
    set_translate_view(state, next);
}

fn offline_selected_indices(state: &HomeState) -> Option<(usize, usize)> {
    let a = usize::try_from(state.offline_from_pop.indexOfSelectedItem()).ok()?;
    let b = usize::try_from(state.offline_to_pop.indexOfSelectedItem()).ok()?;
    (a < crate::tiny::LANGUAGES.len() && b < crate::tiny::LANGUAGES.len()).then_some((a, b))
}

fn update_offline_selection(state: &HomeState) {
    let p = palette(is_dark_view(&state.console_card));
    let guard = state.target.ivars().offline_snapshot.borrow();
    let Some(snap) = guard.as_ref() else {
        state.offline_download_btn.set_enabled(false);
        state.offline_favorite_btn.set_enabled(false);
        state.offline_default_btn.set_enabled(false);
        state.offline_remove_btn.set_enabled(false);
        state.offline_cancel_btn.set_enabled(false);
        return;
    };
    let Some((a, b)) = offline_selected_indices(state) else { return };
    let pair_text = snap.pair(a, b);
    let pair_tone = if a == b {
        Some(false)
    } else if snap.packs.get(a).is_some_and(|f| f.0) && snap.packs.get(b).is_some_and(|f| f.1) {
        Some(true)
    } else {
        None
    };
    state
        .offline_pair_lbl
        .setStringValue(&NSString::from_str(&pair_text));
    state.target.ivars().offline_pair_tone.set(pair_tone);
    let target_code = crate::tiny::LANGUAGES[b].0;
    let is_fav = snap.prefs.favorites.iter().any(|k| k == target_code);
    state.offline_favorite_btn.set_title(if is_fav {
        "Unfavorite target"
    } else {
        "Favorite target"
    });
    state.offline_favorite_btn.set_enabled(true);
    state.offline_default_btn.set_enabled(true);
    state.offline_download_btn.set_enabled(!snap.busy && a != b);
    state.offline_remove_btn.set_enabled(
        !snap.busy && snap.packs.get(b).copied().unwrap_or((false, false)) != (false, false),
    );
    state.offline_cancel_btn.set_enabled(snap.busy);
    tint_offline_labels(state, &p);
}

fn render_offline_view(state: &HomeState, snap: OfflineSnapshot, init: bool) {
    let recording = state.target.ivars().recording.get() == RecordTarget::OfflineShortcut;
    let save_succeeded = !init && snap.status == "Settings saved.";
    if init || save_succeeded {
        state.target.ivars().offline_shortcut_dirty.set(false);
    }
    if init || (!state.target.ivars().offline_shortcut_dirty.get() && !recording) {
        state.offline_enable_sw.set_on(snap.prefs.enabled);
        state
            .offline_key_field
            .setStringValue(&NSString::from_str(&snap.prefs.shortcut));
    }

    let should_rebuild_popups = {
        let prev = state.target.ivars().offline_snapshot.borrow();
        init || state.offline_from_pop.numberOfItems() == 0
            || prev
                .as_ref()
                .is_none_or(|p| p.packs != snap.packs || p.prefs.favorites != snap.prefs.favorites)
    };
    if should_rebuild_popups {
        let default_to = snap
            .prefs
            .favorites
            .first()
            .or(snap.prefs.recent.first())
            .and_then(|k| crate::tiny::normalize(k))
            .unwrap_or("en");
        let default_from = if default_to == "en" { "fa" } else { "en" };
        for (popup, default_code) in [
            (&state.offline_from_pop, default_from),
            (&state.offline_to_pop, default_to),
        ] {
            let prev_idx = popup.indexOfSelectedItem();
            popup.removeAllItems();
            for label in &snap.labels {
                popup.addItemWithTitle(&NSString::from_str(label));
            }
            let target_idx =
                if !init && prev_idx >= 0 && (prev_idx as usize) < snap.labels.len() {
                    prev_idx
                } else {
                    crate::tiny::LANGUAGES
                        .iter()
                        .position(|k| k.0 == default_code)
                        .unwrap_or_default() as isize
                };
            if !snap.labels.is_empty() {
                popup.selectItemAtIndex(target_idx);
            }
        }
    }

    state
        .offline_compat_lbl
        .setStringValue(&NSString::from_str(&snap.compatibility));
    state
        .target
        .ivars()
        .offline_compat_warn
        .set(offline_compat_is_warning(&snap.compatibility));
    state
        .offline_summary_lbl
        .setStringValue(&NSString::from_str(&snap.summary));

    if offline_should_update_status(init, recording, &snap.status) {
        let text = if snap.status.is_empty() {
            "Select a language pair to download or manage offline packs."
        } else {
            snap.status.as_str()
        };
        set_offline_status(state, text, offline_status_tone(&snap.status));
    }

    *state.target.ivars().offline_snapshot.borrow_mut() = Some(snap);
    update_offline_selection(state);
}

fn set_prof_editing(state: &HomeState, editing: bool) {
    state.target.ivars().offline_return_to_editor.set(false);
    set_translate_view(
        state,
        if editing {
            TranslateView::Editor
        } else {
            TranslateView::Picker
        },
    );
}

fn should_show_quick_enable(translation_enabled: bool, dirty: bool, saving: bool) -> bool {
    !translation_enabled && !dirty && !saving
}

fn should_show_profile_discard(dirty: bool, saving: bool) -> bool {
    dirty && !saving
}

fn quick_enable_config(saved: &TranslationConfig) -> TranslationConfig {
    let mut cfg = saved.clone();
    if cfg.profiles.is_empty() {
        cfg.profiles = TranslationConfig::default().profiles;
    }
    cfg.enabled = true;
    cfg
}

fn sync_prof_quick_enable_btn(state: &HomeState, translation_enabled: bool) {
    let show_quick_enable = should_show_quick_enable(
        translation_enabled,
        state.target.ivars().prof_dirty.get(),
        state.target.ivars().prof_saving.borrow().is_some(),
    );
    state.prof_quick_enable_btn.setHidden(!show_quick_enable);
    let right_limit = if show_quick_enable { CONTENT_W - 336.0 } else { CONTENT_W - 178.0 };
    state
        .prof_lead_title
        .setFrameSize(NSSize::new((right_limit - 76.0).max(160.0), 24.0));
    state
        .prof_lead_detail
        .setFrameSize(NSSize::new((right_limit - 18.0).max(200.0), 18.0));
}

fn sync_prof_dirty_ui_with_enabled(state: &HomeState, translation_enabled: bool) {
    let dirty = state.target.ivars().prof_dirty.get();
    let saving = state.target.ivars().prof_saving.borrow().is_some();
    let p = palette(is_dark_view(&state.console_card));
    state.prof_resume_btn.setHidden(!dirty);
    state.prof_discard_btn.setHidden(!should_show_profile_discard(dirty, saving));
    state.prof_cancel_btn.set_enabled(!saving);
    sync_prof_quick_enable_btn(state, translation_enabled);
    if dirty {
        state.prof_outputs_note.setStringValue(&NSString::from_str(
            "Unsaved draft changes — resume editing or save settings below.",
        ));
        state.prof_outputs_note.setTextColor(Some(&p.warn_text));
    } else {
        state.prof_outputs_note.setStringValue(&NSString::from_str(
            "Use now selects the next output. Edit… opens its settings.",
        ));
        state.prof_outputs_note.setTextColor(Some(&NSColor::secondaryLabelColor()));
    }
}

fn sync_prof_dirty_ui(state: &HomeState) {
    LAST_VIEW.with(|v| sync_prof_dirty_ui_with_enabled(state, v.borrow().translation_enabled));
}

fn update_prof_editor_meta_with_view(state: &HomeState, v: &View) {
    let (heading, badge, pos_txt, can_up, can_down, reset_lbl, prof_enabled, prof_id) = {
        let guard = state.target.ivars().prof_draft.borrow();
        let Some(cfg) = guard.as_ref() else { return };
        if cfg.profiles.is_empty() {
            return;
        }
        let idx = state.target.ivars().prof_index.get().min(cfg.profiles.len() - 1);
        let profile = &cfg.profiles[idx];
        let name = if profile.name.trim().is_empty() {
            String::from("Edit Profile")
        } else {
            format!("Edit {}", profile.name.trim())
        };
        let badge = cfg.profile_badge(idx);
        let pos_txt = format!("Position {} of {}", idx + 1, cfg.profiles.len());
        (
            name,
            badge,
            pos_txt,
            idx > 0,
            idx + 1 < cfg.profiles.len(),
            cfg.reset_label(idx),
            profile.enabled,
            profile.id.clone(),
        )
    };
    state.prof_editor_heading.setStringValue(&NSString::from_str(&heading));
    state.prof_badge_lbl.setStringValue(&NSString::from_str(&format!("Menu badge: {badge}")));
    state.prof_pos_lbl.setStringValue(&NSString::from_str(&pos_txt));
    state.prof_move_up_btn.set_enabled(can_up);
    state.prof_move_down_btn.set_enabled(can_down);
    state.prof_reset_btn.set_title(reset_lbl);
    state.prof_in_cycle_sw.set_enabled(prof_enabled);
    state.prof_cycle_note_lbl.setStringValue(&NSString::from_str(if prof_enabled {
        "Use now works even outside the cycle."
    } else {
        "Enable this profile to use it."
    }));

    let is_active_saved = v.translation_enabled
        && v.translation
            .active_index()
            .and_then(|i| v.translation.profiles.get(i))
            .is_some_and(|p| p.id == prof_id);
    let p = palette(is_dark_view(&state.console_card));
    if is_active_saved && !prof_enabled {
        state.prof_edit_hint_lbl.setStringValue(&NSString::from_str(
            "Saving disables this profile and returns you to Dictation.",
        ));
        state.prof_edit_hint_lbl.setTextColor(Some(&p.accent_text));
    } else if is_active_saved {
        state.prof_edit_hint_lbl.setStringValue(&NSString::from_str(
            "This profile is active. Saving changes the next dictation.",
        ));
        state.prof_edit_hint_lbl.setTextColor(Some(&p.accent_text));
    } else if !v.translation_enabled {
        state.prof_edit_hint_lbl.setStringValue(&NSString::from_str(
            "Translation is off — saving stores your changes without switching the active output.",
        ));
        state.prof_edit_hint_lbl.setTextColor(Some(&NSColor::secondaryLabelColor()));
    } else {
        state.prof_edit_hint_lbl.setStringValue(&NSString::from_str(
            "Saving will not switch your active output.",
        ));
        state.prof_edit_hint_lbl.setTextColor(Some(&NSColor::secondaryLabelColor()));
    }
}

fn update_prof_editor_meta(state: &HomeState) {
    LAST_VIEW.with(|v| update_prof_editor_meta_with_view(state, &v.borrow()));
}

fn set_profile_engine(state: &HomeState, offline: bool) {
    state.prof_engine.set_selected(usize::from(offline));
    state.prof_instr_lbl.setHidden(offline);
    state.prof_instr_field.setHidden(offline);
    state.prof_editor_route_lbl.setHidden(offline);
    state.prof_offline_hint.setHidden(!offline);
    state.prof_editor_offline_btn.setHidden(!offline);
}

fn show_profile_index_with_view(state: &HomeState, index: usize, v: &View) {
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
    set_profile_engine(state, profile.offline);
    state.prof_active_sw.set_on(profile.enabled);
    state.prof_in_cycle_sw.set_on(profile.in_cycle);
    state.prof_name_field.setStringValue(&NSString::from_str(&profile.name));
    state.prof_target_field.setStringValue(&NSString::from_str(&profile.target));
    state.prof_shortcut_field.setStringValue(&NSString::from_str(&profile.shortcut));
    state.prof_instr_field.setStringValue(&NSString::from_str(&profile.instruction));
    update_prof_editor_meta_with_view(state, v);
}

fn show_profile_index(state: &HomeState, index: usize) {
    LAST_VIEW.with(|v| show_profile_index_with_view(state, index, &v.borrow()));
}

fn open_editor_for_saved(state: &HomeState, saved_idx: usize) {
    cancel_active_capture(state);
    read_shared_profile_form(state);
    let (snapshot, draft_idx) = {
        let guard = state.target.ivars().prof_draft.borrow();
        let Some(cfg) = guard.as_ref() else { return };
        let idx = LAST_VIEW.with(|v| draft_index_for_saved(&v.borrow().translation, cfg, saved_idx));
        (cfg.clone(), idx)
    };
    let Some(draft_idx) = draft_idx else {
        set_prof_picker_status(state, "Removed from draft. Save or discard your changes first.", None);
        return;
    };
    *state.target.ivars().prof_edit_snapshot.borrow_mut() = Some(snapshot);
    show_profile_index(state, draft_idx);
    set_prof_editing(state, true);
    set_prof_status(
        state,
        "Your sample translation will appear here.",
        None,
    );
}

fn resume_profile_editor(state: &HomeState) {
    cancel_active_capture(state);
    read_shared_profile_form(state);
    let (snapshot, idx) = {
        let guard = state.target.ivars().prof_draft.borrow();
        let Some(cfg) = guard.as_ref() else { return };
        if cfg.profiles.is_empty() {
            return;
        }
        let idx = state.target.ivars().prof_index.get().min(cfg.profiles.len() - 1);
        (cfg.clone(), idx)
    };
    *state.target.ivars().prof_edit_snapshot.borrow_mut() = Some(snapshot);
    show_profile_index(state, idx);
    set_prof_editing(state, true);
    set_prof_status(state, "Resumed unsaved draft — click Save Changes to apply.", None);
}

fn leave_profile_editor_keep_draft(state: &HomeState) {
    cancel_active_capture(state);
    read_profile_form(state);
    set_prof_editing(state, false);
    if state.target.ivars().prof_dirty.get() {
        set_prof_picker_status(
            state,
            "Unsaved draft kept — click Resume Draft to continue editing or Save Settings to apply.",
            None,
        );
    }
}

fn cancel_profile_editor(state: &HomeState) {
    if state.target.ivars().prof_saving.borrow().is_some() {
        return;
    }
    cancel_active_capture(state);
    state.target.invalidate_sample();
    let restored = state.target.ivars().prof_edit_snapshot.borrow_mut().take();
    let (saved, chord) = LAST_VIEW.with(|v| {
        let view = v.borrow();
        (view.translation.clone(), view.chord.clone())
    });
    let target_cfg = restored.unwrap_or_else(|| {
        let mut cfg = saved.clone();
        if cfg.profiles.is_empty() {
            cfg.profiles = TranslationConfig::default().profiles;
        }
        cfg
    });
    let still_dirty = !configs_equal_ignoring_active(&target_cfg, &saved);
    state.prof_enable_sw.set_on(target_cfg.enabled);
    state.prof_remember_sw.set_on(target_cfg.remember);
    state
        .prof_cycle_field
        .setStringValue(&NSString::from_str(&target_cfg.cycle_shortcut));
    state
        .prof_timeout_field
        .setStringValue(&NSString::from_str(&target_cfg.timeout_secs.to_string()));
    let idx = state
        .target
        .ivars()
        .prof_index
        .get()
        .min(target_cfg.profiles.len().saturating_sub(1));
    state.target.ivars().prof_index.set(idx);
    *state.target.ivars().prof_draft.borrow_mut() = Some(target_cfg);
    state.target.ivars().prof_dirty.set(still_dirty);
    set_prof_editing(state, false);
    if still_dirty {
        set_prof_picker_status(
            state,
            "Editor changes cancelled. Earlier draft edits remain unsaved.",
            None,
        );
    } else {
        state.target.ivars().prof_picker_status_custom.set(false);
        set_prof_picker_status_default(state, &saved.switch_hint(&chord));
    }
}

fn discard_profile_draft(state: &HomeState) {
    if state.target.ivars().prof_saving.borrow().is_some() {
        return;
    }
    cancel_active_capture(state);
    state.target.invalidate_sample();
    *state.target.ivars().prof_edit_snapshot.borrow_mut() = None;
    state.target.ivars().prof_dirty.set(false);
    let mut cfg = LAST_VIEW.with(|v| v.borrow().translation.clone());
    if cfg.profiles.is_empty() {
        cfg.profiles = TranslationConfig::default().profiles;
    }
    state.prof_enable_sw.set_on(cfg.enabled);
    state.prof_remember_sw.set_on(cfg.remember);
    state
        .prof_cycle_field
        .setStringValue(&NSString::from_str(&cfg.cycle_shortcut));
    state
        .prof_timeout_field
        .setStringValue(&NSString::from_str(&cfg.timeout_secs.to_string()));
    let idx = state
        .target
        .ivars()
        .prof_index
        .get()
        .min(cfg.profiles.len().saturating_sub(1));
    state.target.ivars().prof_index.set(idx);
    *state.target.ivars().prof_draft.borrow_mut() = Some(cfg);
    sync_prof_dirty_ui(state);
    set_prof_picker_status(state, "Unsaved draft discarded.", None);
}

fn quick_enable_translation(state: &HomeState) {
    if state.target.ivars().prof_saving.borrow().is_some() || state.target.ivars().prof_dirty.get() {
        return;
    }
    let (saved, primary, translation_enabled) = LAST_VIEW.with(|v| {
        let view = v.borrow();
        (view.translation.clone(), view.chord.clone(), view.translation_enabled)
    });
    if translation_enabled {
        return;
    }
    state.target.invalidate_sample();
    cancel_active_capture(state);
    let cfg = quick_enable_config(&saved);
    if let Err(error) = cfg.validated_bindings(&primary) {
        set_prof_picker_status(state, &error, Some(false));
        return;
    }
    match cfg.submit(&state.target.ivars().tx) {
        Ok(id) => {
            state.target.ivars().prof_close_editor_on_save.set(false);
            *state.target.ivars().prof_saving.borrow_mut() = Some(PendingProfileSave {
                id,
                snapshot: cfg,
                quick_enable: true,
            });
            sync_prof_dirty_ui_with_enabled(state, false);
            set_prof_picker_status(state, "Saving…", None);
        }
        Err(error) => set_prof_picker_status(state, &error, Some(false)),
    }
}

fn update_prof_lead_card(state: &HomeState, v: &View) {
    sync_prof_quick_enable_btn(state, v.translation_enabled);

    if let Some(row) = v.voice_outputs.iter().find(|r| r.active) {
        let chip_tone = if v.translation_enabled {
            BadgeChipTone::Active
        } else {
            BadgeChipTone::Muted
        };
        state.prof_lead_badge.update(&row.badge, chip_tone);
        let title = if v.translation_enabled {
            row.name.clone()
        } else {
            format!("{}  (Translation off)", row.name)
        };
        let detail = if v.translation_enabled {
            row.detail.clone()
        } else if row.detail.trim().is_empty() {
            String::from("Same language · On device — enable translation to switch voice outputs.")
        } else {
            format!("{} — enable translation to switch voice outputs.", row.detail)
        };
        state.prof_lead_title.setStringValue(&NSString::from_str(&title));
        state.prof_lead_detail.setStringValue(&NSString::from_str(&detail));
    } else {
        state.prof_lead_badge.update(
            "DICT",
            if v.translation_enabled {
                BadgeChipTone::Active
            } else {
                BadgeChipTone::Muted
            },
        );
        let title = if v.translation_enabled {
            "Dictation"
        } else {
            "Dictation  (Translation off)"
        };
        state.prof_lead_title.setStringValue(&NSString::from_str(title));
        state.prof_lead_detail.setStringValue(&NSString::from_str(if v.translation_enabled {
            "Same language · On device"
        } else {
            "Same language · On device — enable translation to switch voice outputs."
        }));
    }
}

fn rebuild_voice_outputs_list(mtm: MainThreadMarker, state: &HomeState, v: &View, p: &Palette) {
    let key = fingerprint((p.dark, v.translation_enabled, &v.voice_outputs));
    if state.target.ivars().prof_outputs_key.replace(Some(key)) == Some(key) {
        return;
    }

    let frame_w = state.prof_outputs_scroll.frame().size.width;
    let frame_h = state.prof_outputs_scroll.frame().size.height;
    let row_h = frame_h / 3.0;
    let count = v.voice_outputs.len();
    let total_h = ((count.max(1) as f64) * row_h).max(frame_h);
    let doc = FlippedView::new(
        mtm,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(frame_w, total_h)),
    );

    if v.voice_outputs.is_empty() {
        let lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(12.0, 14.0), NSSize::new(frame_w - 24.0, 20.0)),
            "No saved voice outputs yet.",
            12.5,
            0.0,
            &NSColor::secondaryLabelColor(),
        );
        doc.addSubview(&lbl);
    } else {
        let rw = frame_w - 16.0;
        let primary = NSColor::labelColor();
        let muted = NSColor::secondaryLabelColor();
        for (i, row) in v.voice_outputs.iter().enumerate() {
            let y = (i as f64) * row_h + 2.0;
            let show_divider = !row.active
                && i + 1 < count
                && !v.voice_outputs[i + 1].active;
            let card = VoiceOutputRowView::new(
                mtm,
                NSRect::new(NSPoint::new(2.0, y), NSSize::new(rw, row_h - 4.0)),
                row.active,
                show_divider,
            );

            let chip_tone = if row.active {
                BadgeChipTone::Active
            } else if row.request.is_some() {
                BadgeChipTone::Available
            } else {
                BadgeChipTone::Muted
            };
            card.addSubview(&BadgeChipView::new(
                mtm,
                NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(50.0, 30.0)),
                &row.badge,
                chip_tone,
            ));

            let name_lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(78.0, 10.0), NSSize::new(rw - 294.0, 19.0)),
                &row.name,
                13.5,
                0.3,
                &primary,
            );
            name_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            card.addSubview(&name_lbl);

            let detail_lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(78.0, 31.0), NSSize::new(rw - 294.0, 17.0)),
                &row.detail,
                11.5,
                0.0,
                &muted,
            );
            detail_lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            card.addSubview(&detail_lbl);

            let use_rect = NSRect::new(NSPoint::new(rw - 204.0, 15.0), NSSize::new(106.0, 28.0));
            let use_btn = if row.active {
                let btn = PillButtonView::new(
                    mtm,
                    use_rect,
                    "✓ Active",
                    ButtonKind::ActiveBadge,
                    PillAction::ProfNoop,
                );
                btn.set_enabled(false);
                btn.set_accessibility_label(&format!("{} is active", row.name));
                btn
            } else if let Some(req) = row.request {
                let btn = PillButtonView::new(
                    mtm,
                    use_rect,
                    "Use now",
                    ButtonKind::Quiet,
                    PillAction::ProfUseOutput(req),
                );
                btn.set_accessibility_label(&format!("Use {} now", row.name));
                btn
            } else {
                let btn = PillButtonView::new(
                    mtm,
                    use_rect,
                    "Unavailable",
                    ButtonKind::Quiet,
                    PillAction::ProfNoop,
                );
                btn.set_enabled(false);
                btn.set_accessibility_label(&format!("{} unavailable", row.name));
                btn
            };
            card.addSubview(&use_btn);

            if let Some(saved_idx) = row.index {
                let edit_btn = PillButtonView::new(
                    mtm,
                    NSRect::new(NSPoint::new(rw - 88.0, 15.0), NSSize::new(78.0, 31.0)),
                    "Edit…",
                    ButtonKind::Ghost,
                    PillAction::ProfEditSaved(saved_idx),
                );
                edit_btn.set_accessibility_label(&format!("Edit {}", row.name));
                card.addSubview(&edit_btn);
            }
            doc.addSubview(&card);
        }
    }
    replace_document(&state.prof_outputs_scroll, &doc, true);
}

fn sync_profiles_from_view(mtm: MainThreadMarker, state: &HomeState, v: &View, p: &Palette) {
    state
        .prof_provider_lbl
        .setStringValue(&NSString::from_str(&provider_summary_line(&v.ai_polish)));
    state
        .prof_editor_route_lbl
        .setStringValue(&NSString::from_str(&editor_ai_route_note(&v.ai_polish)));

    update_prof_lead_card(state, v);
    rebuild_voice_outputs_list(mtm, state, v, p);

    let dirty = state.target.ivars().prof_dirty.get();
    let saving = state.target.ivars().prof_saving.borrow().is_some();
    if !dirty && !saving && !state.target.ivars().prof_picker_status_custom.get() {
        set_prof_picker_status_default(state, &v.translation.switch_hint(&v.chord));
    }

    if !dirty && !saving && state.target.ivars().recording.get() == RecordTarget::None {
        let mut cfg = v.translation.clone();
        if cfg.profiles.is_empty() {
            cfg.profiles = TranslationConfig::default().profiles;
        }
        let unchanged = {
            if let Some(draft) = state.target.ivars().prof_draft.borrow_mut().as_mut() {
                draft.active_id.clone_from(&cfg.active_id);
                *draft == cfg
            } else {
                false
            }
        };
        if unchanged {
            if is_prof_editing(state) {
                update_prof_editor_meta_with_view(state, v);
            }
            sync_prof_dirty_ui_with_enabled(state, v.translation_enabled);
            return;
        }
        let prev_id = {
            let guard = state.target.ivars().prof_draft.borrow();
            guard
                .as_ref()
                .and_then(|d| d.profiles.get(state.target.ivars().prof_index.get()))
                .map(|prof| prof.id.clone())
        };
        state.prof_enable_sw.set_on(cfg.enabled);
        state.prof_remember_sw.set_on(cfg.remember);
        state.prof_cycle_field.setStringValue(&NSString::from_str(&cfg.cycle_shortcut));
        state
            .prof_timeout_field
            .setStringValue(&NSString::from_str(&cfg.timeout_secs.to_string()));
        let idx = prev_id
            .as_deref()
            .and_then(|id| cfg.profiles.iter().position(|prof| prof.id == id))
            .unwrap_or_else(|| {
                state
                    .target
                    .ivars()
                    .prof_index
                    .get()
                    .min(cfg.profiles.len().saturating_sub(1))
            });
        *state.target.ivars().prof_draft.borrow_mut() = Some(cfg);
        if is_prof_editing(state) {
            show_profile_index_with_view(state, idx, v);
        } else {
            state.target.ivars().prof_index.set(idx);
        }
    } else if is_prof_editing(state) {
        update_prof_editor_meta_with_view(state, v);
    }
    sync_prof_dirty_ui_with_enabled(state, v.translation_enabled);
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
    sync_prof_dirty_ui(state);
    set_prof_status(state, "Order updated — click Save Changes to apply.", None);
}

fn add_new_profile(state: &HomeState) {
    cancel_active_capture(state);
    read_shared_profile_form(state);
    let (snapshot, next_idx) = {
        let mut guard = state.target.ivars().prof_draft.borrow_mut();
        let Some(cfg) = guard.as_mut() else { return };
        let snapshot = cfg.clone();
        let idx = cfg.add();
        (snapshot, idx)
    };
    *state.target.ivars().prof_edit_snapshot.borrow_mut() = Some(snapshot);
    state.target.ivars().prof_dirty.set(true);
    show_profile_index(state, next_idx);
    set_prof_editing(state, true);
    set_prof_status(state, "New profile added — edit details and click Save Changes.", None);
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
    sync_prof_dirty_ui(state);
    set_prof_status(state, "Profile updated — click Save Changes to apply.", None);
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
    let editing = is_prof_editing(state);
    let primary = LAST_VIEW.with(|v| v.borrow().chord.clone());
    let cfg = {
        let guard = state.target.ivars().prof_draft.borrow();
        let Some(cfg) = guard.as_ref() else { return };
        if let Err(error) = cfg.validated_bindings(&primary) {
            set_prof_active_status(state, &error, Some(false));
            return;
        }
        cfg.clone()
    };
    match cfg.submit(&state.target.ivars().tx) {
        Ok(id) => {
            state.target.ivars().prof_close_editor_on_save.set(editing);
            *state.target.ivars().prof_saving.borrow_mut() = Some(PendingProfileSave {
                id,
                snapshot: cfg,
                quick_enable: false,
            });
            sync_prof_dirty_ui(state);
            set_prof_active_status(state, "Saving…", None);
        }
        Err(error) => set_prof_active_status(state, &error, Some(false)),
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
            let matches = matches!(
                s.target.ivars().prof_saving.borrow().as_ref(),
                Some(pending) if pending.id == id
            );
            if !matches {
                return;
            }
            let pending = s.target.ivars().prof_saving.borrow_mut().take().unwrap();
            let close_editor = s.target.ivars().prof_close_editor_on_save.replace(false);
            if pending.quick_enable {
                match result {
                    Err(error) => {
                        sync_prof_dirty_ui(s);
                        set_prof_active_status(s, &error, Some(false));
                    }
                    Ok(()) if !s.target.ivars().prof_dirty.get() => {
                        s.prof_enable_sw.set_on(pending.snapshot.enabled);
                        *s.target.ivars().prof_draft.borrow_mut() = Some(pending.snapshot);
                        *s.target.ivars().prof_edit_snapshot.borrow_mut() = None;
                        sync_prof_dirty_ui_with_enabled(s, true);
                        set_prof_active_status(s, "✓ Translation settings saved.", Some(true));
                    }
                    Ok(()) => {
                        read_profile_form(s);
                        let same = s.target.ivars().prof_draft.borrow().as_ref()
                            == Some(&pending.snapshot);
                        if same {
                            s.target.ivars().prof_dirty.set(false);
                            *s.target.ivars().prof_edit_snapshot.borrow_mut() = None;
                            sync_prof_dirty_ui_with_enabled(s, true);
                            set_prof_active_status(s, "✓ Translation settings saved.", Some(true));
                        } else {
                            s.target.ivars().prof_dirty.set(true);
                            sync_prof_dirty_ui_with_enabled(s, true);
                            set_prof_active_status(s, "Saved. Newer edits have not been saved yet.", None);
                        }
                    }
                }
                return;
            }
            read_profile_form(s);
            let same = s.target.ivars().prof_draft.borrow().as_ref() == Some(&pending.snapshot);
            match result {
                Err(error) => {
                    sync_prof_dirty_ui(s);
                    set_prof_active_status(s, &error, Some(false));
                }
                Ok(()) if same => {
                    s.target.ivars().prof_dirty.set(false);
                    *s.target.ivars().prof_edit_snapshot.borrow_mut() = None;
                    if close_editor && is_prof_editing(s) {
                        set_prof_editing(s, false);
                        sync_prof_dirty_ui_with_enabled(s, pending.snapshot.enabled);
                        set_prof_picker_status(s, "✓ Translation profile saved.", Some(true));
                    } else {
                        sync_prof_dirty_ui_with_enabled(s, pending.snapshot.enabled);
                        set_prof_active_status(s, "✓ Translation settings saved.", Some(true));
                    }
                }
                Ok(()) => {
                    s.target.ivars().prof_dirty.set(true);
                    sync_prof_dirty_ui_with_enabled(s, pending.snapshot.enabled);
                    set_prof_active_status(s, "Saved. Newer edits have not been saved yet.", None);
                }
            }
        });
    });
}

fn apply_writing_subtab(state: &HomeState, idx: usize) {
    let clamped = idx.min(state.writing_subpanes.len().saturating_sub(1));
    state.target.ivars().writing_subtab.set(clamped);
    state.writing_seg.set_selected(clamped);
    for (i, sp) in state.writing_subpanes.iter().enumerate() {
        sp.setHidden(i != clamped);
    }
}

fn apply_history_subtab(state: &HomeState, idx: usize) {
    state.weekly_bars.set_hover(None);
    reset_clear_history_confirm(state);
    let clamped = idx.min(state.hist_subpanes.len().saturating_sub(1));
    state.target.ivars().history_subtab.set(clamped);
    state.hist_sub_seg.set_selected(clamped);
    for (i, sp) in state.hist_subpanes.iter().enumerate() {
        sp.setHidden(i != clamped);
    }
    let is_list = clamped == HISTORY_SUB_LIST;
    state.hist_summary.setHidden(!is_list);
    state.hist_clear_btn.setHidden(!is_list);
    if is_list
        && state.target.ivars().tab.get() == TAB_HISTORY
        && !state.target.ivars().closed.get()
    {
        LAST_VIEW.with_borrow(|v| rebuild_history_list(state, v, true));
    }
}

fn refresh_ai_diagnostics_snapshot(state: &HomeState) {
    if let Some(mtm) = MainThreadMarker::new() {
        let (entries, stats) = ai_polish::activity_snapshot();
        LAST_VIEW.with(|cell| {
            let mut v = cell.borrow_mut();
            v.ai_activity = entries;
            v.ai_activity_stats = stats;
            let p = palette(is_dark_view(&state.console_card));
            rebuild_ai_activity_list(mtm, state, &v, &p);
            update_ai_status_badge(state, &v);
        });
    }
}

fn apply_settings_subtab(state: &HomeState, idx: usize) {
    cancel_active_capture(state);
    let clamped = idx.min(state.settings_subpanes.len().saturating_sub(1));
    state.target.ivars().settings_subtab.set(clamped);
    state.settings_sub_seg.set_selected(clamped);
    for (i, sp) in state.settings_subpanes.iter().enumerate() {
        sp.setHidden(i != clamped);
    }
    if clamped == SETTINGS_SUB_GENERAL {
        refresh_inline_permissions(state);
    }
    if clamped == SETTINGS_SUB_AI_DIAG {
        refresh_ai_diagnostics_snapshot(state);
    } else {
        LAST_VIEW.with(|cell| update_ai_status_badge(state, &cell.borrow()));
    }
}

fn lang_mode_label(code: &str) -> &'static str {
    match code.to_ascii_lowercase().as_str() {
        "fa" => "Persian (fa)",
        "en" => "English (en)",
        "ar" => "Arabic (ar)",
        "ru" => "Russian (ru)",
        "zh" | "zh-hans" | "zh-hant" => "Chinese (zh)",
        "es" => "Spanish (es)",
        "fr" => "French (fr)",
        "de" => "German (de)",
        "tr" => "Turkish (tr)",
        _ => "Auto-detect",
    }
}

fn active_voice_output_summary(v: &View) -> (String, String, String, BadgeChipTone) {
    if let Some(row) = v.voice_outputs.iter().find(|r| r.active) {
        let tone = if row.index.is_some() {
            BadgeChipTone::Active
        } else {
            BadgeChipTone::Available
        };
        let detail = if row.detail.trim().is_empty() {
            String::from("Same language · On device")
        } else {
            row.detail.clone()
        };
        return (row.badge.clone(), row.name.clone(), detail, tone);
    }
    (
        String::from("DICT"),
        String::from("Dictation"),
        String::from("Same language · On device"),
        BadgeChipTone::Available,
    )
}

fn home_writing_line(v: &View) -> String {
    let profile_active = v.voice_outputs.iter().any(|r| r.active && r.index.is_some());
    if profile_active {
        return String::from("Translation output active · Selected text uses its own shortcut");
    }
    let first = v.styles.get(AppCategory::ALL[0]);
    let style = if AppCategory::ALL.iter().all(|&c| v.styles.get(c) == first) {
        first.label()
    } else {
        "Per app"
    };
    let latin = if v.latinize_english_terms { "On" } else { "Off" };
    let polish = ai_polish_mode_label(v.ai_polish.mode_index());
    format!("Style: {style} · English → Latin: {latin} · AI Polish: {polish}")
}

fn home_onboarding_copy(
    onboarding_done: bool,
    chord: &str,
    has_permission_note: bool,
) -> Option<(&'static str, String, &'static str)> {
    // The permission banner already carries the setup action.
    if onboarding_done || has_permission_note {
        return None;
    }
    let key = if chord.trim().is_empty() { "your shortcut" } else { chord.trim() };
    Some((
        "Welcome to Walkie — ready for your first dictation",
        format!("Hold {key} in any app and speak, or click Start dictating to keep your defaults."),
        "Start dictating",
    ))
}

fn finish_onboarding_cmd(v: &View) -> Option<Cmd> {
    if v.onboarding_done || v.permission_note.is_some() {
        return None;
    }
    let saved = Chord::parse(&v.chord)
        .map(|parsed| parsed.config_string())
        .unwrap_or_else(|_| v.chord.trim().to_owned());
    Some(Cmd::SetShortcutAndDevice {
        chord: saved,
        device: v.device.clone(),
    })
}

fn recent_entry_meta(e: &HistoryEntry) -> String {
    let not_typed = if e.ok { "" } else { " · Not typed" };
    format!(
        "{} · {} · {}{not_typed}",
        e.app_name,
        history::format_hhmm(e.ts),
        e.style.label()
    )
}

fn recent_entry_text(v: &View, id: u64) -> Option<&str> {
    v.history.iter().rev().find(|e| e.id == id).map(|e| e.final_text.as_str())
}

fn ai_scope_summary(v: &View) -> String {
    let polish_base = ai_polish_mode_label(v.ai_polish.mode_index());
    let polish = match ai_polish_zero_match_tag(&v.ai_polish, &v.styles) {
        Some(tag) => format!("{polish_base} ({tag})"),
        None => polish_base.to_owned(),
    };
    let ai_profiles = v
        .translation
        .profiles
        .iter()
        .filter(|p| p.enabled && !p.offline)
        .count();
    if v.translation_enabled {
        format!("AI Polish (Writing): {polish} · AI profiles (Translate): {ai_profiles} enabled")
    } else {
        format!("AI Polish (Writing): {polish} · Translation (Translate): off")
    }
}

// The translation runtime also clears this on expiry without publishing a new View.
pub(super) fn set_retry_available(available: bool) {
    RETRY_AVAILABLE.set(available);
    with_open_window(|state, _| state.home_retry_btn.setHidden(!available));
}

fn update_home_last_result(state: &HomeState, v: &View, p: &Palette) {
    state.home_retry_btn.setHidden(!RETRY_AVAILABLE.get());

    let last = v.history.last().map(Arc::as_ref);
    let key = fingerprint((p.dark, &v.chord, last.map(entry_fingerprint)));
    if state.target.ivars().home_last_key.replace(Some(key)) == Some(key) {
        return;
    }
    if let Some(e) = last {
        let meta = recent_entry_meta(e);
        state.home_last_meta.setStringValue(&NSString::from_str(&meta));
        let snippet: String = e.final_text.chars().take(260).collect();
        set_bidi_label(&state.home_last_text, &snippet, 13.5);
        state.home_copy_last_btn.set_enabled(true);
    } else {
        state
            .home_last_meta
            .setStringValue(&NSString::from_str("No dictations yet"));
        state.home_last_text.setStringValue(&NSString::from_str(&format!(
            "Hold {} in any app and speak. Your latest dictation will appear here.",
            v.chord
        )));
        state
            .home_last_text
            .setTextColor(Some(&NSColor::secondaryLabelColor()));
        state.home_last_text.setAlignment(NSTextAlignment::Left);
        state.home_copy_last_btn.set_enabled(false);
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

    state.console_guide.setStringValue(&NSString::from_str(if v.hands_free_double_tap {
        "Double-tap for Hands-Free · Esc cancels"
    } else {
        "Press Esc to cancel"
    }));
    let console_msg = if v.permission_note.is_some() { "" } else { &v.detail };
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

    let p = palette(is_dark_view(&state.console_card));
    let has_perm = v.permission_note.is_some();
    if let Some(note) = &v.permission_note {
        state.perm_label.setStringValue(&NSString::from_str(note));
    }
    let onboarding = home_onboarding_copy(v.onboarding_done, &v.chord, has_perm);
    if let Some((title, body, cta)) = &onboarding {
        state.onboarding_title_lbl.setStringValue(&NSString::from_str(title));
        state.onboarding_body_lbl.setStringValue(&NSString::from_str(body));
        state.onboarding_action_btn.set_title(cta);
    }
    layout_home(state, has_perm, onboarding.is_some());

    // Home: Hotkey, Mic/Status/Permissions, Next Dictation, Last Result, Recent
    let mic_name = v.device.as_deref().unwrap_or("System Default");
    state
        .home_mic_lbl
        .setStringValue(&NSString::from_str(&format!("Microphone: {mic_name}")));
    if has_perm {
        state
            .home_perm_status_lbl
            .setStringValue(&NSString::from_str("Waiting for access"));
        state.home_perm_status_lbl.setTextColor(Some(&p.warn_text));
    } else {
        state
            .home_perm_status_lbl
            .setStringValue(&NSString::from_str("Permissions: Microphone & Accessibility ready"));
        state.home_perm_status_lbl.setTextColor(Some(&p.ready_text));
    }
    state.home_lang_lbl.setStringValue(&NSString::from_str(&format!(
        "Speech language: {}",
        lang_mode_label(&v.lang_mode)
    )));

    state.console_hf_sw.set_on(v.hands_free_double_tap);
    state.console_live_sw.set_on(v.live);
    state.console_snd_sw.set_on(v.sound_cues);

    let (next_badge, next_title, next_detail, next_tone) = active_voice_output_summary(v);
    state.home_next_badge.update(&next_badge, next_tone);
    state.home_next_title.setStringValue(&NSString::from_str(&next_title));
    let full_detail = NSString::from_str(&next_detail);
    state.home_next_detail.setToolTip(Some(&full_detail));
    state.home_next_detail.setStringValue(&full_detail);
    state
        .home_writing_summary
        .setStringValue(&NSString::from_str(&home_writing_line(v)));

    update_home_last_result(state, v, &p);
    apply_weekly(state, v);
    rebuild_recent_list(mtm, state, v);

    // History (Dictations + Weekly Stats)
    state.hist_enable_sw.set_on(v.history_enabled);
    state.hist_raw_sw.set_on(v.store_raw_text);
    state.hist_raw_sw.set_enabled(v.history_enabled);
    let raw_color = if v.history_enabled {
        NSColor::labelColor()
    } else {
        NSColor::secondaryLabelColor()
    };
    state.hist_raw_lbl.setTextColor(Some(&raw_color));
    state
        .stats_note_lbl
        .setStringValue(&NSString::from_str(stats_note_text(v.history_enabled)));
    // Each history row owns a native view and hover tracking area. Only build
    // the list when it is visible, using the latest snapshot on tab entry.
    if state.target.ivars().tab.get() == TAB_HISTORY
        && state.target.ivars().history_subtab.get() == HISTORY_SUB_LIST
    {
        rebuild_history_list(state, v, true);
        sync_clear_history_ui(state, v);
    }

    // Writing: Per-app styles, single segmented AI Polish control, English terms, Vocabulary, Snippets
    for (i, cat) in AppCategory::ALL.iter().enumerate() {
        if let Some(seg) = state.style_segs.get(i) {
            seg.set_selected(v.styles.get(*cat).to_index());
        }
    }
    let polish_mode = v.ai_polish.mode_index();
    state.writing_ai_polish_seg.set_selected(polish_mode);
    let (styles_ai_txt, styles_ai_warn) = ai_polish_help_summary(&v.ai_polish, &v.styles);
    state.styles_ai_summary.setStringValue(&NSString::from_str(&styles_ai_txt));
    let summary_color = if styles_ai_warn { p.warn_text.clone() } else { NSColor::secondaryLabelColor() };
    state.styles_ai_summary.setTextColor(Some(&summary_color));
    let comparison = Some((p.dark, polish_mode, v.latinize_english_terms));
    if state.target.ivars().comparison_key.replace(comparison) != comparison {
        set_bidi_label(&state.ex_body, &formatting_comparison_text(polish_mode, v.latinize_english_terms), 11.5);
    }
    state
        .writing_ai_provider_lbl
        .setStringValue(&NSString::from_str(&provider_summary_line(&v.ai_polish)));

    // Settings → AI Connection & Diagnostics
    update_ai_status_badge(state, v);
    state
        .ai_scope_summary_lbl
        .setStringValue(&NSString::from_str(&ai_scope_summary(v)));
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
    state.perm_label.setTextColor(Some(&p.warn_text));
    for lbl in &state.accent_labels {
        lbl.setTextColor(Some(&p.accent_text));
    }
    tint_prof_status(state, &p);
    tint_offline_labels(state, &p);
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
    update_ai_test_label(state, v, &p);

    // AI Diagnostics subtab
    rebuild_ai_activity_list(mtm, state, v, &p);

    // Writing: English words, Vocabulary & Snippets
    state.latinize_sw.set_on(v.latinize_english_terms);
    let packs_note = v.ai_polish.vocabulary_note(v.latinize_english_terms);
    state
        .writing_latinize_note
        .setStringValue(&NSString::from_str(packs_note));
    state
        .vocab_packs_note
        .setStringValue(&NSString::from_str(packs_note));
    state
        .vocab_latinize_status_lbl
        .setStringValue(&NSString::from_str(if v.latinize_english_terms {
            "English tech terms → Latin: On (built-in packs enabled below)"
        } else {
            "English tech terms → Latin: Off (enable in Styles & Polish to activate built-in packs)"
        }));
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
    let download_busy = pack_download_busy(v);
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
            row.download_btn.set_enabled(!download_busy);
            row.remove_btn.setHidden(true);
        }
    }

    // Profiles (inline)
    sync_profiles_from_view(mtm, state, v, &p);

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
    reset_clear_history_confirm(state);
    state.target.ivars().selected_history_id.set(id);
    for row in state.target.ivars().history_row_views.borrow().iter() {
        row.set_selected(Some(row.ivars().entry_id) == id);
    }
    refresh_history_detail(state);
}

fn rebuild_recent_list(mtm: MainThreadMarker, state: &HomeState, v: &View) {
    if v.history.len() <= 1 {
        state.target.ivars().recent_key.set(None);
        state.recent_scroll.setDocumentView(None);
        state.recent_empty_lbl.setHidden(false);
        state.recent_scroll.setHidden(true);
        return;
    }
    state.recent_empty_lbl.setHidden(true);
    state.recent_scroll.setHidden(false);

    let items: Vec<&HistoryEntry> = v.history.iter().rev().skip(1).take(10).map(Arc::as_ref).collect();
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
        let meta = recent_entry_meta(e);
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
            PillAction::CopyRecent(e.id),
        ));
    }
    replace_document(&state.recent_scroll, &doc, true);
}

fn casefold(text: &str) -> String {
    text.to_lowercase().replace('ß', "ss").replace('ς', "σ")
}

fn history_entry_matches(entry: &HistoryEntry, folded_query: &str) -> bool {
    folded_query.is_empty()
        || casefold(&entry.final_text).contains(folded_query)
        || casefold(&entry.app_name).contains(folded_query)
        || casefold(&entry.lang).contains(folded_query)
}

fn history_empty_message(total: usize, filtered_active: bool, history_enabled: bool) -> &'static str {
    if filtered_active || total > 0 {
        "No matching dictations."
    } else if history_enabled {
        "No dictations yet."
    } else {
        "No dictations yet. Local saving is paused — new dictations stay in this session only."
    }
}

fn clear_history_button_title(confirming: bool) -> &'static str {
    if confirming { "Confirm Clear" } else { "Clear History" }
}

fn history_header_summary(
    count: usize,
    total: usize,
    enabled: bool,
    retention_days: u32,
    confirming_clear: bool,
) -> (String, bool) {
    if confirming_clear {
        (
            String::from("Click Confirm Clear again to delete all history."),
            true,
        )
    } else {
        (
            history::history_summary(count, total, enabled, retention_days),
            false,
        )
    }
}

fn step_clear_history_confirm(confirming: &mut bool) -> bool {
    if *confirming {
        *confirming = false;
        true
    } else {
        *confirming = true;
        false
    }
}

fn history_policy_command(
    action: SwitchAction,
    on: bool,
    current_enabled: bool,
    current_raw: bool,
    retention_days: u32,
) -> Option<Cmd> {
    match action {
        SwitchAction::HistoryPersist => Some(Cmd::SetHistoryPolicy {
            enabled: on,
            store_raw: current_raw,
            retention_days,
        }),
        SwitchAction::HistoryRaw if current_enabled => Some(Cmd::SetHistoryPolicy {
            enabled: true,
            store_raw: on,
            retention_days,
        }),
        _ => None,
    }
}

fn history_detail_note(e: &HistoryEntry) -> String {
    let note = e.note.trim();
    let raw = e.raw_text.as_deref().map(str::trim).filter(|s| !s.is_empty());
    match (note.is_empty(), raw) {
        (false, Some(raw)) => format!("{note}\nRaw: {raw}"),
        (true, Some(raw)) => format!("Raw: {raw}"),
        (false, None) => note.to_owned(),
        (true, None) => String::new(),
    }
}

fn stats_note_text(history_enabled: bool) -> &'static str {
    if history_enabled {
        "Seven-day totals are computed locally on this Mac from your dictation history. Hover any day bar above to inspect that day's word count and pace."
    } else {
        "Seven-day totals are computed locally on this Mac. Local saving is paused, so new dictations are not written to disk. Hover any day bar above to inspect that day's word count and pace."
    }
}

fn sync_clear_history_ui_with_count(state: &HomeState, v: &View, count: usize) {
    let confirming = state.target.ivars().confirm_clear_history.get();
    state
        .hist_clear_btn
        .set_title(clear_history_button_title(confirming));
    let (summary, is_danger) = history_header_summary(
        count,
        v.history.len(),
        v.history_enabled,
        v.retention_days,
        confirming,
    );
    state.hist_summary.setStringValue(&NSString::from_str(&summary));
    if is_danger {
        let p = palette(is_dark_view(&state.console_card));
        state.hist_summary.setTextColor(Some(&p.danger));
    } else {
        state
            .hist_summary
            .setTextColor(Some(&NSColor::secondaryLabelColor()));
    }
}

fn sync_clear_history_ui(state: &HomeState, v: &View) {
    let count = if state.target.ivars().history_key.borrow().is_some() {
        state.target.ivars().filtered_rows.borrow().len()
    } else {
        v.history.len()
    };
    sync_clear_history_ui_with_count(state, v, count);
}

fn reset_clear_history_confirm(state: &HomeState) {
    if state.target.ivars().confirm_clear_history.replace(false) {
        LAST_VIEW.with_borrow(|v| sync_clear_history_ui(state, v));
    }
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
    let query = casefold(state.hist_search_field.stringValue().to_string().trim());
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
        .filter(|(_, e)| history_entry_matches(e.as_ref(), &query))
        .map(|(i, e)| (e.id, i))
        .collect();

    let iv = state.target.ivars();
    let active = iv.selected_history_id.get()
        .filter(|id| filtered.iter().any(|r| r.0 == *id))
        .or_else(|| filtered.first().map(|r| r.0));
    iv.selected_history_id.set(active);
    let count = filtered.len();
    sync_clear_history_ui_with_count(state, v, count);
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
        let filtered_active = !query.is_empty() || cat_idx != 0;
        let msg = history_empty_message(v.history.len(), filtered_active, v.history_enabled);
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
            .setStringValue(&NSString::from_str("Adjustable in AI Connection"));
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
    let has_selection = entry.is_some();
    state.hist_copy_btn.set_enabled(has_selection);
    state.hist_delete_btn.set_enabled(has_selection);
    // Leave the text (scroll position, selection) alone while it shows the same entry.
    let key = fingerprint(entry.map(entry_fingerprint));
    if state.target.ivars().detail_key.replace(Some(key)) == Some(key) {
        return;
    }
    if let Some(e) = entry {
        let not_typed = if e.ok { "" } else { " · Not typed" };
        let meta = format!(
            "{} ({}) · {} · {} · {}{not_typed}",
            e.app_name,
            e.category.short_label(),
            history::history_time(e.ts),
            history::word_count_label(e.words),
            e.style.label()
        );
        state.hist_detail_meta.setStringValue(&NSString::from_str(&meta));
        set_bidi_label(&state.hist_detail_text, &e.final_text, 14.5);
        let note = history_detail_note(e);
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
    open_dest_opt(tx, Some(resolve_open_tab(tab)));
}

pub fn open_ai_subtab(tx: Sender<Event>, subtab: usize) {
    open_dest_opt(tx, Some(resolve_ai_subtab(subtab)));
}

pub fn show(tx: Sender<Event>) {
    open_dest_opt(tx, None);
}

pub fn open_offline(tx: Sender<Event>, snapshot: OfflineSnapshot) {
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        ensure_window(mtm, tx);
        HOME.with(|cell| {
            let guard = cell.borrow();
            let Some(state) = guard.as_ref() else { return };
            let was_closed = state.target.ivars().closed.replace(false);
            if was_closed {
                LAST_VIEW.with_borrow(|v| apply_view(mtm, state, v));
            }
            let on_translate = state.target.ivars().tab.get() == TAB_TRANSLATE;
            let current_view = if on_translate {
                state.target.ivars().translate_view.get()
            } else {
                TranslateView::Picker
            };
            let was_visible = !was_closed && on_translate && current_view == TranslateView::Offline;
            if current_view == TranslateView::Editor {
                read_profile_form(state);
            }
            let (next_view, return_to_editor) = open_offline_transition(
                current_view,
                state.target.ivars().offline_return_to_editor.get(),
            );
            state.target.ivars().offline_return_to_editor.set(return_to_editor);
            if !on_translate {
                apply_tab(state, TAB_TRANSLATE);
            } else if !was_visible {
                cancel_active_capture(state);
            }
            set_translate_view(state, next_view);
            render_offline_view(state, snapshot, offline_should_init_on_open(was_visible));
            let app = NSApplication::sharedApplication(mtm);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
            state.window.makeKeyAndOrderFront(None);
        });
    });
}

pub fn update_offline(snapshot: OfflineSnapshot) {
    DispatchQueue::main().exec_async(move || {
        HOME.with(|cell| {
            let guard = cell.borrow();
            let Some(state) = guard.as_ref() else { return };
            render_offline_view(state, snapshot, false);
        });
    });
}

fn open_dest_opt(tx: Sender<Event>, dest: Option<NavDestination>) {
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        ensure_window(mtm, tx);
        HOME.with(|cell| {
            let guard = cell.borrow();
            let Some(state) = guard.as_ref() else { return };
            if let Some(d) = dest {
                apply_destination(state, d);
            }
            if state.target.ivars().closed.replace(false) {
                LAST_VIEW.with_borrow(|v| apply_view(mtm, state, v));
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

        assert_eq!(ai_status_line("✓ AI Polish settings saved", true, false), AI_EDITS_PENDING);
        assert_eq!(ai_status_line("✓ AI Polish settings saved", true, true), AI_EDITS_PENDING);
        assert_eq!(ai_status_line("✓ AI Polish settings saved", false, false), "✓ AI Polish settings saved");
        assert_eq!(ai_status_line("✓ Connected to gpt-4o-mini (210 ms)", true, true), "✓ Connected to gpt-4o-mini (210 ms)");
        assert_eq!(ai_status_line("✓ Connected to gpt-4o-mini (210 ms)", true, false), AI_EDITS_PENDING);
        assert_eq!(ai_status_line("✓ Connected to gpt-4o-mini (210 ms)", false, false), AI_TEST_DEFAULT);
        assert_eq!(ai_status_line("Testing connection…", true, true), "Testing connection…");
        assert_eq!(ai_status_line("Testing connection…", true, false), AI_EDITS_PENDING);
        assert_eq!(ai_status_line("Error: disk full", true, false), "Error: disk full");
        assert_eq!(message_ok("Error: disk full"), Some(false));
        assert_eq!(message_ok("✕ bad key"), Some(false));
        assert_eq!(message_ok("Testing connection…"), None);

        let fp_a = ai_connection_fingerprint(
            AiProvider::OpenAiCompat,
            "https://api.openai.com/v1",
            "gpt-4o-mini",
            "",
            "sk-1",
            false,
        );
        let fp_a_trimmed = ai_connection_fingerprint(
            AiProvider::OpenAiCompat,
            " https://api.openai.com/v1 ",
            " gpt-4o-mini ",
            " ",
            "sk-1",
            false,
        );
        let fp_b = ai_connection_fingerprint(
            AiProvider::OpenAiCompat,
            "https://api.openai.com/v1",
            "gpt-4.1-mini",
            "",
            "sk-1",
            false,
        );
        let fp_saved_key = ai_connection_fingerprint(
            AiProvider::OpenAiCompat,
            "https://api.openai.com/v1",
            "gpt-4o-mini",
            "",
            "",
            true,
        );
        assert_eq!(fp_a, fp_a_trimmed);
        assert_ne!(fp_a, fp_b);
        assert_ne!(fp_a, fp_saved_key);
    }

    #[test]
    fn quick_enable_and_discard_respect_dirty_and_saving_guards() {
        assert!(should_show_quick_enable(false, false, false));
        assert!(!should_show_quick_enable(true, false, false));
        assert!(!should_show_quick_enable(false, true, false));
        assert!(!should_show_quick_enable(false, false, true));

        assert!(!should_show_profile_discard(false, false));
        assert!(should_show_profile_discard(true, false));
        assert!(!should_show_profile_discard(true, true));

        let mut saved = TranslationConfig::default();
        saved.enabled = false;
        saved.timeout_secs = 25;
        let enabled = quick_enable_config(&saved);
        assert!(enabled.enabled);
        assert_eq!(enabled.timeout_secs, 25);
        assert!(!saved.enabled);
        assert!(!enabled.profiles.is_empty());

        let mut empty_saved = TranslationConfig { profiles: Vec::new(), ..TranslationConfig::default() };
        empty_saved.enabled = false;
        let hydrated = quick_enable_config(&empty_saved);
        assert!(hydrated.enabled);
        assert!(!hydrated.profiles.is_empty());
    }

    #[test]
    fn speech_pack_download_busy_matches_windows_and_includes_model_updating() {
        let mut view = View::default();
        assert!(!pack_download_busy(&view));
        view.download = Some((langs::DETECTOR.into(), 1, 2));
        assert!(!pack_download_busy(&view));
        view.download = Some(("fa.tzf".into(), 1, 2));
        assert!(pack_download_busy(&view));
        view.download = None;
        view.model_updating = true;
        assert!(pack_download_busy(&view));
    }

    #[test]
    fn inline_capture_failure_note_distinguishes_other_panel_from_accessibility() {
        assert_eq!(
            inline_capture_failed_note(RecordTarget::PrimaryShortcut, true),
            "Finish or cancel the other shortcut recording first."
        );
        assert_eq!(
            inline_capture_failed_note(RecordTarget::CycleShortcut, true),
            "Finish or cancel the other shortcut recording first."
        );
        assert!(
            inline_capture_failed_note(RecordTarget::PrimaryShortcut, false).contains("Accessibility")
        );
        assert!(
            inline_capture_failed_note(RecordTarget::ProfileShortcut, false).contains("Accessibility")
        );
        assert_eq!(
            inline_capture_failed_note(RecordTarget::OfflineShortcut, true),
            "Finish or cancel the other shortcut recording first."
        );
        assert!(
            inline_capture_failed_note(RecordTarget::OfflineShortcut, false).contains("Accessibility")
        );
    }

    #[test]
    fn translate_view_offline_transitions_preserve_return_target() {
        assert_eq!(
            open_offline_transition(TranslateView::Picker, false),
            (TranslateView::Offline, false)
        );
        assert_eq!(close_offline_transition(false), TranslateView::Picker);

        assert_eq!(
            open_offline_transition(TranslateView::Editor, false),
            (TranslateView::Offline, true)
        );
        assert_eq!(close_offline_transition(true), TranslateView::Editor);

        // Re-opening offline while already in offline preserves where Back should go.
        assert_eq!(
            open_offline_transition(TranslateView::Offline, true),
            (TranslateView::Offline, true)
        );
        assert_eq!(
            open_offline_transition(TranslateView::Offline, false),
            (TranslateView::Offline, false)
        );
    }

    #[test]
    fn offline_status_and_compatibility_tones_classify_messages_cleanly() {
        assert!(!offline_compat_is_warning(
            "Enable the shortcut to translate selected text. Offline profiles work independently."
        ));
        assert!(!offline_compat_is_warning(
            "Select text and press Ctrl+Opt+T. Double-tap the final key to choose a language."
        ));
        assert!(offline_compat_is_warning(
            "Offline Translation conflicts with the dictation shortcut."
        ));

        assert_eq!(offline_status_tone("Settings saved."), Some(true));
        assert_eq!(offline_status_tone("Ready offline."), Some(true));
        assert_eq!(offline_status_tone("Favorites updated."), Some(true));
        assert_eq!(offline_status_tone("Include a modifier key."), Some(false));
        assert_eq!(
            offline_status_tone("Selection shortcut conflicts with a translation profile."),
            Some(false)
        );
        assert_eq!(offline_status_tone("Checking packs…"), None);
        assert_eq!(offline_status_tone("Shortcut unchanged."), None);
        assert_eq!(offline_status_tone(""), None);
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

    #[test]
    fn endpoint_host_never_exposes_credentials_or_query_secrets() {
        assert_eq!(safe_endpoint_host("https://api.openai.com/v1"), "api.openai.com");
        assert_eq!(safe_endpoint_host("http://127.0.0.1:11434/v1"), "127.0.0.1:11434");
        assert_eq!(
            safe_endpoint_host("https://user:secret@gw.example.org:8443/v1/chat?api_key=sk-123"),
            "gw.example.org:8443"
        );
        assert_eq!(safe_endpoint_host("   "), "");
        let ai = AiPolishConfig {
            provider: AiProvider::OpenAiCompat,
            endpoint: "https://user:pass@api.example.org/v1?key=topsecret".into(),
            model: "gpt-4o-mini".into(),
            ..Default::default()
        };
        let summary = provider_summary_line(&ai);
        assert!(summary.contains("api.example.org"));
        assert!(!summary.contains("pass"));
        assert!(!summary.contains("topsecret"));
        let note = editor_ai_route_note(&ai);
        assert!(note.contains("api.example.org"));
        assert!(!note.contains("topsecret"));
    }

    #[test]
    fn connection_badge_is_independent_of_dictation_output() {
        let mut v = View::default();
        v.ai_polish.provider = AiProvider::OpenAiCompat;
        v.ai_polish.enabled = false;
        v.translation_enabled = true;
        assert_eq!(ai_header_badge(0, &v).0, "Shared API");
        v.ai_polish.provider = AiProvider::Ollama;
        assert_eq!(ai_header_badge(0, &v).0, "Ollama");
    }

    #[test]
    fn translation_header_badge_never_shows_misleading_off_100_offline() {
        let mut v = View::default();
        let (lbl_off, tone_off) = ai_header_badge(1, &v);
        assert!(!lbl_off.contains("100% Offline"));
        assert!(lbl_off.contains("Next:"));
        assert_eq!(tone_off, BadgeTone::Neutral);

        let (lbl_dict, tone_dict) = format_translation_badge(
            true,
            Some(("DICT", "Dictation", false)),
            "DICT",
            None,
        );
        assert_eq!(lbl_dict, "Next: DICT · Dictation");
        assert_eq!(tone_dict, BadgeTone::Ready);

        let (lbl_prof, tone_prof) = format_translation_badge(
            true,
            Some(("PRO", "Professional", true)),
            "PRO",
            Some("Professional"),
        );
        assert_eq!(lbl_prof, "Next: PRO · Professional");
        assert_eq!(tone_prof, BadgeTone::Listening);

        v.translation_enabled = true;
        let (lbl_fallback, _) = ai_header_badge(1, &v);
        assert!(!lbl_fallback.contains("100% Offline"));
        assert!(lbl_fallback.contains("Dictation"));
    }

    #[test]
    fn saved_profile_index_resolves_by_stable_id_across_draft_reorders() {
        let saved = TranslationConfig::default();
        let mut draft = saved.clone();
        draft.move_profile(1, -1); // Professional moved from 1 -> 0
        assert_eq!(draft_index_for_saved(&saved, &draft, 1), Some(0));
        assert_eq!(draft_index_for_saved(&saved, &draft, 0), Some(1));
        draft.profiles.remove(1);
        assert_eq!(draft_index_for_saved(&saved, &draft, 0), None);
        assert_eq!(draft_index_for_saved(&saved, &draft, usize::MAX), None);

        let mut reordered = saved.clone();
        reordered.active_id = Some("professional".into());
        assert!(configs_equal_ignoring_active(&saved, &reordered));
        reordered.enabled = true;
        assert!(!configs_equal_ignoring_active(&saved, &reordered));
    }

    #[test]
    fn five_top_tabs_and_legacy_deep_links_route_accurately() {
        assert_eq!(TOP_TABS, &["Home", "Writing", "Translate", "History", "Settings"]);
        assert_eq!(TAB_HOME, 0);
        assert_eq!(TAB_WRITING, 1);
        assert_eq!(TAB_TRANSLATE, 2);
        assert_eq!(TAB_HISTORY, 3);
        assert_eq!(TAB_SETTINGS, 4);

        assert_eq!(resolve_open_tab(TAB_HOME), NavDestination::tab(TAB_HOME));
        assert_eq!(resolve_open_tab(TAB_WRITING), NavDestination::tab(TAB_WRITING));
        assert_eq!(resolve_open_tab(TAB_TRANSLATE), NavDestination::tab(TAB_TRANSLATE));
        assert_eq!(
            resolve_open_tab(TAB_HISTORY),
            NavDestination {
                tab: TAB_HISTORY,
                writing_subtab: None,
                history_subtab: Some(HISTORY_SUB_LIST),
                settings_subtab: None,
            }
        );
        assert_eq!(
            resolve_open_tab(TAB_SETTINGS),
            NavDestination {
                tab: TAB_SETTINGS,
                writing_subtab: None,
                history_subtab: None,
                settings_subtab: Some(SETTINGS_SUB_GENERAL),
            }
        );
        assert_eq!(
            resolve_open_tab(TAB_LANGUAGES),
            NavDestination {
                tab: TAB_SETTINGS,
                writing_subtab: None,
                history_subtab: None,
                settings_subtab: Some(SETTINGS_SUB_LANGUAGES),
            }
        );
        assert_eq!(
            resolve_open_tab(TAB_AI),
            NavDestination {
                tab: TAB_SETTINGS,
                writing_subtab: None,
                history_subtab: None,
                settings_subtab: Some(SETTINGS_SUB_AI_CONN),
            }
        );
        assert_eq!(resolve_open_tab(999), NavDestination::tab(TAB_SETTINGS));

        // Legacy `open_ai_subtab(tx, 0 provider / 1 Translate / 2 diagnostics)`
        assert_eq!(
            resolve_ai_subtab(0),
            NavDestination {
                tab: TAB_SETTINGS,
                writing_subtab: None,
                history_subtab: None,
                settings_subtab: Some(SETTINGS_SUB_AI_CONN),
            }
        );
        assert_eq!(resolve_ai_subtab(1), NavDestination::tab(TAB_TRANSLATE));
        assert_eq!(
            resolve_ai_subtab(2),
            NavDestination {
                tab: TAB_SETTINGS,
                writing_subtab: None,
                history_subtab: None,
                settings_subtab: Some(SETTINGS_SUB_AI_DIAG),
            }
        );
        assert_eq!(
            resolve_ai_subtab(99),
            NavDestination {
                tab: TAB_SETTINGS,
                writing_subtab: None,
                history_subtab: None,
                settings_subtab: Some(SETTINGS_SUB_AI_CONN),
            }
        );
    }

    #[test]
    fn single_segmented_ai_polish_control_preserves_provider_fields() {
        let mut cfg = AiPolishConfig {
            provider: AiProvider::OpenAiCompat,
            endpoint: "https://api.example.org/v1".into(),
            model: "gpt-4o-mini".into(),
            api_key_env: "MY_KEY".into(),
            timeout_secs: 12,
            ..Default::default()
        };
        assert_eq!(cfg.mode_index(), 0);
        assert_eq!(ai_polish_mode_label(cfg.mode_index()), "Off");

        cfg.set_mode_index(1);
        assert!(cfg.enabled && cfg.normal_only);
        assert_eq!(cfg.mode_index(), 1);
        assert_eq!(ai_polish_mode_label(cfg.mode_index()), "Normal");

        cfg.set_mode_index(2);
        assert!(cfg.enabled && !cfg.normal_only && !cfg.enhance_clean);
        assert_eq!(cfg.mode_index(), 2);
        assert_eq!(ai_polish_mode_label(cfg.mode_index()), "Formal only");

        cfg.set_mode_index(3);
        assert!(cfg.enabled && !cfg.normal_only && cfg.enhance_clean);
        assert_eq!(cfg.mode_index(), 3);
        assert_eq!(ai_polish_mode_label(cfg.mode_index()), "Clean + Formal");

        cfg.set_mode_index(0);
        assert!(!cfg.enabled);
        assert_eq!(cfg.mode_index(), 0);

        assert_eq!(cfg.provider, AiProvider::OpenAiCompat);
        assert_eq!(cfg.endpoint, "https://api.example.org/v1");
        assert_eq!(cfg.model, "gpt-4o-mini");
        assert_eq!(cfg.api_key_env, "MY_KEY");
        assert_eq!(cfg.timeout_secs, 12);
    }

    #[test]
    fn ai_connection_form_preserves_normal_only_and_mode_fields() {
        let mut saved = AiPolishConfig {
            provider: AiProvider::OpenAiCompat,
            endpoint: "https://api.example.org/v1".into(),
            model: "gpt-4o-mini".into(),
            api_key_env: "MY_KEY".into(),
            timeout_secs: 10,
            ..Default::default()
        };
        saved.set_mode_index(1);
        assert!(saved.normal_only);

        let draft = build_ai_connection_draft(
            &saved,
            AiProvider::OpenAiCompat,
            " https://api.example.org/v1 ",
            " gpt-4.1-mini ",
            " MY_KEY ",
            " 15 ",
        )
        .unwrap();
        assert_eq!(draft.mode_index(), 1);
        assert!(draft.enabled && draft.normal_only);
        assert_eq!(draft.model, "gpt-4.1-mini");
        assert_eq!(draft.api_key_env, "MY_KEY");
        assert_eq!(draft.timeout_secs, 15);

        // Changing endpoint clears an inherited env var while still keeping normal_only.
        let switched = build_ai_connection_draft(
            &saved,
            AiProvider::Ollama,
            "http://127.0.0.1:11434/v1",
            "qwen2.5:3b",
            "MY_KEY",
            "",
        )
        .unwrap();
        assert_eq!(switched.mode_index(), 1);
        assert!(switched.normal_only);
        assert!(switched.api_key_env.is_empty());
        assert_eq!(switched.timeout_secs, 10);
    }

    #[test]
    fn ai_polish_help_and_scope_warn_when_mode_matches_zero_apps() {
        let mut cfg = AiPolishConfig {
            model: "gpt-4o-mini".into(),
            ..Default::default()
        };
        let all_clean = polish::StyleMap::default();

        // Off
        let (msg, warn) = ai_polish_help_summary(&cfg, &all_clean);
        assert!(!warn);
        assert!(msg.contains("Off"));

        // Normal with Clean apps: conservative ASR/punctuation/spacing, preserves tone/wording/repetitions
        cfg.set_mode_index(1);
        let (msg, warn) = ai_polish_help_summary(&cfg, &all_clean);
        assert!(!warn);
        assert!(msg.contains("Normal"));
        assert!(msg.contains("repetitions"));
        assert!(msg.contains("Formal and As spoken stay offline"));

        // Formal only with all Clean: specific zero-matching-apps help
        cfg.set_mode_index(2);
        let (msg, warn) = ai_polish_help_summary(&cfg, &all_clean);
        assert!(warn);
        assert!(msg.contains("no app is set to Formal"));
        assert_eq!(ai_polish_zero_match_tag(&cfg, &all_clean), Some("no Formal apps"));

        // Normal with zero Clean apps (all Formal)
        let mut all_formal = polish::StyleMap::default();
        for &cat in AppCategory::ALL {
            all_formal.set(cat, WritingStyle::Formal);
        }
        cfg.set_mode_index(1);
        let (msg, warn) = ai_polish_help_summary(&cfg, &all_formal);
        assert!(warn);
        assert!(msg.contains("no app is set to Clean"));
        assert_eq!(ai_polish_zero_match_tag(&cfg, &all_formal), Some("no Clean apps"));

        // Clean + Formal with all As spoken
        let mut all_spoken = polish::StyleMap::default();
        for &cat in AppCategory::ALL {
            all_spoken.set(cat, WritingStyle::AsSpoken);
        }
        cfg.set_mode_index(3);
        let (msg, warn) = ai_polish_help_summary(&cfg, &all_spoken);
        assert!(warn);
        assert!(msg.contains("all apps are set to As spoken"));
        assert_eq!(ai_polish_zero_match_tag(&cfg, &all_spoken), Some("no matching apps"));

        // Clean + Formal with Clean apps distinguishes legacy full polish
        let (msg, warn) = ai_polish_help_summary(&cfg, &all_clean);
        assert!(!warn);
        assert!(msg.contains("Clean + Formal"));
        assert!(msg.contains("phrasing"));

        // Missing model warns when apps match
        cfg.model.clear();
        cfg.set_mode_index(1);
        let (msg, warn) = ai_polish_help_summary(&cfg, &all_clean);
        assert!(warn);
        assert!(msg.contains("Settings → AI Connection"));

        // Scope summary reflects 4 modes and zero-match hint
        let mut v = View::default();
        v.ai_polish.model = "gpt-4o-mini".into();
        v.ai_polish.set_mode_index(2);
        assert!(ai_scope_summary(&v).contains("Formal only (no Formal apps)"));
        v.ai_polish.set_mode_index(1);
        assert!(ai_scope_summary(&v).contains("AI Polish (Writing): Normal ·"));
    }

    #[test]
    fn home_writing_summary_handles_per_app_styles_latinize_and_four_modes() {
        let mut v = View::default();
        v.latinize_english_terms = true;
        assert_eq!(
            home_writing_line(&v),
            "Style: Clean · English → Latin: On · AI Polish: Off"
        );

        // Disabled Latinize must never be mislabeled "Persian".
        v.latinize_english_terms = false;
        let line = home_writing_line(&v);
        assert!(!line.contains("Persian"));
        assert!(line.contains("English → Latin: Off"));

        // Varied styles across categories show "Per app".
        v.styles.set(AppCategory::Email, WritingStyle::Formal);
        v.ai_polish.set_mode_index(1);
        assert_eq!(
            home_writing_line(&v),
            "Style: Per app · English → Latin: Off · AI Polish: Normal"
        );

        v.ai_polish.set_mode_index(2);
        assert!(home_writing_line(&v).ends_with("AI Polish: Formal only"));
        v.ai_polish.set_mode_index(3);
        assert!(home_writing_line(&v).ends_with("AI Polish: Clean + Formal"));
    }

    #[test]
    fn formatting_comparison_is_rtl_and_shows_realistic_normal_example() {
        for mode in 0..4 {
            let text = formatting_comparison_text(mode, true);
            assert!(polish::is_rtl(&text), "mode {mode} should right-align as RTL");
            assert!(text.contains("کدو"), "mode {mode} should show raw ASR error");
        }
        let normal = formatting_comparison_text(1, true);
        assert!(normal.contains("خب خب، می‌تونیم کد رو روی GitHub بذاریم؟"));
        assert!(normal.contains("آفلاین"));
        let legacy = formatting_comparison_text(3, true);
        assert!(!legacy.contains("خب خب،"));
        assert!(!formatting_comparison_text(1, false).contains("GitHub"));
        assert!(legacy.contains("آیا می‌توانیم"));
    }

    #[test]
    fn ai_polish_weighted_segments_keep_all_four_choices_untruncated() {
        let total_w = 380.0; // ex_w (412) - 32
        let spans = segment_spans(total_w, 3.0, &AI_POLISH_MODE_WEIGHTS);
        assert_eq!(spans.len(), 4);
        assert!(spans[0].1 >= 48.0, "Off width: {}", spans[0].1);
        assert!(spans[1].1 >= 70.0, "Normal width: {}", spans[1].1);
        assert!(spans[2].1 >= 100.0, "Formal only width: {}", spans[2].1);
        assert!(spans[3].1 >= 120.0, "Clean + Formal width: {}", spans[3].1);
        for (i, &(x, w)) in spans.iter().enumerate() {
            assert_eq!(segment_index_at_x(x + w * 0.5, total_w, 3.0, &AI_POLISH_MODE_WEIGHTS), i);
        }
    }

    #[test]
    fn home_next_dictation_and_first_run_guidance_match_view_state() {
        let mut v = View::default();
        let (badge, title, detail, tone) = active_voice_output_summary(&v);
        assert_eq!((badge.as_str(), title.as_str(), tone), ("DICT", "Dictation", BadgeChipTone::Available));
        assert!(detail.contains("On device"));

        v.voice_outputs = vec![
            translation::OutputRow {
                index: None,
                badge: "DICT".into(),
                name: "Dictation".into(),
                detail: "Same language · On device".into(),
                active: false,
                request: None,
            },
            translation::OutputRow {
                index: Some(0),
                badge: "PRO".into(),
                name: "Professional".into(),
                detail: "English · Sends text to api.openai.com".into(),
                active: true,
                request: None,
            },
        ];
        let (badge, title, detail, tone) = active_voice_output_summary(&v);
        assert_eq!(badge, "PRO");
        assert_eq!(title, "Professional");
        assert_eq!(detail, "English · Sends text to api.openai.com");
        assert_eq!(tone, BadgeChipTone::Active);

        // First-run banner appears only while `!onboarding_done` and permissions are ready.
        assert!(home_onboarding_copy(true, "Fn", false).is_none());
        assert!(home_onboarding_copy(true, "Fn", true).is_none());
        assert!(home_onboarding_copy(false, "Fn", true).is_none());
        let (ready_title, ready_body, ready_cta) = home_onboarding_copy(false, "Fn", false).unwrap();
        assert!(ready_title.contains("first dictation"));
        assert!(ready_body.contains("Fn"));
        assert_eq!(ready_cta, "Start dictating");

        let mut first_run = View {
            chord: "Ctrl+Opt+D".into(),
            device: Some("USB Mic".into()),
            onboarding_done: false,
            ..View::default()
        };
        assert!(matches!(
            finish_onboarding_cmd(&first_run),
            Some(Cmd::SetShortcutAndDevice { chord, device })
                if chord == "ctrl+opt+d" && device.as_deref() == Some("USB Mic")
        ));
        first_run.permission_note = Some("Grant Accessibility".into());
        assert!(finish_onboarding_cmd(&first_run).is_none());
        first_run.permission_note = None;
        first_run.onboarding_done = true;
        assert!(finish_onboarding_cmd(&first_run).is_none());
    }

    fn test_history_entry(id: u64, text: &str, ok: bool) -> HistoryEntry {
        let mut entry: HistoryEntry = serde_json::from_str(&format!(
            r#"{{"id":{id},"ts":1700000000,"app_name":"Notes","lang":"en","final_text":"","words":2,"spoke_s":1.0,"wrote_ms":10.0,"ok":true}}"#
        ))
        .expect("valid sample history entry");
        entry.category = AppCategory::Notes;
        entry.style = WritingStyle::Clean;
        entry.final_text = text.to_owned();
        entry.ok = ok;
        entry
    }

    #[test]
    fn recent_entries_copy_by_stable_id_and_mark_not_typed() {
        let older = Arc::new(test_history_entry(10, "older text", false));
        let newest = Arc::new(test_history_entry(11, "newest text", true));
        assert!(recent_entry_meta(&older).ends_with(" · Not typed"));
        assert!(!recent_entry_meta(&newest).contains("Not typed"));

        let mut v = View::default();
        v.history = Arc::new(vec![older, newest, Arc::new(test_history_entry(12, "even newer", true))]);
        assert_eq!(recent_entry_text(&v, 10), Some("older text"));
        assert_eq!(recent_entry_text(&v, 999), None);
    }

    #[test]
    fn clear_history_confirmation_is_two_step_and_updates_header() {
        let mut confirming = false;
        assert_eq!(clear_history_button_title(confirming), "Clear History");
        assert!(!step_clear_history_confirm(&mut confirming));
        assert!(confirming);
        assert_eq!(clear_history_button_title(confirming), "Confirm Clear");
        let (warn, danger) = history_header_summary(2, 2, true, 0, confirming);
        assert!(danger && warn.contains("Confirm Clear"));
        assert!(step_clear_history_confirm(&mut confirming));
        assert!(!confirming);
        let (normal, danger) = history_header_summary(2, 2, true, 0, confirming);
        assert!(!danger && normal.contains("2 entries"));
    }

    #[test]
    fn history_policy_preserves_raw_preference_when_saving_is_off() {
        assert!(matches!(
            history_policy_command(SwitchAction::HistoryPersist, false, false, true, 30),
            Some(Cmd::SetHistoryPolicy { enabled: false, store_raw: true, retention_days: 30 })
        ));
        assert!(history_policy_command(SwitchAction::HistoryRaw, false, false, true, 30).is_none());
        assert!(matches!(
            history_policy_command(SwitchAction::HistoryPersist, true, true, true, 30),
            Some(Cmd::SetHistoryPolicy { enabled: true, store_raw: true, retention_days: 30 })
        ));
        assert!(matches!(
            history_policy_command(SwitchAction::HistoryRaw, false, true, false, 30),
            Some(Cmd::SetHistoryPolicy { enabled: true, store_raw: false, retention_days: 30 })
        ));
    }

    #[test]
    fn history_search_unicode_casefold_lang_empty_detail_note_and_stats_note() {
        let mut sample = test_history_entry(42, "Grüße aus der Straße и Привет", false);
        sample.app_name = "ÜberMail".into();
        sample.category = AppCategory::Email;
        sample.lang = "Deutsch".into();
        sample.style = WritingStyle::Formal;
        sample.raw_text = Some("raw spoken".into());
        sample.words = 5;
        sample.note = "Copied to clipboard instead".into();
        assert!(history_entry_matches(&sample, &casefold("GRÜSSE")));
        assert!(history_entry_matches(&sample, &casefold("STRASSE")));
        assert!(history_entry_matches(&sample, &casefold("привет")));
        assert!(history_entry_matches(&sample, &casefold("übermail")));
        assert!(history_entry_matches(&sample, &casefold("DEUTSCH")));
        assert!(!history_entry_matches(&sample, &casefold("nonexistent")));

        // Detail note retains both delivery/fallback note and raw text.
        assert_eq!(history_detail_note(&sample), "Copied to clipboard instead\nRaw: raw spoken");
        let mut only_raw = sample.clone();
        only_raw.note.clear();
        assert_eq!(history_detail_note(&only_raw), "Raw: raw spoken");
        let mut only_note = sample.clone();
        only_note.raw_text = None;
        assert_eq!(history_detail_note(&only_note), "Copied to clipboard instead");

        // Filtered empty state never misreports saving-off when filters hide entries.
        assert_eq!(history_empty_message(3, true, false), "No matching dictations.");
        assert_eq!(history_empty_message(0, true, false), "No matching dictations.");
        assert_eq!(history_empty_message(0, false, true), "No dictations yet.");
        assert!(history_empty_message(0, false, false).contains("saving is paused"));

        // Stats note avoids claiming unsupported keyboard focus and reflects paused saving accurately.
        let enabled_note = stats_note_text(true);
        let paused_note = stats_note_text(false);
        assert!(!enabled_note.contains("focus") && !paused_note.contains("focus"));
        assert!(paused_note.contains("saving is paused"));
        assert!(!paused_note.contains("memory-only"));
    }
}
