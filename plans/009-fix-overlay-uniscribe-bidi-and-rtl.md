# Plan 009: Fix Uniscribe bidi level extraction, RTL base state, `ScriptItemize` sentinel size, and Persian digits in `overlay.rs`

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, read `src/platform/overlay.rs:145-315` and
> `src/platform/overlay.rs:650-720` and confirm they match the "Current state"
> excerpts below; on any mismatch, treat it as a STOP condition.

## Status

- **Priority**: P1
- **Effort**: M
- **Risk**: MED
- **Depends on**: none
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

`src/platform/overlay.rs` uses Uniscribe specifically so Persian and mixed Persian/English live previews appear joined and ordered right-to-left. Currently four bugs break that path:
1. Line 257 extracts bidi levels via `(it.a._bitfield & 0x1F) as u8`, which reads the low 5 bits of `SCRIPT_ANALYSIS.eScript` (an internal Windows script-engine ID) instead of `SCRIPT_STATE.uBidiLevel` (`(it.a.s._bitfield & 0x1F) as u8`). Visual run order therefore depends on arbitrary script-ID parity rather than bidi embedding levels.
2. `ScriptItemize` is called with `psState = null` even for Persian/RTL paragraphs, forcing LTR base embedding level 0, and `ScriptStringAnalyse` omits `SSA_RTL` on RTL runs.
3. `items` is allocated with capacity `cch + 1` while passing `cMaxItems = cch + 1`, violating Microsoft's `ScriptItemize` contract that `pItems` must hold at least `cMaxItems + 1` elements for the terminal sentinel item, and `items.set_len(count as usize)` has no bounds validation (`0 <= count <= capacity`).
4. `is_rtl()` treats the entire `0x0590..=0x08FF` range as strong RTL letters, misclassifying Persian digits (`U+06F0..=U+06F9`), Arabic-Indic digits (`U+0660..=U+0669`), and Arabic/Persian punctuation (`،`, `؟`) as strong RTL characters — contradicting `overlay.rs:662`'s test comment that digits do not decide direction.

## Current state

- `src/platform/overlay.rs:148-163`:
  ```rust
  fn is_rtl(text: &str) -> bool {
      for c in text.chars() {
          let u = c as u32;
          // Hebrew, Arabic, Syriac, Thaana, NKo, and the Arabic presentation forms.
          if (0x0590..=0x08FF).contains(&u) || (0xFB1D..=0xFEFF).contains(&u) {
              return true;
          }
          if c.is_alphabetic() {
              return false;
          }
      }
      false
  }
  ```
- `src/platform/overlay.rs:228-311`:
  ```rust
  fn shape(hdc: HDC, text: &str) -> Line {
      ...
      let mut items: Vec<SCRIPT_ITEM> = Vec::with_capacity((cch + 1) as usize);
      let mut count = 0i32;
      let hr = unsafe {
          ScriptItemize(
              utf16.as_ptr(),
              cch,
              cch + 1,
              std::ptr::null(),
              std::ptr::null(),
              items.as_mut_ptr(),
              &mut count,
          )
      };
      if hr < 0 {
          return refused();
      }
      unsafe { items.set_len(count as usize) };

      let levels: Vec<u8> = items.iter().map(|it| (it.a._bitfield & 0x1F) as u8).collect();
  ```

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| `overlay` tests | `cargo test --release --lib overlay::tests` | exit 0 |
| Full unit suite | `cargo test --release --lib` | exit 0 |

## Scope

**In scope** (the only file you should modify):
- `src/platform/overlay.rs`

**Out of scope** (do NOT touch):
- DPI scaling, `Overlay::show`/`hide` cross-thread move, and `HRGN` leak in `overlay.rs` — handled in Plan 015.
- Migrating `overlay.rs` onto `surface::Canvas` — separate architectural refactor.

## Steps

### Step 1: Inspect `SCRIPT_ANALYSIS` / `SCRIPT_STATE` fields in `windows-sys` and fix `shape()`

