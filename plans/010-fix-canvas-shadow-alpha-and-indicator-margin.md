# Plan 010: Fix `Canvas::shadow` painting opaque black and add shadow margin in `indicator.rs`

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, verify Plan 002's state and read
> `src/platform/surface.rs:71-83,166-216` and `src/platform/indicator.rs:55-75,405-415`
> to confirm they match the "Current state" excerpts below; on any mismatch,
> treat it as a STOP condition.

## Status

- **Priority**: P2
- **Effort**: S
- **Risk**: LOW
- **Depends on**: `plans/002-fix-picture-from-bgra-uaf.md`
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

`Canvas::shadow()` (`src/platform/surface.rs:201-215`) computes a low-alpha GDI+ ARGB color via `fade(BLACK, alpha / layers as u32)` (for example `0x0F00_0000`), and then passes it to `self.round(&outer, ..., Some(shade), None)`. Inside `Canvas::round()` (`line 176`), `argb(color)` unconditionally discards bits 24–31 and overwrites alpha to `0xFF`, converting every shadow layer into solid opaque black `0xFF00_0000`. In addition, `indicator.rs:409-411` draws its shadow outside the pill rect `[0..WIDTH, 0..HEIGHT]` with zero shadow padding in the window bounds, clipping the shadow at the canvas edges and leaving opaque black corner artifacts.

## Current state

- `src/platform/surface.rs:71-83,169-215`:
  ```rust
  pub fn argb(color: u32) -> u32 {
      let r = color & 0xff;
      let g = (color >> 8) & 0xff;
      let b = (color >> 16) & 0xff;
      0xFF00_0000 | (r << 16) | (g << 8) | b
  }

  pub fn fade(color: u32, alpha: u32) -> u32 {
      (argb(color) & 0x00FF_FFFF) | ((alpha.min(255) << 24))
  }
  ...
  pub fn round(&self, rc: &RECT, radius: f32, fill: Option<u32>, border: Option<(u32, f32)>) {
      ...
      if let Some(color) = fill {
          let mut brush: *mut GpSolidFill = std::ptr::null_mut();
          if unsafe { GdipCreateSolidFill(argb(color), &mut brush) } == 0 {
  ...
  pub fn shadow(&self, rc: &RECT, radius: f32, spread: i32, alpha: u32) {
      let layers = 8;
      for i in 0..layers {
          let grow = spread * (layers - i) / layers;
          let shade = fade(BLACK, alpha / layers as u32);
          ...
          self.round(&outer, radius + grow as f32, Some(shade), None);
      }
  }
  ```
- `src/platform/indicator.rs:409-411`:
  ```rust
  let pill = rect(dpi, 0, 0, WIDTH, HEIGHT);
  c.shadow(&pill, px(HEIGHT, dpi) as f32 / 2.0, px(5, dpi), 70);
  c.round(&pill, px(HEIGHT, dpi) as f32 / 2.0, Some(BG), Some((0x0035_3134, 1.0)));
  ```

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| Unit tests | `cargo test --release --lib` | exit 0 |
| GDI+ surface test | `cargo test --release --lib surface::tests -- --ignored` | exit 0 |

## Scope

**In scope** (the only files you should modify):
- `src/platform/surface.rs`
- `src/platform/indicator.rs`

**Out of scope** (do NOT touch):
- `BeginPaint` outside `WM_PAINT` in `indicator.rs` — handled in Plan 015.
- `home.rs` — already includes `SHADOW = 22` margin around its card (`home.rs:66-68`) and will automatically get true translucent shadows once `Canvas::shadow` is fixed.

## Steps

### Step 1: Split `round_argb` from `round` in `src/platform/surface.rs`

In `src/platform/surface.rs`:
1. Add a private helper:
   ```rust
   fn round_argb(&self, rc: &RECT, radius: f32, fill: Option<u32>, border: Option<(u32, f32)>) {
       let Some(path) = self.path_round(rc, radius) else {
           return;
       };
       if let Some(color) = fill {
           let mut brush: *mut GpSolidFill = std::ptr::null_mut();
           if unsafe { GdipCreateSolidFill(color, &mut brush) } == 0 {
               unsafe { GdipFillPath(self.g, brush as *mut GpBrush, path) };
               unsafe { GdipDeleteBrush(brush as *mut GpBrush) };
           }
       }
       if let Some((color, width)) = border {
           let mut pen = std::ptr::null_mut();
           if unsafe { GdipCreatePen1(color, width, UnitPixel, &mut pen) } == 0 {
               unsafe { GdipDrawPath(self.g, pen, path) };
               unsafe { GdipDeletePen(pen) };
           }
       }
       unsafe { GdipDeletePath(path) };
   }
   ```
