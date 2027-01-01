package app.walkie.android;

import android.app.Application;
import android.content.Context;
import android.content.SharedPreferences;
import android.view.View;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.annotation.Config;

import static org.junit.Assert.*;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class ClipboardOnlyTest {
    @Test
    public void directConsentCannotCarryOverOrBeEnabled() {
        Application app = RuntimeEnvironment.getApplication();
        SharedPreferences prefs = app.getSharedPreferences("walkie_prefs", Context.MODE_PRIVATE);
        prefs.edit().putBoolean("direct_mode", true).putBoolean("direct_consent", true)
                .putBoolean("onboarding_done", true).apply();
        assertFalse(WalkiePrefs.isDirect(app));
        assertTrue(WalkiePrefs.resetUnsupportedDirectMode(app));
        assertFalse(WalkiePrefs.isOnboardingDone(app));
        assertFalse(prefs.contains("direct_consent"));
        WalkiePrefs.grantDirectConsentAndEnable(app);
        assertFalse(WalkiePrefs.hasDirectConsent(app));
        assertFalse(WalkiePrefs.enableDirectIfConsented(app));
        assertFalse(WalkiePrefs.isDirect(app));
        WalkiePrefs.setOnboardingDone(app, true);
        assertFalse(WalkiePrefs.resetUnsupportedDirectMode(app));
        assertTrue(WalkiePrefs.isOnboardingDone(app));
    }

    @Test
    public void onlyClipboardIsOffered() {
        try (var controller = Robolectric.buildActivity(MainActivity.class).create()) {
            MainActivity activity = controller.get();
            View root = activity.findViewById(android.R.id.content);
            assertNull(root.findViewWithTag("direct-mode"));
            root.findViewWithTag("open-settings").performClick();
            assertNotNull(root.findViewWithTag("clipboard-preview"));
            assertNull(root.findViewWithTag("direct-mode"));
            assertNull(root.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH));
        }
    }
}