In `src/platform/overlay.rs`:
1. Pass `rtl: bool` (the paragraph's base direction from `is_rtl(full_text)`) into `shape(hdc: HDC, text: &str, rtl: bool) -> Line` (update callers in `layout()`).
2. Construct a `SCRIPT_STATE` (imported from `windows_sys::Win32::Globalization`):
   - Zero-initialize `let mut state: SCRIPT_STATE = unsafe { std::mem::zeroed() };`.
   - When `rtl` is `true`, set bit 0 (`uBidiLevel = 1`): `state._bitfield = 1;` (verify field name `_bitfield` in `windows-sys 0.61`'s `SCRIPT_STATE` — `uBidiLevel` is bits 0..5).
3. Fix `ScriptItemize` buffer sizing and bounds safety:
   ```rust
   let max_items = (cch + 1).max(2);
   // Microsoft docs: pItems must hold at least cMaxItems + 1 SCRIPT_ITEMs
   // (the extra element receives the terminal sentinel with iCharPos == cch).
   let mut items: Vec<SCRIPT_ITEM> = Vec::with_capacity((max_items + 1) as usize);
   let mut count = 0i32;
   let hr = unsafe {
       ScriptItemize(
           utf16.as_ptr(),
           cch,
           max_items,
           std::ptr::null(),
           &state,
           items.as_mut_ptr(),
           &mut count,
       )
   };
   if hr < 0 || count <= 0 || (count as usize) > max_items as usize {
       return refused();
   }
   unsafe { items.set_len(count as usize) };
   ```
4. Extract real bidi embedding levels from `SCRIPT_STATE` inside `SCRIPT_ANALYSIS`:
   ```rust
   let levels: Vec<u8> = items.iter().map(|it| (it.a.s._bitfield & 0x1F) as u8).collect();
   ```
   (Verify `it.a.s._bitfield` compiles under `windows-sys 0.61`; `uBidiLevel` is bits 0..5 of `SCRIPT_STATE`.)
5. In `ScriptStringAnalyse` (`src/platform/overlay.rs:280-295`):
   - Import `SSA_RTL` from `windows_sys::Win32::Globalization` (if present; value `0x0000_0040`).
   - Check the run's bidi level `let run_rtl = (levels[v as usize] & 1) == 1;`.
   - Pass `let flags = SSA_GLYPHS | SSA_LINK | SSA_FALLBACK | if run_rtl { SSA_RTL } else { 0 };` and pass `&run_state` (with `uBidiLevel = levels[v as usize] as u16`) as `psState` (`arg 8`) to `ScriptStringAnalyse`.
   - Also guard `start <= end && end <= utf16.len()` before slicing `&utf16[start..end]`.

**Verify**: `cargo check --lib` → exit 0, zero warnings.

### Step 2: Fix `is_rtl()` so Persian/Arabic digits and punctuation do not decide direction

In `src/platform/overlay.rs:148-163`:
- Only return `true` for strong RTL **letters** (`c.is_alphabetic()` inside the RTL blocks, excluding digits/punctuation/marks):
  ```rust
  fn is_rtl(text: &str) -> bool {
      for c in text.chars() {
          if !c.is_alphabetic() {
              continue;
          }
          let u = c as u32;
          // Hebrew, Arabic, Syriac, Thaana, NKo, and Arabic/Hebrew presentation forms.
          if (0x0590..=0x08FF).contains(&u)
              || (0xFB1D..=0xFDFF).contains(&u)
              || (0xFE70..=0xFEFC).contains(&u)
          {
              return true;
          }
          return false;
      }
      false
  }
  ```
  Verify:
  - `'۰'..='۹'` (`U+06F0..=U+06F9`) has `is_alphabetic() == false` → skipped!
  - `'٠'..='٩'` (`U+0660..=U+0669`) has `is_alphabetic() == false` → skipped!
  - `'،'` (`U+060C`), `'؟'` (`U+061F`), `'؛'` (`U+061B`) have `is_alphabetic() == false` → skipped!
  - `'س'` (`U+0633`), `'پ'` (`U+067E`), `'چ'`, `'ژ'`, `'گ'`, `'ی'` all have `is_alphabetic() == true` and are in `0x0590..=0x08FF` → returns `true`!
  - `'A'`, `'a'`, `'你'`, `'Д'` have `is_alphabetic() == true` and are outside RTL ranges → returns `false`!

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 3: Add unit tests for `is_rtl` and Uniscribe bidi ordering

In `src/platform/overlay.rs` (`mod tests`):
1. Extend `is_rtl` tests:
   - `assert!(!is_rtl("۱۲۳ hello"));` (Persian digits before English → LTR)
   - `assert!(is_rtl("۱۲۳ سلام"));` (Persian digits before Persian → RTL)
   - `assert!(!is_rtl("، hello"));` (Persian comma before English → LTR)
   - `assert!(is_rtl("سلام hello دنیا"));` (Persian first → RTL)
   - `assert!(!is_rtl("hello دنیا"));` (English first → LTR)
2. Add a test `uniscribe_orders_mixed_persian_and_english_by_bidi_level` (non-ignored if GDI DC works in `overlay::tests` — check how existing `overlay::tests` creates a memory DC, or mark matching existing tests):
   - Shape `"سلام hello دنیا"` with `rtl = true`: verify `line.width > 0` (Uniscribe did not refuse) and `line.pieces.len() >= 3`.
   - Shape `"hello دنیا world"` with `rtl = false`: verify `line.width > 0` and `line.pieces.len() >= 3`.

**Verify**: `cargo test --release --lib overlay::tests` → exit 0, all tests pass.

## Test plan

- `overlay::tests::is_rtl_ignores_persian_digits_and_punctuation`
- `overlay::tests::uniscribe_orders_mixed_persian_and_english_by_bidi_level`
- All existing `overlay::tests::*` tests remain green.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib overlay::tests` exits 0 with all new tests passing
- [ ] `rg "it\.a\._bitfield" src/platform/overlay.rs` returns zero matches (must use `it.a.s._bitfield`)
- [ ] `ScriptItemize` allocates `max_items + 1` capacity and validates `count` before `set_len`
- [ ] `is_rtl("۱۲۳ hello") == false` and `is_rtl("۱۲۳ سلام") == true`
- [ ] Only `src/platform/overlay.rs` and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- `SCRIPT_ANALYSIS` or `SCRIPT_STATE` field names in `windows-sys 0.61` differ from `it.a.s._bitfield` (inspect the generated `windows-sys` definition before continuing and report if it requires a different layout).
- `ScriptStringAnalyse` refuses RTL runs when `SSA_RTL` + `psState` are passed (if `hr < 0` on a valid Persian string, inspect which flag caused `E_INVALIDARG` and report).

## Maintenance notes

- `overlay.rs` currently calls `layout()` twice per update (once in `measure()` and once in `paint()`); Plan 015 moves `Overlay::show` onto the preview thread, where `shape()` results can also be cached per update.
- If `overlay.rs` is later unified onto `surface::Canvas` (GDI+), do NOT replace Uniscribe with `GdipDrawString` without verifying Persian/mixed bidi shaping parity first.
