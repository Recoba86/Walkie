// SPDX-License-Identifier: GPL-3.0-or-later
//
// Native macOS AppKit Studio Window (`920×650`) for Walkie:
// - Original Walkie "Precision Radio Console" identity: Deep Studio Teal
//   accent, Semantic Emerald Green for Ready/Connected, Sky Cyan for Listening,
//   Amber strictly for Warnings/Permissions.
// - Unified Top Pill Navigation Bar:
//   Studio | History | Smart Text (Styles / Vocabulary / Snippets) |
//   AI Polish | Languages | Settings
// - Asymmetric 2-column Studio dashboard: Physical Keycap Radio Console on the
//   left, 3 metric cards + 7-day activity & style + clean Recent Activity on
//   the right (zero empty placeholder boxes).
// - Full System / Light / Dark appearance support + native CoreText RTL/LTR.

use std::cell::{Cell, RefCell};
use std::sync::mpsc::Sender;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSBackingStoreType, NSBezierPath, NSBezelStyle, NSButton, NSButtonType, NSColor,
    NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSLineBreakMode, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSPopUpButton, NSScrollView, NSSecureTextField,
    NSSegmentedControl, NSTextAlignment, NSTextField, NSView, NSWindow, NSWindowDelegate,
    NSWindowStyleMask, NSWritingDirection,
};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};

use crate::ai_polish::{AI_PRESETS, AiPolishConfig, AiProvider};
use crate::app::{Cmd, Event, View};
use crate::config::{DeliveryMode, ThemeMode};
use crate::history::{self, HistoryEntry, WeeklyStats};
use crate::langs;
use crate::polish::{AppCategory, VOCAB_PACKS, WritingStyle};

const WIN_W: f64 = 920.0;
const WIN_H: f64 = 650.0;
const HEADER_H: f64 = 62.0;
const PAD_X: f64 = 20.0;
const CONTENT_W: f64 = WIN_W - PAD_X * 2.0;
const CONTENT_H: f64 = WIN_H - HEADER_H - 24.0;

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
// Walkie Original Color Palette (Deep Studio Teal + Semantic Emerald / Amber)
// ---------------------------------------------------------------------------

fn teal_color() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.055, 0.580, 0.533, 1.0) // #0E9488
}

fn teal_bright() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.078, 0.722, 0.651, 1.0) // #14B8A6
}

fn emerald_color() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.086, 0.639, 0.290, 1.0) // #16A34A
}

fn amber_color() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.851, 0.467, 0.024, 1.0) // #D97706
}

fn slate_dark() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(0.071, 0.098, 0.145, 1.0) // #121925
}

fn draw_attr_text(
    text: &str,
    rect: NSRect,
    font: &NSFont,
    color: &NSColor,
    align: NSTextAlignment,
    natural_bidi: bool,
    truncate_tail: bool,
) {
    let para = NSMutableParagraphStyle::new();
    if natural_bidi {
        para.setBaseWritingDirection(NSWritingDirection::Natural);
        para.setAlignment(NSTextAlignment::Natural);
    } else {
        para.setAlignment(align);
    }
    if truncate_tail {
        para.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    }
    let ns = NSString::from_str(text);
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
        use objc2_app_kit::NSAttributedStringNSStringDrawing;
        attr.drawInRect(rect);
    }
}

// ---------------------------------------------------------------------------
// Custom Drawn Views (Brand Mark, Header, Nav Pills, Status Badge, Keycap, Cards)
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
            slate_dark().setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 9.0, 9.0).fill();

            teal_bright().colorWithAlphaComponent(0.45).setStroke();
            let inset = NSRect::new(
                NSPoint::new(0.75, 0.75),
                NSSize::new((b.size.width - 1.5).max(1.0), (b.size.height - 1.5).max(1.0)),
            );
            let ring = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, 8.5, 8.5);
            ring.setLineWidth(1.2);
            ring.stroke();

            // Crisp 5-bar Walkie transceiver waveform mark (visible in both Light & Dark mode)
            const BARS: [f64; 5] = [6.0, 13.0, 19.0, 12.0, 7.0];
            let bw = 2.6;
            let gap = 2.2;
            let total = 5.0 * bw + 4.0 * gap;
            let sx = (b.size.width - total) * 0.5;
            let cy = b.size.height * 0.5;
            for (i, h) in BARS.iter().enumerate() {
                if i == 2 {
                    teal_bright().setFill();
                } else {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.92, 0.96, 0.98, 0.94).setFill();
                }
                let x = sx + i as f64 * (bw + gap);
                let r = NSRect::new(NSPoint::new(x, cy - h * 0.5), NSSize::new(bw, *h));
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, 1.3, 1.3).fill();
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

struct HeaderBarIvars;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HeaderBarIvars]
    struct HeaderBarView;

    impl HeaderBarView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            NSColor::controlBackgroundColor().setFill();
            NSBezierPath::fillRect(b);
            NSColor::separatorColor().colorWithAlphaComponent(0.6).setFill();
            NSBezierPath::fillRect(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(b.size.width, 1.0)));
        }
    }
);

impl HeaderBarView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(HeaderBarIvars);
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

struct TopNavItemIvars {
    idx: usize,
    title: &'static str,
    selected: Cell<bool>,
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
            let sel = self.ivars().selected.get();
            if sel {
                teal_color().colorWithAlphaComponent(0.14).setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 8.0, 8.0).fill();

                teal_color().colorWithAlphaComponent(0.45).setStroke();
                let inset = NSRect::new(
                    NSPoint::new(0.5, 0.5),
                    NSSize::new((b.size.width - 1.0).max(1.0), (b.size.height - 1.0).max(1.0)),
                );
                let bp = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, 7.5, 7.5);
                bp.setLineWidth(1.0);
                bp.stroke();
            }

            let font = if sel {
                NSFont::boldSystemFontOfSize(12.5)
            } else {
                NSFont::systemFontOfSize(12.5)
            };
            let color = if sel { teal_color() } else { NSColor::secondaryLabelColor() };
            draw_attr_text(
                self.ivars().title,
                NSRect::new(
                    NSPoint::new(4.0, (b.size.height - 16.0) * 0.5),
                    NSSize::new(b.size.width - 8.0, 17.0),
                ),
                &font,
                &color,
                NSTextAlignment::Center,
                false,
                true,
            );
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
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn set_selected(&self, selected: bool) {
        if self.ivars().selected.replace(selected) != selected {
            self.setNeedsDisplay(true);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BadgeTone {
    Ready,     // Emerald Green
    Listening, // Studio Teal
    Warning,   // Amber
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
            let tone = self.ivars().tone.get();
            let base = match tone {
                BadgeTone::Ready => emerald_color(),
                BadgeTone::Listening => teal_bright(),
                BadgeTone::Warning => amber_color(),
            };
            base.colorWithAlphaComponent(0.13).setFill();
            let rad = b.size.height * 0.5;
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, rad, rad).fill();

            base.colorWithAlphaComponent(0.45).setStroke();
            let inset = NSRect::new(
                NSPoint::new(0.5, 0.5),
                NSSize::new((b.size.width - 1.0).max(1.0), (b.size.height - 1.0).max(1.0)),
            );
            let p = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, rad - 0.5, rad - 0.5);
            p.setLineWidth(1.0);
            p.stroke();

            base.setFill();
            let dot_y = (b.size.height - 8.0) * 0.5;
            NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(11.0, dot_y),
                NSSize::new(8.0, 8.0),
            ))
            .fill();

            let font = NSFont::boldSystemFontOfSize(11.5);
            let text = self.ivars().text.borrow();
            draw_attr_text(
                &text,
                NSRect::new(
                    NSPoint::new(24.0, (b.size.height - 15.0) * 0.5),
                    NSSize::new((b.size.width - 32.0).max(20.0), 16.0),
                ),
                &font,
                &base,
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

// Physical mechanical keycap widget for the Walkie Radio Console.
struct KeycapIvars {
    label: RefCell<String>,
    tone: Cell<BadgeTone>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = KeycapIvars]
    struct KeycapView;

    impl KeycapView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let tone = self.ivars().tone.get();
            let accent = match tone {
                BadgeTone::Ready => emerald_color(),
                BadgeTone::Listening => teal_bright(),
                BadgeTone::Warning => amber_color(),
            };

            // Outer recessed key well
            let well = NSRect::new(NSPoint::new(2.0, 2.0), NSSize::new(b.size.width - 4.0, b.size.height - 4.0));
            slate_dark().setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(well, 14.0, 14.0).fill();

            // Raised keycap face (subtle 3D keycap bevel)
            let cap = NSRect::new(
                NSPoint::new(6.0, 9.0),
                NSSize::new(b.size.width - 12.0, b.size.height - 14.0),
            );
            let cap_fill = NSColor::colorWithSRGBRed_green_blue_alpha(0.115, 0.149, 0.208, 1.0);
            cap_fill.setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(cap, 10.0, 10.0).fill();

            accent.colorWithAlphaComponent(0.60).setStroke();
            let border = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(cap, 10.0, 10.0);
            border.setLineWidth(1.25);
            border.stroke();

            // Small LED indicator dot on top-right of keycap
            accent.setFill();
            NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(cap.origin.x + cap.size.width - 16.0, cap.origin.y + cap.size.height - 15.0),
                NSSize::new(7.0, 7.0),
            ))
            .fill();

            let label = self.ivars().label.borrow();
            let font_size = if label.len() <= 5 { 24.0 } else if label.len() <= 12 { 18.0 } else { 15.0 };
            let font = NSFont::boldSystemFontOfSize(font_size);
            let white = NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.98, 1.0, 1.0);
            draw_attr_text(
                &label,
                NSRect::new(
                    NSPoint::new(cap.origin.x + 12.0, cap.origin.y + (cap.size.height - font_size - 6.0) * 0.5),
                    NSSize::new(cap.size.width - 24.0, font_size + 8.0),
                ),
                &font,
                &white,
                NSTextAlignment::Center,
                false,
                true,
            );
        }
    }
);

impl KeycapView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(KeycapIvars {
            label: RefCell::new(String::from("Fn")),
            tone: Cell::new(BadgeTone::Ready),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn update(&self, label: &str, tone: BadgeTone) {
        *self.ivars().label.borrow_mut() = label.to_owned();
        self.ivars().tone.set(tone);
        self.setNeedsDisplay(true);
    }
}

struct SurfaceCardIvars {
    top_accent: bool,
    warn_border: bool,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SurfaceCardIvars]
    struct SurfaceCardView;

    impl SurfaceCardView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            if self.ivars().warn_border {
                amber_color().colorWithAlphaComponent(0.08).setFill();
            } else {
                NSColor::controlBackgroundColor().setFill();
            }
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 12.0, 12.0).fill();

            if self.ivars().warn_border {
                amber_color().colorWithAlphaComponent(0.65).setStroke();
            } else {
                NSColor::separatorColor().colorWithAlphaComponent(0.55).setStroke();
            }
            let inset = NSRect::new(
                NSPoint::new(0.5, 0.5),
                NSSize::new((b.size.width - 1.0).max(1.0), (b.size.height - 1.0).max(1.0)),
            );
            let p = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, 11.5, 11.5);
            p.setLineWidth(1.0);
            p.stroke();

            if self.ivars().top_accent {
                teal_color().setFill();
                let bar = NSRect::new(
                    NSPoint::new(16.0, b.size.height - 4.0),
                    NSSize::new(b.size.width - 32.0, 3.0),
                );
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bar, 1.5, 1.5).fill();
            }
        }
    }
);

