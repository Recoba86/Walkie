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
// - The core loop is the only writer. Each update atomically replaces a private
//   JSON array. Only an explicitly configured age policy can expire transcripts.
// - Cancelled, protected (Secure Event Input / UIPI), and `--dry-run` sessions
//   are never persisted.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config;
use crate::polish::{AppCategory, WritingStyle};

// Only for recognising a potentially incomplete pre-0.3.5 archive on import.
const LEGACY_ROW_COUNT: usize = 1_000;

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
    // The first row of a 0.3.5 file can carry daily counts for already
    // evicted transcripts. They expire normally and never replace new text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prior_activity: Option<Box<ArchivedActivity>>,
    /// Runtime-only flag: whether this entry was already loaded from or written to disk.
    #[serde(skip)]
    persisted: bool,
}

impl HistoryEntry {
    /// Whether this entry belongs to persistent history (loaded from disk or
    /// recorded while saving was enabled) rather than session-only memory.
    /// Reflects the entry's storage mode, not a confirmed disk flush.
    pub fn is_persisted(&self) -> bool {
        self.persisted
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct DayTotals {
    words: usize,
    dictations: usize,
    spoke_s: f64,
}

impl DayTotals {
    fn add(&mut self, other: Self) {
        self.words = self.words.saturating_add(other.words);
        self.dictations = self.dictations.saturating_add(other.dictations);
        if other.spoke_s.is_finite() && other.spoke_s > 0.0 {
            self.spoke_s += other.spoke_s;
        }
    }

    fn record(&mut self, entry: &HistoryEntry) {
        if entry.words != 0 {
            self.add(Self { words: entry.words, dictations: 1, spoke_s: entry.spoke_s });
        }
    }

    fn wpm(self) -> usize {
        if self.spoke_s >= 1.0 {
            (self.words as f64 * 60.0 / self.spoke_s).round() as usize
        } else {
            0
        }
    }
}

/// A maximum of seven daily totals, never text, application names or timestamps.
/// Local days are fixed at eviction. Manual deletion never contributes.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ArchivedActivity {
    days: BTreeMap<i64, DayTotals>,
    // A legacy history already at capacity may have lost part of its first day.
    partial_through: Option<i64>,
}

impl ArchivedActivity {
    fn is_empty(&self) -> bool {
        self.days.is_empty() && self.partial_through.is_none()
    }

