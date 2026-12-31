// SPDX-License-Identifier: GPL-3.0-or-later
use super::{Field, MAX_UNITS, Range, inject};
use objc2_application_services::{AXError, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{CFRange, CFRetained, CFString, CFType};
use std::ptr::NonNull;

pub(super) type Identity = inject::SendCf;
const SELECTION: &str = "AXSelectedTextRange";
const SELECTED: &str = "AXSelectedText";

fn element(id: &Identity) -> Option<CFRetained<AXUIElement>> {
    id.0.clone().downcast::<AXUIElement>().ok()
}

fn get(el: &AXUIElement, key: &'static str) -> Option<CFRetained<CFType>> {
    let mut out = std::ptr::null();
    // AX Copy returns a retained object. Check its runtime type before use.
    let result = unsafe {
        el.copy_attribute_value(&CFString::from_static_str(key), NonNull::from(&mut out))
    };
    if result != AXError::Success {
        return None;
    }
    Some(unsafe { CFRetained::from_raw(NonNull::new(out.cast_mut())?) })
}

pub(super) fn identity(target: &inject::Target) -> Option<Identity> {
    let id = target.focused.clone()?;
    let el = element(&id)?;
    if unsafe { el.set_messaging_timeout(0.1) } != AXError::Success {
        return None;
    }
    Some(id)
}

// Missing subroles are normal on a plain Cocoa text view. Transport errors,
// missing roles and secure elements fail closed. Unknown roles are read-only.
fn editable_role(el: &AXUIElement) -> Option<bool> {
    let role = get(el, "AXRole")?.downcast::<CFString>().ok()?;
    if role.to_string().to_ascii_lowercase().contains("secure") {
        return None;
    }
    let editable = matches!(
        role.to_string().as_str(),
        "AXTextField" | "AXTextArea" | "AXComboBox"
    );
    let mut out = std::ptr::null();
    let result = unsafe {
        el.copy_attribute_value(
            &CFString::from_static_str("AXSubrole"),
            NonNull::from(&mut out),
        )
    };
    match result {
        AXError::AttributeUnsupported | AXError::NoValue => Some(editable),
        AXError::Success => {
            let value = unsafe { CFRetained::from_raw(NonNull::new(out.cast_mut())?) };
            let role = value.downcast::<CFString>().ok()?;
            (!role.to_string().to_ascii_lowercase().contains("secure")).then_some(editable)
        }
        _ => None,
    }
}

// validate_target already re-reads the focused AX element and compares CFEqual.
pub(super) fn same(_: &Identity, target: &inject::Target) -> bool {
    target.focused.is_some()
}

pub(super) fn read(id: &Identity) -> Option<Field> {
    let el = element(id)?;
    let editable = editable_role(&el)?;
    // Some AX providers publish a selection range and AXStringForRange
    // without AXSelectedText. Request just that range, never the document.
    let selected = get(&el, SELECTED)
        .or_else(|| {
            let span = selection_range(&el)?;
            if span.is_empty() || span.len() > MAX_UNITS {
                return None;
            }
            let parameter = get(&el, SELECTION)?;
            let mut out = std::ptr::null();
            let status = unsafe {
                el.copy_parameterized_attribute_value(
                    &CFString::from_static_str("AXStringForRange"),
                    &parameter,
                    NonNull::from(&mut out),
                )
            };
            if status != AXError::Success {
                return None;
            }
            Some(unsafe { CFRetained::from_raw(NonNull::new(out.cast_mut())?) })
        })?
        .downcast::<CFString>()
        .ok()?;
    let len = selected.length() as usize;
    if len > MAX_UNITS {
        return None;
    }
    let range = if editable && writable(id, 0) {
        selection_range(&el).filter(|r| r.len() == len)
    } else {
        None
    };
    Some(Field {
        text: selected.to_string(),
        range,
        remaining: 0,
    })
}

fn selection_range(el: &AXUIElement) -> Option<Range<usize>> {
    let attr = get(el, SELECTION)?.downcast::<AXValue>().ok()?;
    let mut range = CFRange {
        location: 0,
        length: 0,
    };
    if !unsafe { attr.value(AXValueType::CFRange, NonNull::from(&mut range).cast()) }
        || range.location < 0
        || range.length < 0
    {
        return None;
    }
    let start = range.location as usize;
    Some(start..start.checked_add(range.length as usize)?)
}

pub(super) fn writable(id: &Identity, _: usize) -> bool {
    let Some(el) = element(id) else {
        return false;
    };
    let mut yes = 0;
    unsafe {
        el.is_attribute_settable(
            &CFString::from_static_str(SELECTED),
            NonNull::from(&mut yes),
        ) == AXError::Success
            && yes != 0
    }
}

pub(super) fn write(id: &Identity, _expected: &str, text: &str) -> Option<()> {
    let result = unsafe {
        element(id)?.set_attribute_value(
            &CFString::from_static_str(SELECTED),
            &CFString::from_str(text),
        )
    };
    (result == AXError::Success).then_some(())
}
