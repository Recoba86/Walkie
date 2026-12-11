# Plan 006: Pin model URLs to immutable commits, verify SHA-256, and bound download/decompression/PNG sizes

> **Executor instructions**: Follow this plan step by step. Run every
> verification command and confirm the expected result before moving to the
> next step. If anything in the "STOP conditions" section occurs, stop and
> report — do not improvise. When done, update the status row for this plan
> in `plans/README.md` — unless a reviewer dispatched you and told you they
> maintain the index.
>
> **Drift check (run first)**: This workspace has no `.git` directory (unpacked
> source snapshot). Before editing, verify Plan 003's state and read
> `src/langs.rs:30-95,307-335,440-476`, `src/platform/png.rs:46-160`,
> `Cargo.toml:38-58`, and `tools/fetch_models.ps1:1-90` to confirm they match
> the "Current state" excerpts below; on any mismatch, treat it as a STOP condition.

## Status

- **Priority**: P1
- **Effort**: S
- **Risk**: LOW
- **Depends on**: `plans/003-decouple-asr-and-vad-paths.md`
- **Category**: security
- **Planned at**: no-git snapshot, 2026-12-11

## Why this matters

Walkie pins the Rust crates `tinyasr` (`5ee3fa3c24119d34ef9789da3b27111e1c1d40c8`) and `tinylid` (`64739ceb84a49d2b57bf2b017ac5a70cb6659a4f`) to exact commits in `Cargo.toml:39,43`, yet `src/langs.rs:88-89` and `tools/fetch_models.ps1` download binary models from floating `main` branches with **zero SHA-256 verification**. Additionally, `http_get()` allocates `Vec::with_capacity(total as usize)` directly from the remote `Content-Length` header, `gunzip()` calls `read_to_end` with no byte cap (holding ~190 MB in RAM and vulnerable to gzip bombs), and public `png::decode()` uses unchecked arithmetic (`pos + 8 + len`, `width * channels`, `(stride + 1) * height`) plus unbounded `ZlibDecoder::read_to_end`. Under `panic = "abort"`, any oversized/malicious payload or upstream format change crashes or compromises the binary parser.

## Current state

- `Cargo.toml:39,43` — pinned commits:
  - `tinyasr`: `5ee3fa3c24119d34ef9789da3b27111e1c1d40c8`
  - `tinylid`: `64739ceb84a49d2b57bf2b017ac5a70cb6659a4f`
- `src/langs.rs:88-92`:
  ```rust
  const MODELS_BASE: &str = "https://raw.githubusercontent.com/dkaraush/tinyasr/main/models/";
  const LID_URL: &str = "https://raw.githubusercontent.com/dkaraush/tinylid/main/tinylid.bin.gz";
  pub const DETECTOR: &str = "tinylid.bin";
  ```
- `src/langs.rs:309-333`:
  ```rust
  fn download(url: &str, dir: &Path, name: &str, gzip: bool, progress: impl FnMut(u64, u64)) -> Result<(), String> {
      let body = http_get(url, progress)?;
      let bytes = if gzip { gunzip(&body)? } else { body };
      fs::create_dir_all(dir)...?;
      let target = dir.join(name);
      let tmp = dir.join(format!("{name}.part"));
      fs::write(&tmp, &bytes)...?;
      fs::rename(&tmp, &target)...?;
      Ok(())
  }
  ```
- `src/langs.rs:443-471`:
  ```rust
  let mut body = Vec::with_capacity(total as usize);
  ...
  body.extend_from_slice(&chunk[..read as usize]);
  ```
- `src/platform/png.rs:58-63,100-110,148`:
  ```rust
  let len = be32(&bytes[pos..]) as usize;
  let kind = &bytes[pos + 4..pos + 8];
  let Some(body) = bytes.get(pos + 8..pos + 8 + len) else { ... };
  pos += len + 12;
  ...
  ZlibDecoder::new(&idat[..]).read_to_end(&mut raw)...?;
  let stride = width * channels;
  if raw.len() < (stride + 1) * height { ... }
  ```

