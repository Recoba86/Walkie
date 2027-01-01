# Offline Translation

## Dictate into a target language

1. Open **Translate**. The first row is **Dictation** (`DICT`). Check the active indicator and the processing route for each profile.
2. Enable switching. Choose **Edit…** or add a profile, select **Offline**, set a target language or code and save. Editing a different profile leaves the active output unchanged.
3. Click **Use now** on the desired row or choose it in the system menu. Return to **Dictation** to stop translating.

**Ctrl+Alt+B** on Windows or **Fn+B** on macOS skips disabled profiles and profiles excluded from the cycle. Enabled profiles outside the cycle remain available manually and by direct shortcut.

Existing profiles default to AI. A cycle can mix engines. AI Polish still applies to normal dictation. An offline profile takes the recognizer’s source language, skips AI Polish and sends nothing to an AI provider. A matching source and target passes the transcript through unchanged. An offline failure never falls back to AI. The ordinary delivery, retry and history settings apply. **Test Sample** may download a pair.

## Translate a selection

The selected-text shortcut stays separate from dictation profiles under **Translate** (selected text & offline packs) and is optional even when using offline profiles. Select text, then press **Ctrl+Alt+T** (Windows) or **Ctrl+Option+T** (Mac). Escape cancels even while the shortcut is queued. A single press uses the first favorite, last target or English in that order. **Set default** promotes a favorite. Hold the modifiers and tap the final key twice within 350 ms for the searchable picker. Use arrows, Enter or the mouse.

Walkie uses whatlang and script cues locally. Short or mixed text can be ambiguous. When detection fails, choose the source first. To correct a guess, double-tap and search for **Change source**, choose the source, then the target. Detection covers fewer languages than the manual list. Selected text is kept in memory only for this operation and is never added to dictation history.

## Packs

Walkie vendors the [Apache-2.0 engine](../vendor/tinytranslate/LICENSE) at the revision in [the catalog](../src/tiny/catalog.rs). No weights ship with the executable. Model requests to GitHub identify the requested component, which can reveal the language. Each direction needs the shared core, two language embeddings, a source encoder and a target decoder. Reverse translation reuses the core and both embeddings. For a regional target, pre-download the corresponding base language.

- Windows stores compressed weights under `%LOCALAPPDATA%\Walkie\tinytranslate`.
- macOS uses `~/Library/Application Support/Walkie/tinytranslate`.

Offline packs are managed separately from dictation profiles under **Translate** (selected text & offline packs). The selectors mark installed languages as **source**, **target** or **both**. The readiness check uses file sizes. The worker verifies every component against the pinned Git blob ID before decoding. Damaged files require a new download. Download a pair again while online to repair it. To remove a language, select it under **To**, even for a source-only language, and choose **Remove**. This affects every pair using that language.

## Selection safety

Windows uses native Edit or UI Automation TextPattern. macOS requires Accessibility permission and reads AXSelectedText or the selected range. A document ancestor can supply read-only text on Windows. Some browsers, PDFs and custom controls expose no accessible selection. Walkie reports this instead of sending a blind Copy command or reading unrelated clipboard contents.

Only an unchanged, verified writable selection can be replaced. Walkie checks the field, focus, selection and text again. There is no simulated deletion. OS checks and writes are separate operations, so avoid editing during replacement. Protected fields are excluded where the OS identifies them.

Read-only or unverifiable destinations show the translation for 30 seconds. Browse long results with Previous and Next. **Copy translation** copies the entire result. With the original application in front you can also use **Ctrl+Alt+Shift+C** on Windows or **⌘⌥⇧C** on Mac while the offer is visible. Dismissing or waiting leaves your clipboard intact.

See [QA](offline-qa.md) and [third-party notices](../THIRD_PARTY_NOTICES.md).
