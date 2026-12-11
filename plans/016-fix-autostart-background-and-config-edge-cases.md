# Plan 016: Fix `autostart.rs` (`--background`, `current_exe`, `RegCreateKeyExW`) and `config.rs` edge cases

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, read `src/platform/autostart.rs:55-121` and
> `src/config.rs:80-162` and confirm they match the "Current state" excerpts
> below; on any mismatch, treat it as a STOP condition.

## Status

- **Priority**: P2
- **Effort**: S
- **Risk**: LOW
- **Depends on**: none
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

Several everyday setup and persistence bugs affect Windows startup and config durability:
1. `autostart::command()` (`src/platform/autostart.rs:57-62`) writes `"C:\...\Walkie.exe"` **without `--background`**, contradicting `walkie.rs:79` (`--background: start without showing the window (the autostart value)`) and popping the full window open on every Windows login. On `current_exe()` failure, it falls back to bare relative `"Walkie.exe"`, and `set()` uses `RegOpenKeyExW` instead of `RegCreateKeyExW` (failing on fresh Windows user profiles where the `Run` key does not yet exist).
2. `config::save()` (`src/config.rs:82-87,153-155`) fails 100% of the time when `APPDATA` is unset: `path()` returns `PathBuf::from("config.json")`, whose `parent()` is `Some(Path::new(""))`, and `fs::create_dir_all(Path::new(""))` always errors with `NotFound`.
3. `config::adopt_old_folder()` (`src/config.rs:92-106`) calls `fs::rename(&old_dir, dir)`, which fails silently on Windows if `%APPDATA%\Walkie` already exists (e.g., created first for `models/`).
4. `config::load()` (`src/config.rs:124-147`) ignores `fs::rename(&path, &backup)` failures while still claiming the corrupt file was moved, and fails to validate `max_hold_s` (`NaN`/negative/infinite disables the safety cap or panics `Duration::from_secs_f64`) or cap `blocks_ms` (huge values overflow `SR * cfg.blocks_ms` or OOM-abort `Vec::with_capacity`).

## Current state

- `src/platform/autostart.rs:57-87`:
  ```rust
  pub fn command() -> String {
      match std::env::current_exe() {
          Ok(path) => format!("\"{}\"", path.display()),
          Err(_) => String::from("Walkie.exe"),
      }
  }
  ...
  let status = unsafe {
      RegOpenKeyExW(
          HKEY_CURRENT_USER,
          key.as_ptr(),
          0,
          KEY_SET_VALUE | KEY_QUERY_VALUE,
          &mut handle,
      )
  };
  ```
- `src/config.rs:82-161`:
  ```rust
  pub fn path() -> PathBuf {
      match std::env::var_os("APPDATA") {
          Some(appdata) => Path::new(&appdata).join("Walkie").join("config.json"),
          None => PathBuf::from("config.json"),
      }
  }
  ...
  if old_dir.join("config.json").exists() {
      let _ = fs::rename(&old_dir, dir);
  }
  ...
  if let Some(dir) = path.parent() {
      fs::create_dir_all(dir)...?;
  }
  ```

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| `config` tests | `cargo test --release --lib config::tests` | exit 0 |
| Full unit suite | `cargo test --release --lib` | exit 0 |

## Scope

**In scope** (the only files you should modify):
- `src/platform/autostart.rs`
- `src/config.rs`

**Out of scope** (do NOT touch):
- `src/bin/walkie.rs` — already parses `--background` (`walkie.rs:167`) and passes `args.background` to `home::spawn` (`walkie.rs:358`).

## Steps

### Step 1: Fix `autostart.rs` command string, error propagation, and `RegCreateKeyExW`

In `src/platform/autostart.rs`:
1. Check callers of `autostart::command()` across `src/` (`rg "autostart::command" src/`).
2. Update `command()` to return `Result<String, String>`:
   ```rust
   pub fn command() -> Result<String, String> {
       let path = std::env::current_exe()
           .map_err(|e| format!("could not locate the Walkie executable: {e}"))?;
       Ok(format!("\"{}\" --background", path.display()))
   }
   ```
3. In `set(enabled: bool)`:
   - Import `RegCreateKeyExW` and `REG_OPTION_NON_VOLATILE` from `windows_sys::Win32::System::Registry`.
   - When `enabled == true`, use `RegCreateKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_SET_VALUE | KEY_QUERY_VALUE, std::ptr::null(), &mut handle, std::ptr::null_mut())` so enabling autostart works even if the `Run` key does not yet exist. (When `enabled == false`, `RegOpenKeyExW` failing with `ERROR_FILE_NOT_FOUND` (2) can return `Ok(false)` cleanly!)
   - Use `let cmd = command()?;` before calling `RegSetValueExW`.
