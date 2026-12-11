# Plan 005: Eliminate dangling `&mut Model` UB across re-entrant Win32 calls in `settings.rs`

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, read `src/platform/settings.rs:280-315` and
> `src/platform/settings.rs:456-530` and confirm they match the "Current state"
> excerpts below; on any mismatch, treat it as a STOP condition.

## Status

- **Priority**: P1
- **Effort**: S
- **Risk**: LOW
- **Depends on**: none
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

In `src/platform/settings.rs:467-470`, `WM_COMMAND` (`ID_OK`) constructs `let m = unsafe { &mut *raw };` and passes `m` into `submit(m: &mut Model)`. Inside `submit` (`line 525`), `DestroyWindow(m.hwnd)` synchronously invokes `wndproc(..., WM_DESTROY, ...)` on the same thread, which executes `Box::from_raw(raw)` (`line 501`) and frees `Model` **while `m: &mut Model` (annotated LLVM `noalias` + `dereferenceable`) is still live on the call stack**. Under release builds (`opt-level = 3`, `lto = "thin"`), this is immediate Undefined Behavior.

## Current state

- `src/platform/settings.rs:456-526` — `wndproc` and `submit()` for the Settings dialog.

Current code (`src/platform/settings.rs:456-526`):

```rust
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Model;
    match msg {
        WM_COMMAND => {
            if raw.is_null() {
                return 0;
            }
            // A combo box notifies with its own codes; only a click acts here.
            if ((wparam >> 16) & 0xffff) as u16 != 0 {
                return 0;
            }
            let m = unsafe { &mut *raw };
            match (wparam & 0xffff) as usize {
                ID_CAPTURE => unsafe { begin_capture(m) },
                ID_OK => unsafe { submit(m) },
                ID_CANCEL => unsafe {
                    DestroyWindow(hwnd);
                },
                _ => {}
            }
            0
        }
...
unsafe fn submit(m: &mut Model) {
    let sel = unsafe { SendMessageW(m.combo, CB_GETCURSEL, 0, 0) };
    let device = if sel <= 0 { None } else { m.devices.get(sel as usize - 1).cloned() };
    let checked =
        |ctl: HWND| unsafe { SendMessageW(ctl, BM_GETCHECK, 0, 0) } as usize == BST_CHECKED;
    let next = Settings {
        device,
        chord: m.chord.clone(),
        live: checked(m.live),
        autostart: checked(m.start),
    };
    let _ = m.tx.send(Event::Cmd(Cmd::ApplySettings(Box::new(next))));
    unsafe { DestroyWindow(m.hwnd) };
}
```

Note that `ID_CANCEL` at line 471–473 has the **exact same bug**! `let m = unsafe { &mut *raw };` is already live at line 467 when `ID_CANCEL` calls `DestroyWindow(hwnd)` at line 472 (if `m` isn't used after 467 NLL shrinks its borrow in `ID_CANCEL`, whereas in `ID_OK` `m` is a function parameter of `submit`, which remains active for the entire duration of `submit()`!).

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| Unit tests | `cargo test --release --lib settings::tests` | exit 0 |
| Ignored window test | `cargo test --release --lib settings::tests -- --ignored` | exit 0 |

## Scope

**In scope** (the only file you should modify):
- `src/platform/settings.rs`

**Out of scope** (do NOT touch):
- `capture_hook` / `capture_mouse_hook` in `src/platform/settings.rs` — handled in Plan 004.
- `src/platform/home.rs` — its re-entrant `wndproc` calls (`act(m, Zone::Close)` -> `ShowWindow`) are handled in Plan 011.

## Steps

### Step 1: Never hold `&mut Model` across `DestroyWindow` or child-control `SendMessageW` in `settings.rs`

In `src/platform/settings.rs`:
1. Refactor `submit(raw: *mut Model)` (or split into `collect_settings(m: &Model) -> (Sender<Event>, Settings)` followed by `DestroyWindow(hwnd)`):
   - Extract the needed `HWND` handles (`combo`, `live`, `start`) and `chord`/`devices`/`tx` from `&*raw` inside a narrow block, **drop the reference**, query the controls with `SendMessageW`, send `Cmd::ApplySettings`, and only then call `DestroyWindow(hwnd)` with zero live references to `Model`.
2. In `WM_COMMAND`:
   - Do **not** create `let m = unsafe { &mut *raw };` before the `match (wparam & 0xffff) as usize`.
   - Handle `ID_CANCEL` directly (`unsafe { DestroyWindow(hwnd) }`) without borrowing `raw`.
   - Handle `ID_OK` via the re-entrancy-safe `submit(hwnd, raw)` where no `&mut Model` (or `&Model`) is alive when `DestroyWindow(hwnd)` runs.
   - Handle `ID_CAPTURE` by scoping `&mut *raw` strictly around non-re-entrant state mutations (and dropping `&mut Model` before `SetWindowTextW` / `SetWindowsHookExW`).
3. Audit `WM_CHORD` (`finish_capture`) and `run()` (`fill`) in `src/platform/settings.rs`:
   - In `run()` around `fill()`, pass `&mut Model` *before* installing `raw` into `GWLP_USERDATA` (so any synchronous `wndproc` call during `CreateWindowExW`/`SendMessageW` sees `GWLP_USERDATA == 0` and cannot alias `&mut Model`!). Confirm `SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize)` happens **after** `fill()` finishes.
   - In `finish_capture()`, extract the control `HWND`s (`m.hint`, `m.capture`) and strings, drop `&mut Model`, and then call `SetWindowTextW`.

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 2: Verify `SettingsWindow::close` guards against already-closed windows

While in `src/platform/settings.rs`, inspect `SettingsWindow::close` (lines 140–155):
- Ensure `close()` checks `self.is_open()` (or an `Arc<AtomicIsize>` cleared on `WM_DESTROY`) before calling `PostMessageW(self.hwnd, WM_CLOSE, 0, 0)`, so `walkie.rs:627-629` never posts to an already-destroyed/recycled `HWND`.

**Verify**: `cargo test --release --lib settings::tests` → exit 0; `cargo test --release --lib settings::tests -- --ignored` → exit 0.

## Test plan

- Existing `settings::tests::*` including ignored `the_window_and_its_controls_can_be_created`.
- Add a unit/ignored test in `settings::tests` verifying that calling `SettingsWindow::close()` after the window has already been closed via `WM_CLOSE` does not hang or post to a stale `HWND`.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib` exits 0
- [ ] `cargo test --release --lib settings::tests -- --ignored` exits 0
- [ ] `DestroyWindow` in `src/platform/settings.rs` is never called inside any function taking `&Model` or `&mut Model`
- [ ] `SetWindowLongPtrW(..., GWLP_USERDATA, ...)` is called after `fill(...)` completes
- [ ] Only `src/platform/settings.rs` and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- `fill()` in `src/platform/settings.rs` requires `GWLP_USERDATA` to be populated during control creation (check `wndproc` — it only handles `WM_COMMAND`, `WM_CHORD`, `WM_CLOSE`, `WM_DESTROY`, none of which need `raw` during `fill()`).
- Lines 456–526 of `src/platform/settings.rs` do not match the "Current state" excerpts.

## Maintenance notes

- General rule for all Win32 `wndproc` modules in this crate: **never hold `&Model` or `&mut Model` across any Win32 API that synchronously sends messages** (`DestroyWindow`, `ShowWindow`, `SendMessageW`, `SetWindowTextW`, `CreateWindowExW`). Always copy out primitive handles/values, drop the borrow, then call Win32.
