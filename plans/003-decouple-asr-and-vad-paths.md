# Plan 003: Resolve `silero_vad.onnx` independently of the ASR pack directory in `Pools::get`

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, read `src/engine.rs:34-83`,
> `src/langs.rs:197-282`, and `src/ptt.rs:300-325` and confirm they match the
> "Current state" excerpts below; on any mismatch, treat it as a STOP condition.

## Status

- **Priority**: P1
- **Effort**: S
- **Risk**: LOW
- **Depends on**: none
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

Every language pack downloaded from Walkie's **Languages** tab is saved to `%APPDATA%\Walkie\models` (`Pools.user_dir`), whereas `silero_vad.onnx` only ships in `Pools.bundled_dir` (beside `Walkie.exe`) and is never downloaded or copied to `user_dir`. Today `Pools::get` passes `dir = path.parent()` (`user_dir`) to `engine::load_models(&dir, file, &self.vad)`, which requires both the `.tzf` file and `silero_vad.onnx` to live in the same directory. As a result, **100% of user-downloaded language packs fail to load** — automatic language switching silently discards the error at `src/ptt.rs:310-311`, and starting Walkie with a downloaded pack as `start_pack` fails startup outright.

## Current state

- `src/engine.rs:34-82` — `load_models(dir: &Path, asr_name: &str, vad_name: &str)` joins both `asr_name` and `vad_name` under the same `dir`.
- `src/langs.rs:197-281` — `Pools` stores `user_dir`, `bundled_dir`, and `vad: String`; `Pools::get` calls `engine::load_models(&dir, file, &self.vad)` with `dir = path.parent()`.
- `src/ptt.rs:305-320` — calls `decode_whole(pools, cfg, &history, &found)` inside `&& let Ok(...)`, silently dropping any load failure.

Current code (`src/engine.rs:34-58`):

```rust
pub fn load_models(
    dir: &Path,
    asr_name: &str,
    vad_name: &str,
) -> Result<(Models, LoadStats), String> {
    let asr_path = dir.join(asr_name);
    let vad_path = dir.join(vad_name);

    for p in [&asr_path, &vad_path] {
        if !p.exists() {
            return Err(format!(
                "model file not found: {}\n  \
                 fetch the model files once with:\n  \
                 powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/fetch_models.ps1\n  \
                 (en-fa.tzf is shipped gzipped — it must be decompressed to this path)",
                p.display()
            ));
        }
    }
```

Current code (`src/langs.rs:246-270`):

```rust
    pub fn get(&mut self, file: &str) -> Result<Arc<Models>, String> {
        if let Some(i) = self.loaded.iter().position(|(f, _)| f == file) {
            let entry = self.loaded.remove(i);
            let models = entry.1.clone();
            self.loaded.push(entry);
            return Ok(models);
        }
        let path = self
            .path(file)
            .ok_or_else(|| format!("{file} is not installed"))?;
        let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let (mut models, stats) = engine::load_models(&dir, file, &self.vad)?;
        models.set_threads(self.threads);
```

Current code (`src/ptt.rs:305-320`):

```rust
    if let Some(det) = detector
        && let Some((found, _p)) = det.sure(&history, 0.60)
        && let Some(pack) = langs::pack_for(&found)
        && pack.file != pack_used
        && pools.installed(pack.file)
        && let Ok((again, words2, push_ms2, pack2, lang2, finish2)) =
            decode_whole(pools, cfg, &history, &found)
    {
        text = again;
```

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| `langs` tests | `cargo test --release --lib langs::tests` | exit 0, all non-ignored `langs` tests pass |
| Full unit suite | `cargo test --release --lib` | exit 0, all non-ignored tests pass |

## Scope

**In scope** (the only files you should modify):
- `src/engine.rs`
- `src/langs.rs`
- `src/ptt.rs`

**Out of scope** (do NOT touch):
- `src/main.rs` and `src/bin/walkie-phase1.rs` — keep `engine::load_models(dir, asr_name, vad_name)` intact as a wrapper so existing callers compile unchanged.
- Model download URLs, checksums, WinHTTP, or `pack_for("en")` selection — covered separately in Plans 006, 007, and 017.

## Steps

### Step 1: Add `engine::load_models_at(asr_path: &Path, vad_path: &Path)`

In `src/engine.rs`:
1. Extract the body of `load_models` into a new public function:
   ```rust
   pub fn load_models_at(
       asr_path: &Path,
       vad_path: &Path,
   ) -> Result<(Models, LoadStats), String>
   ```
   performing the exact same existence checks, file reads, `Models::load`, and `LoadStats` construction using `asr_path` and `vad_path`.
