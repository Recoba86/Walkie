// SPDX-License-Identifier: GPL-3.0-or-later
//! TextPattern selection for editors hosted inside a shared HWND, including
//! Chromium. All COM pointers live on the core thread, never the hook thread.
use super::{Field, MAX_UNITS, inject};
use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::System::Com::*;
use windows::Win32::UI::Accessibility::*;
use windows::core::BSTR;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{INPUT, SendInput};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
struct Focus {
    token: u64,
    target: inject::Target,
    element: IUIAutomationElement,
    pattern: IUIAutomationTextPattern,
    direct: bool,
    selected: RefCell<Option<IUIAutomationTextRange>>,
}
struct Client {
    focus: Option<Focus>,
    api: IUIAutomation2,
    _apartment: Apartment,
}
thread_local! {static CLIENT: RefCell<Option<Client>> = const { RefCell::new(None) };}
static NEXT: AtomicU64 = AtomicU64::new(1);

impl Client {
    fn new() -> Option<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
            let apartment = Apartment;
            let api: IUIAutomation2 =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
            api.SetConnectionTimeout(150).ok()?;
            api.SetTransactionTimeout(120).ok()?;
            Some(Self {
                api,
                focus: None,
                _apartment: apartment,
            })
        }
    }

    fn focused(&self) -> Option<IUIAutomationElement> {
        unsafe {
            let item = self.api.GetFocusedElement().ok()?;
            if !item.CurrentHasKeyboardFocus().ok()?.as_bool()
                || item.CurrentIsPassword().ok()?.as_bool()
                || !item.CurrentIsEnabled().ok()?.as_bool()
            {
                return None;
            }
            Some(item)
        }
    }
}

pub(super) fn warmup() {
    CLIENT.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Client::new();
        }
        if let Some(client) = slot.as_mut() {
            // Ask Chromium to activate accessibility before the first selection request.
            let _ = unsafe { client.api.GetFocusedElement() };
        }
    });
}

pub(super) fn shutdown() {
    CLIENT.with(|slot| {
        slot.borrow_mut().take();
    });
}

pub(super) fn identify(target: &inject::Target) -> Option<u64> {
    CLIENT.with(|slot| {
        let mut slot = slot.try_borrow_mut().ok()?;
        if slot.is_none() {
            *slot = Client::new();
        }
        let c = slot.as_mut()?;
        c.focus = None;
        let element = c.focused()?;
        // Browser focus may be a child of the document that owns the
        // selection. An ancestor may supply text, never permission to edit.
        let (pattern, direct) = unsafe {
            if let Ok(pattern) = element.GetCurrentPatternAs(UIA_TextPatternId) {
                (pattern, true)
            } else {
                let walker = c.api.ControlViewWalker().ok()?;
                let mut node = element.clone();
                let mut document = None;
                for _ in 0..6 {
                    node = walker.GetParentElement(&node).ok()?;
                    if node.CurrentIsPassword().ok()?.as_bool() {
                        return None;
                    }
                    if node.CurrentControlType().ok()? == UIA_DocumentControlTypeId {
                        document = node.GetCurrentPatternAs(UIA_TextPatternId).ok();
                        break;
                    }
                }
                (document?, false)
            }
        };
        let token = NEXT.fetch_add(1, Ordering::Relaxed);
        c.focus = Some(Focus {
            token,
            element,
            pattern,
            direct,
            selected: RefCell::new(None),
            target: target.clone(),
        });
        Some(token)
    })
}
fn with_focus<T>(token: u64, f: impl FnOnce(&Focus) -> Option<T>) -> Option<T> {
    CLIENT.with(|slot| {
        let slot = slot.try_borrow().ok()?;
        let c = slot.as_ref()?;
        let item = c.focus.as_ref().filter(|v| v.token == token)?;
        if !unsafe {
            c.api
                .CompareElements(&item.element, &c.focused()?)
                .ok()?
                .as_bool()
        } {
            return None;
        }
        inject::validate_for_send(&item.target, 0).ok()?;
        f(item)
    })
}
pub(super) fn current(token: u64) -> bool {
    with_focus(token, |_| Some(())).is_some()
}

