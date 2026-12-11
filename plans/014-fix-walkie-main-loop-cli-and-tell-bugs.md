# Plan 014: Fix `walkie.rs` `tell()` UTF-8 panic, CLI override persistence, stale chord label, download clobbering, and `already_running`

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, read `src/bin/walkie.rs:185-315,380-425,465-695`
> and confirm they match the "Current state" excerpts below; on any mismatch,
> treat it as a STOP condition.

## Status

- **Priority**: P2
- **Effort**: S
- **Risk**: LOW
- **Depends on**: none
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

Six concrete bugs live in `src/bin/walkie.rs`:
1. `tell()` (`lines 192-196`) runs `short.truncate(900)` on non-error messages — this slices `USAGE` (1,705 bytes) in half so `--help` hides half the flags, AND panics/aborts under `panic = "abort"` whenever byte 900 lands inside a multi-byte UTF-8 character (such as Persian text or em-dashes).
2. `run()` (`lines 269-304`) mutates `cfg` with one-run CLI flags (`--chord`, `--device`, `--mode`, `--beam`, `--threads`, `--max-hold`, `--pack`) and immediately calls `config::save(&cfg)`, contradicting `USAGE:64` ("override the config file for this run only"). It also silently discards the corrupt-config recovery `note` from `config::load()` whenever `config::save()` succeeds!
3. Local variable `chord` (`line 299`) is never updated in `Cmd::ApplySettings` (`lines 573-579`), so the "Listening…" detail (`line 417`) keeps telling the user to release the *old* startup shortcut.
4. Every `publish(..., None)` call (`lines 475, 489, 513, 561, 570, 595, 621`) overwrites `v.download = None`, wiping out the in-progress download bar whenever the user dictates or toggles a setting mid-download.
5. `Cmd::DownloadPack` (`line 614`) propagates `thread::Builder::spawn` errors with `?`, exiting the entire resident application instead of reporting the failure with `tell()`.
6. `already_running()` (`lines 241-245`) returns `false` when `CreateMutexW` fails with `NULL` and `GetLastError() == ERROR_ACCESS_DENIED` (which happens if an elevated instance of `Walkie.exe` already owns `Local\Walkie`).

## Current state

- `src/bin/walkie.rs:188-200`:
  ```rust
  fn tell(message: &str, error: bool) {
      if !error {
          if message.len() > 900 {
              let mut short = String::from(message);
              short.truncate(900);
              return tell_long(&short, error);
          }
          return tell_long(message, error);
      }
      tell_long(message, error);
  }
  ```
- `src/bin/walkie.rs:237-246`:
  ```rust
  fn already_running() -> bool {
      let name = wide("Local\\Walkie");
      let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
      if handle.is_null() {
          return false;
      }
      unsafe { GetLastError() == ERROR_ALREADY_EXISTS }
  }
  ```
- `src/bin/walkie.rs:269-304`: applies CLI overrides directly onto `cfg`, calls `config::save(&cfg)`, and ignores `note` when `save` returns `Ok(())`.
- `src/bin/walkie.rs:415-418,572-579`: `v.detail = format!("Release {} to write it", chord.describe())` reads the immutable startup `chord` instead of the current chord.
- `src/bin/walkie.rs:604-615`: `thread::Builder::new()...spawn(...) .map_err(...)?;` exits `run()` on spawn failure; also `app.downloading` stays `Some(...)` if spawn fails before returning!

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| Bin tests | `cargo test --release --bin Walkie` | exit 0 |
| Full unit suite | `cargo test --release --lib` | exit 0 |

## Scope

**In scope** (the only file you should modify):
- `src/bin/walkie.rs`

**Out of scope** (do NOT touch):
- `src/config.rs` — handled in Plan 016.
- Extracting `run()` into a library controller struct — separate architectural refactor.

## Steps

### Step 1: Fix `tell()` UTF-8 safety and `already_running()` `ERROR_ACCESS_DENIED` check

In `src/bin/walkie.rs`:
1. Fix `tell(message: &str, error: bool)`:
   - Pass the full `USAGE` text through for `--help` (Windows `MessageBoxW` displays 1,705 chars cleanly; no reason to chop `--help` in half!), or if capping non-help info boxes, slice on a UTF-8 char boundary (`message.floor_char_boundary(max)` or `message.chars().take(max).collect::<String>()`). Simplest and cleanest: remove the broken 900-byte truncation in `tell()` and call `tell_long(message, error)` directly (or cap safely with `.chars().take(2048)` + `"…"` if desired).
2. Import `ERROR_ACCESS_DENIED` from `windows_sys::Win32::Foundation`.
3. In `already_running()`:
   ```rust
   let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
   if handle.is_null() {
       return unsafe { GetLastError() == ERROR_ACCESS_DENIED };
   }
   unsafe { GetLastError() == ERROR_ALREADY_EXISTS }
   ```
   (Note: keep leaking `handle` intentionally for the process lifetime as documented on lines 239–240, or return an RAII guard — returning `bool` stays compatible.)

