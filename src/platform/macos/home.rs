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
use std::sync::mpsc::Sender;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSBackingStoreType, NSBezierPath, NSColor, NSEvent, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSLineBreakMode, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSPopUpButton, NSScrollView, NSScrollerStyle,
    NSSecureTextField, NSTextAlignment, NSTextField, NSTrackingArea, NSTrackingAreaOptions, NSView,
    NSWindow, NSWindowDelegate, NSWindowStyleMask, NSWindowTitleVisibility, NSWritingDirection,
};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};

use crate::ai_polish::{AI_PRESETS, AiPolishConfig, AiProvider};
use crate::app::{Cmd, Event, SmartRule, View};
use crate::config::{DeliveryMode, ThemeMode};
use crate::history::{self, HistoryEntry, WeeklyStats};
use crate::langs;
use crate::polish::{self, AppCategory, VOCAB_PACKS, WritingStyle};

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
    "AI Polish",
    "Languages",
    "Settings",
];

const TAB_HISTORY: usize = 1;
const TAB_AI_POLISH: usize = 3;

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

struct CanvasIvars;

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
    }
);

impl CanvasView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(CanvasIvars);
        unsafe { msg_send![super(this), initWithFrame: frame] }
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
            rgba(0.071, 0.098, 0.145, 1.0).setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 8.0, 8.0).fill();

            const BARS: [f64; 5] = [5.0, 11.0, 16.0, 10.0, 6.0];
            let bw = 2.4;
            let gap = 2.0;
            let total = 5.0 * bw + 4.0 * gap;
            let sx = (b.size.width - total) * 0.5;
            let cy = b.size.height * 0.5;
            for (i, h) in BARS.iter().enumerate() {
                if i == 2 {
                    rgba(0.176, 0.831, 0.749, 1.0).setFill();
                } else {
                    rgba(0.94, 0.97, 0.99, 0.92).setFill();
                }
                let x = sx + i as f64 * (bw + gap);
                let r = NSRect::new(NSPoint::new(x, cy - h * 0.5), NSSize::new(bw, *h));
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, 1.2, 1.2).fill();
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

struct TopNavItemIvars {
    idx: usize,
    title: &'static str,
    selected: Cell<bool>,
    hovered: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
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
            let color = if sel {
                &p.text_primary
            } else if hov {
                &p.text_primary
            } else {
                &p.text_secondary
            };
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
            let idx = self.ivars().idx;
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    state.target.ivars().tab.set(idx);
                    apply_tab(state, idx);
                }
            });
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
        v
    }

    fn set_selected(&self, selected: bool) {
        if self.ivars().selected.replace(selected) != selected {
            self.setNeedsDisplay(true);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BadgeTone {
    Ready,
    Listening,
    Warning,
    Neutral,
}

struct StatusBadgeIvars {
    text: RefCell<String>,
    tone: Cell<BadgeTone>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = StatusBadgeIvars]
    struct StatusBadgeView;

    impl StatusBadgeView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            let tone = self.ivars().tone.get();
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
                BadgeTone::Warning => (
                    &p.warn_dot,
                    &p.warn_text,
                    p.warn_dot.colorWithAlphaComponent(if p.dark { 0.16 } else { 0.11 }),
                ),
                BadgeTone::Neutral => (&p.text_tertiary, &p.text_secondary, p.surface_inset.clone()),
            };
            let rad = b.size.height * 0.5;
            fill_col.setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, rad, rad).fill();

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
                    NSSize::new((b.size.width - 30.0).max(20.0), 16.0),
                ),
                &font,
                text_col,
                NSTextAlignment::Left,
                false,
                true,
            );
        }
    }
);

