# Plan 011: Fix `home.rs` `WM_CLOSE`, hit-testing leaks, HiDPI scroll scaling, and hover/capture state

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, verify Plan 002 is applied (or note its
> state) and read `src/platform/home.rs:205-244,420-468,588-776` to confirm
> they match the "Current state" excerpts below; on any mismatch, treat it as
> a STOP condition.

## Status

- **Priority**: P1
- **Effort**: S
- **Risk**: LOW
- **Depends on**: `plans/002-fix-picture-from-bgra-uaf.md`
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

Five user-visible bugs affect the main Walkie window (`src/platform/home.rs`):
1. `wndproc` does not handle `WM_CLOSE`, so pressing `Alt+F4` or closing from the taskbar falls through to `DefWindowProcW` → `DestroyWindow` → `WM_DESTROY`, permanently killing the `walkie-home` thread and making tray **Open Walkie** / **Languages…** stop working for the rest of the session.
2. `zones()` pushes `Zone::Add` *before* `match m.page`, making an invisible Home button clickable on the Log tab (and in row gaps on Languages), jumping pages unexpectedly.
3. `Zone::Pack(i)` rectangles are not clamped to the `[list_top, list_bottom]` viewport, so scrolled-past pack buttons remain clickable in blank space outside the clipped list.
4. `WM_MOUSEWHEEL` computes `step = px(56, m.dpi)` (physical pixels) and subtracts it from `m.scroll[index]` (stored in unscaled DIPs), making wheel scrolling 1.5×–2× too fast on HiDPI monitors.
5. `WM_MOUSEMOVE` / `WM_LBUTTONDOWN` never call `TrackMouseEvent(TME_LEAVE)` / `SetCapture`, leaving `m.hover` and `m.pressed` stuck when the pointer leaves or releases outside the window. Also `act(m: &mut Model, Zone::Close)` calls `ShowWindow` while `&mut Model` is live (re-entrant `wndproc` hazard), and `Home::show()`/`open_languages()` perform cross-thread `SetFocus`/`ShowWindow`.

## Current state

- `src/platform/home.rs:430-463`:
  ```rust
  fn zones(m: &Model, _view: &View) -> Vec<(Zone, RECT)> {
      let dpi = m.dpi;
      let scroll = m.page;
      let offset = m.scroll[scroll.index()];
      let mut out = Vec::with_capacity(langs::PACKS.len() + 10);
      out.push((Zone::Close, rect(dpi, CARD_W - 56, 16, CARD_W - 24, 48)));
      out.push((Zone::Add, rect(dpi, CARD_W - 24 - 92, 376, CARD_W - 24 - 16, 410)));
      for page in [Page::Home, Page::Log, Page::Languages] {
          out.push((Zone::Tab(page), tab_rect(dpi, page)));
      }
      match m.page {
          Page::Home => {
              out.push((Zone::Live, rect(dpi, 458, 243, 512, 269)));
              ...
          }
          Page::Languages => {
              for i in 0..langs::PACKS.len() {
                  let top = list_top(Page::Languages) - offset + i as i32 * row_pitch(Page::Languages);
                  if top + row_height(Page::Languages) < list_top(Page::Languages) || top > list_bottom() {
                      continue;
                  }
                  out.push((
                      Zone::Pack(i),
                      rect(dpi, CARD_W - 24 - 96, top + 15, CARD_W - 24 - 16, top + 45),
                  ));
              }
          }
          Page::Log => {}
      }
      out
  }
  ```
- `src/platform/home.rs:699-721`:
  ```rust
  WM_MOUSEWHEEL => {
      ...
      let delta = ((wparam >> 16) & 0xffff) as u16 as i16 as i32;
      let step = px(56, m.dpi);
      let limit = { let view = lock_view(); max_scroll(m, &view) };
      let index = m.page.index();
      let next = (m.scroll[index] - delta * step / 120).clamp(0, limit);
  ```
- `src/platform/home.rs:749-760`:
  ```rust
  unsafe fn act(m: &mut Model, zone: Zone) {
      ...
      match zone {
          Zone::Close => unsafe { ShowWindow(m.hwnd, SW_HIDE); },
  ```

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| `home` tests | `cargo test --release --lib home::tests` | exit 0 |
| Full unit suite | `cargo test --release --lib` | exit 0 |

## Scope

**In scope** (the only file you should modify):
- `src/platform/home.rs`

**Out of scope** (do NOT touch):
- `BeginPaint`/`EndPaint` cleanup in `home.rs` — handled together with `indicator.rs` in Plan 015.
- Splitting `home.rs` into submodules — architectural refactor, separate from this bug fix.
- Adding a Remove button in Languages tab — feature work, separate.

## Steps

### Step 1: Intercept `WM_CLOSE` to hide instead of destroying, and route `Home::show`/`hide`/`open_languages` through `PostMessageW`

In `src/platform/home.rs`:
1. Add `WM_CLOSE` arm in `wndproc`:
   ```rust
   WM_CLOSE => {
       unsafe { ShowWindow(hwnd, SW_HIDE) };
       0
   }
   ```
   (Only `WM_HOME_QUIT` calls `DestroyWindow(hwnd)`.)
