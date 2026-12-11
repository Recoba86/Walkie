# Walkie

**Hold-to-talk offline speech dictation for Windows and macOS (Apple Silicon).**

Hold a shortcut in any application, speak naturally in Persian, English, or any installed language pack, and release — Walkie types the text right at your cursor. Everything runs **100% locally on your CPU** with zero cloud APIs or telemetry.

---

## Features

- **100% Offline & Private** — Powered by [`tinyasr`](https://github.com/dkaraush/tinyasr), [`tinylid`](https://github.com/dkaraush/tinylid), and Silero VAD running directly in Rust. Audio never leaves your device.
- **Persian & English Out of the Box** — Ships with the `en-fa` model, Silero VAD, and spoken language detector bundled.
- **11 One-Click Downloadable Language Packs** — Add Russian/Ukrainian, Chinese, Spanish/Portuguese, French/German, Arabic, Indonesian/Malay, Hindi/Marathi/Urdu, Turkish/Azerbaijani, Khmer, Hebrew, or Dutch/Italian directly inside the app (every download is pinned to a commit and verified via SHA-256).
- **Automatic Spoken Language Detection** — No need to switch keyboard layouts or pick a language before speaking; Walkie detects the spoken language from your audio automatically.
- **Hold-to-Talk + Double-Tap Hands-Free** — Hold your shortcut (including **`Fn` / Globe** on macOS, `RightOpt`, `RightCmd`, chords, or `Mouse4`/`Mouse5`) for quick replies, or **tap twice quickly** to latch Hands-Free recording for long dictations. Press **`Esc`** anytime to cancel and discard.
- **Smart Persian/English Tech Text (`Vocabulary Packs` & `Snippets`)** — One-click toggleable vocabulary packs (**AI & LLMs**, **Software, Git & DevOps**, **Brands, Apps & Formats**, **Everyday Tech Loanwords**) automatically convert English proper nouns & technical terms to Latin script (`GitHub`, `GPT`, `Opus`, `Skill`, `repo`, ...) while preserving Persian plurals (`Skill‌ها`, `bug‌ها`) and fixing Persian half-spaces (`می‌تونیم`, `نمی‌دونم`) — 100% offline with zero latency. Add personal custom vocabulary rules and voice snippets too.
- **Per-App Writing Styles (`As spoken` / `Clean` / `Formal`)** — Automatically detects the active app category (**Email**, **Messaging**, **Documents & Notes**, **Code & IDEs**, **Terminals**, **Everything else**) and applies your chosen style. Optional opt-in AI Polish supports local **Ollama** (loopback HTTP) or your own **OpenAI-compatible HTTPS API** (via environment variable — zero plaintext keys on disk).
- **Searchable Local History & Weekly Stats** — View recent dictations, search & filter by app category, copy any dictation with one click, and track weekly word count & words/min locally. Persistent disk storage (`history.json`) is strictly opt-in.
- **Language Lock or Auto-Detect** — Automatically detects spoken language via `tinylid`, or lock directly to Persian (`fa`), English (`en`), or any installed pack to skip re-decoding.
- **Native Desktop Experience** — Modern Sidebar UI on macOS Apple Silicon (macOS 13+, System/Light/Dark appearance, CoreText RTL/LTR preview, floating HUD pill, subtle sound cues, safe plain-text clipboard paste option) and native Win32 experience on Windows x64.

---

## Download & Install

Grab the latest pre-built binaries from the [**GitHub Releases**](https://github.com/Recoba86/Walkie/releases/latest) page.

### Windows (x64)

1. Download `Walkie-vX.Y.Z-windows-x64.zip` and extract it anywhere (keep the `models/` folder next to `Walkie.exe`).
2. Double-click `Walkie.exe`.
3. On first launch, confirm or record your shortcut (default: **`Ctrl+Alt+D`**).
4. Hold your shortcut in any app, speak, and release to type at the caret.

### macOS (Apple Silicon / ARM64, macOS 13+)

1. Download `Walkie-vX.Y.Z-macos-arm64.dmg` (or `.zip`), open it, and drag **Walkie.app** to **Applications**.
2. **First launch (unsigned / ad-hoc builds):** If macOS says the app cannot be verified because it is not notarized with a paid Apple Developer ID, either right-click `Walkie.app` → **Open**, or run once in Terminal:
   ```bash
   xattr -cr /Applications/Walkie.app
   ```
3. On first launch, Walkie opens its **Shortcut & Permissions** setup window:
   - Confirm **`Ctrl+Opt+D`**, pick a preset (`RightOpt`, `RightCmd`, `Mouse4`, etc.), or click **Record Shortcut…** to capture your own.
   - Click **Grant / Settings** for **Microphone** and **Accessibility** (System Settings → Privacy & Security → Accessibility → enable **Walkie**). Walkie automatically detects when Accessibility is enabled — no restart required.
4. Hold your shortcut in any app, speak, and release to type at the cursor.

> **Security note:** Walkie automatically pauses typing when macOS **Secure Event Input** is active (such as password fields) or when focus changes away from the active text field.

---

## Default Shortcuts & Options

| Platform | Default Shortcut | Supported Triggers |
|---|---|---|
| **Windows** | `Ctrl+Alt+D` | Modifier + key, single modifier (`RightCtrl`, `RightAlt`, `RightWin`), `Mouse3`–`Mouse5` |
| **macOS** | `Ctrl+Opt+D` | Modifier + key, single key (`Fn` / Globe, `RightOpt`, `RightCmd`, `RightCtrl`), `Mouse3`–`Mouse5` |

Run `Walkie --help` for optional CLI overrides (`--chord`, `--mode realtime|release`, `--device`, `--beam`, `--threads`, `--dry-run`, `--background`).

Configuration and downloaded language packs are stored in:
- **Windows:** `%APPDATA%\Walkie\`
- **macOS:** `~/Library/Application Support/Walkie/`

---

## Building from Source

Requires **Rust 1.89+** (2024 edition).

### macOS (Apple Silicon)

```bash
# 1. Fetch starter models (pinned commits + SHA-256 verified)
bash tools/fetch-models.sh

# 2. Build release binary (targets macOS 13.0+)
MACOSX_DEPLOYMENT_TARGET=13.0 cargo build --release --bin Walkie

# 3. Run unit tests
cargo test --release --lib

# 4. Build Walkie.app, .zip, and .dmg under dist/
VERSION=v0.1.0 bash tools/bundle-macos.sh
```

### Windows (x64)

```powershell
# 1. Fetch starter models (pinned commits + SHA-256 verified)
pwsh -File tools/fetch_models.ps1

# 2. Build release binary
cargo build --release --bin Walkie

# 3. Run unit tests
cargo test --release --lib
```

---

## Credits & License

- Speech recognition engine & models: [`tinyasr`](https://github.com/dkaraush/tinyasr)
- Spoken language identification: [`tinylid`](https://github.com/dkaraush/tinylid)
- Voice activity detection: Silero VAD

Walkie is licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**. See [LICENSE](LICENSE) for details.
