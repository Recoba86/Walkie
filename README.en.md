> **Language:** [فارسی](README.md) | **English**

# Walkie

**Hold-to-talk offline speech dictation for Windows and macOS (Apple Silicon).**

Hold a shortcut in any application, speak naturally in Persian, English, or any installed language pack, and release — Walkie types the text right at your cursor. Everything runs **100% locally on your CPU** with zero mandatory cloud APIs or telemetry.

---

## Features

- **100% Offline & Private Core** — Powered by [`tinyasr`](https://github.com/dkaraush/tinyasr), [`tinylid`](https://github.com/dkaraush/tinylid), and Silero VAD running directly in Rust. Audio never leaves your device.
- **Persian & English Out of the Box** — Ships with the `en-fa` model, Silero VAD, and spoken language detector bundled.
- **11 One-Click Downloadable Language Packs** — Add Russian/Ukrainian, Chinese, Spanish/Portuguese, French/German, Arabic, Indonesian/Malay, Hindi/Marathi/Urdu, Turkish/Azerbaijani, Khmer, Hebrew, or Dutch/Italian directly inside the app (every download is pinned to a commit and verified via SHA-256).
- **Automatic Spoken Language Detection or Language Lock** — Detects spoken language automatically via `tinylid`, or lock directly to Persian (`fa`), English (`en`), or any installed pack to skip re-decoding.
- **Hold-to-Talk + Double-Tap Hands-Free** — Hold your shortcut (including **`Fn` / Globe** on macOS, `RightOpt`, `RightCmd`, chords, or `Mouse4`/`Mouse5`) for quick replies, or **tap twice quickly** to latch Hands-Free recording for long dictations. Press **`Esc`** anytime to cancel and discard.
- **Smart Persian/English Tech Text (`Vocabulary Packs` & `Snippets`)** — One-click toggleable vocabulary packs (**AI & LLMs**, **Software, Git & DevOps**, **Brands, Apps & Formats**, **Everyday Tech Loanwords**) automatically convert English proper nouns & technical terms to Latin script (`GitHub`, `GPT`, `Opus`, `Skill`, `repo`, …) while preserving Persian plurals (`Skill‌ها`, `bug‌ها`) and fixing Persian half-spaces (`می‌تونیم`, `نمی‌دونم`) — 100% offline with zero latency. Add personal custom vocabulary rules and voice snippets too.
- **Per-App Writing Styles (`As spoken` / `Clean` / `Formal`)** — Automatically detects the active app category (**Email**, **Messaging**, **Documents & Notes**, **Code & IDEs**, **Terminals**, **Everything else**) and applies your chosen style.
- **Optional Custom AI Polish (Any OpenAI-Compatible API or Local Server)** — Strictly **off by default**. Connect **any custom OpenAI-compatible Base URL + API Key + Model** (your own gateway/proxy, OpenAI, OpenRouter, DeepSeek, Groq, or local Ollama / LM Studio) with one-click quick presets and a built-in **Test Connection** button. API keys are stored securely outside `config.json` (Windows Credential Manager on Windows, owner-only `0600` local secret file on macOS) and never logged.
- **Searchable Local History & Weekly Stats** — View recent dictations, search & filter by app category, copy any dictation with one click, and track weekly word count, words/min, and a 7-day bar chart locally. Persistent disk storage (`history.json`) is strictly opt-in.
- **Modern Native Desktop UI on Both Platforms** — Native AppKit sidebar window on macOS (System/Light/Dark appearance, CoreText RTL/LTR Persian/English preview, floating HUD pill, subtle sound cues) and custom per-pixel antialiased dark UI on Windows x64.

---

## Download & Install

Grab the latest pre-built binaries from the [**GitHub Releases**](https://github.com/Recoba86/Walkie/releases/latest) page.

### Windows (x64)

1. Download `Walkie-vX.Y.Z-windows-x64.zip` and extract it anywhere (keep the `models/` folder next to `Walkie.exe`).
2. Double-click `Walkie.exe`.
3. On first launch, confirm or capture your shortcut (default: **`Ctrl+Alt+D`**).
4. Hold your shortcut in any app, speak, and release to type at the cursor — or tap twice quickly for **Hands-Free** mode (`Esc` cancels).

---

### macOS (Apple Silicon / ARM64, macOS 13+)

1. Download `Walkie-vX.Y.Z-macos-arm64.dmg` (or `.zip`), open it, and drag **Walkie.app** into **Applications**.
2. **Important — First Launch (Ad-Hoc Signed Open-Source Build):**
   Walkie is free and open-source, so its GitHub Release builds are ad-hoc signed rather than notarized with a paid Apple Developer ID. On first launch, macOS Gatekeeper may show *"Walkie cannot be opened because the developer cannot be verified"* or *"Walkie is damaged and can't be opened"*.

   To allow it once:
   - **Option A (Terminal — fastest & works on macOS Sequoia/Sonoma):**
     Open **Terminal** and run:
     ```bash
     xattr -cr /Applications/Walkie.app
     ```
     Then open **Walkie** normally from Applications or Spotlight.
   - **Option B (GUI):**
     Right-click (or `Control`-click) `Walkie.app` in **Applications** → click **Open** → click **Open** in the dialog. (If blocked on macOS Sequoia, go to **System Settings → Privacy & Security**, scroll down, and click **Open Anyway** next to Walkie.)

3. **Grant Required macOS Permissions:**
   On first launch, Walkie opens its **Shortcut & Permissions** setup window:
   - **Microphone:** Click **Grant / Settings** to allow Walkie to record your voice locally.
   - **Accessibility:** Open **System Settings → Privacy & Security → Accessibility** and toggle **Walkie** ON (required to listen for your global push-to-talk shortcut and type into other apps). Walkie detects Accessibility automatically — **no restart required**.
   - *(Tip: If you upgrade `Walkie.app` to a new version and the shortcut stops responding, remove Walkie from the Accessibility list with `-` and add `/Applications/Walkie.app` again.)*

4. **Using the `Fn` (Globe 🌐) Key on macOS (Recommended Single-Key Shortcut):**
   If you pick **`Fn` (Globe)** as your push-to-talk key, configure macOS once so pressing `Fn` does not open the Emoji picker or switch keyboards:
   - Open **System Settings → Keyboard**
   - Set **"Press 🌐 key to"** → **`Do Nothing`**

5. Hold your shortcut in any app, speak, and release to type at the cursor — or **tap twice quickly** for **Hands-Free** mode (`Esc` cancels).

> **Privacy & Security note:** Walkie automatically pauses typing (and never sends text to AI Polish) when macOS **Secure Event Input** is active (such as password fields) or when focus changes away from the active text field.

---

## Optional Custom AI Polish (BYOK / Custom Base URL / Local Ollama)

Walkie's offline `Clean` engine already fixes Persian half-spaces (`می‌تونیم`), punctuation, and technical terms (`GitHub`, `GPT`, `Opus`, `Skill`) with zero latency. If you also want an LLM to rewrite colloquial speech into polite formal Persian/English (`Formal` style) or enhance `Clean` style:

1. Open Walkie → **AI Polish** tab (on macOS: sidebar **⚡ AI Polish**; on Windows: **AI Polish** tab → **Configure Custom API…**).
2. Enable **AI Polish** (and optionally **Also enhance Clean style**).
3. Pick a **Quick Preset** (`OpenAI`, `OpenRouter`, `DeepSeek`, `Groq`, `Ollama`, `LM Studio`) **or** enter any **custom OpenAI-compatible Base URL** (for example `https://your-gateway.example.com/v1` or `http://127.0.0.1:11434/v1` — `/chat/completions` is added automatically).
4. Enter your **Model** name and paste your **API Key** (masked input; optional for local Ollama).
5. Click **Test Connection** to verify latency and response live, then click **Save**.

**Security guarantees:**
- **Off by default** — nothing is ever sent over the network unless you explicitly enable AI Polish.
- **No plaintext keys in `config.json`** — API keys are stored in **Windows Credential Manager** on Windows and an owner-only (`0600`) local secret file on macOS (or read from an optional environment variable fallback).
- **Strict transport & timeout guards** — Remote custom APIs require `https://` (private/loopback IPs and redirects blocked; IP pinned on macOS), local servers are restricted to `127.0.0.1` / `localhost`, and every live dictation call is capped at **3.5 seconds** with silent fallback to offline `Clean` on any failure.

---

## Default Shortcuts & Storage

| Platform | Default Shortcut | Supported Triggers |
|---|---|---|
| **Windows** | `Ctrl+Alt+D` | Modifier + key, single right modifier (`RightCtrl`, `RightAlt`, `RightWin`), `Mouse3`–`Mouse5` |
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
VERSION=v0.2.1 bash tools/bundle-macos.sh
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


## Contributors

- [Extellligence](https://github.com/Extellligence)