2. Add `WM_HOME_SHOW` and `WM_HOME_HIDE` (distinct `WM_APP + N` constants; check existing `WM_HOME_*` values around lines 45–60 so there are no collisions).
3. Update `Home::show(&self)`, `Home::hide(&self)`, and `open_languages()` so they only `PostMessageW` to the `walkie-home` thread (checking `HWND.load(Ordering::Relaxed) != 0`), where `wndproc` switches page first (for `WM_HOME_OPEN`) and then calls `ShowWindow`/`SetForegroundWindow`/`SetFocus` on the owning UI thread.
4. In `WM_LBUTTONUP`, avoid holding `&mut Model` across `ShowWindow(hwnd, SW_HIDE)` (have `act` return a boolean `hide_window` or drop `m` before calling `ShowWindow` on `Zone::Close`).

**Verify**: `cargo check --lib` → exit 0, zero warnings.

### Step 2: Fix `zones()` page scoping, viewport clamping, and DIP-unit `WM_MOUSEWHEEL`

In `src/platform/home.rs`:
1. Move `out.push((Zone::Add, rect(dpi, CARD_W - 24 - 92, 376, CARD_W - 24 - 16, 410)));` **inside** the `Page::Home => { ... }` arm of `zones()`.
2. In the `Page::Languages` arm of `zones()`:
   - Clamp each pack button's vertical DIP span `[top + 15, top + 45]` to `[list_top(Page::Languages), list_bottom()]`:
     ```rust
     let btn_top = (top + 15).max(list_top(Page::Languages));
     let btn_bot = (top + 45).min(list_bottom());
     if btn_top >= btn_bot {
         continue;
     }
     out.push((
         Zone::Pack(i),
         rect(dpi, CARD_W - 24 - 96, btn_top, CARD_W - 24 - 16, btn_bot),
     ));
     ```
3. In `WM_MOUSEWHEEL` (`src/platform/home.rs:709`), change `let step = px(56, m.dpi);` to `const WHEEL_STEP_DIP: i32 = 56;` (unscaled DIPs, matching `m.scroll` and `max_scroll`).

**Verify**: `cargo check --lib` → exit 0, zero warnings.

### Step 3: Track mouse leave and capture so hover/pressed highlights cannot stick

In `src/platform/home.rs`:
1. Add `tracking: bool` to `Model` (initialized `false`).
2. Import `TrackMouseEvent`, `TRACKMOUSEEVENT`, `TME_LEAVE`, `WM_MOUSELEAVE`, `SetCapture`, `WM_CAPTURECHANGED` from `windows_sys::Win32::UI::Input::KeyboardAndMouse` / `Win32_UI_WindowsAndMessaging`.
3. In `WM_MOUSEMOVE`: if `!m.tracking`, set `m.tracking = true` and call `TrackMouseEvent` with `dwFlags: TME_LEAVE`, `hwndTrack: hwnd`.
4. Add `WM_MOUSELEAVE` arm: set `m.tracking = false`, clear `m.hover = None`, repaint if it changed.
5. In `WM_LBUTTONDOWN` (when `hit.is_some()`): call `SetCapture(hwnd)` (after dropping `&mut Model`).
6. In `WM_LBUTTONUP`: call `ReleaseCapture()` (if captured) and clear `m.pressed`.
7. Add `WM_CAPTURECHANGED` arm: clear `m.pressed = None` and repaint if it changed.

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 4: Add pure unit tests for `zones()` and scroll math

In `src/platform/home.rs`, extract a pure helper `fn zones_for(page: Page, scroll: [i32; 3], dpi: i32) -> Vec<(Zone, RECT)>` called by `zones(m, _view)` and add `#[cfg(test)] mod tests`:
1. `zone_add_only_exists_on_home_page`: assert `Zone::Add` appears when `page == Page::Home`, and does **not** appear when `page == Page::Log` or `page == Page::Languages`.
2. `language_pack_hitboxes_stay_within_viewport_when_scrolled`: test `scroll = [0, 0, 120]` at `dpi = 96` and `dpi = 192`; assert every `Zone::Pack(_)` rect satisfies `r.top >= px(SHADOW + list_top(Page::Languages), dpi)` and `r.bottom <= px(SHADOW + list_bottom(), dpi)` and `r.top < r.bottom`.
3. `scroll_step_is_dpi_independent`: test the pure scroll delta helper at `96` and `192` DPI produces identical DIP scroll deltas.

**Verify**: `cargo test --release --lib home::tests` → exit 0, all 3 new tests pass.

## Test plan

- `home::tests::zone_add_only_exists_on_home_page`
- `home::tests::language_pack_hitboxes_stay_within_viewport_when_scrolled`
- `home::tests::scroll_step_is_dpi_independent`
- Full unit suite: `cargo test --release --lib` → exit 0.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib home::tests` exits 0 with all 3 new tests passing
- [ ] `rg "WM_CLOSE" src/platform/home.rs` matches the hide handler in `wndproc`
- [ ] `Zone::Add` only appears inside the `Page::Home` arm of `zones_for`/`zones`
- [ ] `WM_MOUSEWHEEL` uses DIP step (`56`), not `px(56, m.dpi)`
- [ ] Only `src/platform/home.rs` and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- `TrackMouseEvent` or `TRACKMOUSEEVENT` requires a `windows-sys` feature not already enabled in `Cargo.toml` (check `Win32_UI_Input_KeyboardAndMouse` and `Win32_UI_WindowsAndMessaging` first — both are enabled).
- `src/platform/home.rs` `zones()` or `wndproc` has drifted from the excerpts above.

## Maintenance notes

- Keep `zones_for` and `draw_home`/`draw_languages` coordinates synchronized; a future refactor should compute shared `Rect` structs once for both painting and hit-testing.
- Plan 015 follows this plan to separate `redraw()` from `WM_PAINT`'s `BeginPaint`/`EndPaint` in `home.rs`.
