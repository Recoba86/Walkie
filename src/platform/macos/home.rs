// SPDX-License-Identifier: GPL-3.0-or-later
//
// Native macOS AppKit Sidebar Window (`880×640`) for Walkie v0.2:
// - Left Sidebar navigation: Home, History, Styles, Snippets, Vocabulary,
//   Languages, Settings
// - Supports System / Light / Dark appearance
// - Custom dark hero card + 7-day weekly bar chart + native CoreText RTL/LTR
//   Persian & English rendering in History and 3-way Style previews.
// - Closing the window hides it (`orderOut`) so Walkie stays resident in the
//   menu bar.

use std::cell::{Cell, RefCell};
use std::sync::mpsc::Sender;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSBackingStoreType, NSBezierPath, NSBezelStyle, NSButton, NSButtonType, NSColor,
    NSControlStateValueOff, NSControlStateValueOn, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSImageView, NSLineBreakMode, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSPopUpButton, NSScrollView, NSSegmentedControl,
    NSTextAlignment, NSTextField, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
    NSWritingDirection,
};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};

use crate::ai_polish::{AiPolishConfig, AiProvider};
use crate::app::{Cmd, Event, View};
use crate::config::{DeliveryMode, ThemeMode};
use crate::history::{self, HistoryEntry, WeeklyStats};
use crate::langs;
use crate::platform::macos::tray::ns_image_from_rgba;
use crate::platform::png;
use crate::polish::{AppCategory, VOCAB_PACKS, WritingStyle};

const WIN_W: f64 = 880.0;
const WIN_H: f64 = 640.0;
const SIDEBAR_W: f64 = 192.0;
const CONTENT_X: f64 = SIDEBAR_W + 16.0;
const CONTENT_W: f64 = WIN_W - SIDEBAR_W - 32.0;

const NAV_TITLES: &[&str] = &[
    "Home",
    "History",
    "Styles",
    "Snippets",
    "Vocabulary",
    "Languages",
    "Settings",
];

// ---------------------------------------------------------------------------
// Custom drawn views (Hero Card & 7-Day Weekly Bar Chart)
// ---------------------------------------------------------------------------

struct HeroIvars;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HeroIvars]
    struct HeroCardView;

    impl HeroCardView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.086, 0.086, 0.11, 1.0);
            bg.setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 14.0, 14.0).fill();

            // Subtle warm ambient glow on the right side
            let glow = NSColor::colorWithSRGBRed_green_blue_alpha(0.95, 0.48, 0.16, 0.14);
            glow.setFill();
            let orb = NSRect::new(
                NSPoint::new(b.size.width - 130.0, b.size.height * 0.5 - 48.0),
                NSSize::new(96.0, 96.0),
            );
            NSBezierPath::bezierPathWithOvalInRect(orb).fill();

            let ring = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.54, 0.22, 0.55);
            ring.setStroke();
            let r1 = NSRect::new(
                NSPoint::new(b.size.width - 114.0, b.size.height * 0.5 - 32.0),
                NSSize::new(64.0, 64.0),
            );
            let p1 = NSBezierPath::bezierPathWithOvalInRect(r1);
            p1.setLineWidth(1.5);
            p1.stroke();
        }
    }
);

impl HeroCardView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(HeroIvars);
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }
}

struct SurfaceCardIvars;

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = SurfaceCardIvars]
    struct SurfaceCardView;

    impl SurfaceCardView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let b = self.bounds();
            NSColor::controlBackgroundColor().setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 10.0, 10.0).fill();
            NSColor::separatorColor().setStroke();
            let inset = NSRect::new(
                NSPoint::new(0.5, 0.5),
                NSSize::new((b.size.width - 1.0).max(1.0), (b.size.height - 1.0).max(1.0)),
            );
            let p = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(inset, 9.5, 9.5);
            p.setLineWidth(1.0);
            p.stroke();
        }
    }
);

impl SurfaceCardView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(SurfaceCardIvars);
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

            let bar_w = 18.0;
            let gap = 10.0;
            let max_h = (b.size.height - 22.0).max(10.0);

            for i in 0..7 {
                let x = 4.0 + i as f64 * (bar_w + gap);
                let frac = (counts[i] as f64 / max_val).clamp(0.0, 1.0);
                let h = (6.0 + frac * (max_h - 6.0)).clamp(6.0, max_h);
                let color = if i == 6 {
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.92, 0.48, 0.16, 1.0)
                } else {
                    NSColor::tertiaryLabelColor()
                };
                color.setFill();
                let rect = NSRect::new(NSPoint::new(x, 18.0), NSSize::new(bar_w, h));
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, 4.0, 4.0).fill();

                let lbl = labels[i].as_str();
                draw_small_centered(lbl, x, 2.0, bar_w, i == 6);
            }
        }
    }
);