2. Update `Canvas::round()` to delegate to `self.round_argb(rc, radius, fill.map(argb), border.map(|(c, w)| (argb(c), w)))`.
3. Update `Canvas::shadow()` (`line 213`) to call `self.round_argb(&outer, radius + grow as f32, Some(shade), None)` so the `fade()` alpha channel is preserved!
4. Guard `alpha / layers as u32`: if `alpha == 0 || spread <= 0`, return early; ensure `(alpha / layers as u32).max(1)` when `alpha > 0` so small alphas don't round down to 0.

**Verify**: `cargo check --lib` → exit 0, zero warnings.

### Step 2: Give `indicator.rs` a proper shadow margin so the pill shadow is not clipped

In `src/platform/indicator.rs`:
1. Inspect lines 55–75 and 220–285 of `src/platform/indicator.rs` to find `WIDTH`, `HEIGHT`, `SHADOW` (if any), window creation size, `place()`, and `draw()`.
2. Add `const SHADOW: i32 = 8;` (DIPs, matching `spread = 5` plus vertical offset `spread / 3` ≈ 2 DIPs).
3. Size the indicator window to `WIN_W = WIDTH + SHADOW * 2`, `WIN_H = HEIGHT + SHADOW * 2` (in `CreateWindowExW` and `place()`), and offset `rect(dpi, l, t, r, b)` by `SHADOW` (just like `home.rs:375` does!).
4. Check `draw()` (`src/platform/indicator.rs:409-475`) so every coordinate (`pill`, `bars`, `text`, underline progress bar) uses the `SHADOW`-offset `rect()` or `px(SHADOW + ..., dpi)` consistently so nothing shifts off-center inside the pill.

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 3: Add a GDI+ pixel test proving `Canvas::shadow` produces translucent (non-255) alpha

In `src/platform/surface.rs` under `#[cfg(test)] mod tests`:
1. Add `#[ignore = "needs a desktop GDI+ session; run with --ignored"]` test `shadow_is_translucent_not_opaque_black`:
   - Create `Canvas::new(100, 80)`, `clear()`.
   - Draw `canvas.shadow(&RECT { left: 20, top: 20, right: 80, bottom: 60 }, 10.0, 12, 120)`.
   - Inspect alpha bytes (`p[3]`) in the shadow halo outside the card (e.g., row `y = 14`, `x = 50`):
     - Assert `alpha > 0` (shadow was drawn) AND `alpha < 200` (translucent, NOT `255` opaque black!).
   - Inspect a corner pixel far outside the shadow (`x = 0, y = 0`): assert `alpha == 0`.

**Verify**: `cargo test --release --lib surface::tests -- --ignored` → exit 0, all surface tests pass.

## Test plan

- `surface::tests::shadow_is_translucent_not_opaque_black` (`#[ignore]`, Windows GDI+): directly pins the fix so `shadow()` cannot regress to `0xFF` alpha.
- Full unit suite: `cargo test --release --lib` → exit 0.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib` exits 0
- [ ] `cargo test --release --lib surface::tests -- --ignored` exits 0
- [ ] `Canvas::shadow` calls `round_argb` directly (never `round` / `argb` on `shade`)
- [ ] `indicator.rs` window bounds include `SHADOW * 2` margin around `pill`
- [ ] Only `src/platform/surface.rs`, `src/platform/indicator.rs`, and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- Any coordinate in `indicator.rs::draw` is computed relative to `client.right`/`client.bottom` instead of `WIDTH`/`HEIGHT` and would be misaligned by adding `SHADOW` (inspect all of `indicator.rs:391-478` before editing).
- `shadow_is_translucent_not_opaque_black` sees `alpha == 0` or `alpha == 255` in the halo.

## Maintenance notes

- Keep the distinction explicit in `surface.rs`: public `round()`/`circle()`/`text()` accept Win32 `COLORREF` (`0x00BBGGRR`, opaque), while internal `round_argb()` accepts GDI+ `ARGB` (`0xAARRGGBB`, with alpha).
- Fixing `shadow()`'s alpha also improves click-through behavior around `home.rs`'s transparent outer shadow region on `WS_EX_LAYERED` windows.