fn selection(f: &Focus) -> Option<IUIAutomationTextRange> {
    unsafe {
        let ranges = f.pattern.GetSelection().ok()?;
        if ranges.Length().ok()? != 1 {
            return None;
        }
        let r = ranges.GetElement(0).ok()?;
        Some(r)
    }
}

fn editable(f: &Focus, r: &IUIAutomationTextRange) -> Option<()> {
    unsafe {
        if !f.direct
            || ![UIA_EditControlTypeId, UIA_DocumentControlTypeId]
                .contains(&f.element.CurrentControlType().ok()?)
        {
            return None;
        }
        // Never send text into a document whose editability is uncertain.
        let writable = r
            .GetAttributeValue(UIA_IsReadOnlyAttributeId)
            .ok()
            .and_then(|v| bool::try_from(&v).ok())
            .map(|ro| !ro)
            .or_else(|| {
                f.element
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .ok()?
                    .CurrentIsReadOnly()
                    .ok()
                    .map(|ro| !ro.as_bool())
            })?;
        writable.then_some(())
    }
}
fn text(range: &IUIAutomationTextRange) -> Option<BSTR> {
    let s = unsafe { range.GetText((MAX_UNITS + 1) as i32).ok()? };
    (s.len() <= MAX_UNITS).then_some(s)
}
fn same_range(a: &IUIAutomationTextRange, b: &IUIAutomationTextRange) -> bool {
    [TextPatternRangeEndpoint_Start, TextPatternRangeEndpoint_End]
        .into_iter()
        .all(|endpoint| unsafe { a.CompareEndpoints(endpoint, b, endpoint) }.ok() == Some(0))
}

pub(super) fn read(token: u64) -> Option<Field> {
    with_focus(token, |f| {
        let sel = selection(f)?;
        let value = text(&sel)?;
        let mut saved = f.selected.try_borrow_mut().ok()?;
        let editable = editable(f, &sel).is_some()
            && if let Some(original) = saved.as_ref() {
                same_range(original, &sel)
            } else {
                *saved = unsafe { sel.Clone() }.ok();
                saved.is_some()
            };
        // UIA tracks endpoints directly. Do not fetch a browser document to
        // compute an absolute offset for its highlighted text.
        Some(Field {
            text: String::from_utf16(value.as_wide()).ok()?,
            range: editable.then_some(0..value.len()),
            remaining: 0,
        })
    })
}

pub(super) fn write(token: u64, expected: &str, value: &str) -> Option<()> {
    if value.chars().any(char::is_control) {
        return None;
    }
    let inputs: Vec<_> = value
        .encode_utf16()
        .flat_map(|u| [inject::unit(u, false), inject::unit(u, true)])
        .collect();
    with_focus(token, |f| {
        let sel = selection(f)?;
        editable(f, &sel)?;
        let original = f.selected.take()?;
        if !same_range(&original, &sel)
            || !text(&sel)?
                .as_wide()
                .iter()
                .copied()
                .eq(expected.encode_utf16())
        {
            return None;
        }
        inject::validate_target(&f.target, 0).ok()?;
        // Enqueue one contiguous batch. No simulated delete, paste or Enter.
        let n = unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            )
        };
        (n as usize == inputs.len()).then_some(())
    })
}

#[test]
#[ignore = "focus a disposable T3 Code prompt or Qt text editor for this read-only probe"]
fn focused_editor_exposes_writable_text_range() {
    warmup();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let target = inject::snapshot_target();
    let id = identify(&target).expect("focused control must offer UI Automation TextPattern");
    let field = read(id).expect("expected one readable and writable selection");
    assert!(field.range.is_some());
    assert!(current(id));
    shutdown();
}