impl SurfaceCardView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        Self::styled(mtm, frame, false, false)
    }

    fn styled(
        mtm: MainThreadMarker,
        frame: NSRect,
        top_accent: bool,
        warn_border: bool,
    ) -> Retained<Self> {
        let this = mtm
            .alloc::<Self>()
            .set_ivars(SurfaceCardIvars { top_accent, warn_border });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

struct HistoryRowIvars {
    entry_id: u64,
    meta: String,
    preview: String,
    ok: bool,
    selected: Cell<bool>,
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
            let sel = self.ivars().selected.get();
            if sel {
                teal_color().colorWithAlphaComponent(0.11).setFill();
            } else {
                NSColor::controlBackgroundColor().setFill();
            }
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 10.0, 10.0).fill();

            if sel {
                teal_color().colorWithAlphaComponent(0.80).setStroke();
            } else {
                NSColor::separatorColor().colorWithAlphaComponent(0.55).setStroke();
            }
            let inset = NSRect::new(
                NSPoint::new(0.5, 0.5),
                NSSize::new((b.size.width - 1.0).max(1.0), (b.size.height - 1.0).max(1.0)),
            );
            let p = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, 9.5, 9.5);
            p.setLineWidth(if sel { 1.4 } else { 1.0 });
            p.stroke();

            let dot_col = if self.ivars().ok { emerald_color() } else { amber_color() };
            dot_col.setFill();
            NSBezierPath::bezierPathWithOvalInRect(NSRect::new(
                NSPoint::new(11.0, b.size.height - 20.0),
                NSSize::new(7.0, 7.0),
            ))
            .fill();

            let meta_font = NSFont::systemFontOfSize(10.5);
            let meta_col = NSColor::secondaryLabelColor();
            draw_attr_text(
                &self.ivars().meta,
                NSRect::new(
                    NSPoint::new(23.0, b.size.height - 23.0),
                    NSSize::new(b.size.width - 33.0, 15.0),
                ),
                &meta_font,
                &meta_col,
                NSTextAlignment::Left,
                false,
                true,
            );

            let prev_font = NSFont::systemFontOfSize(12.5);
            let prev_col = NSColor::labelColor();
            draw_attr_text(
                &self.ivars().preview,
                NSRect::new(NSPoint::new(12.0, 8.0), NSSize::new(b.size.width - 24.0, 20.0)),
                &prev_font,
                &prev_col,
                NSTextAlignment::Natural,
                true,
                true,
            );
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
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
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
            let counts = *self.ivars().counts.borrow();
            let labels = self.ivars().labels.borrow();
            let max_val = counts.iter().copied().max().unwrap_or(0).max(1) as f64;

            let bar_w = 20.0;
            let gap = ((b.size.width - 8.0 - 7.0 * bar_w) / 6.0).clamp(6.0, 20.0);
            let max_h = (b.size.height - 22.0).max(10.0);

            for i in 0..7 {
                let x = 4.0 + i as f64 * (bar_w + gap);
                let frac = (counts[i] as f64 / max_val).clamp(0.0, 1.0);
                let h = (6.0 + frac * (max_h - 6.0)).clamp(6.0, max_h);
                let color = if i == 6 {
                    teal_color()
                } else {
                    NSColor::tertiaryLabelColor()
                };
                color.setFill();
                let rect = NSRect::new(NSPoint::new(x, 18.0), NSSize::new(bar_w, h));
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 4.5, 4.5).fill();

                let lbl = labels[i].as_str();
                let font = if i == 6 {
                    NSFont::boldSystemFontOfSize(10.5)
                } else {
                    NSFont::systemFontOfSize(10.5)
                };
                let col = if i == 6 { teal_color() } else { NSColor::secondaryLabelColor() };
                draw_attr_text(
                    lbl,
                    NSRect::new(NSPoint::new(x, 2.0), NSSize::new(bar_w, 14.0)),
                    &font,
                    &col,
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
// Target & Actions
// ---------------------------------------------------------------------------

struct HomeTargetIvars {
    tx: Sender<Event>,
    tab: Cell<usize>,
    smart_subtab: Cell<usize>, // 0 = Styles, 1 = Vocabulary, 2 = Snippets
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
        #[unsafe(method(onOpenHistoryTab:))]
        fn on_open_history_tab(&self, _sender: Option<&AnyObject>) {
            self.ivars().tab.set(TAB_HISTORY);
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    apply_tab(state, TAB_HISTORY);
                }
            });
        }

        #[unsafe(method(onOpenAiTab:))]
        fn on_open_ai_tab(&self, _sender: Option<&AnyObject>) {
            self.ivars().tab.set(TAB_AI_POLISH);
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    apply_tab(state, TAB_AI_POLISH);
                }
            });
        }

        #[unsafe(method(onSmartSubtabChanged:))]
        fn on_smart_subtab_changed(&self, sender: Option<&NSSegmentedControl>) {
            let idx = sender.map(|s| s.selectedSegment().max(0) as usize).unwrap_or(0);
            self.ivars().smart_subtab.set(idx);
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    apply_smart_subtab(state, idx);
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

        #[unsafe(method(onOpenSettingsModal:))]
        fn on_open_settings_modal(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::OpenSettings));
        }

        #[unsafe(method(onRecheckPermissions:))]
        fn on_recheck_permissions(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::RecheckPermissions));
        }

        #[unsafe(method(onCopyLast:))]
        fn on_copy_last(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::CopyLast));
        }

        #[unsafe(method(onCopyRecent:))]
        fn on_copy_recent(&self, sender: Option<&NSButton>) {
            let Some(btn) = sender else { return };
            let idx = btn.tag().max(0) as usize;
            LAST_VIEW.with(|v| {
                let view = v.borrow();
                if let Some(entry) = view.history.iter().rev().nth(idx) {
                    let _ = self.ivars().tx.send(Event::Cmd(Cmd::CopyText(entry.final_text.clone())));
                }
            });
        }

        // --- History actions ---
        #[unsafe(method(onHistoryFilter:))]
        fn on_history_filter(&self, sender: Option<&NSSegmentedControl>) {
            let idx = sender.map(|s| s.selectedSegment().max(0) as usize).unwrap_or(0);
            self.ivars().hist_category.set(idx);
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    LAST_VIEW.with(|v| rebuild_history_list(state, &v.borrow()));
                }
            });
        }

        #[unsafe(method(onHistorySearch:))]
        fn on_history_search(&self, _sender: Option<&AnyObject>) {
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    LAST_VIEW.with(|v| rebuild_history_list(state, &v.borrow()));
                }
            });
        }

        #[unsafe(method(onCopySelectedHistory:))]
        fn on_copy_selected_history(&self, _sender: Option<&AnyObject>) {
            if let Some(id) = self.ivars().selected_history_id.get() {
                let list = self.ivars().filtered_history.borrow();
                if let Some(e) = list.iter().find(|x| x.id == id) {
                    let _ = self.ivars().tx.send(Event::Cmd(Cmd::CopyText(e.final_text.clone())));
                }
            }
        }

        #[unsafe(method(onDeleteSelectedHistory:))]
        fn on_delete_selected_history(&self, _sender: Option<&AnyObject>) {
            if let Some(id) = self.ivars().selected_history_id.get() {
                self.ivars().selected_history_id.set(None);
                let _ = self.ivars().tx.send(Event::Cmd(Cmd::DeleteHistory(id)));
            }
        }

        #[unsafe(method(onClearHistory:))]
        fn on_clear_history(&self, _sender: Option<&AnyObject>) {
            self.ivars().selected_history_id.set(None);
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::ClearHistory));
        }

        #[unsafe(method(onHistoryPolicyChanged:))]
        fn on_history_policy_changed(&self, _sender: Option<&AnyObject>) {
            HOME.with(|cell| {
                let guard = cell.borrow();
                let Some(s) = guard.as_ref() else { return };
                let enabled = s.hist_enable_chk.state() == NSControlStateValueOn;
                let store_raw = s.hist_raw_chk.state() == NSControlStateValueOn;
                let retention_days = LAST_VIEW.with(|v| v.borrow().retention_days);
                let _ = self.ivars().tx.send(Event::Cmd(Cmd::SetHistoryPolicy {
                    enabled,
                    store_raw,
                    retention_days,
                }));
            });
        }

        // --- Styles & Custom AI Polish actions ---
        #[unsafe(method(onQuickStyleChanged:))]
        fn on_quick_style_changed(&self, sender: Option<&NSSegmentedControl>) {
            let idx = sender.map(|s| s.selectedSegment().max(0) as usize).unwrap_or(1);
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::SetAppStyle {
                category: AppCategory::Other,
                style: WritingStyle::from_index(idx),
            }));
        }

        #[unsafe(method(onCategoryStyleChanged:))]
        fn on_category_style_changed(&self, sender: Option<&NSSegmentedControl>) {
            let Some(seg) = sender else { return };
            let cat_idx = seg.tag().max(0) as usize;
            if let Some(&category) = AppCategory::ALL.get(cat_idx) {
                let style = WritingStyle::from_index(seg.selectedSegment().max(0) as usize);
                let _ = self.ivars().tx.send(Event::Cmd(Cmd::SetAppStyle { category, style }));
            }
        }

        #[unsafe(method(onAiPresetClick:))]
        fn on_ai_preset_click(&self, sender: Option<&NSButton>) {
            let Some(btn) = sender else { return };
            let idx = btn.tag().max(0) as usize;
            let Some(preset) = AI_PRESETS.get(idx) else { return };
            HOME.with(|cell| {
                let guard = cell.borrow();
                let Some(s) = guard.as_ref() else { return };
                s.ai_provider_pop.selectItemAtIndex(match preset.provider {
                    AiProvider::OpenAiCompat => 0,
                    AiProvider::Ollama => 1,
                });
                s.ai_endpoint_field.setStringValue(&NSString::from_str(preset.base_url));
                s.ai_model_field.setStringValue(&NSString::from_str(preset.model));
                s.ai_test_lbl.setStringValue(&NSString::from_str(&format!(
                    "Loaded {} template — edit Base URL / Model or paste your API key, then Test or Save.",
                    preset.label
                )));
                s.ai_test_lbl.setTextColor(Some(&NSColor::secondaryLabelColor()));
            });
        }

        #[unsafe(method(onSaveAiPolish:))]
        fn on_save_ai_polish(&self, _sender: Option<&AnyObject>) {
            HOME.with(|cell| {
                let guard = cell.borrow();
                let Some(s) = guard.as_ref() else { return };
                let cfg = read_ai_form(s);
                let draft_key = s.ai_key_field.stringValue().to_string();
                let api_key_update = if draft_key.trim().is_empty() {
                    None
                } else {
                    s.ai_key_field.setStringValue(&NSString::from_str(""));
                    Some(draft_key)
                };
                let _ = self.ivars().tx.send(Event::Cmd(Cmd::SaveAiPolish {
                    config: Box::new(cfg),
                    api_key_update,
                    clear_api_key: false,
                }));
            });
        }

        #[unsafe(method(onClearAiKey:))]
        fn on_clear_ai_key(&self, _sender: Option<&AnyObject>) {
            HOME.with(|cell| {
                let guard = cell.borrow();
                let Some(s) = guard.as_ref() else { return };
                s.ai_key_field.setStringValue(&NSString::from_str(""));
                let cfg = read_ai_form(s);
                let _ = self.ivars().tx.send(Event::Cmd(Cmd::SaveAiPolish {
                    config: Box::new(cfg),
                    api_key_update: None,
                    clear_api_key: true,
                }));
            });
        }

        #[unsafe(method(onTestAiPolish:))]
        fn on_test_ai_polish(&self, _sender: Option<&AnyObject>) {
            HOME.with(|cell| {
                let guard = cell.borrow();
                let Some(s) = guard.as_ref() else { return };
                let cfg = read_ai_form(s);
                let draft_key = s.ai_key_field.stringValue().to_string();
                let draft_api_key = if draft_key.trim().is_empty() { None } else { Some(draft_key) };
                let _ = self.ivars().tx.send(Event::Cmd(Cmd::TestAiPolish {
                    config: Box::new(cfg),
                    draft_api_key,
                }));
            });
        }

        // --- Vocabulary actions ---
        #[unsafe(method(onToggleLatinize:))]
        fn on_toggle_latinize(&self, sender: Option<&NSButton>) {
            let on = sender.is_some_and(|b| b.state() == NSControlStateValueOn);
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::SetLatinize(on)));
        }

        #[unsafe(method(onToggleVocabPack:))]
        fn on_toggle_vocab_pack(&self, sender: Option<&NSButton>) {
            let Some(btn) = sender else { return };
            let idx = btn.tag().max(0) as usize;
            if let Some(pack) = VOCAB_PACKS.get(idx) {
                let _ = self.ivars().tx.send(Event::Cmd(Cmd::ToggleVocabPack(pack.id.to_owned())));
            }
        }

        #[unsafe(method(onAddVocab:))]
        fn on_add_vocab(&self, _sender: Option<&AnyObject>) {
            HOME.with(|cell| {
                let guard = cell.borrow();
                let Some(s) = guard.as_ref() else { return };
                let from = s.vocab_from_field.stringValue().to_string();
                let to = s.vocab_to_field.stringValue().to_string();
                if !from.trim().is_empty() && !to.trim().is_empty() {
                    s.vocab_from_field.setStringValue(&NSString::from_str(""));
                    s.vocab_to_field.setStringValue(&NSString::from_str(""));
                    let _ = self.ivars().tx.send(Event::Cmd(Cmd::AddVocab { from, to }));
                }
            });
        }

        #[unsafe(method(onRemoveVocab:))]
        fn on_remove_vocab(&self, sender: Option<&NSButton>) {
            if let Some(btn) = sender {
                let _ = self.ivars().tx.send(Event::Cmd(Cmd::RemoveVocab(btn.tag().max(0) as usize)));
            }
        }

        // --- Snippets actions ---
        #[unsafe(method(onAddSnippet:))]
        fn on_add_snippet(&self, _sender: Option<&AnyObject>) {
            HOME.with(|cell| {
                let guard = cell.borrow();
                let Some(s) = guard.as_ref() else { return };
                let trigger = s.snip_trigger_field.stringValue().to_string();
                let expansion = s.snip_expand_field.stringValue().to_string();
                if !trigger.trim().is_empty() && !expansion.trim().is_empty() {
                    s.snip_trigger_field.setStringValue(&NSString::from_str(""));
                    s.snip_expand_field.setStringValue(&NSString::from_str(""));
                    let _ = self.ivars().tx.send(Event::Cmd(Cmd::AddSnippet { trigger, expansion }));
                }
            });
        }

        #[unsafe(method(onRemoveSnippet:))]
        fn on_remove_snippet(&self, sender: Option<&NSButton>) {
            if let Some(btn) = sender {
                let _ = self.ivars().tx.send(Event::Cmd(Cmd::RemoveSnippet(btn.tag().max(0) as usize)));
            }
        }

        // --- Languages actions ---
        #[unsafe(method(onLangModeChanged:))]
        fn on_lang_mode_changed(&self, sender: Option<&NSPopUpButton>) {
            let Some(pop) = sender else { return };
            let idx = pop.indexOfSelectedItem();
            let code = match idx {
                0 => "auto",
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

        // --- Settings actions ---
        #[unsafe(method(onToggleHandsFree:))]
        fn on_toggle_hands_free(&self, sender: Option<&NSButton>) {
            let on = sender.is_some_and(|b| b.state() == NSControlStateValueOn);
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::SetHandsFree(on)));
        }

        #[unsafe(method(onToggleSound:))]
        fn on_toggle_sound(&self, sender: Option<&NSButton>) {
            let on = sender.is_some_and(|b| b.state() == NSControlStateValueOn);
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::SetSoundCues(on)));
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

        #[unsafe(method(onCheckUpdates:))]
        fn on_check_updates(&self, _sender: Option<&AnyObject>) {
            let _ = self.ivars().tx.send(Event::Cmd(Cmd::CheckUpdates));
        }
    }
);

