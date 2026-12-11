# Plan 013: Detach timed-out open thread in `capture::start` and wire `DeviceLost` end-to-end

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, read `src/capture.rs:118-245,377-412` and
> `src/ring.rs:58-105` and confirm they match the "Current state" excerpts
> below; on any mismatch, treat it as a STOP condition.

## Status

- **Priority**: P2
- **Effort**: S
- **Risk**: LOW
- **Depends on**: none
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

Two concrete failure-handling bugs in the audio capture layer can freeze Walkie or silently hang recordings:
1. In `src/capture.rs:145-158`, when `rx.recv_timeout(OPEN_TIMEOUT)` times out (10 s) because a WASAPI driver or Bluetooth headset hangs during open, line 153 unconditionally calls `let _ = handle.join()` on the caller's thread — completely defeating the 10-second timeout and freezing the entire Walkie main loop (leaving the indicator pill and active tray icon stuck until killed). It also conflates `RecvTimeoutError::Disconnected` (thread panic) with timeout.
2. In `src/capture.rs:387-394`, `on_error` records the error in `error_stats` but never sets `stop` or closes the output ring, and `ring::Producer` has no `Drop` implementation (`src/ring.rs:58-105`). Consequently, `End::DeviceLost` (`src/ptt.rs:252-256`) is dead/unreachable while the chord is held: unplugging a USB microphone or losing a Bluetooth headset mid-hold leaves Walkie silently recording silence until the user releases or the 180 s cap expires.

## Current state

- `src/capture.rs:145-160`:
  ```rust
    match rx.recv_timeout(OPEN_TIMEOUT) {
        Ok(Ok((info, consumer))) => Ok((Capture { info, stop, handle: Some(handle) }, consumer)),
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => {
            stop.store(true, Ordering::Relaxed);
            let _ = handle.join();
            Err(format!(
                "the input device did not open within {} s — another application may be holding it",
                OPEN_TIMEOUT.as_secs()
            ))
        }
    }
  ```
- `src/capture.rs:387-394`:
  ```rust
    let on_error = move |e: cpal::StreamError| {
        error_stats.errors.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut slot) = error_stats.error.lock() {
            if slot.is_none() {
                *slot = Some(e.to_string());
            }
        }
    };
  ```
- `src/ring.rs:58-105`: `pub struct Producer { shared: Arc<Shared> }` has `pub fn close(&self)` (`line 90`) but no `impl Drop for Producer`.

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| `ring` tests | `cargo test --release --lib ring::tests` | exit 0 |
| Full unit suite | `cargo test --release --lib` | exit 0 |

## Scope

**In scope** (the only files you should modify):
- `src/capture.rs`
- `src/ring.rs`

**Out of scope** (do NOT touch):
- Real-time callback allocation & frame-aligned ring writes in `capture.rs`/`ring.rs` — handled in Plan 017.
- `src/ptt.rs` — already polls `consumer.is_closed() && consumer.available() == 0` to report `End::DeviceLost` (`src/ptt.rs:252-256`).

## Steps

### Step 1: Implement `Drop` for `ring::Producer` so the ring always closes on early error or panic

In `src/ring.rs`:
1. Add:
   ```rust
   impl Drop for Producer {
       fn drop(&mut self) {
           self.close();
       }
   }
   ```
   (Verify `Producer` is NOT `Clone` — confirmed in `src/ring.rs:58-60` — so dropping `Producer` always means no more writes can ever occur.)

**Verify**: `cargo test --release --lib ring::tests` → exit 0.

### Step 2: Detach timed-out open thread in `capture::start` and distinguish disconnect from timeout

