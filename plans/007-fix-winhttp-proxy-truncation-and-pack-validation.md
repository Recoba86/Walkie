# Plan 007: Fix WinHTTP system proxy, download truncation check, `.part` cleanup, and pack filename validation

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, verify Plan 006 is applied (or inspect
> `src/langs.rs:285-476`) and confirm it matches the expected structure; on an
> unexpected mismatch, treat it as a STOP condition.

## Status

- **Priority**: P1
- **Effort**: S
- **Risk**: LOW
- **Depends on**: `plans/006-harden-downloads-checksums-and-bounds.md`
- **Category**: bug
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

Four concrete download bugs in `src/langs.rs` break in-app language pack and detector downloads for real Windows users (especially users behind VPNs or system proxies, common for Persian and Chinese speakers):
1. `WinHttpOpen` passes access type `0` (`WINHTTP_ACCESS_TYPE_DEFAULT_PROXY`), which ignores Windows 10/11 system/VPN/PAC proxy settings instead of `WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY` (`4`).
2. `http_get()` never checks whether `body.len() as u64 == total` when `total > 0`, accepting silently truncated downloads if the server closes cleanly early.
3. `download()` never deletes `<name>.part` when `fs::write` or `fs::rename` fails, stranding 30–150 MB temporary files in `%APPDATA%\Walkie\models`.
4. Public `langs::install(file, ...)` and `langs::remove(file)` join `file` directly onto `dir()` and `MODELS_BASE` without validating `pack(file).is_some()`, allowing path traversal (`../`) if called with untrusted strings.

## Current state

- `src/langs.rs:289-343`:
  ```rust
  pub fn install(file: &str, progress: impl FnMut(u64, u64)) -> Result<(), String> {
      let url = format!("{MODELS_BASE}{file}.gz");
      download(&url, &dir(), file, true, progress)
  }
  ...
  fn download(...) -> Result<(), String> {
      ...
      let target = dir.join(name);
      let tmp = dir.join(format!("{name}.part"));
      fs::write(&tmp, &bytes).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
      fs::rename(&tmp, &target).map_err(|e| format!("could not place {}: {e}", target.display()))?;
      Ok(())
  }
  ...
  pub fn remove(file: &str) -> Result<(), String> {
      let path = dir().join(file);
      match fs::remove_file(&path) { ... }
  }
  ```
- `src/langs.rs:378-384,445-475`:
  ```rust
  let session = Handle(unsafe {
      WinHttpOpen(agent.as_ptr(), 0, std::ptr::null(), std::ptr::null(), 0)
  });
  ...
  if body.is_empty() {
      return Err(format!("{url} sent nothing"));
  }
  Ok(body)
  ```

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| `langs` tests | `cargo test --release --lib langs::tests` | exit 0 |
| Full unit suite | `cargo test --release --lib` | exit 0 |

## Scope

**In scope** (the only file you should modify):
- `src/langs.rs`

**Out of scope** (do NOT touch):
- Checksums and size caps — handled in Plan 006.
- Multi-pack `"en"` selection — handled in Plan 017.

## Steps

### Step 1: Switch WinHTTP to `WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY` and verify `Content-Length`

In `src/langs.rs`:
1. Import `WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY` from `windows_sys::Win32::Networking::WinHttp` (value `4`; if the constant is absent in `windows-sys 0.61`, define `const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;` with a doc comment).
2. In `http_get()` (`src/langs.rs:380`), replace `0` with `WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`.
3. Also set reasonable WinHTTP timeouts via `WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 30_000)` so a stalled proxy/network cannot hang the download thread forever (leaving `app.downloading` permanently stuck).
4. After the read loop in `http_get()` (`src/langs.rs:472`), verify:
   ```rust
   if total > 0 && body.len() as u64 != total {
       return Err(format!(
           "{url} ended early (received {} of {total} bytes)",
           body.len()
       ));
   }
   ```
5. Also note `WinHttpQueryHeaders` for `WINHTTP_QUERY_CONTENT_LENGTH`: `WINHTTP_QUERY_FLAG_NUMBER` returns `u32` (sufficient up to 4 GiB, well above our 128 MiB cap), and if `WinHttpQueryHeaders` returns `0` (header absent, e.g. chunked transfer), keep `total = 0` explicitly.

**Verify**: `cargo check --lib` → exit 0, zero warnings.

### Step 2: Clean up `.part` files on failure and validate pack names in `install()` / `remove()`

In `src/langs.rs`:
1. In `install(file: &str, ...)`:
   - Look up `let pack = pack(file).ok_or_else(|| format!("unknown language pack {file:?}"))?;`.
   - Use `pack.file` (the canonical `&'static str` from `PACKS`, never the raw caller string) when constructing the URL and filename.
2. In `remove(file: &str)`:
   - Validate `let pack = pack(file).ok_or_else(|| format!("unknown language pack {file:?}"))?;` and remove `dir().join(pack.file)`.
3. In `download()`:
   - If `fs::write(&tmp, &bytes)` or `fs::rename(&tmp, &target)` returns `Err`, call `let _ = fs::remove_file(&tmp);` before returning the error so no stale `.part` file remains on disk.

**Verify**: `cargo build --release` → exit 0, zero warnings.

### Step 3: Add unit tests for filename validation and `.part` cleanup

In `src/langs.rs` (`mod tests`):
1. Add `install_and_remove_reject_unknown_or_traversal_filenames`:
   - Assert `install("../evil.tzf", |_, _| {}).is_err()`.
   - Assert `remove("../config.json").is_err()`.
   - Assert `remove("nonexistent.tzf").is_err()`.
2. Extract a small helper `write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String>` called by `download()` and test it in a temp dir:
   - Happy path: target file exists with exact bytes and `<name>.part` does not exist.
   - Failure path (e.g., when `target` is an existing directory so `fs::rename` fails): returns `Err` AND `<name>.part` has been cleaned up.

**Verify**: `cargo test --release --lib langs::tests` → exit 0, all new and existing tests pass.

## Test plan

- `langs::tests::install_and_remove_reject_unknown_or_traversal_filenames`
- `langs::tests::write_atomic_replaces_cleanly_and_cleans_part_on_error`
- Full suite: `cargo test --release --lib` → exit 0.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib` exits 0 with both new tests passing
- [ ] `rg "WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY" src/langs.rs` matches `WinHttpOpen`
- [ ] `rg "remove_file\(&tmp\)" src/langs.rs` matches error cleanup in atomic write
- [ ] `langs::install` and `langs::remove` both validate against `pack(file)` before touching disk or network
- [ ] Only `src/langs.rs` and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- `WinHttpSetTimeouts` is not exported under the current `windows-sys` `Win32_Networking_WinHttp` feature.
- Any caller in `src/` calls `langs::install` or `langs::remove` with `DETECTOR` (`"tinylid.bin"`) instead of a pack in `PACKS` (verify first: `DETECTOR` uses `ensure_detector`, NOT `install`/`remove`).

## Maintenance notes

- `WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY` requires Windows 8.1+ (supported on all Windows 10/11 targets Walkie runs on). It automatically falls back to direct connections when no proxy is configured.
- If Walkie later adds a UI button to delete `tinylid.bin`, give it a dedicated `remove_detector()` function rather than relaxing `remove(file)`'s allowlist check.
