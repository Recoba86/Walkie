// SPDX-License-Identifier: GPL-3.0-or-later
//! Replace only a positively identified native selection. Never synthesize
//! deletion, select by keyboard, or write a whole document.
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(windows)]
use crate::platform::inject;
#[cfg(target_os = "macos")]
use crate::platform::macos::inject;

#[cfg(windows)]
#[path = "replacement/windows.rs"]
mod native;
#[cfg(target_os = "macos")]
#[path = "replacement/macos.rs"]
mod native;

static INPUT: AtomicU64 = AtomicU64::new(0);
#[cfg(windows)]
pub fn warmup() {
    native::warmup();
}
#[cfg(windows)]
pub fn shutdown() {
    native::shutdown();
}
const MAX_UNITS: usize = 65_534;

pub(crate) fn interrupted() {
    INPUT.fetch_add(1, Ordering::Release);
}

#[derive(Debug, PartialEq, Eq)]
struct Field {
    text: String,
    // A readable selection need not have an addressable, writable range.
    range: Option<Range<usize>>,
    remaining: usize,
}

impl Field {
    fn accepts(text: &str) -> bool {
        !text.trim().is_empty() && !text.contains('\0') && text.encode_utf16().count() <= MAX_UNITS
    }

    fn unchanged(&self, current: &Self) -> bool {
        self.range.is_some() && self == current
    }
}

/// One-shot permission to replace a selection. No surrounding document text
/// or prior dictation is kept, and no new selection is ever made by Walkie.
pub struct Receipt {
    target: inject::Target,
    identity: native::Identity,
    epoch: u64,
    field: Field,
    consumed: bool,
}

pub fn selection() -> Result<(String, Option<Receipt>), String> {
    let epoch = INPUT.load(Ordering::Acquire);
    let target = inject::snapshot_target();
    inject::validate_for_send(&target, 0)?;
    let identity =
        native::identity(&target).ok_or("This app doesn't expose a readable selection.")?;
    let field = native::read(&identity).ok_or("Select text in a supported app first.")?;
    if !Field::accepts(&field.text) {
        return Err("Select non-empty text up to 65,534 UTF-16 units.".into());
    }
    inject::validate_for_send(&target, 0)?;
    if epoch != INPUT.load(Ordering::Acquire) || !native::same(&identity, &target) {
        return Err("The selection changed. Select the text again.".into());
    }
    if field.range.is_none() {
        return Ok((field.text, None));
    }
    Ok((
        field.text.clone(),
        Some(Receipt {
            target,
            identity,
            epoch,
            field,
            consumed: false,
        }),
    ))
}

pub fn replace_and_track(receipt: &mut Receipt, text: &str) -> Result<(), String> {
    const CHANGED: &str = "The original selection or focused field changed";
    if std::mem::replace(&mut receipt.consumed, true) || !Field::accepts(text) {
        return Err(CHANGED.into());
    }
    let current = || {
        receipt.epoch == INPUT.load(Ordering::Acquire)
            && inject::validate_target(&receipt.target, 0).is_ok()
            && native::same(&receipt.identity, &receipt.target)
    };
    if !current()
        || !native::writable(
            &receipt.identity,
            receipt.field.remaining + text.encode_utf16().count(),
        )
    {
        return Err(CHANGED.into());
    }
    let field = native::read(&receipt.identity).ok_or(CHANGED)?;
    if !receipt.field.unchanged(&field) || !current() {
        return Err(CHANGED.into());
    }
    native::write(&receipt.identity, &receipt.field.text, text)
        .ok_or_else(|| "The editor refused the translation".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_same_writable_selection_is_replaceable() {
        let field = |text: &str, range| Field {
            text: text.into(),
            range,
            remaining: 8,
        };
        let original = field("سلام🙂", Some(2..8));
        assert!(original.unchanged(&field("سلام🙂", Some(2..8))));
        assert!(!original.unchanged(&field("سلام🙂", Some(8..14))));
        assert!(!original.unchanged(&field("سلام🙂", None)));
        assert!(!original.unchanged(&field("سلام🙂", Some(8..8))));
        assert!(!original.unchanged(&field("سلام🙃", Some(2..8))));
        assert!(!field("read only", None).unchanged(&field("read only", None)));
    }
}