fn read_ai_form(s: &HomeState) -> AiPolishConfig {
    let enabled = s.ai_enable_chk.state() == NSControlStateValueOn;
    let enhance_clean = s.ai_clean_chk.state() == NSControlStateValueOn;
    let provider = if s.ai_provider_pop.indexOfSelectedItem() == 1 {
        AiProvider::Ollama
    } else {
        AiProvider::OpenAiCompat
    };
    let endpoint = s.ai_endpoint_field.stringValue().to_string().trim().to_owned();
    let model = s.ai_model_field.stringValue().to_string().trim().to_owned();
    let api_key_env = s.ai_env_field.stringValue().to_string().trim().to_owned();
    AiPolishConfig { enabled, provider, endpoint, model, api_key_env, enhance_clean }
}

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

struct PackRowWidgets {
    file: &'static str,
    status_label: Retained<NSTextField>,
    download_btn: Retained<NSButton>,
    remove_btn: Retained<NSButton>,
}

struct HomeState {
    window: Retained<NSWindow>,
    target: Retained<HomeTarget>,
    nav_items: Vec<Retained<TopNavItemView>>,
    status_badge: Retained<StatusBadgeView>,
    panes: Vec<Retained<NSView>>,

    // Studio pane widgets
    perm_banner: Retained<SurfaceCardView>,
    perm_label: Retained<NSTextField>,
    console_card: Retained<SurfaceCardView>,
    keycap_view: Retained<KeycapView>,
    console_detail_lbl: Retained<NSTextField>,
    console_hf_chk: Retained<NSButton>,
    console_live_chk: Retained<NSButton>,
    console_lat_chk: Retained<NSButton>,
    console_snd_chk: Retained<NSButton>,
    kpi_cards: Vec<Retained<SurfaceCardView>>,
    stat_words_lbl: Retained<NSTextField>,
    stat_dicts_lbl: Retained<NSTextField>,
    stat_wpm_lbl: Retained<NSTextField>,
    activity_card: Retained<SurfaceCardView>,
    weekly_bars: Retained<WeeklyBarsView>,
    quick_style_seg: Retained<NSSegmentedControl>,
    studio_ai_btn: Retained<NSButton>,
    recent_card: Retained<SurfaceCardView>,
    recent_empty_lbl: Retained<NSTextField>,
    recent_scroll: Retained<NSScrollView>,

    // History pane widgets
    hist_enable_chk: Retained<NSButton>,
    hist_raw_chk: Retained<NSButton>,
    hist_search_field: Retained<NSTextField>,
    hist_scroll: Retained<NSScrollView>,
    hist_detail_meta: Retained<NSTextField>,
    hist_detail_text: Retained<NSTextField>,
    hist_detail_note: Retained<NSTextField>,

    // Smart Text subpanes (Styles | Vocabulary | Snippets)
    smart_subpanes: Vec<Retained<NSView>>,
    style_segs: Vec<Retained<NSSegmentedControl>>,
    styles_ai_summary: Retained<NSTextField>,
    latinize_chk: Retained<NSButton>,
    pack_chks: Vec<Retained<NSButton>>,
    vocab_from_field: Retained<NSTextField>,
    vocab_to_field: Retained<NSTextField>,
    vocab_scroll: Retained<NSScrollView>,
    snip_trigger_field: Retained<NSTextField>,
    snip_expand_field: Retained<NSTextField>,
    snip_scroll: Retained<NSScrollView>,

    // AI Polish pane widgets
    ai_status_badge: Retained<StatusBadgeView>,
    ai_enable_chk: Retained<NSButton>,
    ai_clean_chk: Retained<NSButton>,
    ai_provider_pop: Retained<NSPopUpButton>,
    ai_endpoint_field: Retained<NSTextField>,
    ai_model_field: Retained<NSTextField>,
    ai_key_field: Retained<NSSecureTextField>,
    ai_key_badge: Retained<NSTextField>,
    ai_clear_key_btn: Retained<NSButton>,
    ai_env_field: Retained<NSTextField>,
    ai_test_lbl: Retained<NSTextField>,

    // Languages pane widgets
    lang_mode_pop: Retained<NSPopUpButton>,
    pack_rows: Vec<PackRowWidgets>,

