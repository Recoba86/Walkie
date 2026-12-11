# Plan 015: Fix Win32 DPI manifest, `build.rs`/`walkie.rc`, `BeginPaint` misuse, `overlay.rs` threading/DPI/`HRGN`, `tray.rs`, and `icon.rs`

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, verify Plans 009, 010, and 011 are applied
> and read `build.rs`, `res/walkie.rc`, `src/platform/overlay.rs:60-136,410-565`,
> `src/platform/home.rs:560-825`, `src/platform/indicator.rs:290-390`,
> `src/platform/tray.rs:160-298`, and `src/platform/icon.rs:40-100` to confirm
> they match before editing; on an unexpected mismatch, treat it as a STOP condition.

## Status

- **Priority**: P2
- **Effort**: M
- **Risk**: LOW
- **Depends on**: `plans/009-fix-overlay-uniscribe-bidi-and-rtl.md`, `plans/010-fix-canvas-shadow-alpha-and-indicator-margin.md`, `plans/011-fix-home-wm-close-hit-testing-and-dpi-scroll.md`
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

Several Win32 platform and packaging defects degrade rendering quality, leak GDI handles, or break tray reliability on real Windows 10/11 machines:
1. **No DPI-awareness manifest + silent `rc.exe` failure + mojibake**: `res/walkie.rc` declares no `PerMonitorV2` manifest (so Windows reports 96 DPI and bitmap-upscales all GDI+ windows blurry on 125%–200% displays), line 25 embeds raw UTF-8 em-dash bytes without `#pragma code_page(65001)` (rendering `"Walkie â€” hold to talk"` in Explorer), and `build.rs:16` discards `embed_resource::compile(...)` with `let _ =`.
2. **`overlay.rs` unscaled DPI layout, cross-thread window ops, and `HRGN` leak**: `WIDTH`/`LINE_H`/`PAD_*`/`BOTTOM_GAP` are unscaled pixels while the font scales by DPI (overlapping the indicator pill and clipping Persian descenders at 150%–200% DPI); `Overlay::show`/`hide` call `SetWindowPos`/`SetWindowRgn`/`ShowWindow` and read `FONT` from the main thread concurrently with `WM_DESTROY`; and failed `SetWindowRgn` (`== 0`) leaks `rgn`.
3. **`BeginPaint`/`EndPaint` called outside `WM_PAINT`**: both `home.rs:788-823` and `indicator.rs:364-389` call `BeginPaint`/`EndPaint` from `run()`, `WM_TIMER`, and mouse handlers, violating Win32's update-region contract for `WS_EX_LAYERED` windows.
4. **`tray.rs` edge cases**: `szTip` drops its trailing NUL when `tip.len() >= 128`; `NIM_ADD` failure leaks `hwnd` and leaves `ICON_HWND` pointing at a dead window; `TrackPopupMenu` lacks the required `PostMessageW(hwnd, WM_NULL, 0, 0)` (MSDN KB135788); and `TaskbarCreated` is unhandled (Explorer restart permanently loses the tray icon).
5. **`icon.rs` dead mixed-ownership API & concurrent init leak**: unused `app_icon_at` mixes owned `LoadImageW` (no `LR_SHARED`) with shared `LoadIconW`, and `tray_icon` uses a non-atomic load-build-store on `AtomicIsize` that can leak an `HICON` on concurrent init.

## Current state

- `build.rs:16`: `let _ = embed_resource::compile("res/walkie.rc", embed_resource::NONE);`
- `res/walkie.rc:25`: `VALUE "FileDescription", "Walkie — hold to talk\0"` (no `#pragma code_page(65001)`, no `RT_MANIFEST`).
- `src/platform/overlay.rs:66-75,96-128,539-542`: unscaled layout constants; `show`/`hide` run on caller thread; `SetWindowRgn(hwnd, rgn, 1)` return value discarded.
- `src/platform/home.rs:788-823` & `src/platform/indicator.rs:364-389`: `paint(hwnd)` calls `BeginPaint`/`EndPaint` even when invoked outside `WM_PAINT`.
- `src/platform/tray.rs:171-181,274-284`: `take = text.len().min(nid.szTip.len())`; `ICON_HWND` stored before `NIM_ADD`; no `WM_NULL` after `TrackPopupMenu`; no `TaskbarCreated`.
- `src/platform/icon.rs:42-56,79-94`: unused `app_icon_at`; `AtomicIsize` race in `tray_icon`.

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| Unit tests | `cargo test --release --lib` | exit 0 |
| Ignored icon/canvas tests | `cargo test --release --lib -- --ignored` | exit 0 (on Windows desktop) |

