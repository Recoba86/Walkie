# Plan 002: Fix use-after-free in `Picture::from_bgra` by owning the pixel buffer

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, read `src/platform/surface.rs:441-469` and
> `src/platform/home.rs:490-497` and confirm they match the "Current state"
> excerpts below; on any mismatch, treat it as a STOP condition.

## Status

- **Priority**: P1
- **Effort**: S
- **Risk**: LOW
- **Depends on**: none
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

`GdipCreateBitmapFromScan0` does **not** copy the pixel buffer passed in `scan0`; per Microsoft GDI+ documentation, the caller must keep that buffer alive and at a stable memory address for the entire lifetime of the `GpBitmap`. Today `Picture::from_bgra` accepts a borrowed `&[u8]` and drops it after returning, and its sole caller in `src/platform/home.rs:493-495` passes a temporary `Vec<u8>` returned by `image.scaled_bgra(...)`. Every repaint of the Home window reads freed heap memory (immediate Use-After-Free UB), corrupting the header logo or crashing `Walkie.exe` with an access violation.

## Current state

- `src/platform/surface.rs` — GDI+ wrapper defining `Picture` (`lines 441-468`).
- `src/platform/home.rs` — constructs the Home window header logo (`lines 492-495`) and draws it on every paint (`lines 837-839`).

Current code (`src/platform/surface.rs:441-468`):

```rust
/// A decoded picture, ready to draw. The bytes come from `png`.
pub struct Picture {
    raw: *mut GpBitmap,
}

impl Picture {
    /// `bgra` is premultiplied, `size` × `size`, top-down: the form both the
    /// layered window and GDI+ read without a conversion.
    pub fn from_bgra(bgra: &[u8], size: i32) -> Option<Picture> {
        if !started() || size <= 0 || bgra.len() < (size * size * 4) as usize {
            return None;
        }
        let mut raw: *mut GpBitmap = std::ptr::null_mut();
        let status = unsafe {
            GdipCreateBitmapFromScan0(size, size, size * 4, PREMULTIPLIED, bgra.as_ptr(), &mut raw)
        };
        if status != 0 || raw.is_null() {
            return None;
        }
        Some(Picture { raw })
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe { GdipDisposeImage(self.raw as *mut GpImage) };
    }
}
```

Current caller (`src/platform/home.rs:492-495`):

```rust
    let logo_size = px(36, dpi);
    let logo = png::idle().and_then(|image| {
        Picture::from_bgra(&image.scaled_bgra(logo_size as usize), logo_size)
    });
```

Repo conventions:
- Rust drops struct fields *after* `Drop::drop(&mut self)` finishes. Storing `Box<[u8]>` on `Picture` keeps its heap allocation at a fixed address even if `Picture` itself is moved into `Model`, and guarantees `GdipDisposeImage(self.raw)` runs before the pixel buffer is freed.

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| Unit tests | `cargo test --release --lib` | exit 0, all non-ignored tests pass |
| GDI+ surface test | `cargo test --release --lib surface::tests -- --ignored` | exit 0, all surface tests pass |

## Scope

**In scope** (the only files you should modify):
- `src/platform/surface.rs`
- `src/platform/home.rs`

**Out of scope** (do NOT touch):
- `Canvas::shadow` in `src/platform/surface.rs` — handled in Plan 010.
- `home.rs` `WM_CLOSE`, `zones()`, or `BeginPaint` — handled in Plans 011 and 015.
- `src/platform/png.rs` — `scaled_bgra` already returns an owned `Vec<u8>`.

## Steps

### Step 1: Make `Picture` own its heap-pinned pixel buffer and validate dimensions safely

In `src/platform/surface.rs`:
1. Update `Picture` to own `_pixels: Box<[u8]>` alongside `raw: *mut GpBitmap`:
   ```rust
   /// A decoded picture, ready to draw. The bytes come from `png`.
   ///
   /// `GdipCreateBitmapFromScan0` retains a raw pointer into `_pixels` without
   /// copying it, so `_pixels` is boxed (stable heap address across moves of
   /// `Picture`) and declared as a field so Rust drops it *after* `Drop::drop`
   /// calls `GdipDisposeImage`.
   pub struct Picture {
       raw: *mut GpBitmap,
       _pixels: Box<[u8]>,
   }
   ```
