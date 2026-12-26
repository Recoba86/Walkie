// SPDX-License-Identifier: GPL-3.0-or-later
//
// Non-activating floating macOS HUD panels:
// 1. Recording pill: dark rounded floating pill with 5 live level bars and word
//    count (`Listening…` / `Listening… · N words`), animated at 30 Hz while held.
// 2. Live preview card: dark floating card positioned above the pill using
//    CoreText / `NSTextField` with `NSWritingDirection::Natural`, giving native
//    Persian RTL, English LTR, and mixed bidirectional rendering.
//
// Both panels use `NSWindowStyleMask::NonactivatingPanel`, `ignoresMouseEvents`,
// and `CanJoinAllSpaces | FullScreenAuxiliary`, so showing them never steals
// focus or disrupts the captured `AXUIElement`.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Mutex;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSColor, NSEvent, NSFloatingWindowLevel, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSLineBreakMode, NSMutableParagraphStyle,
    NSPanel, NSParagraphStyleAttributeName, NSScreen, NSTextAlignment, NSTextField, NSView,
    NSWindowCollectionBehavior, NSWindowStyleMask, NSWritingDirection,
};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSPoint, NSRect, NSSize, NSString, NSTimer,
};

const PILL_W: f64 = 330.0;
const PILL_H: f64 = 44.0;
const PREVIEW_W: f64 = 580.0;
const PREVIEW_H: f64 = 72.0;
const BOTTOM_GAP: f64 = 38.0;
const CARD_GAP: f64 = 10.0;

// Lock-free coalesced state read at 30 Hz by `PillView::drawRect:`.
static LEVEL_BITS: AtomicU32 = AtomicU32::new(0);
static WORDS: AtomicUsize = AtomicUsize::new(0);
static HANDS_FREE: AtomicBool = AtomicBool::new(false);
static LANG_BADGE: Mutex<String> = Mutex::new(String::new());

/// Push a fresh microphone peak (`0.0..=1.0`) from the audio thread without
/// allocating or touching the main queue.
pub fn set_level(peak: f32) {
    let clamped = if peak.is_finite() { peak.clamp(0.0, 1.0) } else { 0.0 };
    LEVEL_BITS.store(clamped.to_bits(), Ordering::Relaxed);
}

/// Update the spoken word count displayed inside the recording pill.
pub fn set_words(words: usize) {
    WORDS.store(words, Ordering::Relaxed);
}

/// Update hands-free visual badge on the recording pill.
pub fn set_hands_free(locked: bool) {
    HANDS_FREE.store(locked, Ordering::Relaxed);
}

/// Update compact language badge (`AUTO`, `FA`, `EN`, ...) on the pill.
pub fn set_lang_badge(code: &str) {
    if let Ok(mut g) = LANG_BADGE.lock() {
        *g = crate::translation::compact_badge(code);
    }
}