## Commands you will need

Run on a Windows host with Rust stable ≥ 1.87 and MSVC toolchain:

| Purpose | Command | Expected on success |
|---------|---------|---------------------|
| Release build | `cargo build --release` | exit 0, zero warnings |
| Unit tests | `cargo test --release --lib` | exit 0, all non-ignored tests pass |

## Scope

**In scope** (the only files you should modify):
- `Cargo.toml` (only if adding a small zero-unsafe SHA-256 crate like `sha2`, OR implement pure-Rust RFC 6234 SHA-256 in ~70 lines in `src/langs.rs` to keep zero new dependencies — prefer zero new deps unless `sha2` is already in `Cargo.lock`!)
- `src/langs.rs`
- `src/platform/png.rs`
- `tools/fetch_models.ps1`

**Out of scope** (do NOT touch):
- WinHTTP proxy mode (`WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`), `Content-Length` truncation check, `.part` cleanup, and `install`/`remove` filename allowlist — covered in Plan 007.
- Shrinking embedded `TrayIdle.png`/`TrayActive.png` assets — separate optimization work, not part of this bug/security plan.

## Steps

### Step 1: Pin model URLs to the exact commit hashes and compute/embed SHA-256 digests

1. Check whether `sha2` is already in `Cargo.lock`; if not, add a minimal, well-tested pure-Rust `sha256_hex(data: &[u8]) -> String` helper (RFC 6234, ~65 lines, zero dependencies, no `unsafe`) in `src/langs.rs` and test it against the standard NIST test vectors (`""`, `"abc"`, 1MB `'a'` or multi-block vector).
2. In `src/langs.rs:88-89`, replace `main` with the pinned commit hashes matching `Cargo.toml:39,43`:
   - `MODELS_BASE = "https://raw.githubusercontent.com/dkaraush/tinyasr/5ee3fa3c24119d34ef9789da3b27111e1c1d40c8/models/"`
   - `LID_URL = "https://raw.githubusercontent.com/dkaraush/tinylid/64739ceb84a49d2b57bf2b017ac5a70cb6659a4f/tinylid.bin.gz"`
