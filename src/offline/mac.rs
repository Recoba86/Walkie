// SPDX-License-Identifier: GPL-3.0-or-later
use super::{Action, Snapshot};
use crate::platform::macos::hotkey::{self, CaptureOutcome};
use crate::{app::Event, tiny::LANGUAGES};
use dispatch2::DispatchQueue;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::AnyObject, sel,
};
use objc2_app_kit::NSWindowDelegate;
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSBezelStyle, NSButton, NSButtonType, NSFont, NSPopUpButton,
    NSTextField, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use std::{cell::RefCell, sync::mpsc::Sender};

thread_local! {static PANEL:RefCell<Option<Panel>>=const{RefCell::new(None)};}
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind=MainThreadOnly]
    #[ivars=Sender<Event>]
    struct WalkieOfflineSettingsTarget;
    unsafe impl NSObjectProtocol for WalkieOfflineSettingsTarget {}
    unsafe impl NSWindowDelegate for WalkieOfflineSettingsTarget {
        #[unsafe(method(windowWillClose:))]
        fn close(&self,_note:&objc2_foundation::NSNotification){
            PANEL.with(|slot|if let Some(p)=slot.borrow().as_ref() && p.recording.replace(false){hotkey::cancel_capture()});
        }
    }
    impl WalkieOfflineSettingsTarget {
        #[unsafe(method(offlineSelect:))]
        fn select(&self,_sender:Option<&AnyObject>){
            PANEL.with(|slot|if let Some(panel)=slot.borrow().as_ref(){panel.selection()});
        }
        #[unsafe(method(offlineAction:))]
        fn act(&self,sender:&NSButton){
            PANEL.with(|slot|{
                let guard=slot.borrow();
                let Some(p)=guard.as_ref() else{return};
                let Some((a,b))=p.indices() else{return};
                let code=LANGUAGES[b].0.to_owned();
                let action=match sender.tag(){
                    1=>Action::Save(p.enabled.state()!=0,p.key.stringValue().to_string()),
                    2=>Action::Download(LANGUAGES[a].0.into(),code),
                    3=>Action::Favorite(code),
                    4=>Action::Remove(code),
                    5=>Action::Cancel,
                    6=>Action::Preferred(code),
                    7=>{
                        if p.recording.replace(false){
                            hotkey::cancel_capture();
                            p.record.setTitle(&NSString::from_str("Record"));
                            return;
                        }
                        let started=hotkey::begin_capture(|outcome|{
                            DispatchQueue::main().exec_async(move || PANEL.with(|slot|{
                                let slot=slot.borrow();
                                let Some(p)=slot.as_ref() else{return};
                                if !p.recording.replace(false){return}
                                p.record.setTitle(&NSString::from_str("Record"));
                                let note=match outcome {
                                    CaptureOutcome::Chord(key)=>{
                                        p.key.setStringValue(&NSString::from_str(&key.describe()));
                                        "Click Save to use this shortcut."
                                    },
                                    CaptureOutcome::Cancelled=>"Shortcut unchanged.",
                                    CaptureOutcome::NeedsModifier=>"Include a modifier key.",
                                };
                                p.status.setStringValue(&NSString::from_str(note));
                            }));
                        });
                        p.recording.set(started);
                        if started {p.record.setTitle(&NSString::from_str("Cancel"));}
                        p.status.setStringValue(&NSString::from_str(if started {"Press a shortcut or Escape."}else{"Check Accessibility permissions."}));
                        return;
                    }
                    _=>return,
                };
                let _=self.ivars().send(Event::Offline(action));
            });
        }
    }
);

struct Panel {
    window: Retained<NSWindow>,
    _target: Retained<WalkieOfflineSettingsTarget>,
    enabled: Retained<NSButton>,
    record: Retained<NSButton>,
    recording: std::cell::Cell<bool>,
    key: Retained<NSTextField>,
    from: Retained<NSPopUpButton>,
    to: Retained<NSPopUpButton>,
    info: Retained<NSTextField>,
    summary: Retained<NSTextField>,
    pair: Retained<NSTextField>,
    status: Retained<NSTextField>,
    get: Retained<NSButton>,
    favorite: Retained<NSButton>,
    remove: Retained<NSButton>,
    stop: Retained<NSButton>,
    view: Snapshot,
}
impl Panel {
    fn indices(&self) -> Option<(usize, usize)> {
        let a = self.from.indexOfSelectedItem() as usize;
        let b = self.to.indexOfSelectedItem() as usize;
        (a < LANGUAGES.len() && b < LANGUAGES.len()).then_some((a, b))
    }
    fn selection(&self) {
        let Some((a, b)) = self.indices() else { return };
        self.pair
            .setStringValue(&NSString::from_str(&self.view.pair(a, b)));
        self.favorite.setTitle(&NSString::from_str(
            if self
                .view
                .prefs
                .favorites
                .iter()
                .any(|k| k == LANGUAGES[b].0)
            {
                "Unfavorite target"
            } else {
                "Favorite target"
            },
        ));
        self.get.setEnabled(!self.view.busy && a != b);
        self.remove
            .setEnabled(!self.view.busy && self.view.packs[b] != (false, false));
        self.stop.setEnabled(self.view.busy);
    }
    fn render(&mut self, v: Snapshot, init: bool) {
        if init {
            self.enabled.setState(v.prefs.enabled as isize);
            self.key
                .setStringValue(&NSString::from_str(&v.prefs.shortcut));
        }
        if init || v.packs != self.view.packs || v.prefs.favorites != self.view.prefs.favorites {
            let labels = v.labels();
            let default = v
                .prefs
                .favorites
                .first()
                .or(v.prefs.recent.first())
                .and_then(|k| crate::tiny::normalize(k))
                .unwrap_or("en");
            for (popup, default) in [
                (&self.from, if default == "en" { "fa" } else { "en" }),
                (&self.to, default),
            ] {
                let idx = popup.indexOfSelectedItem();
                popup.removeAllItems();
                for label in &labels {
                    popup.addItemWithTitle(&NSString::from_str(label));
                }
                popup.selectItemAtIndex(if !init && idx >= 0 {
                    idx
                } else {
                    LANGUAGES
                        .iter()
                        .position(|k| k.0 == default)
                        .unwrap_or_default() as isize
                });
            }
        }
        self.info
            .setStringValue(&NSString::from_str(&v.compatibility));
        self.summary
            .setStringValue(&NSString::from_str(&v.summary()));
        self.status.setStringValue(&NSString::from_str(&v.status));
        self.view = v;
        self.selection();
    }
}

