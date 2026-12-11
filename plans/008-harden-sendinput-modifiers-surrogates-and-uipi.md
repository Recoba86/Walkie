# Plan 008: Harden `SendInput` against held modifiers, split UTF-16 surrogates, focus drift, and UIPI

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, read `src/platform/inject.rs:1-101` and
> confirm it matches the "Current state" excerpts below; on any mismatch,
> treat it as a STOP condition.

## Status

- **Priority**: P1
- **Effort**: M
- **Risk**: MED
- **Depends on**: none
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

Four defects in `src/platform/inject.rs` cause dropped characters, triggered shortcuts, garbled supplementary Unicode, or false-success reports when dictating into real Windows apps:
1. Because `hotkey.rs` emits `Ptt::Up` on the **first** released chord member (e.g., releasing `D` while `Ctrl+Alt` are still physically held for another 50–150 ms) and `finish()` can complete in ~40 ms, `inject::insert` often fires `SendInput(KEYEVENTF_UNICODE)` while `Ctrl`/`Alt`/`Win` are still down — causing Electron, VS Code, browsers, and terminals to swallow characters or activate shortcuts/menus.
2. `units.chunks(BATCH)` (`BATCH = 24`) can split a UTF-16 surrogate pair (`0xD800..=0xDBFF` followed by `0xDC00..=0xDFFF`) across two `SendInput` calls separated by a `1 ms` sleep, corrupting supplementary characters.
3. `if expect != 0 && now != expect` skips focus validation whenever `expect == 0` (and injects when `now == 0`), and `foreground()` is never re-checked between batches of a long transcript.
4. Lines 86–93 assume UIPI (injecting into an elevated Admin window from a medium-integrity Walkie process) makes `SendInput` return a short count; on Windows, UIPI silently drops the events while `SendInput` still returns `inputs.len()`, causing Walkie to report `ok: true` even though zero characters landed.

## Current state

- `src/platform/inject.rs:25-101`:
  ```rust
  const BATCH: usize = 24;
  const BATCH_PAUSE: Duration = Duration::from_millis(1);

  pub fn foreground() -> isize {
      unsafe { GetForegroundWindow() as isize }
  }
  ...
  pub fn insert(text: &str, expect: isize) -> Result<usize, String> {
      if text.is_empty() {
          return Ok(0);
      }
      let now = foreground();
      if expect != 0 && now != expect {
          return Err(format!(...));
      }
      let units: Vec<u16> = text.encode_utf16().collect();
      let mut sent = 0usize;
      for chunk in units.chunks(BATCH) {
          ...
          let typed = unsafe {
              SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32)
          };
          if typed as usize != inputs.len() { ... }
          sent += chunk.len();
          thread::sleep(BATCH_PAUSE);
      }
      thread::sleep(Duration::from_millis(20));
      Ok(sent)
  }
  ```

Constraints from `PHASE1-PLAN.md:117-121`:
- Keep `SendInput` with `KEYEVENTF_UNICODE` as the primary injection path; do NOT touch the clipboard in this plan (clipboard fallback is a separate Phase 4 feature).
- Never emit `VK_RETURN` / `VK_TAB`.

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| `inject` tests | `cargo test --release --lib inject::tests` | exit 0 |
| Full unit suite | `cargo test --release --lib` | exit 0 |

## Scope

**In scope** (the only file you should modify):
- `src/platform/inject.rs`
- `Cargo.toml` (ONLY if `GetWindowThreadProcessId` / `OpenProcess` / `OpenProcessToken` / `GetTokenInformation` requires adding `Win32_Security` — note `Win32_Security` and `Win32_System_Threading` are ALREADY enabled in `Cargo.toml:70,74`!)

**Out of scope** (do NOT touch):
- Clipboard + `Ctrl+V` fallback — deferred to Phase 4.
- `src/bin/walkie.rs` — `inject::insert(&text, target) -> Result<usize, String>` signature remains unchanged!

## Steps

### Step 1: Wait briefly for held modifier keys to release before injecting

In `src/platform/inject.rs`:
1. Add a helper `wait_modifiers_clear(max_wait: Duration)` using `GetAsyncKeyState` (from `Win32_UI_Input_KeyboardAndMouse`) checking `VK_CONTROL` (`0x11`), `VK_LCONTROL` (`0xA2`), `VK_RCONTROL` (`0xA3`), `VK_MENU` (`0x12`), `VK_LMENU` (`0xA4`), `VK_RMENU` (`0xA5`), `VK_LWIN` (`0x5B`), `VK_RWIN` (`0x5C`), `VK_SHIFT` (`0x10`), `VK_LSHIFT` (`0xA0`), `VK_RSHIFT` (`0xA1`).
2. Poll every `5 ms` up to `200 ms` until none of those modifiers have bit `0x8000` set.
   - Note: Do NOT synthesize fake modifier key-ups if the user is still physically holding a key after 200 ms unless carefully tested — waiting up to 200 ms covers >99% of chord-release overlap (typical human release skew is 20–100 ms) with zero risk of leaving Windows modifier state out of sync with physical hardware!