fn draw_small_centered(text: &str, x: f64, y: f64, w: f64, bold: bool) {
    let font = if bold {
        NSFont::boldSystemFontOfSize(10.5)
    } else {
        NSFont::systemFontOfSize(10.5)
    };
    let color = if bold {
        NSColor::labelColor()
    } else {
        NSColor::secondaryLabelColor()
    };
    let para = NSMutableParagraphStyle::new();
    para.setAlignment(NSTextAlignment::Center);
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
        attr.drawInRect(NSRect::new(NSPoint::new(x, y), NSSize::new(w, 14.0)));
    }
}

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
    hist_category: Cell<usize>, // 0 = All, 1..=6 = AppCategory::ALL[i-1]
    selected_history_id: Cell<Option<u64>>,
    filtered_history: RefCell<Vec<HistoryEntry>>,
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
        #[unsafe(method(onNavClick:))]
        fn on_nav_click(&self, sender: Option<&NSButton>) {
            let Some(btn) = sender else { return };
            let idx = btn.tag().max(0) as usize;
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

        #[unsafe(method(onSelectHistoryRow:))]
        fn on_select_history_row(&self, sender: Option<&NSButton>) {
            let Some(btn) = sender else { return };
            let id = btn.tag() as u64;
            self.ivars().selected_history_id.set(Some(id));
            HOME.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    refresh_history_detail(state);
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
                let Some(state) = cell.borrow().as_ref().map(|_| ()) else { return };
                let _ = state;
                let guard = cell.borrow();
                let s = guard.as_ref().unwrap();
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

        // --- Styles & AI Polish actions ---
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

        #[unsafe(method(onSaveAiPolish:))]
        fn on_save_ai_polish(&self, _sender: Option<&AnyObject>) {
            HOME.with(|cell| {
                let guard = cell.borrow();
                let Some(s) = guard.as_ref() else { return };
                let enabled = s.ai_enable_chk.state() == NSControlStateValueOn;
                let enhance_clean = s.ai_clean_chk.state() == NSControlStateValueOn;
                let provider = if s.ai_provider_pop.indexOfSelectedItem() == 1 {
                    AiProvider::OpenAiCompat
                } else {
                    AiProvider::Ollama
                };
                let endpoint = s.ai_endpoint_field.stringValue().to_string();
                let model = s.ai_model_field.stringValue().to_string();
                let api_key_env = s.ai_env_field.stringValue().to_string();
                let _ = self.ivars().tx.send(Event::Cmd(Cmd::SaveAiPolish(Box::new(AiPolishConfig {
                    enabled,
                    provider,
                    endpoint,
                    model,
                    api_key_env,
                    enhance_clean,
                }))));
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

        // --- Settings tab actions ---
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

impl HomeTarget {
    fn new(mtm: MainThreadMarker, tx: Sender<Event>) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(HomeTargetIvars {
            tx,
            tab: Cell::new(0),
            hist_category: Cell::new(0),
            selected_history_id: Cell::new(None),
            filtered_history: RefCell::new(Vec::new()),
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
    nav_buttons: Vec<Retained<NSButton>>,
    panes: Vec<Retained<NSView>>,

    // Home pane widgets
    status_pill: Retained<NSTextField>,
    hero_chord_lbl: Retained<NSTextField>,
    hero_detail_lbl: Retained<NSTextField>,
    perm_banner: Retained<SurfaceCardView>,
    perm_label: Retained<NSTextField>,
    stat_words_lbl: Retained<NSTextField>,
    stat_dicts_lbl: Retained<NSTextField>,
    stat_wpm_lbl: Retained<NSTextField>,
    weekly_bars: Retained<WeeklyBarsView>,
    quick_style_seg: Retained<NSSegmentedControl>,
    recent_labels: Vec<Retained<NSTextField>>,
    recent_copy_btns: Vec<Retained<NSButton>>,

    // History pane widgets
    hist_enable_chk: Retained<NSButton>,
    hist_raw_chk: Retained<NSButton>,
    hist_search_field: Retained<NSTextField>,
    hist_scroll: Retained<NSScrollView>,
    hist_detail_meta: Retained<NSTextField>,
    hist_detail_text: Retained<NSTextField>,
    hist_detail_note: Retained<NSTextField>,

    // Styles pane widgets
    style_segs: Vec<Retained<NSSegmentedControl>>,
    ai_enable_chk: Retained<NSButton>,
    ai_clean_chk: Retained<NSButton>,
    ai_provider_pop: Retained<NSPopUpButton>,
    ai_endpoint_field: Retained<NSTextField>,
    ai_model_field: Retained<NSTextField>,
    ai_env_field: Retained<NSTextField>,

    // Vocabulary pane widgets
    latinize_chk: Retained<NSButton>,
    pack_chks: Vec<Retained<NSButton>>,
    vocab_from_field: Retained<NSTextField>,
    vocab_to_field: Retained<NSTextField>,
    vocab_scroll: Retained<NSScrollView>,

    // Snippets pane widgets
    snip_trigger_field: Retained<NSTextField>,
    snip_expand_field: Retained<NSTextField>,
    snip_scroll: Retained<NSScrollView>,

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
        let accent = NSColor::colorWithSRGBRed_green_blue_alpha(0.95, 0.45, 0.14, 1.0);
        let white = NSColor::colorWithSRGBRed_green_blue_alpha(0.96, 0.96, 0.98, 1.0);
        let hero_muted = NSColor::colorWithSRGBRed_green_blue_alpha(0.72, 0.74, 0.80, 1.0);

        // --- Left Sidebar ---
        let sidebar = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(8.0, 8.0), NSSize::new(SIDEBAR_W - 8.0, WIN_H - 16.0)),
        );
        if let Some(img) = png::idle().and_then(|r| ns_image_from_rgba(r, 32.0)) {
            let iv = NSImageView::initWithFrame(
                mtm.alloc(),
                NSRect::new(NSPoint::new(14.0, WIN_H - 64.0), NSSize::new(32.0, 32.0)),
            );
            iv.setImage(Some(&img));
            sidebar.addSubview(&iv);
        }
        let brand = make_label(
            mtm,
            NSRect::new(NSPoint::new(54.0, WIN_H - 59.0), NSSize::new(120.0, 24.0)),
            "Walkie",
            17.0,
            true,
            &primary,
        );
        sidebar.addSubview(&brand);

        let mut nav_buttons = Vec::with_capacity(NAV_TITLES.len());
        for (i, title) in NAV_TITLES.iter().enumerate() {
            let y = WIN_H - 114.0 - (i as f64) * 38.0;
            let btn = make_button(
                mtm,
                NSRect::new(NSPoint::new(12.0, y), NSSize::new(SIDEBAR_W - 32.0, 30.0)),
                title,
                &target,
                sel!(onNavClick:),
            );
            btn.setTag(i as isize);
            sidebar.addSubview(&btn);
            nav_buttons.push(btn);
        }

        let ver = make_label(
            mtm,
            NSRect::new(NSPoint::new(14.0, 16.0), NSSize::new(SIDEBAR_W - 32.0, 34.0)),
            concat!("Walkie v", env!("CARGO_PKG_VERSION"), "\n100% Offline · GPL-3.0"),
            10.5,
            false,
            &muted,
        );
        ver.setMaximumNumberOfLines(2);
        sidebar.addSubview(&ver);
        root.addSubview(&sidebar);

        let pane_rect = NSRect::new(NSPoint::new(CONTENT_X, 12.0), NSSize::new(CONTENT_W, WIN_H - 24.0));
        let ph = pane_rect.size.height;
        let pw = pane_rect.size.width;

        // ===================================================================
        // PANE 0: HOME
        // ===================================================================
        let p_home = NSView::initWithFrame(mtm.alloc(), pane_rect);
        let home_h1 = make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 32.0), NSSize::new(340.0, 28.0)),
            "Walkie Dictation",
            22.0,
            true,
            &primary,
        );
        let status_pill = make_label(
            mtm,
            NSRect::new(NSPoint::new(pw - 240.0, ph - 28.0), NSSize::new(240.0, 22.0)),
            "● Ready",
            12.5,
            true,
            &accent,
        );
        status_pill.setAlignment(NSTextAlignment::Right);
        p_home.addSubview(&home_h1);
        p_home.addSubview(&status_pill);

        // Hero Hold-to-Talk Banner
        let hero = HeroCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 172.0), NSSize::new(pw, 126.0)),
        );
        let h_kicker = make_label(
            mtm,
            NSRect::new(NSPoint::new(22.0, 92.0), NSSize::new(360.0, 16.0)),
            "HOLD TO TALK · TAP TWICE FOR HANDS-FREE",
            10.5,
            true,
            &accent,
        );
        let hero_chord_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(22.0, 52.0), NSSize::new(pw - 160.0, 34.0)),
            "Hold Ctrl+Opt+D and talk.",
            22.0,
            true,
            &white,
        );
        let hero_detail_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(22.0, 16.0), NSSize::new(pw - 160.0, 32.0)),
            "Speak Persian or English in any app. Release to type at your cursor.",
            12.0,
            false,
            &hero_muted,
        );
        hero_detail_lbl.setMaximumNumberOfLines(2);
        hero.addSubview(&h_kicker);
        hero.addSubview(&hero_chord_lbl);
        hero.addSubview(&hero_detail_lbl);
        p_home.addSubview(&hero);

        // Permissions warning banner (shown only when Mic/Accessibility missing)
        let perm_banner = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 218.0), NSSize::new(pw, 38.0)),
        );
        let perm_label = make_label(
            mtm,
            NSRect::new(NSPoint::new(12.0, 10.0), NSSize::new(pw - 220.0, 18.0)),
            "",
            12.0,
            true,
            &accent,
        );
        let perm_fix = make_button(
            mtm,
            NSRect::new(NSPoint::new(pw - 196.0, 5.0), NSSize::new(112.0, 26.0)),
            "Fix Permissions",
            &target,
            sel!(onOpenSettingsModal:),
        );
        let perm_recheck = make_button(
            mtm,
            NSRect::new(NSPoint::new(pw - 80.0, 5.0), NSSize::new(72.0, 26.0)),
            "Recheck",
            &target,
            sel!(onRecheckPermissions:),
        );
        perm_banner.addSubview(&perm_label);
        perm_banner.addSubview(&perm_fix);
        perm_banner.addSubview(&perm_recheck);
        perm_banner.setHidden(true);
        p_home.addSubview(&perm_banner);

        // Two-column mid row: Weekly Stats Card (left) + Quick Style Card (right)
        let mid_y = ph - 384.0;
        let card_h = 156.0;
        let left_w = (pw - 14.0) * 0.56;
        let right_w = pw - 14.0 - left_w;

        let stats_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(0.0, mid_y), NSSize::new(left_w, card_h)),
        );
        stats_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(14.0, card_h - 26.0), NSSize::new(160.0, 18.0)),
            "This week (local)",
            12.5,
            true,
            &primary,
        ));
        let stat_words_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(14.0, card_h - 60.0), NSSize::new(110.0, 28.0)),
            "0",
            20.0,
            true,
            &primary,
        );
        let stat_dicts_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(130.0, card_h - 60.0), NSSize::new(90.0, 28.0)),
            "0",
            20.0,
            true,
            &primary,
        );
        let stat_wpm_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(230.0, card_h - 60.0), NSSize::new(100.0, 28.0)),
            "0",
            20.0,
            true,
            &primary,
        );
        stats_card.addSubview(&stat_words_lbl);
        stats_card.addSubview(&stat_dicts_lbl);
        stats_card.addSubview(&stat_wpm_lbl);
        stats_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(14.0, card_h - 76.0), NSSize::new(110.0, 16.0)),
            "words",
            11.0,
            false,
            &muted,
        ));
        stats_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(130.0, card_h - 76.0), NSSize::new(90.0, 16.0)),
            "dictations",
            11.0,
            false,
            &muted,
        ));
        stats_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(230.0, card_h - 76.0), NSSize::new(100.0, 16.0)),
            "words / min",
            11.0,
            false,
            &muted,
        ));
        let weekly_bars = WeeklyBarsView::new(
            mtm,
            NSRect::new(NSPoint::new(12.0, 10.0), NSSize::new(left_w - 24.0, 62.0)),
        );
        stats_card.addSubview(&weekly_bars);
        p_home.addSubview(&stats_card);

        let style_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(left_w + 14.0, mid_y), NSSize::new(right_w, card_h)),
        );
        style_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(14.0, card_h - 26.0), NSSize::new(180.0, 18.0)),
            "Default writing style",
            12.5,
            true,
            &primary,
        ));
        let quick_style_seg = NSSegmentedControl::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(14.0, card_h - 66.0), NSSize::new(right_w - 28.0, 28.0)),
        );
        quick_style_seg.setSegmentCount(3);
        quick_style_seg.setLabel_forSegment(&NSString::from_str("As spoken"), 0);
        quick_style_seg.setLabel_forSegment(&NSString::from_str("Clean"), 1);
        quick_style_seg.setLabel_forSegment(&NSString::from_str("Formal"), 2);
        let qsw = (right_w - 34.0) / 3.0;
        for s_i in 0..3 {
            quick_style_seg.setWidth_forSegment(qsw, s_i);
        }
        unsafe {
            quick_style_seg.setTarget(Some(&target));
            quick_style_seg.setAction(Some(sel!(onQuickStyleChanged:)));
        }
        style_card.addSubview(&quick_style_seg);
        let style_note = make_label(
            mtm,
            NSRect::new(NSPoint::new(14.0, 42.0), NSSize::new(right_w - 28.0, 40.0)),
            "Clean fixes Persian ZWNJ & converts enabled English terms offline. Customize per app in Styles.",
            11.0,
            false,
            &muted,
        );
        style_note.setMaximumNumberOfLines(3);
        style_card.addSubview(&style_note);
        let copy_last_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(14.0, 10.0), NSSize::new(right_w - 28.0, 26.0)),
            "Copy Last Dictation",
            &target,
            sel!(onCopyLast:),
        );
        style_card.addSubview(&copy_last_btn);
        p_home.addSubview(&style_card);

        // Recent dictations (up to 4 rows)
        p_home.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, mid_y - 30.0), NSSize::new(200.0, 20.0)),
            "Recent dictations",
            13.5,
            true,
            &primary,
        ));
        let mut recent_labels = Vec::new();
        let mut recent_copy_btns = Vec::new();
        for i in 0..4 {
            let y = mid_y - 68.0 - (i as f64) * 42.0;
            let row_card = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(0.0, y), NSSize::new(pw, 36.0)),
            );
            let lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(12.0, 8.0), NSSize::new(pw - 92.0, 20.0)),
                if i == 0 {
                    "No dictations yet — hold your shortcut and speak."
                } else {
                    ""
                },
                12.5,
                false,
                &primary,
            );
            lbl.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            let cp = make_button(
                mtm,
                NSRect::new(NSPoint::new(pw - 72.0, 5.0), NSSize::new(62.0, 26.0)),
                "Copy",
                &target,
                sel!(onCopyRecent:),
            );
            cp.setTag(i as isize);
            cp.setHidden(true);
            row_card.addSubview(&lbl);
            row_card.addSubview(&cp);
            p_home.addSubview(&row_card);
            recent_labels.push(lbl);
            recent_copy_btns.push(cp);
        }

        // ===================================================================
        // PANE 1: HISTORY
        // ===================================================================
        let p_hist = NSView::initWithFrame(mtm.alloc(), pane_rect);
        p_hist.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 32.0), NSSize::new(220.0, 28.0)),
            "History",
            22.0,
            true,
            &primary,
        ));
        let clear_hist_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(pw - 116.0, ph - 32.0), NSSize::new(116.0, 28.0)),
            "Clear History",
            &target,
            sel!(onClearHistory:),
        );
        p_hist.addSubview(&clear_hist_btn);

        let hist_enable_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 62.0), NSSize::new(340.0, 22.0)),
            "Save history locally on this Mac (opt-in, stays offline)",
            &target,
            sel!(onHistoryPolicyChanged:),
        );
        let hist_raw_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(350.0, ph - 62.0), NSSize::new(260.0, 22.0)),
            "Also keep raw pre-polish text",
            &target,
            sel!(onHistoryPolicyChanged:),
        );
        p_hist.addSubview(&hist_enable_chk);
        p_hist.addSubview(&hist_raw_chk);

        let hist_search_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, ph - 98.0), NSSize::new(240.0, 26.0)),
        );
        hist_search_field.setPlaceholderString(Some(&NSString::from_str("Search dictations…")));
        unsafe {
            hist_search_field.setTarget(Some(&target));
            hist_search_field.setAction(Some(sel!(onHistorySearch:)));
        }
        p_hist.addSubview(&hist_search_field);

        let hist_filter = NSSegmentedControl::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(248.0, ph - 99.0), NSSize::new(pw - 248.0, 28.0)),
        );
        hist_filter.setSegmentCount(7);
        let flabels = ["All", "Email", "Chat", "Notes", "Code", "Term", "Other"];
        let fw = (pw - 256.0) / 7.0;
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

        let list_w = (pw - 14.0) * 0.54;
        let det_w = pw - 14.0 - list_w;
        let body_h = ph - 114.0;

        let hist_scroll = NSScrollView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(list_w, body_h)),
        );
        hist_scroll.setHasVerticalScroller(true);
        hist_scroll.setDrawsBackground(false);
        p_hist.addSubview(&hist_scroll);

        let detail_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(list_w + 14.0, 0.0), NSSize::new(det_w, body_h)),
        );
        let hist_detail_meta = make_label(
            mtm,
            NSRect::new(NSPoint::new(14.0, body_h - 40.0), NSSize::new(det_w - 28.0, 28.0)),
            "Select a dictation to inspect or copy.",
            12.0,
            true,
            &muted,
        );
        hist_detail_meta.setMaximumNumberOfLines(2);
        let hist_detail_text = make_label(
            mtm,
            NSRect::new(NSPoint::new(14.0, 92.0), NSSize::new(det_w - 28.0, body_h - 140.0)),
            "",
            14.5,
            false,
            &primary,
        );
        hist_detail_text.setMaximumNumberOfLines(0);
        hist_detail_text.setSelectable(true);
        let hist_detail_note = make_label(
            mtm,
            NSRect::new(NSPoint::new(14.0, 48.0), NSSize::new(det_w - 28.0, 38.0)),
            "",
            11.0,
            false,
            &muted,
        );
        hist_detail_note.setMaximumNumberOfLines(2);
        let det_copy = make_button(
            mtm,
            NSRect::new(NSPoint::new(14.0, 12.0), NSSize::new(det_w - 108.0, 30.0)),
            "Copy",
            &target,
            sel!(onCopySelectedHistory:),
        );
        let det_del = make_button(
            mtm,
            NSRect::new(NSPoint::new(det_w - 86.0, 12.0), NSSize::new(72.0, 30.0)),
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
        // PANE 2: STYLES & OPTIONAL AI POLISH
        // ===================================================================
        let p_styles = NSView::initWithFrame(mtm.alloc(), pane_rect);
        p_styles.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 32.0), NSSize::new(360.0, 28.0)),
            "Writing Styles (Per App)",
            22.0,
            true,
            &primary,
        ));
        p_styles.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 54.0), NSSize::new(pw, 18.0)),
            "Choose how Walkie formats text in each kind of app. Clean works 100% offline; Formal uses optional AI Polish when enabled.",
            11.5,
            false,
            &muted,
        ));

        let cat_w = (pw - 14.0) * 0.56;
        let ex_w = pw - 14.0 - cat_w;
        let mut style_segs = Vec::new();
        for (i, cat) in AppCategory::ALL.iter().enumerate() {
            let y = ph - 126.0 - (i as f64) * 68.0;
            let card = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(0.0, y), NSSize::new(cat_w, 60.0)),
            );
            card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(12.0, 36.0), NSSize::new(170.0, 18.0)),
                cat.label(),
                12.5,
                true,
                &primary,
            ));
            card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(12.0, 8.0), NSSize::new(cat_w - 24.0, 16.0)),
                cat.subtitle(),
                10.5,
                false,
                &muted,
            ));
            let seg = NSSegmentedControl::initWithFrame(
                mtm.alloc(),
                NSRect::new(NSPoint::new(cat_w - 208.0, 29.0), NSSize::new(196.0, 24.0)),
            );
            seg.setSegmentCount(3);
            seg.setLabel_forSegment(&NSString::from_str("As spoken"), 0);
            seg.setLabel_forSegment(&NSString::from_str("Clean"), 1);
            seg.setLabel_forSegment(&NSString::from_str("Formal"), 2);
            for k in 0..3 {
                seg.setWidth_forSegment(64.0, k);
            }
            seg.setTag(i as isize);
            unsafe {
                seg.setTarget(Some(&target));
                seg.setAction(Some(sel!(onCategoryStyleChanged:)));
            }
            card.addSubview(&seg);
            p_styles.addSubview(&card);
            style_segs.push(seg);
        }

        // Right column: 3-way Persian comparison card + Optional AI Polish box
        let ex_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(cat_w + 14.0, ph - 266.0), NSSize::new(ex_w, 200.0)),
        );
        ex_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(12.0, 174.0), NSSize::new(ex_w - 24.0, 18.0)),
            "Same sentence, three ways",
            12.5,
            true,
            &primary,
        ));
        let ex_body = make_label(
            mtm,
            NSRect::new(NSPoint::new(12.0, 10.0), NSSize::new(ex_w - 24.0, 160.0)),
            "",
            12.0,
            false,
            &primary,
        );
        ex_body.setMaximumNumberOfLines(0);
        set_natural_bidi_text(
            &ex_body,
            "AS SPOKEN:\nسلام می تونیم کد رو روی گیت هاب بذاریم\n\nCLEAN (آفلاین):\nسلام، می‌تونیم کد رو روی GitHub بذاریم\n\nFORMAL (با AI اختیاری):\nسلام، آیا می‌توانیم کد را روی GitHub قرار دهیم؟",
            11.5,
        );
        ex_card.addSubview(&ex_body);
        p_styles.addSubview(&ex_card);

        let ai_card = SurfaceCardView::new(
            mtm,
            NSRect::new(NSPoint::new(cat_w + 14.0, 8.0), NSSize::new(ex_w, ph - 284.0)),
        );
        let ah = ph - 284.0;
        ai_card.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(12.0, ah - 26.0), NSSize::new(ex_w - 24.0, 18.0)),
            "Optional AI Polish (BYOK / Local Ollama)",
            12.0,
            true,
            &accent,
        ));
        let ai_enable_chk = NSButton::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(12.0, ah - 54.0), NSSize::new(ex_w - 24.0, 20.0)),
        );
        ai_enable_chk.setButtonType(NSButtonType::Switch);
        ai_enable_chk.setTitle(&NSString::from_str("Enable AI Polish (3.5 s cap)"));
        ai_card.addSubview(&ai_enable_chk);

        let ai_clean_chk = NSButton::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(12.0, ah - 78.0), NSSize::new(ex_w - 24.0, 20.0)),
        );
        ai_clean_chk.setButtonType(NSButtonType::Switch);
        ai_clean_chk.setTitle(&NSString::from_str("Also enhance Clean style"));
        ai_card.addSubview(&ai_clean_chk);

        let ai_provider_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(12.0, ah - 110.0), NSSize::new(ex_w - 24.0, 24.0)),
            false,
        );
        ai_provider_pop.addItemWithTitle(&NSString::from_str(AiProvider::Ollama.label()));
        ai_provider_pop.addItemWithTitle(&NSString::from_str(AiProvider::OpenAiCompat.label()));
        ai_card.addSubview(&ai_provider_pop);

        let ai_endpoint_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(12.0, ah - 144.0), NSSize::new(ex_w - 24.0, 24.0)),
        );
        ai_endpoint_field.setPlaceholderString(Some(&NSString::from_str("Endpoint URL")));
        ai_card.addSubview(&ai_endpoint_field);

        let ai_model_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(12.0, ah - 176.0), NSSize::new(ex_w - 24.0, 24.0)),
        );
        ai_model_field.setPlaceholderString(Some(&NSString::from_str("Model name (e.g. qwen2.5:3b)")));
        ai_card.addSubview(&ai_model_field);

        let ai_env_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(12.0, ah - 208.0), NSSize::new(ex_w - 24.0, 24.0)),
        );
        ai_env_field.setPlaceholderString(Some(&NSString::from_str("API key env var (e.g. OPENAI_API_KEY)")));
        ai_card.addSubview(&ai_env_field);

        let ai_save_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(12.0, 12.0), NSSize::new(ex_w - 24.0, 28.0)),
            "Save AI Settings",
            &target,
            sel!(onSaveAiPolish:),
        );
        ai_card.addSubview(&ai_save_btn);
        p_styles.addSubview(&ai_card);
        p_styles.setHidden(true);

        // ===================================================================
        // PANE 3: SNIPPETS
        // ===================================================================
        let p_snip = NSView::initWithFrame(mtm.alloc(), pane_rect);
        p_snip.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 32.0), NSSize::new(260.0, 28.0)),
            "Voice Snippets",
            22.0,
            true,
            &primary,
        ));
        p_snip.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 54.0), NSSize::new(pw, 18.0)),
            "Say a short trigger phrase and Walkie expands it automatically (e.g. \"ایمیل من\" → your email).",
            12.0,
            false,
            &muted,
        ));
        let snip_trigger_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, ph - 92.0), NSSize::new(200.0, 26.0)),
        );
        snip_trigger_field.setPlaceholderString(Some(&NSString::from_str("Trigger phrase…")));
        let snip_expand_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(208.0, ph - 92.0), NSSize::new(pw - 304.0, 26.0)),
        );
        snip_expand_field.setPlaceholderString(Some(&NSString::from_str("Expanded text…")));
        let snip_add = make_button(
            mtm,
            NSRect::new(NSPoint::new(pw - 88.0, ph - 93.0), NSSize::new(88.0, 28.0)),
            "Add",
            &target,
            sel!(onAddSnippet:),
        );
        p_snip.addSubview(&snip_trigger_field);
        p_snip.addSubview(&snip_expand_field);
        p_snip.addSubview(&snip_add);

        let snip_scroll = NSScrollView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, ph - 108.0)),
        );
        snip_scroll.setHasVerticalScroller(true);
        snip_scroll.setDrawsBackground(false);
        p_snip.addSubview(&snip_scroll);
        p_snip.setHidden(true);

        // ===================================================================
        // PANE 4: VOCABULARY & BUILT-IN PACKS
        // ===================================================================
        let p_vocab = NSView::initWithFrame(mtm.alloc(), pane_rect);
        p_vocab.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 32.0), NSSize::new(360.0, 28.0)),
            "Vocabulary & English Terms",
            22.0,
            true,
            &primary,
        ));
        let latinize_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 64.0), NSSize::new(pw, 24.0)),
            "Convert English tech terms & proper nouns to Latin script (GitHub, GPT, Opus, Skill…)",
            &target,
            sel!(onToggleLatinize:),
        );
        p_vocab.addSubview(&latinize_chk);

        p_vocab.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 94.0), NSSize::new(320.0, 20.0)),
            "Built-in Vocabulary Packs (one-click toggle)",
            13.0,
            true,
            &accent,
        ));

        let mut pack_chks = Vec::new();
        for (i, pack) in VOCAB_PACKS.iter().enumerate() {
            let y = ph - 144.0 - (i as f64) * 48.0;
            let card = SurfaceCardView::new(
                mtm,
                NSRect::new(NSPoint::new(0.0, y), NSSize::new(pw, 42.0)),
            );
            let chk = make_checkbox(
                mtm,
                NSRect::new(NSPoint::new(12.0, 18.0), NSSize::new(pw - 24.0, 20.0)),
                &format!("{} ({} terms)", pack.name, pack.entries.len()),
                &target,
                sel!(onToggleVocabPack:),
            );
            chk.setTag(i as isize);
            card.addSubview(&chk);
            card.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(30.0, 3.0), NSSize::new(pw - 42.0, 15.0)),
                pack.description,
                10.5,
                false,
                &muted,
            ));
            p_vocab.addSubview(&card);
            pack_chks.push(chk);
        }

        let cust_top = ph - 362.0;
        p_vocab.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, cust_top), NSSize::new(340.0, 20.0)),
            "Custom Vocabulary Overrides (highest priority)",
            13.0,
            true,
            &accent,
        ));
        let vocab_from_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, cust_top - 34.0), NSSize::new(220.0, 26.0)),
        );
        vocab_from_field.setPlaceholderString(Some(&NSString::from_str("Spoken (e.g. اوتر)")));
        let vocab_to_field = NSTextField::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(228.0, cust_top - 34.0), NSSize::new(pw - 324.0, 26.0)),
        );
        vocab_to_field.setPlaceholderString(Some(&NSString::from_str("Write as (e.g. Utterfinch)")));
        let vocab_add = make_button(
            mtm,
            NSRect::new(NSPoint::new(pw - 88.0, cust_top - 35.0), NSSize::new(88.0, 28.0)),
            "Add",
            &target,
            sel!(onAddVocab:),
        );
        p_vocab.addSubview(&vocab_from_field);
        p_vocab.addSubview(&vocab_to_field);
        p_vocab.addSubview(&vocab_add);

        let vocab_scroll = NSScrollView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, cust_top - 46.0)),
        );
        vocab_scroll.setHasVerticalScroller(true);
        vocab_scroll.setDrawsBackground(false);
        p_vocab.addSubview(&vocab_scroll);
        p_vocab.setHidden(true);

        // ===================================================================
        // PANE 5: LANGUAGES
        // ===================================================================
        let p_langs = NSView::initWithFrame(mtm.alloc(), pane_rect);
        p_langs.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 32.0), NSSize::new(260.0, 28.0)),
            "Languages & Packs",
            22.0,
            true,
            &primary,
        ));
        p_langs.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 66.0), NSSize::new(130.0, 20.0)),
            "Language mode:",
            12.5,
            true,
            &primary,
        ));
        let lang_mode_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(134.0, ph - 70.0), NSSize::new(300.0, 26.0)),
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
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(pw, ph - 84.0)),
        );
        langs_scroll.setHasVerticalScroller(true);
        langs_scroll.setDrawsBackground(false);
        let row_h = 52.0;
        let total_h = (langs::PACKS.len() as f64 * row_h + 12.0).max(ph - 84.0);
        let doc_w = pw - 18.0;
        let langs_doc = NSView::initWithFrame(
            mtm.alloc(),
            NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(doc_w, total_h)),
        );
        let mut pack_rows = Vec::with_capacity(langs::PACKS.len());
        for (i, pack) in langs::PACKS.iter().enumerate() {
            let y = total_h - ((i + 1) as f64) * row_h - 4.0;
            langs_doc.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(6.0, y + 24.0), NSSize::new(340.0, 20.0)),
                pack.name,
                13.0,
                true,
                &primary,
            ));
            langs_doc.addSubview(&make_label(
                mtm,
                NSRect::new(NSPoint::new(6.0, y + 5.0), NSSize::new(340.0, 16.0)),
                &format!("{} · {} MB", pack.langs.join(", "), pack.mb),
                11.0,
                false,
                &muted,
            ));
            let status_label = make_label(
                mtm,
                NSRect::new(NSPoint::new(doc_w - 230.0, y + 14.0), NSSize::new(118.0, 20.0)),
                "",
                11.5,
                false,
                &accent,
            );
            status_label.setAlignment(NSTextAlignment::Right);
            let download_btn = make_button(
                mtm,
                NSRect::new(NSPoint::new(doc_w - 104.0, y + 10.0), NSSize::new(98.0, 28.0)),
                "Download",
                &target,
                sel!(onDownloadPack:),
            );
            download_btn.setTag(i as isize);
            let remove_btn = make_button(
                mtm,
                NSRect::new(NSPoint::new(doc_w - 104.0, y + 10.0), NSSize::new(98.0, 28.0)),
                "Remove",
                &target,
                sel!(onRemovePack:),
            );
            remove_btn.setTag(i as isize);
            remove_btn.setHidden(true);
            langs_doc.addSubview(&status_label);
            langs_doc.addSubview(&download_btn);
            langs_doc.addSubview(&remove_btn);
            pack_rows.push(PackRowWidgets { file: pack.file, status_label, download_btn, remove_btn });
        }
        langs_scroll.setDocumentView(Some(&langs_doc));
        if let Some(doc) = langs_scroll.documentView() {
            doc.scrollPoint(NSPoint::new(0.0, total_h));
        }
        p_langs.addSubview(&langs_scroll);
        p_langs.setHidden(true);

        // ===================================================================
        // PANE 6: SETTINGS
        // ===================================================================
        let p_set = NSView::initWithFrame(mtm.alloc(), pane_rect);
        p_set.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 32.0), NSSize::new(260.0, 28.0)),
            "Settings",
            22.0,
            true,
            &primary,
        ));
        let set_chord_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 72.0), NSSize::new(360.0, 22.0)),
            "Current shortcut: Ctrl+Opt+D",
            14.0,
            true,
            &primary,
        );
        let open_rec_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(pw - 240.0, ph - 76.0), NSSize::new(240.0, 30.0)),
            "Change Shortcut & Permissions…",
            &target,
            sel!(onOpenSettingsModal:),
        );
        p_set.addSubview(&set_chord_lbl);
        p_set.addSubview(&open_rec_btn);

        let set_hands_free_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 116.0), NSSize::new(pw, 24.0)),
            "Double-tap shortcut to latch Hands-Free mode (Esc cancels)",
            &target,
            sel!(onToggleHandsFree:),
        );
        let set_sound_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 146.0), NSSize::new(pw, 24.0)),
            "Play subtle sound cues on start / hands-free / finish / cancel",
            &target,
            sel!(onToggleSound:),
        );
        let set_live_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 176.0), NSSize::new(pw, 24.0)),
            "Show live preview card while speaking",
            &target,
            sel!(onToggleLive:),
        );
        let set_autostart_chk = make_checkbox(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 206.0), NSSize::new(pw, 24.0)),
            "Start Walkie at login",
            &target,
            sel!(onToggleAutostart:),
        );
        p_set.addSubview(&set_hands_free_chk);
        p_set.addSubview(&set_sound_chk);
        p_set.addSubview(&set_live_chk);
        p_set.addSubview(&set_autostart_chk);

        p_set.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 248.0), NSSize::new(140.0, 20.0)),
            "Text delivery:",
            12.5,
            true,
            &primary,
        ));
        let set_delivery_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(146.0, ph - 252.0), NSSize::new(320.0, 26.0)),
            false,
        );
        set_delivery_pop.addItemWithTitle(&NSString::from_str(DeliveryMode::DirectType.label()));
        set_delivery_pop.addItemWithTitle(&NSString::from_str(DeliveryMode::ClipboardPaste.label()));
        unsafe {
            set_delivery_pop.setTarget(Some(&target));
            set_delivery_pop.setAction(Some(sel!(onDeliveryChanged:)));
        }
        p_set.addSubview(&set_delivery_pop);

        p_set.addSubview(&make_label(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 286.0), NSSize::new(140.0, 20.0)),
            "Appearance:",
            12.5,
            true,
            &primary,
        ));
        let set_theme_pop = NSPopUpButton::initWithFrame_pullsDown(
            mtm.alloc(),
            NSRect::new(NSPoint::new(146.0, ph - 290.0), NSSize::new(200.0, 26.0)),
            false,
        );
        set_theme_pop.addItemWithTitle(&NSString::from_str("System (Auto)"));
        set_theme_pop.addItemWithTitle(&NSString::from_str("Light"));
        set_theme_pop.addItemWithTitle(&NSString::from_str("Dark"));
        unsafe {
            set_theme_pop.setTarget(Some(&target));
            set_theme_pop.setAction(Some(sel!(onThemeChanged:)));
        }
        p_set.addSubview(&set_theme_pop);

        let upd_btn = make_button(
            mtm,
            NSRect::new(NSPoint::new(0.0, ph - 344.0), NSSize::new(172.0, 30.0)),
            "Check for Updates",
            &target,
            sel!(onCheckUpdates:),
        );
        let set_update_lbl = make_label(
            mtm,
            NSRect::new(NSPoint::new(184.0, ph - 338.0), NSSize::new(pw - 184.0, 20.0)),
            concat!("Installed version: v", env!("CARGO_PKG_VERSION")),
            12.0,
            false,
            &muted,
        );
        p_set.addSubview(&upd_btn);
        p_set.addSubview(&set_update_lbl);
        p_set.setHidden(true);

        root.addSubview(&p_home);
        root.addSubview(&p_hist);
        root.addSubview(&p_styles);
        root.addSubview(&p_snip);
        root.addSubview(&p_vocab);
        root.addSubview(&p_langs);
        root.addSubview(&p_set);
        window.setContentView(Some(&root));

        let panes = vec![p_home, p_hist, p_styles, p_snip, p_vocab, p_langs, p_set];
        let state = HomeState {
            window,
            target,
            nav_buttons,
            panes,
            status_pill,
            hero_chord_lbl,
            hero_detail_lbl,
            perm_banner,
            perm_label,
            stat_words_lbl,
            stat_dicts_lbl,
            stat_wpm_lbl,
            weekly_bars,
            quick_style_seg,
            recent_labels,
            recent_copy_btns,
            hist_enable_chk,
            hist_raw_chk,
            hist_search_field,
            hist_scroll,
            hist_detail_meta,
            hist_detail_text,
            hist_detail_note,
            style_segs,
            ai_enable_chk,
            ai_clean_chk,
            ai_provider_pop,
            ai_endpoint_field,
            ai_model_field,
            ai_env_field,
            latinize_chk,
            pack_chks,
            vocab_from_field,
            vocab_to_field,
            vocab_scroll,
            snip_trigger_field,
            snip_expand_field,
            snip_scroll,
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
        LAST_VIEW.with(|v| apply_view(mtm, &state, &v.borrow()));
        *cell.borrow_mut() = Some(state);
    });
}

