// SPDX-License-Identifier: GPL-3.0-or-later
use super::{ACTIVE, Action, Ordering, View, send};
use crate::platform::macos::{hotkey, inject};
use dispatch2::DispatchQueue;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSBezierPath, NSButton, NSColor, NSFloatingWindowLevel, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSPanel, NSScreen, NSTextAlignment,
    NSTextField, NSView, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_foundation::{
    NSAttributedString, NSDictionary, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use std::cell::RefCell;
use std::sync::atomic::AtomicU64;

// The event tap cannot call AppKit. Publish the panel's bounds in Quartz global coordinates.
static BOUNDS: std::sync::Mutex<(i32, i32, i32, i32)> = std::sync::Mutex::new((0, 0, 0, 0));
pub(super) fn inside(x: i32, y: i32) -> bool {
    BOUNDS.try_lock().is_ok_and(|bounds| {
        let (left, top, right, bottom) = *bounds;
        (left..right).contains(&x) && (top..bottom).contains(&y)
    })
}

static FOCUSED: AtomicU64 = AtomicU64::new(0);

pub(super) fn receives_keys() -> bool {
    FOCUSED.load(Ordering::Acquire) == ACTIVE.load(Ordering::Acquire)
}

pub(super) fn copy_key(code: u16) -> bool {
    code == 8 // ANSI C
        && [
            [hotkey::KC_CMD_L, hotkey::KC_CMD_R],
            [hotkey::KC_OPT_L, hotkey::KC_OPT_R],
            [hotkey::KC_SHIFT_L, hotkey::KC_SHIFT_R],
        ].into_iter().all(|pair| pair.into_iter().any(hotkey::is_key_physically_down))
}

pub(super) fn key(code: u16) -> Option<Action> {
    if code == hotkey::KC_ESCAPE {
        return Some(Action::Cancel);
    }
    if [
        hotkey::KC_CMD_L,
        hotkey::KC_CMD_R,
        hotkey::KC_CTRL_L,
        hotkey::KC_CTRL_R,
        hotkey::KC_OPT_L,
        hotkey::KC_OPT_R,
    ]
    .into_iter()
    .any(hotkey::is_key_physically_down)
    {
        return None;
    }
    Some(match code {
        123 | 116 => Action::Previous,
        124 | 121 => Action::Next,
        126 => Action::Up,
        125 | 48 => Action::Down,
        36 | 76 => Action::Enter,
        51 | 117 => Action::Erase,
        27 => Action::Type('-'),
        49 => Action::Type(' '),
        _ => {
            // Physical ANSI keys keep English language names searchable on a Persian layout.
            const LETTERS: &[u16] = &[
                0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13,
                7, 16, 6,
            ];
            Action::Type((b'a' + LETTERS.iter().position(|k| *k == code)? as u8) as char)
        }
    })
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind=MainThreadOnly]
    #[ivars=u64]
    struct WalkieOfflinePickerTarget;

    unsafe impl NSObjectProtocol for WalkieOfflinePickerTarget {}
    impl WalkieOfflinePickerTarget {
        #[unsafe(method(chooseLanguage:))]
        fn choose(&self,sender:&NSButton){
            if *self.ivars()==ACTIVE.load(Ordering::Acquire) {
                send(match sender.tag(){
                    -4 => Action::Copy(*self.ivars()),
                    -3 => Action::Previous,
                    -2 => Action::Next,
                    -1 => Action::Cancel,
                    i => Action::Click(i as usize),
                });
            }
        }
    }
);

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Option<usize>]
    struct WalkiePickerBackground;

    impl WalkiePickerBackground {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            NSColor::colorWithSRGBRed_green_blue_alpha(0.071, 0.094, 0.122, 0.98).setFill();
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(self.bounds(), 17., 17.).fill();
            if self.bounds().size.height > 200. {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.086, 0.67, 0.6, 1.).setStroke();
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect(12.,253.,310.,36.), 9., 9.).stroke();
            }
            if let Some(row) = *self.ivars() {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.086, 0.67, 0.6, 0.22).setFill();
                let rc = rect(12., 218. - row as f64 * 35., 310., 33.);
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rc, 8., 8.).fill();
            }
        }
    }
);

struct Panel {
    id: u64,
    panel: Retained<NSPanel>,
    target: Retained<WalkieOfflinePickerTarget>,
}
thread_local! { static PANEL:RefCell<Option<Panel>>=const{RefCell::new(None)}; }

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