struct PillIvars {
    notice: RefCell<Option<String>>,
    phase: Cell<f64>,
    smooth: Cell<f64>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PillIvars]
    struct PillView;

    impl PillView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let bounds = self.bounds();

            // Walkie Signal dark ink pill (#12181F @ 95%).
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.071, 0.094, 0.122, 0.95);
            bg.setFill();
            let radius = bounds.size.height * 0.5;
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, radius, radius);
            path.fill();

            // Subtle 1px rim (#FFFFFF @ 10%).
            let border = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.10);
            border.setStroke();
            let inset = NSRect::new(
                NSPoint::new(bounds.origin.x + 0.5, bounds.origin.y + 0.5),
                NSSize::new((bounds.size.width - 1.0).max(1.0), (bounds.size.height - 1.0).max(1.0)),
            );
            let border_path =
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, radius - 0.5, radius - 0.5);
            border_path.setLineWidth(1.0);
            border_path.stroke();
            if let Some(label) = &*self.ivars().notice.borrow() {
                draw_pill_label(label, 26.0, bounds);
                return;
            }

            // Subtle 1px top specular highlight (#FFFFFF @ 8%).
            NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.08).setFill();
            NSBezierPath::fillRect(NSRect::new(
                NSPoint::new(radius, bounds.size.height - 1.5),
                NSSize::new((bounds.size.width - radius * 2.0).max(10.0), 1.0),
            ));

            // Advance smoothed level and animation phase.
            let raw = f32::from_bits(LEVEL_BITS.load(Ordering::Relaxed)) as f64;
            let boost = (raw * 3.8).clamp(0.0, 1.0);
            let prev = self.ivars().smooth.get();
            let smooth = if boost > prev {
                prev + (boost - prev) * 0.55
            } else {
                prev + (boost - prev) * 0.22
            };
            self.ivars().smooth.set(smooth);
            let phase = self.ivars().phase.get() + 0.28;
            self.ivars().phase.set(phase);

            let words = WORDS.load(Ordering::Relaxed);
            let bar_color = if words > 0 {
                // Walkie Signal Teal (#14B8A6) once speech has started landing.
                NSColor::colorWithSRGBRed_green_blue_alpha(0.078, 0.722, 0.651, 1.0)
            } else {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.92, 0.96, 0.98, 0.92)
            };
            bar_color.setFill();

            // Six live audio level bars on the left side of the pill.
            const WEIGHTS: [f64; 6] = [0.48, 0.80, 1.0, 0.90, 0.72, 0.45];
            let bar_w = 3.5;
            let bar_gap = 3.0;
            let start_x = 18.0;
            let mid_y = bounds.size.height * 0.5;
            for (i, w) in WEIGHTS.iter().enumerate() {
                let wave = 0.5 + 0.5 * (phase + i as f64 * 0.85).sin();
                let amp = (0.18 + smooth * 0.82) * w * (0.65 + 0.35 * wave);
                let h = (5.0 + amp * 17.0).clamp(5.0, 22.0);
                let x = start_x + i as f64 * (bar_w + bar_gap);
                let rect = NSRect::new(NSPoint::new(x, mid_y - h * 0.5), NSSize::new(bar_w, h));
                let bp = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 1.75, 1.75);
                bp.fill();
            }

            // Compact tinted language chip + status label.
            let hf = HANDS_FREE.load(Ordering::Relaxed);
            let badge = LANG_BADGE
                .lock()
                .ok()
                .map(|g| g.clone())
                .unwrap_or_default();
            let mut label_x = 64.0;
            if !badge.is_empty() {
                let chip_w = (16.0 + badge.chars().count() as f64 * 7.2).clamp(32.0, 118.0);
                let chip_h = 20.0;
                let chip_rc = NSRect::new(
                    NSPoint::new(label_x, (bounds.size.height - chip_h) * 0.5),
                    NSSize::new(chip_w, chip_h),
                );
                NSColor::colorWithSRGBRed_green_blue_alpha(0.078, 0.722, 0.651, 0.22).setFill();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(chip_rc, 6.0, 6.0).fill();
                draw_pill_chip(&badge, chip_rc);
                label_x += chip_w + 9.0;
            }
            let text = if hf {
                if words == 0 {
                    String::from("Hands-free · Esc")
                } else {
                    format!("Hands-free · {words}w · Esc")
                }
            } else if badge.chars().count() > 5 && words > 0 {
                format!("Listening · {words}w")
            } else if words == 0 {
                String::from("Listening…")
            } else if words == 1 {
                String::from("Listening… · 1 word")
            } else {
                format!("Listening… · {words} words")
            };
            draw_pill_label(&text, label_x, bounds);
        }
    }
);

fn draw_pill_chip(text: &str, chip_rc: NSRect) {
    let font = NSFont::systemFontOfSize_weight(10.5, 0.3);
    let color = NSColor::colorWithSRGBRed_green_blue_alpha(0.176, 0.831, 0.749, 1.0); // #2DD4BF
    let para = NSMutableParagraphStyle::new();
    para.setAlignment(NSTextAlignment::Center);
    let ns_text = NSString::from_str(text);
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
            &ns_text,
            Some(&attrs),
        );
        let rect = NSRect::new(
            NSPoint::new(chip_rc.origin.x, chip_rc.origin.y + 2.5),
            NSSize::new(chip_rc.size.width, 15.0),
        );
        use objc2_app_kit::NSAttributedStringNSStringDrawing;
        attr.drawInRect(rect);
    }
}

