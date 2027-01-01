package app.walkie.android;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.content.res.TypedArray;
import android.os.Looper;
import android.os.PersistableBundle;
import android.view.InputDevice;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.widget.EditText;
import android.widget.TextView;
import java.io.IOException;
import java.util.ArrayDeque;
import java.util.List;
import java.util.Queue;
import java.util.concurrent.Executor;
import java.util.function.BooleanSupplier;
import org.junit.After;
import org.junit.Before;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.Shadows;
import org.robolectric.android.controller.ActivityController;
import org.robolectric.annotation.Config;
import org.robolectric.shadows.ShadowActivity;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class TextEditorActivityTest {

    private Context app;
    private FakeBackend fakeBackend;
    private ManualExecutor manualExecutor;

    @Before
    public void setUp() {
        app = RuntimeEnvironment.getApplication();
        SmartTextPrefs.clear(app);
        WalkiePrefs.setClipboardPreviewHidden(app, false);
        fakeBackend = new FakeBackend();
        manualExecutor = new ManualExecutor();
        TextEditorActivity.backendOverride = fakeBackend;
        TextEditorActivity.executorOverride = manualExecutor;
    }

    @After
    public void tearDown() {
        TextEditorActivity.backendOverride = null;
        TextEditorActivity.executorOverride = null;
        SmartTextPrefs.clear(app);
        WalkiePrefs.setClipboardPreviewHidden(app, false);
    }

    @Test
    public void manifestRegistersPrivateActivityWithoutProcessTextAndExcludesRecents()
            throws Exception {
        PackageManager pm = app.getPackageManager();
        ActivityInfo info = pm.getActivityInfo(new ComponentName(app, TextEditorActivity.class), 0);
        assertFalse("TextEditorActivity must be private (exported=false)", info.exported);
        assertNotEquals(0, info.flags & ActivityInfo.FLAG_EXCLUDE_FROM_RECENTS);

        Intent query = new Intent(Intent.ACTION_PROCESS_TEXT).setType("text/plain");
        List<ResolveInfo> resolved =
                pm.queryIntentActivities(query, PackageManager.ResolveInfoFlags.of(0));
        for (ResolveInfo match : resolved) {
            if (match.activityInfo != null) {
                assertNotEquals(
                        "TextEditorActivity must not handle ACTION_PROCESS_TEXT",
                        TextEditorActivity.class.getName(),
                        match.activityInfo.name
                );
            }
        }
    }

    @Test
    public void bubblePopupPreselectsModeUsesFloatingDialogNeverAutoReadsOrSendsAndCloseReturns()
            throws Exception {
        ClipboardManager clipboard = seedClipboard("SECRET_CLIPBOARD_DATA");
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo-model", "", false);
        fakeBackend.configured = true;
        fakeBackend.nextResponse = "Should never be requested on open.";
        String expectedTarget = SmartTextPrefs.translationLanguage(app).label;

        String[] extraModes = new String[] {"GRAMMAR", "FORMAL", "TRANSLATE"};
        String[] expectedTags = new String[] {
                TextEditorActivity.TAG_MODE_GRAMMAR,
                TextEditorActivity.TAG_MODE_FORMAL,
                TextEditorActivity.TAG_MODE_TRANSLATE
        };

        for (int i = 0; i < extraModes.length; i++) {
            Intent popup = popupIntent(extraModes[i]);
            try (ActivityController<TextEditorActivity> controller =
                    Robolectric.buildActivity(TextEditorActivity.class, popup).setup()) {
                TextEditorActivity activity = controller.get();
                ShadowActivity shadow = Shadows.shadowOf(activity);
                View content = activity.findViewById(android.R.id.content);

                assertTrue(
                        "Bubble fallback popup must resolve android:windowIsFloating=true",
                        isThemeFloating(activity)
                );
                assertTrue("Bubble fallback window must be floating", activity.getWindow().isFloating());
                assertNotEquals(
                        0,
                        activity.getWindow().getAttributes().flags & WindowManager.LayoutParams.FLAG_SECURE
                );

                View sourceView = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);
                assertTrue(sourceView instanceof EditText);
                EditText source = (EditText) sourceView;
                assertEquals("", source.getText().toString());
                assertFalse(source.isSaveEnabled());

                View grammarBtn = content.findViewWithTag(TextEditorActivity.TAG_MODE_GRAMMAR);
                View formalBtn = content.findViewWithTag(TextEditorActivity.TAG_MODE_FORMAL);
                View translateBtn = content.findViewWithTag(TextEditorActivity.TAG_MODE_TRANSLATE);
                View pasteBtn = content.findViewWithTag(TextEditorActivity.TAG_PASTE);
                View submitBtn = content.findViewWithTag(TextEditorActivity.TAG_SUBMIT);
                View previewCard = content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD);
                View closeBtn = content.findViewWithTag(TextEditorActivity.TAG_CLOSE);

                assertNotNull(grammarBtn);
                assertNotNull(formalBtn);
                assertNotNull(translateBtn);
                assertNotNull(pasteBtn);
                assertNotNull(submitBtn);
                assertNotNull(closeBtn);
                assertEquals(View.VISIBLE, pasteBtn.getVisibility());
                assertEquals(View.VISIBLE, submitBtn.getVisibility());
                assertEquals(View.GONE, previewCard.getVisibility());

                assertTrue(
                        "Expected preselected mode " + extraModes[i],
                        content.findViewWithTag(expectedTags[i]).isSelected()
                );
                assertTrue(
                        "Translate mode button must show configured target language",
                        collectText(translateBtn).contains(expectedTarget)
                );
                if ("TRANSLATE".equals(extraModes[i])) {
                    assertTrue(
                            "Submit button must show translation target language",
                            collectText(submitBtn).contains(expectedTarget)
                    );
                }

                assertEquals(0, manualExecutor.pendingCount());
                assertEquals(0, fakeBackend.callCount);
                assertEquals("SECRET_CLIPBOARD_DATA", readClipboardText(clipboard));

                closeBtn.performClick();
                assertTrue(activity.isFinishing());
                assertEquals(Activity.RESULT_CANCELED, shadow.getResultCode());
                assertNull(shadow.getResultIntent());
                assertEquals(0, fakeBackend.callCount);
            }
        }
    }

    @Test
    public void popupExplicitPasteSubmitsSelectedModeShowsSecurePreviewAndCopiesWriteOnly()
            throws Exception {
        ClipboardManager clipboard = seedClipboard("سلام این یک پیام آزمایشی است");
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
        fakeBackend.configured = true;
        fakeBackend.nextResponse = "  Hello, this is a test message.  ";

        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(
                        TextEditorActivity.class,
                        popupIntent("TRANSLATE")
                ).setup()) {
            TextEditorActivity activity = controller.get();
            ShadowActivity shadow = Shadows.shadowOf(activity);
            View content = activity.findViewById(android.R.id.content);

            EditText source = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);
            View pasteBtn = content.findViewWithTag(TextEditorActivity.TAG_PASTE);
            View submitBtn = content.findViewWithTag(TextEditorActivity.TAG_SUBMIT);
            View previewCard = content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD);
            TextView previewText = content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_TEXT);
            View copyBtn = content.findViewWithTag(TextEditorActivity.TAG_COPY);

            // Never auto-reads clipboard on open.
            assertEquals("", source.getText().toString());
            assertEquals(0, fakeBackend.callCount);

            // Explicit tap on Paste delegates to EditText pasteAsPlainText and still never auto-sends.
            pasteBtn.performClick();
            assertEquals("سلام این یک پیام آزمایشی است", source.getText().toString());
            assertEquals(0, fakeBackend.callCount);
            assertEquals(0, manualExecutor.pendingCount());

            // Explicit tap on Submit sends TRANSLATE mode and displays trimmed secure preview.
            submitBtn.performClick();
            manualExecutor.runAll();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertEquals(1, fakeBackend.callCount);
            assertEquals("سلام این یک پیام آزمایشی است", fakeBackend.lastInput);
            assertEquals(TextEditorClient.Mode.TRANSLATE, fakeBackend.lastMode);
            assertEquals(View.VISIBLE, previewCard.getVisibility());
            assertEquals("Hello, this is a test message.", previewText.getText().toString());
            assertFalse(previewText.isSaveEnabled());
            assertFalse(activity.isFinishing());
            assertEquals(Activity.RESULT_CANCELED, shadow.getResultCode());
            assertNull(shadow.getResultIntent());

            // Copy writes result and honors sensitive clipboard preview setting.
            WalkiePrefs.setClipboardPreviewHidden(app, true);
            copyBtn.performClick();
            ClipData clip = clipboard.getPrimaryClip();
            assertNotNull(clip);
            assertEquals("Hello, this is a test message.", clip.getItemAt(0).getText().toString());
            PersistableBundle extras = clip.getDescription().getExtras();
            assertNotNull(extras);
            assertTrue(extras.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE, false));

            // Switching mode inside popup clears stale preview and never auto-sends.
            content.findViewWithTag(TextEditorActivity.TAG_MODE_FORMAL).performClick();
            assertEquals(View.GONE, previewCard.getVisibility());
            assertEquals(1, fakeBackend.callCount);
        }
    }

    @Test
    public void foreignAndLegacyProcessTextIntentsAreIgnoredAndFallBackToEmptyManualEditor()
            throws Exception {
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
        fakeBackend.configured = true;

        Intent[] ignoredIntents = new Intent[] {
                new Intent(Intent.ACTION_PROCESS_TEXT)
                        .setType("text/plain")
                        .putExtra(Intent.EXTRA_PROCESS_TEXT, "SPOOFED_SELECTION")
                        .putExtra(Intent.EXTRA_PROCESS_TEXT_READONLY, false),
                new Intent(Intent.ACTION_PROCESS_TEXT)
                        .setType("text/plain")
                        .putExtra(Intent.EXTRA_PROCESS_TEXT, "SPOOFED_SELECTION")
                        .putExtra(TextEditorActivity.EXTRA_EDIT_MODE, "GRAMMAR"),
                new Intent(Intent.ACTION_SEND)
                        .setType("text/plain")
                        .putExtra(Intent.EXTRA_TEXT, "UNTRUSTED_TEXT"),
                new Intent(app, TextEditorActivity.class)
                        .putExtra(TextEditorActivity.EXTRA_EDIT_MODE, "INVALID_MODE")
        };

        for (Intent foreign : ignoredIntents) {
            try (ActivityController<TextEditorActivity> controller =
                    Robolectric.buildActivity(TextEditorActivity.class, foreign).setup()) {
                TextEditorActivity activity = controller.get();
                View content = activity.findViewById(android.R.id.content);

                assertFalse("Untrusted/invalid intent must not open floating popup",
                        activity.getWindow().isFloating());
                EditText source = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);
                assertNotNull(source);
                assertEquals("", source.getText().toString());
                assertTrue(content.findViewWithTag(TextEditorActivity.TAG_MODE_GRAMMAR).isSelected());
                assertEquals(0, fakeBackend.callCount);
                assertEquals(Activity.RESULT_CANCELED, Shadows.shadowOf(activity).getResultCode());
            }
        }
    }

    @Test
    public void internalManualLaunchSupportsAllThreeModesWithoutAutoReadOrAutoSend()
            throws Exception {
        ClipboardManager clipboard = seedClipboard("SECRET_CLIPBOARD_DATA");

        // Auto voice polish is OFF, yet configured server works for explicit manual edits.
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo-model", "", false);
        assertFalse(SmartTextPrefs.enabled(app));
        fakeBackend.configured = true;
        fakeBackend.nextResponse = "متن رسمی‌شده است.";
        String expectedTarget = SmartTextPrefs.translationLanguage(app).label;

        Intent launch = new Intent(app, TextEditorActivity.class);
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, launch).setup()) {
            TextEditorActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);

            assertFalse(activity.getWindow().isFloating());
            assertNotEquals(
                    0,
                    activity.getWindow().getAttributes().flags & WindowManager.LayoutParams.FLAG_SECURE
            );

            EditText source = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);
            TextView destination = content.findViewWithTag(TextEditorActivity.TAG_DESTINATION);
            View formalBtn = content.findViewWithTag(TextEditorActivity.TAG_MODE_FORMAL);
            View translateBtn = content.findViewWithTag(TextEditorActivity.TAG_MODE_TRANSLATE);
            View submitBtn = content.findViewWithTag(TextEditorActivity.TAG_SUBMIT);
            View previewCard = content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD);
            TextView previewText = content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_TEXT);
            View copyBtn = content.findViewWithTag(TextEditorActivity.TAG_COPY);

            assertEquals("", source.getText().toString());
            assertFalse(source.isSaveEnabled());
            assertTrue(destination.getText().toString().contains("api.example.invalid"));
            assertTrue(collectText(translateBtn).contains(expectedTarget));
            assertEquals(0, fakeBackend.callCount);
            assertEquals(View.GONE, previewCard.getVisibility());

            // Typing and switching modes must never auto-send.
            source.setText("سلام این متن دستی است");
            formalBtn.performClick();
            assertEquals(0, fakeBackend.callCount);

            submitBtn.performClick();
            manualExecutor.runAll();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertEquals(1, fakeBackend.callCount);
            assertEquals("سلام این متن دستی است", fakeBackend.lastInput);
            assertEquals(TextEditorClient.Mode.FORMAL, fakeBackend.lastMode);
            assertEquals(View.VISIBLE, previewCard.getVisibility());
            assertEquals("متن رسمی‌شده است.", previewText.getText().toString());
            assertEquals(View.VISIBLE, copyBtn.getVisibility());

            // Switching to TRANSLATE clears stale preview and explicitly submits TRANSLATE.
            translateBtn.performClick();
            assertEquals(View.GONE, previewCard.getVisibility());
            assertEquals(1, fakeBackend.callCount);

            fakeBackend.nextResponse = "Hello, this is manual text.";
            submitBtn.performClick();
            manualExecutor.runAll();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertEquals(2, fakeBackend.callCount);
            assertEquals(TextEditorClient.Mode.TRANSLATE, fakeBackend.lastMode);
            assertEquals(View.VISIBLE, previewCard.getVisibility());
            assertEquals("Hello, this is manual text.", previewText.getText().toString());

            // Editing source clears stale preview so outdated text cannot be copied accidentally.
            source.setText("updated draft text");
            assertEquals(View.GONE, previewCard.getVisibility());

            assertEquals("SECRET_CLIPBOARD_DATA", readClipboardText(clipboard));
            ShadowActivity shadow = Shadows.shadowOf(activity);
            assertFalse(activity.isFinishing());
            assertEquals(Activity.RESULT_CANCELED, shadow.getResultCode());
        }
    }

    @Test
    public void oversizedPasteNeverSilentlyTruncatesAndBlocksSubmissionInPopupAndManual()
            throws Exception {
        String oversized = "ب".repeat(PolishClient.MAX_INPUT_CHARS + 50);
        seedClipboard(oversized);
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
        fakeBackend.configured = true;

        Intent[] launches = new Intent[] {
                new Intent(app, TextEditorActivity.class),
                popupIntent("GRAMMAR")
        };

        for (Intent launch : launches) {
            try (ActivityController<TextEditorActivity> controller =
                    Robolectric.buildActivity(TextEditorActivity.class, launch).setup()) {
                TextEditorActivity activity = controller.get();
                View content = activity.findViewById(android.R.id.content);
                EditText source = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);
                View pasteBtn = content.findViewWithTag(TextEditorActivity.TAG_PASTE);
                View submitBtn = content.findViewWithTag(TextEditorActivity.TAG_SUBMIT);
                TextView status = content.findViewWithTag(TextEditorActivity.TAG_STATUS);
                View previewCard = content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD);

                pasteBtn.performClick();
                assertEquals(
                        "Oversized paste must NOT be silently truncated",
                        oversized.length(),
                        source.getText().length()
                );

                submitBtn.performClick();
                manualExecutor.runAll();
                Shadows.shadowOf(Looper.getMainLooper()).idle();

                assertEquals(0, fakeBackend.callCount);
                assertEquals(View.GONE, previewCard.getVisibility());
                assertEquals(View.VISIBLE, status.getVisibility());
                assertEquals(
                        activity.getString(R.string.walkie_editor_err_too_long, PolishClient.MAX_INPUT_CHARS),
                        status.getText().toString()
                );
            }
        }
    }

    @Test
    public void validationUnconfiguredAndErrorStatesShowHelpfulMessagesWithoutSending()
            throws Exception {
        fakeBackend.configured = false;

        // 1) Popup unconfigured opens MainActivity in NEW_TASK so it doesn't stack in host chat.
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(
                        TextEditorActivity.class,
                        popupIntent("FORMAL")
                ).setup()) {
            TextEditorActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);
            EditText source = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);
            View submitBtn = content.findViewWithTag(TextEditorActivity.TAG_SUBMIT);
            View unconfiguredCard = content.findViewWithTag(TextEditorActivity.TAG_UNCONFIGURED_CARD);
            View openSettingsBtn = content.findViewWithTag(TextEditorActivity.TAG_OPEN_SETTINGS);

            assertEquals(View.VISIBLE, unconfiguredCard.getVisibility());
            source.setText("سلام");
            submitBtn.performClick();
            assertEquals(0, fakeBackend.callCount);

            openSettingsBtn.performClick();
            Intent started = Shadows.shadowOf(activity).getNextStartedActivity();
            assertNotNull(started);
            assertEquals(MainActivity.class.getName(), started.getComponent().getClassName());
            assertNotEquals(0, started.getFlags() & Intent.FLAG_ACTIVITY_NEW_TASK);
        }

        // 2) Manual mode validation, malformed backend responses, and IO errors.
        Intent launch = new Intent(app, TextEditorActivity.class);
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, launch).setup()) {
            TextEditorActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);
            EditText source = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);
            View submitBtn = content.findViewWithTag(TextEditorActivity.TAG_SUBMIT);
            TextView status = content.findViewWithTag(TextEditorActivity.TAG_STATUS);
            View unconfiguredCard = content.findViewWithTag(TextEditorActivity.TAG_UNCONFIGURED_CARD);
            View previewCard = content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD);

            SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
            fakeBackend.configured = true;
            fakeBackend.revision = 2L;
            controller.pause().resume();
            assertEquals(View.GONE, unconfiguredCard.getVisibility());

            // Blank & invisible-only inputs are blocked before network.
            for (String empty : new String[] {"   ", "\u200c\u200b\u00a0"}) {
                source.setText(empty);
                submitBtn.performClick();
                assertEquals(0, fakeBackend.callCount);
                assertEquals(View.VISIBLE, status.getVisibility());
            }

            // NUL character input is blocked before network.
            source.setText("hello\0world");
            submitBtn.performClick();
            assertEquals(0, fakeBackend.callCount);
            assertEquals(
                    activity.getString(R.string.walkie_editor_err_invalid_chars),
                    status.getText().toString()
            );

            // Malformed backend responses (blank, NUL, oversized) are rejected without showing preview.
            source.setText("سلام متن معتبر");
            String[] badResponses = new String[] {
                    "   ",
                    "\u200c\u200b",
                    "Edited\0text",
                    "x".repeat(PolishClient.MAX_OUTPUT_CHARS + 1)
            };
            int expectedCalls = 0;
            for (String badResponse : badResponses) {
                fakeBackend.nextResponse = badResponse;
                submitBtn.performClick();
                manualExecutor.runAll();
                Shadows.shadowOf(Looper.getMainLooper()).idle();
                expectedCalls++;
                assertEquals(expectedCalls, fakeBackend.callCount);
                assertEquals(View.GONE, previewCard.getVisibility());
                assertEquals(
                        activity.getString(R.string.walkie_editor_err_empty_response),
                        status.getText().toString()
                );
            }

            // Backend IOException shows friendly Persian error and keeps preview hidden.
            fakeBackend.nextFailure = new IOException("Polish endpoint returned HTTP 401");
            submitBtn.performClick();
            manualExecutor.runAll();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertEquals(expectedCalls + 1, fakeBackend.callCount);
            assertEquals(View.GONE, previewCard.getVisibility());
            assertEquals(View.VISIBLE, status.getVisibility());
            assertEquals(
                    activity.getString(R.string.walkie_editor_err_auth),
                    status.getText().toString()
            );
        }
    }

    @Test
    public void revisionChangeRequiresReconfirmAndDropsInFlightStaleResponse() throws Exception {
        SmartTextPrefs.save(app, "https://first.invalid/v1", "model-a", "", false);
        fakeBackend.configured = true;
        fakeBackend.revision = 1L;
        fakeBackend.nextResponse = "پاسخ اول";

        Intent launch = popupIntent("GRAMMAR");
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, launch).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            EditText source = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);
            TextView destination = content.findViewWithTag(TextEditorActivity.TAG_DESTINATION);
            TextView status = content.findViewWithTag(TextEditorActivity.TAG_STATUS);
            View submitBtn = content.findViewWithTag(TextEditorActivity.TAG_SUBMIT);
            View previewCard = content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD);

            source.setText("سلام دنیا");
            assertTrue(destination.getText().toString().contains("first.invalid"));

            // Config changes while popup is open: first submit must NOT send to unseen server.
            SmartTextPrefs.save(app, "https://second.invalid/v1", "model-b", "", false);
            fakeBackend.revision = 2L;
            submitBtn.performClick();

            assertEquals(0, fakeBackend.callCount);
            assertEquals(0, manualExecutor.pendingCount());
            assertTrue(destination.getText().toString().contains("second.invalid"));
            assertEquals(View.VISIBLE, status.getVisibility());

            // Second submit after seeing updated destination proceeds, then mid-flight bump drops it.
            fakeBackend.onEditHook = () -> fakeBackend.revision = 3L;
            submitBtn.performClick();
            assertEquals(1, manualExecutor.pendingCount());

            manualExecutor.runAll();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertEquals(1, fakeBackend.callCount);
            assertFalse(fakeBackend.activeAfterHook);
            assertEquals(View.GONE, previewCard.getVisibility());
            assertTrue(submitBtn.isEnabled());
            assertEquals(View.VISIBLE, status.getVisibility());
        }
    }

    @Test
    public void lifecyclePauseStopAndDestroyCancelInFlightAndDropLateResults() throws Exception {
        ClipboardManager clipboard = seedClipboard("PRESERVED_CLIP");
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
        fakeBackend.configured = true;
        fakeBackend.nextResponse = "Stale lifecycle result";

        Intent popup = popupIntent("FORMAL");

        // 1) onPause before worker starts prevents backend call.
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popup).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            ((EditText) content.findViewWithTag(TextEditorActivity.TAG_SOURCE)).setText("sample text");

            content.findViewWithTag(TextEditorActivity.TAG_SUBMIT).performClick();
            assertEquals(1, manualExecutor.pendingCount());

            controller.pause();
            manualExecutor.runAll();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertEquals(0, fakeBackend.callCount);
            assertEquals(View.GONE, content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD).getVisibility());
        }

        // 2) onPause after worker finishes (before main looper drains) drops late result.
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popup).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            ((EditText) content.findViewWithTag(TextEditorActivity.TAG_SOURCE)).setText("sample text");

            content.findViewWithTag(TextEditorActivity.TAG_SUBMIT).performClick();
            manualExecutor.runAll();
            controller.pause();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertEquals(1, fakeBackend.callCount);
            assertEquals(View.GONE, content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD).getVisibility());
            assertEquals("PRESERVED_CLIP", readClipboardText(clipboard));
        }

        // 3) onStop before worker starts prevents backend call.
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popup).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            ((EditText) content.findViewWithTag(TextEditorActivity.TAG_SOURCE)).setText("sample text");

            content.findViewWithTag(TextEditorActivity.TAG_SUBMIT).performClick();
            assertEquals(1, manualExecutor.pendingCount());

            controller.stop();
            manualExecutor.runAll();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertEquals(1, fakeBackend.callCount);
        }

        // 4) onDestroy after worker finishes drops stale response.
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popup).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            ((EditText) content.findViewWithTag(TextEditorActivity.TAG_SOURCE)).setText("sample text");

            content.findViewWithTag(TextEditorActivity.TAG_SUBMIT).performClick();
            manualExecutor.runAll();
            controller.stop().destroy();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertEquals(2, fakeBackend.callCount);
            assertEquals(Activity.RESULT_CANCELED, Shadows.shadowOf(controller.get()).getResultCode());
        }
    }

    @Test
    public void cancelButtonAbortsInFlightDropsLateResultsAndAllowsCleanRetry() throws Exception {
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
        fakeBackend.configured = true;
        fakeBackend.nextResponse = "Grammar result";

        Intent popup = popupIntent("GRAMMAR");

        // 1) Cancel before worker runs aborts before calling backend.
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popup).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            ((EditText) content.findViewWithTag(TextEditorActivity.TAG_SOURCE)).setText("please check");

            content.findViewWithTag(TextEditorActivity.TAG_SUBMIT).performClick();
            assertEquals(1, manualExecutor.pendingCount());

            View cancelBtn = content.findViewWithTag(TextEditorActivity.TAG_CANCEL);
            assertTrue(cancelBtn.isShown());
            cancelBtn.performClick();

            manualExecutor.runAll();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertEquals(0, fakeBackend.callCount);
            assertFalse(cancelBtn.isShown());
            assertEquals(View.GONE, content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD).getVisibility());
        }

        // 2) Cancel after worker finishes drops late result, and queued cancelled task does not
        //    interfere with a fresh TRANSLATE request.
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popup).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            ((EditText) content.findViewWithTag(TextEditorActivity.TAG_SOURCE)).setText("please check");

            content.findViewWithTag(TextEditorActivity.TAG_SUBMIT).performClick();
            manualExecutor.runAll();
            content.findViewWithTag(TextEditorActivity.TAG_CANCEL).performClick();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertEquals(1, fakeBackend.callCount);
            assertEquals(View.GONE, content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD).getVisibility());

            content.findViewWithTag(TextEditorActivity.TAG_SUBMIT).performClick();
            content.findViewWithTag(TextEditorActivity.TAG_CANCEL).performClick();

            content.findViewWithTag(TextEditorActivity.TAG_MODE_TRANSLATE).performClick();
            fakeBackend.nextResponse = "لطفاً این را بررسی کنید.";
            content.findViewWithTag(TextEditorActivity.TAG_SUBMIT).performClick();
            assertEquals(2, manualExecutor.pendingCount());

            manualExecutor.runNext();
            Shadows.shadowOf(Looper.getMainLooper()).idle();
            assertEquals(1, fakeBackend.callCount);
            assertEquals(View.GONE, content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD).getVisibility());

            manualExecutor.runNext();
            Shadows.shadowOf(Looper.getMainLooper()).idle();
            assertEquals(2, fakeBackend.callCount);
            assertEquals(TextEditorClient.Mode.TRANSLATE, fakeBackend.lastMode);
            assertEquals(View.VISIBLE, content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD).getVisibility());
            assertEquals(
                    "لطفاً این را بررسی کنید.",
                    ((TextView) content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_TEXT))
                            .getText().toString()
            );
        }
    }

    @Test
    public void recreationPreservesSelectedModeDropsSensitiveTextAndNeverAutoSends()
            throws Exception {
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
        fakeBackend.configured = true;
        fakeBackend.nextResponse = "Recreated response";

        Intent popup = popupIntent("GRAMMAR");

        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popup).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            ((EditText) content.findViewWithTag(TextEditorActivity.TAG_SOURCE)).setText("private draft");
            content.findViewWithTag(TextEditorActivity.TAG_MODE_TRANSLATE).performClick();
            content.findViewWithTag(TextEditorActivity.TAG_SUBMIT).performClick();
            assertEquals(1, manualExecutor.pendingCount());

            controller.recreate();
            manualExecutor.runAll();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            TextEditorActivity recreated = controller.get();
            View recreatedContent = recreated.findViewById(android.R.id.content);
            EditText recreatedSource = recreatedContent.findViewWithTag(TextEditorActivity.TAG_SOURCE);

            assertEquals(0, fakeBackend.callCount);
            assertEquals(0, manualExecutor.pendingCount());
            assertEquals("", recreatedSource.getText().toString());
            assertTrue(recreatedContent.findViewWithTag(TextEditorActivity.TAG_MODE_TRANSLATE).isSelected());
            assertEquals(
                    View.GONE,
                    recreatedContent.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD).getVisibility()
            );
        }
    }

    @Test
    public void touchGuardConsumesObscuredTouchesOnPasteModeAndSubmitInPopupAndManual()
            throws Exception {
        seedClipboard("SENSITIVE_CLIP");
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
        fakeBackend.configured = true;
        fakeBackend.nextResponse = "Edited";

        // 1) Popup dialog: obscured touches on Paste and Submit must not paste or send.
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popupIntent("GRAMMAR")).setup()) {
            TextEditorActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);
            EditText source = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);

            dispatchObscuredTap(
                    activity,
                    content.findViewWithTag(TextEditorActivity.TAG_PASTE),
                    MotionEvent.FLAG_WINDOW_IS_OBSCURED
            );
            assertEquals("", source.getText().toString());

            source.setText("simple text");
            dispatchObscuredTap(
                    activity,
                    content.findViewWithTag(TextEditorActivity.TAG_SUBMIT),
                    MotionEvent.FLAG_WINDOW_IS_PARTIALLY_OBSCURED
            );

            assertEquals(0, manualExecutor.pendingCount());
            assertEquals(0, fakeBackend.callCount);
            assertFalse(activity.isFinishing());
            assertEquals(Activity.RESULT_CANCELED, Shadows.shadowOf(activity).getResultCode());
        }

        // 2) Manual flow: obscured touches on Paste and Submit must not paste or send.
        Intent manual = new Intent(app, TextEditorActivity.class);
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, manual).setup()) {
            TextEditorActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);
            EditText source = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);

            dispatchObscuredTap(
                    activity,
                    content.findViewWithTag(TextEditorActivity.TAG_PASTE),
                    MotionEvent.FLAG_WINDOW_IS_OBSCURED
            );
            assertEquals("", source.getText().toString());

            source.setText("manual text");
            dispatchObscuredTap(
                    activity,
                    content.findViewWithTag(TextEditorActivity.TAG_SUBMIT),
                    MotionEvent.FLAG_WINDOW_IS_OBSCURED
            );

            assertEquals(0, manualExecutor.pendingCount());
            assertEquals(0, fakeBackend.callCount);
        }
    }

    @Test
    public void pasteAndRunPastesReplacesOldDraftAndSubmitsSelectedModeAcrossAllModes()
            throws Exception {
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
        fakeBackend.configured = true;

        String[] modeNames = new String[] {"GRAMMAR", "FORMAL", "TRANSLATE"};
        TextEditorClient.Mode[] modes = new TextEditorClient.Mode[] {
                TextEditorClient.Mode.GRAMMAR,
                TextEditorClient.Mode.FORMAL,
                TextEditorClient.Mode.TRANSLATE
        };
        int[] expectedLabelRes = new int[] {
                R.string.walkie_editor_btn_paste_and_run_grammar,
                R.string.walkie_editor_btn_paste_and_run_formal,
                R.string.walkie_editor_btn_paste_and_run_translate
        };

        int expectedCalls = 0;
        for (int i = 0; i < modeNames.length; i++) {
            String clipText = "متن کلیپ‌بورد برای حالت " + modeNames[i];
            seedClipboard(clipText);
            fakeBackend.nextResponse = "خروجی " + modeNames[i];

            try (ActivityController<TextEditorActivity> controller =
                    Robolectric.buildActivity(
                            TextEditorActivity.class,
                            popupIntent(modeNames[i])
                    ).setup()) {
                TextEditorActivity activity = controller.get();
                View content = activity.findViewById(android.R.id.content);
                EditText source = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);
                View pasteAndRunBtn = content.findViewWithTag(TextEditorActivity.TAG_PASTE_AND_RUN);
                View previewCard = content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD);
                TextView previewText = content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_TEXT);

                assertNotNull(pasteAndRunBtn);
                assertEquals(View.VISIBLE, pasteAndRunBtn.getVisibility());
                assertEquals(
                        activity.getString(expectedLabelRes[i]),
                        collectText(pasteAndRunBtn)
                );

                // Never auto-reads clipboard or auto-sends on launch.
                assertEquals("", source.getText().toString());
                assertEquals(expectedCalls, fakeBackend.callCount);
                assertEquals(0, manualExecutor.pendingCount());

                // Pre-existing draft text must be replaced cleanly (not appended) on Paste & Run.
                source.setText("پیش‌نویس قدیمی");
                pasteAndRunBtn.performClick();

                assertEquals(clipText, source.getText().toString());
                assertEquals(1, manualExecutor.pendingCount());
                assertFalse("Paste & Run must be disabled while loading", pasteAndRunBtn.isEnabled());

                manualExecutor.runAll();
                Shadows.shadowOf(Looper.getMainLooper()).idle();
                expectedCalls++;

                assertEquals(expectedCalls, fakeBackend.callCount);
                assertEquals(clipText, fakeBackend.lastInput);
                assertEquals(modes[i], fakeBackend.lastMode);
                assertEquals(View.VISIBLE, previewCard.getVisibility());
                assertEquals("خروجی " + modeNames[i], previewText.getText().toString());
                assertTrue("Paste & Run must re-enable after completion", pasteAndRunBtn.isEnabled());
            }
        }

        // Switching mode inside an open activity dynamically updates TAG_PASTE_AND_RUN label.
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popupIntent("GRAMMAR")).setup()) {
            TextEditorActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);
            View pasteAndRunBtn = content.findViewWithTag(TextEditorActivity.TAG_PASTE_AND_RUN);

            assertEquals(
                    activity.getString(R.string.walkie_editor_btn_paste_and_run_grammar),
                    collectText(pasteAndRunBtn)
            );
            content.findViewWithTag(TextEditorActivity.TAG_MODE_FORMAL).performClick();
            assertEquals(
                    activity.getString(R.string.walkie_editor_btn_paste_and_run_formal),
                    collectText(pasteAndRunBtn)
            );
            content.findViewWithTag(TextEditorActivity.TAG_MODE_TRANSLATE).performClick();
            assertEquals(
                    activity.getString(R.string.walkie_editor_btn_paste_and_run_translate),
                    collectText(pasteAndRunBtn)
            );
        }
    }

    @Test
    public void pasteAndRunWithEmptyOrBlankClipboardShowsHintPreservesDraftAndNeverSends()
            throws Exception {
        ClipboardManager clipboard = app.getSystemService(ClipboardManager.class);
        assertNotNull(clipboard);
        clipboard.clearPrimaryClip();

        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
        fakeBackend.configured = true;

        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popupIntent("GRAMMAR")).setup()) {
            TextEditorActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);
            EditText source = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);
            View pasteAndRunBtn = content.findViewWithTag(TextEditorActivity.TAG_PASTE_AND_RUN);
            TextView status = content.findViewWithTag(TextEditorActivity.TAG_STATUS);
            View previewCard = content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD);

            // 1) Completely empty clipboard preserves existing draft and shows paste hint.
            source.setText("پیش‌نویس حفظ‌شده");
            pasteAndRunBtn.performClick();

            assertEquals("پیش‌نویس حفظ‌شده", source.getText().toString());
            assertEquals(0, manualExecutor.pendingCount());
            assertEquals(0, fakeBackend.callCount);
            assertEquals(View.GONE, previewCard.getVisibility());
            assertEquals(View.VISIBLE, status.getVisibility());
            assertEquals(
                    activity.getString(R.string.walkie_editor_info_paste_hint),
                    status.getText().toString()
            );

            // 2) Whitespace/invisible-only clipboard also preserves draft and never submits.
            seedClipboard("   \u200c\u200b  ");
            pasteAndRunBtn.performClick();

            assertEquals("پیش‌نویس حفظ‌شده", source.getText().toString());
            assertEquals(0, manualExecutor.pendingCount());
            assertEquals(0, fakeBackend.callCount);
            assertEquals(
                    activity.getString(R.string.walkie_editor_info_paste_hint),
                    status.getText().toString()
            );
        }
    }

    @Test
    public void pasteAndRunWithOversizedClipboardShowsOverLimitErrorAndNeverSends()
            throws Exception {
        String oversized = "آ".repeat(PolishClient.MAX_INPUT_CHARS + 50);
        seedClipboard(oversized);
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
        fakeBackend.configured = true;

        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popupIntent("FORMAL")).setup()) {
            TextEditorActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);
            EditText source = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);
            View pasteAndRunBtn = content.findViewWithTag(TextEditorActivity.TAG_PASTE_AND_RUN);
            TextView status = content.findViewWithTag(TextEditorActivity.TAG_STATUS);
            View previewCard = content.findViewWithTag(TextEditorActivity.TAG_PREVIEW_CARD);

            pasteAndRunBtn.performClick();
            manualExecutor.runAll();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertEquals(
                    "Oversized Paste & Run must NOT silently truncate text",
                    oversized.length(),
                    source.getText().length()
            );
            assertEquals(0, fakeBackend.callCount);
            assertEquals(View.GONE, previewCard.getVisibility());
            assertEquals(View.VISIBLE, status.getVisibility());
            assertEquals(
                    activity.getString(R.string.walkie_editor_err_too_long, PolishClient.MAX_INPUT_CHARS),
                    status.getText().toString()
            );
        }
    }

    @Test
    public void pasteAndRunAndCopyAndCloseRespectTouchGuard() throws Exception {
        ClipboardManager clipboard = seedClipboard("SENSITIVE_CLIP");
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
        fakeBackend.configured = true;
        fakeBackend.nextResponse = "پاسخ امن";

        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popupIntent("GRAMMAR")).setup()) {
            TextEditorActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);
            EditText source = content.findViewWithTag(TextEditorActivity.TAG_SOURCE);
            View pasteAndRunBtn = content.findViewWithTag(TextEditorActivity.TAG_PASTE_AND_RUN);

            dispatchObscuredTap(activity, pasteAndRunBtn, MotionEvent.FLAG_WINDOW_IS_OBSCURED);
            assertEquals("", source.getText().toString());
            assertEquals(0, manualExecutor.pendingCount());
            assertEquals(0, fakeBackend.callCount);

            dispatchObscuredTap(
                    activity,
                    pasteAndRunBtn,
                    MotionEvent.FLAG_WINDOW_IS_PARTIALLY_OBSCURED
            );
            assertEquals("", source.getText().toString());
            assertEquals(0, manualExecutor.pendingCount());
            assertEquals(0, fakeBackend.callCount);

            // Produce a preview via legitimate explicit click, then verify Copy & Close is guarded.
            pasteAndRunBtn.performClick();
            manualExecutor.runAll();
            Shadows.shadowOf(Looper.getMainLooper()).idle();
            assertEquals(1, fakeBackend.callCount);

            View copyAndCloseBtn = content.findViewWithTag(TextEditorActivity.TAG_COPY_AND_CLOSE);
            assertNotNull(copyAndCloseBtn);
            assertTrue(copyAndCloseBtn.isShown());

            dispatchObscuredTap(activity, copyAndCloseBtn, MotionEvent.FLAG_WINDOW_IS_OBSCURED);
            assertFalse("Obscured Copy & Close tap must not finish activity", activity.isFinishing());
            assertEquals("SENSITIVE_CLIP", readClipboardText(clipboard));
        }
    }

    @Test
    public void popupCopyAndCloseWritesSensitiveClipboardAndFinishesImmediately()
            throws Exception {
        ClipboardManager clipboard = seedClipboard("متن خام برای ویرایش");
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
        fakeBackend.configured = true;
        fakeBackend.nextResponse = "متن نهایی آماده ارسال";

        // 1) Popup mode: Paste & Run -> Copy & Close writes sensitive clip and calls finish().
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popupIntent("GRAMMAR")).setup()) {
            TextEditorActivity activity = controller.get();
            ShadowActivity shadow = Shadows.shadowOf(activity);
            View content = activity.findViewById(android.R.id.content);

            View pasteAndRunBtn = content.findViewWithTag(TextEditorActivity.TAG_PASTE_AND_RUN);
            View copyAndCloseBtn = content.findViewWithTag(TextEditorActivity.TAG_COPY_AND_CLOSE);
            View copyBtn = content.findViewWithTag(TextEditorActivity.TAG_COPY);

            assertNotNull(copyAndCloseBtn);
            assertNotNull(copyBtn);
            assertFalse("Copy & Close must be disabled before preview is ready", copyAndCloseBtn.isEnabled());

            pasteAndRunBtn.performClick();
            manualExecutor.runAll();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertTrue("Copy & Close must be enabled when preview is ready", copyAndCloseBtn.isEnabled());
            assertEquals(
                    activity.getString(R.string.walkie_editor_btn_copy_and_close),
                    collectText(copyAndCloseBtn)
            );
            assertFalse(activity.isFinishing());

            WalkiePrefs.setClipboardPreviewHidden(app, true);
            copyAndCloseBtn.performClick();

            ClipData clip = clipboard.getPrimaryClip();
            assertNotNull(clip);
            assertEquals("متن نهایی آماده ارسال", clip.getItemAt(0).getText().toString());
            PersistableBundle extras = clip.getDescription().getExtras();
            assertNotNull(extras);
            assertTrue(extras.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE, false));
            assertTrue("Copy & Close must finish popup immediately", activity.isFinishing());
            assertEquals(Activity.RESULT_CANCELED, shadow.getResultCode());
            assertNull(shadow.getResultIntent());
        }

        // 2) Full-screen manual mode: TAG_COPY_AND_CLOSE is omitted/gone while TAG_COPY remains.
        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(
                        TextEditorActivity.class,
                        new Intent(app, TextEditorActivity.class)
                ).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            View copyAndCloseBtn = content.findViewWithTag(TextEditorActivity.TAG_COPY_AND_CLOSE);
            assertTrue(
                    "Full-screen manual mode should omit or hide TAG_COPY_AND_CLOSE",
                    copyAndCloseBtn == null || copyAndCloseBtn.getVisibility() == View.GONE
            );
            assertNotNull(content.findViewWithTag(TextEditorActivity.TAG_COPY));
            assertNotNull(content.findViewWithTag(TextEditorActivity.TAG_PASTE_AND_RUN));
        }
    }

    @Test
    @Config(qualifiers = "w320dp-h640dp-xxhdpi")
    public void popupQuickActionsAndPreviewButtonsHavePositiveSizeOnNarrow320dpScreen()
            throws Exception {
        seedClipboard("سلام تست عرض کم");
        SmartTextPrefs.save(app, "https://api.example.invalid/v1", "demo", "", false);
        fakeBackend.configured = true;
        fakeBackend.nextResponse = "سلام، تست عرض کم.";

        try (ActivityController<TextEditorActivity> controller =
                Robolectric.buildActivity(TextEditorActivity.class, popupIntent("TRANSLATE")).setup()) {
            TextEditorActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);

            View pasteAndRunBtn = content.findViewWithTag(TextEditorActivity.TAG_PASTE_AND_RUN);
            View pasteBtn = content.findViewWithTag(TextEditorActivity.TAG_PASTE);
            View submitBtn = content.findViewWithTag(TextEditorActivity.TAG_SUBMIT);

            assertTrue("TAG_PASTE_AND_RUN width must be > 0", pasteAndRunBtn.getWidth() > 0);
            assertTrue("TAG_PASTE_AND_RUN height must be > 0", pasteAndRunBtn.getHeight() > 0);
            assertTrue("TAG_PASTE width must be > 0", pasteBtn.getWidth() > 0);
            assertTrue("TAG_PASTE height must be > 0", pasteBtn.getHeight() > 0);
            assertTrue("TAG_SUBMIT width must be > 0", submitBtn.getWidth() > 0);
            assertTrue("TAG_SUBMIT height must be > 0", submitBtn.getHeight() > 0);

            pasteAndRunBtn.performClick();
            manualExecutor.runAll();
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            View copyAndCloseBtn = content.findViewWithTag(TextEditorActivity.TAG_COPY_AND_CLOSE);
            View copyBtn = content.findViewWithTag(TextEditorActivity.TAG_COPY);
            assertTrue("TAG_COPY_AND_CLOSE width must be > 0", copyAndCloseBtn.getWidth() > 0);
            assertTrue("TAG_COPY_AND_CLOSE height must be > 0", copyAndCloseBtn.getHeight() > 0);
            assertTrue("TAG_COPY width must be > 0", copyBtn.getWidth() > 0);
            assertTrue("TAG_COPY height must be > 0", copyBtn.getHeight() > 0);
        }
    }

    private Intent popupIntent(String modeValue) {
        return new Intent(app, TextEditorActivity.class)
                .putExtra(TextEditorActivity.EXTRA_EDIT_MODE, modeValue);
    }

    private static boolean isThemeFloating(Activity activity) {
        TypedArray attrs = activity.obtainStyledAttributes(new int[] {android.R.attr.windowIsFloating});
        try {
            return attrs.getBoolean(0, false);
        } finally {
            attrs.recycle();
        }
    }

    private static String collectText(View root) {
        if (root == null) {
            return "";
        }
        StringBuilder sb = new StringBuilder();
        collectTextInto(root, sb);
        return sb.toString();
    }

    private static void collectTextInto(View view, StringBuilder out) {
        if (view instanceof TextView tv && tv.getText() != null) {
            if (out.length() > 0) {
                out.append(' ');
            }
            out.append(tv.getText());
        }
        if (view instanceof ViewGroup group) {
            for (int i = 0; i < group.getChildCount(); i++) {
                collectTextInto(group.getChildAt(i), out);
            }
        }
    }

    private ClipboardManager seedClipboard(String text) {
        ClipboardManager clipboard = app.getSystemService(ClipboardManager.class);
        assertNotNull(clipboard);
        clipboard.setPrimaryClip(ClipData.newPlainText("OtherApp", text));
        return clipboard;
    }

    private static String readClipboardText(ClipboardManager clipboard) {
        ClipData clip = clipboard.getPrimaryClip();
        assertNotNull(clip);
        return clip.getItemAt(0).getText().toString();
    }

    private static void dispatchObscuredTap(Activity activity, View target, int obscuredFlag) {
        assertNotNull(target);
        int[] loc = new int[2];
        target.getLocationInWindow(loc);
        float x = loc[0] + Math.max(1f, target.getWidth() * 0.5f);
        float y = loc[1] + Math.max(1f, target.getHeight() * 0.5f);

        MotionEvent down = obtainTouch(MotionEvent.ACTION_DOWN, x, y, obscuredFlag);
        MotionEvent up = obtainTouch(MotionEvent.ACTION_UP, x, y, 0);
        try {
            assertTrue(activity.dispatchTouchEvent(down));
            assertTrue(activity.dispatchTouchEvent(up));
        } finally {
            down.recycle();
            up.recycle();
        }
    }

    private static MotionEvent obtainTouch(int action, float x, float y, int flags) {
        MotionEvent.PointerProperties props = new MotionEvent.PointerProperties();
        props.id = 0;
        MotionEvent.PointerCoords coords = new MotionEvent.PointerCoords();
        coords.x = x;
        coords.y = y;
        return MotionEvent.obtain(
                0L,
                1L,
                action,
                1,
                new MotionEvent.PointerProperties[] {props},
                new MotionEvent.PointerCoords[] {coords},
                0,
                0,
                1f,
                1f,
                0,
                0,
                InputDevice.SOURCE_TOUCHSCREEN,
                flags
        );
    }

    private static final class ManualExecutor implements Executor {
        private final Queue<Runnable> queue = new ArrayDeque<>();

        @Override
        public void execute(Runnable command) {
            queue.add(command);
        }

        int pendingCount() {
            return queue.size();
        }

        void runNext() {
            Runnable next = queue.poll();
            if (next != null) {
                next.run();
            }
        }

        void runAll() {
            while (!queue.isEmpty()) {
                runNext();
            }
        }
    }

    private static final class FakeBackend implements TextEditorActivity.EditorBackend {
        boolean configured = true;
        long revision = 1L;
        String nextResponse = "متن ویرایش‌شده";
        IOException nextFailure = null;
        Runnable onEditHook = null;

        int callCount = 0;
        String lastInput = null;
        TextEditorClient.Mode lastMode = null;
        boolean activeAfterHook = true;

        @Override
        public boolean configured(Context context) {
            return configured;
        }

        @Override
        public long revision() {
            return revision;
        }

        @Override
        public String edit(
                Context context,
                String input,
                TextEditorClient.Mode mode,
                BooleanSupplier active
        ) throws IOException {
            callCount++;
            lastInput = input;
            lastMode = mode;
            if (onEditHook != null) {
                onEditHook.run();
            }
            activeAfterHook = active.getAsBoolean();
            if (nextFailure != null) {
                IOException failure = nextFailure;
                nextFailure = null;
                throw failure;
            }
            return nextResponse;
        }
    }
}
