// SPDX-License-Identifier: GPL-3.0-or-later
//! Inline offline translation controls inside the main Walkie window.
use super::Snapshot;
use crate::{app::Event, platform::home};
use std::sync::mpsc::Sender;

fn into_home(v: Snapshot) -> home::OfflineSnapshot {
    home::OfflineSnapshot {
        prefs: v.prefs,
        status: v.status,
        compatibility: v.compatibility,
        busy: v.busy,
        packs: v.packs,
        bytes: v.bytes,
    }
}

pub(super) fn update(v: Snapshot) {
    home::update_offline(into_home(v));
}

pub(super) fn open(v: Snapshot, _tx: Sender<Event>) {
    home::open_offline(into_home(v));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiny::LANGUAGES;

    #[test]
    fn into_home_preserves_snapshot_fields_and_summaries() {
        let mut packs = vec![(false, false); LANGUAGES.len()];
        let fa = LANGUAGES.iter().position(|(code, _)| *code == "fa").unwrap();
        let en = LANGUAGES.iter().position(|(code, _)| *code == "en").unwrap();
        packs[fa] = (true, false);
        packs[en] = (false, true);

        let snap = Snapshot {
            prefs: crate::offline::Preferences {
                enabled: true,
                shortcut: "Ctrl+Shift+F9".into(),
                favorites: vec!["en".into()],
                recent: vec!["fa".into()],
            },
            status: "Ready offline.".into(),
            compatibility: "Shortcut active.".into(),
            busy: true,
            packs,
            bytes: 10 * 1024 * 1024,
        };
        let expected_summary = snap.summary();
        let expected_pair = snap.pair(fa, en);
        let mapped = into_home(snap);

        assert!(mapped.prefs.enabled);
        assert_eq!(mapped.prefs.shortcut, "Ctrl+Shift+F9");
        assert_eq!(mapped.status, "Ready offline.");
        assert_eq!(mapped.compatibility, "Shortcut active.");
        assert!(mapped.busy);
        assert_eq!(mapped.summary(), expected_summary);
        assert_eq!(mapped.pair(fa, en), expected_pair);
    }
}