fn draw_pill_label(text: &str, x: f64, bounds: NSRect) {
    let font = NSFont::systemFontOfSize_weight(13.5, 0.23); // medium weight
    let color = NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.96, 0.98, 0.96);
    let ns_text = NSString::from_str(text);
    unsafe {
        let keys = [NSFontAttributeName, NSForegroundColorAttributeName];
        let font_obj: &AnyObject = font.as_ref();
        let color_obj: &AnyObject = color.as_ref();
        let vals = [font_obj, color_obj];
        let attrs = NSDictionary::from_slices(&keys, &vals);
        let attr = NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &ns_text,
            Some(&attrs),
        );
        let y = (bounds.size.height - 17.5) * 0.5;
        let rect = NSRect::new(
            NSPoint::new(x, y),
            NSSize::new((bounds.size.width - x - 14.0).max(20.0), 20.0),
        );
        use objc2_app_kit::NSAttributedStringNSStringDrawing;
        attr.drawInRect(rect);
    }
}

impl PillView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(PillIvars {
            notice: RefCell::default(),
            phase: Cell::new(0.0),
            smooth: Cell::new(0.0),
        });
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

struct PreviewBgIvars;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PreviewBgIvars]
    struct PreviewBgView;

    impl PreviewBgView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let bounds = self.bounds();
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.063, 0.086, 0.114, 0.96);
            bg.setFill();
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(bounds, 14.0, 14.0);
            path.fill();

            let border = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.09);
            border.setStroke();
            let inset = NSRect::new(
                NSPoint::new(bounds.origin.x + 0.5, bounds.origin.y + 0.5),
                NSSize::new((bounds.size.width - 1.0).max(1.0), (bounds.size.height - 1.0).max(1.0)),
            );
            let bp = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, 13.5, 13.5);
            bp.setLineWidth(1.0);
            bp.stroke();
        }
    }
);

impl PreviewBgView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(PreviewBgIvars);
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

struct PanelsState {
    pill: Retained<NSPanel>,
    pill_view: Retained<PillView>,
    pill_timer: Option<Retained<NSTimer>>,
    preview: Retained<NSPanel>,
    preview_label: Retained<NSTextField>,
}

thread_local! {
    static PANELS: RefCell<Option<PanelsState>> = const { RefCell::new(None) };
}

fn active_screen_visible_frame(mtm: MainThreadMarker) -> NSRect {
    let mouse = NSEvent::mouseLocation();
    let screens = NSScreen::screens(mtm);
    for i in 0..screens.count() {
        let s = screens.objectAtIndex(i);
        let f = s.frame();
        if mouse.x >= f.origin.x
            && mouse.x <= f.origin.x + f.size.width
            && mouse.y >= f.origin.y
            && mouse.y <= f.origin.y + f.size.height
        {
            return s.visibleFrame();
        }
    }
    NSScreen::mainScreen(mtm)
        .map(|s| s.visibleFrame())
        .unwrap_or_else(|| NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 900.0)))
}

fn configure_hud_panel(panel: &NSPanel) {
    panel.setLevel(NSFloatingWindowLevel);
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(true);
    panel.setIgnoresMouseEvents(true);
    panel.setHidesOnDeactivate(false);
    panel.setFloatingPanel(true);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Transient,
    );
}

fn create_panel(mtm: MainThreadMarker, w: f64, h: f64) -> Retained<NSPanel> {
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(w, h));
    let mask = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc(),
        rect,
        mask,
        NSBackingStoreType::Buffered,
        false,
    );
    configure_hud_panel(&panel);
    panel
}

/// Create the hidden non-activating recording pill and live preview panels on
/// the main thread so showing them on key-down is instant.
pub fn init(mtm: MainThreadMarker) {
    let pill = create_panel(mtm, PILL_W, PILL_H);
    let pill_view = PillView::new(
        mtm,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(PILL_W, PILL_H)),
    );
    pill.setContentView(Some(&pill_view));

    let preview = create_panel(mtm, PREVIEW_W, PREVIEW_H);
    let preview_bg = PreviewBgView::new(
        mtm,
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(PREVIEW_W, PREVIEW_H)),
    );
    let label_rect = NSRect::new(
        NSPoint::new(16.0, 10.0),
        NSSize::new(PREVIEW_W - 32.0, PREVIEW_H - 20.0),
    );
    let label = NSTextField::initWithFrame(mtm.alloc(), label_rect);
    label.setEditable(false);
    label.setSelectable(false);
    label.setBezeled(false);
    label.setDrawsBackground(false);
    label.setMaximumNumberOfLines(2);
    label.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    label.setFont(Some(&NSFont::systemFontOfSize(15.5)));
    label.setTextColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.96, 0.98, 1.0)));
    preview_bg.addSubview(&label);
    preview.setContentView(Some(&preview_bg));

    PANELS.with(|cell| {
        *cell.borrow_mut() = Some(PanelsState {
            pill,
            pill_view,
            pill_timer: None,
            preview,
            preview_label: label,
        });
    });
}

