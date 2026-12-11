// SPDX-License-Identifier: GPL-3.0-or-later
//
// Local privacy-first dictation history and weekly usage statistics.
//
// Privacy & storage invariants:
// - Persistent disk storage (`local_data_dir()/history.json`) is strictly opt-in
//   (`history_enabled` defaults to `false` so upgrading users never silently
//   write transcripts to disk without consent).
// - When disk persistence is OFF, an in-memory session buffer still keeps recent
//   utterances for this run so one-click Copy and failed-delivery recovery work.
// - Single writer (the core loop), atomic `.tmp` + rename with `0600` perms on
//   Unix, bounded by BOTH `MAX_ENTRIES = 1000` and `MAX_BYTES = 2 MiB` plus
//   `retention_days` pruning.
// - Cancelled, protected (Secure Event Input / UIPI), and `--dry-run` sessions
//   are never persisted.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config;
use crate::polish::{AppCategory, WritingStyle};

pub const MAX_ENTRIES: usize = 1_000;
pub const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: u64,
    /// Unix timestamp in seconds (UTC).
    pub ts: i64,
    pub app_name: String,
    #[serde(default)]
    pub category: AppCategory,
    pub lang: String,
    #[serde(default)]
    pub style: WritingStyle,
    /// Only populated when `store_raw_text` is enabled AND differs from `final_text`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_text: Option<String>,
    pub final_text: String,
    pub words: usize,
    pub spoke_s: f64,
    pub wrote_ms: f64,
    pub ok: bool,
    #[serde(default)]
    pub note: String,
    /// Runtime-only flag: whether this entry was already loaded from or written to disk.
    #[serde(skip)]
    persisted: bool,
}

#[derive(Clone, Debug, Default)]
pub struct WeeklyStats {
    pub total_words: usize,
    pub total_dictations: usize,
    pub avg_wpm: usize,
    /// Words per day for the last 7 local calendar days, oldest -> today (`[6]`).
    pub daily_words: [usize; 7],
    /// Single-letter weekday labels matching `daily_words` (e.g. `"S"`, `"M"`, ...).
    pub daily_labels: [String; 7],
}

#[derive(Default)]
pub struct HistoryStore {
    path: PathBuf,
    persist_enabled: bool,
    store_raw_text: bool,
    retention_days: u32,
    next_id: u64,
    entries: Vec<HistoryEntry>,
    deleted_ids: Vec<u64>,
    cleared_disk: bool,
}

impl HistoryStore {
    pub fn load(persist_enabled: bool, store_raw_text: bool, retention_days: u32) -> Self {
        let path = config::local_data_dir().join("history.json");
        Self::load_from(path, persist_enabled, store_raw_text, retention_days)
    }