    fn retain(&mut self, today: i64, since: i64) {
        self.days.retain(|&day, _| (since..=today).contains(&day));
        self.partial_through = self.partial_through.filter(|&day| (today - 6..=today).contains(&day));
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WeeklyStats {
    pub total_words: usize,
    pub total_dictations: usize,
    pub avg_wpm: usize,
    /// Words per day for the last 7 local calendar days, oldest -> today (`[6]`).
    pub daily_words: [usize; 7],
    /// Short weekday names distinguish Tuesday from Thursday and Saturday from Sunday.
    pub daily_labels: [String; 7],
    pub daily_dictations: [usize; 7],
    pub daily_wpm: [usize; 7],
    today: i64,
    partial_through: Option<i64>,
}

#[derive(Default)]
pub struct HistoryStore {
    path: PathBuf,
    persist_enabled: bool,
    store_raw_text: bool,
    retention_days: u32,
    next_id: u64,
    // A published snapshot shares the individual strings across writes.
    entries: Arc<Vec<Arc<HistoryEntry>>>,
    archived: ArchivedActivity,
    // Set only for a nonempty, appendable array matching all saved rows.
    // A deletion, expiry or failed write requires a full atomic save.
    append_size: Option<u64>,
    weekly_cache: RefCell<Option<(i64, WeeklyStats)>>,
    disk_loaded: bool,
    read_failed: bool,
    last_error: Option<String>,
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
        let (disk, last_error) = if persist_enabled {
            match read_disk(&path) {
                Ok(data) => (data, None),
                Err(error) => (DiskHistory::default(), Some(error)),
            }
        } else {
            (DiskHistory::default(), None)
        };
        let DiskHistory { entries, archived, append_size } = disk;
        let next_id = entries.iter().map(|e| e.id).max().unwrap_or(0).saturating_add(1);
        let mut store = Self {
            path,
            persist_enabled,
            store_raw_text,
            retention_days,
            next_id,
            entries: Arc::new(entries),
            archived,
            append_size,
            weekly_cache: RefCell::default(),
            disk_loaded: persist_enabled && last_error.is_none(),
            read_failed: last_error.is_some(),
            last_error,
        };
        let pruned = store.prune(now_unix_s());
        if persist_enabled && pruned {
            store.last_error = store.save().err();
        }
        store
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.last_error.take()
    }

    pub fn save_policy(
        &mut self,
        runtime: &mut config::Config,
        saved: &mut config::Config,
        enabled: bool,
        raw: bool,
        days: u32,
        write: impl FnOnce(&config::Config) -> Result<(), String>,
    ) -> Result<(), String> {
        let candidate = config::Config {
            history_enabled: enabled,
            store_raw_text: raw,
            history_retention_days: days,
            ..saved.clone()
        };
        if let Err(error) = write(&candidate) {
            runtime.history_enabled &= enabled;
            runtime.store_raw_text &= raw;
            saved.history_enabled &= enabled;
            saved.store_raw_text &= raw;
            self.set_policy(runtime.history_enabled, runtime.store_raw_text, runtime.history_retention_days);
            return Err(error);
        }
        *saved = candidate;
        runtime.history_enabled = enabled;
        runtime.store_raw_text = raw;
        runtime.history_retention_days = days;
        self.set_policy(enabled, raw, days);
        self.take_error().map_or(Ok(()), Err)
    }

    pub fn set_policy(&mut self, persist_enabled: bool, store_raw_text: bool, retention_days: u32) {
        self.weekly_cache.get_mut().take();
        self.persist_enabled = persist_enabled;
        self.store_raw_text = store_raw_text;
        self.retention_days = retention_days;
        // Load once. Session-only rows must stay in memory on every resume.
        if persist_enabled && !self.disk_loaded {
            let DiskHistory { entries: mut disk, archived, append_size } = match read_disk(&self.path) {
                Ok(data) => data,
                Err(error) => {
                    self.read_failed = true;
                    self.last_error = Some(error);
                    return;
                }
            };
            self.disk_loaded = true;
            self.read_failed = false;
            self.archived = archived;
            self.append_size = append_size;
            let mut next = disk.iter().chain(self.entries.iter()).map(|e| e.id)
                .max().unwrap_or(0).saturating_add(1);
            let mut existing_ids: HashSet<u64> = disk.iter().map(|e| e.id).collect();
            for mut e in Arc::unwrap_or_clone(std::mem::take(&mut self.entries)) {
                if !existing_ids.insert(e.id) {
                    Arc::make_mut(&mut e).id = next;
                    next = next.saturating_add(1);
                }
                disk.push(e);
            }
            // Session-only rows stay off disk and in their original order.
            disk.sort_by_key(|e| e.ts);
            self.entries = Arc::new(disk);
            self.next_id = next;
        }
        if persist_enabled && self.prune(now_unix_s()) {
            self.last_error = self.save().err();
        }
    }

    pub fn entries(&self) -> &[Arc<HistoryEntry>] {
        &self.entries
    }

    pub fn snapshot(&self) -> Arc<Vec<Arc<HistoryEntry>>> {
        Arc::clone(&self.entries)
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
    ) -> Arc<HistoryEntry> {
        let now = now_unix_s();
        let persisted = self.persist_enabled && !self.read_failed;
        let raw_opt = if persisted && self.store_raw_text && raw_text != final_text {
            Some(raw_text.to_owned())
        } else {
            None
        };
        let entry = Arc::new(HistoryEntry {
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
            prior_activity: None,
            persisted,
        });
        self.next_id = self.next_id.saturating_add(1);
        Arc::make_mut(&mut self.entries).push(entry.clone());
        self.prune(now);
        if persisted {
            self.last_error = match self.append_size.take() {
                Some(size) => save_json(&self.path, Some(size), |out| {
                    out.write_all(b",")?;
                    serde_json::to_writer(&mut *out, entry.as_ref())?;
                    out.write_all(b"]")
                }).map(|len| self.append_size = Some(len)),
                None => self.save(),
            }.err();
        }
        entry
    }

    pub fn delete(&mut self, id: u64) -> Result<bool, String> {
        let Some(pos) = self.entries.iter().position(|e| e.id == id) else {
            return Ok(false);
        };
        let removed = Arc::make_mut(&mut self.entries).remove(pos);
        if self.persist_enabled && removed.persisted {
            if let Err(e) = self.save() {
                Arc::make_mut(&mut self.entries).insert(pos, removed);
                return Err(e);
            }
        } else if removed.persisted {
            // Even when persistence is currently toggled off, deleting a row that
            // was previously persisted on disk must update the disk file so it
            // cannot resurrect on restart.
            self.append_size = None;
            if let Err(e) = remove_id_from_disk(&self.path, id) {
                Arc::make_mut(&mut self.entries).insert(pos, removed);
                return Err(e);
            }
        }
        self.weekly_cache.get_mut().take();
        if !self.entries.iter().any(|e| e.persisted) && removed.persisted {
            self.archived = ArchivedActivity::default();
        }
        Ok(true)
    }

    pub fn clear(&mut self) -> Result<(), String> {
        // An interrupted atomic write can leave a private staging file.
        for path in [&self.path.with_extension("json.tmp"), &self.path] {
            if let Err(error) = fs::remove_file(path) && error.kind() != io::ErrorKind::NotFound {
                return Err(format!("could not remove {}: {error}", path.display()));
            }
        }
        self.read_failed = false;
        self.last_error = None;
        self.entries = Arc::default();
        self.archived = ArchivedActivity::default();
        self.append_size = None;
        self.weekly_cache.get_mut().take();
        self.disk_loaded = true;
        Ok(())
    }

    pub fn search(&self, query: &str, category: Option<AppCategory>) -> Vec<Arc<HistoryEntry>> {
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
        let now = now_unix_s();
        let offset = utc_offset_at(now);
        let today = (now + offset).div_euclid(86_400);
        if let Some((cached_offset, stats)) = &*self.weekly_cache.borrow()
            && *cached_offset == offset && stats.today == today
        {
            return stats.clone();
        }
        let since = archive_start(today, self.retention_days);
        // Avoid a time-zone lookup for old transcripts, even if the system
        // clock moved backwards and the rows aren't strictly chronological.
        let oldest = (today - 7) * 86_400;
        let recent = self.entries.iter().filter(|e| e.ts >= oldest).map(Arc::as_ref);
        let mut stats = aggregate_week(recent, today, local_day, &[&self.archived], since);
        if since > today - 6 {
            stats.partial_through = Some(stats.partial_through.unwrap_or(i64::MIN).max(since - 1));
        }
        self.weekly_cache.replace(Some((offset, stats.clone())));
        stats
    }

    fn prune(&mut self, now_s: i64) -> bool {
        self.weekly_cache.get_mut().take();
        let before = self.entries.len();
        let archive_before = (self.archived.days.len(), self.archived.partial_through);
        let today = local_day(now_s);
        let since = archive_start(today, self.retention_days);
        self.archived.retain(today, since);
        if self.retention_days > 0 {
            let cutoff = now_s.saturating_sub((self.retention_days as i64).saturating_mul(86_400));
            if self.entries.iter().any(|e| e.ts < cutoff) {
                Arc::make_mut(&mut self.entries).retain(|e| e.ts >= cutoff);
            }
        }
        let changed = self.entries.len() != before
            || archive_before != (self.archived.days.len(), self.archived.partial_through);
        if changed {
            self.append_size = None;
        }
        changed
    }

    fn save(&mut self) -> Result<(), String> {
        self.append_size = None;
        if self.read_failed {
            return Err(String::from("History could not be read; disk writes are paused"));
        }
        self.append_size = write_rows(&self.path, &self.entries, &self.archived)?;
        Ok(())
    }
}

#[derive(Default)]
struct DiskHistory {
    entries: Vec<Arc<HistoryEntry>>,
    archived: ArchivedActivity,
    append_size: Option<u64>,
}

fn read_disk(path: &Path) -> Result<DiskHistory, String> {
    let bytes = match fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(format!("could not read {}: {e}", path.display())),
    };
    let mut rows: Vec<HistoryEntry> =
        serde_json::from_slice(&bytes).map_err(|e| format!("could not parse {}: {e}", path.display()))?;
    let legacy_full = rows.len() == LEGACY_ROW_COUNT;
    let mut disk = DiskHistory::default();
    if let Some(first) = rows.first_mut() {
        disk.append_size = bytes.ends_with(b"]").then_some(bytes.len() as u64);
        if let Some(archive) = first.prior_activity.take() {
            disk.archived = *archive;
        } else if first.id > 1 {
            // On the next write, mark a non-1 start as known even if it
            // results from a manual deletion or a paused session.
            if legacy_full {
                disk.archived.partial_through = Some(local_day(first.ts));
            }
            disk.append_size = None;
        }
    }
    drop(bytes);
    disk.entries = rows.into_iter().map(|mut e| {
        e.persisted = true;
        Arc::new(e)
    }).collect();
    Ok(disk)
}

fn remove_id_from_disk(path: &Path, id: u64) -> Result<(), String> {
    let mut disk = read_disk(path)?;
    let before = disk.entries.len();
    disk.entries.retain(|e| e.id != id);
    if disk.entries.len() != before {
        write_rows(path, &disk.entries, &disk.archived)?;
    }
    Ok(())
}

// Stream a full rewrite for deletion, expiry or the first save. Do not build
// a second copy of an unbounded archive in memory or serialize paused rows.
fn write_rows(path: &Path, entries: &[Arc<HistoryEntry>], archived: &ArchivedActivity) -> Result<Option<u64>, String> {
    let mut rows = entries.iter().filter(|e| e.persisted).map(Arc::as_ref);
    let first = rows.next();
    let len = save_json(path, None, |out| {
        out.write_all(b"[")?;
        if let Some(row) = first {
            if !archived.is_empty() || row.id > 1 {
                let mut head = row.clone();
                head.prior_activity = Some(Box::new(archived.clone()));
                serde_json::to_writer(&mut *out, &head)?;
            } else {
                serde_json::to_writer(&mut *out, row)?;
            }
            for row in rows {
                out.write_all(b",")?;
                serde_json::to_writer(&mut *out, row)?;
            }
        }
        out.write_all(b"]")
    })?;
    Ok(first.map(|_| len))
}

// Only edit a private staging file. On macOS fs::copy uses APFS file cloning
// for a fresh destination. An ordinary append then dirties just the last
// blocks. Other file systems copy the bytes without re-encoding old text.
fn stage_json(path: &Path, tmp: &Path, append_size: Option<u64>) -> io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let Some(size) = append_size else { return opts.open(tmp) };
    let mut src = fs::File::open(path)?;
    let meta = src.metadata()?;
    if meta.len() != size || size < 3 {
        return Err(io::Error::other("History changed on disk"));
    }
    src.seek(SeekFrom::End(-1))?;
    let mut end = [0];
    src.read_exact(&mut end)?;
    if end != *b"]" {
        return Err(io::Error::other("Incomplete history on disk"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o777 != 0o600 {
            // Copy older, less restricted files into a fresh private file.
            let mut file = opts.open(tmp)?;
            src.rewind()?;
            if io::copy(&mut src.take(size - 1), &mut file)? != size - 1 {
                return Err(io::Error::other("History changed while copying"));
            }
            return Ok(file);
        }
    }
    if fs::copy(path, tmp)? != size {
        return Err(io::Error::other("History changed while copying"));
    }
    let mut file = fs::OpenOptions::new().write(true).open(tmp)?;
    file.seek(SeekFrom::End(-1))?;
    Ok(file)
}

fn save_json(
    path: &Path,
    append_size: Option<u64>,
    write: impl FnOnce(&mut BufWriter<fs::File>) -> io::Result<()>,
) -> Result<u64, String> {
    let tmp = path.with_extension("json.tmp");
    let replace = || -> io::Result<u64> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        if let Err(error) = fs::remove_file(&tmp)
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        let mut out = BufWriter::new(stage_json(path, &tmp, append_size)?);
        write(&mut out)?;
        out.flush()?;
        out.get_ref().sync_all()?;
        let len = out.get_ref().metadata()?.len();
        drop(out);
        fs::rename(&tmp, path)?;
        Ok(len)
    };
    replace().map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("could not save {}: {e}", path.display())
    })
}