    // Settings pane widgets
    set_chord_lbl: Retained<NSTextField>,
    set_hands_free_chk: Retained<NSButton>,
    set_delivery_pop: Retained<NSPopUpButton>,
    set_sound_chk: Retained<NSButton>,
    set_theme_pop: Retained<NSPopUpButton>,
    set_live_chk: Retained<NSButton>,
    set_autostart_chk: Retained<NSButton>,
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

fn set_natural_bidi_text(field: &NSTextField, text: &str, size: f64) {
    let para = NSMutableParagraphStyle::new();
    para.setBaseWritingDirection(NSWritingDirection::Natural);
    para.setAlignment(NSTextAlignment::Natural);
    let font = NSFont::systemFontOfSize(size);
    let color = NSColor::labelColor();
    let ns = NSString::from_str(text);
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
        window.center();

        let root = NSView::initWithFrame(mtm.alloc(), rect);
        let primary = NSColor::labelColor();
        let muted = NSColor::secondaryLabelColor();
        let teal = teal_color();
        let amber = amber_color();

        // ===================================================================
        // UNIFIED TOP STUDIO HEADER BAR
        // ===================================================================
        let header = HeaderBarView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, WIN_H - HEADER_H), NSSize::new(WIN_W, HEADER_H)),
        );
        let brand_mark = BrandMarkView::new(
            mtm,
            NSRect::new(NSPoint::new(20.0, 14.0), NSSize::new(34.0, 34.0)),
        );
        header.addSubview(&brand_mark);
        header.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(62.0, 29.0), NSSize::new(92.0, 20.0)),
            "Walkie",
            16.5,
            true,
            &primary,
        ));
        header.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(62.0, 13.0), NSSize::new(92.0, 15.0)),
            concat!("v", env!("CARGO_PKG_VERSION"), " · Offline"),
            10.5,
            false,
            &muted,
        ));

        let mut nav_items = Vec::with_capacity(TOP_TABS.len());
        let nav_start_x = 166.0;
        let nav_w = 88.0;
        let nav_gap = 4.0;
        for (i, title) in TOP_TABS.iter().enumerate() {
            let x = nav_start_x + (i as f64) * (nav_w + nav_gap);
            let item = TopNavItemView::new(
                mtm,
                NSRect::new(NSPoint::new(x, 15.0), NSSize::new(nav_w, 32.0)),
                i,
                title,
            );
            header.addSubview(&item);
            nav_items.push(item);
        }

        let status_badge = StatusBadgeView::new(
            mtm,
            NSRect::new(NSPoint::new(WIN_W - 186.0, 17.0), NSSize::new(166.0, 28.0)),
        );
        header.addSubview(&status_badge);
        root.addSubview(&header);

        let pane_rect = NSRect::new(NSPoint::new(PAD_X, 12.0), NSSize::new(CONTENT_W, CONTENT_H));
        let pw = pane_rect.size.width;
        let ph = pane_rect.size.height;

        // ===================================================================
        // PANE 0: STUDIO (ORIGINAL ASYMMETRIC RADIO CONSOLE DASHBOARD)
        // ===================================================================
        let p_studio = NSView::initWithFrame(mtm.alloc(), pane_rect);

        // Amber permission warning bar (hidden when Accessibility + Mic are granted)
        let perm_banner = SurfaceCardView::styled(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 40.0), NSSize::new(pw, 40.0)),
            false,
            true,
        );
        let perm_label = make_label(
            mtm,
            NSRect::new(NSPoint::new(14.0, 11.0), NSSize::new(pw - 224.0, 18.0)),
            "",
            12.0,
            true,
            &amber,
        );
        let perm_fix = make_button(
            mtm,
            NSRect::new(NSPoint::new(pw - 202.0, 6.0), NSSize::new(114.0, 26.0)),
            "Fix Permissions",
            &target,
            sel!(onOpenSettingsModal:),
        );
        let perm_recheck = make_button(
            mtm,
            NSRect::new(NSPoint::new(pw - 82.0, 6.0), NSSize::new(72.0, 26.0)),
            "Recheck",
            &target,
            sel!(onRecheckPermissions:),
        );
        perm_banner.addSubview(&perm_label);
        perm_banner.addSubview(&perm_fix);
        perm_banner.addSubview(&perm_recheck);
        perm_banner.setHidden(true);
        p_studio.addSubview(&perm_banner);

        let left_w = 342.0;
        let right_x = left_w + 16.0;
        let right_w = pw - right_x;

        // Left Column: Walkie Radio Console Card
        let console_card = SurfaceCardView::styled(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(left_w, ph)),
            true,
            false,
        );
        let kicker = make_label(
            mtm,
            NSRect::new(NSPoint::new(18.0, ph - 34.0), NSSize::new(left_w - 36.0, 16.0)),
            "PUSH-TO-TALK CONSOLE",
            10.5,
            true,
            &teal,
        );
        kicker.setAlignment(NSTextAlignment::Center);
        console_card.addSubview(&kicker);

        let keycap_view = KeycapView::new(
            mtm,
            NSRect::new(NSPoint::new(34.0, ph - 126.0), NSSize::new(left_w - 68.0, 78.0)),
        );
        console_card.addSubview(&keycap_view);

        let guide1 = make_label(
            mtm,
            NSRect::new(NSPoint::new(18.0, ph - 156.0), NSSize::new(left_w - 36.0, 20.0)),
            "Hold to speak · Release to type",
            13.5,
            true,
            &primary,
        );
        guide1.setAlignment(NSTextAlignment::Center);
        let guide2 = make_label(
            mtm,
            NSRect::new(NSPoint::new(18.0, ph - 178.0), NSSize::new(left_w - 36.0, 18.0)),
            "Tap twice for Hands-Free · Esc cancels",
            11.5,
            false,
            &muted,
        );
        guide2.setAlignment(NSTextAlignment::Center);
        let console_detail_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(18.0, ph - 216.0), NSSize::new(left_w - 36.0, 32.0)),
            "Ready to dictate in Persian & English.",
            11.5,
            false,
            &muted,
        );
        console_detail_lbl.setAlignment(NSTextAlignment::Center);
        console_detail_lbl.setMaximumNumberOfLines(2);
        console_card.addSubview(&guide1);
        console_card.addSubview(&guide2);
        console_card.addSubview(&console_detail_lbl);

        // Quick Controls inside Radio Console
        console_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(18.0, 212.0), NSSize::new(left_w - 36.0, 18.0)),
            "QUICK CONTROLS",
            10.5,
            true,
            &teal,
        ));
        let console_hf_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(18.0, 180.0), NSSize::new(left_w - 36.0, 22.0)),
            "Double-tap Hands-Free lock",
            &target,
            sel!(onToggleHandsFree:),
        );
        let console_live_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(18.0, 150.0), NSSize::new(left_w - 36.0, 22.0)),
            "Live preview card while speaking",
            &target,
            sel!(onToggleLive:),
        );
        let console_lat_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(18.0, 120.0), NSSize::new(left_w - 36.0, 22.0)),
            "English tech terms → Latin script",
            &target,
            sel!(onToggleLatinize:),
        );
        let console_snd_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(18.0, 90.0), NSSize::new(left_w - 36.0, 22.0)),
            "Subtle audio cues",
            &target,
            sel!(onToggleSound:),
        );
        console_card.addSubview(&console_hf_chk);
        console_card.addSubview(&console_live_chk);
        console_card.addSubview(&console_lat_chk);
        console_card.addSubview(&console_snd_chk);

        let console_copy_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(18.0, 18.0), NSSize::new(148.0, 30.0)),
            "Copy Last",
            &target,
            sel!(onCopyLast:),
        );
        let console_cfg_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(174.0, 18.0), NSSize::new(150.0, 30.0)),
            "Shortcut & Mic…",
            &target,
            sel!(onOpenSettingsModal:),
        );
        console_card.addSubview(&console_copy_btn);
        console_card.addSubview(&console_cfg_btn);
        p_studio.addSubview(&console_card);

        // Right Column Top: 3 Individual KPI Metric Cards
        let kpi_h = 84.0;
        let kpi_gap = 12.0;
        let kpi_w = (right_w - kpi_gap * 2.0) / 3.0;
        let mut kpi_cards = Vec::new();
        let stat_words_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(kpi_w - 32.0, 32.0)),
            "0",
            25.0,
            true,
            &primary,
        );
        let stat_dicts_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(kpi_w - 32.0, 32.0)),
            "0",
            25.0,
            true,
            &primary,
        );
        let stat_wpm_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(kpi_w - 32.0, 32.0)),
            "0",
            25.0,
            true,
            &primary,
        );
        for (i, (title, val_lbl)) in [
            ("WORDS (7 DAYS)", &stat_words_lbl),
            ("DICTATIONS", &stat_dicts_lbl),
            ("PACE (WPM)", &stat_wpm_lbl),
        ]
        .into_iter()
        .enumerate()
        {
            let x = right_x + (i as f64) * (kpi_w + kpi_gap);
            let card = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(x, ph - kpi_h), NSSize::new(kpi_w, kpi_h)),
            );
            card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(16.0, kpi_h - 28.0), NSSize::new(kpi_w - 32.0, 16.0)),
                title,
                10.0,
                true,
                &muted,
            ));
            card.addSubview(val_lbl);
            p_studio.addSubview(&card);
            kpi_cards.push(card);
        }

        // Right Column Mid: 7-Day Activity + Quick Style Card
        let act_h = 152.0;
        let act_y = ph - kpi_h - 14.0 - act_h;
        let activity_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(right_x, act_y), NSSize::new(right_w, act_h)),
        );
        activity_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, act_h - 28.0), NSSize::new(180.0, 18.0)),
            "7-Day Activity",
            12.5,
            true,
            &primary,
        ));
        let weekly_bars = WeeklyBarsView::new(
            mtm,
            NSRect::new(NSPoint::new(12.0, 12.0), NSSize::new(230.0, act_h - 46.0)),
        );
        activity_card.addSubview(&weekly_bars);

        let st_x = 258.0;
        let st_w = right_w - st_x - 16.0;
        activity_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(st_x, act_h - 28.0), NSSize::new(st_w, 18.0)),
            "Default Writing Style",
            12.5,
            true,
            &primary,
        ));
        let quick_style_seg = NSSegmentedControl::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(st_x, act_h - 66.0), NSSize::new(st_w, 26.0)),
        );
        quick_style_seg.setSegmentCount(3);
        quick_style_seg.setLabel_forSegment(&NSString::from_str("As spoken"), 0);
        quick_style_seg.setLabel_forSegment(&NSString::from_str("Clean"), 1);
        quick_style_seg.setLabel_forSegment(&NSString::from_str("Formal"), 2);
        let qsw = (st_w - 6.0) / 3.0;
        for s_i in 0..3 {
            quick_style_seg.setWidth_forSegment(qsw, s_i);
        }
        unsafe {
            quick_style_seg.setTarget(Some(&target));
            quick_style_seg.setAction(Some(sel!(onQuickStyleChanged:)));
        }
        activity_card.addSubview(&quick_style_seg);

        let st_hint = make_label(
            mtm,
            NSRect::new(NSPoint::new(st_x, 46.0), NSSize::new(st_w, 34.0)),
            "Clean fixes Persian ZWNJ & English terms offline.",
            11.0,
            false,
            &muted,
        );
        st_hint.setMaximumNumberOfLines(2);
        activity_card.addSubview(&st_hint);

        let studio_ai_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(st_x, 12.0), NSSize::new(st_w, 26.0)),
            "AI Polish: Off →",
            &target,
            sel!(onOpenAiTab:),
        );
        activity_card.addSubview(&studio_ai_btn);
        p_studio.addSubview(&activity_card);

        // Right Column Bottom: Single Clean Recent Activity Card (NO empty boxes!)
        let rec_h = (act_y - 14.0).max(160.0);
        let recent_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(right_x, 0.0), NSSize::new(right_w, rec_h)),
        );
        recent_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, rec_h - 32.0), NSSize::new(220.0, 20.0)),
            "Recent Dictations",
            13.0,
            true,
            &primary,
        ));
        let view_all_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(right_w - 110.0, rec_h - 34.0), NSSize::new(96.0, 24.0)),
            "Open History",
            &target,
            sel!(onOpenHistoryTab:),
        );
        recent_card.addSubview(&view_all_btn);

        let recent_empty_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(24.0, (rec_h - 60.0) * 0.5), NSSize::new(right_w - 48.0, 42.0)),
            "No dictations yet — hold your shortcut in any app and speak.",
            12.5,
            false,
            &muted,
        );
        recent_empty_lbl.setAlignment(NSTextAlignment::Center);
        recent_empty_lbl.setMaximumNumberOfLines(2);
        recent_card.addSubview(&recent_empty_lbl);

        let recent_scroll = NSScrollView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(10.0, 10.0), NSSize::new(right_w - 20.0, rec_h - 50.0)),
        );
        recent_scroll.setHasVerticalScroller(true);
        recent_scroll.setDrawsBackground(false);
        recent_scroll.setHidden(true);
        recent_card.addSubview(&recent_scroll);
        p_studio.addSubview(&recent_card);

        // ===================================================================
        // PANE 1: HISTORY
        // ===================================================================
        let p_hist = NSView::initWithFrame(mtm.alloc(), pane_rect);
        p_hist.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 30.0), NSSize::new(220.0, 26.0)),
            "Dictation History",
            20.0,
            true,
            &primary,
        ));
        let clear_hist_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(pw - 118.0, ph - 30.0), NSSize::new(118.0, 28.0)),
            "Clear History",
            &target,
            sel!(onClearHistory:),
        );
        p_hist.addSubview(&clear_hist_btn);

        let hist_enable_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 58.0), NSSize::new(360.0, 22.0)),
            "Save history locally on this Mac (opt-in, stays offline)",
            &target,
            sel!(onHistoryPolicyChanged:),
        );
        let hist_raw_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(374.0, ph - 58.0), NSSize::new(280.0, 22.0)),
            "Also keep raw pre-polish text",
            &target,
            sel!(onHistoryPolicyChanged:),
        );
        p_hist.addSubview(&hist_enable_chk);
        p_hist.addSubview(&hist_raw_chk);

        let hist_search_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, ph - 94.0), NSSize::new(270.0, 26.0)),
        );
        hist_search_field.setPlaceholderString(Some(&NSString::from_str("Search dictations…")));
        unsafe {
            hist_search_field.setTarget(Some(&target));
            hist_search_field.setAction(Some(sel!(onHistorySearch:)));
        }
        p_hist.addSubview(&hist_search_field);

        let hist_filter = NSSegmentedControl::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(280.0, ph - 95.0), NSSize::new(pw - 280.0, 28.0)),
        );
        hist_filter.setSegmentCount(7);
        let flabels = ["All", "Email", "Chat", "Notes", "Code", "Term", "Other"];
        let fw = (pw - 288.0) / 7.0;
        for (i, l) in flabels.iter().enumerate() {
            hist_filter.setLabel_forSegment(&NSString::from_str(l), i as isize);
            hist_filter.setWidth_forSegment(fw, i as isize);
        }
        hist_filter.setSelectedSegment(0);
        unsafe {
            hist_filter.setTarget(Some(&target));
            hist_filter.setAction(Some(sel!(onHistoryFilter:)));
        }
        p_hist.addSubview(&hist_filter);

        let list_w = (pw - 16.0) * 0.50;
        let det_w = pw - 16.0 - list_w;
        let body_h = ph - 110.0;

        let hist_scroll = NSScrollView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(list_w, body_h)),
        );
        hist_scroll.setHasVerticalScroller(true);
        hist_scroll.setDrawsBackground(false);
        p_hist.addSubview(&hist_scroll);

        let detail_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(list_w + 16.0, 0.0), NSSize::new(det_w, body_h)),
        );
        let hist_detail_meta = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, body_h - 42.0), NSSize::new(det_w - 32.0, 28.0)),
            "Select a dictation to inspect or copy.",
            12.0,
            true,
            &muted,
        );
        hist_detail_meta.setMaximumNumberOfLines(2);
        let hist_detail_text = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 96.0), NSSize::new(det_w - 32.0, body_h - 146.0)),
            "",
            15.0,
            false,
            &primary,
        );
        hist_detail_text.setMaximumNumberOfLines(0);
        hist_detail_text.setSelectable(true);
        let hist_detail_note = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 50.0), NSSize::new(det_w - 32.0, 40.0)),
            "",
            11.0,
            false,
            &muted,
        );
        hist_detail_note.setMaximumNumberOfLines(2);
        let det_copy = make_button(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(det_w - 116.0, 30.0)),
            "Copy Text",
            &target,
            sel!(onCopySelectedHistory:),
        );
        let det_del = make_button(
            mtm,
            NSRect::new(NSPoint::new(det_w - 92.0, 14.0), NSSize::new(76.0, 30.0)),
            "Delete",
            &target,
            sel!(onDeleteSelectedHistory:),
        );
        detail_card.addSubview(&hist_detail_meta);
        detail_card.addSubview(&hist_detail_text);
        detail_card.addSubview(&hist_detail_note);
        detail_card.addSubview(&det_copy);
        detail_card.addSubview(&det_del);
        p_hist.addSubview(&detail_card);
        p_hist.setHidden(true);

        // ===================================================================
        // PANE 2: SMART TEXT (SUB-TABS: STYLES | VOCABULARY | SNIPPETS)
        // ===================================================================
        let p_smart = NSView::initWithFrame(mtm.alloc(), pane_rect);
        p_smart.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 30.0), NSSize::new(260.0, 26.0)),
            "Smart Text",
            20.0,
            true,
            &primary,
        ));
        let smart_seg = NSSegmentedControl::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(pw - 420.0, ph - 32.0), NSSize::new(420.0, 28.0)),
        );
        smart_seg.setSegmentCount(3);
        smart_seg.setLabel_forSegment(&NSString::from_str("Per-App Styles"), 0);
        smart_seg.setLabel_forSegment(&NSString::from_str("Vocabulary & Packs"), 1);
        smart_seg.setLabel_forSegment(&NSString::from_str("Voice Snippets"), 2);
        for k in 0..3 {
            smart_seg.setWidth_forSegment(138.0, k);
        }
        smart_seg.setSelectedSegment(0);
        unsafe {
            smart_seg.setTarget(Some(&target));
            smart_seg.setAction(Some(sel!(onSmartSubtabChanged:)));
        }
        p_smart.addSubview(&smart_seg);

        let sub_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, ph - 46.0));
        let sh = sub_rect.size.height;

        // Subpane 0: Per-App Styles
        let sp_styles = NSView::initWithFrame(mtm.alloc(), sub_rect);
        sp_styles.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, sh - 22.0), NSSize::new(pw, 18.0)),
            "Walkie detects the active app category automatically. Clean works 100% offline; Formal uses optional AI Polish when enabled.",
            11.5,
            false,
            &muted,
        ));
        let cat_w = (pw - 16.0) * 0.56;
        let ex_w = pw - 16.0 - cat_w;
        let mut style_segs = Vec::new();
        for (i, cat) in AppCategory::ALL.iter().enumerate() {
            let y = sh - 96.0 - (i as f64) * 70.0;
            let card = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(0.0, y), NSSize::new(cat_w, 62.0)),
            );
            card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(14.0, 36.0), NSSize::new(220.0, 18.0)),
                cat.label(),
                12.5,
                true,
                &primary,
            ));
            card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(14.0, 9.0), NSSize::new(cat_w - 28.0, 16.0)),
                cat.subtitle(),
                10.5,
                false,
                &muted,
            ));
            let seg = NSSegmentedControl::initWithFrame(
                mtm.alloc(),
                NSRect::new(NSPoint::new(cat_w - 214.0, 30.0), NSSize::new(202.0, 24.0)),
            );
            seg.setSegmentCount(3);
            seg.setLabel_forSegment(&NSString::from_str("As spoken"), 0);
            seg.setLabel_forSegment(&NSString::from_str("Clean"), 1);
            seg.setLabel_forSegment(&NSString::from_str("Formal"), 2);
            for k in 0..3 {
                seg.setWidth_forSegment(66.0, k);
            }
            seg.setTag(i as isize);
            unsafe {
                seg.setTarget(Some(&target));
                seg.setAction(Some(sel!(onCategoryStyleChanged:)));
            }
            card.addSubview(&seg);
            sp_styles.addSubview(&card);
            style_segs.push(seg);
        }

        let ex_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(cat_w + 16.0, sh - 310.0), NSSize::new(ex_w, 276.0)),
        );
        ex_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 246.0), NSSize::new(ex_w - 32.0, 20.0)),
            "Formatting comparison",
            13.0,
            true,
            &primary,
        ));
        let ex_body = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(ex_w - 32.0, 224.0)),
            "",
            12.0,
            false,
            &primary,
        );
        ex_body.setMaximumNumberOfLines(0);
        set_natural_bidi_text(
            &ex_body,
            "AS SPOKEN:\nسلام می تونیم کد رو روی گیت هاب بذاریم\n\nCLEAN (۱۰۰٪ آفلاین):\nسلام، می‌تونیم کد رو روی GitHub بذاریم\n\nFORMAL (با Custom AI Polish):\nسلام، آیا می‌توانیم کد را روی GitHub قرار دهیم؟",
            12.0,
        );
        ex_card.addSubview(&ex_body);
        sp_styles.addSubview(&ex_card);

        let ai_link_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(cat_w + 16.0, sh - 446.0), NSSize::new(ex_w, 122.0)),
        );
        ai_link_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 92.0), NSSize::new(ex_w - 32.0, 18.0)),
            "Optional Custom AI Polish",
            12.5,
            true,
            &teal,
        ));
        let styles_ai_summary = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 48.0), NSSize::new(ex_w - 32.0, 38.0)),
            "Currently Off (100% offline). Connect any custom OpenAI-compatible API or local Ollama.",
            11.0,
            false,
            &muted,
        );
        styles_ai_summary.setMaximumNumberOfLines(3);
        let open_ai_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(16.0, 12.0), NSSize::new(ex_w - 32.0, 28.0)),
            "Open AI Polish Settings →",
            &target,
            sel!(onOpenAiTab:),
        );
        ai_link_card.addSubview(&styles_ai_summary);
        ai_link_card.addSubview(&open_ai_btn);
        sp_styles.addSubview(&ai_link_card);

        // Subpane 1: Vocabulary & Packs
        let sp_vocab = NSView::initWithFrame(mtm.alloc(), sub_rect);
        let latinize_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(0.0, sh - 26.0), NSSize::new(pw, 22.0)),
            "Convert English tech terms & proper nouns to Latin script (GitHub, GPT, Opus, Skill…)",
            &target,
            sel!(onToggleLatinize:),
        );
        sp_vocab.addSubview(&latinize_chk);

        sp_vocab.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, sh - 54.0), NSSize::new(340.0, 18.0)),
            "BUILT-IN VOCABULARY PACKS",
            10.5,
            true,
            &teal,
        ));
        let pack_col_w = (pw - 14.0) * 0.5;
        let mut pack_chks = Vec::new();
        for (i, pack) in VOCAB_PACKS.iter().enumerate() {
            let col = i % 2;
            let row = i / 2;
            let x = (col as f64) * (pack_col_w + 14.0);
            let y = sh - 118.0 - (row as f64) * 62.0;
            let card = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(x, y), NSSize::new(pack_col_w, 54.0)),
            );
            let chk = make_checkbox(
                mtm,
                NSRect::new(NSPoint::new(12.0, 26.0), NSSize::new(pack_col_w - 24.0, 20.0)),
                &format!("{} ({} terms)", pack.name, pack.entries.len()),
                &target,
                sel!(onToggleVocabPack:),
            );
            chk.setTag(i as isize);
            card.addSubview(&chk);
            card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(30.0, 6.0), NSSize::new(pack_col_w - 42.0, 16.0)),
                pack.description,
                10.5,
                false,
                &muted,
            ));
            sp_vocab.addSubview(&card);
            pack_chks.push(chk);
        }

        let cust_top = sh - 208.0;
        sp_vocab.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, cust_top), NSSize::new(360.0, 18.0)),
            "CUSTOM VOCABULARY OVERRIDES (HIGHEST PRIORITY)",
            10.5,
            true,
            &teal,
        ));
        let vocab_from_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, cust_top - 34.0), NSSize::new(260.0, 26.0)),
        );
        vocab_from_field.setPlaceholderString(Some(&NSString::from_str("Spoken (e.g. واکی)")));
        let vocab_to_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(268.0, cust_top - 34.0), NSSize::new(pw - 364.0, 26.0)),
        );
        vocab_to_field.setPlaceholderString(Some(&NSString::from_str("Write as (e.g. Walkie)")));
        let vocab_add = make_button(
            mtm,
            NSRect::new(NSPoint::new(pw - 88.0, cust_top - 35.0), NSSize::new(88.0, 28.0)),
            "Add",
            &target,
            sel!(onAddVocab:),
        );
        sp_vocab.addSubview(&vocab_from_field);
        sp_vocab.addSubview(&vocab_to_field);
        sp_vocab.addSubview(&vocab_add);

        let vocab_scroll = NSScrollView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, cust_top - 46.0)),
        );
        vocab_scroll.setHasVerticalScroller(true);
        vocab_scroll.setDrawsBackground(false);
        sp_vocab.addSubview(&vocab_scroll);
        sp_vocab.setHidden(true);

        // Subpane 2: Voice Snippets
        let sp_snip = NSView::initWithFrame(mtm.alloc(), sub_rect);
        sp_snip.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, sh - 22.0), NSSize::new(pw, 18.0)),
            "Say a short trigger phrase and Walkie expands it automatically (e.g. \"ایمیل من\" → your@email.com).",
            12.0,
            false,
            &muted,
        ));
        let snip_trigger_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, sh - 60.0), NSSize::new(250.0, 26.0)),
        );
        snip_trigger_field.setPlaceholderString(Some(&NSString::from_str("Trigger phrase…")));
        let snip_expand_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(258.0, sh - 60.0), NSSize::new(pw - 354.0, 26.0)),
        );
        snip_expand_field.setPlaceholderString(Some(&NSString::from_str("Expanded text…")));
        let snip_add = make_button(
            mtm,
            NSRect::new(NSPoint::new(pw - 88.0, sh - 61.0), NSSize::new(88.0, 28.0)),
            "Add",
            &target,
            sel!(onAddSnippet:),
        );
        sp_snip.addSubview(&snip_trigger_field);
        sp_snip.addSubview(&snip_expand_field);
        sp_snip.addSubview(&snip_add);

        let snip_scroll = NSScrollView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, sh - 76.0)),
        );
        snip_scroll.setHasVerticalScroller(true);
        snip_scroll.setDrawsBackground(false);
        sp_snip.addSubview(&snip_scroll);
        sp_snip.setHidden(true);

        p_smart.addSubview(&sp_styles);
        p_smart.addSubview(&sp_vocab);
        p_smart.addSubview(&sp_snip);
        p_smart.setHidden(true);

        // ===================================================================
        // PANE 3: CUSTOM AI POLISH
        // ===================================================================
        let p_ai = NSView::initWithFrame(mtm.alloc(), pane_rect);
        p_ai.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 30.0), NSSize::new(340.0, 26.0)),
            "Custom AI Polish",
            20.0,
            true,
            &primary,
        ));
        let ai_status_badge = StatusBadgeView::new(
            mtm,
            NSRect::new(NSPoint::new(pw - 196.0, ph - 31.0), NSSize::new(196.0, 26.0)),
        );
        p_ai.addSubview(&ai_status_badge);
        p_ai.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 52.0), NSSize::new(pw, 18.0)),
            "Optionally polish dictations using any custom OpenAI-compatible Base URL + API Key, or a local server.",
            11.5,
            false,
            &muted,
        ));

        let ai_top_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 134.0), NSSize::new(pw, 72.0)),
        );
        let ai_enable_chk = NSButton::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(16.0, 40.0), NSSize::new(pw - 32.0, 22.0)),
        );
        ai_enable_chk.setButtonType(NSButtonType::Switch);
        ai_enable_chk.setTitle(&NSString::from_str(
            "Enable optional AI Polish (strict 3.5 s timeout, automatic offline fallback)",
        ));
        let ai_clean_chk = NSButton::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(16.0, 12.0), NSSize::new(pw - 32.0, 22.0)),
        );
        ai_clean_chk.setButtonType(NSButtonType::Switch);
        ai_clean_chk.setTitle(&NSString::from_str(
            "Also enhance Clean style with AI (otherwise only Formal style calls the AI endpoint)",
        ));
        ai_top_card.addSubview(&ai_enable_chk);
        ai_top_card.addSubview(&ai_clean_chk);
        p_ai.addSubview(&ai_top_card);

        let ai_form_h = 344.0;
        let ai_form_y = ph - 146.0 - ai_form_h;
        let ai_form_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, ai_form_y), NSSize::new(pw, ai_form_h)),
        );
        ai_form_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, ai_form_h - 28.0), NSSize::new(320.0, 18.0)),
            "CUSTOM API ENDPOINT & CREDENTIALS",
            10.5,
            true,
            &teal,
        ));

        ai_form_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, ai_form_h - 56.0), NSSize::new(112.0, 18.0)),
            "Quick presets:",
            11.5,
            true,
            &muted,
        ));
        let preset_w = (pw - 144.0 - (AI_PRESETS.len() as f64 - 1.0) * 6.0) / AI_PRESETS.len() as f64;
        for (i, preset) in AI_PRESETS.iter().enumerate() {
            let px = 128.0 + (i as f64) * (preset_w + 6.0);
            let btn = make_button(
                mtm,
                NSRect::new(NSPoint::new(px, ai_form_h - 61.0), NSSize::new(preset_w, 25.0)),
                preset.label,
                &target,
                sel!(onAiPresetClick:),
            );
            btn.setTag(i as isize);
            ai_form_card.addSubview(&btn);
        }

        ai_form_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, ai_form_h - 96.0), NSSize::new(112.0, 18.0)),
            "Connection:",
            12.0,
            true,
            &primary,
        ));
        let ai_provider_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, ai_form_h - 101.0), NSSize::new(pw - 144.0, 26.0)),
            false,
        );
        ai_provider_pop.addItemWithTitle(&NSString::from_str(AiProvider::OpenAiCompat.label()));
        ai_provider_pop.addItemWithTitle(&NSString::from_str(AiProvider::Ollama.label()));
        ai_form_card.addSubview(&ai_provider_pop);

        ai_form_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, ai_form_h - 134.0), NSSize::new(112.0, 18.0)),
            "Base URL:",
            12.0,
            true,
            &primary,
        ));
        let ai_endpoint_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, ai_form_h - 138.0), NSSize::new(pw - 144.0, 26.0)),
        );
        ai_endpoint_field.setPlaceholderString(Some(&NSString::from_str(
            "https://api.openai.com/v1  or  https://your-custom-gateway.com/v1",
        )));
        ai_form_card.addSubview(&ai_endpoint_field);
        ai_form_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(128.0, ai_form_h - 157.0), NSSize::new(pw - 144.0, 15.0)),
            "Any OpenAI-compatible Base URL (or full /chat/completions URL) — normalized automatically.",
            10.5,
            false,
            &muted,
        ));

        ai_form_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, ai_form_h - 187.0), NSSize::new(112.0, 18.0)),
            "Model:",
            12.0,
            true,
            &primary,
        ));
        let ai_model_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, ai_form_h - 191.0), NSSize::new(pw - 144.0, 26.0)),
        );
        ai_model_field.setPlaceholderString(Some(&NSString::from_str(
            "e.g. gpt-4o-mini, deepseek-chat, qwen2.5:3b, or custom model ID",
        )));
        ai_form_card.addSubview(&ai_model_field);

        ai_form_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, ai_form_h - 227.0), NSSize::new(112.0, 18.0)),
            "API Key:",
            12.0,
            true,
            &primary,
        ));
        let ai_key_field = NSSecureTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, ai_form_h - 231.0), NSSize::new(pw - 248.0, 26.0)),
        );
        ai_key_field.setPlaceholderString(Some(&NSString::from_str(
            "Paste API key (leave empty to keep existing saved key)",
        )));
        let ai_clear_key_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(pw - 112.0, ai_form_h - 232.0), NSSize::new(96.0, 28.0)),
            "Clear Key",
            &target,
            sel!(onClearAiKey:),
        );
        let ai_key_badge = make_label(
            mtm,
            NSRect::new(NSPoint::new(128.0, ai_form_h - 251.0), NSSize::new(pw - 144.0, 15.0)),
            "No API key saved yet (optional for local Ollama).",
            10.5,
            false,
            &muted,
        );
        ai_form_card.addSubview(&ai_key_field);
        ai_form_card.addSubview(&ai_clear_key_btn);
        ai_form_card.addSubview(&ai_key_badge);

        ai_form_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, ai_form_h - 280.0), NSSize::new(112.0, 18.0)),
            "Env fallback:",
            12.0,
            false,
            &muted,
        ));
        let ai_env_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(128.0, ai_form_h - 284.0), NSSize::new(pw - 144.0, 24.0)),
        );
        ai_env_field.setPlaceholderString(Some(&NSString::from_str(
            "Optional environment variable name (e.g. OPENAI_API_KEY)",
        )));
        ai_form_card.addSubview(&ai_env_field);

        let ai_test_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(150.0, 28.0)),
            "Test Connection",
            &target,
            sel!(onTestAiPolish:),
        );
        let ai_save_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(174.0, 14.0), NSSize::new(150.0, 28.0)),
            "Save AI Settings",
            &target,
            sel!(onSaveAiPolish:),
        );
        let ai_test_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(336.0, 12.0), NSSize::new(pw - 352.0, 32.0)),
            "Click Test Connection to verify your custom Base URL, model, and key.",
            11.0,
            false,
            &muted,
        );
        ai_test_lbl.setMaximumNumberOfLines(2);
        ai_form_card.addSubview(&ai_test_btn);
        ai_form_card.addSubview(&ai_save_btn);
        ai_form_card.addSubview(&ai_test_lbl);
        p_ai.addSubview(&ai_form_card);

        let ai_priv_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, (ai_form_y - 12.0).max(48.0))),
        );
        let priv_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 8.0), NSSize::new(pw - 32.0, (ai_form_y - 26.0).max(32.0))),
            "Privacy & Security: AI Polish is off by default. Your API key is saved in a dedicated owner-only (0600) local secret file outside config.json and never logged. Remote APIs require HTTPS (with IP pinning & no redirects); password fields (Secure Event Input) are never sent.",
            11.0,
            false,
            &muted,
        );
        priv_lbl.setMaximumNumberOfLines(3);
        ai_priv_card.addSubview(&priv_lbl);
        p_ai.addSubview(&ai_priv_card);
        p_ai.setHidden(true);

        // ===================================================================
        // PANE 4: LANGUAGES
        // ===================================================================
        let p_langs = NSView::initWithFrame(mtm.alloc(), pane_rect);
        p_langs.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 30.0), NSSize::new(260.0, 26.0)),
            "Languages & Model Packs",
            20.0,
            true,
            &primary,
        ));
        p_langs.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 64.0), NSSize::new(130.0, 20.0)),
            "Language mode:",
            12.5,
            true,
            &primary,
        ));
        let lang_mode_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(134.0, ph - 68.0), NSSize::new(340.0, 26.0)),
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

        let langs_scroll = NSScrollView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, ph - 82.0)),
        );
        langs_scroll.setHasVerticalScroller(true);
        langs_scroll.setDrawsBackground(false);
        let row_h = 56.0;
        let total_h = (langs::PACKS.len() as f64 * row_h + 10.0).max(ph - 82.0);
        let doc_w = pw - 16.0;
        let langs_doc = NSView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(doc_w, total_h)),
        );
        let mut pack_rows = Vec::with_capacity(langs::PACKS.len());
        for (i, pack) in langs::PACKS.iter().enumerate() {
            let y = total_h - ((i + 1) as f64) * row_h - 2.0;
            let row_card = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(2.0, y + 4.0), NSSize::new(doc_w - 4.0, row_h - 8.0)),
            );
            row_card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(14.0, 24.0), NSSize::new(420.0, 20.0)),
                pack.name,
                13.0,
                true,
                &primary,
            ));
            row_card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(14.0, 6.0), NSSize::new(420.0, 16.0)),
                &format!("{} · {} MB", pack.langs.join(", "), pack.mb),
                11.0,
                false,
                &muted,
            ));
            let status_label = make_label(
                mtm,
                NSRect::new(NSPoint::new(doc_w - 238.0, 14.0), NSSize::new(120.0, 20.0)),
                "",
                11.5,
                true,
                &emerald_color(),
            );
            status_label.setAlignment(NSTextAlignment::Right);
            let download_btn = make_button(
                mtm,
                NSRect::new(NSPoint::new(doc_w - 112.0, 10.0), NSSize::new(98.0, 28.0)),
                "Download",
                &target,
                sel!(onDownloadPack:),
            );
            download_btn.setTag(i as isize);
            let remove_btn = make_button(
                mtm,
                NSRect::new(NSPoint::new(doc_w - 112.0, 10.0), NSSize::new(98.0, 28.0)),
                "Remove",
                &target,
                sel!(onRemovePack:),
            );
            remove_btn.setTag(i as isize);
            remove_btn.setHidden(true);
            row_card.addSubview(&status_label);
            row_card.addSubview(&download_btn);
            row_card.addSubview(&remove_btn);
            langs_doc.addSubview(&row_card);
            pack_rows.push(PackRowWidgets { file: pack.file, status_label, download_btn, remove_btn });
        }
        langs_scroll.setDocumentView(Some(&langs_doc));
        if let Some(doc) = langs_scroll.documentView() {
            doc.scrollPoint(NSPoint::new(0.0, total_h));
        }
        p_langs.addSubview(&langs_scroll);
        p_langs.setHidden(true);

        // ===================================================================
        // PANE 5: SETTINGS
        // ===================================================================
        let p_set = NSView::initWithFrame(mtm.alloc(), pane_rect);
        p_set.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 30.0), NSSize::new(260.0, 26.0)),
            "Settings",
            20.0,
            true,
            &primary,
        ));

        let set_card1 = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 122.0), NSSize::new(pw, 80.0)),
        );
        set_card1.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 52.0), NSSize::new(280.0, 18.0)),
            "SHORTCUT & PERMISSIONS",
            10.5,
            true,
            &teal,
        ));
        let set_chord_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 18.0), NSSize::new(420.0, 22.0)),
            "Current shortcut: Fn",
            14.5,
            true,
            &primary,
        );
        let open_rec_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(pw - 252.0, 16.0), NSSize::new(236.0, 30.0)),
            "Change Shortcut & Permissions…",
            &target,
            sel!(onOpenSettingsModal:),
        );
        set_card1.addSubview(&set_chord_lbl);
        set_card1.addSubview(&open_rec_btn);
        p_set.addSubview(&set_card1);

        let set_card2 = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 314.0), NSSize::new(pw, 178.0)),
        );
        set_card2.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 150.0), NSSize::new(280.0, 18.0)),
            "DICTATION & DELIVERY",
            10.5,
            true,
            &teal,
        ));
        let set_hands_free_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(16.0, 118.0), NSSize::new(pw - 32.0, 22.0)),
            "Double-tap shortcut to latch Hands-Free mode (Esc cancels)",
            &target,
            sel!(onToggleHandsFree:),
        );
        let set_sound_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(16.0, 88.0), NSSize::new(pw - 32.0, 22.0)),
            "Play subtle sound cues on start / hands-free / finish / cancel",
            &target,
            sel!(onToggleSound:),
        );
        let set_live_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(16.0, 58.0), NSSize::new(pw - 32.0, 22.0)),
            "Show live preview card while speaking",
            &target,
            sel!(onToggleLive:),
        );
        set_card2.addSubview(&set_hands_free_chk);
        set_card2.addSubview(&set_sound_chk);
        set_card2.addSubview(&set_live_chk);
        set_card2.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 18.0), NSSize::new(130.0, 20.0)),
            "Text delivery:",
            12.5,
            true,
            &primary,
        ));
        let set_delivery_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(150.0, 14.0), NSSize::new(340.0, 26.0)),
            false,
        );
        set_delivery_pop.addItemWithTitle(&NSString::from_str(DeliveryMode::DirectType.label()));
        set_delivery_pop.addItemWithTitle(&NSString::from_str(DeliveryMode::ClipboardPaste.label()));
        unsafe {
            set_delivery_pop.setTarget(Some(&target));
            set_delivery_pop.setAction(Some(sel!(onDeliveryChanged:)));
        }
        set_card2.addSubview(&set_delivery_pop);
        p_set.addSubview(&set_card2);

        let set_card3 = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 486.0), NSSize::new(pw, 158.0)),
        );
        set_card3.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 130.0), NSSize::new(280.0, 18.0)),
            "APPEARANCE & UPDATES",
            10.5,
            true,
            &teal,
        ));
        let set_autostart_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(16.0, 98.0), NSSize::new(pw - 32.0, 22.0)),
            "Start Walkie at login",
            &target,
            sel!(onToggleAutostart:),
        );
        set_card3.addSubview(&set_autostart_chk);
        set_card3.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(16.0, 62.0), NSSize::new(130.0, 20.0)),
            "Appearance:",
            12.5,
            true,
            &primary,
        ));
        let set_theme_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(150.0, 58.0), NSSize::new(200.0, 26.0)),
            false,
        );
        set_theme_pop.addItemWithTitle(&NSString::from_str("System (Auto)"));
        set_theme_pop.addItemWithTitle(&NSString::from_str("Light"));
        set_theme_pop.addItemWithTitle(&NSString::from_str("Dark"));
        unsafe {
            set_theme_pop.setTarget(Some(&target));
            set_theme_pop.setAction(Some(sel!(onThemeChanged:)));
        }
        set_card3.addSubview(&set_theme_pop);

        let upd_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(16.0, 14.0), NSSize::new(168.0, 28.0)),
            "Check for Updates",
            &target,
            sel!(onCheckUpdates:),
        );
        let set_update_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(194.0, 18.0), NSSize::new(pw - 210.0, 20.0)),
            concat!("Installed version: v", env!("CARGO_PKG_VERSION")),
            12.0,
            false,
            &muted,
        );
        set_card3.addSubview(&upd_btn);
        set_card3.addSubview(&set_update_lbl);
        p_set.addSubview(&set_card3);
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
            panes,
            perm_banner,
            perm_label,
            console_card,
            keycap_view,
            console_detail_lbl,
            console_hf_chk,
            console_live_chk,
            console_lat_chk,
            console_snd_chk,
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
            hist_enable_chk,
            hist_raw_chk,
            hist_search_field,
            hist_scroll,
            hist_detail_meta,
            hist_detail_text,
            hist_detail_note,
            smart_subpanes,
            style_segs,
            styles_ai_summary,
            latinize_chk,
            pack_chks,
            vocab_from_field,
            vocab_to_field,
            vocab_scroll,
            snip_trigger_field,
            snip_expand_field,
            snip_scroll,
            ai_status_badge,
            ai_enable_chk,
            ai_clean_chk,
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
            set_hands_free_chk,
            set_delivery_pop,
            set_sound_chk,
            set_theme_pop,
            set_live_chk,
            set_autostart_chk,
            set_update_lbl,
        };
        apply_tab(&state, 0);
        apply_smart_subtab(&state, 0);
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

