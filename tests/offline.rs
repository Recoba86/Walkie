// SPDX-License-Identifier: GPL-3.0-or-later

#![cfg(any(windows, target_os = "macos"))]

use std::collections::HashSet;
use walkie::{config::Config, offline};

fn enabled() -> Config {
    let mut cfg = Config::default();
    cfg.offline.enabled = true;
    cfg.offline.shortcut = "Shift+F9".into();
    cfg
}

#[test]
fn legacy_config_keeps_dictation_and_ai_preferences() {
    let cfg: Config = serde_json::from_str(
        r#"{"chord":"F8","trailing_space":false,"ai_polish":{"enabled":true},
            "translation":{"cycle_shortcut":"F7","remember":true}}"#,
    )
    .unwrap();
    assert_eq!(cfg.chord, "F8");
    assert!(!cfg.trailing_space);
    assert!(cfg.ai_polish.enabled);
    assert_eq!(cfg.translation.cycle_shortcut, "F7");
    assert!(cfg.translation.remember);
    assert!(!cfg.offline.enabled);
    assert_eq!(cfg.offline.shortcut, Config::default().offline.shortcut);
    assert!(!offline::available(&cfg));
}

#[test]
fn partial_settings_inherit_a_usable_default_shortcut() {
    let cfg: Config = serde_json::from_str(r#"{"offline":{"enabled":true}}"#).unwrap();
    assert!(!cfg.offline.shortcut.trim().is_empty());
    offline::validate(&cfg).unwrap();
    assert!(offline::available(&cfg));
}

#[test]
fn changing_dictation_and_saving_preserves_offline_preferences() {
    let mut cfg = enabled();
    cfg.offline.favorites = vec!["fr".into(), "de".into()];
    cfg.offline.recent = vec!["de".into(), "es".into()];
    let updated = cfg.with_shortcut("F7".into(), Some("USB".into()));
    let saved: Config = serde_json::from_value(serde_json::to_value(updated).unwrap()).unwrap();
    assert_eq!(saved.chord, "F7");
    assert_eq!(saved.offline.shortcut, cfg.offline.shortcut);
    assert_eq!(saved.offline.favorites, cfg.offline.favorites);
    assert_eq!(saved.offline.recent, cfg.offline.recent);
    assert!(offline::available(&saved));
}

#[test]
fn selected_text_translation_coexists_with_both_ai_switches() {
    let mut cfg = enabled();
    cfg.ai_polish.model.clear();
    cfg.ai_polish.enhance_clean = false;
    cfg.translation.active_id = None;
    for polish in [true, false] {
        for profiles in [true, false] {
            for enabled in [true, false] {
                cfg.offline.enabled = enabled;
                cfg.ai_polish.enabled = polish;
                cfg.translation.enabled = profiles;
                assert_eq!(
                    offline::available(&cfg),
                    enabled,
                    "offline={enabled}, polish={polish}, profiles={profiles}"
                );
            }
        }
    }
}

#[test]
fn selection_shortcut_rejects_profile_cycle_and_direct_bindings() {
    let mut cfg = enabled();
    cfg.translation.enabled = true;
    cfg.translation.cycle_shortcut = "Shift+F8".into();
    cfg.translation.profiles[0].shortcut = "Shift+F9".into();
    for key in ["Shift+F8", "Shift+F9"] {
        cfg.offline.shortcut = key.into();
        assert!(offline::validate(&cfg).unwrap_err().contains("conflict"));
    }
    cfg.offline.shortcut = "Shift+F10".into();
    assert!(offline::available(&cfg));
}

#[test]
fn invalid_reserved_and_equivalent_dictation_shortcuts_cannot_arm() {
    let mut cfg = enabled();
    cfg.chord = "Ctrl+Shift+D".into();
    for key in [
        "",
        "  ",
        "Ctrl+",
        "unknown-key",
        "Esc",
        "Escape",
        "shift+CTRL+d",
    ] {
        cfg.offline.shortcut = key.into();
        assert!(offline::validate(&cfg).is_err(), "{key:?}");
        assert!(!offline::available(&cfg), "{key:?}");
    }
}

#[cfg(windows)]
#[test]
fn windows_cannot_rely_on_a_firmware_fn_key() {
    let mut cfg = enabled();
    cfg.offline.shortcut = "Fn".into();
    assert!(offline::validate(&cfg).is_err());
    assert!(!offline::available(&cfg));
}

#[test]
fn primary_modifier_must_not_start_recording_on_the_way_to_the_picker() {
    let mut cfg = enabled();
    cfg.chord = "RightCtrl".into();
    cfg.offline.shortcut = "Ctrl+F9".into();
    assert!(offline::validate(&cfg).is_err());
    assert!(!offline::available(&cfg));
}

#[test]
fn reassigning_dictation_rechecks_conflicts_in_both_directions() {
    let cfg = enabled();
    assert!(offline::available(&cfg));
    let conflict = cfg.with_shortcut(cfg.offline.shortcut.clone(), None);
    assert!(!offline::available(&conflict));
    assert!(offline::validate(&conflict).is_err());
    assert!(offline::available(
        &conflict.with_shortcut("F8".into(), None)
    ));
}

#[test]
fn every_language_in_the_pinned_catalog_can_be_a_source_or_target() {
    let cfg = enabled();
    let mut languages: HashSet<_> = offline::targets(&cfg, "en")
        .into_iter()
        .map(|(code, _)| code)
        .collect();
    assert!(languages.insert("en".to_owned()));
    assert_eq!(languages.len(), 82);
    assert!(languages.contains("fa"));
    for source in &languages {
        let rows = offline::targets(&cfg, source);
        assert_eq!(rows.len(), languages.len() - 1, "source={source}");
        let mut expected = languages.clone();
        expected.remove(source);
        let actual: HashSet<_> = rows.into_iter().map(|(code, _)| code).collect();
        assert_eq!(actual, expected, "source={source}");
    }
}

#[test]
fn preferences_promote_unique_valid_targets_and_preserve_the_remaining_catalog() {
    let mut cfg = enabled();
    cfg.offline.favorites.clear();
    cfg.offline.recent.clear();
    let catalog = offline::targets(&cfg, "en");
    for (code, label) in &catalog {
        assert!(!code.is_empty());
        assert_ne!(code, "en");
        assert!(!label.trim().is_empty());
    }
    let unique: HashSet<_> = catalog.iter().map(|(code, _)| code).collect();
    assert_eq!(unique.len(), catalog.len());

    cfg.offline.favorites = ["fr", "en", "fr", "unknown", "de"].map(String::from).into();
    cfg.offline.recent = ["de", "es", "en", "es", "it", "unknown"]
        .map(String::from)
        .into();
    let ranked = offline::targets(&cfg, "en");
    let promoted = ["fr", "de", "es", "it"];
    let mut expected = Vec::new();
    for code in promoted {
        expected.push(catalog.iter().find(|row| row.0 == code).unwrap().clone());
    }
    expected.extend(
        catalog
            .into_iter()
            .filter(|row| !promoted.contains(&row.0.as_str())),
    );
    assert_eq!(ranked, expected);
}
