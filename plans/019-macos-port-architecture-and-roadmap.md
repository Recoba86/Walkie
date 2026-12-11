# Plan 019: Walkie macOS ARM64 Port & Dual-Platform GitHub Release Plan

> **Executor instructions**: Execute after Plan 018 passes `cargo test --lib` on
> `aarch64-apple-darwin`. Follow the milestone order strictly: extract the shared
> controller with Windows as the first adapter, then prove headless CoreAudio +
> `CGEventTap` + Unicode injection inside a real `.app` bundle before completing
> the full native AppKit UI, then ship GitHub CI + tagged Windows & macOS Release.
>
> **Revision note (2026-12-11)**: Revised to incorporate GPT-6.2 Sol (High)'s architectural review and the owner's requirements:
> - Target: **macOS 13+ Apple Silicon (`aarch64-apple-darwin`)** alongside Windows `x86_64-pc-windows-msvc`.
> - Shortcut: configurable (`Control+Option+D` default on macOS; `Ctrl+Alt+D` on Windows), with a **first-launch onboarding/shortcut prompt** asking the user to confirm or record their preferred shortcut (and grant Microphone + Accessibility permissions on macOS).
> - GitHub repo (`Recoba86/Walkie`), `README.md`, CI matrix (`windows-latest` + `macos-latest`), and latest GitHub Release containing both Windows ZIP and macOS ARM64 DMG/ZIP with bundled starter models (`en-fa.tzf`, `silero_vad.onnx`, `tinylid.bin`).

## Status

- **Priority**: P1 (owner-requested deliverable)
- **Effort**: L (staged across 5 milestones)
- **Risk**: MED
- **Depends on**: Plans `001`–`018`
- **Category**: direction
- **Planned at**: no-git snapshot, 2026-12-11 (rev 2 — post GPT-6.2 Sol High review)

## 1. Finalized Architecture & Module Layout

Keep `app::Event` / `app::Cmd` as the single control channel, and add explicit `Ptt::Cancel` (alongside `Ptt::Down`/`Ptt::Up`) so tap-timeout, Secure Event Input interruption, or `Cmd::Quit` during a hold cancels capture and clears HUD cleanly without injecting partial text. Move `View`, `LogRow`, and `Settings` into `src/app.rs` as pure platform-independent snapshot types.

```text
src/
  lib.rs                 Exports core modules + platform (windows | macos)
  app.rs                 Ptt (Down/Up/Cancel), Cmd, Event, Settings, View, LogRow
  controller.rs          Shared CLI parser + Walkie state machine / event loop
  capture.rs             cpal WASAPI / CoreAudio capture (shared)
  resample.rs            rubato 48k/44.1k -> 16k (shared)
  ring.rs                lock-free SPSC ring (shared)
  engine.rs              tinyasr driver (shared)
  langs.rs               catalogue, SHA-256 + bounded installer, Pools, Detector (shared)
  ptt.rs                 streaming + second-pass LID recording (shared)
  config.rs              JSON config, first-run detection, platform data_dir (shared)
  sysinfo.rs             physical_cores + RSS (Windows + macOS)
  text.rs, wav.rs, report.rs
  platform/
    mod.rs               Desktop adapter trait/facade + #[cfg] dispatch
    png.rs               shared PNG decoder (used by Windows tray & macOS icons)
    windows/
      mod.rs             Bootstrap, adapter, mutex, MessageBoxW alerts, re-exports
      hotkey.rs inject.rs http.rs autostart.rs
      tray.rs indicator.rs overlay.rs home.rs settings.rs icon.rs surface.rs
    macos/
      mod.rs             NSApplication bootstrap on main thread + dispatch2 bridge
      hotkey.rs          kCGSessionEventTap + CFRunLoop + side-specific modifiers + mouse
      inject.rs          CGEventKeyboardSetUnicodeString + Secure Input + modifier wait
      permissions.rs     AVCaptureDevice mic auth + AXIsProcessTrusted + Settings deep links
      http.rs            ureq 3.6 (native-tls-no-default, PlatformVerifier) HTTPS transport
      autostart.rs       SMAppService.mainApp (macOS 13+) + login-item launch detection
      tray.rs            NSStatusItem stateful idle/active icon + NSMenu
      panels.rs          Nonactivating NSPanels (recording pill + CoreText live preview)
      home.rs            Native AppKit NSWindow (Home / Log / Languages + Download/Remove)
      settings.rs        Native AppKit Settings + First-Run Shortcut & Permissions Onboarding
  bin/
    walkie.rs            Thin entry point dispatching to platform::run()
    walkie-phase1.rs     Diagnostic loopback/devices CLI
  main.rs                walkie-phase0 benchmark/determinism CLI
macos/
  Info.plist             Bundle metadata, NSMicrophoneUsageDescription, LSMinimumSystemVersion=13.0
tools/
  bundle-macos.sh        Builds Walkie.app + .icns + stages models + ad-hoc signs + creates DMG/ZIP
.github/workflows/
  ci.yml                 windows-latest + macos-latest build & test matrix
  release.yml            Tagged dual-OS release: Windows ZIP + macOS ARM64 DMG/ZIP + SHA256SUMS
```