**Verify**: `cargo check --lib` → exit 0, zero warnings.

### Step 2: Implement surrogate-pair-safe UTF-16 batching

In `src/platform/inject.rs`:
1. Write a pure, unit-testable function `fn batch_utf16(units: &[u16], max_batch: usize) -> Vec<&[u16]>` (with `max_batch = BATCH.max(2)`):
   - Advance through `units` taking up to `max_batch` units per chunk.
   - If the last unit of a proposed chunk is a UTF-16 high surrogate (`(0xD800..=0xDBFF).contains(&units[end - 1])`) and `end < units.len()` and `(0xDC00..=0xDFFF).contains(&units[end])`, pull `end` back by 1 (so the high and low surrogate stay together at the start of the next batch).
2. Replace `units.chunks(BATCH)` in `insert()` with `batch_utf16(&units, BATCH)`.

**Verify**: `cargo check --lib` → exit 0, zero warnings.

### Step 3: Harden foreground validation (every batch + `now == 0`) and add UIPI elevation detection

In `src/platform/inject.rs`:
1. Require a valid foreground target before **every** batch (and after `wait_modifiers_clear`):
   - If `now == 0`, return `Err(String::from("no window currently has focus — not typing"))`.
   - If `expect != 0 && now != expect`, return the focus-changed error (including how many characters were already sent if `sent > 0`).
2. Add a best-effort UIPI integrity-level check `fn target_is_elevated_above_us(hwnd: isize) -> bool`:
   - Call `GetWindowThreadProcessId(hwnd as HWND, &mut pid)`. If `pid == 0`, return `false`.
   - Call `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)`.
     - If `OpenProcess` fails with `ERROR_ACCESS_DENIED` (5), that itself is a strong signal the target process is protected/elevated above us — check `GetLastError() == ERROR_ACCESS_DENIED` and return `true`!
     - Otherwise, open its token with `OpenProcessToken(proc, TOKEN_QUERY, &mut token)` (if that fails with `ERROR_ACCESS_DENIED`, return `true`), read `TokenIntegrityLevel` (`TOKEN_MANDATORY_LABEL` -> `GetSidSubAuthorityCount`/`GetSidSubAuthority`) for both the target process and `GetCurrentProcess()`, close all handles cleanly (RAII guard structs so no handle can leak), and return `target_rid > self_rid`.
   - Call this check before sending the first batch: if `true`, return a clear `Err("the focused window is running as Administrator, which blocks Walkie from typing into it")`.

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 4: Add unit tests for surrogate-safe batching

In `src/platform/inject.rs`, add `#[cfg(test)] mod tests`:
1. `batch_utf16_never_splits_surrogate_pairs`:
   - Build a string of 23 ASCII characters + 1 emoji (`"😀"`, 2 UTF-16 code units — so indices 23 and 24 straddle `BATCH = 24`) + more text.
   - Assert `batch_utf16(&units, 24)` produces chunk 0 of length 23 and chunk 1 starting with `[0xD83D, 0xDE00]`, and that flattening all batches reproduces `units` identically.
   - Test consecutive emojis filling >24 units and Persian + emoji mixed strings.
2. `insert_empty_string_succeeds_without_touching_foreground`:
   - Assert `insert("", 0) == Ok(0)`.

**Verify**: `cargo test --release --lib inject::tests` → exit 0, all new tests pass.

## Test plan

- `inject::tests::batch_utf16_never_splits_surrogate_pairs` (non-ignored)
- `inject::tests::insert_empty_string_succeeds_without_touching_foreground` (non-ignored)
- Manual Windows smoke test: dictate into Notepad (medium integrity) while releasing trigger key slightly before `Ctrl+Alt`; dictate into an elevated Administrator Command Prompt/Notepad and verify Walkie reports `"running as Administrator"` instead of false `ok: true`.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib` exits 0 with all `inject::tests` passing
- [ ] `rg "units\.chunks\(" src/platform/inject.rs` returns zero matches
- [ ] `rg "wait_modifiers_clear" src/platform/inject.rs` matches before the batch loop
- [ ] `rg "foreground\(\)" src/platform/inject.rs` is called inside the batch loop
- [ ] Only `src/platform/inject.rs` and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- Any needed Security/Threading symbol (`OpenProcess`, `OpenProcessToken`, `GetTokenInformation`, `GetSidSubAuthority`, `GetWindowThreadProcessId`) is missing from `windows-sys` under the existing `Cargo.toml` features.
- `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` returns `ERROR_ACCESS_DENIED` on normal non-elevated UWP/Store apps (like Windows 11 Notepad or Terminal) — if observed during testing, only treat `target_rid > self_rid` as elevated and treat `OpenProcess` failure conservatively as `false` (unknown).

## Maintenance notes

- Keep `wait_modifiers_clear` bounded to ≤200 ms so a user deliberately holding `Shift` after release doesn't hang injection.
- When Phase 4 adds a clipboard fallback, `target_is_elevated_above_us` will also help distinguish "elevated target (UIPI blocks `SendInput` AND `Ctrl+V`)" from "app dropped Unicode `SendInput` (clipboard `Ctrl+V` may work)".