impl StatusBadgeView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(StatusBadgeIvars {
            text: RefCell::new(String::from("Ready · Auto")),
            tone: Cell::new(BadgeTone::Ready),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn update(&self, text: String, tone: BadgeTone) {
        *self.ivars().text.borrow_mut() = text;
        self.ivars().tone.set(tone);
        self.setNeedsDisplay(true);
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
    ClearAiKey,
    AddVocab,
    RemoveVocab(usize),
    AddSnippet,
    RemoveSnippet(usize),
    DownloadPack(usize),
    RemovePack(usize),
    CheckUpdates,
    CopyRecent(usize),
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
    #[unsafe(super(NSView))]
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
        fn mouse_up(&self, _event: &NSEvent) {
            let was_pressed = self.ivars().pressed.replace(false);
            let is_hov = self.ivars().hovered.get();
            self.setNeedsDisplay(true);
            if was_pressed && is_hov && self.ivars().enabled.get() {
                dispatch_pill_action(self.ivars().action);
            }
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
        v
    }

    fn set_title(&self, title: &str) {
        *self.ivars().title.borrow_mut() = title.to_owned();
        self.setNeedsDisplay(true);
    }

    fn set_enabled(&self, enabled: bool) {
        if self.ivars().enabled.replace(enabled) != enabled {
            self.setNeedsDisplay(true);
        }
    }
}

#[derive(Clone, Copy)]
enum SegAction {
    QuickStyle,
    SmartSubtab,
    CategoryStyle(usize),
    HistoryFilter,
}

struct SegmentedPillIvars {
    labels: Vec<&'static str>,
    selected: Cell<usize>,
    action: SegAction,
}

define_class!(
    #[unsafe(super(NSView))]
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
            self.ivars().selected.set(idx);
            self.setNeedsDisplay(true);
            dispatch_seg_action(self.ivars().action, idx);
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
            labels,
            selected: Cell::new(initial),
            action,
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn set_selected(&self, idx: usize) {
        if self.ivars().selected.replace(idx) != idx {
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
}

struct ToggleSwitchIvars {
    on: Cell<bool>,
    enabled: Cell<bool>,
    hovered: Cell<bool>,
    action: SwitchAction,
}

define_class!(
    #[unsafe(super(NSView))]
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
            if !self.ivars().enabled.get() {
                return;
            }
            let next = !self.ivars().on.get();
            self.ivars().on.set(next);
            self.setNeedsDisplay(true);
            dispatch_switch_action(self.ivars().action, next);
        }
    }
);

impl ToggleSwitchView {
    fn new(mtm: MainThreadMarker, x: f64, y: f64, action: SwitchAction) -> Retained<Self> {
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
        v
    }

    fn is_on(&self) -> bool {
        self.ivars().on.get()
    }

    fn set_on(&self, on: bool) {
        if self.ivars().on.replace(on) != on {
            self.setNeedsDisplay(true);
        }
    }

    fn set_enabled(&self, enabled: bool) {
        if self.ivars().enabled.replace(enabled) != enabled {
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
    #[unsafe(super(NSView))]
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
            let id = self.ivars().entry_id;
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    state.target.ivars().selected_history_id.set(Some(id));
                    for row in state.target.ivars().history_row_views.borrow().iter() {
                        let is_sel = row.ivars().entry_id == id;
                        if row.ivars().selected.replace(is_sel) != is_sel {
                            row.setNeedsDisplay(true);
                        }
                    }
                    refresh_history_detail(state);
                }
            });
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
        v
    }
}

struct BarsIvars {
    counts: RefCell<[usize; 7]>,
    labels: RefCell<[String; 7]>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = BarsIvars]
    struct WeeklyBarsView;

    impl WeeklyBarsView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let p = palette(is_dark_view(self));
            let counts = *self.ivars().counts.borrow();
            let labels = self.ivars().labels.borrow();
            let max_val = counts.iter().copied().max().unwrap_or(0).max(1) as f64;

            let bar_w = 22.0;
            let gap = ((b.size.width - 8.0 - 7.0 * bar_w) / 6.0).clamp(6.0, 16.0);
            let max_h = (b.size.height - 22.0).max(10.0);

            for i in 0..7 {
                let x = 4.0 + i as f64 * (bar_w + gap);
                let frac = (counts[i] as f64 / max_val).clamp(0.0, 1.0);
                let h = (5.0 + frac * (max_h - 5.0)).clamp(5.0, max_h);
                let color = if i == 6 {
                    p.accent_fill.clone()
                } else {
                    p.text_tertiary.colorWithAlphaComponent(0.32)
                };
                color.setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                    NSRect::new(NSPoint::new(x, 18.0), NSSize::new(bar_w, h)),
                    4.5,
                    4.5,
                )
                .fill();

                let lbl = labels[i].as_str();
                let font = if i == 6 {
                    NSFont::systemFontOfSize_weight(10.5, 0.3)
                } else {
                    NSFont::systemFontOfSize(10.5)
                };
                draw_text(
                    lbl,
                    NSRect::new(NSPoint::new(x, 2.0), NSSize::new(bar_w, 14.0)),
                    &font,
                    if i == 6 { &p.accent_text } else { &p.text_secondary },
                    NSTextAlignment::Center,
                    false,
                    false,
                );
            }
        }
    }
);