pub fn show_pill() {
    show(None);
}

pub fn show_profile(label: String) {
    show(Some(label));
}

fn show(notice: Option<String>) {
    LEVEL_BITS.store(0, Ordering::Relaxed);
    WORDS.store(0, Ordering::Relaxed);
    HANDS_FREE.store(false, Ordering::Relaxed);
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        PANELS.with(|cell| {
            let mut guard = cell.borrow_mut();
            let Some(state) = guard.as_mut() else { return };
            let animate = notice.is_none();
            *state.pill_view.ivars().notice.borrow_mut() = notice;

            let vis = active_screen_visible_frame(mtm);
            let x = vis.origin.x + (vis.size.width - PILL_W) * 0.5;
            let y = vis.origin.y + BOTTOM_GAP;
            state.pill.setFrame_display(
                NSRect::new(NSPoint::new(x, y), NSSize::new(PILL_W, PILL_H)),
                true,
            );
            state.pill_view.setNeedsDisplay(true);
            state.pill.orderFrontRegardless();

            // A profile notice is static. Replace its one-shot expiry when switching
            // profiles or starting a recording so it can never hide the new pill.
            if let Some(timer) = state.pill_timer.take() {
                timer.invalidate();
            }
            let interval = if animate { 1.0 / 30.0 } else { 1.5 };
            let block = RcBlock::new(move |_timer: std::ptr::NonNull<NSTimer>| {
                PANELS.with(|c| {
                    let mut guard = c.borrow_mut();
                    let Some(state) = guard.as_mut() else { return };
                    if animate {
                        state.pill_view.setNeedsDisplay(true);
                    } else {
                        state.pill_timer = None;
                        state.pill_view.ivars().notice.borrow_mut().take();
                        state.pill.orderOut(None);
                    }
                });
            });
            state.pill_timer = Some(unsafe {
                NSTimer::scheduledTimerWithTimeInterval_repeats_block(interval, animate, &block)
            });
        });
    });
}

pub fn hide_pill() {
    LEVEL_BITS.store(0, Ordering::Relaxed);
    WORDS.store(0, Ordering::Relaxed);
    HANDS_FREE.store(false, Ordering::Relaxed);
    DispatchQueue::main().exec_async(|| {
        PANELS.with(|cell| {
            let mut guard = cell.borrow_mut();
            let Some(state) = guard.as_mut() else { return };
            if let Some(timer) = state.pill_timer.take() {
                timer.invalidate();
            }
            state.pill_view.ivars().notice.borrow_mut().take();
            state.pill.orderOut(None);
        });
    });
}

/// Keep the newest words when live preview text exceeds two comfortable lines
/// so multi-line RTL/LTR wrapping never clips the start with broken bidi order.
fn preview_tail(text: &str, max_chars: usize) -> String {
    if text.len() <= max_chars {
        return text.to_owned();
    }
    // Only scan the visible suffix, even for several minutes of dictation.
    let Some((cut, previous)) = text.char_indices().rev().nth(max_chars) else {
        return text.to_owned();
    };
    let tail = &text[cut + previous.len_utf8()..];
    // Skip a partial first word if possible. Languages without spaces still
    // need a bounded tail so the most recent characters fit on screen.
    let whole = if previous.is_whitespace() {
        tail
    } else {
        tail.split_once(char::is_whitespace).map_or(tail, |(_, rest)| rest)
    };
    format!("…{}", whole.trim_start())
}

