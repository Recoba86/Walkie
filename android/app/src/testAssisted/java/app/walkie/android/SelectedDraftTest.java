package app.walkie.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

import android.accessibilityservice.InputMethod;
import android.app.KeyguardManager;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.os.PowerManager;
import android.text.InputType;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.SurroundingText;
import java.lang.reflect.Field;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.Supplier;
import org.junit.Before;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.Shadows;
import org.robolectric.android.controller.ServiceController;
import org.robolectric.annotation.Config;

/**
 * Focused safety tests for Assisted {@link SelectedDraft} selection capture, revalidation,
 * composing-region guard, consent enforcement, and in-place replacement.
 */
@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class SelectedDraftTest {

    private Context app;

    @Before
    public void setUp() {
        app = RuntimeEnvironment.getApplication();
        WalkiePrefs.grantDirectConsentAndEnable(app);
        SmartTextPrefs.setSelectionEditing(app, true);
        Shadows.shadowOf(app.getSystemService(PowerManager.class)).setIsInteractive(true);
        Shadows.shadowOf(app.getSystemService(KeyguardManager.class)).setKeyguardLocked(false);
        Shadows.shadowOf(app.getSystemService(KeyguardManager.class)).setIsDeviceLocked(false);
    }

    @Test
    public void captureRequiresDirectModeAndSeparateSelectionEditingConsent() {
        FakeBridge bridge = new FakeBridge(ordinaryTarget(), () -> new SurroundingText("سلام دنیا", 0, 9, 12));

        // Reset both consents: must fail closed without reading the editor.
        WalkiePrefs.setClipboardMode(app);
        SmartTextPrefs.setSelectionEditing(app, false);
        assertFalse(WalkiePrefs.isDirect(app));
        assertFalse(SmartTextPrefs.selectionEditing(app));
        assertNull(SelectedDraft.capture(app, bridge));
        assertEquals(0, bridge.readCount.get());

        // Selection consent alone without Direct mode must fail closed without reading.
        SmartTextPrefs.setSelectionEditing(app, true);
        assertTrue(SmartTextPrefs.selectionEditing(app));
        assertNull(SelectedDraft.capture(app, bridge));
        assertEquals(0, bridge.readCount.get());

        // Direct mode alone without separate selection-editing consent must fail closed.
        WalkiePrefs.grantDirectConsentAndEnable(app);
        SmartTextPrefs.setSelectionEditing(app, false);
        assertTrue(WalkiePrefs.isDirect(app));
        assertFalse(SmartTextPrefs.selectionEditing(app));
        assertNull(SelectedDraft.capture(app, bridge));
        assertEquals(0, bridge.readCount.get());

        // Both explicit consents allow bounded getSurroundingText(0, 0, 0) capture.
        SmartTextPrefs.setSelectionEditing(app, true);
        SelectedDraft draft = SelectedDraft.capture(app, bridge);
        assertNotNull(draft);
        assertEquals("سلام دنیا", draft.text());
        assertEquals(1, bridge.readCount.get());
        assertEquals(0, bridge.lastBeforeLength);
        assertEquals(0, bridge.lastAfterLength);
        assertEquals(0, bridge.lastFlags);
    }

    @Test
    public void revokingDirectOrSelectionConsentBlocksIsCurrentAndReplaceWithoutCommit() {
        FakeBridge bridge = new FakeBridge(ordinaryTarget(), () -> new SurroundingText("hello draft", 0, 11, 4));
        SelectedDraft draft = SelectedDraft.capture(app, bridge);
        assertNotNull(draft);
        assertTrue(draft.isCurrent(app));

        SmartTextPrefs.setSelectionEditing(app, false);
        assertFalse(draft.isCurrent(app));
        assertFalse(draft.replace(app, "Hello, draft."));
        assertEquals(0, bridge.commitCount.get());

        SmartTextPrefs.setSelectionEditing(app, true);
        WalkiePrefs.setClipboardMode(app);
        assertFalse(draft.isCurrent(app));
        assertFalse(draft.replace(app, "Hello, draft."));
        assertEquals(0, bridge.commitCount.get());
    }

    @Test
    public void lockedOrNonInteractiveScreenBlocksCaptureIsCurrentAndReplace() {
        FakeBridge bridge = new FakeBridge(ordinaryTarget(), () -> new SurroundingText("draft text", 0, 10, 0));
        SelectedDraft draft = SelectedDraft.capture(app, bridge);
        assertNotNull(draft);

        KeyguardManager km = app.getSystemService(KeyguardManager.class);
        PowerManager pm = app.getSystemService(PowerManager.class);

        Shadows.shadowOf(km).setKeyguardLocked(true);
        assertNull(SelectedDraft.capture(app, bridge));
        assertFalse(draft.isCurrent(app));
        assertFalse(draft.replace(app, "updated"));
        assertEquals(0, bridge.commitCount.get());
        Shadows.shadowOf(km).setKeyguardLocked(false);

        Shadows.shadowOf(km).setIsDeviceLocked(true);
        assertNull(SelectedDraft.capture(app, bridge));
        assertFalse(draft.isCurrent(app));
        assertFalse(draft.replace(app, "updated"));
        assertEquals(0, bridge.commitCount.get());
        Shadows.shadowOf(km).setIsDeviceLocked(false);

        Shadows.shadowOf(pm).setIsInteractive(false);
        assertNull(SelectedDraft.capture(app, bridge));
        assertFalse(draft.isCurrent(app));
        assertFalse(draft.replace(app, "updated"));
        assertEquals(0, bridge.commitCount.get());
    }

    @Test
    public void rejectsPasswordsPrivateIncognitoPinAndNonOrdinaryFieldsWithoutReading() {
        InputPolicy.EditorSnapshot[] blockedEditors = {
                snapshot(InputType.TYPE_NULL, 0, null),
                snapshot(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD, 0, null),
                snapshot(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD, 0, null),
                snapshot(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_WEB_PASSWORD, 0, null),
                snapshot(InputType.TYPE_CLASS_NUMBER, 0, null),
                snapshot(InputType.TYPE_CLASS_NUMBER | InputType.TYPE_NUMBER_VARIATION_PASSWORD, 0, null),
                snapshot(InputType.TYPE_CLASS_PHONE, 0, null),
                snapshot(InputType.TYPE_CLASS_DATETIME, 0, null),
                snapshot(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI, 0, null),
                snapshot(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS, 0, null),
                snapshot(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_WEB_EMAIL_ADDRESS, 0, null),
                snapshot(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_POSTAL_ADDRESS, 0, null),
                snapshot(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PERSON_NAME, 0, null),
                snapshot(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_FILTER, 0, null),
                snapshot(InputType.TYPE_CLASS_TEXT, EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING, null),
                snapshot(InputType.TYPE_CLASS_TEXT, 0, "com.google.android.inputmethod.latin.incognito"),
                snapshot(InputType.TYPE_CLASS_TEXT, 0, "noLearning"),
        };

        for (InputPolicy.EditorSnapshot editor : blockedEditors) {
            FakeBridge bridge = new FakeBridge(targetFor(editor), () -> new SurroundingText("secret", 0, 6, 0));
            assertNull(SelectedDraft.capture(app, bridge));
            assertEquals("Blocked field must not call getSurroundingText", 0, bridge.readCount.get());
        }

        int[] allowedTypes = {
                InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES,
                InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_SHORT_MESSAGE,
                InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_LONG_MESSAGE,
                InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_EMAIL_SUBJECT,
                InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_WEB_EDIT_TEXT,
        };
        for (int inputType : allowedTypes) {
            FakeBridge bridge = new FakeBridge(
                    targetFor(snapshot(inputType, 0, "nm")),
                    () -> new SurroundingText("پیش‌نویس", 0, 8, 2));
            SelectedDraft draft = SelectedDraft.capture(app, bridge);
            assertNotNull(draft);
            assertEquals("پیش‌نویس", draft.text());
        }
    }

    @Test
    public void rejectsEmptyInvalidPartialOversizedNulAndInvisibleSelections() {
        String exactLimit = "a".repeat(SelectedDraft.MAX_SELECTION_CHARS);
        String overLimit = "a".repeat(SelectedDraft.MAX_SELECTION_CHARS + 1);

        SurroundingText[] invalid = {
                null,
                new SurroundingText("", 0, 0, 0),
                new SurroundingText("hello", 2, 2, 5),
                new SurroundingText("hello", -1, 5, 5),
                new SurroundingText("hello", 0, -1, 5),
                new SurroundingText("hello", 4, 1, 5),
                new SurroundingText("hello", 0, 10, 5),
                new SurroundingText("hello", 0, 5, -1),
                new SurroundingText("hello", 0, 5, Integer.MAX_VALUE - 2),
                new SurroundingText(overLimit, 0, overLimit.length(), 0),
                new SurroundingText("سلام\0دنیا", 0, 9, 0),
                new SurroundingText("   \n\t ", 0, 6, 0),
                new SurroundingText("\u200c", 0, 1, 0),
                new SurroundingText("\u200b\u00a0", 0, 2, 0),
                new SurroundingText("\u202f\u200f", 0, 2, 0),
        };

        for (SurroundingText sample : invalid) {
            FakeBridge bridge = new FakeBridge(ordinaryTarget(), () -> sample);
            assertNull(SelectedDraft.capture(app, bridge));
        }

        // Connection throwing on getSurroundingText must fail closed.
        FakeBridge throwingBridge = new FakeBridge(ordinaryTarget(), () -> {
            throw new SecurityException("ipc failed");
        });
        assertNull(SelectedDraft.capture(app, throwingBridge));

        // Exact 4000-character selection is accepted.
        FakeBridge maxBridge = new FakeBridge(
                ordinaryTarget(), () -> new SurroundingText(exactLimit, 0, exactLimit.length(), 10));
        SelectedDraft accepted = SelectedDraft.capture(app, maxBridge);
        assertNotNull(accepted);
        assertEquals(SelectedDraft.MAX_SELECTION_CHARS, accepted.text().length());
    }

    @Test
    public void captureRetainsExactSelectedSliceWithAbsoluteOffsetAndOpaqueToString() {
        AtomicReference<SurroundingText> live = new AtomicReference<>(
                new SurroundingText("before سلام after", 7, 11, 20));
        FakeBridge bridge = new FakeBridge(ordinaryTarget(), live::get);

        SelectedDraft draft = SelectedDraft.capture(app, bridge);
        assertNotNull(draft);
        assertEquals("سلام", draft.text());
        assertFalse(draft.toString().contains("سلام"));

        // Equivalent absolute range [27, 31) with exact minimal window must still match.
        live.set(new SurroundingText("سلام", 0, 4, 27));
        assertTrue(draft.isCurrent(app));

        // Same text at a different absolute offset must be rejected.
        live.set(new SurroundingText("سلام", 0, 4, 28));
        assertFalse(draft.isCurrent(app));
        assertFalse(draft.replace(app, "درود"));
        assertEquals(0, bridge.commitCount.get());
    }

    @Test
    public void replaceRevalidatesTextRangeSessionPreservesWhitespaceAndCommitsOnce() {
        AtomicReference<SurroundingText> live = new AtomicReference<>(
                new SurroundingText(" \u00a0میخوام\u202f ", 0, 10, 15));
        FakeBridge bridge = new FakeBridge(ordinaryTarget(), live::get);

        SelectedDraft draft = SelectedDraft.capture(app, bridge);
        assertNotNull(draft);

        // Invalid replacement must fail closed without committing or consuming the draft.
        assertFalse(draft.replace(app, null));
        assertFalse(draft.replace(app, "   \u200c  "));
        assertFalse(draft.replace(app, "bad\0text"));
        assertFalse(draft.replace(app, "x".repeat(PolishClient.MAX_OUTPUT_CHARS + 1)));
        assertEquals(0, bridge.commitCount.get());
        assertTrue(draft.isCurrent(app));

        // Valid replacement preserves outer whitespace and commits with cursor at 1.
        assertTrue(draft.replace(app, " می‌خوام "));
        assertEquals(1, bridge.commitCount.get());
        assertEquals(" \u00a0می‌خوام\u202f ", bridge.lastCommittedText);
        assertEquals(1, bridge.lastCursorPosition);

        // Consumed draft cannot double-commit even if editor state has not updated yet.
        assertFalse(draft.isCurrent(app));
        assertFalse(draft.replace(app, "دوباره"));
        assertEquals(1, bridge.commitCount.get());
    }

    @Test
    public void replaceFailsClosedWhenTextRangeSessionOrLiveReadChangesBeforeCommit() {
        AtomicReference<SurroundingText> live = new AtomicReference<>(
                new SurroundingText("fix this", 0, 8, 5));
        FakeBridge bridge = new FakeBridge(ordinaryTarget(), live::get);
        SelectedDraft draft = SelectedDraft.capture(app, bridge);
        assertNotNull(draft);

        // Different text of identical length at identical range.
        live.set(new SurroundingText("fix that", 0, 8, 5));
        assertFalse(draft.isCurrent(app));
        assertFalse(draft.replace(app, "Fix that."));
        assertEquals(0, bridge.commitCount.get());

        // Restored text, but live read fails / returns null.
        live.set(null);
        assertFalse(draft.isCurrent(app));
        assertFalse(draft.replace(app, "Fix this."));
        assertEquals(0, bridge.commitCount.get());

        // Restored selection, but session became stale (validatedConnection returns null).
        live.set(new SurroundingText("fix this", 0, 8, 5));
        bridge.sessionValid.set(false);
        assertFalse(draft.isCurrent(app));
        assertFalse(draft.replace(app, "Fix this."));
        assertEquals(0, bridge.commitCount.get());
    }

    @Test
    public void composingRegionBlocksCaptureIsCurrentAndReplace() throws Exception {
        FakeBridge bridge = new FakeBridge(ordinaryTarget(), () -> new SurroundingText("draft", 0, 5, 0));
        bridge.composingActive.set(true);
        assertNull(SelectedDraft.capture(app, bridge));
        assertEquals(0, bridge.readCount.get());

        bridge.composingActive.set(false);
        SelectedDraft draft = SelectedDraft.capture(app, bridge);
        assertNotNull(draft);

        bridge.composingActive.set(true);
        assertFalse(draft.isCurrent(app));
        assertFalse(draft.replace(app, "Draft."));
        assertEquals(0, bridge.commitCount.get());

        // Verify DirectInputService.DirectInputMethod tracks composing state via onUpdateSelection.
        ServiceController<DirectInputService> controller =
                Robolectric.buildService(DirectInputService.class).create();
        DirectInputService service = controller.get();
        try {
            service.onServiceConnected();
            InputMethod im = service.onCreateInputMethod();
            EditorInfo editor = new EditorInfo();
            editor.packageName = "org.telegram.messenger";
            editor.inputType = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE;
            im.onStartInput(editor, false);

            long gen = readServiceGeneration(service);
            DirectInputService.Target liveTarget = new DirectInputService.Target(
                    new InputPolicy.SessionToken(
                            gen,
                            1L,
                            snapshot(editor.inputType, editor.imeOptions, editor.privateImeOptions)));

            assertFalse(DirectInputService.hasComposingRegion(liveTarget));

            im.onUpdateSelection(0, 0, 0, 5, 0, 5);
            assertTrue(DirectInputService.hasComposingRegion(liveTarget));

            // Zero-length composing span still causes BaseInputConnection.commitText to replace it.
            im.onUpdateSelection(0, 5, 0, 5, 2, 2);
            assertTrue(DirectInputService.hasComposingRegion(liveTarget));

            im.onUpdateSelection(0, 5, 0, 5, -1, -1);
            assertFalse(DirectInputService.hasComposingRegion(liveTarget));

            im.onUpdateSelection(0, 5, 0, 5, 1, 4);
            assertTrue(DirectInputService.hasComposingRegion(liveTarget));
            im.onFinishInput();
            assertFalse(DirectInputService.hasComposingRegion(liveTarget));
        } finally {
            controller.destroy();
        }
    }

    @Test
    public void offMainThreadCallsFailClosedWithoutTouchingConnection() throws Exception {
        FakeBridge bridge = new FakeBridge(ordinaryTarget(), () -> new SurroundingText("hello", 0, 5, 0));
        SelectedDraft draft = SelectedDraft.capture(app, bridge);
        assertNotNull(draft);
        int readsAfterCapture = bridge.readCount.get();

        AtomicReference<SelectedDraft> bgCapture = new AtomicReference<>(draft);
        AtomicBoolean bgCurrent = new AtomicBoolean(true);
        AtomicBoolean bgReplace = new AtomicBoolean(true);
        CountDownLatch done = new CountDownLatch(1);

        Thread worker = new Thread(() -> {
            try {
                bgCapture.set(SelectedDraft.capture(app, bridge));
                bgCurrent.set(draft.isCurrent(app));
                bgReplace.set(draft.replace(app, "Hello."));
            } finally {
                done.countDown();
            }
        }, "selected-draft-off-main-test");
        worker.start();
        assertTrue(done.await(3, TimeUnit.SECONDS));

        assertNull(bgCapture.get());
        assertFalse(bgCurrent.get());
        assertFalse(bgReplace.get());
        assertEquals(readsAfterCapture, bridge.readCount.get());
        assertEquals(0, bridge.commitCount.get());
    }

    @Test
    public void captureAndReplaceNeverModifyClipboard() {
        ClipboardManager clipboard = app.getSystemService(ClipboardManager.class);
        assertNotNull(clipboard);
        clipboard.setPrimaryClip(ClipData.newPlainText("existing", "existing-clipboard-secret"));

        FakeBridge bridge = new FakeBridge(ordinaryTarget(), () -> new SurroundingText("draft", 0, 5, 0));
        SelectedDraft draft = SelectedDraft.capture(app, bridge);
        assertNotNull(draft);
        assertTrue(draft.isCurrent(app));
        assertTrue(draft.replace(app, "Draft."));

        assertEquals(
                "existing-clipboard-secret",
                clipboard.getPrimaryClip().getItemAt(0).getText().toString());
    }

    private static InputPolicy.EditorSnapshot snapshot(
            int inputType, int imeOptions, String privateImeOptions) {
        return new InputPolicy.EditorSnapshot(
                "org.telegram.messenger", 101, "message_box", inputType, imeOptions, privateImeOptions, null);
    }

    private static DirectInputService.Target ordinaryTarget() {
        return targetFor(snapshot(
                InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE, 0, null));
    }

    private static DirectInputService.Target targetFor(InputPolicy.EditorSnapshot editor) {
        return new DirectInputService.Target(new InputPolicy.SessionToken(1L, 1L, editor));
    }

    private static long readServiceGeneration(DirectInputService service) throws Exception {
        Field field = DirectInputService.class.getDeclaredField("serviceGeneration");
        field.setAccessible(true);
        return field.getLong(service);
    }

    private static final class FakeBridge implements SelectedDraft.SessionBridge {
        private final DirectInputService.Target target;
        private final Supplier<SurroundingText> surroundingSupplier;
        final AtomicBoolean sessionValid = new AtomicBoolean(true);
        final AtomicBoolean composingActive = new AtomicBoolean(false);
        final AtomicInteger readCount = new AtomicInteger(0);
        final AtomicInteger commitCount = new AtomicInteger(0);
        int lastBeforeLength = -1;
        int lastAfterLength = -1;
        int lastFlags = -1;
        String lastCommittedText;
        int lastCursorPosition = -1;

        FakeBridge(DirectInputService.Target target, Supplier<SurroundingText> surroundingSupplier) {
            this.target = target;
            this.surroundingSupplier = surroundingSupplier;
        }

        @Override
        public DirectInputService.Target captureTarget() {
            return sessionValid.get() ? target : null;
        }

        @Override
        public SelectedDraft.Connection validatedConnection(DirectInputService.Target candidate) {
            if (!sessionValid.get() || candidate != target) {
                return null;
            }
            return new SelectedDraft.Connection() {
                @Override
                public SurroundingText getSurroundingText(
                        int beforeLength, int afterLength, int flags) {
                    readCount.incrementAndGet();
                    lastBeforeLength = beforeLength;
                    lastAfterLength = afterLength;
                    lastFlags = flags;
                    return surroundingSupplier.get();
                }

                @Override
                public void commitText(CharSequence text, int newCursorPosition) {
                    commitCount.incrementAndGet();
                    lastCommittedText = text != null ? text.toString() : null;
                    lastCursorPosition = newCursorPosition;
                }
            };
        }

        @Override
        public boolean hasComposingRegion(DirectInputService.Target candidate) {
            return candidate == target && composingActive.get();
        }
    }
}
