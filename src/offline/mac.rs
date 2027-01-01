// SPDX-License-Identifier: GPL-3.0-or-later
use super::Snapshot;
use crate::app::Event;
use crate::platform::macos::home::{self, OfflineSnapshot};
use std::sync::{Arc, mpsc::Sender};

fn to_home_snapshot(view: Snapshot) -> OfflineSnapshot {
    let summary = view.summary();
    let labels = view.labels();
    let prefs = view.prefs.clone();
    let status = view.status.clone();
    let compatibility = view.compatibility.clone();
    let busy = view.busy;
    let packs = view.packs.clone();
    let bytes = view.bytes;
    let pair_status: Arc<dyn Fn(usize, usize) -> String + Send + Sync> =
        Arc::new(move |a, b| view.pair(a, b));
    OfflineSnapshot {
        prefs,
        status,
        compatibility,
        busy,
        packs,
        bytes,
        summary,
        labels,
        pair_status,
    }
}

pub(super) fn open(view: Snapshot, tx: Sender<Event>) {
    home::open_offline(tx, to_home_snapshot(view));
}

pub(super) fn update(view: Snapshot) {
    home::update_offline(to_home_snapshot(view));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::offline::Preferences;
    use crate::tiny::LANGUAGES;

    #[test]
    fn reopening_visible_panel_preserves_in_progress_edits_and_status() {
        assert!(home::offline_should_init_on_open(false));
        assert!(!home::offline_should_init_on_open(true));

        assert!(home::offline_should_update_status(true, false, ""));
        assert!(!home::offline_should_update_status(false, false, ""));
        assert!(home::offline_should_update_status(false, false, "Downloading pack…"));
        assert!(!home::offline_should_update_status(false, true, "Downloading pack…"));
    }

    #[test]
    fn to_home_snapshot_preserves_summary_labels_and_pair_status() {
        let mut packs = vec![(false, false); LANGUAGES.len()];
        let fa = LANGUAGES.iter().position(|(c, _)| *c == "fa").unwrap();
        let en = LANGUAGES.iter().position(|(c, _)| *c == "en").unwrap();
        packs[fa] = (true, false);
        packs[en] = (false, true);

        let snap = Snapshot {
            prefs: Preferences {
                enabled: true,
                shortcut: "Ctrl+Opt+T".into(),
                favorites: vec!["en".into()],
                recent: vec!["de".into()],
            },
            status: "Ready offline.".into(),
            compatibility: "Select text and press Ctrl+Opt+T.".into(),
            busy: false,
            packs,
            bytes: 2 * 1024 * 1024,
        };
        let expected_summary = snap.summary();
        let expected_labels = snap.labels();
        let expected_pair = snap.pair(fa, en);
        let expected_same = snap.pair(en, en);

        let home_snap = to_home_snapshot(snap);
        assert_eq!(home_snap.summary, expected_summary);
        assert_eq!(home_snap.labels, expected_labels);
        assert_eq!(home_snap.pair(fa, en), expected_pair);
        assert_eq!(home_snap.pair(en, en), expected_same);
    }
}
