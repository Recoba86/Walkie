# Offline translation QA

Run on Windows x64 and macOS ARM64 (deployment target 13.0). Use a disposable
profile, a scratch document and synthetic speech. Record the commit, OS, CPU,
RAM, input device, editor, delivery mode and model revision for each run.
This checklist describes expected behavior. It does not certify a platform.

## Automated checks

Run from the repository root with the pinned dependencies available. The
integration tests exercise configuration and target selection without a
microphone, API credentials, model downloads or changes to user settings.

```sh
cargo test --lib
cargo test --test offline
cargo clippy --all-targets
cargo build --release --bin Walkie
```

On an unlocked Windows desktop, run the opt-in tests separately. Leave the
temporary test editor in the foreground. Windows can deny foreground focus
when another application is active. The test stops before writing in that case.

```powershell
cargo test --lib -- --ignored --test-threads=1 offline::picker:: offline::settings:: offline::workflow::
cargo test --test native_edit verified_edit -- --ignored
# Requires PySide6 in the Python environment.
cargo test --test native_edit qt_text -- --ignored
```

For a real inference check, set `WALKIE_TINY_MODELS` to a directory containing
the downloaded English → Persian files (`core`, `en`, `en_in`, `fa`, `fa_out`
with extension `.ttpack.gz`). Run
`cargo test --release --lib real_translation_without_network -- --ignored`.
The test fails if the model loader attempts a network request.

The library test command skips the integration suite. On a Mac, set
`MACOSX_DEPLOYMENT_TARGET=13.0` before building and inspect
`otool -l target/release/Walkie` for the minimum OS version. The macOS CI job
requires manual dispatch. Installing Rust's Apple target on Windows alone
doesn't provide the SDK headers for CoreAudio bindings or exercise AppKit,
Accessibility permissions and event taps.

## Profiles and selected text

1. Leave provider credentials and model empty. Save an offline Persian profile without instructions alongside an AI profile. Use Fn+B or Ctrl+Alt+B, then a direct shortcut. Verify only the translation appears in TextEdit, Notepad, a terminal and a browser. Repeat with AI Polish enabled. Verify DICT and the AI profile retain their behavior. A missing pack must never route to AI.
2. Select existing text between markers without dictating. Verify single press uses the default and double tap opens the picker. Test search, Change source, keyboard and mouse. Verify only the selection changes. Include Persian, emoji and whitespace.
3. Repeat with a read-only selection. Check the preview and page controls, and copy the full result explicitly. Change the clipboard while inference runs and confirm dismissal and timeout preserve its contents. Check focus changes, moved ranges and edited selections never trigger writes.
4. Test no selection, password controls, unavailable accessibility permissions and unsupported views. Check there is no blind keyboard copy or deletion.
5. Press Escape before shortcut dispatch, during the 350 ms window, during download and during inference. Verify no late writes or picker reopening. Repeat with both AI switches on and with a conflicting profile shortcut.

## Shortcuts and preferences

- Upgrade a profile without offline settings. Verify existing dictation, AI
  profiles, history policy and onboarding survive. Restart after changing
  favorites, recent targets, dictation and translation shortcuts.
- Try Escape, a reordered equivalent of the dictation chord, a modifier-only
  prefix and a held shortcut with auto-repeat. Verify rejected bindings never
  swallow ordinary typing. Check one press opens at most one picker.
- Try keyboard-only use, light and dark themes, screen edges and moving between
  monitors at different scales. Check focus, readable search matches, empty
  results, RTL labels, progress, errors and cancellation.

## Packs and performance

- Start empty. Check no model downloads at startup or dictation. Request one
  pair, then another sharing its source. Verify shared components are reused,
  usage matches files on disk and removal leaves other installed pairs usable.
- Interrupt a download, deny writes, truncate a cached component and retry
  each case separately. Verify clear errors, no partial pack marked ready,
  no inference on corrupt data and successful recovery after repair.
- Disconnect networking, restart, translate a cached pair and try an uncached
  pair. Expect local success for the first and an actionable missing-pack
  message for the second. Verify the original remains intact on failure.
- Compare release builds before and after the change on the same machine
  with identical audio, ASR pack and settings. Record startup time, idle
  memory, and median and p95 release-to-text latency over 30 dictations each
  with offline disabled and enabled but unused. Compare transcript output.
- Separately time picker opening, first translation with cached files after
  restart and 30 warm translations. Sample peak and idle private memory in
  Task Manager or Activity Monitor while alternating pairs and cancelling.
  Investigate sustained growth, input stalls or model work on ordinary dictation.
