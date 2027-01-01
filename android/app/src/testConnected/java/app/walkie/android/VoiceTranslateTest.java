package app.walkie.android;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

import android.Manifest;
import android.content.ClipboardManager;
import android.os.Looper;
import android.view.View;
import android.widget.TextView;
import java.io.IOException;
import java.lang.reflect.Field;
import java.time.Duration;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import org.junit.After;
import org.junit.Before;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.Shadows;
import org.robolectric.android.controller.ServiceController;
import org.robolectric.annotation.Config;
import org.robolectric.shadows.ShadowChoreographer;
import org.robolectric.shadows.ShadowSettings;

/**
 * Robolectric unit tests for direct voice-to-translation ("گفتار و ترجمه") in API-enabled flavors
 * (Connected and Assisted).
 */
@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class VoiceTranslateTest {

    @Before
    public void setUp() {
        ShadowChoreographer.setPaused(true);
        VoiceTranslateBridge.clearTestOverrides();
        SmartTextPrefs.clear(RuntimeEnvironment.getApplication());
    }

    @After
    public void tearDown() {
        VoiceTranslateBridge.clearTestOverrides();
        SmartTextPrefs.clear(RuntimeEnvironment.getApplication());
    }

    @Test
    public void unconfiguredApiShowsWarningAndDoesNotStartRecording() throws Exception {
        ServiceController<DictationService> controller = startClipboardService();
        DictationService service = controller.get();
        try {
            FloatingMic.Callbacks callbacks = (FloatingMic.Callbacks) getField(service, "floatingCallbacks");
            DictationState state = (DictationState) getField(service, "state");

            callbacks.onVoiceTranslateClicked();

            assertEquals(DictationState.Phase.IDLE, state.getPhase());
            assertNull(Shadows.shadowOf(service.getApplication()).getNextStartedActivity());
            assertEquals(View.VISIBLE, feedbackBanner(service).getVisibility());
            assertEquals("ابتدا سرور AI را در تنظیمات وارد کنید", feedbackText(service).getText().toString());
        } finally {
            controller.destroy();
        }
    }

    @Test
    public void bridgeConfigurationFollowsTextEditorClientEvenWhenAutoVoicePolishIsOff() throws Exception {
        var app = RuntimeEnvironment.getApplication();
        assertFalse(VoiceTranslateBridge.isConfigured(app));
        assertThrows(
                IOException.class,
                () -> VoiceTranslateBridge.translate(app, "سلام دنیا", () -> true));

        SmartTextPrefs.save(app, "https://example.org/v1", "gpt-4o-mini", "", false);
        assertFalse(SmartTextPrefs.enabled(app));
        assertTrue(TextEditorClient.configured(app));
        assertTrue(VoiceTranslateBridge.isConfigured(app));
    }

    @Test
    public void configuredVoiceTranslateDeliversTranslationToClipboardWithTargetFeedback()
            throws Exception {
        var app = RuntimeEnvironment.getApplication();
        SmartTextPrefs.setTranslationLanguage(app, TranslationLanguage.GERMAN);
        AtomicReference<String> receivedInput = new AtomicReference<>();
        AtomicReference<Boolean> activeInsideBridge = new AtomicReference<>();
        VoiceTranslateBridge.setTestOverrides(
                () -> true,
                (ctx, text, active) -> {
                    receivedInput.set(text);
                    activeInsideBridge.set(active.getAsBoolean());
                    return "  Guten Tag, Welt  ";
                });

        ServiceController<DictationService> controller = startClipboardService();
        DictationService service = controller.get();
        try {
            DictationState state = (DictationState) getField(service, "state");
            long sessionId = state.startRecording(false, false, 1_000L).sessionId;
            assertTrue(state.finishRecording(sessionId, false).accepted);
            long capturedRevision = SmartTextPrefs.revision();

            SmartTextPrefs.Result result = service.translateCapturedText(
                    app, sessionId, false, capturedRevision, "سلام دنیا");

            assertEquals("سلام دنیا", receivedInput.get());
            assertEquals(Boolean.TRUE, activeInsideBridge.get());
            assertEquals("Guten Tag, Welt", result.text());
            assertFalse(result.fallback());

            service.handleRecognitionResult(
                    sessionId,
                    result.text(),
                    false,
                    result.fallback(),
                    true,
                    TranslationLanguage.GERMAN);

            ClipboardManager clipboard = service.getSystemService(ClipboardManager.class);
            assertNotNull(clipboard);
            assertEquals("Guten Tag, Welt", clipboard.getPrimaryClip().getItemAt(0).getText().toString());
            assertEquals(DictationState.Phase.IDLE, state.getPhase());
            assertEquals(View.VISIBLE, feedbackBanner(service).getVisibility());
            assertEquals("ترجمه به آلمانی کپی شد", feedbackText(service).getText().toString());
        } finally {
            controller.destroy();
        }
    }

    @Test
    public void apiFailureFallsBackToPersianTranscriptWithWarningFeedback() throws Exception {
        var app = RuntimeEnvironment.getApplication();
        VoiceTranslateBridge.setTestOverrides(
                () -> true,
                (ctx, text, active) -> {
                    throw new IOException("simulated provider outage");
                });

        ServiceController<DictationService> controller = startClipboardService();
        DictationService service = controller.get();
        try {
            DictationState state = (DictationState) getField(service, "state");
            long sessionId = state.startRecording(false, false, 1_000L).sessionId;
            assertTrue(state.finishRecording(sessionId, false).accepted);
            long capturedRevision = SmartTextPrefs.revision();

            SmartTextPrefs.Result result = service.translateCapturedText(
                    app, sessionId, false, capturedRevision, "این متن فارسی است");

            assertEquals("این متن فارسی است", result.text());
            assertTrue(result.fallback());

            service.handleRecognitionResult(
                    sessionId,
                    result.text(),
                    false,
                    result.fallback(),
                    true,
                    TranslationLanguage.ENGLISH);

            ClipboardManager clipboard = service.getSystemService(ClipboardManager.class);
            assertNotNull(clipboard);
            assertEquals(
                    "این متن فارسی است",
                    clipboard.getPrimaryClip().getItemAt(0).getText().toString());
            assertEquals(View.VISIBLE, feedbackBanner(service).getVisibility());
            assertEquals("ترجمه ناموفق؛ متن فارسی کپی شد", feedbackText(service).getText().toString());
        } finally {
            controller.destroy();
        }
    }

    @Test
    public void emptyTranslationFallsBackToPersianTranscript() throws Exception {
        var app = RuntimeEnvironment.getApplication();
        VoiceTranslateBridge.setTestOverrides(() -> true, (ctx, text, active) -> "   ");

        ServiceController<DictationService> controller = startClipboardService();
        DictationService service = controller.get();
        try {
            DictationState state = (DictationState) getField(service, "state");
            long sessionId = state.startRecording(false, false, 1_000L).sessionId;
            assertTrue(state.finishRecording(sessionId, false).accepted);

            SmartTextPrefs.Result result = service.translateCapturedText(
                    app, sessionId, false, SmartTextPrefs.revision(), "سلام");

            assertEquals("سلام", result.text());
            assertTrue(result.fallback());
        } finally {
            controller.destroy();
        }
    }

    @Test
    public void revisionChangeBeforeOrDuringTranslationDiscardsStaleTranslation() throws Exception {
        var app = RuntimeEnvironment.getApplication();
        AtomicInteger calls = new AtomicInteger();
        VoiceTranslateBridge.setTestOverrides(
                () -> true,
                (ctx, text, active) -> {
                    calls.incrementAndGet();
                    SmartTextPrefs.setTranslationLanguage(app, TranslationLanguage.FRENCH);
                    return "Stale output";
                });

        ServiceController<DictationService> controller = startClipboardService();
        DictationService service = controller.get();
        try {
            DictationState state = (DictationState) getField(service, "state");
            long sessionId = state.startRecording(false, false, 1_000L).sessionId;
            assertTrue(state.finishRecording(sessionId, false).accepted);

            // 1. Revision changed BEFORE translateCapturedText: bridge must not be called.
            long staleRevision = SmartTextPrefs.revision();
            SmartTextPrefs.setTranslationLanguage(app, TranslationLanguage.SPANISH);
            SmartTextPrefs.Result beforeResult = service.translateCapturedText(
                    app, sessionId, false, staleRevision, "سلام");
            assertEquals(0, calls.get());
            assertEquals("سلام", beforeResult.text());
            assertTrue(beforeResult.fallback());

            // 2. Revision changed DURING translateCapturedText: returned translation must be discarded.
            long currentRevision = SmartTextPrefs.revision();
            SmartTextPrefs.Result duringResult = service.translateCapturedText(
                    app, sessionId, false, currentRevision, "سلام");
            assertEquals(1, calls.get());
            assertEquals("سلام", duringResult.text());
            assertTrue(duringResult.fallback());
        } finally {
            controller.destroy();
        }
    }

    private ServiceController<DictationService> startClipboardService() {
        var app = RuntimeEnvironment.getApplication();
        Shadows.shadowOf(app).grantPermissions(Manifest.permission.RECORD_AUDIO);
        ShadowSettings.setCanDrawOverlays(true);
        WalkiePrefs.setClipboardMode(app);
        ServiceController<DictationService> controller =
                Robolectric.buildService(DictationService.class).create();
        controller.startCommand(0, 1);
        Shadows.shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(20));
        assertTrue(DictationService.isRunning());
        return controller;
    }

    private static View feedbackBanner(DictationService service) throws Exception {
        FloatingMic mic = (FloatingMic) getField(service, "floatingMic");
        return (View) getField(mic, "feedbackBanner");
    }

    private static TextView feedbackText(DictationService service) throws Exception {
        FloatingMic mic = (FloatingMic) getField(service, "floatingMic");
        return (TextView) getField(mic, "feedbackText");
    }

    private static Object getField(Object target, String name) throws Exception {
        Field f = target.getClass().getDeclaredField(name);
        f.setAccessible(true);
        return f.get(target);
    }
}
