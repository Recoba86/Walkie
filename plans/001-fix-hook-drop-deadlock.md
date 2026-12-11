# Plan 001: Post `WM_QUIT` to the hook thread before joining in `Hook::drop`

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, read `src/platform/hotkey.rs` lines 360–455
> and confirm they match the "Current state" excerpts below; on any mismatch,
> treat it as a STOP condition.

## Status

- **Priority**: P1
- **Effort**: S
- **Risk**: LOW
- **Depends on**: none
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

Every normal exit of `Walkie.exe` (clicking **Quit** in the Home window or tray menu, passing `--once`, or returning an error after `hotkey::spawn`) drops `_hook` in `src/bin/walkie.rs:345`. Because `Hook::drop` calls `h.join()` on the `walkie-hook` thread without ever signaling its infinite `GetMessageW` loop to exit, the process deadlocks permanently after the window and tray icon are already gone. The invisible zombie `Walkie.exe` keeps holding the `Local\Walkie` single-instance mutex (blocking all subsequent launches) and keeps both `WH_KEYBOARD_LL` and `WH_MOUSE_LL` installed until killed in Task Manager.

## Current state

- `src/platform/hotkey.rs` — installs `WH_KEYBOARD_LL` and `WH_MOUSE_LL` on a dedicated `walkie-hook` thread and pumps Win32 messages until `GetMessageW` returns `0` or `-1`.
- `src/bin/walkie.rs` — holds `_hook` across the lifetime of `run()` (`src/bin/walkie.rs:345`); dropping `_hook` happens during `run()`'s return after all windows/tray are closed (`src/bin/walkie.rs:627-642`).

Current code (`src/platform/hotkey.rs:362-450`):

```rust
pub struct Hook {
    handle: Option<JoinHandle<()>>,
}

impl Drop for Hook {
    fn drop(&mut self) {
        // The pump owns the hook; asking it to quit would need a posted message we
        // do not own. Unhooking happens in the thread's epilogue, and process exit
        // removes the hook anyway.
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn spawn(chord: Chord, tx: Sender<Ptt>) -> Result<Hook, String> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
    let handle = thread::Builder::new()
        .name(String::from("walkie-hook"))
        .spawn(move || pump(chord, tx, ready_tx))
        .map_err(|e| format!("could not start the hook thread: {e}"))?;
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(Hook { handle: Some(handle) }),
...
fn pump(chord: Chord, tx: Sender<Ptt>, ready: Sender<Result<(), String>>) {
...
    let mouse =
        unsafe { SetWindowsHookExW(WH_MOUSE_LL as i32, Some(mouse_callback), std::ptr::null_mut(), 0) };
    let _ = ready.send(Ok(()));

    let mut msg = MSG::default();
    loop {
        let got = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if got == 0 || got == -1 {
            break;
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
```

Repo conventions and constraints:
- Rust edition 2024, MSRV 1.87, GPL-3.0-or-later SPDX header on every file, `panic = "abort"` in release.
- Raw Win32 calls use `windows-sys` (`Cargo.toml:63-78` already enables `Win32_System_Threading` and `Win32_UI_WindowsAndMessaging`, which provide `GetCurrentThreadId`, `PeekMessageW`, `PostThreadMessageW`, `PM_NOREMOVE`, and `WM_QUIT`).
- Every `unsafe` block carries a concise `// SAFETY:` comment explaining why invariants hold.

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| Unit tests | `cargo test --release --lib hotkey` | exit 0, all `hotkey::tests::*` pass |
| Full unit suite | `cargo test --release --lib` | exit 0, all non-ignored tests pass |

## Scope

**In scope** (the only file you should modify):
- `src/platform/hotkey.rs`

**Out of scope** (do NOT touch):
- `src/bin/walkie.rs` — already drops `_hook` cleanly once `Hook::drop` actually terminates the thread.
- `Cargo.toml` — `Win32_System_Threading` and `Win32_UI_WindowsAndMessaging` are already enabled.
- `hotkey::transition`, mouse swallowing, or `STATE` locking — covered separately by Plans 004 and 012.

## Steps

### Step 1: Import Win32 thread-queue APIs and store `thread_id` in `Hook`

In `src/platform/hotkey.rs`:
1. Import `GetCurrentThreadId` from `windows_sys::Win32::System::Threading`.
2. Import `PM_NOREMOVE`, `PeekMessageW`, `PostThreadMessageW`, and `WM_QUIT` from `windows_sys::Win32::UI::WindowsAndMessaging`.
3. Update `Hook` to store `thread_id: u32`:
   ```rust
   pub struct Hook {
       thread_id: u32,
       handle: Option<JoinHandle<()>>,
   }
   ```