### Threading contract
- **Windows**: `main()` runs `controller::run()` on the entry thread; Win32 windows/tray/hook run on their existing message-pump threads.
- **macOS**: `main()` initializes `NSApplication` on thread 0 (`MainThreadMarker`), spawns `controller::run()` on `walkie-core`, and runs `NSApp.run()` on thread 0. Every AppKit mutation dispatches via `DispatchQueue::main().exec_async(...)`. High-frequency audio level / preview updates coalesce into a latest-value atomic/mutex snapshot rendered at ~30 Hz; lifecycle events (`Quit`, `Cancel`, `Installed`, `OpenSettings`) stay ordered and lossless. AppKit `applicationShouldTerminate` signals `Cmd::Quit` and finishes terminating cleanly once `walkie-core` joins.

### Single-instance & First-run Onboarding
- **Windows**: `CreateMutexW("Local\\Walkie")` (checking `ERROR_ALREADY_EXISTS` and `ERROR_ACCESS_DENIED`).
- **macOS**: Non-blocking exclusive `flock(LOCK_EX | LOCK_NB)` on `~/Library/Application Support/Walkie/walkie.lock` held open for process lifetime (never unlinked on exit).
- **Explicit First-run Onboarding State**: Persist `onboarding_done: bool` in `config.json` (default `false` for new installs; preserved across `--background` launches and unrelated config saves like `start_pack`). Only set `onboarding_done = true` once the user explicitly confirms or records a shortcut in onboarding/Settings. On any interactive (non-`--background`) launch with `!cfg.onboarding_done`, show the Setup/Onboarding view letting the user confirm or record their preferred shortcut (`Control+Option+D` default on macOS; `Ctrl+Alt+D` on Windows) and grant Microphone + Accessibility permissions on macOS.

## 2. Pinned macOS Crate Stack (`Cargo.toml`)

Strictly under `[target.'cfg(target_os = "macos")'.dependencies]`:
- `objc2 = "0.6.4"`
- `objc2-foundation = "0.3.2"`
- `objc2-app-kit = "0.3.2"`
- `objc2-core-foundation = "0.3.2"`
- `objc2-core-graphics = "0.3.2"`
- `objc2-application-services = "0.3.2"`
- `objc2-av-foundation = "0.3.2"`
- `objc2-service-management = "0.3.2"`
- `block2 = "0.6.2"`
- `dispatch2 = "0.3.0"`
- `libc = "0.2"`
- `ureq = { version = "3.6.0", default-features = false, features = ["native-tls-no-default"] }` (configured with `TlsProvider::NativeTls` + `RootCerts::PlatformVerifier`)

Verify `cargo tree -d --target aarch64-apple-darwin` has no duplicate `objc2`/`block2` versions. Keep `IsSecureEventInputEnabled` as a tiny `unsafe extern "C"` Carbon binding (`#[link(name = "Carbon", kind = "framework")]`) called strictly on the main thread.

## 3. macOS Behavioral Guarantees