4. Delete the dead `already_exists_error()` helper (`lines 118-121`) if unused (`rg "already_exists_error" src/`).

**Verify**: `cargo check --lib` → exit 0, zero warnings.

### Step 2: Fix `config.rs` fallback path, `adopt_old_folder`, corrupt-backup reporting, and field validation

In `src/config.rs`:
1. In `path()` (`lines 82-87`): when `APPDATA` is unset, resolve `config.json` beside `std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf))`, falling back to `PathBuf::from("config.json")`.
2. In `save_to(path: &Path, cfg: &Config)` (extract testable helper called by `save(cfg)`):
   - Guard `if let Some(dir) = path.parent() && !dir.as_os_str().is_empty() { fs::create_dir_all(dir)...?; }`.
3. In `adopt_old_folder(path: &Path)` (`lines 92-106`):
   - If `old_dir.join("config.json").exists()`:
     - If `!dir.exists()`: try `fs::rename(&old_dir, dir)`.
     - If `dir.exists()` (or `rename` failed): create `dir` if needed and copy/move `old_dir.join("config.json")` to `path` so existing `Walkie\models` never blocks migrating `TinyPTT\config.json`!
4. Extract `load_from(path: &Path) -> (Config, Option<String>)` (called by `load()`):
   - Normalize and bound all numeric fields after deserializing:
     - `cfg.beam = cfg.beam.clamp(1, 32);` (or if `0` -> `4`, cap at `32`)
     - `cfg.blocks_ms = if cfg.blocks_ms == 0 { 20 } else { cfg.blocks_ms.clamp(10, 1000) };`
     - `if !cfg.max_hold_s.is_finite() || cfg.max_hold_s < 0.0 || cfg.max_hold_s > 3600.0 { cfg.max_hold_s = 180.0; }`
   - On corrupt JSON (`Err(e)`): check the result of `fs::rename(&path, &backup)` and report accurately whether the backup succeeded or failed!

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 3: Add filesystem unit tests for `config.rs` and command-format test for `autostart.rs`

1. In `src/config.rs` (`mod tests`):
   - `save_to_and_load_from_round_trip_and_handle_relative_path`: tests saving to a temp dir AND saving to a filename with empty parent (in a temp dir or verifying `dir.as_os_str().is_empty()` guard).
   - `load_from_backs_up_corrupt_json_and_clamps_invalid_bounds`: writes invalid JSON → asserts `config.bad.json` is created and `note.is_some()`; writes `{"beam":0,"blocks_ms":999999,"max_hold_s":-5.0}` → asserts sanitized values (`beam == 4`, `blocks_ms <= 1000`, `max_hold_s == 180.0`).
   - `adopt_old_folder_migrates_config_even_when_target_dir_exists`: creates `tmp/TinyPTT/config.json` and an existing `tmp/Walkie/models/` dir → calls `load_from(&tmp/Walkie/config.json)` → asserts the old config's `chord` was migrated!
2. In `src/platform/autostart.rs`: add a small `#[cfg(test)] mod tests` verifying `command().unwrap()` starts with `"` and ends with `" --background"`.

**Verify**: `cargo test --release --lib config::tests && cargo test --release --lib autostart::tests` → exit 0, all tests pass.

## Test plan

- `config::tests::save_to_and_load_from_round_trip_and_handle_relative_path`
- `config::tests::load_from_backs_up_corrupt_json_and_clamps_invalid_bounds`
- `config::tests::adopt_old_folder_migrates_config_even_when_target_dir_exists`
- `autostart::tests::command_quotes_exe_and_passes_background`
- Full suite: `cargo test --release --lib` → exit 0.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib` exits 0 with all 4 new tests passing
- [ ] `rg -- "--background" src/platform/autostart.rs` matches in `command()`
- [ ] `rg "RegCreateKeyExW" src/platform/autostart.rs` matches in `set()`
- [ ] `rg "as_os_str\(\)\.is_empty\(\)" src/config.rs` matches in `save_to()`
- [ ] Only `src/platform/autostart.rs`, `src/config.rs`, and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- Any external caller invokes `autostart::command()` expecting `String` instead of `Result<String, String>` (verify with `rg "autostart::command" src/` first; update or report if outside scope).
- `RegCreateKeyExW` or `REG_OPTION_NON_VOLATILE` is missing from `windows_sys::Win32::System::Registry`.

## Maintenance notes

- Users who already had "Start with Windows" enabled before this fix have the old registry value without `--background`; toggling the setting off and on updates it, or a future startup check can refresh the value if `is_enabled()` is true and the stored command lacks `--background` or points to a moved `.exe`.