impl Panel {
    fn new(mtm: MainThreadMarker, id: u64) -> Self {
        let this = mtm.alloc::<WalkieOfflinePickerTarget>().set_ivars(id);
        let target = unsafe { msg_send![super(this), init] };
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            rect(0., 0., 334., 300.),
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        panel.setLevel(NSFloatingWindowLevel);
        panel.setHasShadow(true);
        panel.setFloatingPanel(true);
        panel.setHidesOnDeactivate(false);
        panel.setBecomesKeyOnlyIfNeeded(true);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        Self { id, panel, target }
    }
    fn draw(&self, mtm: MainThreadMarker, view: View) {
        let Some(screen) = NSScreen::mainScreen(mtm) else {
            return;
        };
        let vis = screen.visibleFrame();
        let height = if view.copy {
            200.
        } else if view.status {
            128.
        } else {
            300.
        };
        self.panel.setFrame_display(
            rect(
                vis.origin.x + (vis.size.width - 334.) / 2.,
                vis.origin.y + 38.,
                334.,
                height,
            ),
            true,
        );
        if let Some(first) = NSScreen::screens(mtm).firstObject() {
            let frame = self.panel.frame();
            let x = frame.origin.x as i32;
            let y = (first.frame().size.height - frame.origin.y - height) as i32;
            *BOUNDS.lock().unwrap_or_else(|e| e.into_inner()) = (x, y, x + 334, y + height as i32);
        }
        let selected = (!view.rows.is_empty()).then_some(view.selected);
        let this = mtm.alloc::<WalkiePickerBackground>().set_ivars(selected);
        let content: Retained<WalkiePickerBackground> =
            unsafe { msg_send![super(this), initWithFrame: rect(0.,0.,334.,height)] };
        let label = NSTextField::initWithFrame(
            mtm.alloc(),
            rect(
                18.,
                if view.copy {
                    74.
                } else if view.status {
                    39.
                } else {
                    257.
                },
                if view.status { 298. } else { 220. },
                if view.copy {
                    116.
                } else if view.status {
                    77.
                } else {
                    26.
                },
            ),
        );
        label.setEditable(false);
        label.setSelectable(false);
        label.setBezeled(false);
        label.setDrawsBackground(false);
        label.setTextColor(Some(&NSColor::whiteColor()));
        label.setFont(Some(&NSFont::boldSystemFontOfSize(15.)));
        label.setStringValue(&NSString::from_str(&view.heading));
        label.setMaximumNumberOfLines(if view.copy { 6 } else { 4 });
        content.addSubview(&label);
        let button = |tag: isize, title: &str, y: f64, selected: bool| {
            let frame = match tag {
                -4 => rect(12., y, 234., 33.),
                -3 if view.copy => rect(12., y, 154., 33.),
                -2 if view.copy => rect(168., y, 154., 33.),
                -3 => rect(244., y, 36., 33.),
                -2 => rect(282., y, 36., 33.),
                -1 if view.copy => rect(246., y, 76., 33.),
                _ => rect(12., y, 310., 33.),
            };
            let b = NSButton::initWithFrame(mtm.alloc(), frame);
            b.setTag(tag);
            b.setBordered(false);
            let font = NSFont::systemFontOfSize(if tag < 0 { 12. } else { 14. });
            b.setAlignment(if tag < 0 {
                NSTextAlignment::Center
            } else {
                NSTextAlignment::Left
            });
            let color = if selected {
                NSColor::colorWithSRGBRed_green_blue_alpha(0.45, 0.95, 0.85, 1.)
            } else {
                NSColor::whiteColor()
            };
            unsafe {
                let font_obj: &AnyObject = font.as_ref();
                let color_obj: &AnyObject = color.as_ref();
                let attrs = NSDictionary::from_slices(
                    &[NSFontAttributeName, NSForegroundColorAttributeName],
                    &[font_obj, color_obj],
                );
                let label = NSAttributedString::initWithString_attributes(
                    NSAttributedString::alloc(),
                    &NSString::from_str(title),
                    Some(&attrs),
                );
                b.setAttributedTitle(&label);
                b.setTarget(Some(&self.target));
                b.setAction(Some(sel!(chooseLanguage:)));
            }
            content.addSubview(&b);
        };
        if !view.status {
            button(-3, "\u{25c0}", 254., true);
            button(-2, "\u{25b6}", 254., true);
        }
        for (i, title) in view.rows.iter().enumerate() {
            let selected = i == view.selected;
            let prefix = if selected { "›  " } else { "   " };
            button(
                i as isize,
                &format!("{prefix}{title}"),
                218. - i as f64 * 35.,
                selected,
            );
        }
        if view.copy {
            if view.paged {
                button(-3, "◀ Previous", 39., true);
                button(-2, "Next ▶", 39., true);
            }
            button(-4, "Copy translation   ·   ⌘⌥⇧C", 4., true);
        }
        button(-1, view.footer(), 4., false);
        self.panel.setContentView(Some(&content));
        self.panel.orderFrontRegardless();
    }
}

pub(super) struct Window {
    id: u64,
    origin: i32,
}

impl Window {
    pub(super) fn new(id: u64) -> Option<Self> {
        let origin = inject::frontmost_pid();
        if origin <= 0 {
            return None;
        }
        FOCUSED.store(id, Ordering::Release);
        Some(Self { id, origin })
    }
    pub(super) fn focused(&self) -> bool {
        let focused = inject::frontmost_pid() == self.origin;
        if focused {
            FOCUSED.store(self.id, Ordering::Release);
        } else {
            FOCUSED
                .compare_exchange(self.id, 0, Ordering::AcqRel, Ordering::Relaxed)
                .ok();
        }
        focused
    }
    pub(super) const TICK_MS: u64 = 80;
    pub(super) fn pump(&self) {}
    pub(super) fn draw(&mut self, view: View) {
        let id = self.id;
        DispatchQueue::main().exec_async(move || {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            if id != ACTIVE.load(Ordering::Acquire) {
                return;
            }
            PANEL.with(|slot| {
                let mut state = slot.borrow_mut();
                if state.as_ref().is_some_and(|p| p.id != id)
                    && let Some(old) = state.take()
                {
                    old.panel.orderOut(None);
                }
                state
                    .get_or_insert_with(|| Panel::new(mtm, id))
                    .draw(mtm, view);
            });
        });
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        let id = self.id;
        DispatchQueue::main().exec_async(move || {
            PANEL.with(|slot| {
                let mut state = slot.borrow_mut();
                if state.as_ref().is_some_and(|p| p.id == id)
                    && let Some(old) = state.take()
                {
                    old.panel.orderOut(None);
                }
            })
        });
    }
}
