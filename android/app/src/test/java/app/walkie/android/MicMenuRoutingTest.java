package app.walkie.android;

import static org.junit.Assert.*;

import android.Manifest;
import android.content.Context;
import android.content.Intent;
import android.view.View;
import android.widget.TextView;
import java.lang.reflect.Field;
import java.util.Set;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.Shadows;
import org.robolectric.annotation.Config;
import org.robolectric.shadows.ShadowChoreographer;
import org.robolectric.shadows.ShadowSettings;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class MicMenuRoutingTest {
    @Test public void menuSendsOnlyTheModeToThePrivateEditorAndNeverLaunchesOffline() throws Exception {
        ShadowChoreographer.setPaused(true);
        var app = RuntimeEnvironment.getApplication();
        Shadows.shadowOf(app).grantPermissions(Manifest.permission.RECORD_AUDIO);
        ShadowSettings.setCanDrawOverlays(true);
        WalkiePrefs.setClipboardMode(app);
        var controller = Robolectric.buildService(DictationService.class).create();
        try {
            var service = controller.get();
            controller.startCommand(0, 1);
            Shadows.shadowOf(android.os.Looper.getMainLooper()).idleFor(java.time.Duration.ofMillis(20));
            assertTrue(DictationService.isRunning());
            Field field = DictationService.class.getDeclaredField("floatingCallbacks");
            field.setAccessible(true);
            var menu = (FloatingMic.Callbacks) field.get(service);
            menu.onTextAction("UNKNOWN");
            assertNull(Shadows.shadowOf(app).getNextStartedActivity());
            menu.onVoiceTranslateClicked();
            assertNull(Shadows.shadowOf(app).getNextStartedActivity());
            Field stateField = DictationService.class.getDeclaredField("state");
            stateField.setAccessible(true);
            DictationState state = (DictationState) stateField.get(service);
            assertEquals(DictationState.Phase.IDLE, state.getPhase());
            Field micField = DictationService.class.getDeclaredField("floatingMic");
            micField.setAccessible(true);
            FloatingMic floatingMic = (FloatingMic) micField.get(service);
            Field bannerField = FloatingMic.class.getDeclaredField("feedbackBanner");
            bannerField.setAccessible(true);
            Field textField = FloatingMic.class.getDeclaredField("feedbackText");
            textField.setAccessible(true);
            View feedbackBanner = (View) bannerField.get(floatingMic);
            TextView feedbackText = (TextView) textField.get(floatingMic);
            if (BuildConfig.HAS_API) {
                assertEquals(View.VISIBLE, feedbackBanner.getVisibility());
                assertEquals("ابتدا سرور AI را در تنظیمات وارد کنید", feedbackText.getText().toString());
            } else {
                assertEquals(View.GONE, feedbackBanner.getVisibility());
            }
            for (String action : new String[]{"GRAMMAR", "FORMAL", "TRANSLATE"}) {
                menu.onTextAction(action);
                Intent intent = Shadows.shadowOf(app).getNextStartedActivity();
                if (BuildConfig.HAS_API) {
                    assertNotNull(intent);
                    assertEquals("app.walkie.android.TextEditorActivity", intent.getComponent().getClassName());
                    assertEquals(Set.of("walkie.edit_mode"), intent.getExtras().keySet());
                    assertEquals(action, intent.getStringExtra("walkie.edit_mode"));
                    assertNull(intent.getClipData());
                    assertNull(intent.getData());
                    assertFalse(app.getPackageManager().getActivityInfo(intent.getComponent(), 0).exported);
                } else assertNull(intent);
            }
            menu.onStopServiceClicked();
            assertFalse(DictationService.isRunning());
            menu.onTextAction("TRANSLATE");
            assertNull(Shadows.shadowOf(app).getNextStartedActivity());
        } finally {
            controller.destroy();
        }
    }

    @Test public void changingEditionDoesNotTransferDirectConsent() {
        var app = RuntimeEnvironment.getApplication();
        app.getSharedPreferences("walkie_prefs", Context.MODE_PRIVATE).edit()
                .putBoolean("direct_mode", true).putBoolean("direct_consent", true)
                .putBoolean("direct_consent_assisted", !BuildConfig.HAS_API).apply();
        assertFalse(WalkiePrefs.hasDirectConsent(app));
        assertFalse(WalkiePrefs.isDirect(app));
        assertTrue(WalkiePrefs.resetUnsupportedDirectMode(app));
        if (BuildConfig.HAS_DIRECT_INPUT) {
            WalkiePrefs.grantDirectConsentAndEnable(app);
            assertTrue(WalkiePrefs.isDirect(app));
            assertFalse(WalkiePrefs.resetUnsupportedDirectMode(app));
        }
    }
}