fn layout_studio_for_banner(state: &HomeState, has_perm: bool) {
    let pw = CONTENT_W;
    let ph = CONTENT_H;
    let top_h = if has_perm { ph - 52.0 } else { ph };
    let left_w = 342.0;
    let right_x = left_w + 16.0;
    let right_w = pw - right_x;

    state
        .console_card
        .setFrame(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(left_w, top_h)));
    let kpi_h = 84.0;
    let kpi_gap = 12.0;
    let kpi_w = (right_w - kpi_gap * 2.0) / 3.0;
    for (i, card) in state.kpi_cards.iter().enumerate() {
        let x = right_x + (i as f64) * (kpi_w + kpi_gap);
        card.setFrame(NSRect::new(NSPoint::new(x, top_h - kpi_h), NSSize::new(kpi_w, kpi_h)));
    }
    let act_h = 152.0;
    let act_y = top_h - kpi_h - 14.0 - act_h;
    state
        .activity_card
        .setFrame(NSRect::new(NSPoint::new(right_x, act_y), NSSize::new(right_w, act_h)));
    let rec_h = (act_y - 14.0).max(120.0);
    state
        .recent_card
        .setFrame(NSRect::new(NSPoint::new(right_x, 0.0), NSSize::new(right_w, rec_h)));
    state.recent_scroll.setFrame(NSRect::new(
        NSPoint::new(10.0, 10.0),
        NSSize::new(right_w - 20.0, (rec_h - 48.0).max(60.0)),
    ));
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
    state.keycap_view.update(&v.chord, tone);
    state.console_detail_lbl.setStringValue(&NSString::from_str(&v.detail));

    let has_perm = v.permission_note.is_some();
    if let Some(note) = &v.permission_note {
        state.perm_label.setStringValue(&NSString::from_str(note));
        state.perm_banner.setHidden(false);
    } else {
        state.perm_banner.setHidden(true);
    }
    layout_studio_for_banner(state, has_perm);

    let on_off = |b: bool| if b { NSControlStateValueOn } else { NSControlStateValueOff };
    state.console_hf_chk.setState(on_off(v.hands_free_double_tap));
    state.console_live_chk.setState(on_off(v.live));
    state.console_lat_chk.setState(on_off(v.latinize_english_terms));
    state.console_snd_chk.setState(on_off(v.sound_cues));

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
        .setSelectedSegment(v.styles.get(AppCategory::Other).to_index() as isize);
    let ai_btn_lbl = if v.ai_polish.enabled {
        format!("AI Polish: On ({}) →", v.ai_polish.model)
    } else {
        String::from("AI Polish: Off (Configure) →")
    };
    state.studio_ai_btn.setTitle(&NSString::from_str(&ai_btn_lbl));

    rebuild_recent_list(mtm, state, v);

    // History
    state.hist_enable_chk.setState(on_off(v.history_enabled));
    state.hist_raw_chk.setState(on_off(v.store_raw_text));
    rebuild_history_list(state, v);

    // Styles & AI summary
    for (i, cat) in AppCategory::ALL.iter().enumerate() {
        if let Some(seg) = state.style_segs.get(i) {
            seg.setSelectedSegment(v.styles.get(*cat).to_index() as isize);
        }
    }
    let styles_ai_txt = if v.ai_polish.enabled {
        format!(
            "Active: {} ({}). Formal{} dictations use your custom AI endpoint with offline fallback.",
            v.ai_polish.model,
            match v.ai_polish.provider {
                AiProvider::OpenAiCompat => "Custom HTTPS API",
                AiProvider::Ollama => "Local Server",
            },
            if v.ai_polish.enhance_clean { " & Clean" } else { "" }
        )
    } else {
        String::from(
            "Currently Off (100% offline). Connect any custom OpenAI-compatible API (Base URL + API Key) or local Ollama.",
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
            .update(String::from("Off · 100% Offline"), BadgeTone::Listening);
    }
    state.ai_enable_chk.setState(on_off(v.ai_polish.enabled));
    state.ai_clean_chk.setState(on_off(v.ai_polish.enhance_clean));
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
    if v.ai_has_saved_key {
        state
            .ai_key_badge
            .setStringValue(&NSString::from_str("✓ API key saved securely (0600 outside config.json)."));
        state.ai_key_badge.setTextColor(Some(&emerald_color()));
        state.ai_clear_key_btn.setEnabled(true);
    } else {
        state.ai_key_badge.setStringValue(&NSString::from_str(
            "No API key saved yet (optional for local Ollama; paste key above and Save).",
        ));
        state
            .ai_key_badge
            .setTextColor(Some(&NSColor::secondaryLabelColor()));
        state.ai_clear_key_btn.setEnabled(false);
    }
    if let Some(status) = &v.ai_test_status {
        state.ai_test_lbl.setStringValue(&NSString::from_str(status));
        if status.starts_with('✓') {
            state.ai_test_lbl.setTextColor(Some(&emerald_color()));
        } else if status.starts_with('✕') {
            state.ai_test_lbl.setTextColor(Some(&amber_color()));
        } else {
            state
                .ai_test_lbl
                .setTextColor(Some(&NSColor::secondaryLabelColor()));
        }
    }

    // Vocabulary
    state.latinize_chk.setState(on_off(v.latinize_english_terms));
    for (i, pack) in VOCAB_PACKS.iter().enumerate() {
        if let Some(chk) = state.pack_chks.get(i) {
            let on = v.enabled_vocab_packs.iter().any(|id| id == pack.id);
            chk.setState(on_off(on));
            chk.setEnabled(v.latinize_english_terms);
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
            row.status_label.setTextColor(Some(&teal_color()));
            row.download_btn.setHidden(true);
            row.remove_btn.setHidden(true);
        } else if is_installed {
            row.download_btn.setHidden(true);
            row.status_label.setTextColor(Some(&emerald_color()));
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

    // Settings
    state
        .set_chord_lbl
        .setStringValue(&NSString::from_str(&format!("Current shortcut: {}", v.chord)));
    state.set_hands_free_chk.setState(on_off(v.hands_free_double_tap));
    state.set_sound_chk.setState(on_off(v.sound_cues));
    state.set_live_chk.setState(on_off(v.live));
    state.set_autostart_chk.setState(on_off(v.autostart));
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

    let items: Vec<&HistoryEntry> = v.history.iter().rev().take(8).collect();
    let row_h = 46.0;
    let w = state.recent_scroll.frame().size.width - 14.0;
    let total_h = ((items.len() as f64) * row_h + 4.0).max(state.recent_scroll.frame().size.height);
    let doc = NSView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, total_h)),
    );
    let muted = NSColor::secondaryLabelColor();
    for (i, e) in items.iter().enumerate() {
        let y = total_h - ((i + 1) as f64) * row_h;
        let meta = format!("{} · {} · {}", e.app_name, history::format_hhmm(e.ts), e.style.label());
        doc.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(8.0, y + 26.0), NSSize::new(w - 86.0, 14.0)),
            &meta,
            10.5,
            false,
            &muted,
        ));
        let txt = make_label(
            mtm,
            NSRect::new(NSPoint::new(8.0, y + 5.0), NSSize::new(w - 86.0, 19.0)),
            "",
            12.5,
            false,
            &NSColor::labelColor(),
        );
        txt.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        set_natural_bidi_text(&txt, &e.final_text, 12.5);
        let cp = make_button(
            mtm,
            NSRect::new(NSPoint::new(w - 70.0, y + 9.0), NSSize::new(62.0, 26.0)),
            "Copy",
            &state.target,
            sel!(onCopyRecent:),
        );
        cp.setTag(i as isize);
        doc.addSubview(&txt);
        doc.addSubview(&cp);
    }
    state.recent_scroll.setDocumentView(Some(&doc));
    doc.scrollPoint(NSPoint::new(0.0, total_h));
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

    let row_h = 58.0;
    let frame_w = state.hist_scroll.frame().size.width - 14.0;
    let total_h = ((filtered.len().max(1) as f64) * row_h + 8.0).max(state.hist_scroll.frame().size.height);
    let doc = NSView::initWithFrame(
        mtm.alloc(),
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
            NSRect::new(NSPoint::new(8.0, total_h - 46.0), NSSize::new(frame_w - 16.0, 36.0)),
            msg,
            12.0,
            false,
            &NSColor::secondaryLabelColor(),
        );
        lbl.setMaximumNumberOfLines(2);
        doc.addSubview(&lbl);
    } else {
        for (i, e) in filtered.iter().enumerate() {
            let y = total_h - ((i + 1) as f64) * row_h - 2.0;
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
                NSRect::new(NSPoint::new(2.0, y + 4.0), NSSize::new(frame_w - 6.0, row_h - 6.0)),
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
    doc.scrollPoint(NSPoint::new(0.0, total_h));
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
        set_natural_bidi_text(&state.hist_detail_text, &e.final_text, 15.0);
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
    let row_h = 40.0;
    let w = state.vocab_scroll.frame().size.width - 14.0;
    let total_h = ((v.custom_vocab.len().max(1) as f64) * row_h + 6.0).max(state.vocab_scroll.frame().size.height);
    let doc = NSView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, total_h)),
    );
    if v.custom_vocab.is_empty() {
        doc.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(6.0, total_h - 28.0), NSSize::new(w - 12.0, 20.0)),
            "No custom vocabulary rules yet. Add personal names or project terms above.",
            11.5,
            false,
            &NSColor::secondaryLabelColor(),
        ));
    } else {
        for (i, rule) in v.custom_vocab.iter().enumerate() {
            let y = total_h - ((i + 1) as f64) * row_h - 2.0;
            let card = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(2.0, y + 3.0), NSSize::new(w - 4.0, row_h - 6.0)),
            );
            let lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(12.0, 7.0), NSSize::new(w - 102.0, 20.0)),
                &format!("{}  →  {}", rule.from, rule.to),
                12.5,
                false,
                &NSColor::labelColor(),
            );
            let del = make_button(
                mtm,
                NSRect::new(NSPoint::new(w - 84.0, 4.0), NSSize::new(72.0, 26.0)),
                "Remove",
                &state.target,
                sel!(onRemoveVocab:),
            );
            del.setTag(i as isize);
            card.addSubview(&lbl);
            card.addSubview(&del);
            doc.addSubview(&card);
        }
    }
    state.vocab_scroll.setDocumentView(Some(&doc));
    doc.scrollPoint(NSPoint::new(0.0, total_h));
}

