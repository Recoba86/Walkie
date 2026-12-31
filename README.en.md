<div align="center">

[فارسی](README.md) · **English**

<br />

<img src="assets/readme/hero.svg" alt="Walkie — Hold-to-talk offline speech dictation for macOS & Windows" width="100%" />

<br />

**[Download Latest Release](https://github.com/Recoba86/Walkie/releases/latest)** · **[How It Works](#how-it-works)** · **[Features](#features)** · **[Offline Translation](#offline-translation)** · **[History](#history-and-activity)** · **[Install](#install)** · **[Build](#building-from-source)**

</div>

<br />

**Walkie** is a lightweight, native **100% offline push-to-talk dictation app** for **macOS (Apple Silicon)** and **Windows (x64)**. Hold a key in any application, speak naturally in Persian, English, or any installed pack, and release — Walkie types directly at your cursor on local CPU with zero cloud requirements.

<p align="center">
  <img src="assets/readme/studio-preview.png" alt="Walkie Signal Studio UI Preview" width="100%" />
</p>

## How It Works

<p align="center">
  <img src="assets/readme/how-it-works.svg" alt="How Walkie works in 3 steps" width="100%" />
</p>

## Features

<p align="center">
  <img src="assets/readme/features.svg" alt="Walkie key features" width="100%" />
</p>

## Offline Translation

**Translate as you dictate.** Open **AI & Translate → Translation**, enable profile switching, choose a profile and set its engine to **Offline**. Enter a target such as Persian or `fa`, include it in the cycle and save. Press **Ctrl+Alt+B** on Windows or **Fn+B** on Mac to select it, then dictate normally. Walkie inserts only the translated result. Offline profiles can share the cycle with AI profiles and work without an AI model or key.

**Translate a selection.** In **Settings → Offline Translation**, enable the optional shortcut, record a different one if desired, and save. Select text in an app and press **Ctrl+Alt+T** on Windows or **Ctrl+Option+T** on Mac. Tap the last key twice within 350 ms to search for another target. Use **Enter** to choose or **Esc** to cancel. Search for **Change source** to correct language detection.

Walkie replaces a verified editable selection. For read-only or changed selections, the result appears with **Copy translation** for 30 seconds. Only choosing Copy changes the clipboard. Apps must expose selected text through their native accessibility or text controls.

[**tinytranslate**](https://github.com/dkaraush/tinytranslate) runs on your device with no API key. The engine supports 82 languages and 6,642 directions. Dictation sources depend on installed speech packs. Regional targets share their base pack. The first translation downloads missing model components from GitHub. No text or audio is sent for translation. For travel, choose **From** and **To** in settings and click **Download** (Windows) or **Download pair** (macOS) for each direction you need. **Set default** moves a target to the top of your favorites. Without favorites, Walkie uses the last target or English. **Remove** deletes both directions for that language. The shared core stays until the last pack is removed.

See [offline setup and safety limits](docs/offline-translation.md) and [verification steps](docs/offline-qa.md).

## History and activity

On Windows, use **Ctrl+Tab** to change pages, **Tab** to move between controls and **Enter** or **Space** to activate them. Hold **Shift** to navigate backwards. **Clear history** remains available even when saving is off and the list is empty. Select it twice to confirm, or press **Esc** to cancel.

Open **History** and enable **Save history locally** to keep future dictations on this device. There is no entry count or file size cap. History shows the number of entries, the date and time of each dictation, and your retention policy. Use **Delete** to remove one entry or **Clear History** (with confirmation) to remove all entries and saved activity totals—even if the visible list is empty or saving is currently off. Turning saving back on leaves earlier session-only text off disk.

**Upgrading from a previous version** preserves your retention setting. If History shows **30-day retention** and you want to keep every entry, quit Walkie, set `"history_retention_days": 0` in your configuration file, then reopen Walkie. **No automatic deletion** means entries stay until you delete them. This is the default for new configurations. The file grows as you dictate.

- On macOS, edit `~/Library/Application Support/Walkie/config.json`.
- On Windows, edit `%APPDATA%\Walkie\config.json`.

In **Studio**, **7-Day Activity** shows today's words, dictations and speaking pace. Hover over a bar or day label to see that day's date and numbers. The seven-day window applies only to the chart. **Partial** means data for that day is incomplete. Summary counts from earlier versions cannot restore discarded text.

## Install

The [**latest release**](https://github.com/Recoba86/Walkie/releases/latest) includes the downloads, release notes and `SHA256SUMS.txt`.

### Windows (x64)

1. Extract `Walkie-vX.Y.Z-windows-x64.zip` anywhere (keep `models/` next to `Walkie.exe`).
2. Run `Walkie.exe` and pick or capture your shortcut (default: `Ctrl+Alt+D`, or any single key like `RightCtrl` / `PgDn`).
3. Hold your key to speak and release to type — or double-tap for **Hands-Free** (`Esc` cancels).
4. **Full keyboard navigation in Windows Studio:** Use `Ctrl+Tab` to switch pages, `Tab` / `Shift+Tab` to move focus, `Enter` or `Space` to activate, and `Esc` to cancel confirmations.

### macOS (13+ · Apple Silicon)

1. Open `Walkie-vX.Y.Z-macos-arm64.dmg` and drag `Walkie.app` into **Applications**.
2. Grant **Microphone** and **Accessibility** access on first launch. macOS may request both permissions again after an update.
3. Hold your shortcut to dictate (recommended single-key trigger: **`Fn` / Globe**).

<details>
<summary><strong>macOS First-Launch Notes (Gatekeeper &amp; Fn Key Setup)</strong></summary>

- Starting with `v0.3.7`, official macOS downloads include a **Developer ID** signature and an Apple notarization ticket. Open Walkie from **Applications**. If macOS reports a damaged download, stop installation and compare the file’s SHA-256 digest with the entry in `SHA256SUMS.txt` for that release.
- **Clean `Fn` (🌐) key trigger:** In **System Settings → Keyboard**, set **"Press 🌐 key to"** → **`Do Nothing`**.
- **After upgrading `Walkie.app`:** If the shortcut stops responding, review both permissions and click **Recheck Permissions** in Walkie’s **Settings**. If necessary, remove Walkie from **Accessibility** and add `/Applications/Walkie.app` again.

</details>

<details>
<summary><strong>Optional AI Polish &amp; Live Translation (Custom API / Local Ollama)</strong></summary>

Strictly **off by default**. Walkie's offline `Clean` engine already fixes Persian half-spaces (ZWNJ) and technical terms (`GitHub`, `Opus`, `PR`, …) locally with zero latency.

- **Provider &amp; Polish (`AI & Translate → Provider & Polish`):** Configure any OpenAI-compatible HTTPS Base URL or local Ollama, set a custom Polish `Timeout (1–60 s)`, and verify with **Test Connection**. API keys are scoped per provider/destination outside `config.json` (a `0600` file on macOS, Credential Manager on Windows). When AI Polish is active, the model handles English tech terms directly (built-in packs stay offline / fallback).
- **AI Activity &amp; Latency (`AI & Translate → Activity`):** Track average latency, success rate, timeouts/errors, smart Polish timeout suggestions, and the last 100 AI requests (metadata only — no spoken text or API keys stored).
- **Live Translation (`AI & Translate → Translation`):** Independent from ordinary polish. Enable profile switching and click **Save Profiles**, then press `Fn+B` (macOS) or `Ctrl+Alt+B` (Windows) to cycle `DICT`, `EN`, `PRO`, `DEV`, `AI`, `S`, or custom profiles (`C1`). Release, then hold your normal dictation key (`Fn`) — AI profiles send text to your provider. Offline profiles translate locally. Both type only the result.
- **Safety &amp; Recovery:** `Esc` cancels insertion, even while the AI answer is still on its way; protected/password fields never send or save history (on Windows only standard Win32 password fields are recognised, not those inside browsers and Electron apps); and provider errors can be retried within 60 s via **Retry Translation** or copied from **History**.

</details>

<details>
<summary><strong>Shortcuts, CLI &amp; Storage Paths</strong></summary>

- **Smart Text:** Add vocabulary replacements, or snippets that expand a spoken phrase into longer text, typed exactly as written, line breaks included.
- **Speech models &amp; 1-click updates (`Settings → Check Model Updates`):** Bundled Persian v2 (`fa.tzf`) + English (`en-ru-uk.tzf`) + updated `tinylid.bin`, with verified GitHub model updates and zero-restart hot reload.

- **Supported triggers (macOS &amp; Windows):** Any single keyboard key (`Fn`, `RightCtrl`, `RightOpt`, `PgUp`/`PgDn`, `F1–F20` on macOS and `F1–F24` on Windows, …), modifier chords, and side mouse buttons (`Mouse3`–`Mouse5`). Press `Esc` anytime to cancel.
- **CLI flags:** Run `Walkie --help` for optional overrides (`--chord`, `--mode`, `--device`, `--dry-run`, `--background`).
- **Config &amp; downloaded packs:**
  - Windows: `%APPDATA%\Walkie\`
  - macOS: `~/Library/Application Support/Walkie/`

</details>

## Building from Source

<details>
<summary><strong>Requires Rust 1.89+ (2024 edition) — Show macOS &amp; Windows commands</strong></summary>

**macOS (Apple Silicon):**
```bash
bash tools/fetch-models.sh
MACOSX_DEPLOYMENT_TARGET=13.0 cargo build --release --bin Walkie
cargo test --release --lib
bash tools/bundle-macos.sh
```

**Windows (x64):**
```powershell
pwsh -File tools/fetch_models.ps1
cargo build --release --bin Walkie
cargo test --release --lib
```

</details>

---

## Acknowledgments & License

- Special thanks to **[@Extellligence](https://github.com/Extellligence)** for the initial idea, early core contributions, offline translation integration, and the Windows Studio refresh.
- Speech &amp; translation engines: [`tinyasr`](https://github.com/dkaraush/tinyasr) · [`tinylid`](https://github.com/dkaraush/tinylid) · [`tinytranslate`](https://github.com/dkaraush/tinytranslate) (`Apache-2.0`) · Silero VAD
- Persian UI typography: [`Vazirmatn`](https://github.com/rastikerdar/vazirmatn) (`SIL OFL 1.1`)

Licensed under **GPL-3.0-or-later** — see [LICENSE](LICENSE).
