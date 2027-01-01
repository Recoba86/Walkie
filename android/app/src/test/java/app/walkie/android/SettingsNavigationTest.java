package app.walkie.android;

import android.content.Intent;
import android.provider.Settings;
import android.view.View;
import android.view.ViewGroup;
import android.widget.Switch;
import android.widget.TextView;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.Shadows;
import org.robolectric.annotation.Config;

import static org.junit.Assert.*;
import static org.junit.Assume.assumeTrue;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class SettingsNavigationTest {

    @Test
    public void openSettingsFromHomeAndBackReturnsToHome() {
        var app = RuntimeEnvironment.getApplication();
        boolean assisted = BuildConfig.HAS_API && BuildConfig.HAS_DIRECT_INPUT;
        WalkiePrefs.setClipboardMode(app);
        WalkiePrefs.setOnboardingDone(app, true);

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            assertLandingClean(content);
            String homeText = collectText(content);

            openSettings(content);
            assertNotEquals(homeText, collectText(content));
            assertNull(content.findViewWithTag("open-settings"));

            View permsLink = content.findViewWithTag("settings-permissions");
            assertNotNull(permsLink);
            assertTrue(permsLink.isClickable());

            assertNotNull(content.findViewWithTag("english-terms"));
            assertNotNull(content.findViewWithTag("clipboard-preview"));
            assertEquals(BuildConfig.HAS_DIRECT_INPUT, content.findViewWithTag("direct-mode") != null);
            assertEquals(BuildConfig.HAS_API, content.findViewWithTag("api-config") != null);
            assertEquals(BuildConfig.HAS_API, content.findViewWithTag(VoicePolishMode.ROW_TAG) != null);
            assertEquals(BuildConfig.HAS_API,
                    content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW) != null);
            assertNull(content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH));
            assertNull(content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_SWITCH));

            View back = content.findViewWithTag("settings-back");
            assertNotNull(back);
            assertTrue(back.isClickable());
            back.performClick();

            assertLandingClean(content);
            assertEquals(homeText, collectText(content));
            assertTrue(WalkiePrefs.isOnboardingDone(app));
        }
    }

    @Test
    public void openSettingsFromFirstRunAndBackReturnsToFirstRunWithoutCompletingOnboarding() {
        var app = RuntimeEnvironment.getApplication();
        WalkiePrefs.setClipboardMode(app);
        WalkiePrefs.setOnboardingDone(app, false);

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            assertLandingClean(content);
            String firstRunText = collectText(content);

            openSettings(content);
            assertNotEquals(firstRunText, collectText(content));
            assertNotNull(content.findViewWithTag("settings-permissions"));
            assertNotNull(content.findViewWithTag("english-terms"));
            assertNotNull(content.findViewWithTag("clipboard-preview"));

            View back = content.findViewWithTag("settings-back");
            assertNotNull(back);
            back.performClick();

            assertLandingClean(content);
            assertEquals(firstRunText, collectText(content));
            assertFalse(WalkiePrefs.isOnboardingDone(app));
            assertFalse(WalkiePrefs.isDirect(app));
            assertFalse(WalkiePrefs.hasDirectConsent(app));
            assertFalse(SmartTextPrefs.enabled(app));
            assertFalse(WalkiePrefs.wasMicPermissionRequested(app));
        }
    }

    @Test
    public void settingsPermissionsLinkNavigatesToPermissionsScreen() {
        var app = RuntimeEnvironment.getApplication();

        for (boolean onboardingDone : new boolean[]{false, true}) {
            WalkiePrefs.setClipboardMode(app);
            WalkiePrefs.setOnboardingDone(app, onboardingDone);

            try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
                MainActivity activity = controller.get();
                View content = activity.findViewById(android.R.id.content);
                openSettings(content);

                View permsLink = content.findViewWithTag("settings-permissions");
                assertNotNull(permsLink);
                assertTrue(permsLink.isClickable());
                permsLink.performClick();

                assertNull(content.findViewWithTag("settings-back"));
                assertNull(content.findViewWithTag("settings-permissions"));
                assertNull(content.findViewWithTag("open-settings"));

                String permText = collectText(content);
                assertTrue(permText.contains("دسترسی‌های واکی"));
                assertTrue(permText.contains(activity.getString(R.string.walkie_ui_perm_overlay_title)));
                assertTrue(permText.contains(activity.getString(R.string.walkie_ui_perm_mic_title)));
                content.findViewWithTag("permissions-back").performClick();
                assertNotNull(content.findViewWithTag("settings-back"));
                assertNull(Shadows.shadowOf(activity).getNextStartedActivity());
                assertFalse(WalkiePrefs.wasMicPermissionRequested(app));
            }
        }
    }

    @Test
    public void directModeSwitchInSettingsOpensConsentOnEnableAndRevokesOnDisable() {
        var app = RuntimeEnvironment.getApplication();
        WalkiePrefs.setClipboardMode(app);
        WalkiePrefs.setOnboardingDone(app, true);

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);
            assertNull(content.findViewWithTag("direct-mode"));

            openSettings(content);
            Switch directSwitch = content.findViewWithTag("direct-mode");
            assertEquals(BuildConfig.HAS_DIRECT_INPUT, directSwitch != null);
            if (!BuildConfig.HAS_DIRECT_INPUT) {
                return;
            }

            assertFalse(directSwitch.isChecked());
            assertNotNull(content.findViewWithTag("clipboard-preview"));

            // Turning on opens direct consent without enabling implicitly.
            directSwitch.performClick();
            assertFalse(WalkiePrefs.isDirect(app));
            assertFalse(WalkiePrefs.hasDirectConsent(app));
            assertNull(content.findViewWithTag("settings-back"));

            View declineBtn = findClickableByText(
                    content,
                    activity.getString(R.string.walkie_ui_disclosure_decline)
            );
            assertNotNull(declineBtn);
            declineBtn.performClick();

            // Declining returns to Settings with direct mode still off and no system intent launched.
            assertNotNull(content.findViewWithTag("settings-back"));
            Switch afterDecline = content.findViewWithTag("direct-mode");
            assertNotNull(afterDecline);
            assertFalse(afterDecline.isChecked());
            assertFalse(WalkiePrefs.isDirect(app));
            assertNotNull(content.findViewWithTag("clipboard-preview"));
            assertNull(Shadows.shadowOf(activity).getNextStartedActivity());

            // Accepting grants consent, enables direct mode, and opens Accessibility settings.
            afterDecline.performClick();
            View acceptBtn = findClickableByText(
                    content,
                    activity.getString(R.string.walkie_ui_disclosure_accept)
            );
            assertNotNull(acceptBtn);
            acceptBtn.performClick();

            assertTrue(WalkiePrefs.isDirect(app));
            assertTrue(WalkiePrefs.hasDirectConsent(app));
            Intent a11yIntent = Shadows.shadowOf(activity).getNextStartedActivity();
            assertNotNull(a11yIntent);
            assertEquals(Settings.ACTION_ACCESSIBILITY_SETTINGS, a11yIntent.getAction());
        }

        // Reopen Settings while direct mode is active: clipboard preview hidden; turning switch off revokes direct mode.
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            openSettings(content);

            Switch directSwitch = content.findViewWithTag("direct-mode");
            assertNotNull(directSwitch);
            assertTrue(directSwitch.isChecked());
            assertNull(content.findViewWithTag("clipboard-preview"));

            directSwitch.performClick();
            assertFalse(WalkiePrefs.isDirect(app));
            assertFalse(WalkiePrefs.hasDirectConsent(app));

            Switch afterRevoke = content.findViewWithTag("direct-mode");
            assertNotNull(afterRevoke);
            assertFalse(afterRevoke.isChecked());
            assertNotNull(content.findViewWithTag("clipboard-preview"));
        }
    }

    @Test
    public void translationChipsAreHiddenUntilRowClickAndCollapseAfterChoice() {
        assumeTrue(BuildConfig.HAS_API);
        var app = RuntimeEnvironment.getApplication();
        WalkiePrefs.setOnboardingDone(app, true);

        TranslationLanguage[] values = TranslationLanguage.values();
        assertTrue(values.length >= 2);
        TranslationLanguage first = values[0];
        TranslationLanguage second = values[1];
        SmartTextPrefs.setTranslationLanguage(app, first);

        String firstTag = SmartTextSettings.TAG_TRANSLATION_LANGUAGE_PREFIX + first.name();
        String secondTag = SmartTextSettings.TAG_TRANSLATION_LANGUAGE_PREFIX + second.name();

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            openSettings(content);

            View row = content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW);
            assertNotNull(row);
            TextView value = row.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_VALUE);
            assertNotNull(value);
            assertEquals(first.label, value.getText().toString());
            assertFalse(isVisible(row.findViewWithTag(firstTag)));
            assertFalse(isVisible(row.findViewWithTag(secondTag)));

            row.performClick();
            row = content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW);
            assertNotNull(row);
            View firstChip = row.findViewWithTag(firstTag);
            View secondChip = row.findViewWithTag(secondTag);
            assertTrue(isVisible(firstChip));
            assertTrue(isVisible(secondChip));
            assertTrue(firstChip.isSelected());
            assertFalse(secondChip.isSelected());

            secondChip.performClick();
            assertEquals(second, SmartTextPrefs.translationLanguage(app));

            row = content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW);
            assertNotNull(row);
            TextView valueAfter = row.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_VALUE);
            assertNotNull(valueAfter);
            assertEquals(second.label, valueAfter.getText().toString());
            assertFalse(isVisible(row.findViewWithTag(firstTag)));
            assertFalse(isVisible(row.findViewWithTag(secondTag)));

            // Expanding again reflects the persisted selection.
            row.performClick();
            row = content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW);
            assertNotNull(row);
            View firstChipAgain = row.findViewWithTag(firstTag);
            View secondChipAgain = row.findViewWithTag(secondTag);
            assertTrue(isVisible(firstChipAgain));
            assertTrue(isVisible(secondChipAgain));
            assertFalse(firstChipAgain.isSelected());
            assertTrue(secondChipAgain.isSelected());
        }
    }

    @Test
    public void assistedSelectionConsentFlowReturnsToSettings() {
        assumeTrue(BuildConfig.HAS_API && BuildConfig.HAS_DIRECT_INPUT);
        var app = RuntimeEnvironment.getApplication();
        WalkiePrefs.grantDirectConsentAndEnable(app);
        Settings.Secure.putInt(app.getContentResolver(), Settings.Secure.ACCESSIBILITY_ENABLED, 1);
        Settings.Secure.putString(
                app.getContentResolver(),
                Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
                app.getPackageName() + "/" + DirectInputService.class.getName()
        );

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            openSettings(content);

            Switch selectionSwitch = content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH);
            assertNotNull(selectionSwitch);
            assertTrue(selectionSwitch.isEnabled());
            assertFalse(selectionSwitch.isChecked());

            selectionSwitch.performClick();
            assertFalse(SmartTextPrefs.selectionEditing(app));
            assertNull(content.findViewWithTag("settings-back"));
            View decline = content.findViewWithTag(MainActivity.TAG_SELECTION_CONSENT_DECLINE);
            assertNotNull(decline);
            decline.performClick();

            assertNotNull(content.findViewWithTag("settings-back"));
            Switch afterDecline = content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH);
            assertNotNull(afterDecline);
            assertFalse(afterDecline.isChecked());

            afterDecline.performClick();
            View accept = content.findViewWithTag(MainActivity.TAG_SELECTION_CONSENT_ACCEPT);
            assertNotNull(accept);
            accept.performClick();

            assertTrue(SmartTextPrefs.selectionEditing(app));
            assertNotNull(content.findViewWithTag("settings-back"));
            Switch afterAccept = content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH);
            assertNotNull(afterAccept);
            assertTrue(afterAccept.isChecked());
            Switch instant = content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_SWITCH);
            assertNotNull(instant);
            assertFalse(instant.isChecked());

            View back = content.findViewWithTag("settings-back");
            assertNotNull(back);
            back.performClick();
            assertNotNull(content.findViewWithTag("open-settings"));
            assertNull(content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH));
        }
    }

    private static void openSettings(View content) {
        View openSettings = content.findViewWithTag("open-settings");
        assertNotNull(openSettings);
        assertTrue(openSettings.isClickable());
        openSettings.performClick();
        assertNotNull(content.findViewWithTag("settings-back"));
    }

    private static void assertLandingClean(View content) {
        View openSettings = content.findViewWithTag("open-settings");
        assertNotNull(openSettings);
        assertTrue(openSettings.isClickable());
        assertEquals(BuildConfig.HAS_API, content.findViewWithTag("open-text-editor") != null);
        if (BuildConfig.HAS_API) {
            assertNotNull(content.findViewWithTag("text-editor-title"));
        }

        assertNull(content.findViewWithTag("settings-back"));
        assertNull(content.findViewWithTag("settings-permissions"));
        assertNull(content.findViewWithTag("english-terms"));
        assertNull(content.findViewWithTag("clipboard-preview"));
        assertNull(content.findViewWithTag("direct-mode"));
        assertNull(content.findViewWithTag("api-config"));
        assertNull(content.findViewWithTag("api-disable-voice"));
        assertNull(content.findViewWithTag(VoicePolishMode.ROW_TAG));
        assertNull(content.findViewWithTag(VoicePolishMode.SWITCH_TAG));
        assertNull(content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW));
        assertNull(content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_VALUE));
        assertNull(content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_ROW));
        assertNull(content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH));
        assertNull(content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_ROW));
        assertNull(content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_SWITCH));
        assertNull(findClickableByText(content, "درج مستقیم (اختیاری)"));
        assertNull(findClickableByText(content, "بررسی دسترسی"));
    }

    private static boolean isVisible(View view) {
        if (view == null || view.getVisibility() != View.VISIBLE) {
            return false;
        }
        View cur = view;
        while (cur.getParent() instanceof View parent) {
            if (parent.getVisibility() != View.VISIBLE) {
                return false;
            }
            cur = parent;
        }
        return true;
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

    private static View findClickableByText(View root, String text) {
        if (root instanceof TextView tv && text.contentEquals(tv.getText())) {
            View cur = tv;
            while (cur != null) {
                if (cur.isClickable()) {
                    return cur;
                }
                cur = cur.getParent() instanceof View parent ? parent : null;
            }
        }
        if (root instanceof ViewGroup group) {
            for (int i = 0; i < group.getChildCount(); i++) {
                View found = findClickableByText(group.getChildAt(i), text);
                if (found != null) {
                    return found;
                }
            }
        }
        return null;
    }
}