2. Change `Picture::from_bgra` signature to accept `bgra: Vec<u8>` (owned):
   ```rust
   pub fn from_bgra(bgra: Vec<u8>, size: i32) -> Option<Picture> {
       if !started() || size <= 0 {
           return None;
       }
       let stride = size.checked_mul(4)?;
       let needed = (size as usize).checked_mul(stride as usize)?;
       if bgra.len() < needed {
           return None;
       }
       let pixels = bgra.into_boxed_slice();
       let mut raw: *mut GpBitmap = std::ptr::null_mut();
       // SAFETY: `pixels` is heap-allocated, at least `needed` bytes long, and
       // remains alive at the same address until after `GdipDisposeImage` runs
       // in `Picture::drop`.
       let status = unsafe {
           GdipCreateBitmapFromScan0(size, size, stride, PREMULTIPLIED, pixels.as_ptr(), &mut raw)
       };
       if status != 0 || raw.is_null() {
           return None;
       }
       Some(Picture { raw, _pixels: pixels })
   }
   ```

**Verify**: `rg -n "Picture::from_bgra" src/` → shows only `src/platform/surface.rs` and `src/platform/home.rs:494`.

### Step 2: Update the caller in `src/platform/home.rs`

In `src/platform/home.rs:493-495`, pass the owned `Vec<u8>` directly (remove `&`):

```rust
    let logo_size = px(36, dpi);
    let logo = png::idle().and_then(|image| {
        Picture::from_bgra(image.scaled_bgra(logo_size as usize), logo_size)
    });
```

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 3: Add a GDI+ test verifying `Picture` draws valid pixels after moving and heap reuse

In `src/platform/surface.rs` under `#[cfg(test)] mod tests`:
1. Model a new `#[ignore = "needs a desktop GDI+ session; run with --ignored"]` test `a_picture_keeps_its_pixels_alive_across_moves` after `a_canvas_draws_visible_pixels_and_text` (`src/platform/surface.rs:479-507`):
   - Create a 16×16 premultiplied BGRA `Vec<u8>` filled with solid orange (`[0x2F, 0x7A, 0xFF, 0xFF]`), pass it to `Picture::from_bgra(buf, 16).expect("picture")`.
   - Move `Picture` into a `Box` (or helper function return), allocate and drop several temporary `Vec<u8>` buffers of the same size (1024 bytes) filled with `0x00` to catch any UAF immediately.
   - Draw the `Picture` onto a cleared `Canvas::new(16, 16)` with `canvas.image(&pic, &RECT { left: 0, top: 0, right: 16, bottom: 16 })`.
   - Assert every pixel in `canvas.bits` has alpha `255` and blue/green/red matching `[0x2F, 0x7A, 0xFF]`.
2. Add a non-ignored unit test `picture_rejects_invalid_size_or_short_buffer` checking `Picture::from_bgra(vec![], 0).is_none()`, `Picture::from_bgra(vec![0; 16], -1).is_none()`, `Picture::from_bgra(vec![0; 4], 4).is_none()`, and `Picture::from_bgra(vec![], i32::MAX).is_none()`.

**Verify**: `cargo test --release --lib surface::tests` → exit 0; `cargo test --release --lib surface::tests -- --ignored` → exit 0, both ignored tests pass.

## Test plan

- `surface::tests::picture_rejects_invalid_size_or_short_buffer` (non-ignored): verifies checked multiplication and bounds rejection.
- `surface::tests::a_picture_keeps_its_pixels_alive_across_moves` (`#[ignore]`, Windows GDI+): verifies `Picture` owns its pixel memory across moves and heap churn and draws exact BGRA pixels.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib` exits 0
- [ ] `cargo test --release --lib surface::tests -- --ignored` exits 0
- [ ] `rg "from_bgra\(&" src/` returns zero matches
- [ ] `Picture` struct in `src/platform/surface.rs` contains `_pixels: Box<[u8]>` (or `Vec<u8>`)
- [ ] Only `src/platform/surface.rs`, `src/platform/home.rs`, and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- `Picture::from_bgra` has additional callers outside `src/platform/home.rs`.
- `src/platform/surface.rs:441-468` or `src/platform/home.rs:492-495` do not match the "Current state" excerpts.
- `a_picture_keeps_its_pixels_alive_across_moves` fails pixel comparison.

## Maintenance notes

- Never expose `&mut [u8]` to `_pixels` while `self.raw` is alive, and never reorder disposal so `_pixels` is dropped before `GdipDisposeImage(self.raw)` runs.
- `Canvas` (`src/platform/surface.rs:84-93`) uses a similar `GdipCreateBitmapFromScan0` pointer into its `CreateDIBSection` buffer (`bits`), which is safe because `Canvas::drop` deletes `g` and `bitmap` *before* calling `DeleteObject(self.dib)`. Preserve that drop order whenever modifying `Canvas`.
