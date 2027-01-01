package app.walkie.android;

import android.content.Context;
import android.view.View;
import android.view.ViewGroup;
import android.widget.LinearLayout;
import android.widget.Switch;
import android.widget.TextView;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.annotation.Config;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;
import static org.junit.Assume.assumeTrue;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class VoicePolishModeTest {

    private final Context app = RuntimeEnvironment.getApplication();

    @Test
    public void defaultsOffAndStaysDisabledWithoutApi() {
        assertFalse(VoicePolishMode.isNormal(app));
        assertFalse(SmartTextPrefs.enabled(app));
        assertFalse(SmartTextPrefs.capture(app).normal());

        if (!BuildConfig.HAS_API) {
            VoicePolishMode.setNormal(app, true);
            assertFalse(VoicePolishMode.isNormal(app));
            assertFalse(SmartTextPrefs.capture(app).normal());

            // Even pre-populated preferences cannot enable Normal on offline flavors.
            app.getSharedPreferences("voice_polish_mode", Context.MODE_PRIVATE)
                    .edit()
                    .putBoolean("normal", true)
                    .apply();
            assertFalse(VoicePolishMode.isNormal(app));
            assertFalse(SmartTextPrefs.capture(app).normal());

            WalkiePrefs.setOnboardingDone(app, true);
            try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
                MainActivity activity = controller.get();
                View content = activity.findViewById(android.R.id.content);
                assertNull(content.findViewWithTag(VoicePolishMode.ROW_TAG));
                assertNull(content.findViewWithTag(VoicePolishMode.SWITCH_TAG));

                View openSettings = content.findViewWithTag("open-settings");
                assertNotNull(openSettings);
                openSettings.performClick();
                assertNull(content.findViewWithTag(VoicePolishMode.ROW_TAG));
                assertNull(content.findViewWithTag(VoicePolishMode.SWITCH_TAG));

                LinearLayout container = new LinearLayout(activity);
                assertNull(VoicePolishMode.createToggleRow(activity, null));
                assertNull(VoicePolishMode.attachToggleRow(container, activity, null));
                assertEquals(0, container.getChildCount());
            }
        }
    }

    @Test
    public void connectedTogglePersistsLocallyWithoutEnablingApiAndPlanCapturesAtStart() {
        assumeTrue(BuildConfig.HAS_API);

        WalkiePrefs.setOnboardingDone(app, true);
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            WalkieUi.Fonts fonts = WalkieUi.Fonts.load(activity);
            LinearLayout container = new LinearLayout(activity);

            View row = VoicePolishMode.attachToggleRow(container, activity, fonts);
            assertNotNull(row);
            assertEquals(1, container.getChildCount());

            Switch toggle = row.findViewWithTag(VoicePolishMode.SWITCH_TAG);
            assertNotNull(toggle);
            assertFalse(toggle.isChecked());
            assertFalse(VoicePolishMode.isNormal(app));
            assertFalse(SmartTextPrefs.enabled(app));

            String combinedText = collectText(row);
            assertTrue(combinedText.contains("ویرایش حداقلی"));
            assertTrue(combinedText.contains("دیکته"));

            long revBefore = SmartTextPrefs.revision();
            SmartTextPrefs.Plan cleanPlan = SmartTextPrefs.capture(app);
            assertFalse(cleanPlan.normal());
            assertFalse(cleanPlan.online());

            // Enable Normal via toggle: persists locally, never enables API or bumps provider revision.
            toggle.performClick();
            assertTrue(toggle.isChecked());
            assertTrue(VoicePolishMode.isNormal(app));
            assertFalse(SmartTextPrefs.enabled(app));
            assertEquals(revBefore, SmartTextPrefs.revision());

            // Earlier plan keeps its start-of-recording Clean mode; new capture sees Normal.
            assertFalse(cleanPlan.normal());
            SmartTextPrefs.Plan normalPlan = SmartTextPrefs.capture(app);
            assertTrue(normalPlan.normal());
            assertFalse(normalPlan.online());

            // Freshly built row reflects persisted Normal state.
            View reloaded = VoicePolishMode.createToggleRow(activity, fonts);
            assertNotNull(reloaded);
            Switch reloadedToggle = reloaded.findViewWithTag(VoicePolishMode.SWITCH_TAG);
            assertNotNull(reloadedToggle);
            assertTrue(reloadedToggle.isChecked());

            // Clicking the row toggles back to default Clean without affecting captured normalPlan.
            reloaded.performClick();
            assertFalse(reloadedToggle.isChecked());
            assertFalse(VoicePolishMode.isNormal(app));
            assertTrue(normalPlan.normal());
            assertFalse(SmartTextPrefs.capture(app).normal());
            assertFalse(SmartTextPrefs.enabled(app));
        }
    }

    @Test
    public void toggleLivesOnlyInSettingsNotOnHomeOrOnboarding() {
        for (boolean onboardingDone : new boolean[]{false, true}) {
            VoicePolishMode.clear(app);
            WalkiePrefs.setOnboardingDone(app, onboardingDone);
            try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
                View content = controller.get().findViewById(android.R.id.content);
                assertNull(content.findViewWithTag(VoicePolishMode.ROW_TAG));
                assertNull(content.findViewWithTag(VoicePolishMode.SWITCH_TAG));

                View openSettings = content.findViewWithTag("open-settings");
                assertNotNull(openSettings);
                openSettings.performClick();
                assertNotNull(content.findViewWithTag("settings-back"));

                View row = content.findViewWithTag(VoicePolishMode.ROW_TAG);
                Switch toggle = content.findViewWithTag(VoicePolishMode.SWITCH_TAG);
                assertEquals(BuildConfig.HAS_API, row != null);
                assertEquals(BuildConfig.HAS_API, toggle != null);

                if (BuildConfig.HAS_API) {
                    assertFalse(toggle.isChecked());
                    toggle.performClick();
                    assertTrue(VoicePolishMode.isNormal(app));
                    assertFalse(SmartTextPrefs.enabled(app));

                    View back = content.findViewWithTag("settings-back");
                    assertNotNull(back);
                    back.performClick();
                    assertNull(content.findViewWithTag(VoicePolishMode.ROW_TAG));
                    assertNull(content.findViewWithTag(VoicePolishMode.SWITCH_TAG));

                    View openAgain = content.findViewWithTag("open-settings");
                    assertNotNull(openAgain);
                    openAgain.performClick();
                    Switch reloadedToggle = content.findViewWithTag(VoicePolishMode.SWITCH_TAG);
                    assertNotNull(reloadedToggle);
                    assertTrue(reloadedToggle.isChecked());

                    View reloadedRow = content.findViewWithTag(VoicePolishMode.ROW_TAG);
                    assertNotNull(reloadedRow);
                    reloadedRow.performClick();
                    assertFalse(VoicePolishMode.isNormal(app));
                    assertFalse(SmartTextPrefs.enabled(app));
                }
            }
        }
    }

    private static String collectText(View view) {
        StringBuilder sb = new StringBuilder();
        appendText(view, sb);
        return sb.toString();
    }

    private static void appendText(View view, StringBuilder sb) {
        if (view instanceof TextView tv && tv.getText() != null) {
            if (sb.length() > 0) {
                sb.append('\n');
            }
            sb.append(tv.getText());
        }
        if (view instanceof ViewGroup group) {
            for (int i = 0; i < group.getChildCount(); i++) {
                appendText(group.getChildAt(i), sb);
            }
        }
    }
}