fn apply_tab(state: &HomeState, idx: usize) {
    for (i, pane) in state.panes.iter().enumerate() {
        pane.setHidden(i != idx);
    }
    for (i, btn) in state.nav_buttons.iter().enumerate() {
        let label = if i == idx {
            format!("▸ {}", NAV_TITLES[i])
        } else {
            NAV_TITLES[i].to_owned()
        };
        btn.setTitle(&NSString::from_str(&label));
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

    // Home
    let lang_tag = if v.lang_mode.eq_ignore_ascii_case("auto") {
        "Auto"
    } else {
        v.lang_mode.as_str()
    };
    state
        .status_pill
        .setStringValue(&NSString::from_str(&format!("● {} · {}", v.status, lang_tag)));
    state
        .hero_chord_lbl
        .setStringValue(&NSString::from_str(&format!("Hold {} and talk.", v.chord)));
    state.hero_detail_lbl.setStringValue(&NSString::from_str(&v.detail));

    if let Some(note) = &v.permission_note {
        state.perm_label.setStringValue(&NSString::from_str(note));
        state.perm_banner.setHidden(false);
    } else {
        state.perm_banner.setHidden(true);
    }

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

    for i in 0..state.recent_labels.len() {
        if let Some(e) = v.history.iter().rev().nth(i) {
            let line = format!("{} · {}  —  {}", e.app_name, history::format_hhmm(e.ts), e.final_text);
            set_natural_bidi_text(&state.recent_labels[i], &line, 12.0);
            state.recent_copy_btns[i].setHidden(false);
        } else {
            let placeholder = if i == 0 {
                "No dictations yet — hold your shortcut and speak."
            } else {
                ""
            };
            state.recent_labels[i].setStringValue(&NSString::from_str(placeholder));
            state.recent_copy_btns[i].setHidden(true);
        }
    }

    // History policy & list
    state.hist_enable_chk.setState(if v.history_enabled {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    state.hist_raw_chk.setState(if v.store_raw_text {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    rebuild_history_list(state, v);

    // Styles & AI
    for (i, cat) in AppCategory::ALL.iter().enumerate() {
        if let Some(seg) = state.style_segs.get(i) {
            seg.setSelectedSegment(v.styles.get(*cat).to_index() as isize);
        }
    }
    state.ai_enable_chk.setState(if v.ai_polish.enabled {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    state.ai_clean_chk.setState(if v.ai_polish.enhance_clean {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    state.ai_provider_pop.selectItemAtIndex(match v.ai_polish.provider {
        AiProvider::Ollama => 0,
        AiProvider::OpenAiCompat => 1,
    });
    if state.ai_endpoint_field.stringValue().to_string().is_empty() {
        state
            .ai_endpoint_field
            .setStringValue(&NSString::from_str(&v.ai_polish.endpoint));
    }
    if state.ai_model_field.stringValue().to_string().is_empty() {
        state
            .ai_model_field
            .setStringValue(&NSString::from_str(&v.ai_polish.model));
    }
    if state.ai_env_field.stringValue().to_string().is_empty() {
        state
            .ai_env_field
            .setStringValue(&NSString::from_str(&v.ai_polish.api_key_env));
    }

    // Vocabulary
    state.latinize_chk.setState(if v.latinize_english_terms {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    for (i, pack) in VOCAB_PACKS.iter().enumerate() {
        if let Some(chk) = state.pack_chks.get(i) {
            let on = v.enabled_vocab_packs.iter().any(|id| id == pack.id);
            chk.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
            chk.setEnabled(v.latinize_english_terms);
        }
    }
    rebuild_vocab_list(mtm, state, v);

    // Snippets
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

    // Settings tab
    state
        .set_chord_lbl
        .setStringValue(&NSString::from_str(&format!("Current shortcut: {}", v.chord)));
    state.set_hands_free_chk.setState(if v.hands_free_double_tap {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    state.set_sound_chk.setState(if v.sound_cues {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    state.set_live_chk.setState(if v.live {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    state.set_autostart_chk.setState(if v.autostart {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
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

    if state.target.ivars().selected_history_id.get().is_none()
        && let Some(first) = filtered.first()
    {
        state.target.ivars().selected_history_id.set(Some(first.id));
    }
    *state.target.ivars().filtered_history.borrow_mut() = filtered.clone();

    let row_h = 56.0;
    let frame_w = state.hist_scroll.frame().size.width - 16.0;
    let total_h = ((filtered.len().max(1) as f64) * row_h + 8.0).max(state.hist_scroll.frame().size.height);
    let doc = NSView::initWithFrame(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(frame_w, total_h)),
    );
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
            let y = total_h - ((i + 1) as f64) * row_h - 4.0;
            let status_mark = if e.ok { "" } else { " · Not typed" };
            let preview: String = e.final_text.chars().take(48).collect();
            let title = format!(
                "{} · {}{}\n{}",
                e.app_name,
                history::format_hhmm(e.ts),
                status_mark,
                preview
            );
            let btn = make_button(
                mtm,
                NSRect::new(NSPoint::new(2.0, y), NSSize::new(frame_w - 4.0, row_h - 4.0)),
                &title,
                &state.target,
                sel!(onSelectHistoryRow:),
            );
            btn.setTag(e.id as isize);
            doc.addSubview(&btn);
        }
    }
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
        set_natural_bidi_text(&state.hist_detail_text, &e.final_text, 14.5);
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
    let row_h = 34.0;
    let w = state.vocab_scroll.frame().size.width - 16.0;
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
            let lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(6.0, y + 6.0), NSSize::new(w - 92.0, 20.0)),
                &format!("{}  →  {}", rule.from, rule.to),
                12.5,
                false,
                &NSColor::labelColor(),
            );
            let del = make_button(
                mtm,
                NSRect::new(NSPoint::new(w - 78.0, y + 3.0), NSSize::new(72.0, 26.0)),
                "Remove",
                &state.target,
                sel!(onRemoveVocab:),
            );
            del.setTag(i as isize);
            doc.addSubview(&lbl);
            doc.addSubview(&del);
        }
    }
    state.vocab_scroll.setDocumentView(Some(&doc));
    doc.scrollPoint(NSPoint::new(0.0, total_h));
}

fn rebuild_snippets_list(mtm: MainThreadMarker, state: &HomeState, v: &View) {
    let row_h = 36.0;
    let w = state.snip_scroll.frame().size.width - 16.0;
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
            let lbl = make_label(
                mtm,
                NSRect::new(NSPoint::new(6.0, y + 6.0), NSSize::new(w - 92.0, 20.0)),
                &format!("{}  →  {}", rule.trigger, rule.expansion),
                12.5,
                false,
                &NSColor::labelColor(),
            );
            let del = make_button(
                mtm,
                NSRect::new(NSPoint::new(w - 78.0, y + 3.0), NSSize::new(72.0, 26.0)),
                "Remove",
                &state.target,
                sel!(onRemoveSnippet:),
            );
            del.setTag(i as isize);
            doc.addSubview(&lbl);
            doc.addSubview(&del);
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