/// Show live committed+partial speech preview above the pill with native
/// CoreText bidirectional layout (Persian RTL + English LTR).
pub fn show_preview(text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        hide_preview();
        return;
    }
    let rtl = crate::polish::is_rtl(trimmed);
    let shown = preview_tail(trimmed, 128);
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        PANELS.with(|cell| {
            let guard = cell.borrow();
            let Some(state) = guard.as_ref() else { return };

            let align = if rtl { NSTextAlignment::Right } else { NSTextAlignment::Left };
            let para = NSMutableParagraphStyle::new();
            para.setBaseWritingDirection(if rtl {
                NSWritingDirection::RightToLeft
            } else {
                NSWritingDirection::LeftToRight
            });
            para.setAlignment(align);
            para.setLineSpacing(2.5);
            para.setLineBreakMode(NSLineBreakMode::ByWordWrapping);

            let font = if crate::polish::has_persian(&shown) {
                crate::platform::macos::persian_font(16.0)
            } else {
                NSFont::systemFontOfSize(16.0)
            };
            let color = NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.97, 0.98, 1.0);
            let ns_text = NSString::from_str(&shown);
            state.preview_label.setAlignment(align);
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
                    &ns_text,
                    Some(&attrs),
                );
                state.preview_label.setAttributedStringValue(&attr);
            }

            let vis = active_screen_visible_frame(mtm);
            let w = PREVIEW_W.min((vis.size.width - 40.0).max(280.0));
            let x = vis.origin.x + (vis.size.width - w) * 0.5;
            let y = vis.origin.y + BOTTOM_GAP + PILL_H + CARD_GAP;
            state.preview.setFrame_display(
                NSRect::new(NSPoint::new(x, y), NSSize::new(w, PREVIEW_H)),
                true,
            );
            state.preview.orderFrontRegardless();
        });
    });
}

pub fn hide_preview() {
    DispatchQueue::main().exec_async(|| {
        PANELS.with(|cell| {
            let guard = cell.borrow();
            let Some(state) = guard.as_ref() else { return };
            state.preview.orderOut(None);
        });
    });
}

pub fn teardown() {
    DispatchQueue::main().exec_async(|| {
        PANELS.with(|cell| {
            if let Some(mut state) = cell.borrow_mut().take() {
                if let Some(timer) = state.pill_timer.take() {
                    timer.invalidate();
                }
                state.pill.orderOut(None);
                state.preview.orderOut(None);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_tail_keeps_newest_persian_words_in_logical_order() {
        let short = "منظورم یه همچین چیزیه، باگ می‌گیره، می‌بینه چی میگن؟";
        assert_eq!(preview_tail(short, 128), short);
        let long = format!("{short} {short} پایان جمله");
        let trimmed = preview_tail(&long, 40);
        assert!(trimmed.starts_with('…'));
        assert!(trimmed.ends_with("پایان جمله"));
    }

    #[test]
    fn preview_tail_never_clips_the_newest_text_for_unbroken_words() {
        assert_eq!(preview_tail("گفتگو", 5), "گفتگو");
        assert_eq!(preview_tail("hello سلام", 4), "…سلام");
        assert_eq!(preview_tail("hello سلام", 7), "…سلام");
        assert_eq!(preview_tail("نمونه فارسی", 3), "…رسی");
        let long = format!("{}世界🌐", "声".repeat(2048));
        assert_eq!(preview_tail(&long, 3), "…世界🌐");
    }

    /// Run with `cargo test --release --lib benchmark_preview_tail -- --ignored --nocapture`.
    #[test]
    #[ignore = "manual timing of the text suffix only, no AppKit or microphone"]
    fn benchmark_preview_tail() {
        use std::hint::black_box;
        use std::time::Instant;

        let phrase = "می‌خواهم امروز گزارش پروژه را در GitHub مرور کنم و بعد پیغام بفرستم";
        for (repeats, iterations) in [(1, 100_000), (6, 30_000), (60, 5_000)] {
            let text = vec![phrase; repeats].join(" ");
            let mut samples = [0.0; 9];
            for sample in &mut samples {
                let start = Instant::now();
                for _ in 0..iterations {
                    black_box(preview_tail(black_box(&text), 128));
                }
                *sample = start.elapsed().as_secs_f64() * 1e9 / f64::from(iterations);
            }
            samples.sort_by(f64::total_cmp);
            eprintln!("{} characters, median {:.0} ns/call", text.chars().count(), samples[4]);
        }
    }
}
