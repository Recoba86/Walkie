# Plan 017: Fix resampler `[-1, 1]` clamp, zero-alloc frame-aligned audio callback, multi-pack `"en"` selection, `Streamed::display` join flag, and WAV/`sysinfo` bounds

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, verify Plans 003, 007, and 013 are applied
> and read `src/resample.rs:185-215`, `src/capture.rs:275-282,374-412`,
> `src/ring.rs:40-125`, `src/langs.rs:123-129`, `src/ptt.rs:300-322`,
> `src/engine.rs:254-298`, `src/wav.rs:34-56,110-140`, and `src/sysinfo.rs:51-76`
> to confirm they match before editing; on an unexpected mismatch, treat it as
> a STOP condition.

## Status

- **Priority**: P2
- **Effort**: M
- **Risk**: LOW
- **Depends on**: `plans/003-decouple-asr-and-vad-paths.md`, `plans/007-fix-winhttp-proxy-truncation-and-pack-validation.md`, `plans/013-fix-capture-timeout-hang-and-device-lost.md`
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

This plan closes the remaining core audio, ASR, and utility correctness bugs across the shared library:
1. **Sinc overshoot breaks `[-1, 1]` audio contract**: `To16k::step()` (`src/resample.rs:186-214`) forwards `rubato::SincFixedIn` output directly without clamping, even though a 128-tap sinc filter overshoots `[-1, 1]` on sharp edges/clipped speech — breaking the `[-1, 1]` engine contract and causing live-vs-WAV divergence in `walkie-phase1 --loopback-test`.
2. **Real-time audio callback heap allocation & multi-channel overrun corruption**: `on_data` (`src/capture.rs:385-398`) calls `scratch.extend(...)` which heap-allocates on the WASAPI callback whenever `data.len() > 8192`; and because `Ring::new` rounds capacity to a power of two (`2^k`), an overrun on a 3-, 5-, or 6-channel device writes a partial frame (`space % channels != 0`), permanently misaligning channels in `downmix()`. Also `Ring::new` panics on `next_power_of_two()` overflow and `Producer::write`/`Consumer::read` take `&self` instead of `&mut self`.
3. **Redundant 2× decode and broken English auto-switch for multi-pack `"en"`**: `"en"` is in four packs (`en-fa`, `en-ru-uk`, `en-es-it-pt`, `en-km`), yet `langs::pack_for("en")` always returns `en-fa.tzf`. Speaking English after Russian/Spanish/Khmer unnecessarily triggers a full second `decode_whole()` pass with `en-fa.tzf`, and if `en-fa.tzf` isn't installed, auto-switching to English fails completely.
4. **`Streamed::display()` drops partial `join` flag**: `Event::Partial` discards the first word's `join` flag and `display()` unconditionally inserts `' '`, showing spurious spaces before punctuation (`،`, `؟`, `.`) and CJK characters in the live preview.
5. **WAV / `sysinfo` / CLI edge bugs**: `wav.rs:41` checks `body + 26 <= bytes.len()` instead of `size >= 40 && body + 40 <= bytes.len()` for `0xFFFE` (allowing over-read into the next chunk); `write_f32_wav` lacks checked arithmetic; `sysinfo.rs:60` passes a 1-byte-aligned `Vec<u8>` to `GetLogicalProcessorInformationEx` without checked `off += size`.

## Current state

- `src/resample.rs:202-212`: emits `&self.out[..produced]` without clamping `[-1.0, 1.0]` or checking finiteness.
- `src/capture.rs:385-398`: `let mut scratch: Vec<f32> = Vec::with_capacity(8192);` + `scratch.clear(); scratch.extend(...); producer.write(&scratch);`.
- `src/ring.rs:42,67,113`: `let cap = capacity_samples.max(2).next_power_of_two();`, `pub fn write(&self, ...)`, `pub fn read(&self, ...)`.
- `src/ptt.rs:305-312`: checks `pack.file != pack_used && pools.installed(pack.file)` using `langs::pack_for(&found)`.
- `src/engine.rs:267-297`: `Streamed::absorb` drops `open`/`tail`'s first word `join` flag; `display()` always pushes `' '` between `self.text()` and `self.partial`.
- `src/wav.rs:41-42`: `if tag == 0xFFFE && body + 26 <= bytes.len() { tag = le16(body + 24); }`.
- `src/sysinfo.rs:60-74`: `let mut buf = vec![0u8; len as usize];` + unchecked `off += size`.

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| Unit tests | `cargo test --release --lib` | exit 0 |