impl WeeklyBarsView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(BarsIvars {
            counts: RefCell::new([0; 7]),
            labels: RefCell::new(std::array::from_fn(|_| String::from("·"))),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn update(&self, stats: &WeeklyStats) {
        *self.ivars().counts.borrow_mut() = stats.daily_words;
        *self.ivars().labels.borrow_mut() = stats.daily_labels.clone();
        self.setNeedsDisplay(true);
    }
}

// ---------------------------------------------------------------------------
// Action Dispatchers & Delegate
// ---------------------------------------------------------------------------

struct HomeTargetIvars {
    tx: Sender<Event>,
    tab: Cell<usize>,
    smart_subtab: Cell<usize>,
    hist_category: Cell<usize>,
    selected_history_id: Cell<Option<u64>>,
    filtered_history: RefCell<Vec<HistoryEntry>>,
    history_row_views: RefCell<Vec<Retained<HistoryRowView>>>,
    ai_fields_loaded: Cell<bool>,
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
        #[unsafe(method(onHistorySearch:))]
        fn on_history_search(&self, _sender: Option<&AnyObject>) {
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    LAST_VIEW.with(|v| rebuild_history_list(state, &v.borrow()));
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
    }
);

impl HomeTarget {
    fn new(mtm: MainThreadMarker, tx: Sender<Event>) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(HomeTargetIvars {
            tx,
            tab: Cell::new(0),
            smart_subtab: Cell::new(0),
            hist_category: Cell::new(0),
            selected_history_id: Cell::new(None),
            filtered_history: RefCell::new(Vec::new()),
            history_row_views: RefCell::new(Vec::new()),
            ai_fields_loaded: Cell::new(false),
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
            PillAction::OpenSettings => {
                let _ = tx.send(Event::Cmd(Cmd::OpenSettings));
            }
            PillAction::RecheckPermissions => {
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
                s.target.ivars().tab.set(TAB_AI_POLISH);
                apply_tab(s, TAB_AI_POLISH);
            }
            PillAction::ClearHistory => {
                s.target.ivars().selected_history_id.set(None);
                let _ = tx.send(Event::Cmd(Cmd::ClearHistory));
            }
            PillAction::CopySelectedHistory => {
                if let Some(id) = s.target.ivars().selected_history_id.get() {
                    let list = s.target.ivars().filtered_history.borrow();
                    if let Some(e) = list.iter().find(|x| x.id == id) {
                        let _ = tx.send(Event::Cmd(Cmd::CopyText(e.final_text.clone())));
                    }
                }
            }
            PillAction::DeleteSelectedHistory => {
                if let Some(id) = s.target.ivars().selected_history_id.get() {
                    s.target.ivars().selected_history_id.set(None);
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
                let cfg = read_ai_form(s);
                let draft = s.ai_key_field.stringValue().to_string();
                let draft_api_key = if draft.trim().is_empty() { None } else { Some(draft) };
                let _ = tx.send(Event::Cmd(Cmd::TestAiPolish {
                    config: Box::new(cfg),
                    draft_api_key,
                }));
            }
            PillAction::SaveAi => {
                let cfg = read_ai_form(s);
                let draft = s.ai_key_field.stringValue().to_string();
                let api_key_update = if draft.trim().is_empty() {
                    None
                } else {
                    s.ai_key_field.setStringValue(&NSString::from_str(""));
                    Some(draft)
                };
                let _ = tx.send(Event::Cmd(Cmd::SaveAiPolish {
                    config: Box::new(cfg),
                    api_key_update,
                    clear_api_key: false,
                }));
            }
            PillAction::ClearAiKey => {
                s.ai_key_field.setStringValue(&NSString::from_str(""));
                let cfg = read_ai_form(s);
                let _ = tx.send(Event::Cmd(Cmd::SaveAiPolish {
                    config: Box::new(cfg),
                    api_key_update: None,
                    clear_api_key: true,
                }));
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
                let _ = tx.send(Event::Cmd(Cmd::RemoveVocab(idx)));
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
                let _ = tx.send(Event::Cmd(Cmd::RemoveSnippet(idx)));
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
            PillAction::CopyRecent(idx) => {
                LAST_VIEW.with(|v| {
                    let view = v.borrow();
                    if let Some(entry) = view.history.iter().rev().nth(idx) {
                        let _ = tx.send(Event::Cmd(Cmd::CopyText(entry.final_text.clone())));
                    }
                });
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
                LAST_VIEW.with(|v| rebuild_history_list(s, &v.borrow()));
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
            SwitchAction::AiEnable | SwitchAction::AiClean => {
                let cfg = read_ai_form(s);
                let _ = tx.send(Event::Cmd(Cmd::SaveAiPolish {
                    config: Box::new(cfg),
                    api_key_update: None,
                    clear_api_key: false,
                }));
            }
            SwitchAction::VocabPack(idx) => {
                if let Some(pack) = VOCAB_PACKS.get(idx) {
                    let _ = tx.send(Event::Cmd(Cmd::ToggleVocabPack(pack.id.to_owned())));
                }
            }
        }
    });
}

fn read_ai_form(s: &HomeState) -> AiPolishConfig {
    let enabled = s.ai_enable_sw.is_on();
    let enhance_clean = s.ai_clean_sw.is_on();
    let provider = if s.ai_provider_pop.indexOfSelectedItem() == 1 {
        AiProvider::Ollama
    } else {
        AiProvider::OpenAiCompat
    };
    let endpoint = s.ai_endpoint_field.stringValue().to_string().trim().to_owned();
    let model = s.ai_model_field.stringValue().to_string().trim().to_owned();
    let api_key_env = s.ai_env_field.stringValue().to_string().trim().to_owned();
    let mut draft = AiPolishConfig { enabled, provider, endpoint, model, api_key_env, enhance_clean };
    LAST_VIEW.with(|view| draft.discard_inherited_env(&view.borrow().ai_polish));
    if draft.api_key_env.is_empty() {
        s.ai_env_field.setStringValue(&NSString::from_str(""));
    }
    draft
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
    hist_enable_sw: Retained<ToggleSwitchView>,
    hist_raw_sw: Retained<ToggleSwitchView>,
    hist_search_field: Retained<NSTextField>,
    hist_scroll: Retained<NSScrollView>,
    hist_detail_meta: Retained<NSTextField>,
    hist_detail_text: Retained<NSTextField>,
    hist_detail_note: Retained<NSTextField>,

    // Smart Text subpanes
    smart_subpanes: Vec<Retained<FlippedView>>,
    style_segs: Vec<Retained<SegmentedPillView>>,
    styles_ai_summary: Retained<NSTextField>,
    latinize_sw: Retained<ToggleSwitchView>,
    pack_sws: Vec<Retained<ToggleSwitchView>>,
    vocab_from_field: Retained<NSTextField>,
    vocab_to_field: Retained<NSTextField>,
    vocab_scroll: Retained<NSScrollView>,
    snip_trigger_field: Retained<NSTextField>,
    snip_expand_field: Retained<NSTextField>,
    snip_scroll: Retained<NSScrollView>,

    // AI Polish pane
    ai_status_badge: Retained<StatusBadgeView>,
    ai_enable_sw: Retained<ToggleSwitchView>,
    ai_clean_sw: Retained<ToggleSwitchView>,
    ai_provider_pop: Retained<NSPopUpButton>,
    ai_endpoint_field: Retained<NSTextField>,
    ai_model_field: Retained<NSTextField>,
    ai_key_field: Retained<NSSecureTextField>,
    ai_key_badge: Retained<NSTextField>,
    ai_clear_key_btn: Retained<PillButtonView>,
    ai_env_field: Retained<NSTextField>,
    ai_test_lbl: Retained<NSTextField>,

    // Languages pane
    lang_mode_pop: Retained<NSPopUpButton>,
    pack_rows: Vec<PackRowWidgets>,

    // Settings pane
    set_chord_lbl: Retained<NSTextField>,
    set_hands_free_sw: Retained<ToggleSwitchView>,
    set_delivery_pop: Retained<NSPopUpButton>,
    set_sound_sw: Retained<ToggleSwitchView>,
    set_theme_pop: Retained<NSPopUpButton>,
    set_live_sw: Retained<ToggleSwitchView>,
    set_autostart_sw: Retained<ToggleSwitchView>,
    set_update_lbl: Retained<NSTextField>,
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
    let sw = ToggleSwitchView::new(mtm, x + w - 36.0, y, action);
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
        let nav_start_x = 210.0;
        let nav_w = 88.0;
        let nav_gap = 4.0;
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

        let status_badge = StatusBadgeView::new(
            mtm,
            NSRect::new(NSPoint::new(WIN_W - 184.0, 16.0), NSSize::new(166.0, 26.0)),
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
        activity_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(180.0, 18.0)),
            "7-Day Activity",
            13.5,
            0.3,
            &primary,
        ));
        let weekly_bars = WeeklyBarsView::new(
            mtm,
            NSRect::new(NSPoint::new(12.0, 42.0), NSSize::new(240.0, 114.0)),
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
        let hist_detail_text = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 62.0), NSSize::new(det_w - 32.0, body_h - 170.0)),
            "",
            14.5,
            0.0,
            &primary,
        );
        hist_detail_text.setMaximumNumberOfLines(0);
        hist_detail_text.setSelectable(true);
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
        detail_card.addSubview(&hist_detail_text);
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
            "Walkie detects the active app category automatically. Clean works 100% offline; Formal uses optional AI Polish when enabled.",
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
            "Currently Off (100% offline). Connect any custom OpenAI-compatible API or local Ollama.",
            11.5,
            0.0,
            &muted,
        );
        styles_ai_summary.setMaximumNumberOfLines(3);
        ai_link_card.addSubview(&styles_ai_summary);
        ai_link_card.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 80.0), NSSize::new(ex_w - 32.0, 30.0)),
            "Open AI Polish Settings →",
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
            "Convert English tech terms & proper nouns to Latin script (GitHub, GPT, Opus, Skill…)",
            SwitchAction::Latinize,
        );
        sp_vocab.addSubview(&lat_card);

        let overline_packs = make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 60.0), NSSize::new(340.0, 16.0)),
            "BUILT-IN VOCABULARY PACKS",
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
            let sw = ToggleSwitchView::new(mtm, pack_col_w - 50.0, 19.0, SwitchAction::VocabPack(i));
            card.addSubview(&sw);
            sp_vocab.addSubview(&card);
            pack_sws.push(sw);
        }

        let overline_vocab = make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 232.0), NSSize::new(360.0, 16.0)),
            "CUSTOM VOCABULARY OVERRIDES (HIGHEST PRIORITY)",
            10.5,
            0.35,
            &accent,
        );
        sp_vocab.addSubview(&overline_vocab);
        accent_labels.push(overline_vocab);
        let vocab_from_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 256.0), NSSize::new(260.0, 28.0)),
        );
        vocab_from_field.setPlaceholderString(Some(&NSString::from_str("Spoken (e.g. واکی)")));
        let vocab_to_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(268.0, 256.0), NSSize::new(pw - 368.0, 28.0)),
        );
        vocab_to_field.setPlaceholderString(Some(&NSString::from_str("Write as (e.g. Walkie)")));
        sp_vocab.addSubview(&vocab_from_field);
        sp_vocab.addSubview(&vocab_to_field);
        sp_vocab.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 90.0, 255.0), NSSize::new(90.0, 30.0)),
            "Add",
            ButtonKind::Primary,
            PillAction::AddVocab,
        ));

        let vocab_scroll = make_scroll(
            mtm,
            NSRect::new(NSPoint::new(0.0, 296.0), NSSize::new(pw, sh - 296.0)),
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
        // PANE 3: CUSTOM AI POLISH (TWO CLEAN CARDS)
        // ===================================================================
        let p_ai = FlippedView::new(mtm, pane_rect);
        p_ai.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(340.0, 28.0)),
            "Custom AI Polish",
            21.0,
            0.35,
            &primary,
        ));
        let ai_status_badge = StatusBadgeView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 196.0, 1.0), NSSize::new(196.0, 26.0)),
        );
        p_ai.addSubview(&ai_status_badge);
        p_ai.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, 32.0), NSSize::new(pw, 18.0)),
            "Optionally polish dictations using any custom OpenAI-compatible Base URL + API Key, or a local server.",
            12.0,
            0.0,
            &muted,
        ));

        // Card 1: Connection & Credentials
        let ai_conn = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 62.0), NSSize::new(pw, 332.0)),
        );
        let overline_conn = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(320.0, 16.0)),
            "CONNECTION & CREDENTIALS",
            10.5,
            0.35,
            &accent,
        );
        ai_conn.addSubview(&overline_conn);
        accent_labels.push(overline_conn);

        ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 44.0), NSSize::new(112.0, 18.0)),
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
                NSRect::new(NSPoint::new(x, 38.0), NSSize::new(preset_w, 28.0)),
                preset.label,
                ButtonKind::Quiet,
                PillAction::AiPreset(i),
            ));
        }

        ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 82.0), NSSize::new(112.0, 18.0)),
            "Connection",
            12.5,
            0.25,
            &primary,
        ));
        let ai_provider_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, 78.0), NSSize::new(pw - 144.0, 26.0)),
            false,
        );
        ai_provider_pop.addItemWithTitle(&NSString::from_str(AiProvider::OpenAiCompat.label()));
        ai_provider_pop.addItemWithTitle(&NSString::from_str(AiProvider::Ollama.label()));
        ai_conn.addSubview(&ai_provider_pop);

        ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 118.0), NSSize::new(112.0, 18.0)),
            "Base URL",
            12.5,
            0.25,
            &primary,
        ));
        let ai_endpoint_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, 114.0), NSSize::new(pw - 144.0, 26.0)),
        );
        ai_endpoint_field.setPlaceholderString(Some(&NSString::from_str(
            "https://api.openai.com/v1  or  https://your-custom-gateway.com/v1",
        )));
        ai_conn.addSubview(&ai_endpoint_field);
        ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(128.0, 144.0), NSSize::new(pw - 144.0, 15.0)),
            "Enter any OpenAI-compatible Base URL — /chat/completions is normalized automatically.",
            11.0,
            0.0,
            &muted,
        ));

        ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 172.0), NSSize::new(112.0, 18.0)),
            "Model",
            12.5,
            0.25,
            &primary,
        ));
        let ai_model_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, 168.0), NSSize::new(pw - 144.0, 26.0)),
        );
        ai_model_field.setPlaceholderString(Some(&NSString::from_str(
            "e.g. gpt-4o-mini, deepseek-chat, qwen2.5:3b, or custom model ID",
        )));
        ai_conn.addSubview(&ai_model_field);

        ai_conn.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 208.0), NSSize::new(112.0, 18.0)),
            "API Key",
            12.5,
            0.25,
            &primary,
        ));
        let ai_key_field = NSSecureTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, 204.0), NSSize::new(pw - 252.0, 26.0)),
        );
        ai_key_field.setPlaceholderString(Some(&NSString::from_str(
            "Paste API key (leave empty to keep existing saved key)",
        )));
        let ai_clear_key_btn = PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 114.0, 203.0), NSSize::new(98.0, 28.0)),
            "Clear Key",
            ButtonKind::DangerGhost,
            PillAction::ClearAiKey,
        );
        let ai_key_badge = make_label(
            mtm,
            NSRect::new(NSPoint::new(128.0, 234.0), NSSize::new(pw - 144.0, 15.0)),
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
            NSRect::new(NSPoint::new(16.0, 260.0), NSSize::new(112.0, 18.0)),
            "Env fallback",
            12.0,
            0.0,
            &muted,
        ));
        let ai_env_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, 256.0), NSSize::new(pw - 144.0, 24.0)),
        );
        ai_env_field.setPlaceholderString(Some(&NSString::from_str(
            "Optional environment variable name (e.g. OPENAI_API_KEY)",
        )));
        ai_conn.addSubview(&ai_env_field);

        ai_conn.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 290.0), NSSize::new(144.0, 30.0)),
            "Test Connection",
            ButtonKind::Quiet,
            PillAction::TestAi,
        ));
        ai_conn.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(170.0, 290.0), NSSize::new(148.0, 30.0)),
            "Save AI Settings",
            ButtonKind::Primary,
            PillAction::SaveAi,
        ));
        let ai_test_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(330.0, 290.0), NSSize::new(pw - 346.0, 32.0)),
            "Click Test Connection to verify your Base URL, model, and key.",
            11.5,
            0.0,
            &muted,
        );
        ai_test_lbl.setMaximumNumberOfLines(2);
        ai_conn.addSubview(&ai_test_lbl);
        p_ai.addSubview(&ai_conn);

        // Card 2: Behavior & Privacy
        let ai_beh = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 408.0), NSSize::new(pw, 152.0)),
        );
        ai_beh.set_hairlines(vec![88.0]);
        let ai_enable_sw = add_switch_row(
            mtm,
            &ai_beh,
            16.0,
            16.0,
            pw - 32.0,
            "Enable optional AI Polish (3.5 s cap, automatic offline Clean fallback)",
            SwitchAction::AiEnable,
        );
        let ai_clean_sw = add_switch_row(
            mtm,
            &ai_beh,
            16.0,
            52.0,
            pw - 32.0,
            "Also enhance Clean style with AI (otherwise only Formal calls AI)",
            SwitchAction::AiClean,
        );
        let priv_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 98.0), NSSize::new(pw - 32.0, 44.0)),
            "Privacy & Security: AI Polish is off by default. Your API key is stored in a dedicated owner-only (0600) local secret file outside config.json and never logged. Remote APIs enforce HTTPS + IP pinning + no redirects; Secure Event Input (passwords) is never sent.",
            11.5,
            0.0,
            &muted,
        );
        priv_lbl.setMaximumNumberOfLines(3);
        ai_beh.addSubview(&priv_lbl);
        p_ai.addSubview(&ai_beh);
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
        // PANE 5: SETTINGS (3 CLEAN GROUPED CARDS)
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

        let set_c1 = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 42.0), NSSize::new(pw, 82.0)),
        );
        let overline_s1 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(280.0, 16.0)),
            "SHORTCUT & PERMISSIONS",
            10.5,
            0.35,
            &accent,
        );
        set_c1.addSubview(&overline_s1);
        accent_labels.push(overline_s1);
        let set_chord_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 42.0), NSSize::new(420.0, 22.0)),
            "Current shortcut: Fn",
            14.5,
            0.3,
            &primary,
        );
        set_c1.addSubview(&set_chord_lbl);
        set_c1.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 246.0, 36.0), NSSize::new(230.0, 32.0)),
            "Change Shortcut & Permissions…",
            ButtonKind::Primary,
            PillAction::OpenSettings,
        ));
        p_set.addSubview(&set_c1);

        let set_c2 = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 138.0), NSSize::new(pw, 186.0)),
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
            pw - 32.0,
            "Double-tap shortcut to latch Hands-Free mode (Esc cancels)",
            SwitchAction::HandsFree,
        );
        let set_sound_sw = add_switch_row(
            mtm,
            &set_c2,
            16.0,
            81.0,
            pw - 32.0,
            "Play subtle sound cues on start / hands-free / finish / cancel",
            SwitchAction::SoundCues,
        );
        let set_live_sw = add_switch_row(
            mtm,
            &set_c2,
            16.0,
            115.0,
            pw - 32.0,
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
            NSRect::new(NSPoint::new(pw - 360.0, 150.0), NSSize::new(344.0, 26.0)),
            false,
        );
        set_delivery_pop.addItemWithTitle(&NSString::from_str(DeliveryMode::DirectType.label()));
        set_delivery_pop.addItemWithTitle(&NSString::from_str(DeliveryMode::ClipboardPaste.label()));
        unsafe {
            set_delivery_pop.setTarget(Some(&target));
            set_delivery_pop.setAction(Some(sel!(onDeliveryChanged:)));
        }
        set_c2.addSubview(&set_delivery_pop);
        p_set.addSubview(&set_c2);

        let set_c3 = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 338.0), NSSize::new(pw, 160.0)),
        );
        set_c3.set_hairlines(vec![74.0, 114.0]);
        let overline_s3 = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(280.0, 16.0)),
            "APPEARANCE & UPDATES",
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
            pw - 32.0,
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
            NSRect::new(NSPoint::new(pw - 220.0, 80.0), NSSize::new(204.0, 26.0)),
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

        set_c3.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(16.0, 122.0), NSSize::new(156.0, 28.0)),
            "Check for Updates",
            ButtonKind::Quiet,
            PillAction::CheckUpdates,
        ));
        let set_update_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(186.0, 126.0), NSSize::new(pw - 202.0, 20.0)),
            concat!("Installed version: v", env!("CARGO_PKG_VERSION")),
            12.0,
            0.0,
            &muted,
        );
        set_c3.addSubview(&set_update_lbl);
        p_set.addSubview(&set_c3);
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
            hist_enable_sw,
            hist_raw_sw,
            hist_search_field,
            hist_scroll,
            hist_detail_meta,
            hist_detail_text,
            hist_detail_note,
            smart_subpanes,
            style_segs,
            styles_ai_summary,
            latinize_sw,
            pack_sws,
            vocab_from_field,
            vocab_to_field,
            vocab_scroll,
            snip_trigger_field,
            snip_expand_field,
            snip_scroll,
            ai_status_badge,
            ai_enable_sw,
            ai_clean_sw,
            ai_provider_pop,
            ai_endpoint_field,
            ai_model_field,
            ai_key_field,
            ai_key_badge,
            ai_clear_key_btn,
            ai_env_field,
            ai_test_lbl,
            lang_mode_pop,
            pack_rows,
            set_chord_lbl,
            set_hands_free_sw,
            set_delivery_pop,
            set_sound_sw,
            set_theme_pop,
            set_live_sw,
            set_autostart_sw,
            set_update_lbl,
        };
        apply_tab(&state, 0);
        apply_smart_subtab(&state, 0);
        layout_studio(&state, false);
        LAST_VIEW.with(|v| apply_view(mtm, &state, &v.borrow()));
        *cell.borrow_mut() = Some(state);
    });
}