## Scope

**In scope** (the only files you should modify/create):
- `build.rs`
- `res/walkie.rc`
- `res/walkie.manifest` (create — standard Windows `PerMonitorV2` + `asInvoker` manifest)
- `src/platform/overlay.rs`
- `src/platform/home.rs`
- `src/platform/indicator.rs`
- `src/platform/tray.rs`
- `src/platform/icon.rs`

**Out of scope** (do NOT touch):
- `overlay.rs` Uniscribe shaping internals — already fixed in Plan 009.
- `Canvas` caching optimization — performance follow-up, not a correctness bug.

## Steps

### Step 1: Fix `build.rs`, `res/walkie.rc`, and add `res/walkie.manifest`

1. Create `res/walkie.manifest` declaring:
   - `requestedExecutionLevel level="asInvoker" uiAccess="false"`
   - `dpiAware` = `true/pm` and `dpiAwareness` = `PerMonitorV2, PerMonitor` (`http://schemas.microsoft.com/SMI/2016/WindowsSettings`)
   - Windows 10/11 `compatibility` GUIDs.
2. In `res/walkie.rc`:
   - Add `#pragma code_page(65001)` at the top of the file (or use ASCII `"Walkie - hold to talk\0"` if MSVC `rc.exe` complains; `#pragma code_page(65001)` is standard MSVC RC).
   - Add `1 24 "walkie.manifest"` (`RT_MANIFEST = 24`).
3. In `build.rs`:
   - Add `println!("cargo:rerun-if-changed=res/walkie.manifest");`.
   - Replace `let _ = embed_resource::compile(...)` with `embed_resource::compile("res/walkie.rc", embed_resource::NONE).manifest_required().expect("failed to compile res/walkie.rc");`.

**Verify**: `cargo build --release` → exit 0, zero warnings, `res/walkie.rc` compiles cleanly.

### Step 2: Fix `overlay.rs` DPI scaling, owning-thread window ops, and `HRGN` leak

In `src/platform/overlay.rs`:
1. Add `WM_OVERLAY_SHOW` (`0x8000 + 5`) and `WM_OVERLAY_HIDE` (`0x8000 + 6`).
2. Add `px(v: i32, dpi: i32) -> i32 { (v as f32 * dpi as f32 / 96.0).round() as i32 }` and scale `WIDTH`, `LINE_H`, `PAD_X`, `PAD_TOP`, `PAD_BOTTOM`, `BOTTOM_GAP`, and `radius` by `dpi` (storing `dpi` from `GetDeviceCaps(LOGPIXELSY)` on the overlay thread).
3. Update `Overlay::show(&self, text: &str)` and `Overlay::hide(&self)`:
   - `show()` trims `text`, writes it into `TEXT`, and calls `PostMessageW(self.hwnd, WM_OVERLAY_SHOW, 0, 0)` — NO Win32 window calls or `FONT` reads on the caller's thread!
   - `hide()` clears `TEXT` and calls `PostMessageW(self.hwnd, WM_OVERLAY_HIDE, 0, 0)`.
4. Handle `WM_OVERLAY_SHOW` and `WM_OVERLAY_HIDE` in `wndproc`:
   - `WM_OVERLAY_SHOW`: reads `TEXT`, runs `measure` + `place` + `ShowWindow(hwnd, SW_SHOWNOACTIVATE)` (if not visible) + `InvalidateRect(hwnd, null, 0)` all on the owning `walkie-preview` thread.
   - `WM_OVERLAY_HIDE`: sets `VISIBLE = false` and calls `ShowWindow(hwnd, SW_HIDE)`.
5. In `place()` (`lines 539-542`):
   ```rust
   let rgn = CreateRoundRectRgn(0, 0, width + 1, height + 1, radius, radius);
   if !rgn.is_null() && SetWindowRgn(hwnd, rgn, 1) == 0 {
       DeleteObject(rgn);
   }
   ```

**Verify**: `cargo test --release --lib overlay::tests` → exit 0.

### Step 3: Separate `redraw(hwnd)` from `WM_PAINT` `BeginPaint`/`EndPaint` in `home.rs` and `indicator.rs`

1. In `src/platform/home.rs`:
   - Rename current `paint(hwnd)`'s `Canvas` + `draw` + `canvas.present(hwnd)` body into `unsafe fn redraw(hwnd: HWND)` (with **zero** `BeginPaint`/`EndPaint` calls).
   - Call `redraw(hwnd)` from `run()` and all non-`WM_PAINT` handlers (`WM_HOME_REFRESH`, `WM_HOME_OPEN`, `WM_MOUSEMOVE`, `WM_MOUSELEAVE`, `WM_LBUTTONDOWN`, `WM_LBUTTONUP`, `WM_CAPTURECHANGED`, `WM_MOUSEWHEEL`).
   - In `WM_PAINT`, call `BeginPaint(hwnd, &mut ps)`, then `if !hdc.is_null() { EndPaint(hwnd, &ps); }`, then `redraw(hwnd)`.