## Scope

**In scope** (the only files you should modify):
- `src/resample.rs`
- `src/ring.rs`
- `src/capture.rs`
- `src/langs.rs`
- `src/ptt.rs`
- `src/engine.rs`
- `src/wav.rs`
- `src/sysinfo.rs`

**Out of scope** (do NOT touch):
- `src/main.rs` and `src/bin/walkie-phase1.rs` — Phase 0/1 CLI spike binaries (separate cleanup).
- `src/resample.rs` delay/tail-flush policy — documented decided tradeoff in `PHASE1-PLAN.md:589-600`, keep sample alignment identical!

## Steps

### Step 1: Clamp resampler output to `[-1.0, 1.0]` in `src/resample.rs`

In `src/resample.rs:186-214`:
1. In `To16k::step()`, clamp `self.out[..produced.min(self.out.len())]` in-place using `clean()` (replace non-finite with `0.0`, clamp to `-1.0..=1.0`) right before slicing `frames` and calling `sink(frames)`.
2. Check existing test `a_step_stays_aligned_and_the_tail_is_flushed` (`src/resample.rs:259-288`): it may assert `last > 0.99` (check if it asserts `1.0000093` or an approximate range — do NOT loosen alignment checks, only confirm `1.0` satisfies the assertion!).

**Verify**: `cargo test --release --lib resample::tests` → exit 0.

### Step 2: Eliminate callback heap allocation and preserve frame alignment in `src/ring.rs` and `src/capture.rs`

1. In `src/ring.rs`:
   - Use `capacity_samples.max(2).checked_next_power_of_two().unwrap_or(1 << (usize::BITS - 1))` (or saturate cleanly) in `Ring::new`.
   - Add `pub fn write_frames_iter<I: ExactSizeIterator<Item = f32>>(&mut self, samples: I, frame_stride: usize) -> usize`:
     - Computes `space`, rounds usable count down to `(samples.len().min(space) / frame_stride) * frame_stride` (when `frame_stride > 1`), writes directly into `self.shared.buf` with **zero** scratch buffer allocation, and counts dropped samples accurately!
   - Change `Producer::write(&mut self, ...)` and `Consumer::read(&mut self, ...)` to `&mut self` (check callers in `capture.rs`, `ptt.rs`, `walkie-phase1.rs`, `ring.rs` tests — all already own `Producer`/`Consumer` exclusively or mark `mut`).
2. In `src/capture.rs`:
   - In `make()`, remove `let mut scratch: Vec<f32> = Vec::with_capacity(8192);` and write directly via `producer.write_frames_iter(data.iter().map(|s| s.to_f32()), channels)` — zero heap allocation on the WASAPI audio thread regardless of callback buffer size, and guaranteed whole-frame writes on 3/5/6-channel devices!

**Verify**: `cargo test --release --lib ring::tests` → exit 0.

### Step 3: Fix multi-pack `"en"` selection in `src/langs.rs` / `src/ptt.rs` and `partial_join` in `src/engine.rs`

1. In `src/langs.rs`:
   - Add a helper on `Pools`:
     ```rust
     /// Pick the best installed pack that writes `lang`, preferring `current`
     /// when it already supports `lang` so bilingual holds avoid redundant decodes.
     pub fn pack_for_installed(&self, lang: &str, current: &str) -> Option<&'static Pack> {
         let matches_lang = |p: &&Pack| {
             p.langs.iter().any(|l| l.eq_ignore_ascii_case(lang) || base(l).eq_ignore_ascii_case(base(lang)))
         };
         if let Some(cur) = pack(current)
             && matches_lang(&cur)
             && self.installed(cur.file)
         {
             return Some(cur);
         }
         PACKS.iter().find(|p| matches_lang(p) && self.installed(p.file))
     }
     ```
2. In `src/ptt.rs:129-162,305-320`:
   - Update `decode_whole` to accept `pack: &'static Pack` directly (instead of re-calling `langs::pack_for(lang)`).
   - In `ptt::record`, use `pools.pack_for_installed(&found, &pack_used)` so if `pack_used` (e.g. `en-es-it-pt.tzf`) already supports `"en"`, `pack.file == pack_used` and no redundant second decode runs; and if `en-fa.tzf` is absent, another installed English pack is found!