3. Fetch the exact SHA-256 hex digest of each compressed `.gz` (or decompressed `.tzf`/`.bin`) file at those pinned commits (if network access is available in the executor's environment — **if offline, STOP and report back with the list of files needing SHA-256 digests rather than guessing placeholder hashes**).
4. Add `pub sha256: &'static str` to `Pack` (and `const LID_SHA256: &str = ...`), and verify `sha256_hex(&bytes) == expected_sha256` in `download()` **before** writing/renaming the file (returning a descriptive mismatch error if it differs).
5. Mirror the pinned commit URLs and expected SHA-256 verification (and atomic `.part` -> `Move-Item -Force` write) in `tools/fetch_models.ps1`.

**Verify**: `cargo test --release --lib langs::tests` → exit 0, SHA-256 NIST vector tests and mismatch rejection test pass.

### Step 2: Enforce hard size caps and streaming decompression in `src/langs.rs`

In `src/langs.rs`:
1. Define clear upper bounds:
   - `const MAX_DOWNLOAD_BYTES: usize = 128 * 1024 * 1024;` (128 MiB compressed; largest pack is ~37.2 MB)
   - `const MAX_UNCOMPRESSED_BYTES: u64 = 256 * 1024 * 1024;` (256 MiB uncompressed)
2. In `http_get()` (`src/langs.rs:443-471`):
   - Reject `total > MAX_DOWNLOAD_BYTES as u64` before allocating.
   - Pre-allocate `Vec::with_capacity((total as usize).min(4 * 1024 * 1024))` (never trust remote `Content-Length` to reserve >4 MiB upfront).
   - Inside the read loop, check `if body.len().saturating_add(read as usize) > MAX_DOWNLOAD_BYTES { return Err(...); }` before `body.extend_from_slice(...)`.
3. In `gunzip()` (`src/langs.rs:326-333`):
   - Cap initial capacity to `(bytes.len().saturating_mul(4)).min(16 * 1024 * 1024)`.
   - Wrap `flate2::read::GzDecoder::new(bytes)` in `.take(MAX_UNCOMPRESSED_BYTES + 1)` and reject if `out.len() as u64 > MAX_UNCOMPRESSED_BYTES` with `"decompressed model exceeded size limit"`.

**Verify**: `cargo test --release --lib langs::tests` → exit 0.

### Step 3: Enforce checked arithmetic and bounded decompression in `src/platform/png.rs`

In `src/platform/png.rs`:
1. Define `const MAX_PNG_DIM: usize = 4096;` (sufficient for existing 1536×1024 icons with ample headroom).
2. In `decode()` (`src/platform/png.rs:57-155`):
   - Use `checked_add` for `pos + 8`, `pos + 8 + len`, and `pos + 12 + len` (returning `Err("invalid PNG chunk length")` on overflow).
   - Reject `width == 0 || height == 0 || width > MAX_PNG_DIM || height > MAX_PNG_DIM`.
   - Use `checked_mul` for `stride = width.checked_mul(channels)?`, `row_bytes = stride.checked_add(1)?`, `expected_raw = row_bytes.checked_mul(height)?`, and `rgba_len = width.checked_mul(height)?.checked_mul(4)?`.
   - Cap `ZlibDecoder::new(&idat[..]).take((expected_raw as u64).saturating_add(1))` so a zlib bomb cannot allocate unbounded RAM, and reject if `raw.len() > expected_raw`.

**Verify**: `cargo build --release && cargo test --release --lib png::tests` → exit 0, zero warnings.

## Test plan

- `langs::tests::sha256_matches_nist_vectors`: verifies `""` and `"abc"` against RFC 6234 digests.
- `langs::tests::gunzip_rejects_oversized_payload`: verifies decompression aborts cleanly with `Err` when exceeding the cap (test via an internal `gunzip_with_limit(bytes, limit)` helper using a tiny limit like 64 bytes).
- `png::tests::decode_rejects_chunk_length_overflow_and_oversized_dimensions`: feeds crafted malformed headers (`len = u32::MAX`, `width = 100_000`, truncated chunk, oversized zlib stream) and asserts `Err` without panicking.

## Done criteria

Machine-checkable. ALL must hold:

- [ ] `cargo build --release` exits 0 with zero warnings
- [ ] `cargo test --release --lib` exits 0 with all new tests passing
- [ ] `rg "/main/" src/langs.rs tools/fetch_models.ps1` returns zero matches
- [ ] Every `Pack` in `src/langs.rs` has a non-empty 64-hex-char `sha256` verified before installation
- [ ] `rg "read_to_end" src/langs.rs src/platform/png.rs` only appears on `.take(...)`-bounded readers
- [ ] Only `src/langs.rs`, `src/platform/png.rs`, `tools/fetch_models.ps1`, (and `Cargo.toml`/`Cargo.lock` if approved, otherwise zero new deps), and `plans/README.md` modified

## STOP conditions

Stop and report back (do not improvise) if:

- You cannot reach GitHub to compute the genuine SHA-256 hashes of the pinned commit files — NEVER invent placeholder hashes or disable verification.
- Any file at the pinned `tinyasr` commit `5ee3fa3c24119d34ef9789da3b27111e1c1d40c8` is missing from GitHub (meaning `PACKS` drifted from the pinned crate commit).
- `src/langs.rs` or `src/platform/png.rs` excerpts do not match.

## Maintenance notes

- Whenever `tinyasr` or `tinylid` commits are bumped in `Cargo.toml`, update `MODELS_BASE` / `LID_URL`, `PACKS[*].sha256`, `LID_SHA256`, and `tools/fetch_models.ps1` in lockstep.
- Consider streaming `http_get` directly into a temporary `.part` file + streaming `GzDecoder` in a future refactor if peak RAM during pack downloads (~100 MB) becomes a concern on low-RAM machines.