**Verify**: `cargo check --bin Walkie` → exit 0, zero warnings.

### Step 2: Separate persisted `Config` from one-run CLI overrides and always surface corrupt-config `note`

In `src/bin/walkie.rs:269-305`:
1. After `let (mut persisted_cfg, note) = config::load();`:
   - If `let Some(msg) = &note`, call `tell(msg, false);` (or show it once so the user knows `config.json` was moved to `config.bad.json`).
   - Only write `config.json` on startup when the file did not exist or was recovered (`!config::path().exists() || note.is_some()`), saving `persisted_cfg` (NOT the CLI-overridden copy!).
2. Build `let mut cfg = persisted_cfg.clone();` and apply CLI flags (`--pack`, `--beam`, `--threads`, `--device`, `--chord`, `--blocks-ms`, `--max-hold`, `--mode`) to `cfg` (runtime copy) only.
   - Validate `--max-hold` (finite and `>= 0.0`) and `--blocks-ms` (`> 0`) if provided.
   - Note: When the user later clicks **OK** in Settings or toggles Live/Autostart or updates `start_pack`, persist the updated field cleanly without clobbering unrelated defaults (e.g., store `persisted_cfg` vs `cfg`, or only write user-initiated changes to `persisted_cfg`).

**Verify**: `cargo check --bin Walkie` → exit 0, zero warnings.

### Step 3: Store active `chord` and `download_progress` on `App`, preserve download bar on `publish`, and handle spawn errors gracefully

In `src/bin/walkie.rs`:
1. Add two fields to `App` (`lines 646-654`):
   - `chord: Chord` (initialized to startup `chord`, updated inside `Cmd::ApplySettings` whenever `Chord::parse(&next.chord)` succeeds!).
   - `download_progress: Option<(String, u64, u64)>` (updated on `Event::Progress`, `Cmd::DownloadPack`, and cleared on `Event::Installed` when `file != langs::DETECTOR` or when `download_progress` matches `file`).
2. Update line 417 (`Event::Ptt(Ptt::Down)`) to read `app.chord.describe()` instead of the stale startup `chord`.
3. Update `publish(...)` calls inside the loop to pass `app.download_progress.clone()` instead of hardcoded `None`, so dictating or changing settings mid-download never erases the download progress bar!
4. In `Cmd::DownloadPack` (`lines 597-615`):
   - Replace `.map_err(...)?;` with `if let Err(e) = thread::Builder::new()...spawn(...) { app.downloading = None; app.download_progress = None; home::update(|v| v.download = None); tell(&format!("Could not start the download: {e}"), true); }`.

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 4: Add unit tests inside `src/bin/walkie.rs`

Add `#[cfg(test)] mod tests` to `src/bin/walkie.rs`:
1. `args_parse_accepts_known_flags_and_rejects_invalid`: verifies `--mode`, `--chord`, `--beam`, `--max-hold`, `--background`, `--once`, `--dry-run`, and rejects unknown options / missing values.
2. `usage_text_is_not_truncated_and_utf8_safe`: verifies `USAGE` contains `--background` and `--help` (and if any truncation helper exists, tests it with Persian multi-byte strings around the boundary without panicking).

**Verify**: `cargo test --release --bin Walkie` → exit 0, all tests pass.

## Test plan

- `walkie::tests::args_parse_accepts_known_flags_and_rejects_invalid`
- `walkie::tests::usage_text_is_not_truncated_and_utf8_safe`
- Full build & suite: `cargo build --release && cargo test --release --lib && cargo test --release --bin Walkie` → exit 0.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --bin Walkie` exits 0 with new tests passing
- [ ] `rg "truncate\(900\)" src/bin/walkie.rs` returns zero matches
- [ ] `rg "ERROR_ACCESS_DENIED" src/bin/walkie.rs` matches in `already_running()`
- [ ] `App` struct owns `chord: Chord` and `download_progress` (no stale `chord` or hardcoded `None` erasing download progress in loop `publish` calls)
- [ ] Only `src/bin/walkie.rs` and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- `USAGE` in `src/bin/walkie.rs` exceeds Windows `MessageBoxW` display expectations or any line numbers have drifted significantly from the excerpts.
- `ERROR_ACCESS_DENIED` is not in `windows_sys::Win32::Foundation` (define `const ERROR_ACCESS_DENIED: u32 = 5;` if needed, or report).

## Maintenance notes

- Keep `App` as the single source of truth for mutable runtime state (`chord`, `live`, `download_progress`, `cfg`, `ptt_cfg`). Never shadow `App` fields with local variables captured outside the main loop.
- Consider updating the tray tooltip on `Cmd::ApplySettings` as a follow-up (currently a documented cosmetic limit in `PHASE1-PLAN.md:290`).