3. In `src/engine.rs:254-298`:
   - Add `partial_join: bool` to `Streamed` (default `false`, cleared in `reset()` and `Event::Commit`).
   - In `Event::Partial { open, tail }`, record `self.partial_join = open.first().or_else(|| tail.first()).is_some_and(|w| w.join);`.
   - In `Streamed::display()`, only push `' '` if `!s.is_empty() && !self.partial_join`.

**Verify**: `cargo check --all-targets` → exit 0, zero warnings.

### Step 4: Harden `src/wav.rs` and `src/sysinfo.rs`

1. In `src/wav.rs`:
   - Line 41: change `if tag == 0xFFFE && body + 26 <= bytes.len()` to `if tag == 0xFFFE && size >= 40 && body + 40 <= bytes.len()`.
   - Move the `rate != SR as u32 || channels != 1` validation **above** sample decoding (lines 55–92) and pre-allocate `raw.len() / (bits as usize / 8).max(1)`.
   - In `write_f32_wav`, use `checked_mul`/`checked_add` and `u32::try_from` instead of raw `as u32` truncation.
2. In `src/sysinfo.rs:53-76`:
   - Allocate `let words = (len as usize).div_ceil(std::mem::size_of::<u64>()); let mut buf = vec![0u64; words];` so the buffer is 8-byte aligned for `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX`.
   - Clamp `let used = (len as usize).min(buf.len() * 8);`, inspect bytes via `std::slice::from_raw_parts(buf.as_ptr() as *const u8, used)`, and advance `off = match off.checked_add(size) { Some(next) => next, None => break };`.

**Verify**: `cargo build --release && cargo test --release --lib` → exit 0, zero warnings.

### Step 5: Add targeted unit tests

1. `resample::tests::output_never_exceeds_unit_range_on_full_scale_step`: feed a full-scale `-1.0` to `+1.0` square wave at 48 kHz and 44.1 kHz through `To16k` and assert every emitted sample satisfies `s.is_finite() && (-1.0..=1.0).contains(&s)`.
2. `ring::tests::write_frames_iter_keeps_three_channel_frames_aligned_on_overrun`: create `Ring::new(8)` (cap 8, not divisible by 3), write 4 frames (12 samples, `frame_stride = 3`), assert exactly 6 samples (2 whole frames) were written and 6 dropped (NOT 8!).
3. `langs::tests::pack_for_installed_prefers_current_pack_for_shared_language`: with `en-es-it-pt.tzf` and `en-fa.tzf` installed and `current = "en-es-it-pt.tzf"`, assert `pack_for_installed("en", "en-es-it-pt.tzf")` returns `en-es-it-pt.tzf`; with only `en-ru-uk.tzf` installed and `current = "zh.tzf"`, assert `pack_for_installed("en", "zh.tzf")` returns `en-ru-uk.tzf`.
4. `wav::tests::rejects_truncated_extensible_fmt_chunk`: craft a minimal WAV with `fmt ` size `16` and tag `0xFFFE` followed by a `data` chunk and assert it does NOT read `data` bytes as the sub-format tag.

**Verify**: `cargo test --release --lib` → exit 0, all new and existing tests pass.

## Test plan

- `resample::tests::output_never_exceeds_unit_range_on_full_scale_step`
- `ring::tests::write_frames_iter_keeps_three_channel_frames_aligned_on_overrun`
- `langs::tests::pack_for_installed_prefers_current_pack_for_shared_language`
- `wav::tests::rejects_truncated_extensible_fmt_chunk`
- Full build & suite: `cargo build --release && cargo test --release --lib` → exit 0.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib` exits 0 with all 4 new tests passing
- [ ] `To16k::step()` clamps output to `[-1.0, 1.0]`
- [ ] `capture::make` has zero `Vec` scratch allocation inside `on_data`
- [ ] `ptt::record` uses `pools.pack_for_installed(...)`
- [ ] `Streamed::display()` honors `partial_join`
- [ ] Only the 8 in-scope files and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- Changing `Producer::write` / `Consumer::read` to `&mut self` breaks a caller outside the 8 in-scope files (check `src/bin/walkie-phase1.rs` — if it only needs `let mut consumer` on one line, report or keep `write(&self)` and only make `write_frames_iter(&mut self)` if you want zero outside-scope edits).
- Any existing `resample::tests` assertion fails after clamping to `[-1.0, 1.0]`.

## Maintenance notes

- Clamping in `To16k::step()` guarantees the `[-1.0, 1.0]` contract holds identically for live `Session` input and tapped WAV playback.
- `Streamed` is pure Rust and testable without loading an ASR model once helper constructors or `tinyasr::Word` fixtures are used.