fn apply_tab(state: &HomeState, idx: usize) {
    let clamped = idx.min(state.panes.len().saturating_sub(1));
    for (i, pane) in state.panes.iter().enumerate() {
        pane.setHidden(i != clamped);
    }
    for (i, item) in state.nav_items.iter().enumerate() {
        item.set_selected(i == clamped);
    }
}

fn apply_smart_subtab(state: &HomeState, idx: usize) {
    let clamped = idx.min(state.smart_subpanes.len().saturating_sub(1));
    for (i, sp) in state.smart_subpanes.iter().enumerate() {
        sp.setHidden(i != clamped);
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

fn apply_view(mtm: MainThreadMarker, state: &HomeState, v: &View) {
    apply_theme(&state.window, v.theme);

    let lang_tag = if v.lang_mode.eq_ignore_ascii_case("auto") {
        "Auto"
    } else {
        v.lang_mode.as_str()
    };
    let tone = if v.permission_note.is_some()
        || v.status.contains("Permissions")
        || v.status.contains("Could not")
        || v.status.contains("disconnected")
        || v.status.contains("needed")
    {
        BadgeTone::Warning
    } else if v.status.starts_with("Listening") {
        BadgeTone::Listening
    } else {
        BadgeTone::Ready
    };
    let short_status = if tone == BadgeTone::Warning && v.permission_note.is_some() {
        String::from("Permissions needed")
    } else {
        format!("{} · {}", v.status, lang_tag)
    };
    state.status_badge.update(short_status, tone);
    state.keycap_strip.update(&v.chord, tone == BadgeTone::Listening);

    // Keep the console detail focused on dictation state (don't repeat the permission banner).
    let console_msg = if v.permission_note.is_some() {
        String::from("Waiting for Accessibility permission to arm shortcut.")
    } else {
        v.detail.clone()
    };
    state.console_detail_lbl.setStringValue(&NSString::from_str(&console_msg));

    let has_perm = v.permission_note.is_some();
    if let Some(note) = &v.permission_note {
        state.perm_label.setStringValue(&NSString::from_str(note));
    }
    layout_studio(state, has_perm);

    state.console_hf_sw.set_on(v.hands_free_double_tap);
    state.console_live_sw.set_on(v.live);
    state.console_lat_sw.set_on(v.latinize_english_terms);
    state.console_snd_sw.set_on(v.sound_cues);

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
    rebuild_history_list(state, v);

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
            "Currently Off (100% offline). Connect any custom OpenAI-compatible API or local Ollama.",
        )
    };
    state.styles_ai_summary.setStringValue(&NSString::from_str(&styles_ai_txt));

    // AI Polish page
    if v.ai_polish.enabled {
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
    let p = palette(is_dark_view(&state.console_card));
    state.perm_label.setTextColor(Some(&p.warn_text));
    for lbl in &state.accent_labels {
        lbl.setTextColor(Some(&p.accent_text));
    }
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
        state.ai_test_lbl.setStringValue(&NSString::from_str(status));
        if status.starts_with('✓') {
            state.ai_test_lbl.setTextColor(Some(&p.ready_text));
        } else if status.starts_with('✕') {
            state.ai_test_lbl.setTextColor(Some(&p.danger));
        } else {
            state.ai_test_lbl.setTextColor(Some(&NSColor::secondaryLabelColor()));
        }
    }

    // Vocabulary & Snippets
    state.latinize_sw.set_on(v.latinize_english_terms);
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
        let is_downloading = v.download.as_ref().is_some_and(|(f, _, _)| f == row.file);
        if is_downloading {
            let (_, got, total) = v.download.as_ref().unwrap();
            let pct = if *total > 0 {
                format!("Downloading {}%", (*got * 100 / *total).min(100))
            } else {
                format!("Downloading {:.1} MB", *got as f64 / (1024.0 * 1024.0))
            };
            row.status_label.setStringValue(&NSString::from_str(&pct));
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
                row.status_label.setStringValue(&NSString::from_str("Built-in"));
                row.remove_btn.setHidden(true);
            }
        } else {
            row.status_label.setStringValue(&NSString::from_str(""));
            row.download_btn.setHidden(false);
            row.download_btn.set_enabled(!downloading_any);
            row.remove_btn.setHidden(true);
        }
    }

    // Settings
    state
        .set_chord_lbl
        .setStringValue(&NSString::from_str(&format!("Current shortcut: {}", v.chord)));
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
    if let Some(upd) = &v.update_status {
        state.set_update_lbl.setStringValue(&NSString::from_str(upd));
    }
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

    let items: Vec<&HistoryEntry> = v.history.iter().rev().take(10).collect();
    let row_h = 52.0;
    let w = state.recent_scroll.frame().size.width;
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
        set_bidi_label(&txt, &e.final_text, 13.0);
        doc.addSubview(&txt);
        doc.addSubview(&PillButtonView::new(
            mtm,
            NSRect::new(NSPoint::new(w - 84.0, y + 12.0), NSSize::new(60.0, 26.0)),
            "Copy",
            ButtonKind::Quiet,
            PillAction::CopyRecent(i),
        ));
    }
    state.recent_scroll.setDocumentView(Some(&doc));
}