pub fn now_unix_s() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Local UTC offset in seconds now.
pub fn local_utc_offset_s() -> i64 {
    utc_offset_at(now_unix_s())
}

/// Best-effort local UTC offset in seconds at `ts`, which differs from today's on
/// the other side of a daylight-saving change (`0` if unavailable).
fn utc_offset_at(ts: i64) -> i64 {
    #[cfg(unix)]
    {
        let now = ts as libc::time_t;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        let ptr = unsafe { libc::localtime_r(&now, &mut tm) };
        if !ptr.is_null() {
            return tm.tm_gmtoff as i64;
        }
        0
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows_sys::Win32::System::Time::{
            FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
        };
        // FILETIME counts 100 ns units from 1601-01-01.
        const EPOCH_1601_S: i64 = 11_644_473_600;
        let ticks = ts.saturating_add(EPOCH_1601_S).max(0).saturating_mul(10_000_000) as u64;
        let utc = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
        let mut parts: SYSTEMTIME = unsafe { std::mem::zeroed() };
        let mut shifted: SYSTEMTIME = unsafe { std::mem::zeroed() };
        let mut local = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let ok = unsafe {
            FileTimeToSystemTime(&utc, &mut parts) != 0
                && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &parts, &mut shifted) != 0
                && SystemTimeToFileTime(&shifted, &mut local) != 0
        };
        if !ok {
            return 0;
        }
        let local = (u64::from(local.dwHighDateTime) << 32) | u64::from(local.dwLowDateTime);
        // Rounded, because SYSTEMTIME only carries milliseconds.
        ((local as i64 - ticks as i64) as f64 / 10_000_000.0).round() as i64
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = ts;
        0
    }
}