1. **Global Shortcut (`hotkey.rs`)**:
   - Active `CGEventTapCreate` at `kCGSessionEventTap` (NOT `kCGHIDEventTap`) on a dedicated `CFRunLoop` thread, listening to `KeyDown`, `KeyUp`, `FlagsChanged`, `LeftMouseDown/Up`, `RightMouseDown/Up`, `OtherMouseDown/Up`.
   - Track left/right modifiers individually by macOS physical keycode (`55/54` Cmd, `58/61` Opt, `59/62` Ctrl, `56/60` Shift) in `FlagsChanged`, reconciling with `CGEventSourceKeyState` / flags on startup and after resets.
   - Support mouse buttons via `kCGMouseEventButtonNumber` (`2` = Mouse3/Middle, `3` = Mouse4, `4` = Mouse5), rejecting bare Mouse1/Mouse2 without modifiers, and tracking swallowed down events so only matched triggers + paired releases are suppressed.
   - Ignore Walkie's own injected events using a unique per-process `kCGEventSourceUserData` tag.
   - **Interruption & Watchdog Recovery**: Run an independent 200 ms watchdog timer while a hold is armed (or on tap state changes) that checks tap enabled state (`CGEventTapIsEnabled`), physical chord member state (`CGEventSourceKeyState` for keys and `CGEventSourceButtonState` for mouse buttons), and main-thread `IsSecureEventInputEnabled()`. On `kCGEventTapDisabledByTimeout`, `kCGEventTapDisabledByUserInput`, permission loss, or Secure Event Input hiding a key-up: immediately emit `Ptt::Cancel` (clearing HUD and aborting delivery), reset held-key state, re-enable the tap if timed out, and require all chord keys/buttons to be physically released before rearming.
   - Clean teardown in `Drop`: stop `CFRunLoop`, join tap thread, then drop callback context.
2. **Unicode Text Injection (`inject.rs`)**:
   - Snapshot an opaque `Target` at key-down containing the frontmost app PID plus the focused `AXUIElement` (via `AXUIElementCreateApplication` + `kAXFocusedUIElementAttribute`).
   - Wait up to 200 ms for physical modifiers (`Cmd`/`Opt`/`Ctrl`/`Shift`) to release; **if modifiers are still held after 200 ms, abort with an explicit error** (never post Unicode keystrokes under held modifiers).
   - Before **every** batch, verify: frontmost PID still matches `Target`, focused `AXUIElement` was captured and still matches via `CFEqual`, `IsSecureEventInputEnabled() == 0` (checked on main thread), and physical modifiers remain clear. Abort immediately if the element cannot be captured/revalidated or any check fails.
   - Post via `CGEventPostToPid(pid, event)` with zero modifier flags, our process `userData` tag, and a conservative max of **20 UTF-16 code units per `CGEvent`** (splitting at scalar/surrogate boundaries, never splitting a high/low surrogate pair).
   - Keep Persian in logical UTF-16 order (including ZWNJ `U+200C`, Persian punctuation, and mixed English). Never auto-retry on unknown failure (avoids duplicate text).
3. **Native AppKit UI (`tray.rs`, `panels.rs`, `home.rs`, `settings.rs`)**:
   - `NSStatusBar` item with stateful Idle/Active icons (`TrayIdle.png` / `TrayActive.png` scaled cleanly for Retina `@2x`) + `NSMenu` (Open Walkie, Languages…, Settings…, Live preview, Start at Login, Quit).
   - Borderless `NSPanel`s (`NonactivatingPanel`, `NSFloatingWindowLevel`, `CanJoinAllSpaces | FullScreenAuxiliary`, `ignoresMouseEvents = true`) positioned on the active screen of the frontmost app / pointer:
     - **Recording pill**: custom `NSView` drawing 5 smooth animated bars driven by mic peak + word count + orange transition line.
     - **Live preview card**: attributed `NSTextField` / CoreText with natural paragraph direction so Persian, English, and mixed sentences shape and align natively.
   - **Home window**: native dark AppKit `NSWindow` matching Walkie's palette with Home / Log / Languages tabs (Download + Remove for user packs, Built-in badge for starter pack).
   - **Settings & First-Run Onboarding**: Microphone picker, interactive Shortcut capture (pausing PTT tap during capture), Live preview toggle, Start at Login (`SMAppService.mainApp`), and macOS Permissions panel (Microphone + Accessibility live status + buttons to request/open System Settings).
