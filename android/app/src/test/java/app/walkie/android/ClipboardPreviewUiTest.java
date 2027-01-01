package app.walkie.android;

import android.view.View;
import android.widget.Switch;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.annotation.Config;

import static org.junit.Assert.*;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class ClipboardPreviewUiTest {
    private static Switch findSwitch(View view) {
        return view.findViewWithTag("clipboard-preview");
    }

    private static void openSettings(View content) {
        View openSettings = content.findViewWithTag("open-settings");
        assertNotNull(openSettings);
        assertTrue(openSettings.isClickable());
        openSettings.performClick();
        assertNotNull(content.findViewWithTag("settings-back"));
    }

    @Test
    public void previewChoiceLivesInSettingsOnlyAndPersistsFromOnboardingToHome() {
        var app = RuntimeEnvironment.getApplication();
        WalkiePrefs.setOnboardingDone(app, false);
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            assertNull(findSwitch(content));

            openSettings(content);
            Switch toggle = findSwitch(content);
            assertNotNull(toggle);
            assertFalse(toggle.isChecked());
            toggle.performClick();
            assertTrue(WalkiePrefs.isClipboardPreviewHidden(app));
            Switch toggleAfter = findSwitch(content);
            assertNotNull(toggleAfter);
            assertTrue(toggleAfter.isChecked());

            View back = content.findViewWithTag("settings-back");
            assertNotNull(back);
            back.performClick();
            assertNull(findSwitch(content));
            assertFalse(WalkiePrefs.isOnboardingDone(app));
        }

        WalkiePrefs.setOnboardingDone(app, true);
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            assertNull(findSwitch(content));

            openSettings(content);
            Switch toggle = findSwitch(content);
            assertNotNull(toggle);
            assertTrue(toggle.isChecked());
            if (toggle.getParent() instanceof View parent && parent.isClickable()) {
                parent.performClick();
            } else {
                toggle.performClick();
            }
            Switch toggleAfter = findSwitch(content);
            assertNotNull(toggleAfter);
            assertFalse(toggleAfter.isChecked());
            assertFalse(WalkiePrefs.isClipboardPreviewHidden(app));
        }
    }

    @Test
    public void previewControlIsOnlyHiddenInSettingsWhenDirectInsertionIsAvailableAndSelected() {
        var app = RuntimeEnvironment.getApplication();
        WalkiePrefs.grantDirectConsentAndEnable(app);
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            assertNull(findSwitch(content));

            openSettings(content);
            Switch toggle = findSwitch(content);
            assertEquals(BuildConfig.HAS_DIRECT_INPUT, toggle == null);

            if (BuildConfig.HAS_DIRECT_INPUT) {
                Switch directSwitch = content.findViewWithTag("direct-mode");
                assertNotNull(directSwitch);
                assertTrue(directSwitch.isChecked());
                directSwitch.performClick();

                assertFalse(WalkiePrefs.isDirect(app));
                assertNotNull(findSwitch(content));
            }
        }
    }
}