/// Format a Unix timestamp as `HH:MM` in local time for History rows.
pub fn format_hhmm(ts: i64) -> String {
    let local = ts.saturating_add(utc_offset_at(ts)).rem_euclid(86_400);
    let h = local / 3600;
    let m = (local % 3600) / 60;
    format!("{h:02}:{m:02}")
}

/// Format a Unix timestamp as `HH:MM:SS` in local time for AI Activity rows.
pub fn format_hhmmss(ts: i64) -> String {
    let local = ts.saturating_add(utc_offset_at(ts)).rem_euclid(86_400);
    let h = local / 3600;
    let m = (local % 3600) / 60;
    let s = local % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

/// The core loop normally sleeps until the next user action. Wake at local
/// midnight as well so an idle Studio window tracks the calendar. Recheck the
/// offset at most an hour later to handle clock changes without a polling loop.
pub fn calendar_wait() -> (i64, std::time::Duration) {
    let now = now_unix_s();
    let local = now.saturating_add(utc_offset_at(now));
    let seconds = 86_400 - local.rem_euclid(86_400);
    (local.div_euclid(86_400), std::time::Duration::from_secs(seconds.min(3600) as u64))
}

fn local_day(ts: i64) -> i64 {
    ts.saturating_add(utc_offset_at(ts)).div_euclid(86_400)
}

// A day total cannot be split at an hourly retention cutoff. Drop the entire
// aggregate for the boundary day, keeping only the surviving individual rows.
fn archive_start(today: i64, retention_days: u32) -> i64 {
    if retention_days == 0 { today - 6 } else { today - i64::from(retention_days.min(7)) + 1 }
}

/// Deterministic fixed-offset variant for callers with a specified time zone.
/// The live history uses the offset *at each entry* across daylight saving.
pub fn compute_weekly_stats(entries: &[HistoryEntry], now_s: i64, utc_offset_s: i64) -> WeeklyStats {
    let day = |ts: i64| ts.saturating_add(utc_offset_s).div_euclid(86_400);
    let today = day(now_s);
    aggregate_week(entries, today, day, &[], today - 6)
}

fn aggregate_week<'a>(
    entries: impl IntoIterator<Item = &'a HistoryEntry>,
    today: i64,
    day_at: impl Fn(i64) -> i64,
    archives: &[&ArchivedActivity],
    since: i64,
) -> WeeklyStats {
    let first = today - 6;
    let mut days = [DayTotals::default(); 7];
    let mut partial_through = None;
    for archive in archives {
        partial_through = partial_through.max(archive.partial_through);
        for (&day, &total) in archive.days.range(since..=today) {
            days[(day - first) as usize].add(total);
        }
    }
    for e in entries {
        let day = day_at(e.ts);
        if (first..=today).contains(&day) {
            days[(day - first) as usize].record(e);
        }
    }
    let mut total = DayTotals::default();
    for day in days { total.add(day); }
    WeeklyStats {
        today,
        partial_through,
        total_words: total.words,
        total_dictations: total.dictations,
        avg_wpm: total.wpm(),
        daily_words: days.map(|d| d.words),
        daily_dictations: days.map(|d| d.dictations),
        daily_wpm: days.map(DayTotals::wpm),
        daily_labels: std::array::from_fn(|i| weekday(first + i as i64).to_owned()),
    }
}

fn weekday(day: i64) -> &'static str {
    // 1970-01-01 was Thursday.
    ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][(day + 4).rem_euclid(7) as usize]
}

fn calendar_date(day: i64) -> (i64, &'static str, i64) {
    // Gregorian calendar, counting years from March so Feb 29 is at the end.
    let era = (day + 719468).div_euclid(146097);
    let cycle_day = (day + 719468).rem_euclid(146097);
    let year = (cycle_day - cycle_day / 1460 + cycle_day / 36524 - cycle_day / 146096) / 365;
    let ordinal = cycle_day - (365 * year + year / 4 - year / 100);
    let month = (5 * ordinal + 2) / 153;
    let names = ["Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec", "Jan", "Feb"];
    (era * 400 + year + i64::from(month >= 10), names[month as usize], ordinal - (153 * month + 2) / 5 + 1)
}

/// Show a date on long history lists so the same time on different days is distinguishable.
pub fn history_time(ts: i64) -> String {
    let local = ts.saturating_add(utc_offset_at(ts));
    let (year, month, number) = calendar_date(local.div_euclid(86_400));
    let time = local.rem_euclid(86_400);
    format!("{month} {number}, {year} {0:02}:{1:02}", time / 3600, time % 3600 / 60)
}

pub fn word_count_label(words: usize) -> String {
    if words == 1 { String::from("1 word") } else { format!("{} words", grouped(words)) }
}

pub fn history_summary(count: usize, total: usize, enabled: bool, retention_days: u32) -> String {
    let entries = match count {
        n if n != total => format!("{} of {} entries", grouped(n), grouped(total)),
        1 => String::from("1 entry"),
        n => format!("{} entries", grouped(n)),
    };
    let policy = if !enabled {
        String::from("Saving paused")
    } else if retention_days == 0 {
        String::from("No automatic deletion")
    } else {
        format!("{retention_days}-day retention")
    };
    format!("{entries}  ·  {policy}")
}

fn grouped(n: usize) -> String {
    let mut digits = n.to_string();
    for i in (1..digits.len()).rev().skip(2).step_by(3) { digits.insert(i, ','); }
    digits
}

impl WeeklyStats {
    pub fn date(&self, index: usize) -> String {
        let day = self.today - 6 + index as i64;
        let (_, month, number) = calendar_date(day);
        let label = if index == 6 { "Today" } else { weekday(day) };
        format!("{label} · {month} {number}")
    }