4. **Bundled Starter Models & Releases**:
   - Both Windows release ZIP (`Walkie-vX.Y.Z-windows-x64.zip`) and macOS ARM64 release (`Walkie-vX.Y.Z-macos-arm64.dmg` + `.zip`) bundle the three pinned starter files (`en-fa.tzf`, `silero_vad.onnx`, `tinylid.bin`) — ~35.9 MB compressed — in `models/` (Windows) and `Walkie.app/Contents/Resources/models/` (macOS), verified against the exact SHA-256 manifest from Plan 006!
   - `find_models()` on macOS checks `Walkie.app/Contents/Resources/models` first, then beside the executable and working directory.

## 4. Execution Milestones & Verification Gates

1. **M1 — Finish Windows + Shared Bug Fixes & Plan 018**: Complete Plans `001`–`018`; verify `cargo check --target x86_64-pc-windows-msvc --all-targets` AND `cargo test --lib` on `aarch64-apple-darwin` pass with zero warnings.
2. **M2 — Controller Extraction & Platform Split**: Move Win32 modules to `src/platform/windows/`, extract `src/controller.rs` + `src/platform/mod.rs` desktop adapter, verify Windows cross-check still compiles with zero warnings, and implement macOS `http.rs` (`ureq` 3.6) + `autostart.rs` + `permissions.rs`.
3. **M3 — macOS Headless Core + Minimal `.app` Bundle**: Implement `macos/{hotkey,inject,mod}.rs`, create `macos/Info.plist` + `tools/bundle-macos.sh`, build `Walkie.app` (`MACOSX_DEPLOYMENT_TARGET=13.0`, ARM64), run unit tests and bundle sanity checks.
4. **M4 — Native AppKit UI + First-Run Shortcut Onboarding**: Implement `macos/{tray,panels,home,settings}.rs`, verify full `cargo build --release` and `cargo test --lib` on `aarch64-apple-darwin`, verify `cargo tree -d` and `.app` launch smoke test.
5. **M5 — GitHub Repo (`Recoba86/Walkie`), `README.md`, CI & Dual-OS Release**:
   - Write comprehensive `README.md` (Windows & macOS installation, permissions guide, features, build instructions, GPL-3.0 + model notices).
   - Add `.github/workflows/ci.yml` and `.github/workflows/release.yml` (native `windows-latest` + `macos-latest` runners; onboard with `ci-runner-ops`).
   - **macOS Signing & Gatekeeper Path**:
     - Local test bundles use ad-hoc signing (`codesign --force --deep --sign -`).
     - In `release.yml`, when Apple Developer ID secrets (`APPLE_CERTIFICATE_P12`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_NOTARY_KEY`, `APPLE_NOTARY_KEY_ID`, `APPLE_NOTARY_ISSUER_ID`) are configured: sign `Walkie.app` with Developer ID + hardened runtime (`com.apple.security.device.audio-input` entitlement), archive a temporary ZIP solely for `xcrun notarytool submit --wait`, run `xcrun stapler staple Walkie.app` after acceptance, build the final release ZIP from the stapled `Walkie.app`, then package the `.dmg`, submit the `.dmg` to `xcrun notarytool submit --wait`, and run `xcrun stapler staple` on the final `.dmg`.
     - If Developer ID secrets are not yet configured on the repository, publish the ad-hoc signed ARM64 `.dmg`/`.zip` clearly labeled as unsigned/ad-hoc in the release notes with the exact Gatekeeper first-open note (`xattr -dr com.apple.quarantine /Applications/Walkie.app`) so users know how to run it immediately, and keep notarized release verification gated once credentials are added.
   - Initialize git, create public repo `Recoba86/Walkie`, push `main`, verify CI green on BOTH Windows and macOS, tag `v0.1.0`, and verify the published GitHub Release contains both Windows and macOS ARM64 artifacts + SHA-256 checksums!