    pub fn load_from(
        path: PathBuf,
        persist_enabled: bool,
        store_raw_text: bool,
        retention_days: u32,
    ) -> Self {
        let mut entries: Vec<HistoryEntry> = if persist_enabled {
            fs::read_to_string(&path)
                .ok()
                .and_then(|s| serde_json::from_str::<Vec<HistoryEntry>>(&s).ok())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        for e in &mut entries {
            e.persisted = true;
        }
        let next_id = entries.iter().map(|e| e.id).max().unwrap_or(0).saturating_add(1);
        let mut store = Self {
            path,
            persist_enabled,
            store_raw_text,
            retention_days,
            next_id,
            entries,
            deleted_ids: Vec::new(),
            cleared_disk: false,
        };
        let pruned = store.prune(now_unix_s());
        if persist_enabled && pruned {
            let _ = store.save();
        }
        store
    }

    pub fn set_policy(&mut self, persist_enabled: bool, store_raw_text: bool, retention_days: u32) {
        let was_enabled = self.persist_enabled;
        self.persist_enabled = persist_enabled;
        self.store_raw_text = store_raw_text;
        self.retention_days = retention_days;
        if persist_enabled && !was_enabled {
            // Merge any un-cleared disk history without duplicating already-persisted
            // entries or resurrecting rows deleted during this session.
            if !self.cleared_disk
                && let Ok(text) = fs::read_to_string(&self.path)
                && let Ok(mut disk) = serde_json::from_str::<Vec<HistoryEntry>>(&text)
            {
                disk.retain(|e| !self.deleted_ids.contains(&e.id));
                for e in &mut disk {
                    e.persisted = true;
                }
                let mut next = disk
                    .iter()
                    .chain(self.entries.iter())
                    .map(|e| e.id)
                    .max()
                    .unwrap_or(0)
                    .saturating_add(1);
                let mut existing_ids: Vec<u64> = disk.iter().map(|e| e.id).collect();
                for mut e in self.entries.drain(..) {
                    if e.persisted && existing_ids.contains(&e.id) {
                        continue;
                    }
                    if existing_ids.contains(&e.id) {
                        e.id = next;
                        next = next.saturating_add(1);
                    }
                    existing_ids.push(e.id);
                    e.persisted = true;
                    disk.push(e);
                }
                self.entries = disk;
                self.next_id = next;
            } else {
                for e in &mut self.entries {
                    e.persisted = true;
                }
            }
            self.cleared_disk = false;
            self.prune(now_unix_s());
            let _ = self.save();
        } else if persist_enabled && self.prune(now_unix_s()) {
            let _ = self.save();
        }
    }

    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    pub fn last_text(&self) -> Option<&str> {
        self.entries.last().map(|e| e.final_text.as_str())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &mut self,
        app_name: String,
        category: AppCategory,
        lang: String,
        style: WritingStyle,
        raw_text: &str,
        final_text: String,
        words: usize,
        spoke_s: f64,
        wrote_ms: f64,
        ok: bool,
        note: String,
    ) -> HistoryEntry {
        let now = now_unix_s();
        let raw_opt = if self.store_raw_text && raw_text != final_text {
            Some(raw_text.to_owned())
        } else {
            None
        };
        let entry = HistoryEntry {
            id: self.next_id,
            ts: now,
            app_name,
            category,
            lang,
            style,
            raw_text: raw_opt,
            final_text,
            words,
            spoke_s,
            wrote_ms,
            ok,
            note,
            persisted: self.persist_enabled,
        };
        self.next_id = self.next_id.saturating_add(1);
        self.entries.push(entry.clone());
        self.prune(now);
        if self.persist_enabled {
            let _ = self.save();
        }
        entry
    }

    pub fn delete(&mut self, id: u64) -> Result<bool, String> {
        let Some(pos) = self.entries.iter().position(|e| e.id == id) else {
            return Ok(false);
        };
        let removed = self.entries.remove(pos);
        if self.persist_enabled {
            if let Err(e) = self.save() {
                self.entries.insert(pos, removed);
                return Err(e);
            }
        } else if removed.persisted {
            // Even when persistence is currently toggled off, deleting a row that
            // was previously persisted on disk must update the disk file so it
            // cannot resurrect on restart.
            if let Err(e) = remove_id_from_disk(&self.path, id) {
                self.entries.insert(pos, removed);
                return Err(e);
            }
        }
        if removed.persisted && !self.deleted_ids.contains(&id) {
            self.deleted_ids.push(id);
        }
        Ok(true)
    }

    pub fn clear(&mut self) -> Result<(), String> {
        if self.path.exists() {
            fs::remove_file(&self.path)
                .map_err(|e| format!("could not remove {}: {e}", self.path.display()))?;
        }
        self.entries.clear();
        self.deleted_ids.clear();
        self.cleared_disk = true;
        Ok(())
    }

    pub fn search(&self, query: &str, category: Option<AppCategory>) -> Vec<HistoryEntry> {
        let q = query.trim().to_ascii_lowercase();
        self.entries
            .iter()
            .rev()
            .filter(|e| category.is_none_or(|c| e.category == c))
            .filter(|e| {
                if q.is_empty() {
                    return true;
                }
                e.final_text.to_ascii_lowercase().contains(&q)
                    || e.app_name.to_ascii_lowercase().contains(&q)
                    || e.lang.to_ascii_lowercase().contains(&q)
            })
            .cloned()
            .collect()
    }

    pub fn weekly_stats(&self) -> WeeklyStats {
        compute_weekly_stats(&self.entries, now_unix_s(), local_utc_offset_s())
    }

    fn prune(&mut self, now_s: i64) -> bool {
        let before = self.entries.len();
        if self.retention_days > 0 {
            let cutoff = now_s.saturating_sub((self.retention_days as i64).saturating_mul(86_400));
            self.entries.retain(|e| e.ts >= cutoff);
        }
        if self.entries.len() > MAX_ENTRIES {
            let drop_n = self.entries.len() - MAX_ENTRIES;
            self.entries.drain(..drop_n);
        }
        // Bound total serialized size under MAX_BYTES by dropping oldest entries.
        while self.entries.len() > 1 && approx_bytes(&self.entries) > MAX_BYTES {
            self.entries.remove(0);
        }
        self.entries.len() != before
    }

    fn save(&mut self) -> Result<(), String> {
        // Enforce MAX_BYTES on the actual serialized JSON payload before writing.
        let mut json =
            serde_json::to_string(&self.entries).map_err(|e| format!("encode history: {e}"))?;
        while self.entries.len() > 1 && json.len() > MAX_BYTES {
            self.entries.remove(0);
            json = serde_json::to_string(&self.entries)
                .map_err(|e| format!("encode history: {e}"))?;
        }
        // Even a single huge entry must never exceed MAX_BYTES on disk.
        if json.len() > MAX_BYTES && !self.entries.is_empty() {
            if let Some(entry) = self.entries.last_mut() {
                entry.raw_text = None;
            }
            json = serde_json::to_string(&self.entries)
                .map_err(|e| format!("encode history: {e}"))?;
            while json.len() > MAX_BYTES {
                let over = json.len() - MAX_BYTES;
                let can_shrink = if let Some(entry) = self.entries.last_mut() {
                    if entry.final_text.is_empty() {
                        false
                    } else {
                        let target_len = entry.final_text.len().saturating_sub(over.max(64));
                        let mut cut = target_len;
                        while cut > 0 && !entry.final_text.is_char_boundary(cut) {
                            cut -= 1;
                        }
                        entry.final_text.truncate(cut);
                        true
                    }
                } else {
                    false
                };
                if !can_shrink {
                    break;
                }
                json = serde_json::to_string(&self.entries)
                    .map_err(|e| format!("encode history: {e}"))?;
            }
            // If metadata alone still exceeds MAX_BYTES, trim metadata fields and
            // as a last resort drop the entry so disk payload NEVER exceeds MAX_BYTES.
            if json.len() > MAX_BYTES {
                if let Some(entry) = self.entries.last_mut() {
                    entry.note.clear();
                    entry.app_name.truncate(entry.app_name.floor_char_boundary(64.min(entry.app_name.len())));
                    entry.lang.truncate(entry.lang.floor_char_boundary(32.min(entry.lang.len())));
                }
                json = serde_json::to_string(&self.entries)
                    .map_err(|e| format!("encode history: {e}"))?;
                if json.len() > MAX_BYTES {
                    self.entries.clear();
                    json = String::from("[]");
                }
            }
        }
        save_json(&self.path, &json)?;
        for e in &mut self.entries {
            e.persisted = true;
        }
        Ok(())
    }
}

fn approx_bytes(entries: &[HistoryEntry]) -> usize {
    entries
        .iter()
        .map(|e| {
            160 + e.final_text.len()
                + e.raw_text.as_ref().map_or(0, String::len)
                + e.app_name.len()
                + e.note.len()
        })
        .sum()
}

fn remove_id_from_disk(path: &Path, id: u64) -> Result<(), String> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("could not read {}: {e}", path.display())),
    };
    let mut disk: Vec<HistoryEntry> = serde_json::from_str(&text)
        .map_err(|e| format!("could not parse {}: {e}", path.display()))?;
    let before = disk.len();
    disk.retain(|e| e.id != id);
    if disk.len() != before {
        let json = serde_json::to_string(&disk).map_err(|e| format!("encode history: {e}"))?;
        save_json(path, &json)?;
    }
    Ok(())
}