fn rebuild_history_list(state: &HomeState, v: &View) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let query = state.hist_search_field.stringValue().to_string().trim().to_ascii_lowercase();
    let cat_idx = state.target.ivars().hist_category.get();
    let cat_filter = if cat_idx == 0 {
        None
    } else {
        AppCategory::ALL.get(cat_idx - 1).copied()
    };

    let filtered: Vec<HistoryEntry> = v
        .history
        .iter()
        .rev()
        .filter(|e| cat_filter.is_none_or(|c| e.category == c))
        .filter(|e| {
            query.is_empty()
                || e.final_text.to_ascii_lowercase().contains(&query)
                || e.app_name.to_ascii_lowercase().contains(&query)
        })
        .cloned()
        .collect();

    let sel_id = state.target.ivars().selected_history_id.get();
    let active_sel = if sel_id.is_some_and(|id| filtered.iter().any(|x| x.id == id)) {
        sel_id
    } else {
        let first = filtered.first().map(|e| e.id);
        state.target.ivars().selected_history_id.set(first);
        first
    };
    *state.target.ivars().filtered_history.borrow_mut() = filtered.clone();

    let row_h = 60.0;
    let frame_w = state.hist_scroll.frame().size.width;
    let total_h = ((filtered.len().max(1) as f64) * row_h + 6.0).max(state.hist_scroll.frame().size.height);
    let doc = FlippedView::new(
        mtm,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(frame_w, total_h)),
    );
    let mut row_views = Vec::with_capacity(filtered.len());
    if filtered.is_empty() {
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
    } else {
        for (i, e) in filtered.iter().enumerate() {
            let y = (i as f64) * row_h;
            let status_mark = if e.ok { "" } else { " · Not typed" };
            let meta = format!(
                "{} · {} · {}{}",
                e.app_name,
                history::format_hhmm(e.ts),
                e.style.label(),
                status_mark
            );
            let row = HistoryRowView::new(
                mtm,
                NSRect::new(NSPoint::new(0.0, y), NSSize::new(frame_w - 18.0, row_h - 6.0)),
                e.id,
                meta,
                e.final_text.clone(),
                e.ok,
                active_sel == Some(e.id),
            );
            doc.addSubview(&row);
            row_views.push(row);
        }
    }
    *state.target.ivars().history_row_views.borrow_mut() = row_views;
    state.hist_scroll.setDocumentView(Some(&doc));
    refresh_history_detail(state);
}