4. Change `ready_tx`/`ready_rx` in `spawn()` and `pump()` from `Result<(), String>` to `Result<u32, String>`.
5. In `pump()`, **before** calling `ready.send(Ok(tid))`:
   - Force creation of the thread's Win32 message queue by calling `PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE)`. (Without this, a fast `Drop` calling `PostThreadMessageW` before the thread enters `GetMessageW` fails with `ERROR_INVALID_THREAD_ID` and drops `WM_QUIT`.)
   - Query `let tid = unsafe { GetCurrentThreadId() };` and send `Ok(tid)` over `ready`.
6. Also handle `STATE` cleanup note: `STATE` is a `OnceLock` (cannot be reset without changing global storage), so keep `STATE` as-is in this plan.

**Verify**: `cargo check --lib` → exit 0, no errors.

### Step 2: Signal `WM_QUIT` in `Hook::drop` and handle spawn timeout

In `src/platform/hotkey.rs`:
1. Update `Hook::drop`:
   ```rust
   impl Drop for Hook {
       fn drop(&mut self) {
           if self.thread_id != 0 {
               // SAFETY: `thread_id` belongs to the hook thread whose message queue
               // was created via PeekMessageW before `spawn` returned.
               unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
           }
           if let Some(h) = self.handle.take() {
               let _ = h.join();
           }
       }
   }
   ```
2. In `spawn()`, on `Ok(Ok(thread_id))` return `Ok(Hook { thread_id, handle: Some(handle) })`.

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 3: Add a deterministic drop/shutdown test

In `src/platform/hotkey.rs` under `#[cfg(test)] mod tests`:
1. Add an `#[ignore = "installs live Win32 hooks; run with --ignored"]` test `hook_drops_cleanly_without_deadlocking`:
   - Calls `spawn(Chord::parse("ctrl+alt+d").unwrap(), tx)` (handling the `already installed` case cleanly if run alongside other ignored tests).
   - Drops the `Hook` inside a helper thread and asserts it completes within 2 seconds (e.g., via `mpsc::channel` + `recv_timeout(Duration::from_secs(2))`).

**Verify**: `cargo test --release --lib hotkey` → exit 0, all non-ignored tests pass; `cargo test --release --lib hook_drops_cleanly_without_deadlocking -- --ignored` → passes in < 1 s.

## Test plan

- `hotkey::tests::hook_drops_cleanly_without_deadlocking` (`#[ignore]`, live Windows desktop): verifies `spawn()` followed immediately by `drop(hook)` posts `WM_QUIT`, unhooks both hooks, and joins the `walkie-hook` thread within 2 seconds.
- Existing `hotkey::tests::*` tests continue passing unchanged.
- Manual Windows smoke test (if running `Walkie.exe`): launch `Walkie.exe`, click Quit, confirm `Walkie.exe` disappears from Task Manager within 1 second and relaunches immediately without "Walkie is already running".

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib` exits 0 with all unit tests passing
- [ ] `cargo test --release --lib hook_drops_cleanly_without_deadlocking -- --ignored` exits 0 within 2 seconds
- [ ] `rg "PostThreadMessageW" src/platform/hotkey.rs` matches `Hook::drop`
- [ ] `rg "PeekMessageW" src/platform/hotkey.rs` matches `pump()` prior to `ready.send`
- [ ] Only `src/platform/hotkey.rs` (and `plans/README.md`) modified

## STOP conditions

Stop and report back (do not improvise) if:

- Lines 362–450 of `src/platform/hotkey.rs` do not match the "Current state" excerpts.
- `PostThreadMessageW`, `PeekMessageW`, or `GetCurrentThreadId` is missing from `windows-sys` with the current `Cargo.toml` features (do not edit `Cargo.toml` without reporting).
- The ignored drop test times out after 2 seconds.

## Maintenance notes

- `STATE` in `hotkey.rs` is still a process-wide `OnceLock`, so spawning a second `Hook` in the same process still returns `Err("the keyboard hook was already installed")`. That is acceptable for `Walkie.exe` (one hook per process lifetime) and is addressed if `hotkey.rs` is refactored in Plan 012.
- If `walkie.rs` ever exits via `std::process::exit()`, `Hook::drop` does not run; keep normal exits flowing through `run()`'s return.