fn save_json(path: &Path, json: &str) -> Result<(), String> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    let _ = fs::remove_file(&tmp);
    {
        use std::io::Write;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // Create a fresh temp file directly with mode 0600 so transcripts are
            // never briefly world-readable before rename (and pre-existing looser
            // temp files cannot survive).
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = f.set_permissions(fs::Permissions::from_mode(0o600));
        }
        f.write_all(json.as_bytes()).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        f.sync_all().map_err(|e| format!("sync {}: {e}", tmp.display()))?;
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("replace {}: {e}", path.display()));
    }
    Ok(())
}

pub fn now_unix_s() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Best-effort local UTC offset in seconds (POSIX `localtime_r` on macOS/Unix;
/// `0` fallback if unavailable).
pub fn local_utc_offset_s() -> i64 {
    #[cfg(unix)]
    {
        let now = now_unix_s() as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let ptr = unsafe { libc::localtime_r(&now, &mut tm) };
        if !ptr.is_null() {
            return tm.tm_gmtoff as i64;
        }
        0
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// Format a Unix timestamp as `HH:MM` in local time for History rows.
pub fn format_hhmm(ts: i64) -> String {
    let local = ts.saturating_add(local_utc_offset_s()).rem_euclid(86_400);
    let h = local / 3600;
    let m = (local % 3600) / 60;
    format!("{h:02}:{m:02}")
}

/// Compute last-7-local-days stats. `day_index` 0..=6 maps oldest -> today.
pub fn compute_weekly_stats(
    entries: &[HistoryEntry],
    now_s: i64,
    utc_offset_s: i64,
) -> WeeklyStats {
    let today_day = now_s.saturating_add(utc_offset_s).div_euclid(86_400);
    let start_day = today_day - 6;

    // 1970-01-01 was Thursday (index 4 where Sun=0..Sat=6).
    const WEEKDAYS: [&str; 7] = ["S", "M", "T", "W", "T", "F", "S"];
    let mut daily_labels = std::array::from_fn(|i| {
        let day = start_day + i as i64;
        let wd = (day + 4).rem_euclid(7) as usize;
        WEEKDAYS[wd].to_owned()
    });
    let mut daily_words = [0usize; 7];
    let mut total_words = 0usize;
    let mut total_dictations = 0usize;
    let mut total_spoke_s = 0.0f64;

    for e in entries {
        if e.words == 0 {
            continue;
        }
        let d = e.ts.saturating_add(utc_offset_s).div_euclid(86_400);
        if d >= start_day && d <= today_day {
            let idx = (d - start_day) as usize;
            daily_words[idx] = daily_words[idx].saturating_add(e.words);
            total_words = total_words.saturating_add(e.words);
            total_dictations += 1;
            if e.spoke_s.is_finite() && e.spoke_s > 0.0 {
                total_spoke_s += e.spoke_s;
            }
        }
    }

    let avg_wpm = if total_spoke_s >= 1.0 {
        ((total_words as f64) / (total_spoke_s / 60.0)).round() as usize
    } else {
        0
    };
    let _ = &mut daily_labels;
    WeeklyStats {
        total_words,
        total_dictations,
        avg_wpm,
        daily_words,
        daily_labels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn tmp_path(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("walkie-hist-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        dir.join("history.json")
    }

    #[test]
    fn disabled_history_never_writes_to_disk_but_keeps_session_copy() {
        let p = tmp_path("disabled");
        let mut store = HistoryStore::load_from(p.clone(), false, false, 30);
        store.record(
            String::from("Telegram"),
            AppCategory::Messaging,
            String::from("Persian"),
            WritingStyle::Clean,
            "سلام",
            String::from("سلام"),
            1,
            1.2,
            40.0,
            true,
            String::new(),
        );
        assert!(!p.exists());
        assert_eq!(store.last_text(), Some("سلام"));
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn enabled_history_persists_searches_deletes_and_computes_weekly_stats() {
        let p = tmp_path("enabled");
        let mut store = HistoryStore::load_from(p.clone(), true, false, 30);
        let e1 = store.record(
            String::from("Telegram"),
            AppCategory::Messaging,
            String::from("Persian"),
            WritingStyle::Clean,
            "ببرش به گیت هاب",
            String::from("ببرش به GitHub"),
            3,
            2.0,
            55.0,
            true,
            String::new(),
        );
        assert!(e1.raw_text.is_none(), "store_raw_text is false by default");
        let e2 = store.record(
            String::from("Terminal"),
            AppCategory::Terminal,
            String::from("English"),
            WritingStyle::Clean,
            "cargo test.",
            String::from("cargo test"),
            2,
            1.0,
            30.0,
            true,
            String::new(),
        );
        assert!(p.exists());

        // Reload from disk and verify search & filter.
        let mut reloaded = HistoryStore::load_from(p.clone(), true, false, 30);
        assert_eq!(reloaded.entries().len(), 2);
        assert_eq!(reloaded.search("github", None).len(), 1);
        assert_eq!(reloaded.search("", Some(AppCategory::Terminal)).len(), 1);

        let stats = reloaded.weekly_stats();
        assert_eq!(stats.total_words, 5);
        assert_eq!(stats.total_dictations, 2);
        assert_eq!(stats.daily_words[6], 5);
        assert_eq!(stats.avg_wpm, 100); // 5 words in 3.0 s = 100 wpm

        assert!(reloaded.delete(e2.id).unwrap());
        assert_eq!(reloaded.entries().len(), 1);
        // Toggling persistence off then back on must NOT duplicate existing entries or resurrect e2.
        reloaded.set_policy(false, false, 30);
        reloaded.set_policy(true, false, 30);
        assert_eq!(reloaded.entries().len(), 1);
        reloaded.clear().unwrap();
        assert!(!p.exists());
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn deleting_persisted_row_while_off_updates_disk_and_ephemeral_id_cannot_delete_disk_row() {
        let p = tmp_path("off_delete");
        {
            let mut s1 = HistoryStore::load_from(p.clone(), true, false, 30);
            let e1 = s1.record(
                String::from("Notes"),
                AppCategory::Notes,
                String::from("Persian"),
                WritingStyle::Clean,
                "متن اول",
                String::from("متن اول"),
                2,
                1.0,
                20.0,
                true,
                String::new(),
            );
            let e2 = s1.record(
                String::from("Notes"),
                AppCategory::Notes,
                String::from("Persian"),
                WritingStyle::Clean,
                "متن دوم",
                String::from("متن دوم"),
                2,
                1.0,
                20.0,
                true,
                String::new(),
            );
            // Toggle persistence off and delete persisted e2: disk must also drop e2.
            s1.set_policy(false, false, 30);
            assert!(s1.delete(e2.id).unwrap());
            assert_eq!(e1.id, 1);
        }
        // Fresh restart with persistence disabled: ephemeral entry also gets id=1.
        // Deleting ephemeral id=1 must NOT delete persisted id=1 when re-enabled!
        let mut s2 = HistoryStore::load_from(p.clone(), false, false, 30);
        let eph = s2.record(
            String::from("Mail"),
            AppCategory::Email,
            String::from("Persian"),
            WritingStyle::Clean,
            "موقت",
            String::from("موقت"),
            1,
            0.5,
            10.0,
            true,
            String::new(),
        );
        assert_eq!(eph.id, 1);
        assert!(s2.delete(eph.id).unwrap());
        s2.set_policy(true, false, 30);
        assert_eq!(s2.entries().len(), 1);
        assert_eq!(s2.entries()[0].final_text, "متن اول");
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn single_oversized_entry_is_clamped_within_two_mib_cap() {
        let p = tmp_path("oversize");
        let mut s = HistoryStore::load_from(p.clone(), true, true, 30);
        let huge = "a".repeat(MAX_BYTES + 200_000);
        s.record(
            String::from("Notes"),
            AppCategory::Notes,
            String::from("English"),
            WritingStyle::Clean,
            &huge,
            huge.clone(),
            1,
            1.0,
            10.0,
            true,
            String::new(),
        );
        let written = fs::read(&p).expect("history.json written");
        assert!(written.len() <= MAX_BYTES, "wrote {} bytes > {}", written.len(), MAX_BYTES);
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }
}
