<div align="center">

[فارسی](README.md) · **English**

<br />

<img src="assets/readme/hero.svg" alt="Walkie — Hold-to-talk offline speech dictation for macOS & Windows" width="100%" />

<br />

**[Download Latest Release](https://github.com/Recoba86/Walkie/releases/latest)** · **[Android (Preview)](#android-preview)** · **[How It Works](#how-it-works)** · **[Features](#features)** · **[Offline Translation](#offline-translation)** · **[History](#history-and-activity)** · **[Install](#install)** · **[Build](#building-from-source)**

</div>

<br />

**Walkie** turns speech into text on **macOS (Apple Silicon)** and **Windows (x64)**. Hold a shortcut, speak in Persian, English or another installed language, and release to type at the cursor. Dictation works offline. Optional AI editing and AI translation send text to your configured provider. Audio stays on your device.

<p align="center">
  <img src="docs/images/walkie-home-mac.png" alt="Walkie Home on macOS with sample data" width="100%" />
</p>

<a id="android-preview"></a>

## Android (Preview)

Walkie for Android (`0.4.1-preview`, `versionCode` 12) is an early preview built locally from source, with no published APK yet and no guarantees of app or device compatibility. Built for **Android 13+ (API 33+, arm64)**, it adds a compact **floating microphone button** (30dp circle without an `X` close badge, up to **3 minutes** per recording) alongside unchanged **Gboard** without replacing or modifying your keyboard. The Persian speech model is bundled inside the app, so nothing is downloaded on first launch.

All Android editions recognize speech locally, without analytics or audio history. All signed previews share the same `applicationId` (`app.walkie.android`) and persistent signing certificate, so installing one updates another in place:

- **Clipboard** (`-clipboard`) and **Full** (default): completely offline with **no `INTERNET` permission** and no API features. The floating microphone menu offers **تبدیل گفتار به متن** (dictate) and **بستن واکی** (close) only. **Full** adds optional Direct Insert (**تایپ مستقیم**) via Android Accessibility.
- **Connected** (`-connected`): uses Clipboard delivery with **no Accessibility** and **no automatic reading** of screen content or the clipboard. It requests `INTERNET` for user-configured HTTPS API editing via the floating menu and manual editor.
- **Assisted** (`-assisted`, opt-in edition): combines Connected's user-configured API editing with Full's optional Direct Insert (**تایپ مستقیم**), plus a **separate consent opt-in** for direct selection editing (**ویرایش متن انتخاب‌شده**) and optional **جایگزینی فوری** in **تنظیمات** (Settings).

**Google Play Protect notice:** Sideloaded builds declaring an Accessibility service (**Full** and **Assisted**) may be blocked by Play Protect, even before enabling any Accessibility mode. Keep device protection enabled — no workarounds are provided; choose **Clipboard** or **Connected** if you want an APK without Accessibility.

**Single Home + Settings layout:** First run and the Home screen stay focused on the floating-mic action (**راه‌اندازی میکروفون** / **روشن کردن میکروفون** / **خاموش کردن**) plus, on **Connected** and **Assisted**, the **ویرایش متن** manual full-screen editor shortcut. All options live under **تنظیمات** (Settings):

- **دیکته (Dictation):** Optional **تایپ مستقیم** switch (**Full** and **Assisted** only, behind a prominent Accessibility disclosure), **پنهان کردن پیش‌نمایش کلیپ‌بورد** (in Clipboard mode, requests masking clipboard previews while keeping the text available to paste), and offline **اصطلاحات انگلیسی** (writes technical terms like GitHub in Latin; starts off).
- **ویرایش و ترجمه (Connected & Assisted only):** **اتصال به سرور** (opens the secure API dialog to configure an OpenAI-compatible HTTPS URL, model, optional key, synthetic test, and the **ویرایش خودکار دیکتهٔ صوتی** voice opt-in, which starts off), **ویرایش خودکار دیکته** quick switch (shown while automatic editing is active so you can turn it off without deleting saved credentials), **ویرایش حداقلی دیکته** (Normal voice cleanup), and **زبان ترجمه** (target language, defaults to English). **Assisted** shows **ویرایش متن انتخاب‌شده** after **تایپ مستقیم** opt-in. Accept the separate disclosure to reveal **جایگزینی فوری** (off by default, valid editable selections only).
- **حریم خصوصی (Privacy):** **دسترسی‌های واکی** to review and grant permissions (and return to Clipboard mode when Direct Insert is active), plus the app version footer (`0.4.1-preview (12)`).

**Floating menu & text editing (no system selection toolbar):** Walkie does **not** add an Android system text-selection toolbar (`PROCESS_TEXT`) action. On **Connected** and **Assisted**, a **single tap** on the idle 30dp floating mic starts recording immediately (up to 3 minutes), while **holding** opens the compact menu with **تبدیل گفتار به متن**, **گفتار و ترجمه به …** (speak Persian and get a tone-preserving translation), **اصلاح گرامر** (grammar), **رسمی‌تر** (formal), **ترجمه به …** (translate, preserving tone), and **بستن واکی**:

- **Connected:** Copy your draft explicitly, hold the floating mic and pick an action to open a compact private paste editor above your app, use the one-tap paste-and-run button, review the preview, and use **کپی و بازگشت** (copy & close) to return to your chat. The Home **ویرایش متن** shortcut opens the manual full-screen editor without needing Microphone, Overlay, or Accessibility permissions.
- **Assisted:** With **تایپ مستقیم** and the separate **ویرایش متن انتخاب‌شده** opt-in enabled, triggering a floating-menu edit reads only the active IME selection via `getSurroundingText(0, 0, 0)` on explicit tap and revalidates before replacing (no Accessibility node or window reading). Preview-and-confirm is the default; **جایگزینی فوری** starts off and applies only to valid editable selections. Whenever direct selection is unavailable (unsupported apps, read-only text, or password/private fields), Assisted falls back to the compact private paste editor.

**Audio never leaves your device.** Only text you explicitly submit — or dictation transcripts when you enable automatic voice editing — is sent to your configured HTTPS provider. [Settings, editing, and privacy details](android/README.md#settings-and-smart-text).

The app runs alongside Gboard. **Microphone** and **Display over other apps** permissions are required only for voice dictation and the floating button (not for the Home manual editor), while **Notifications** is optional. The floating button only appears when you turn it on inside the app.

Choose the dictation delivery mode that matches the permission level you want (**Direct Insert** is available only in **Full** and **Assisted**):

| Mode | What happens | Extra permission | What to be aware of |
| --- | --- | --- | --- |
| **Clipboard (Default)** | Replaces your clipboard with the recognized text so you can paste it manually. | None (no Accessibility needed). | Android's clipboard history or keyboard clipboard and suggestion tools (such as Gboard) may retain or show copied text depending on your settings. |
| **Direct Insert (Optional — Full & Assisted)** | Types text straight at the cursor in compatible text fields via `commitText`. | Requires enabling **تایپ مستقیم** in **تنظیمات** and Android **Accessibility**. | Sensitive system permission. Walkie does not traverse Accessibility nodes, browse windows, or type into recognized password and private fields. In **Assisted**, the separate **ویرایش متن انتخاب‌شده** opt-in reads only the active IME selection via `getSurroundingText(0, 0, 0)` on explicit action and revalidation. If direct insertion fails, Walkie does not automatically copy to the clipboard. |

You can turn off **تایپ مستقیم** in **تنظیمات** anytime (which also clears Assisted's selection-editing consent) or disable Walkie's service in Android **Settings → Accessibility**. Once text is copied or inserted into another app, what Android, your keyboard, or that app does with it is outside Walkie's control.

See [android/README.md](android/README.md) for technical details, build prerequisites, and the manual testing guide.

## How It Works

<p align="center">
  <img src="assets/readme/how-it-works.svg" alt="How Walkie works in 3 steps" width="100%" />
</p>

## Features

<p align="center">
  <img src="assets/readme/features.svg" alt="Walkie key features" width="100%" />
</p>

- **Home** shows the next dictation output, microphone and shortcut.
- **Writing** controls writing styles, AI editing, English spelling, vocabulary and snippets.
- **Translate** lets you choose a voice profile, translate selected text and manage offline packs.
- **History** shows past dictations and weekly activity.
- **Settings** includes general preferences, speech languages, the AI connection and diagnostics.

## Offline Translation

**Translate as you dictate.** Enable switching in **Translate**. Choose **Edit…**, set the engine to **Offline** and the target to a language name or code such as Persian or `fa`, then save. Click **Use now** to start using that profile. Choose **Dictation** in the first row to return to ordinary dictation. Offline translation needs no API key.

**Translate a selection.** The selected-text shortcut and offline packs stay separate from dictation profiles in **Translate**. Enable the optional shortcut, record a different one if desired, and save. Select text in an app and press **Ctrl+Alt+T** on Windows or **Ctrl+Option+T** on Mac. Tap the last key twice within 350 ms to search for another target. Use **Enter** to choose or **Esc** to cancel. Search for **Change source** to correct language detection.

Walkie replaces a verified editable selection. For read-only or changed selections, the result appears with **Copy translation** for 30 seconds. Only choosing Copy changes the clipboard. Apps must expose selected text through their native accessibility or text controls.

[**tinytranslate**](https://github.com/dkaraush/tinytranslate) runs on your device with no API key. The engine supports 82 languages and 6,642 directions. Dictation sources depend on installed speech packs. Regional targets share their base pack. The first translation downloads missing model components from GitHub. No text or audio is sent for translation. For travel, choose **From** and **To** in offline packs and click **Download** (Windows) or **Download pair** (macOS) for each direction you need. **Set default** moves a target to the top of your favorites. Without favorites, Walkie uses the last target or English. **Remove** deletes both directions for that language. The shared core stays until the last pack is removed.

See [offline setup and safety limits](docs/offline-translation.md) and [verification steps](docs/offline-qa.md).

## History and activity

On Windows, use **Ctrl+Tab** to change pages, **Tab** to move between controls and **Enter** or **Space** to activate them. Hold **Shift** to navigate backwards. **Clear history** remains available even when saving is off and the list is empty. Select it twice to confirm, or press **Esc** to cancel.

Open **History** and enable **Save history locally** to keep future dictations on this device. There is no entry count or file size cap. History shows the number of entries, the date and time of each dictation, and your retention policy. Use **Delete** to remove one entry or **Clear History** (with confirmation) to remove all entries and saved activity totals—even if the visible list is empty or saving is currently off. Turning saving back on leaves earlier session-only text off disk.

**Upgrading from a previous version** preserves your retention setting. If History shows **30-day retention** and you want to keep every entry, quit Walkie, set `"history_retention_days": 0` in your configuration file, then reopen Walkie. **No automatic deletion** means entries stay until you delete them. This is the default for new configurations. The file grows as you dictate.

- On macOS, edit `~/Library/Application Support/Walkie/config.json`.
- On Windows, edit `%APPDATA%\Walkie\config.json`.

In **History**, open **Weekly Stats** on Mac or **7-day stats** on Windows to see words, dictations and speaking pace for the last seven days. Hover over a bar or day label to see that day's date and numbers. The seven-day window applies only to the chart. **Partial** means data for that day is incomplete. Summary counts from earlier versions cannot restore discarded text.

## Install

The [**latest release**](https://github.com/Recoba86/Walkie/releases/latest) includes the downloads, release notes and `SHA256SUMS.txt`.

### Windows (x64)

1. Extract `Walkie-vX.Y.Z-windows-x64.zip` anywhere (keep `models/` next to `Walkie.exe`).
2. Run `Walkie.exe` and pick or capture your shortcut (default: `Ctrl+Alt+D`, or any single key like `RightCtrl` / `PgDn`).
3. Hold your key to speak and release to type — or double-tap for **Hands-Free** (`Esc` cancels).
4. **Full keyboard navigation on Windows:** Use `Ctrl+Tab` to switch pages, `Tab` / `Shift+Tab` to move focus, `Enter` or `Space` to activate, and `Esc` to cancel confirmations.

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

Strictly **off by default**. Walkie's offline `Clean` engine already fixes Persian half-spaces (ZWNJ) and technical terms (`GitHub`, `Opus`, `PR`, …) on your device.

- **AI connection (`Settings → AI connection`) &amp; AI Polish (`Writing`):** Configure any OpenAI-compatible HTTPS Base URL or local Ollama, set a custom Polish `Timeout (1–60 s)`, and verify with **Test Connection** in **Settings → AI connection**. API keys are scoped per provider/destination outside `config.json` (a `0600` file on macOS, Credential Manager on Windows). In **Writing**, choose **Off**, **Normal**, **Formal only** or **Clean + Formal** for **AI Polish**. With English spelling enabled, the model handles technical terms for those styles (built-in packs stay offline / fallback).
- **Keep your wording.** Select **Dictation** in **Translate**, set your app category to **Clean** in **Writing**, and choose **Normal** under **AI Polish**. Walkie asks the configured model to fix clear recognition errors, spacing and punctuation while preserving tone, repetitions and self-corrections. Formal and As spoken stay offline in this mode. **Formal only** rewrites just Formal categories. **Clean + Formal** also removes fillers and false starts in Clean categories. If the provider fails, Walkie uses the offline version.
- **Voice snippets.** When a snippet expands in ordinary dictation, that entire utterance skips AI Polish so the expansion stays local and retains its exact formatting. Translation profiles run separately.
- **AI diagnostics (`Settings → AI diagnostics`):** Track average latency, success rate, timeouts/errors, smart Polish timeout suggestions, and the last 100 AI requests (metadata only — no spoken text or API keys stored).
- **Live Translation** in **Translate** works independently of AI Polish. Check the active output and processing route before dictating. AI profiles send text to your provider. **Fn+B** on Mac or **Ctrl+Alt+B** on Windows cycles through dictation and enabled profiles included in the cycle. You can still select enabled profiles outside the cycle with **Use now**, the system menu or a direct shortcut. [Translation guide](docs/offline-translation.md)
- **Safety &amp; Recovery:** `Esc` cancels insertion, even while the AI answer is still on its way; protected/password fields never send or save history (on Windows only standard Win32 password fields are recognised, not those inside browsers and Electron apps); and provider errors can be retried within 60 s via **Retry Translation** or copied from **History**.

</details>

<details>
<summary><strong>Shortcuts, CLI &amp; Storage Paths</strong></summary>

- **Writing:** Configure **Styles**, **Vocabulary** replacements, **Snippets** (typed exactly as written, line breaks included), **English words**, and the **AI Polish** mode (**Off** / **Normal** / **Formal only** / **Clean + Formal**).
- **Speech recognition.** Manage language packs in **Settings → Speech languages**. Persian and English are bundled. Use **Check Model Updates** in **Settings** to check for verified updates without restarting Walkie.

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

<details>
<summary><strong>Android (Preview · Android 13+ arm64) — Show build commands</strong></summary>

Building from source requires Android SDK 36, JDK 17+, Android NDK, the included Gradle wrapper, and Rust with the `aarch64-linux-android` target. Build dependencies and the bundled Persian model are downloaded on your build machine during preparation, with no first-run model download in any edition. See [android/README.md](android/README.md) for full prerequisites and manual testing steps.

```bash
cd android
scripts/prepare-native.sh
./gradlew :app:assembleFullDebug
```

Pass `--clipboard` (offline, no Accessibility), `--connected` (clipboard delivery with optional user-configured online editing, no Accessibility), `--assisted` (opt-in edition with Direct Insert, separate IME selection editing, and online editing), or `--full` (default, offline with optional Direct Insert) to select an edition. The helper prepares missing native files automatically. Debug builds have a separate app ID.

```bash
cd android
scripts/build-apk.sh --debug
```

For in-place updates starting with 0.1.2-preview, use `scripts/build-apk.sh --preview` on the signing Mac. See [preview signing and migration](android/README.md#updating-the-signed-preview).

</details>

---

## Acknowledgments & License

- Special thanks to **[@Extellligence](https://github.com/Extellligence)** for the initial idea, early core contributions, offline translation integration, and the Windows Studio refresh.
- Speech &amp; translation engines: [`tinyasr`](https://github.com/dkaraush/tinyasr) · [`tinylid`](https://github.com/dkaraush/tinylid) · [`tinytranslate`](https://github.com/dkaraush/tinytranslate) (`Apache-2.0`) · Silero VAD
- Persian UI typography: [`Vazirmatn`](https://github.com/rastikerdar/vazirmatn) (`SIL OFL 1.1`)

Licensed under **GPL-3.0-or-later** — see [LICENSE](LICENSE).