2. In `src/platform/indicator.rs`:
   - Apply the exact same split: `redraw(hwnd)` without `BeginPaint`/`EndPaint` called from `WM_INDICATOR_SHOW` and `WM_TIMER`; `WM_PAINT` validates with `BeginPaint` + `EndPaint` (guarded by `!hdc.is_null()`) and calls `redraw(hwnd)`.

**Verify**: `cargo check --lib` → exit 0, zero warnings.

### Step 4: Harden `tray.rs` and `icon.rs`

1. In `src/platform/tray.rs`:
   - Fix `szTip` NUL termination (`lines 171-173`): `let max = nid.szTip.len().saturating_sub(1); let take = text.len().min(max); nid.szTip[..take].copy_from_slice(&text[..take]); nid.szTip[take] = 0;`.
   - Store `ICON_HWND.store(hwnd as isize, Ordering::Release)` **after** `Shell_NotifyIconW(NIM_ADD, &nid) != 0`; on `NIM_ADD == 0`, call `DestroyWindow(hwnd)` before returning `Err`.
   - After `TrackPopupMenu(...)` (`line 282`), call `PostMessageW(hwnd, WM_NULL, 0, 0);` (per MSDN KB135788).
   - Register `let taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());` at startup, store it in an `AtomicU32`, and in `wndproc`'s `_` arm if `taskbar_created != 0 && msg == taskbar_created`, re-run `Shell_NotifyIconW(NIM_ADD, &nid)` with the current active/idle icon so Explorer restarts restore the tray icon!
   - Guard re-entrant `WM_TRAY_QUIT` while `TrackPopupMenu` is active using a thread-local/atomic `IN_MENU` + `QUIT_PENDING` flag (defer `DestroyWindow(hwnd)` until `menu()` returns).
2. In `src/platform/icon.rs`:
   - Delete dead `pub fn app_icon_at` (`lines 42-56`, verify 0 callers with `rg "app_icon_at" src/`).
   - Replace `IDLE_ICON`/`ACTIVE_ICON` `AtomicIsize` slots with `OnceLock<isize>` initialized via `get_or_init(...)` so concurrent callers can never double-create and leak an `HICON`.

**Verify**: `cargo build --release && cargo test --release --lib` → exit 0, zero warnings.

## Test plan

- Add a unit test in `src/platform/tray.rs` testing a pure `copy_tip(&mut [u16; 128], &str)` helper with a 200-char string and asserting `buf[127] == 0` (always NUL-terminated).
- Existing `overlay::tests::*`, `icon::tests::*`, `surface::tests::*`, `home::tests::*` all pass.
- Manual Windows smoke test on 150% DPI: confirm `Walkie.exe` renders crisp (not blurry), Explorer properties show clean `"Walkie — hold to talk"`, preview card sits cleanly above the indicator pill without overlap, and restarting `explorer.exe` restores the tray icon.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib` exits 0, including new `tray::tests::copy_tip_always_nul_terminates`
- [ ] `rg "let _ = embed_resource" build.rs` returns zero matches
- [ ] `res/walkie.manifest` exists and is referenced in `res/walkie.rc`
- [ ] `rg "BeginPaint" src/platform/home.rs src/platform/indicator.rs` only appears inside `WM_PAINT` arms
- [ ] `rg "app_icon_at" src/` returns zero matches
- [ ] Only the 8 listed in-scope files and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- `embed_resource::compile` returns a different result API in `embed-resource 3` (check its method name — e.g. `.manifest_required()` vs `.manifest_optional()` — before editing).
- `WM_NULL` or `RegisterWindowMessageW` is not exported under existing `windows-sys` features (both are in `Win32_UI_WindowsAndMessaging`, already enabled).
- Adding `PerMonitorV2` causes any existing `overlay::tests` or `surface::tests` assertion to fail.

## Maintenance notes

- With `PerMonitorV2` enabled, Windows now reports real monitor DPI instead of 96 DPI. Keep `px(dip, dpi)` consistent across `home.rs`, `indicator.rs`, `overlay.rs`, and `settings.rs`.
- A future enhancement can handle `WM_DPICHANGED` to rescale windows dynamically when dragged between monitors with different DPIs.
