# Plan 018: Unblock macOS/non-Windows compilation of the shared Walkie core library

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Revision note (2026-12-11)**: Updated after architectural review by GPT-6.2 Sol (High) to add `build.rs` compile-gating, `Cargo.toml` MSRV bump to `1.89`, bundled `tinylid.bin` resolution, and macOS `getrusage` RSS accounting.

## Status

- **Priority**: P1 (prerequisite for macOS port & cross-platform CI tests)
- **Effort**: S
- **Risk**: LOW
- **Depends on**: `plans/016-fix-autostart-background-and-config-edge-cases.md`, `plans/017-fix-audio-contract-clamp-callback-and-language-selection.md`
- **Category**: migration
- **Planned at**: no-git snapshot, 2026-12-11 (rev 2 — post GPT-6.2 Sol High review)

## Why this matters

`src/lib.rs:35-38` intends for the audio/ASR/LID/config/PTT core to compile and run tests on non-Windows hosts, and this is the foundation for building Walkie for macOS ARM64 alongside Windows. Currently non-Windows builds fail for four reasons:
1. `build.rs:16` references `embed_resource::compile(...)` unconditionally even though `Cargo.toml:82-83` declares `embed-resource` under `[target.'cfg(windows)'.build-dependencies]`. A runtime `if CARGO_CFG_TARGET_OS != "windows"` return does NOT prevent name-resolution failure on macOS.
2. `src/app.rs:15` unconditionally imports `crate::platform::hotkey::Ptt` (`#[cfg(windows)]`-only).
3. `src/sysinfo.rs:20-35` unconditionally links `psapi` and Win32 APIs without `#[cfg(windows)]`.
4. `src/config.rs` and `src/langs.rs` only resolve Windows `%APPDATA%\Walkie` instead of `~/Library/Application Support/Walkie` on macOS, and `Cargo.toml:11` declares `rust-version = "1.87"` even though `src/ptt.rs:305` uses `let` chains (1.88) and pinned `tinyasr` uses AVX-512 target features stabilized in 1.89.

## Scope

**In scope**:
- `build.rs`
- `Cargo.toml` (`rust-version = "1.89"`, `libc` for macOS sysinfo/flock)
- `src/app.rs` & `src/platform/hotkey.rs` (move `Ptt` to `app.rs`, re-export from `hotkey.rs`)
- `src/sysinfo.rs`
- `src/config.rs`
- `src/langs.rs` (shared app-data dir + bundled `tinylid.bin` lookup alongside `user_dir`)

## Steps

### Step 1: Compile-gate `build.rs` and align `rust-version`
1. In `build.rs`, wrap the `embed_resource::compile(...)` call in `#[cfg(windows)]` (since `build.rs` runs on the host and `embed-resource` is under `[target.'cfg(windows)'.build-dependencies]`), checking `.manifest_required().expect(...)` when `CARGO_CFG_TARGET_OS == "windows"`.
2. In `Cargo.toml`, update `rust-version = "1.89"` and add `[target.'cfg(target_os = "macos")'.dependencies]` with `libc = "0.2"`.

### Step 2: Make `src/app.rs` and `src/sysinfo.rs` cross-platform
1. Define `pub enum Ptt { Down, Up }` in `src/app.rs` and `pub use crate::app::Ptt;` in Windows `hotkey.rs`.
2. Gate Win32 code in `src/sysinfo.rs` behind `#[cfg(windows)]`.
3. Add `#[cfg(target_os = "macos")]` implementation in `src/sysinfo.rs` using `sysctlbyname("hw.physicalcpu")` for `physical_cores()` (falling back to `available_parallelism()`) and `getrusage(RUSAGE_SELF)` (`ru_maxrss` — note on macOS `ru_maxrss` is already in **bytes**, unlike Linux KB!) for `peak_working_set_bytes()`.
4. Add `#[cfg(not(any(windows, target_os = "macos")))]` fallback returning `0` / `available_parallelism()`.

### Step 3: Cross-platform app-data directory and bundled `tinylid.bin` resolution
1. Add `pub fn data_dir() -> PathBuf` in `src/config.rs` (preserving Windows `%APPDATA%\Walkie` + exe-parent fallback + `TinyPTT` migration; using `$HOME/Library/Application Support/Walkie` on macOS).
2. Use `config::data_dir().join("models")` in `src/langs.rs:dir()`.
3. Resolve `tinylid.bin` in `Pools` across both `user_dir` and `bundled_dir` (`pools.detector_path()`), so offline bundled releases on both Windows and macOS find `tinylid.bin` without a network download.
4. Default chord in `Config::default()`: `"ctrl+alt+d"` on Windows, `"ctrl+opt+d"` on macOS (always configurable, and confirmed/customizable on first launch in Plan 019).

## Done criteria
- [ ] `cargo check --target x86_64-pc-windows-msvc --all-targets` exits 0 with zero warnings
- [ ] `cargo check --lib` exits 0 with zero warnings on `aarch64-apple-darwin`
- [ ] `cargo test --lib` exits 0 on `aarch64-apple-darwin`
- [ ] `sysinfo::physical_cores()` returns `> 0` on macOS ARM64
- [ ] `walkie-phase0` and `walkie-phase1` compile on macOS ARM64 and `walkie-phase1 devices` enumerates CoreAudio input devices