pub(super) fn open(view: Snapshot, tx: Sender<Event>) {
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        PANEL.with(|slot| {
            let mut slot = slot.borrow_mut();
            let p = slot.get_or_insert_with(|| build(mtm, tx, view.clone()));
            p.render(view, true);
            #[allow(deprecated)]
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
            p.window.makeKeyAndOrderFront(None);
        });
    });
}

pub(super) fn update(v: Snapshot) {
    DispatchQueue::main().exec_async(move || {
        PANEL.with(|slot| {
            if let Some(p) = slot.borrow_mut().as_mut() {
                p.render(v, false)
            }
        })
    });
}

fn build(mtm: MainThreadMarker, tx: Sender<Event>, view: Snapshot) -> Panel {
    let obj = mtm.alloc::<WalkieOfflineSettingsTarget>().set_ivars(tx);
    let target: Retained<WalkieOfflineSettingsTarget> = unsafe { msg_send![super(obj), init] };
    let rect = |x, y, w, h| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
    let frame = rect(0., 0., 530., 403.);
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            mtm.alloc(),
            frame,
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    window.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*target)));
    window.setTitle(&NSString::from_str("Walkie · Offline Translation"));
    window.center();
    let root = NSView::initWithFrame(mtm.alloc(), frame);
    let label = |text: &str, x, y, w, h, bold| {
        let f = NSTextField::initWithFrame(mtm.alloc(), rect(x, y, w, h));
        f.setEditable(false);
        f.setSelectable(false);
        f.setBezeled(false);
        f.setDrawsBackground(false);
        f.setMaximumNumberOfLines(3);
        if bold {
            f.setFont(Some(&NSFont::boldSystemFontOfSize(16.)));
        }
        f.setStringValue(&NSString::from_str(text));
        root.addSubview(&f);
        f
    };
    let button = |title: &str, tag, x, y, w| {
        let b = NSButton::initWithFrame(mtm.alloc(), rect(x, y, w, 32.));
        b.setTitle(&NSString::from_str(title));
        b.setBezelStyle(NSBezelStyle::Push);
        b.setTag(tag);
        unsafe {
            b.setTarget(Some(&target));
            b.setAction(Some(sel!(offlineAction:)));
        }
        root.addSubview(&b);
        b
    };
    let popup = |x| {
        let p =
            NSPopUpButton::initWithFrame_pullsDown(mtm.alloc(), rect(x, 160., 236., 30.), false);
        unsafe {
            p.setTarget(Some(&target));
            p.setAction(Some(sel!(offlineSelect:)));
        }
        root.addSubview(&p);
        p
    };
    label("Offline Translation", 24., 359., 480., 24., true);
    let info = label("", 24., 315., 482., 40., false);
    let enabled = NSButton::initWithFrame(mtm.alloc(), rect(24., 282., 160., 26.));
    enabled.setButtonType(NSButtonType::Switch);
    enabled.setTitle(&NSString::from_str("Enable shortcut"));
    root.addSubview(&enabled);
    let key = NSTextField::initWithFrame(mtm.alloc(), rect(177., 282., 139., 26.));
    root.addSubview(&key);
    let record = button("Record", 7, 320., 279., 96.);
    button("Save", 1, 418., 279., 91.);
    label("Language packs", 24., 238., 480., 24., true);
    let summary = label("", 24., 215., 480., 21., false);
    label("From", 24., 190., 220., 20., false);
    label("To", 272., 190., 220., 20., false);
    let from = popup(22.);
    let to = popup(270.);
    let pair = label("", 24., 132., 480., 23., false);
    let get = button("Download pair", 2, 18., 93., 157.);
    let favorite = button("Favorite target", 3, 179., 93., 170.);
    let remove = button("Remove target", 4, 353., 93., 158.);
    let status = label("", 24., 18., 344., 63., false);
    button("Set default", 6, 372., 53., 139.);
    let stop = button("Cancel task", 5, 372., 16., 139.);
    window.setContentView(Some(&root));
    Panel {
        window,
        _target: target,
        enabled,
        record,
        recording: std::cell::Cell::new(false),
        key,
        from,
        to,
        info,
        summary,
        pair,
        status,
        get,
        favorite,
        remove,
        stop,
        view,
    }
}