fn refresh_history_detail(state: &HomeState) {
    let sel = state.target.ivars().selected_history_id.get();
    let list = state.target.ivars().filtered_history.borrow();
    if let Some(e) = sel.and_then(|id| list.iter().find(|x| x.id == id)) {
        let meta = format!(
            "{} ({}) · {} · {} word(s) · {}",
            e.app_name,
            e.category.short_label(),
            history::format_hhmm(e.ts),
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
}

fn rebuild_vocab_list(mtm: MainThreadMarker, state: &HomeState, v: &View) {
    let row_h = 44.0;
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
            let rule_txt = format!("{}  →  {}", rule.from, rule.to);
            let lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(16.0, y + 12.0), NSSize::new(w - 132.0, 20.0)),
                &rule_txt,
                13.0,
                0.0,
                &NSColor::labelColor(),
            );
            if polish::has_persian(&rule_txt) {
                lbl.setFont(Some(&crate::platform::macos::persian_font(13.0)));
            }
            doc.addSubview(&lbl);
            doc.addSubview(&PillButtonView::new(
                mtm,
                NSRect::new(NSPoint::new(w - 106.0, y + 8.0), NSSize::new(76.0, 28.0)),
                "Remove",
                ButtonKind::DangerGhost,
                PillAction::RemoveVocab(i),
            ));
        }
    }
    state.vocab_scroll.setDocumentView(Some(&doc));
}