    pub fn details(&self, index: usize) -> String {
        let partial = self.partial_through.is_some_and(|end| self.today - 6 + index as i64 <= end);
        let count = self.daily_dictations[index];
        if count == 0 {
            return String::from(if partial { "No history available" } else { "No dictations recorded" });
        }
        let n = self.daily_words[index];
        let words = if n == 1 { "1 word".into() } else { format!("{} words", grouped(n)) };
        let dicts = if count == 1 { "1 dictation".into() } else { format!("{} dictations", grouped(count)) };
        let pace = self.daily_wpm[index];
        let tail = if partial { "Partial".into() }
            else if pace > 0 { format!("{pace} WPM") }
            else { return format!("{words}  ·  {dicts}") };
        format!("{words}  ·  {dicts}  ·  {tail}")
    }

    pub fn fraction(&self, index: usize) -> f64 {
        let peak = self.daily_words.iter().copied().max().unwrap_or(0).max(1);
        self.daily_words[index] as f64 / peak as f64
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

    fn sample(ts: i64, words: usize, spoke_s: f64) -> HistoryEntry {
        HistoryEntry {
            ts, words, spoke_s, id: 1, persisted: true, prior_activity: None,
            app_name: "Sample".into(), category: AppCategory::Notes, lang: "English".into(),
            style: WritingStyle::Clean, raw_text: None, final_text: "demo".into(),
            wrote_ms: 120.0, ok: true, note: String::new(),
        }
    }

    #[test]
    fn chart_labels_dates_counts_and_pace_cover_seven_local_days() {
        let day = 86_400;
        let offset = 3 * 3600 + 1800;
        let today = 1_704_067_200 - offset; // 2024-01-01 at local midnight.
        let rows = [
            sample(today - 6 * day - 1, 700, 3.0),
            sample(today - 6 * day, 1, 1.0),
            sample(today - 1, 12_345, 6000.0),
            sample(today, 9, 2.0),
            sample(today + 1, 1, 3.0),
            sample(today + 2, 0, 30.0),
            sample(today + day, 500, 50.0),
        ];
        let stats = compute_weekly_stats(&rows, today + 10, offset);
        assert_eq!(stats.daily_words, [1, 0, 0, 0, 0, 12_345, 10]);
        assert_eq!(stats.daily_dictations, [1, 0, 0, 0, 0, 1, 2]);
        assert_eq!((stats.total_words, stats.total_dictations, stats.avg_wpm), (12_356, 4, 123));
        assert_eq!(stats.daily_labels, ["Tue", "Wed", "Thu", "Fri", "Sat", "Sun", "Mon"]);
        assert_eq!(stats.date(0), "Tue · Dec 26");
        assert_eq!(stats.date(6), "Today · Jan 1");
        assert_eq!(stats.details(0), "1 word  ·  1 dictation  ·  60 WPM");
        assert_eq!(stats.details(1), "No dictations recorded");
        assert_eq!(stats.details(5), "12,345 words  ·  1 dictation  ·  123 WPM");
        assert_eq!(stats.details(6), "10 words  ·  2 dictations  ·  120 WPM");
        assert_eq!((stats.fraction(2), stats.fraction(5)), (0.0, 1.0));
        let next = compute_weekly_stats(&rows, today + day, offset);
        assert_eq!(next.daily_words, [0, 0, 0, 0, 12_345, 10, 500]);
        assert_eq!(next.date(6), "Today · Jan 2");
        assert_eq!(calendar_date(0), (1970, "Jan", 1));
        assert_eq!(calendar_date(-1), (1969, "Dec", 31));
        assert_eq!(calendar_date(1_709_164_800 / day), (2024, "Feb", 29)); // 2024-02-29
        assert_eq!(calendar_date(1_709_251_200 / day), (2024, "Mar", 1));
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(grouped(100), "100");
    }

    #[test]
    fn history_shows_actual_count_and_active_policy() {
        assert_eq!(history_summary(2_501, 2_501, true, 0), "2,501 entries  ·  No automatic deletion");
        assert_eq!(history_summary(1, 1, false, 0), "1 entry  ·  Saving paused");
        assert_eq!(history_summary(2, 2_501, true, 7), "2 of 2,501 entries  ·  7-day retention");
    }

    #[test]
    fn local_days_use_the_offset_in_effect_at_each_recording() {
        let change = 1_711_846_800; // 2024-03-31 01:00 UTC, Europe/Stockholm
        let day_at = |ts: i64| (ts + if ts < change { 3600i64 } else { 7200i64 }).div_euclid(86_400);
        let today = day_at(change);
        let rows = [
            sample(change - 9000, 4, 1.0), // 23:30 on Saturday
            sample(change - 5400, 3, 2.0), // 00:30 on Sunday
            sample(change + 7200, 2, 3.0),
        ];
        let stats = aggregate_week(&rows, today, day_at, &[], today - 6);
        assert_eq!(stats.daily_words, [0, 0, 0, 0, 0, 4, 5]);
        assert_eq!(stats.date(5), "Sat · Mar 30");
        assert_eq!(stats.date(6), "Today · Mar 31");
    }

    #[test]
    fn a_full_legacy_history_distinguishes_unknown_days_from_zero() {
        let path = tmp_path("legacy-limit");
        let now = now_unix_s();
        let rows: Vec<_> = (0..LEGACY_ROW_COUNT).map(|i| HistoryEntry {
            id: 10 + i as u64, ..sample(now - 2 * 86400, 1, 1.0)
        }).collect();
        fs::write(&path, serde_json::to_vec(&rows).unwrap()).unwrap();
        let mut s = HistoryStore::load_from(path.clone(), true, false, 30);
        let stats = s.weekly_stats();
        let first = stats.daily_words.iter().position(|&v| v > 0).unwrap();
        assert_eq!(stats.details(0), "No history available");
        assert!(stats.details(first).contains("Partial"));
        assert_eq!(stats.details(6), "No dictations recorded");
        s.record("Notes".into(), AppCategory::Notes, "fa".into(), WritingStyle::Clean,
            "", "demo".into(), 12, 6.0, 0.0, true, String::new());
        assert_eq!(s.entries().len(), LEGACY_ROW_COUNT + 1);
        let updated = s.weekly_stats();
        assert_eq!(updated.daily_words[first], LEGACY_ROW_COUNT);
        assert_eq!(updated.daily_words[6], 12);
        assert_eq!(updated.total_dictations, LEGACY_ROW_COUNT + 1);
        assert_eq!(updated.total_words, LEGACY_ROW_COUNT + 12);
        let mut restored = HistoryStore::load_from(path.clone(), true, false, 30);
        assert_eq!(restored.weekly_stats(), updated);
        let id = restored.entries()[0].id;
        assert!(restored.delete(id).unwrap());
        assert_eq!(restored.weekly_stats().total_words, LEGACY_ROW_COUNT + 11);
        let mut restored = HistoryStore::load_from(path.clone(), true, false, 30);
        assert_eq!(restored.weekly_stats().total_words, LEGACY_ROW_COUNT + 11);
        assert!(restored.weekly_stats().details(first).contains("Partial"));
        restored.clear().unwrap();
        assert_eq!(restored.weekly_stats().total_words, 0);
        assert!(restored.archived.is_empty());
        assert!(!path.exists());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn legacy_totals_are_counted_once_and_only_the_totals_expire() {
        let path = tmp_path("activity-days");
        let now = now_unix_s();
        let archived = ArchivedActivity {
            days: [(local_day(now), DayTotals { words: 11, dictations: 1, spoke_s: 4.0 })].into(),
            partial_through: Some(local_day(now)),
        };
        let row = HistoryEntry {
            prior_activity: Some(Box::new(archived)), id: 2, ..sample(now, 2, 1.0)
        };
        fs::write(&path, serde_json::to_vec(&[row]).unwrap()).unwrap();
        let mut s = HistoryStore::load_from(path.clone(), true, true, 0);
        assert_eq!(s.weekly_stats().total_words, 13);
        add(&mut s, "third");
        assert_eq!(s.weekly_stats().total_words, 14);
        assert!(s.delete(2).unwrap());
        let mut restored = HistoryStore::load_from(path.clone(), true, false, 0);
        assert_eq!(restored.weekly_stats(), s.weekly_stats());
        assert_eq!(restored.weekly_stats().total_words, 12);
        assert_eq!(restored.weekly_stats().total_dictations, 2);
        assert_eq!(fs::read_to_string(&path).unwrap().matches("prior_activity").count(), 1);
        assert!(restored.prune(now + 8 * 86_400));
        restored.save().unwrap();
        let reloaded = HistoryStore::load_from(path.clone(), true, true, 0);
        assert!(reloaded.archived.is_empty());
        assert_eq!(reloaded.last_text(), Some("third"));
        assert_eq!(reloaded.weekly_stats().total_words, 1);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    fn add(store: &mut HistoryStore, text: &str) {
        store.record("Demo".into(), AppCategory::Notes, "fa".into(), WritingStyle::Clean,
            text, text.into(), 1, 1.0, 0.0, true, String::new());
        assert_eq!(store.take_error(), None);
    }

    #[test]
    fn session_only_activity_never_reaches_disk_on_resume() {
        let path = tmp_path("private-day");
        let mut s = HistoryStore::load_from(path.clone(), false, false, 0);
        for _ in 0..1_010 { add(&mut s, "private"); }
        assert_eq!(s.entries().len(), 1_010);
        assert!(!path.exists());
        s.set_policy(true, true, 0);
        add(&mut s, "saved");
        assert_eq!(s.weekly_stats().total_dictations, 1_011);
        let disk = HistoryStore::load_from(path.clone(), true, true, 0);
        assert_eq!(disk.weekly_stats().total_dictations, 1);
        assert_eq!(disk.entries().len(), 1);
        assert_eq!(disk.last_text(), Some("saved"));
        s.clear().unwrap();
        assert_eq!(s.weekly_stats().total_words, 0);
        assert!(!path.exists());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn every_text_survives_the_old_count_and_byte_limits_restarts_and_search() {
        let path = tmp_path("no-limits");
        let body = "گزارش \"متن\"\n".repeat(120);
        let text = |id: u64| format!("marker-{id:05} {body}");
        let now = now_unix_s();
        let initial: Vec<_> = (1..=999).map(|id| HistoryEntry {
            id, final_text: text(id), ..sample(now, 1, 1.0)
        }).collect();
        fs::write(&path, serde_json::to_vec(&initial).unwrap()).unwrap();
        let mut s = HistoryStore::load_from(path.clone(), true, true, 0);
        for id in 1_000..=1_025 {
            add(&mut s, &text(id));
        }
        assert_eq!(s.entries().len(), 1_025);
        assert!(fs::metadata(&path).unwrap().len() > 2 * 1024 * 1024);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        drop(s);
        let mut s = HistoryStore::load_from(path.clone(), true, true, 0);
        assert_eq!(s.weekly_stats().total_dictations, 1_025);
        for (i, row) in s.entries().iter().enumerate() {
            assert_eq!(row.id, i as u64 + 1);
            assert_eq!(row.final_text, text(row.id));
        }
        assert_eq!(s.search("MARKER-00001", None)[0].id, 1);
        s.set_policy(false, true, 0);
        assert!(s.delete(2).unwrap());
        add(&mut s, "paused");
        s.set_policy(true, true, 0);
        add(&mut s, "after resume");
        assert!(s.delete(500).unwrap());
        add(&mut s, "after deletion");
        let loaded = HistoryStore::load_from(path.clone(), true, true, 0);
        assert_eq!(loaded.entries().len(), 1_025);
        assert_eq!(loaded.entries()[0].final_text, text(1));
        assert_eq!(loaded.last_text(), Some("after deletion"));
        assert!(loaded.entries().iter().all(|e| e.id != 2 && e.id != 500 && e.final_text != "paused"));
        assert_eq!(loaded.weekly_stats().total_dictations, 1_025);
        fs::write(path.with_extension("json.tmp"), "interrupted").unwrap();
        s.clear().unwrap();
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 0);
        add(&mut s, "next session");
        assert_eq!(HistoryStore::load_from(path.clone(), true, false, 0).entries().len(), 1);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn snapshots_are_shared_until_history_changes() {
        let path = tmp_path("snapshot");
        let mut store = HistoryStore::load_from(path.clone(), false, false, 30);
        let mut push = |text: &str| {
            store.record("Demo".into(), AppCategory::Other, "fa".into(), WritingStyle::Clean,
                text, text.into(), 1, 1.0, 0.0, true, String::new());
            store.snapshot()
        };
        let old = push("first");
        let both = push("second");
        assert_eq!(old.len(), 1);
        assert_eq!(both.len(), 2);
        assert!(Arc::ptr_eq(&old[0], &both[0]));
        assert!(Arc::ptr_eq(&both, &store.snapshot()));
        assert!(store.delete(old[0].id).unwrap());
        assert_eq!(both[0].final_text, "first");
        assert_eq!(store.entries()[0].final_text, "second");
        store.clear().unwrap();
        assert!(store.snapshot().is_empty());
        assert!(!path.exists());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn old_text_survives_by_default_but_explicit_retention_still_works() {
        let path = tmp_path("age");
        let now = now_unix_s();
        let rows = [sample(now - 400 * 86_400, 3, 1.0), HistoryEntry { id: 2, ..sample(now, 4, 1.0) }];
        let mut data = serde_json::to_string_pretty(&rows).unwrap();
        data.push('\n');
        fs::write(&path, data).unwrap();
        let mut store = HistoryStore::load_from(path.clone(), true, false, config::Config::default().history_retention_days);
        add(&mut store, "recent");
        assert_eq!(store.weekly_stats().total_words, 5);
        let mut reloaded = HistoryStore::load_from(path.clone(), true, false, 0);
        assert_eq!(reloaded.entries().len(), 3);
        assert_eq!(reloaded.entries()[0].ts, rows[0].ts);
        reloaded.set_policy(true, false, 7);
        assert_eq!(reloaded.entries().len(), 2);
        add(&mut reloaded, "still recent");
        let disk = HistoryStore::load_from(path.clone(), true, false, 0);
        assert_eq!(disk.entries().len(), 3);
        assert_eq!(disk.entries()[0].id, 2);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn appends_preserve_the_previous_array_even_if_a_write_fails() {
        let path = tmp_path("atomic");
        let first = [sample(now_unix_s(), 1, 1.0)];
        let data = serde_json::to_string_pretty(&first).unwrap();
        fs::write(&path, &data).unwrap();
        let mut s = HistoryStore::load_from(path.clone(), true, true, 0);
        add(&mut s, "second");
        let saved = fs::read_to_string(&path).unwrap();
        assert!(saved.starts_with(&data[..data.len() - 1]));
        assert!(save_json(&path, s.append_size, |out| {
            out.write_all(b",{\"partial\":")?;
            Err(io::Error::other("interrupted"))
        }).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        assert!(!path.with_extension("json.tmp").exists());
        let blocked_tmp = path.with_extension("json.tmp");
        fs::create_dir(&blocked_tmp).unwrap();
        s.record("Demo".into(), AppCategory::Other, "fa".into(), WritingStyle::Clean,
            "", "third".into(), 1, 1.0, 1.0, true, String::new());
        assert!(s.take_error().is_some());
        assert!(!s.delete(1).unwrap_err().is_empty());
        assert_eq!(s.entries().len(), 3);
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        fs::remove_dir(&blocked_tmp).unwrap();
        add(&mut s, "fourth");
        let restored = HistoryStore::load_from(path.clone(), true, true, 0);
        assert_eq!(restored.entries().len(), 4);
        assert_eq!(restored.entries()[2].final_text, "third");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn manual_deletion_does_not_mark_a_new_thousand_row_history_partial() {
        let path = tmp_path("manual");
        let now = now_unix_s();
        let rows: Vec<_> = (1..=1_001).map(|id| HistoryEntry { id, ..sample(now, 1, 1.0) }).collect();
        fs::write(&path, serde_json::to_vec(&rows).unwrap()).unwrap();
        let mut s = HistoryStore::load_from(path.clone(), true, true, 0);
        assert!(s.delete(1).unwrap());
        let disk = HistoryStore::load_from(path.clone(), true, true, 0);
        assert_eq!(disk.weekly_stats().partial_through, None);
        assert_eq!(disk.weekly_stats().total_dictations, 1_000);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn failed_policy_write_can_only_reduce_storage() {
        let path = tmp_path("policy");
        let mut store = HistoryStore::load_from(path.clone(), false, false, 30);
        let mut runtime = config::Config::default();
        let mut saved = runtime.clone();
        let fail = |_: &config::Config| Err(String::from("disk full"));
        assert!(store.save_policy(&mut runtime, &mut saved, true, true, 30, fail).is_err());
        assert!(!store.persist_enabled && !runtime.history_enabled && !saved.history_enabled);
        store.save_policy(&mut runtime, &mut saved, true, true, 30, |_| Ok(())).unwrap();
        assert!(store.save_policy(&mut runtime, &mut saved, false, false, 30, fail).is_err());
        assert!(!store.persist_enabled && !runtime.history_enabled && !saved.history_enabled);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn clear_removes_saved_history_after_restart_with_saving_off() {
        let path = tmp_path("clear-after-restart");
        let mut store = HistoryStore::load_from(path.clone(), true, false, 30);
        store.record("Demo".into(), AppCategory::Other, "en".into(), WritingStyle::Clean,
            "saved", "saved".into(), 1, 1.0, 1.0, true, String::new());
        store.set_policy(false, false, 30);
        drop(store);

        let mut restarted = HistoryStore::load_from(path.clone(), false, false, 30);
        assert!(restarted.entries().is_empty());
        assert!(path.is_file());
        restarted.clear().unwrap();
        assert!(!path.exists());
        assert!(HistoryStore::load_from(path.clone(), true, false, 30).entries().is_empty());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn unreadable_history_is_preserved_until_explicit_clear() {
        let path = tmp_path("corrupt");
        fs::write(&path, "broken").unwrap();
        let mut store = HistoryStore::load_from(path.clone(), true, false, 30);
        assert!(store.take_error().is_some());
        store.record("Demo".into(), AppCategory::Other, "fa".into(), WritingStyle::Clean,
            "private", "private".into(), 1, 1.0, 1.0, true, String::new());
        assert_eq!(fs::read_to_string(&path).unwrap(), "broken");
        store.set_policy(false, false, 30);
        store.set_policy(true, false, 30);
        assert!(store.take_error().is_some());
        store.clear().unwrap();
        store.record("Demo".into(), AppCategory::Other, "fa".into(), WritingStyle::Clean,
            "new", "new".into(), 1, 1.0, 1.0, true, String::new());
        assert_eq!(HistoryStore::load_from(path.clone(), true, false, 30).last_text(), Some("new"));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn failed_history_write_reports_error_and_keeps_session_copy() {
        let path = tmp_path("write");
        let mut store = HistoryStore::load_from(path.clone(), true, false, 30);
        fs::create_dir(&path).unwrap();
        store.record("Demo".into(), AppCategory::Other, "fa".into(), WritingStyle::Clean,
            "text", "text".into(), 1, 1.0, 1.0, true, String::new());
        assert!(store.take_error().is_some());
        assert_eq!(store.last_text(), Some("text"));
        assert!(store.clear().is_err());
        assert_eq!(store.last_text(), Some("text"));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn paused_dictations_never_reach_disk_on_resume_or_later_saves() {
        let path = tmp_path("resume");
        let mut store = HistoryStore::load_from(path.clone(), false, true, 30);
        let record = |store: &mut HistoryStore, text: &str| {
            store.record("Demo".into(), AppCategory::Other, "English".into(), WritingStyle::Clean,
                "private raw", text.into(), 1, 1.0, 1.0, true, String::new());
        };
        record(&mut store, "private first");
        store.set_policy(true, false, 30);
        record(&mut store, "public");
        store.set_policy(false, false, 30);
        record(&mut store, "private second");
        store.set_policy(true, false, 30);
        assert_eq!(store.entries().len(), 3);
        assert!(!fs::read_to_string(&path).unwrap().contains("private"));
        let reloaded = HistoryStore::load_from(path.clone(), true, false, 30);
        assert_eq!(reloaded.entries().len(), 1);
        assert_eq!(reloaded.last_text(), Some("public"));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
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
    fn a_single_large_dictation_keeps_both_raw_and_final_unicode_text() {
        let path = tmp_path("oversize");
        let mut s = HistoryStore::load_from(path.clone(), true, true, 0);
        add(&mut s, "first");
        let raw = "خام 👋".repeat(260_000);
        let text = "نهایی \"\n".repeat(220_000);
        assert!(text.len() > 2 * 1024 * 1024 && raw.len() > 2 * 1024 * 1024);
        s.record("Notes".into(), AppCategory::Notes, "Persian".into(), WritingStyle::Clean,
            &raw, text.clone(), 1, 1.0, 10.0, true, String::new());
        assert!(s.take_error().is_none());
        add(&mut s, "last");
        let reloaded = HistoryStore::load_from(path.clone(), true, true, 0);
        assert_eq!(reloaded.entries().len(), 3);
        assert!(reloaded.entries()[1].raw_text.as_deref() == Some(&raw));
        assert!(reloaded.entries()[1].final_text == text);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn rows_from_memory_and_disk_stay_in_spoken_order() {
        let p = tmp_path("merge-order");
        let mut store = HistoryStore::load_from(p.clone(), true, false, 30);
        let now = now_unix_s();
        for (step, text) in ["A", "B", "C"].into_iter().enumerate() {
            store.set_policy(text != "B", false, 30);
            store.record(
                "Notes".into(), AppCategory::Notes, "English".into(), WritingStyle::Clean,
                text, text.into(), 1, 1.0, 1.0, true, String::new(),
            );
            Arc::make_mut(Arc::make_mut(&mut store.entries).last_mut().unwrap()).ts = now - 30 + step as i64;
            if text != "B" { store.save().unwrap(); }
        }
        store.set_policy(false, false, 30);
        store.set_policy(true, false, 30);
        assert_eq!(store.last_text(), Some("C"));
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn the_utc_offset_is_a_real_one_on_either_side_of_the_year() {
        for ts in [1_767_225_600, 1_782_864_000] {
            let offset = utc_offset_at(ts);
            assert!((-14 * 3600..=14 * 3600).contains(&offset) && offset % 900 == 0, "{offset}");
        }
    }

    #[test]
    fn entry_persisted_flag_tracks_each_entrys_own_storage_state() {
        let path = tmp_path("persisted-accessor");
        let mut store = HistoryStore::load_from(path.clone(), false, false, 0);
        let session_only = store.record(
            "Notes".into(), AppCategory::Notes, "en".into(), WritingStyle::Clean,
            "one", "one".into(), 1, 1.0, 10.0, true, String::new(),
        );
        assert!(!session_only.is_persisted());

        store.set_policy(true, false, 0);
        assert!(!store.entries()[0].is_persisted());
        let saved_entry = store.record(
            "Notes".into(), AppCategory::Notes, "en".into(), WritingStyle::Clean,
            "two", "two".into(), 1, 1.0, 10.0, true, String::new(),
        );
        assert!(saved_entry.is_persisted());

        store.set_policy(false, false, 0);
        assert!(store.entries().iter().find(|e| e.id == saved_entry.id).unwrap().is_persisted());
        let paused_entry = store.record(
            "Notes".into(), AppCategory::Notes, "en".into(), WritingStyle::Clean,
            "three", "three".into(), 1, 1.0, 10.0, true, String::new(),
        );
        assert!(!paused_entry.is_persisted());

        let reloaded = HistoryStore::load_from(path.clone(), true, false, 0);
        assert_eq!(reloaded.entries().len(), 1);
        assert!(reloaded.entries()[0].is_persisted());

        fs::write(&path, "not valid json").unwrap();
        let mut corrupt = HistoryStore::load_from(path.clone(), true, false, 0);
        let fallback = corrupt.record(
            "Notes".into(), AppCategory::Notes, "en".into(), WritingStyle::Clean,
            "four", "four".into(), 1, 1.0, 10.0, true, String::new(),
        );
        assert!(!fallback.is_persisted());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