2. Keep `load_models(dir: &Path, asr_name: &str, vad_name: &str)` as a 3-line wrapper calling `load_models_at(&dir.join(asr_name), &dir.join(vad_name))`.

**Verify**: `cargo check --all-targets` → exit 0, zero warnings.

### Step 2: Resolve ASR and VAD paths independently in `Pools`

In `src/langs.rs`:
1. Add a helper method on `Pools` (and optionally a `#[cfg(test)]` constructor `Pools::with_dirs(user_dir, bundled_dir, vad, threads)` so unit tests don't depend on `%APPDATA%`):
   ```rust
   /// Where the shared VAD model lives: user folder first, then bundled folder.
   pub fn vad_path(&self) -> Option<PathBuf> {
       self.path(&self.vad)
   }
   ```
   (Verify `self.path(&self.vad)` checks `[&self.user_dir, &self.bundled_dir]`; if `self.vad` is already an absolute path, `Path::join` handles it naturally.)
2. Update `Pools::get(&mut self, file: &str)`:
   - Look up `let asr_path = self.path(file).ok_or_else(|| format!("{file} is not installed"))?;`.
   - Look up `let vad_path = self.vad_path().ok_or_else(|| format!("VAD model {} not found in {} or {}", self.vad, self.user_dir.display(), self.bundled_dir.display()))?;`.
   - Call `let (mut models, stats) = engine::load_models_at(&asr_path, &vad_path)?;`.
3. Update `Pools::vad_installed(&self)` (`src/langs.rs:278-280`) to `self.vad_path().is_some()` so there is one source of truth.

**Verify**: `cargo check --all-targets` → exit 0, zero warnings.

### Step 3: Do not silently swallow `decode_whole` errors in `src/ptt.rs`

In `src/ptt.rs:305-321`:
- When `det.sure(...)` picks an installed pack and `decode_whole(...)` returns `Err(e)`, log the error to `eprintln!("walkie: second-pass decode with {} failed: {e}", pack.file)` (or propagate/record it cleanly; keeping fallback to the first-pass transcript is safer than losing the user's utterance if a second pack is corrupt, while making the failure visible in debug runs and tests).

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 4: Add unit tests for cross-directory ASR + VAD resolution

In `src/langs.rs` under `#[cfg(test)] mod tests`:
1. Add `Pools::with_dirs` under `#[cfg(test)]`.
2. Add test `pools_resolves_user_asr_with_bundled_vad`:
   - Create two temporary directories under `std::env::temp_dir()` (unique name using `std::process::id()`), clean up on exit.
   - Place a dummy `zh.tzf` in `user_dir` and a dummy `silero_vad.onnx` in `bundled_dir` (and **no** `silero_vad.onnx` in `user_dir`).
   - Assert `pools.path("zh.tzf") == Some(user_dir.join("zh.tzf"))`.
   - Assert `pools.vad_path() == Some(bundled_dir.join("silero_vad.onnx"))`.
   - Call `pools.get("zh.tzf")` and assert the error message comes from `tinyasr::Models::load rejected` (confirming BOTH files were found across the two directories and read — **not** `model file not found`).
3. Add test `pools_reports_missing_vad_clearly`:
   - Same setup without `silero_vad.onnx` in either directory; assert `pools.get("zh.tzf")` fails with an error containing `"silero_vad.onnx"`.

**Verify**: `cargo test --release --lib langs::tests` → exit 0, all non-ignored tests including the 2 new tests pass.

## Test plan

- `langs::tests::pools_resolves_user_asr_with_bundled_vad`: proves a downloaded pack in `user_dir` pairs with `silero_vad.onnx` in `bundled_dir` instead of failing with `model file not found`.
- `langs::tests::pools_reports_missing_vad_clearly`: proves missing VAD produces a clear error naming both searched directories.
- Full suite: `cargo test --release --lib` → all pass.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib` exits 0, including both new `langs::tests::pools_*` tests
- [ ] `rg "engine::load_models\(" src/langs.rs` returns zero matches (replaced by `load_models_at`)
- [ ] Only `src/engine.rs`, `src/langs.rs`, `src/ptt.rs`, and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- `src/engine.rs:34-58` or `src/langs.rs:246-270` do not match the "Current state" excerpts.
- `tinyasr::Models::load` behavior differs from accepting raw `&[u8]` slices in `Files { asr, vad }`.
- The temporary-directory test fails due to filesystem permissions.

## Maintenance notes

- If Walkie later supports downloading `silero_vad.onnx` into `user_dir` (for a zero-bundled installer), `Pools::vad_path()` already checks `user_dir` before `bundled_dir` so no further change is needed.
- Plan 017 builds on `Pools` to fix multi-pack `"en"` selection; keep `Pools::path` and `Pools::vad_path` clean and side-effect free.
