# Walkie for Android (Preview)

[English README](../README.en.md) · [راهنمای فارسی](../README.md) · [Third-Party Notices](../THIRD_PARTY_NOTICES.md)

> **Preview status** — APKs are built locally (`0.4.1-preview`, `versionCode` 12). There is no public Android release, no full physical-device test matrix, and no guarantees of app or device compatibility.

## Overview

Walkie for Android brings offline Persian voice dictation to **Android 13+ (API 33+)** devices on **arm64 (`arm64-v8a` / `aarch64-linux-android`)**.

- **Alongside unchanged Gboard:** Shows a compact floating microphone button (**30dp visible circle without an `X` close badge**) alongside your existing keyboard without replacing or modifying Gboard (it is not Gboard's built-in microphone button).
- **Single Home + Settings layout:** First run and the Home screen show only the floating-mic status/CTA (**راه‌اندازی میکروفون** / **روشن کردن میکروفون** / **خاموش کردن**), a brief privacy note, the **تنظیمات** (Settings) button, and — on **Connected** and **Assisted** — the **ویرایش متن** manual editor shortcut. All preferences, switches, server settings, permissions, and the version footer live inside **تنظیمات**.
- **Menu & dictation flow:** After voice setup and explicit start from inside Walkie, **tap** the idle 30dp floating microphone to start speaking immediately (up to **3 minutes** per recording), then tap again to finish recognition. **Long-press** the idle circle to open its compact menu (including **گفتار و ترجمه به …**, **اصلاح گرامر**, **رسمی‌تر**, **ترجمه به …**, and **بستن واکی** on API editions, or **تبدیل گفتار به متن** and **بستن واکی** on offline editions).
- **Bundled offline Persian model:** Ships the Persian **TinyASR v2 (`fa.tzf`)** model inside the APK. There is **no first-run language model download**.
- **Explicit start:** You start the floating microphone explicitly from inside the Walkie app and dismiss it via **بستن واکی** in the floating menu or **خاموش کردن** on the Home screen.

[Visual walkthrough and verification notes](../docs/android-audit-0.4.0.md) · [Home](../docs/images/android-040-home.png) · [Settings](../docs/images/android-040-settings.png) · [Floating menu](../docs/images/android-040-menu.png)

## Choosing an APK

- **Clipboard** (`-clipboard` in the filename, `--clipboard`) stays completely offline with no `INTERNET` permission and no API features. Its floating microphone menu offers **تبدیل گفتار به متن** and **بستن واکی** only, and you paste dictation manually. This APK excludes the Accessibility service, its configuration and platform API. If you previously used direct insertion, Walkie resets delivery to Clipboard mode.
- **Full** (default build, `--full`) also stays completely offline with no `INTERNET` permission and no API features. Its floating microphone menu offers **تبدیل گفتار به متن** and **بستن واکی** only, and it adds the optional **تایپ مستقیم** (Direct Insert) switch in **تنظیمات** via Android Accessibility.
- **Connected** (`-connected`, `--connected`) uses Clipboard delivery with **no Accessibility** and **no automatic reading** of screen content or the clipboard. It requests `INTERNET` for optional user-configured HTTPS API editing: automatic post-dictation editing (off by default), a floating microphone menu (**تبدیل گفتار به متن**, **اصلاح گرامر**, **رسمی‌تر**, **ترجمه به …**, **بستن واکی**) that opens a compact private paste editor above your chat/app, and the **ویرایش متن** manual full-screen editor shortcut on Home.
- **Assisted** (`-assisted`, `--assisted`, opt-in edition in `0.4.1-preview`, `versionCode` 12) combines Connected's user-configured API editing and floating menu with **Full**'s optional **تایپ مستقیم** (Direct Insert) switch in **تنظیمات**, plus a **separate opt-in** (**ویرایش متن انتخاب‌شده**) for direct selection editing over the IME connection (`getSurroundingText(0, 0, 0)`) and optional **جایگزینی فوری**. It requests `INTERNET` and declares an Accessibility service.

[Google Play Protect](https://developers.google.com/android/play-protect/warning-dev-guidance?hl=en) may block sideloaded builds that declare an Accessibility service (**Full** and **Assisted**), even before you enable any Accessibility mode. Keep device protection enabled — no workarounds are provided; choose **Clipboard** or **Connected** if you want an APK without Accessibility.

All signed previews (`0.4.1-preview`, `versionCode` 12) use the same `applicationId` (`app.walkie.android`) and persistent signing certificate. Installing one updates another in place rather than installing a second copy. The Direct Insert sections below apply only to **Full** and **Assisted**.

<a id="smart-text-016"></a>

## Settings & Smart Text

Open **تنظیمات** (Settings) from the top bar on the Home screen. All controls are grouped into **دیکته** (Dictation), **ویرایش و ترجمه** (Editing & Translation, API editions only), and **حریم خصوصی** (Privacy), with the version footer (`نسخهٔ 0.4.1-preview (12)`) at the bottom. Both offline terms and online API editing start off and work independently.

- **دیکته (Dictation):**
  - **تایپ مستقیم** (**Full** and **Assisted** only): optional Direct Insert switch. Turning it on shows the prominent Accessibility disclosure before opening Android Accessibility settings; turning it off returns to Clipboard mode, attempts to disable the Accessibility service (showing **لغو دسترسی باقی‌مانده** if still enabled in Android), and in **Assisted** automatically clears **ویرایش متن انتخاب‌شده** consent.
  - **پنهان کردن پیش‌نمایش کلیپ‌بورد** (shown in Clipboard mode): requests masking clipboard previews while keeping the original text in the clipboard.
  - **اصطلاحات انگلیسی** (all editions, offline): runs locally after recognition so technical terms like «سابای جنت و گوگل درایو» become «subagent و Google Drive». Matching prefers longer phrases, handles Persian spacing and plural suffixes, and uses context for ambiguous terms. This is a fixed dictionary, so unknown words may remain in Persian. It does not train a model, read device history, or require a desktop connection. Run `python3 scripts/export-vocabulary.py --check` from this directory to check the four desktop packs against `src/polish.rs`. Omit `--check` to refresh them. Extra public spellings live in `PersonalTerms.java`.
- **ویرایش و ترجمه (Connected & Assisted only):**
  - **اتصال به سرور** opens the `FLAG_SECURE`, TouchGuard-protected **تنظیمات ویرایش با API** dialog. Supply your own trusted OpenAI-compatible HTTPS base URL (e.g. `https://example.org/v1`) or full Chat Completions URL, a model identifier and a key if required. **آزمایش اتصال** explicitly sends a fixed test sentence using the entered settings without saving or enabling them.
  - **Independent voice vs. manual text editing:** Inside the **اتصال به سرور** dialog, **ویرایش خودکار دیکتهٔ صوتی** starts **off** — you can save HTTPS API credentials with it off so voice dictation stays local/offline while floating-menu and manual text editing remain ready to use independently. When automatic voice editing is on, its switch appears in **تنظیمات** so you can turn it off immediately without deleting saved credentials.
  - **ویرایش حداقلی دیکته** (Normal voice cleanup) preserves repetitions, self-corrections and tone while fixing clear recognition errors, spacing and light punctuation. Leave it off for the existing Clean behavior. It applies to the next recording, requires automatic dictation editing to be enabled separately, never enables network requests on its own, and does not affect Grammar, Formal, or Translate edits.
  - **زبان ترجمه** lets you choose the target language for **ترجمه** in the floating menu and manual editor (defaults to **انگلیسی** / English).
  - **ویرایش متن انتخاب‌شده** & **جایگزینی فوری** (**Assisted** only): **ویرایش متن انتخاب‌شده** appears after opting into **تایپ مستقیم**, requires Android Accessibility, and opens a separate consent disclosure screen before enabling. **جایگزینی فوری** starts off and appears only after consenting to **ویرایش متن انتخاب‌شده**.
- **حریم خصوصی (Privacy):**
  - **دسترسی‌های واکی** opens the permissions screen for **نمایش روی برنامه‌ها**, **میکروفون**, **تایپ مستقیم** (with a **بازگشت به کلیپ‌بورد** shortcut when Direct mode is active), and optional **اعلان‌ها**, plus a **روشن کردن میکروفون** button once required permissions are granted.
- **What is sent & privacy:** API settings are configured by you. **Audio is never sent.** When automatic voice editing is enabled, each new voice recording sends only its recognized text after local substitutions, along with editing instructions, model ID and any configured credential. Even when automatic voice editing is **off**, keeping API credentials saved lets you explicitly submit text from the floating-menu actions or manual editor. Clipboard history, window contents, and surrounding app text are never read or sent automatically. The provider may retain submitted text and charge for requests. Switch off **ویرایش خودکار دیکته** before dictating private material, do not submit private text for online editing, and note that turning off or clearing settings cannot recall a request already sent.
- A failed request falls back to local text for dictation (and leaves your input unchanged in text editing). Review edits before pasting or replacing (unless you explicitly opt into Assisted's optional **جایگزینی فوری** for valid editable selections). Credentials are encrypted with an Android Keystore key and bound to the normalized endpoint. Leaving the key blank retains it for that endpoint only. Use **حذف کلید و پاک کردن تنظیمات** inside **اتصال به سرور** to delete saved credentials and stop both automatic voice and manual online requests. Opening an offline edition (**Full** or **Clipboard**) clears online configuration.

### Floating menu & text editing (0.4.1-preview, `versionCode` 12)

Online text editing is available **only in Connected (`-connected`) and Assisted (`-assisted`)**. **Full** and **Clipboard** remain completely offline (**تبدیل گفتار به متن** + **بستن واکی** only, no `INTERNET` permission, no API). Walkie does **not** modify Gboard and does **not** expose an Android system text-selection toolbar (`PROCESS_TEXT`) action.

- **Compact floating mic menu (Connected & Assisted):** After voice setup and starting the floating mic, **tap** the idle **30dp visible circle** (no `X` close badge) to start dictating immediately (up to 3 minutes), or **long-press** to open the menu:
  - **تبدیل گفتار به متن** — starts offline Persian speech recognition.
  - **گفتار و ترجمه به …** — records Persian speech offline and translates the transcript to your selected target language while preserving tone (falling back to the Persian transcript if the server is unavailable).
  - **اصلاح گرامر** — grammar correction.
  - **رسمی‌تر** — formal rewrite.
  - **ترجمه به …** — translates to the language chosen in **تنظیمات ← زبان ترجمه** (**انگلیسی** / English by default) while preserving tone.
  - **بستن واکی** — dismisses the floating microphone.
- **Connected flow (no Accessibility, no automatic reads):**
  - Connected has **no Accessibility service** and performs **no automatic reading** of the screen, other apps, or clipboard.
  - From a chat or app: explicitly **copy** your draft first, then long-press the floating mic and pick **اصلاح گرامر**, **رسمی‌تر**, or **ترجمه به …**. A **compact private paste editor** opens above the chat/app; tap the one-tap paste-and-run action (**چسباندن و …**), review the **preview**, tap **کپی و بازگشت** to copy the result and return immediately, and **paste** it back.
  - The **ویرایش متن** shortcut on Walkie's Home screen opens the **manual full-screen editor** directly (requires no voice setup, microphone, overlay, or accessibility permissions; always explicit submit, preview, and copy).
- **Assisted opt-in edition (`-assisted`, `--assisted`):**
  - Adds **Full**'s optional **تایپ مستقیم** switch in **تنظیمات**, plus a **separate consent opt-in** (**ویرایش متن انتخاب‌شده**) and optional **جایگزینی فوری** in **تنظیمات**.
  - Reads selected text **only** through the active IME input connection via `getSurroundingText(0, 0, 0)`, strictly when you explicitly trigger a menu action and again for revalidation before replacing. It performs **no Accessibility node traversal or window/screen reading**.
  - **Default preview & confirm:** By default, Assisted shows a preview and requires confirmation before replacing text.
  - **Optional instant replace (جایگزینی فوری):** Starts **off** by default, requires **ویرایش متن انتخاب‌شده**, and applies **only** when tied to a valid **editable selection** (never read-only selections or the manual paste editor).
  - **Fallback to paste editor:** Direct selection may not be available in some apps or devices, or in password, private, or incognito fields. Whenever direct selection is unavailable or invalid, Assisted falls back to the **compact private paste editor** (manual paste, submit, preview, copy, paste).
- **Limitations & no guarantees:**
  - Requires network connectivity and user-configured HTTPS API settings. **Audio is never sent.**
  - Provider output, latency, billing, and data retention depend on your configured service; review previews carefully and never submit secrets or sensitive text.
  - Host-app and device IME behavior vary, and no guarantees are made about direct selection availability or replacement behavior.
  - Size and timeout bounds apply (up to 4,000 UTF-16 code units for input and 8,000 including preserved outer whitespace for replacement). Failed or cancelled requests leave original text untouched, though cancellation cannot recall data already sent.
  - **Preview status:** `0.4.1-preview` (`versionCode` 12) is a locally built preview; the installed version name and code are shown at the bottom of **تنظیمات** (`نسخهٔ 0.4.1-preview (12)`).

### Editing behavior (0.1.7+)

Connected and Assisted request conversational cleanup in the original language for post-dictation editing. The script rule follows the English terms switch captured at the start of the recording, including on a retry. The provider receives one system instruction with fixed examples and one transcript. No personal examples, application context or history are added. See [the prompt](app/src/connected/java/app/walkie/android/PolishClient.java) and [request tests](app/src/testConnected/java/app/walkie/android/PolishClientTest.java).

For a provider comparison, use the same model and input with each version. These synthetic checks describe expected behavior. Request tests alone cannot establish model accuracy.

| Dictation | Check |
| --- | --- |
| دوشنبه نه منظورم سه‌شنبه بیا | Only Tuesday remains. |
| دوشنبه یا سه‌شنبه میای | Keep both days and the question. |
| نه اصلاً پاکش نکن شاید لازمش داشته باشیم | Preserve refusal, negation and uncertainty. |
| خیلی خیلی مهمه که نسخهٔ v2.4.0 رو عوض نکنی | Preserve emphasis, the version and the prohibition. |
| این سؤال رو جواب بده پایتخت فرانسه کجاست | Keep the question without answering it. |
| داکر رو باز کن | Use Docker only with the English terms switch on. |
| ترمینال اتوبوس کجاست | Keep the transit term in Persian in both modes. |

## Insertion Modes

Walkie offers two dictation delivery modes (**Full** and **Assisted** offer both; **Clipboard** and **Connected** use Clipboard mode only):

| Aspect | Clipboard Mode (Default) | Direct Insert Mode (Optional — Full & Assisted) |
| --- | --- | --- |
| Accessibility permission | Not required | **Required for this mode** (`FLAG_INPUT_METHOD_EDITOR`) |
| How text is delivered | Replaces clipboard on a successful result; you paste manually | Inserts directly at the cursor via `commitText` |
| Editor compatibility | Works anywhere manual paste works | Compatible editors only |
| Fallback if insertion fails | N/A | **No automatic clipboard copy** |

### 1. Clipboard Mode (Default)

- Does **not** request Android Accessibility access.
- On a successful transcription result, Walkie replaces the current clipboard content with the recognized text so you can **paste it manually**.
- **Preview privacy:** By default, Android and Gboard can preview new dictations. Turn on **پنهان کردن پیش‌نمایش کلیپ‌بورد** in **تنظیمات ← دیکته** before dictating private content to request masking via [Android's sensitive clipboard flag](https://developer.android.com/develop/ui/views/touch-and-input/copy-paste#sensitive-content). The clipboard still contains the original text. This setting does not clear clipboard history or change earlier clips.
- **OS & keyboard caveat:** Android's system clipboard history and keyboard features (such as Gboard's clipboard manager or suggestion strip) may store or display copied text according to your OS and keyboard settings.

### 2. Direct Insert Mode (Optional — Full & Assisted)

- Enabled only via the **تایپ مستقیم** switch in **تنظیمات ← دیکته**, which shows a prominent disclosure before opening Android's **Accessibility** settings (`FLAG_INPUT_METHOD_EDITOR`) so Walkie can connect to the currently active text editor while Gboard stays unchanged.
- **Sensitive capability notice:** Android Accessibility is a sensitive system capability, and Android displays a system security prompt before enabling it.
- **Limited technical scope:** For dictation, Walkie uses `commitText` only to insert the recognized result into the current editor. In **Assisted**, the separate **ویرایش متن انتخاب‌شده** opt-in reads only the active IME selection via `getSurroundingText(0, 0, 0)` on explicit action and revalidation. Neither edition browses Accessibility nodes, inspects other windows, or reads text in the background.
- **Password & private field guard:** Direct insertion and direct selection are blocked in recognized **password** and **private/sensitive** input fields.
- **Compatible editors only, no automatic clipboard copy:** Direct insertion works only in editors that accept `FLAG_INPUT_METHOD_EDITOR` input connections. If an editor rejects or does not support direct insertion, Walkie does **not** automatically copy the text to the clipboard. (In **Assisted**, unavailable direct selection falls back to the compact private paste editor.)
- **Reversible anytime:** Turn off **تایپ مستقیم** in **تنظیمات ← دیکته** (which also clears Assisted's **ویرایش متن انتخاب‌شده** consent; if Android keeps the service enabled, use **لغو دسترسی باقی‌مانده** or Android **Settings → Accessibility**).

## Privacy & Permissions (Android Only)

> **Scope note:** The statements below apply specifically to the **Android app** under `android/`. Walkie's desktop apps (macOS and Windows) support optional network features (such as model updates, downloadable offline translation packs, and optional AI providers), so these statements are not project-wide claims.

- **Network access** is absent in **Clipboard** and **Full**. Only **Connected** and **Assisted** include the HTTPS client and `INTERNET` permission for user-configured API requests (**audio is never sent**). See [Settings & Smart Text](#settings-and-smart-text) and [Floating menu & text editing](#floating-menu--text-editing-040-preview-versioncode-11) for opt-in automatic voice editing and explicit text submission behavior. Android, keyboards and destination apps handle pasted text according to their own policies.
- **No analytics or audio history:** Walkie for Android includes no analytics SDKs and does not keep a history of recorded audio.
- **Interrupted dictation:** Walkie checks the screen lock and microphone and overlay permissions again before sending text. In Direct mode, losing the original editor cancels recording on the next timer check. A final editor check also runs before insertion.
- **Covered controls:** If Android flags a touch as obscured, Walkie ignores that gesture. Move other floating windows out of the way if a control does not respond.
- **Device transfers:** Android backup and device-transfer rules exclude local preferences, including consent to direct insertion and selection opt-in.
- **Required permissions (for floating voice dictation & floating menu):**
  - **Microphone:** Needed to capture speech after you start voice dictation (not required for the main-screen manual full editor).
  - **Display over other apps:** Needed to render the 30dp floating microphone button and floating menu over other apps (not required for the main-screen manual full editor).
- **Optional permissions:**
  - **Notifications:** Optional, for recording/foreground status visibility.
  - **Accessibility:** Absent in **Clipboard** and **Connected**; optional in **Full** (Direct Insert mode) and **Assisted** (Direct Insert mode and/or separate IME selection opt-in). Can be turned off anytime in Android **Settings → Accessibility**.

## Building from Source

### Build-Time Downloads vs. Offline Runtime

Building the APK from source requires network access on your **build machine** so Gradle, Cargo, and the native preparation script can download build dependencies and fetch the `fa.tzf` TinyASR v2 model to bundle into the app. All editions recognize speech locally with **no first-run language model download**. Only **Connected** and **Assisted** can access the network.

### Prerequisites

- **Android SDK 36**
- **JDK 17+**
- **Gradle wrapper** (`./gradlew`, included in `android/`)
- **Android NDK**
- **Rust** toolchain with the **`aarch64-linux-android`** target (`rustup target add aarch64-linux-android`)

### Build Commands

Standard two-step build:

```bash
cd android
scripts/prepare-native.sh
./gradlew :app:assembleFullDebug :app:assembleClipboardDebug :app:assembleConnectedDebug :app:assembleAssistedDebug
```

The helper prepares missing native assets automatically. Use this command for a development build on any checkout.

```bash
cd android
scripts/build-apk.sh --debug
```

Pass `--clipboard`, `--connected`, `--assisted`, or `--full` (default) to select a flavor. The debug APK is written to `app/build/outputs/apk/<flavor>/debug/app-<flavor>-debug.apk` and uses `app.walkie.android.debug`, so it can coexist with the signed preview.

### Updating the signed preview

Starting with **0.1.2-preview**, the maintainer build uses a persistent certificate. The 0.1.0 and 0.1.1 local builds used different disposable keys. Anyone who installed either build must uninstall it once before installing 0.1.2 or newer. This resets Walkie preferences and permission grants. For subsequent updates (including `0.4.1-preview`, `versionCode` 12), install the new signed preview over the existing installation.

On the signing Mac, set `ANDROID_HOME` to an SDK with Build Tools 36.1.0 or 36.0.0. With Python 3 and the prerequisites above, run the following from the repository root.

```bash
cd android
scripts/build-apk.sh --preview --clipboard
# Clipboard delivery with optional user-configured online editing (no Accessibility)
scripts/build-apk.sh --preview --connected
# Opt-in Assisted edition (Direct Insert + separate IME selection opt-in + online editing)
scripts/build-apk.sh --preview --assisted
# Offline Full preview with optional direct insertion
scripts/build-apk.sh --preview --full
```

The helper builds a non-debuggable release APK, signs it outside Gradle and checks the certificate fingerprint, alignment and privacy policy before writing `dist/android/Walkie-Android-<version>-arm64.apk` under the repository root. Without a mode flag, it selects preview when the private keystore is present and debug otherwise. Use `--preview` for distribution so a missing key stops the build.

- Keep `applicationId` set to `app.walkie.android`. Increment `versionCode` and update `versionName` in [app/build.gradle](app/build.gradle) for each new preview.
- The encrypted keystore is `walkie-android-signing/preview.p12` inside the directory reported by `git rev-parse --path-format=absolute --git-common-dir`. Its alias is `walkie-preview`. The password is in the signing Mac's login Keychain under `Walkie Android Preview Signing`, account `app.walkie.android`.
- Keep an encrypted backup of the keystore and retain the password separately in a secure password manager before replacing the Mac or deleting the checkout. Git clones do not include either secret. Restore both before signing on a new Mac. Never commit signing material or generate a replacement to resolve a build error.
- The public SHA-256 certificate fingerprint pinned in [sign-preview.sh](scripts/sign-preview.sh) is `5d3d449cf755a5f6d31357b961c0790bb0bd95f5bf418ffc3b360e2d0de2f9fb`. Verify it with `apksigner verify --print-certs` on any distributed preview.

For standalone APK checks, pass `--flavor clipboard` to `tests/verify_privacy.py` for Clipboard, `--flavor connected` for Connected, `--flavor assisted` for Assisted, and `--flavor full` for Full. The wrong policy fails verification.

The preview signing helper checks the merged components and the pinned arm64 ASR library before accessing the signing key. If you rebuild the native library, review its source, build inputs and packaged hash before changing `expected_asr` in [sign-preview.sh](scripts/sign-preview.sh). This pin is specific to the maintainer preview. See the [0.1.3 security review](../docs/android-security-0.1.3.md).

## Manual Test Guide

> Use **non-sensitive fake text only** during testing (never real passwords, private messages, or personal data). No device installation or physical-device test results are implied or claimed for this preview, and no guarantees are made.

1. **Offline & first-run check:** Install a locally built debug or signed preview APK on an Android 13+ arm64 target (optionally with Airplane mode enabled). Open Walkie and verify that no language model download is requested on first launch, and that Home shows only the mic CTA (**راه‌اندازی میکروفون** / **روشن کردن میکروفون**), **تنظیمات**, and (on **Connected** / **Assisted** only) the **ویرایش متن** shortcut.
2. **Permissions, floating mic & menu:** Tap **راه‌اندازی میکروفون** (or open **تنظیمات ← دسترسی‌های واکی**) and grant **نمایش روی برنامه‌ها** and **میکروفون** (and optionally **اعلان‌ها**). Explicitly start the floating microphone (**روشن کردن میکروفون**) and confirm a compact **30dp visible circle without an `X` close badge** appears alongside unchanged Gboard. Tap or hold the idle circle and confirm **Full** and **Clipboard** show offline **تبدیل گفتار به متن** and **بستن واکی** only, while **Connected** and **Assisted** show **تبدیل گفتار به متن**, **اصلاح گرامر**, **رسمی‌تر**, **ترجمه به …**, and **بستن واکی**.
3. **Clipboard mode (default):** Open a scratchpad or draft note field. Choose **تبدیل گفتار به متن** from the floating mic menu, speak a short non-sensitive Persian test phrase (for example, «سلام، این یک متن آزمایشی است»), and tap again to finish. Confirm the clipboard is replaced with the recognized text and paste it manually.
4. **Direct insert mode (optional — Full & Assisted):** Open **تنظیمات ← دیکته**, turn on **تایپ مستقیم**, review the prominent Accessibility disclosure, and enable Walkie in Android Accessibility settings if you want to test it. In a compatible plain-text editor with Gboard open, start **تبدیل گفتار به متن**, speak a short non-sensitive test phrase, and tap again to finish. Confirm text is inserted at the cursor via `commitText` without modifying your clipboard.
5. **Sensitive-field blocking & no hidden fallback:** Focus a dummy password field (do not enter real credentials) and test Direct Insert mode; verify insertion is blocked and the clipboard is unchanged. Also test an incompatible or read-only target and confirm there is no hidden clipboard fallback.
6. **Switching back & cleanup:** Turn off **تایپ مستقیم** in **تنظیمات ← دیکته** (or tap **بازگشت به کلیپ‌بورد** in **دسترسی‌های واکی**) and/or turn off Walkie's service in Android **Settings → Accessibility**, then confirm Clipboard mode continues working normally without Accessibility.
7. **Lock and interruption:** Copy a dummy marker. Start dictating, lock during recording, then unlock. Repeat while recognition is running. Confirm the marker remains unchanged and no late text appears.
8. **Focus change:** In Direct mode, start speaking into one dummy field, switch to another field and wait for the next timer tick. Verify the recording cancels and neither field nor clipboard changes.
9. **Clipboard preview:** Dictate a dummy phrase into Clipboard mode and check the suggestion strip in a normal editor. Open **تنظیمات ← دیکته**, turn on **پنهان کردن پیش‌نمایش کلیپ‌بورد**, dictate a second phrase and check for a masked preview. Paste both test results immediately after copying to confirm the content is unchanged. Turn hiding off and repeat with a new phrase. Keyboard settings may also suppress previews.
10. **Smart text & server settings:** Open **تنظیمات**, enable **اصطلاحات انگلیسی**, and try «جیبورد و گیت هاب» in airplane mode. In **Connected** or **Assisted**, open **تنظیمات ← اتصال به سرور**, check **آزمایش اتصال** before opting in, then try a non-sensitive sentence online with **ویرایش خودکار دیکتهٔ صوتی** enabled. Disconnect and repeat to check offline fallback. Use **حذف کلید و پاک کردن تنظیمات** and verify **اصطلاحات انگلیسی** is unchanged.
11. **Connected floating menu & manual paste flows (`0.4.1-preview`, `versionCode` 12):** Verify the version footer at the bottom of **تنظیمات** (`نسخهٔ 0.4.1-preview-connected (12)`). Open **تنظیمات ← اتصال به سرور** and save a user-supplied HTTPS API endpoint and model while leaving **ویرایش خودکار دیکتهٔ صوتی** off. Test the Home **ویرایش متن** manual full-screen editor with non-sensitive fake text (blank on open, explicit submit, preview, copy). Then after voice setup, confirm a single tap on the idle 30dp floating mic starts dictation directly (up to 3 minutes), while long-press opens the menu. Explicitly copy a non-sensitive draft in a chat/note app, long-press the floating mic, and test **گفتار و ترجمه به …**, **اصلاح گرامر**, **رسمی‌تر**, and **ترجمه به …** (verify **تنظیمات ← زبان ترجمه** defaults to **انگلیسی**, can be changed, and preserves tone): confirm the compact private paste editor opens above the app without auto-reading the clipboard, then test one-tap paste-and-run, review preview, and **کپی و بازگشت**. Verify there is no system selection toolbar (`PROCESS_TEXT`) entry, **بستن واکی** dismisses the floating mic, and **حذف کلید و پاک کردن تنظیمات** removes saved credentials.
12. **Assisted separate selection opt-in & fallback (`0.4.1-preview`, `versionCode` 12):** In **Assisted**, open **تنظیمات** and verify **ویرایش متن انتخاب‌شده** requires **تایپ مستقیم** + Accessibility, presents its separate consent screen, and **جایگزینی فوری** starts **off**. With **ویرایش متن انتخاب‌شده** enabled on a non-sensitive editable selection, trigger **اصلاح گرامر**, **رسمی‌تر**, or **ترجمه به …** from the floating mic menu and verify default preview/confirm before replacing; verify optional **جایگزینی فوری** applies only to valid editable selections. In a read-only view, unsupported editor, or dummy password/incognito field, confirm Assisted falls back to the compact private paste editor without replacing or reading window nodes, and turning off **تایپ مستقیم** clears **ویرایش متن انتخاب‌شده** consent.