In `src/capture.rs:145-160`:
1. Match `mpsc::RecvTimeoutError::Timeout` and `mpsc::RecvTimeoutError::Disconnected` explicitly:
   ```rust
   Err(mpsc::RecvTimeoutError::Timeout) => {
       stop.store(true, Ordering::Release);
       // Do NOT join `handle`: if WASAPI is hung inside `open()`, joining
       // here would defeat OPEN_TIMEOUT and freeze the caller forever.
       // Dropping `rx` causes `tx.send` to fail if `open()` ever unblocks,
       // so the thread will drop its stream and exit on its own.
       drop(handle);
       Err(format!(
           "the input device did not open within {} s — another application may be holding it",
           OPEN_TIMEOUT.as_secs()
       ))
   }
   Err(mpsc::RecvTimeoutError::Disconnected) => {
       let _ = handle.join();
       Err(String::from("the audio capture thread exited unexpectedly while opening the device"))
   }
   ```
2. Upgrade `stop` atomic orderings in `Capture::stop`, `Capture::drop`, `open`, and `pump` from `Ordering::Relaxed` to `Ordering::Release` (on stores) / `Ordering::Acquire` (on loads) for clean synchronization.

**Verify**: `cargo check --lib` → exit 0, zero warnings.

### Step 3: Trigger `stop` from `on_error` on fatal stream errors so `End::DeviceLost` fires

In `src/capture.rs`:
1. Pass `stop: Arc<AtomicBool>` into `build()` and `make()`.
2. Inside `on_error`:
   ```rust
   let on_error = move |e: cpal::StreamError| {
       error_stats.errors.fetch_add(1, Ordering::Relaxed);
       if let Ok(mut slot) = error_stats.error.lock() {
           if slot.is_none() {
               *slot = Some(e.to_string());
           }
       }
       // Break `pump()` out of its loop so `self.out.close()` runs and
       // `ptt::record` observes `End::DeviceLost` instead of recording silence.
       error_stop.store(true, Ordering::Release);
   };
   ```
   (When `pump()` exits because `error_stop` became `true`, it drops the broken stream, drains any remaining captured samples, flushes the resampler tail, and closes `self.out` — which immediately wakes `ptt::record` into `End::DeviceLost` while preserving all speech captured before the unplug!)

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 4: Add unit test verifying `Producer::drop` closes the ring

In `src/ring.rs` (`mod tests`):
1. Add `dropping_the_producer_closes_the_ring`:
   - Create `(p, c) = Ring::new(4)`.
   - Write `[1.0, 2.0]`, then `drop(p)` without calling `p.close()`.
   - Assert `c.is_closed()` is `true`, and `c.read(&mut out)` still returns the 2 buffered samples cleanly.

**Verify**: `cargo test --release --lib ring::tests` → exit 0, all tests including the new one pass.

## Test plan

- `ring::tests::dropping_the_producer_closes_the_ring`
- Full unit suite: `cargo test --release --lib` → exit 0.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib` exits 0, including `dropping_the_producer_closes_the_ring`
- [ ] `rg "impl Drop for Producer" src/ring.rs` matches
- [ ] `RecvTimeoutError::Timeout` in `src/capture.rs` does NOT call `handle.join()`
- [ ] `on_error` in `src/capture.rs` sets `stop` to `true`
- [ ] Only `src/capture.rs`, `src/ring.rs`, and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- `cpal::StreamError` fires benign non-fatal warnings in normal WASAPI operation that would prematurely abort recordings (note: in `cpal 0.15`, `StreamError` only has `DeviceNotAvailable` and `BackendSpecific`; if you want to be extra conservative, check `matches!(e, cpal::StreamError::DeviceNotAvailable)` vs all errors — both are fatal stream errors in `cpal`'s WASAPI backend, where the stream callback loop exits on error).
- `src/capture.rs` or `src/ring.rs` excerpts do not match.

## Maintenance notes

- Because `Producer::drop` calls `close()`, never implement `Clone` on `Producer` (the ring is strictly SPSC anyway).
- Plan 017 also edits `src/capture.rs` and `src/ring.rs`; execute Plan 013 before Plan 017.
