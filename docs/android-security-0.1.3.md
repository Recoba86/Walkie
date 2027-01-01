# Walkie Android 0.1.3-preview security review

Reviewed on 2027-01-01. The scope was the Android app, its packaged resources and the preview signing checks. This builds on the [previous audit](android-audit-2027-01-01.md). Desktop apps, third-party keyboards and the internal implementation of upstream speech models were outside this review.

## Findings and changes

| Priority | Observed behavior in 0.1.2 | Change in 0.1.3 |
| --- | --- | --- |
| High | In simulated cases a queued result replaced the clipboard if the screen was locked or off before the broadcast arrived, or if microphone or overlay permission was already missing. | [DictationService](../android/app/src/main/java/app/walkie/android/DictationService.java) checks screen and lock state at startup, during capture and before delivery. The last check also requires both permissions. The screen receiver is registered before microphone startup. |
| Medium | Direct mode could continue recording after the original editor disappeared. The existing final check already blocked stale insertion. | The recording timer revalidates the original [editor session](../android/app/src/full/java/app/walkie/android/DirectInputService.java) every second and cancels if it is gone. Delivery still rechecks the editor and never falls back to copying. |
| Medium | Walkie controls did not check whether another window obscured a gesture. | [TouchGuard](../android/app/src/main/java/app/walkie/android/TouchGuard.java) rejects obscured touches and cancels gestures obscured partway through, for both the activity and floating controls. This can affect benign overlays, as described in [Android touch guidance](https://developer.android.com/privacy-and-security/risks/tapjacking). |
| Preventive | The manifest disabled backup but lacked explicit device-transfer exclusions. | [Extraction rules](../android/app/src/main/res/xml/data_extraction_rules.xml) exclude private preferences and files from both backup and device transfer. See [Android backup rules](https://developer.android.com/identity/data/autobackup). |
| Preventive | Packaging checks allowed additional components or native libraries and did not verify the exact speech binary. | [APK checks](../android/tests/verify_privacy.py) enforce an explicit component list and one native library. [Preview signing](../android/scripts/sign-preview.sh) checks a private copy of the APK and the known native digest before requesting the signing key. |

## Verification

- All eight new late-delivery cases failed on the old service and passed after the changes, covering four simulated events on each of Android 13 and 16. The full Robolectric run passed 26 tests across these versions. The host JVM suites passed 159 input policy checks and 15 dictation state tests.
- Release lint found zero errors and 12 presentation or tooling warnings. All ten APK policy checks passed before and after signing. The component checker rejected four altered in-memory manifests. The signed package contains both sets of backup exclusions.
- The release has five permissions, no Internet permission and no debuggable flag. The optional accessibility service requests only input-method access, without window retrieval, screenshots or an accessibility event subscription. No app code reading existing clipboard contents, collecting keystrokes or logging transcripts was found in the reviewed paths.
- The Persian model, VAD and native library match the previous preview byte for byte. The package is `app.walkie.android`, version code 4, minimum Android 13, arm64. APK Signature Scheme v3 verification confirmed the same signing certificate as version code 3.
- APK SHA-256 is `8059cfdd69ab0e2cdac82c1643ab372b29a6e5035adfce18da38d8d6419d2916`.

## Device checks still needed

Use the [manual test guide](../android/README.md#manual-test-guide) with invented text. No physical phone, live microphone, Gboard interaction, vendor-specific overlay or in-place installation was tested here. A field that omits its sensitive input flags may look like an ordinary editor. A one-way commit cannot confirm receipt. Clipboard sensitivity limits previews but does not prevent other authorized apps from accessing pasted or copied text.