fn rebuild_snippets_list(mtm: MainThreadMarker, state: &HomeState, v: &View) {
    let row_h = 46.0;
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
            let rule_txt = format!("{}  →  {}", rule.trigger, rule.expansion);
            let lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(16.0, y + 13.0), NSSize::new(w - 132.0, 20.0)),
                &rule_txt,
                13.0,
                0.0,
                &NSColor::labelColor(),
            );
            if polish::has_persian(&rule_txt) {
                lbl.setFont(Some(&crate::platform::macos::persian_font(13.0)));
            }
            doc.addSubview(&lbl);
            doc.addSubview(&PillButtonView::new(
                mtm,
                NSRect::new(NSPoint::new(w - 106.0, y + 9.0), NSSize::new(76.0, 28.0)),
                "Remove",
                ButtonKind::DangerGhost,
                PillAction::RemoveSnippet(i),
            ));
        }
    }
    state.snip_scroll.setDocumentView(Some(&doc));
}

pub fn show(tx: Sender<Event>) {
    open_tab_opt(tx, None);
}

pub fn open_tab(tx: Sender<Event>, tab: usize) {
    open_tab_opt(tx, Some(tab));
}

fn open_tab_opt(tx: Sender<Event>, tab: Option<usize>) {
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
            let app = NSApplication::sharedApplication(mtm);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
            state.window.makeKeyAndOrderFront(None);
        });
    });
}

pub fn refresh(view: View) {
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        LAST_VIEW.with(|v| *v.borrow_mut() = view.clone());
        HOME.with(|cell| {
            if let Some(state) = cell.borrow().as_ref() {
                apply_view(mtm, state, &view);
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
