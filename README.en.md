<div align="center">

[فارسی](README.md) · **English**

<br />

<img src="assets/readme/hero.svg" alt="Walkie — Hold-to-talk offline speech dictation for macOS & Windows" width="100%" />

<br />

**[Download Latest Release](https://github.com/Recoba86/Walkie/releases/latest)** · **[How It Works](#how-it-works)** · **[Features](#features)** · **[Install](#install)** · **[Build](#building-from-source)**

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

## Install

Grab the latest binaries from [**GitHub Releases**](https://github.com/Recoba86/Walkie/releases/latest).

### Windows (x64)

1. Extract `Walkie-vX.Y.Z-windows-x64.zip` anywhere (keep `models/` next to `Walkie.exe`).
2. Run `Walkie.exe` and pick or capture your shortcut (default: `Ctrl+Alt+D`, or any single key like `RightCtrl` / `PgDn`).
3. Hold your key to speak and release to type — or double-tap for **Hands-Free** (`Esc` cancels).

### macOS (13+ · Apple Silicon)

1. Open `Walkie-vX.Y.Z-macos-arm64.dmg` and drag `Walkie.app` into **Applications**.
2. Grant **Microphone** and **Accessibility** access on first launch (no restart required).
3. Hold your shortcut to dictate (recommended single-key trigger: **`Fn` / Globe**).

<details>
<summary><strong>macOS First-Launch Notes (Gatekeeper &amp; Fn Key Setup)</strong></summary>

- **Ad-hoc signed open-source build:** If Gatekeeper shows *"cannot be opened"* or *"damaged"*, run once in Terminal:
  ```bash
  xattr -cr /Applications/Walkie.app
  ```
- **Clean `Fn` (🌐) key trigger:** In **System Settings → Keyboard**, set **"Press 🌐 key to"** → **`Do Nothing`**.
- **After upgrading `Walkie.app`:** If the global shortcut stops responding, remove Walkie (`-`) from **Accessibility** and add `/Applications/Walkie.app` again.

</details>

<details>
<summary><strong>Optional AI Polish &amp; Live Translation (Custom API / Local Ollama)</strong></summary>

Strictly **off by default**. Walkie's offline `Clean` engine already fixes Persian half-spaces (ZWNJ) and technical terms (`GitHub`, `Opus`, `PR`, …) locally with zero latency.

- **Provider &amp; Polish (`AI & Translate → Provider & Polish`):** Configure any OpenAI-compatible HTTPS Base URL or local Ollama and verify with **Test Connection**. API keys are scoped per provider/destination in a `0600` file outside `config.json`. When AI Polish is active, the model handles English tech terms directly (built-in packs stay offline / 8 s fallback).
- **Live Translation (`AI & Translate → Translation`):** Independent from ordinary polish. Enable profile switching and click **Save Profiles**, then press `Fn+B` (macOS) or `Ctrl+Alt+B` (Windows) to cycle `DICT`, `EN`, `PRO`, `DEV`, `AI`, `S`, or custom profiles (`C1`). Release, then hold your normal dictation key (`Fn`) — only text is sent (never audio), and only the translated output is typed.
- **Safety &amp; Recovery:** `Esc` cancels insertion, protected/password fields never send or save history, and provider errors can be retried within 60 s via **Retry Translation** or copied from **History**.

</details>

<details>
<summary><strong>Shortcuts, CLI &amp; Storage Paths</strong></summary>

- **History:** Enabling disk storage only affects future dictations. Earlier session-only text stays off disk.
- **Smart Text:** On Windows, use **Add rule** for vocabulary replacements or **Add snippet** to expand a spoken phrase into longer text.

- **Supported triggers (macOS &amp; Windows):** Any single keyboard key (`Fn`, `RightCtrl`, `RightOpt`, `PgUp`/`PgDn`, `F1–F24`, …), modifier chords, and side mouse buttons (`Mouse3`–`Mouse5`). Press `Esc` anytime to cancel.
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
VERSION=v0.3.0 bash tools/bundle-macos.sh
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

- Special thanks to **[@Extellligence](https://github.com/Extellligence)** for the initial idea and early help with the core.
- Speech &amp; language engines: [`tinyasr`](https://github.com/dkaraush/tinyasr) · [`tinylid`](https://github.com/dkaraush/tinylid) · Silero VAD
- Persian UI typography: [`Vazirmatn`](https://github.com/rastikerdar/vazirmatn) (`SIL OFL 1.1`)

Licensed under **GPL-3.0-or-later** — see [LICENSE](LICENSE).
