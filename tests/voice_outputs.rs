// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg(any(windows, target_os = "macos"))]

use walkie::{
    ai_polish::AiProvider,
    config::Config,
    translation::{self, OutputRow},
};

// Use the public switch path with persistence off. Test bindings live in this
// integration test process, isolated from other suites and from the user's app.
fn checked_rows(cfg: &Config) -> Vec<OutputRow> {
    let rows = translation::output_rows(cfg);
    let menu = cfg.translation.menu();
    assert_eq!(rows.len(), 1 + cfg.translation.profiles.len());
    assert_eq!(rows[0].index, None);
    assert_eq!(rows.iter().filter(|row| row.active).count(), 1);
    let mut entries = menu.iter();
    for (pos, row) in rows.iter().enumerate() {
        assert_eq!(row.index, pos.checked_sub(1));
        if row
            .index
            .is_some_and(|i| !cfg.translation.profiles[i].enabled)
        {
            assert!(!row.active && row.request.is_none());
            continue;
        }
        let (_, switch, active) = entries.next().unwrap();
        assert_eq!(row.active, *active);
        assert_eq!(row.request, (!active).then_some(*switch));
    }
    assert!(entries.next().is_none());
    rows
}

#[test]
fn use_now_and_tray_agree_across_reorder_disable_and_return_to_dictation() {
    let mut cfg = Config::default();
    cfg.translation.enabled = true;
    cfg.translation.remember = false;
    cfg.translation.profiles[0].offline = true;
    cfg.translation.profiles[1].enabled = false;
    cfg.translation.profiles[2].in_cycle = false;
    let mut persisted = cfg.clone();
    let original = persisted.translation.clone();
    let mut activate = |cfg: &mut Config, row: &OutputRow| {
        assert!(!cfg.translation.remember);
        translation::switch(row.request.unwrap(), cfg, &mut persisted).unwrap()
    };

    let rows = checked_rows(&cfg);
    assert!(activate(&mut cfg, &rows[3]));
    assert_eq!(cfg.translation.active_id.as_deref(), Some("technical"));
    let old = checked_rows(&cfg);
    cfg.translation.move_profile(2, -2);
    translation::install(cfg.translation.bindings(&cfg.chord).unwrap());
    assert!(!activate(&mut cfg, &old[1]));
    assert!(!activate(&mut cfg, &old[0]));
    let moved = checked_rows(&cfg);
    assert!(moved[1].active);
    assert_eq!(moved[1].name, old[3].name);
    assert!(activate(&mut cfg, &moved[3]));
    assert_eq!(cfg.translation.active_id.as_deref(), Some("natural"));
    let offline = checked_rows(&cfg);
    assert!(activate(&mut cfg, &offline[0]));
    assert!(checked_rows(&cfg)[0].active);
    cfg.translation.profiles[0].enabled = false;
    assert!(checked_rows(&cfg)[1].request.is_none());
    cfg.translation.enabled = false;
    let disabled = translation::output_rows(&cfg);
    assert!(disabled[0].active && disabled.iter().all(|row| row.request.is_none()));
    assert_eq!(persisted.translation, original);
}

#[test]
fn output_labels_exclude_credentials_and_private_provider_details() {
    let mut cfg = Config::default();
    cfg.translation.enabled = true;
    cfg.translation.profiles[0].offline = true;
    cfg.translation.profiles[1].instruction = "private-prompt".into();
    cfg.ai_polish.provider = AiProvider::OpenAiCompat;
    cfg.ai_polish.model = "private-model".into();
    cfg.ai_polish.api_key_env = "private-key-env".into();
    cfg.ai_polish.enhance_clean = true;
    for enabled in [false, true] {
        cfg.ai_polish.enabled = enabled;
        for endpoint in [
            "https://api.example.org/private-tenant/v1?token=private-query#private-fragment",
            "https://name:private-password@api.example.org:8443/v1",
            "invalidآدرس",
        ] {
            cfg.ai_polish.endpoint = endpoint.into();
            let rows = translation::output_rows(&cfg);
            assert!(rows[1].detail.contains("On device"));
            assert!(rows[2].detail.contains("External API"));
            for row in &rows {
                for field in [&row.name, &row.detail, &row.badge] {
                    assert!(!field.contains("private-"));
                }
            }
        }
    }
}
