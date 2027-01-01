# Walkie for Android 0.4.0-preview (11)

## What to try

Use the **Assisted** build for in-place editing in a compatible Android 13+ arm64 editor. All editions share the same package and preview signing identity. Installing another edition replaces the previous edition. Switching to an offline edition clears API configuration. Switching to clipboard delivery revokes direct editing and immediate replacement.

1. Open [Home](images/android-040-home.png) → [تنظیمات](images/android-040-settings.png) → [اتصال به سرور](images/android-040-provider.png). Save a trusted OpenAI-compatible HTTPS endpoint, model, and optional key. Leave automatic voice cleanup off for local dictation. **زبان ترجمه** defaults to English and offers 15 targets.
2. Start the microphone setup and grant the [required permissions](images/android-040-permissions.png). Notifications are optional. In Assisted, enable **تایپ مستقیم**, read the disclosure and enable the Walkie Accessibility service in Android. Return to Settings and separately opt into **ویرایش متن انتخاب‌شده**. This reveals [جایگزینی فوری](images/android-040-direct.png), off by default.
3. In a disposable draft, select just the words to change. Tap or hold the idle 30 dp [floating mic](images/android-040-menu.png). Pick grammar correction, formal rewrite or translation. Check the [selection and destination](images/android-040-selection.png), send, then [review the result](images/android-040-review.png) before replacing or copying. With immediate replacement enabled, tapping a tool sends the selection and attempts replacement without another confirmation.
4. Switch to another editor during a request. The preview should close and no result should be inserted into the new editor. Closing the mic from its menu stops the service. No Android selection-toolbar action or Gboard modification is involved.
5. For **Connected** or an unsupported editor, copy the text and use the [manual paste dialog](images/android-040-paste.png). Tap Paste, submit, review, copy, then paste back. The Home editor can also be used without voice permissions. Neither path automatically reads the clipboard.

## Boundaries and limitations

- Connected and Assisted have Internet access. The configured provider receives submitted text, instructions, model and applicable credentials. Automatic voice cleanup sends recognized text when enabled. Speech recognition runs locally. Translation prompts ask to preserve tone. Actual output depends on the provider.
- Clipboard and Full have no Internet permission. Full permits optional direct dictation. Connected and Clipboard contain no Accessibility service. Only Assisted includes the adapter for reading a selection.
- The [selection adapter](../android/app/src/assisted/java/app/walkie/android/SelectedDraft.java) asks Android for [selected text with zero surrounding characters](https://developer.android.com/reference/android/accessibilityservice/InputMethod.AccessibilityInputConnection#getSurroundingText(int,int,int)). An [unknown offset](https://developer.android.com/reference/android/view/inputmethod/SurroundingText#getOffset()), unsuitable field, composing region or missing valid selection prevents direct editing. It checks the input session, selection bounds and contents again before writing. There is no polling, screen-tree access or keyboard event capture.
- An editor may mislabel fields, withhold a selection, silently ignore a write or change between validation and commit. Android does not provide an atomic compare-and-replace guarantee here. Do not send sensitive drafts for testing. If Android blocks the Assisted installation, keep protection enabled and use the manual workflow.
- The images are native Android view renders from Robolectric with synthetic text, endpoint and responses. No physical phone, live Telegram, X, Gboard, Play Protect or third-party API verification was available. These checks do not certify application compatibility or provider privacy.

## Local verification, 2027-01-01

- Gradle release assembly and debug lint completed for all four editions. Lint reported warnings about physical alignment, touch accessibility, view constructors, localization and unused resources. No lint errors. Native view renders checked at 320 × 568 and 392 × 780 dp.
- Android JVM/Robolectric tests (API 33 and 36 where parameterized) passed 318 Assisted, 280 Connected, 147 Clipboard and 145 Full executions. The 68 conditional skips reflect variant-specific tests. No failures. Separate checks passed for 159 input-policy cases, 15 state tests, 30 privacy-verifier tests and 23 tooling tests.
- The compact selection panel reserves space for the action row on small displays. Regression tests exercise long selections, obscured touches and the actual Send and Replace hit areas, stale selections and editor changes.
- Each signed APK passed 13/13 static privacy checks with both aapt and aapt2. Verified package, code 11, edition suffix, preview signing certificate and alignment. The bundled models and arm64 library matched the 0.3.0 Connected APK byte-for-byte. The packaged manifests have no PROCESS_TEXT filter. The remaining action string in the two API editions is an explicit rejection guard in the private editor, which has no intent filter and is not exported.

### Signed APK SHA-256

- `Walkie-Android-0.4.0-preview-arm64.apk` — `3ec0983bceacb7ac140549db4ca7a300216fbff236be53d5108576f30a65cf24`
- `Walkie-Android-0.4.0-preview-assisted-arm64.apk` — `b2894e2e2bf00b1cdcfd68e1090d3c12a6169600e695c166966dc9ccb3d31801`
- `Walkie-Android-0.4.0-preview-clipboard-arm64.apk` — `acf5497a37b1c59d49d7ff59cd4edf3fdcec853105ffc8ca4a47a41a606ecc59`
- `Walkie-Android-0.4.0-preview-connected-arm64.apk` — `1348aaa174a94a3ffec9c7b3484bb9274dfc5f953f0a34014dc0946045587830`