fn rebuild_snippets_list(mtm: MainThreadMarker, state: &HomeState, v: &View) {
    let row_h = 42.0;
    let w = state.snip_scroll.frame().size.width - 14.0;
    let total_h = ((v.snippets.len().max(1) as f64) * row_h + 6.0).max(state.snip_scroll.frame().size.height);
    let doc = NSView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, total_h)),
    );
    if v.snippets.is_empty() {
        doc.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(6.0, total_h - 28.0), NSSize::new(w - 12.0, 20.0)),
            "No voice snippets yet. Add one above (e.g. \"ایمیل من\" → your@email.com).",
            12.0,
            false,
            &NSColor::secondaryLabelColor(),
        ));
    } else {
        for (i, rule) in v.snippets.iter().enumerate() {
            let y = total_h - ((i + 1) as f64) * row_h - 2.0;
            let card = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(2.0, y + 3.0), NSSize::new(w - 4.0, row_h - 6.0)),
            );
            let lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(12.0, 8.0), NSSize::new(w - 102.0, 20.0)),
                &format!("{}  →  {}", rule.trigger, rule.expansion),
                12.5,
                false,
                &NSColor::labelColor(),
            );
            let del = make_button(
                mtm,
                NSRect::new(NSPoint::new(w - 84.0, 5.0), NSSize::new(72.0, 26.0)),
                "Remove",
                &state.target,
                sel!(onRemoveSnippet:),
            );
            del.setTag(i as isize);
            card.addSubview(&lbl);
            card.addSubview(&del);
            doc.addSubview(&card);
        }
    }
    state.snip_scroll.setDocumentView(Some(&doc));
    doc.scrollPoint(NSPoint::new(0.0, total_h));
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
