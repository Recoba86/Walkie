package app.walkie.android;

import android.Manifest;
import android.app.Dialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.os.Looper;
import android.provider.Settings;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.widget.EditText;
import android.widget.Switch;
import android.widget.TextView;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.Shadows;
import org.robolectric.annotation.Config;
import org.robolectric.shadows.ShadowDialog;
import org.robolectric.shadows.ShadowSettings;

import static org.junit.Assert.*;
import static org.junit.Assume.assumeTrue;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class SmartTextUiTest {
    private static final String DEMO_URL = "https://example.invalid/v1";
    private static final String NORMALIZED_DEMO_URL = "https://example.invalid/v1/chat/completions";
    private static final String TEXT_EDITOR_CLASS = "app.walkie.android.TextEditorActivity";

    @Test public void apiControlsOnlyInConnectedAndDialogNeverEnablesOnOpen() {
        var app = RuntimeEnvironment.getApplication();
        WalkiePrefs.setOnboardingDone(app, true);
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            assertNoSettingsControlsOnLanding(content);

            openSettings(content);

            Switch terms = content.findViewWithTag("english-terms");
            assertNotNull(terms);
            assertFalse(terms.isChecked());
            terms.performClick();
            assertTrue(SmartTextPrefs.english(app));

            View normal = content.findViewWithTag(VoicePolishMode.ROW_TAG);
            assertEquals(BuildConfig.HAS_API, normal != null);
            if (normal != null) {
                normal.performClick();
                assertTrue(SmartTextPrefs.capture(app).normal());
                assertFalse(SmartTextPrefs.capture(app).online());
            }

            View translateRow = content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW);
            assertEquals(BuildConfig.HAS_API, translateRow != null);

            View open = content.findViewWithTag("api-config");
            assertEquals(BuildConfig.HAS_API, open != null);
            if (open != null) {
                open.performClick();
                Dialog dialog = ShadowDialog.getLatestDialog();
                assertNotNull(dialog);
                assertTrue(dialog.isShowing());
                var window = dialog.getWindow();
                assertNotEquals(0, window.getAttributes().flags & WindowManager.LayoutParams.FLAG_SECURE);
                EditText key = window.getDecorView().findViewWithTag("api-secret");
                assertTrue(key.getText().toString().isEmpty());
                assertFalse(key.isSaveEnabled());
                assertNotNull(key.getTransformationMethod());
                Switch enableVoice = window.getDecorView().findViewWithTag("api-enable-voice");
                assertNotNull(enableVoice);
                assertFalse(enableVoice.isChecked());
                dialog.dismiss();
                assertFalse(SmartTextPrefs.enabled(app));
            }
        }
    }

    @Test public void textEditorButtonOnlyInConnectedAndLaunchesBlankEditorWithoutPermissionsOrClipboard() {
        var app = RuntimeEnvironment.getApplication();
        Shadows.shadowOf(app).denyPermissions(Manifest.permission.RECORD_AUDIO);
        ShadowSettings.setCanDrawOverlays(false);
        ClipboardManager clipboard = app.getSystemService(ClipboardManager.class);
        assertNotNull(clipboard);
        clipboard.setPrimaryClip(ClipData.newPlainText("sentinel", "private-clipboard-marker"));

        for (boolean onboardingDone : new boolean[]{false, true}) {
            WalkiePrefs.setOnboardingDone(app, onboardingDone);
            try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
                MainActivity activity = controller.get();
                View content = activity.findViewById(android.R.id.content);

                View openSettings = content.findViewWithTag("open-settings");
                assertNotNull(openSettings);
                assertTrue(openSettings.isClickable());
                assertNoSettingsControlsOnLanding(content);

                View openEditor = content.findViewWithTag("open-text-editor");
                assertEquals(BuildConfig.HAS_API, openEditor != null);
                if (openEditor != null) {
                    TextView title = content.findViewWithTag("text-editor-title");
                    assertNotNull(title);
                    assertEquals("ویرایش متن", title.getText().toString());
                    assertTrue(openEditor.isClickable());
                    assertTrue(openEditor.isFocusable());
                    assertTrue(openEditor.getMinimumHeight() > 0);
                    assertNotNull(openEditor.getContentDescription());
                    assertFalse(openEditor.getContentDescription().toString().trim().isEmpty());

                    openEditor.performClick();

                    Intent launched = Shadows.shadowOf(activity).getNextStartedActivity();
                    assertNotNull(launched);
                    assertNotNull(launched.getComponent());
                    assertEquals(activity.getPackageName(), launched.getComponent().getPackageName());
                    assertEquals(TEXT_EDITOR_CLASS, launched.getComponent().getClassName());
                    assertNull(launched.getAction());
                    assertTrue(launched.getExtras() == null || launched.getExtras().isEmpty());
                    assertNull(Shadows.shadowOf(activity).getNextStartedActivity());
                    assertFalse(WalkiePrefs.wasMicPermissionRequested(app));
                    assertEquals("private-clipboard-marker",
                            clipboard.getPrimaryClip().getItemAt(0).getText().toString());
                }
            }
        }
    }

    @Test public void connectedAllowsSavingApiCredentialsWithAutomaticVoiceEditingOff() throws Exception {
        assumeTrue(BuildConfig.HAS_API);
        var app = RuntimeEnvironment.getApplication();
        WalkiePrefs.setOnboardingDone(app, true);
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            assertNull(content.findViewWithTag("api-config"));
            openSettings(content);

            View open = content.findViewWithTag("api-config");
            assertNotNull(open);
            open.performClick();

            Dialog dialog = ShadowDialog.getLatestDialog();
            assertNotNull(dialog);
            assertTrue(dialog.isShowing());
            View decor = dialog.getWindow().getDecorView();

            EditText url = decor.findViewWithTag("api-url");
            EditText model = decor.findViewWithTag("api-model");
            Switch enableVoice = decor.findViewWithTag("api-enable-voice");
            View save = decor.findViewWithTag("api-save");
            assertNotNull(url);
            assertNotNull(model);
            assertNotNull(enableVoice);
            assertNotNull(save);
            assertFalse(enableVoice.isChecked());

            url.setText(DEMO_URL);
            model.setText("demo-model");
            save.performClick();

            long deadline = System.nanoTime() + 5_000_000_000L;
            while (dialog.isShowing() && System.nanoTime() < deadline) {
                Shadows.shadowOf(Looper.getMainLooper()).idle();
                Thread.sleep(10L);
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            assertFalse(dialog.isShowing());
            assertEquals(NORMALIZED_DEMO_URL, SmartTextPrefs.url(app));
            assertEquals("demo-model", SmartTextPrefs.model(app));
            assertFalse(SmartTextPrefs.enabled(app));

            View disableVoice = content.findViewWithTag("api-disable-voice");
            assertTrue(disableVoice == null || disableVoice.getVisibility() == View.GONE);
        }
    }

    @Test public void existingVoiceSettingIsPreservedAndQuickDisableKeepsSavedCredentials() throws Exception {
        assumeTrue(BuildConfig.HAS_API);
        var app = RuntimeEnvironment.getApplication();
        WalkiePrefs.setOnboardingDone(app, true);
        SmartTextPrefs.save(app, DEMO_URL, "demo-model", "", true);

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            assertNull(content.findViewWithTag("api-disable-voice"));
            openSettings(content);

            View open = content.findViewWithTag("api-config");
            assertNotNull(open);
            open.performClick();

            Dialog dialog = ShadowDialog.getLatestDialog();
            assertNotNull(dialog);
            Switch enableVoice = dialog.getWindow().getDecorView().findViewWithTag("api-enable-voice");
            assertNotNull(enableVoice);
            assertTrue(enableVoice.isChecked());
            dialog.dismiss();
            assertTrue(SmartTextPrefs.enabled(app));

            View disableVoice = content.findViewWithTag("api-disable-voice");
            assertNotNull(disableVoice);
            assertEquals(View.VISIBLE, disableVoice.getVisibility());
            disableVoice.performClick();

            assertFalse(SmartTextPrefs.enabled(app));
            assertEquals(NORMALIZED_DEMO_URL, SmartTextPrefs.url(app));
            assertEquals("demo-model", SmartTextPrefs.model(app));
            View disableVoiceAfter = content.findViewWithTag("api-disable-voice");
            assertTrue(disableVoiceAfter == null || disableVoiceAfter.getVisibility() == View.GONE);
        }
    }

    @Test public void firstLaunchAllowsConfiguringApiWithoutVoiceOnboardingOrPermissions() throws Exception {
        var app = RuntimeEnvironment.getApplication();
        Shadows.shadowOf(app).denyPermissions(Manifest.permission.RECORD_AUDIO);
        ShadowSettings.setCanDrawOverlays(false);
        WalkiePrefs.setOnboardingDone(app, false);
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            assertNull(content.findViewWithTag("api-config"));
            openSettings(content);

            View openApi = content.findViewWithTag("api-config");
            assertEquals(BuildConfig.HAS_API, openApi != null);
            if (openApi != null) {
                openApi.performClick();
                Dialog dialog = ShadowDialog.getLatestDialog();
                assertNotNull(dialog);
                assertTrue(dialog.isShowing());
                var window = dialog.getWindow();
                assertNotEquals(0, window.getAttributes().flags & WindowManager.LayoutParams.FLAG_SECURE);
                View decor = window.getDecorView();

                EditText url = decor.findViewWithTag("api-url");
                EditText model = decor.findViewWithTag("api-model");
                Switch enableVoice = decor.findViewWithTag("api-enable-voice");
                View save = decor.findViewWithTag("api-save");
                assertNotNull(url);
                assertNotNull(model);
                assertNotNull(enableVoice);
                assertNotNull(save);
                assertFalse(enableVoice.isChecked());

                url.setText(DEMO_URL);
                model.setText("demo-model");
                save.performClick();

                long deadline = System.nanoTime() + 5_000_000_000L;
                while (dialog.isShowing() && System.nanoTime() < deadline) {
                    Shadows.shadowOf(Looper.getMainLooper()).idle();
                    Thread.sleep(10L);
                }
                Shadows.shadowOf(Looper.getMainLooper()).idle();

                assertFalse(dialog.isShowing());
                assertEquals(NORMALIZED_DEMO_URL, SmartTextPrefs.url(app));
                assertEquals("demo-model", SmartTextPrefs.model(app));
                assertFalse(SmartTextPrefs.enabled(app));
                assertFalse(WalkiePrefs.isOnboardingDone(app));
                assertFalse(WalkiePrefs.wasMicPermissionRequested(app));
            }

            View back = content.findViewWithTag("settings-back");
            assertNotNull(back);
            back.performClick();
            assertNull(content.findViewWithTag("settings-back"));
            assertNotNull(content.findViewWithTag("open-settings"));
            assertFalse(WalkiePrefs.isOnboardingDone(app));
        }
    }

    @Test public void versionIsVisibleOnOnboardingAndHome() {
        var app = RuntimeEnvironment.getApplication();
        for (boolean onboardingDone : new boolean[]{false, true}) {
            WalkiePrefs.setOnboardingDone(app, onboardingDone);
            try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
                View content = controller.get().findViewById(android.R.id.content);
                TextView version = content.findViewWithTag("app-version");
                if (version == null) {
                    openSettings(content);
                    version = content.findViewWithTag("app-version");
                }
                assertNotNull(version);
                String text = version.getText().toString();
                assertTrue(text.contains(BuildConfig.VERSION_NAME));
                assertTrue(text.contains(String.valueOf(BuildConfig.VERSION_CODE)));
            }
        }
    }

    private static void allowSelectionInCurrentEditor(android.content.Context app) {
        WalkiePrefs.grantDirectConsentAndEnable(app);
        Settings.Secure.putInt(app.getContentResolver(), Settings.Secure.ACCESSIBILITY_ENABLED, 1);
        Settings.Secure.putString(app.getContentResolver(), Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
                app.getPackageName() + "/" + DirectInputService.class.getName());
        SmartTextPrefs.setSelectionEditing(app, true);
    }

    @Test public void instantReplaceSwitchOnlyInAssistedPersistsAndExplainsPreviewDefault() {
        var app = RuntimeEnvironment.getApplication();
        boolean assisted = BuildConfig.HAS_API && BuildConfig.HAS_DIRECT_INPUT;
        Shadows.shadowOf(app).denyPermissions(Manifest.permission.RECORD_AUDIO);
        ShadowSettings.setCanDrawOverlays(false);

        for (boolean onboardingDone : new boolean[]{true, false}) {
            WalkiePrefs.setOnboardingDone(app, onboardingDone);
            if (assisted) allowSelectionInCurrentEditor(app);
            SmartTextPrefs.setInstantReplace(app, false);
            try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
                View content = controller.get().findViewById(android.R.id.content);
                assertNull(content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_ROW));
                assertNull(content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_SWITCH));

                openSettings(content);

                View row = content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_ROW);
                Switch toggle = content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_SWITCH);
                assertEquals(assisted, row != null);
                assertEquals(assisted, toggle != null);

                if (assisted) {
                    assertFalse(toggle.isChecked());
                    assertTrue(toggle.getMinimumHeight() > 0);
                    String copy = collectText(row);
                    assertTrue(copy.contains("جایگزینی فوری"));
                    assertTrue(copy.contains("پیش‌نمایش"));
                    assertFalse(copy.contains("منوی انتخاب متن"));
                    assertFalse(copy.contains("PROCESS_TEXT"));

                    toggle.performClick();
                    Switch toggleAfter = content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_SWITCH);
                    assertNotNull(toggleAfter);
                    assertTrue(toggleAfter.isChecked());
                    assertTrue(SmartTextPrefs.instantReplace(app));
                    assertFalse(SmartTextPrefs.enabled(app));
                    assertFalse(WalkiePrefs.wasMicPermissionRequested(app));
                }
            }

            if (assisted) {
                try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
                    View content = controller.get().findViewById(android.R.id.content);
                    assertNull(content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_ROW));
                    openSettings(content);

                    View row = content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_ROW);
                    Switch toggle = content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_SWITCH);
                    assertNotNull(row);
                    assertNotNull(toggle);
                    assertTrue(toggle.isChecked());

                    row.performClick();
                    Switch toggleAfter = content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_SWITCH);
                    assertNotNull(toggleAfter);
                    assertFalse(toggleAfter.isChecked());
                    assertFalse(SmartTextPrefs.instantReplace(app));
                    assertFalse(SmartTextPrefs.enabled(app));
                }
            }
        }
    }

    @Test public void clearingApiConfigResetsInstantReplaceAndVoiceModeAndRefreshesStaleUi() throws Exception {
        assumeTrue(BuildConfig.HAS_API);
        boolean assisted = BuildConfig.HAS_API && BuildConfig.HAS_DIRECT_INPUT;
        var app = RuntimeEnvironment.getApplication();
        WalkiePrefs.setOnboardingDone(app, true);
        SmartTextPrefs.setEnglish(app, true);
        SmartTextPrefs.save(app, DEMO_URL, "demo-model", "", true);
        if (assisted) {
            allowSelectionInCurrentEditor(app);
            SmartTextPrefs.setInstantReplace(app, true);
        }
        VoicePolishMode.setNormal(app, true);

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);
            openSettings(content);

            Switch instantBefore = content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_SWITCH);
            Switch voiceBefore = content.findViewWithTag(VoicePolishMode.SWITCH_TAG);
            Switch englishBefore = content.findViewWithTag("english-terms");
            assertEquals(assisted, instantBefore != null);
            assertNotNull(voiceBefore);
            assertNotNull(englishBefore);
            if (assisted) {
                assertTrue(instantBefore.isChecked());
            }
            assertTrue(voiceBefore.isChecked());
            assertTrue(englishBefore.isChecked());

            View open = content.findViewWithTag("api-config");
            assertNotNull(open);
            open.performClick();

            Dialog dialog = ShadowDialog.getLatestDialog();
            assertNotNull(dialog);
            assertTrue(dialog.isShowing());
            View clear = dialog.getWindow().getDecorView().findViewWithTag("api-clear");
            assertNotNull(clear);
            clear.performClick();

            long deadline = System.nanoTime() + 5_000_000_000L;
            while ((!SmartTextPrefs.url(app).isEmpty()
                    || SmartTextPrefs.instantReplace(app)
                    || VoicePolishMode.isNormal(app))
                    && System.nanoTime() < deadline) {
                Shadows.shadowOf(Looper.getMainLooper()).idle();
                Thread.sleep(10L);
            }
            Shadows.shadowOf(Looper.getMainLooper()).idle();

            dialog.dismiss();
            activity.onWindowFocusChanged(true);

            assertFalse(SmartTextPrefs.instantReplace(app));
            assertFalse(VoicePolishMode.isNormal(app));
            assertFalse(SmartTextPrefs.enabled(app));
            assertTrue(SmartTextPrefs.english(app));

            Switch instantAfter = content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_SWITCH);
            Switch voiceAfter = content.findViewWithTag(VoicePolishMode.SWITCH_TAG);
            Switch englishAfter = content.findViewWithTag("english-terms");
            assertNull(instantAfter);
            assertNotNull(voiceAfter);
            assertNotNull(englishAfter);

            assertFalse(voiceAfter.isChecked());
            assertTrue(englishAfter.isChecked());
        }
    }

    @Test public void offlineStartupClearsIncompleteApiStateWithoutUrlAndKeepsEnglishTerms() {
        assumeTrue(!BuildConfig.HAS_API);
        var app = RuntimeEnvironment.getApplication();
        WalkiePrefs.setOnboardingDone(app, true);
        SmartTextPrefs.setEnglish(app, true);
        app.getSharedPreferences("smart_text", Context.MODE_PRIVATE)
                .edit()
                .putBoolean("enabled", true)
                .putString("model", "stale-model")
                .putString("sealed", "iv.cipher")
                .putBoolean("instant_replace", true)
                .apply();
        app.getSharedPreferences("voice_polish_mode", Context.MODE_PRIVATE)
                .edit()
                .putBoolean("normal", true)
                .apply();

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            assertFalse(SmartTextPrefs.hasStoredApiState(app));
            assertEquals("", SmartTextPrefs.model(app));
            assertFalse(SmartTextPrefs.hasKey(app));
            assertFalse(SmartTextPrefs.enabled(app));
            assertFalse(SmartTextPrefs.instantReplace(app));
            assertFalse(VoicePolishMode.hasStoredState(app));
            assertTrue(SmartTextPrefs.english(app));

            assertNull(content.findViewWithTag("english-terms"));
            openSettings(content);

            Switch terms = content.findViewWithTag("english-terms");
            assertNotNull(terms);
            assertTrue(terms.isChecked());
        }
    }

    @Test public void fullFlavorShowsStillEnabledAccessibilityWarningAfterSwitchingToClipboard() {
        assumeTrue(BuildConfig.HAS_DIRECT_INPUT);
        var app = RuntimeEnvironment.getApplication();
        WalkiePrefs.grantDirectConsentAndEnable(app);
        Settings.Secure.putInt(app.getContentResolver(), Settings.Secure.ACCESSIBILITY_ENABLED, 1);
        Settings.Secure.putString(
                app.getContentResolver(),
                Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
                app.getPackageName() + "/" + DirectInputService.class.getName()
        );

        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);
            assertNull(content.findViewWithTag("direct-mode"));
            assertNull(content.findViewWithTag(MainActivity.TAG_A11Y_STILL_ON));

            openSettings(content);
            assertNull(content.findViewWithTag(MainActivity.TAG_A11Y_STILL_ON));

            Switch directSwitch = content.findViewWithTag("direct-mode");
            assertNotNull(directSwitch);
            assertTrue(directSwitch.isChecked());
            directSwitch.performClick();

            assertFalse(WalkiePrefs.isDirect(app));
            assertFalse(WalkiePrefs.hasDirectConsent(app));
            assertFalse(SmartTextPrefs.selectionEditing(app));

            Switch directAfter = content.findViewWithTag("direct-mode");
            assertNotNull(directAfter);
            assertFalse(directAfter.isChecked());

            View warning = content.findViewWithTag(MainActivity.TAG_A11Y_STILL_ON);
            assertNotNull(warning);
            assertTrue(collectText(warning).contains(activity.getString(R.string.walkie_ui_a11y_still_on_note)));

            View disableBtn = content.findViewWithTag(MainActivity.TAG_A11Y_DISABLE_NOW);
            assertNotNull(disableBtn);
            disableBtn.performClick();
            Intent settingsIntent = Shadows.shadowOf(activity).getNextStartedActivity();
            assertNotNull(settingsIntent);
            assertEquals(Settings.ACTION_ACCESSIBILITY_SETTINGS, settingsIntent.getAction());

            Settings.Secure.putString(
                    app.getContentResolver(),
                    Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
                    ""
            );
            controller.pause().resume();
            assertNull(content.findViewWithTag(MainActivity.TAG_A11Y_STILL_ON));
        }
    }

    @Test public void translationLanguagePickerOnlyInApiEditionsDefaultsEnglishAndPersists() {
        var app = RuntimeEnvironment.getApplication();
        Shadows.shadowOf(app).denyPermissions(Manifest.permission.RECORD_AUDIO);
        ShadowSettings.setCanDrawOverlays(false);

        TranslationLanguage[] values = TranslationLanguage.values();
        assertTrue(values.length >= 2);
        TranslationLanguage defaultEnglish = null;
        TranslationLanguage alternate = null;
        for (TranslationLanguage lang : values) {
            if ("English".equalsIgnoreCase(lang.promptName)) {
                defaultEnglish = lang;
            } else if (alternate == null) {
                alternate = lang;
            }
        }
        assertNotNull(defaultEnglish);
        assertNotNull(alternate);

        String defaultChipTag = SmartTextSettings.TAG_TRANSLATION_LANGUAGE_PREFIX + defaultEnglish.name();
        String altChipTag = SmartTextSettings.TAG_TRANSLATION_LANGUAGE_PREFIX + alternate.name();

        for (boolean onboardingDone : new boolean[]{false, true}) {
            WalkiePrefs.setOnboardingDone(app, onboardingDone);
            if (BuildConfig.HAS_API) {
                SmartTextPrefs.setTranslationLanguage(app, defaultEnglish);
            }
            try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
                View content = controller.get().findViewById(android.R.id.content);
                assertNull(content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW));
                assertNull(content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_VALUE));

                openSettings(content);

                View row = content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW);
                assertEquals(BuildConfig.HAS_API, row != null);

                if (BuildConfig.HAS_API) {
                    TextView valuePill = row.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_VALUE);
                    assertNotNull(valuePill);
                    assertEquals(defaultEnglish.label, valuePill.getText().toString());
                    // Chips stay hidden until clicking the translation language row.
                    assertFalse(isVisible(row.findViewWithTag(defaultChipTag)));
                    assertFalse(isVisible(row.findViewWithTag(altChipTag)));

                    row.performClick();
                    row = content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW);
                    assertNotNull(row);
                    View defaultChip = row.findViewWithTag(defaultChipTag);
                    View altChip = row.findViewWithTag(altChipTag);
                    assertTrue(isVisible(defaultChip));
                    assertTrue(isVisible(altChip));
                    assertTrue(defaultChip.isSelected());
                    assertFalse(altChip.isSelected());

                    altChip.performClick();
                    assertEquals(alternate, SmartTextPrefs.translationLanguage(app));
                    assertFalse(SmartTextPrefs.enabled(app));
                    assertFalse(WalkiePrefs.wasMicPermissionRequested(app));

                    row = content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW);
                    assertNotNull(row);
                    valuePill = row.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_VALUE);
                    assertNotNull(valuePill);
                    assertEquals(alternate.label, valuePill.getText().toString());
                    // Chips collapse immediately after choosing a language.
                    assertFalse(isVisible(row.findViewWithTag(defaultChipTag)));
                    assertFalse(isVisible(row.findViewWithTag(altChipTag)));
                }
            }

            if (BuildConfig.HAS_API) {
                try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
                    View content = controller.get().findViewById(android.R.id.content);
                    assertNull(content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW));
                    openSettings(content);

                    View row = content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW);
                    assertNotNull(row);
                    TextView valuePill = row.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_VALUE);
                    assertNotNull(valuePill);
                    assertEquals(alternate.label, valuePill.getText().toString());
                    assertFalse(isVisible(row.findViewWithTag(defaultChipTag)));
                    assertFalse(isVisible(row.findViewWithTag(altChipTag)));

                    row.performClick();
                    row = content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW);
                    assertNotNull(row);
                    View defaultChip = row.findViewWithTag(defaultChipTag);
                    View altChip = row.findViewWithTag(altChipTag);
                    assertTrue(isVisible(defaultChip));
                    assertTrue(isVisible(altChip));
                    assertTrue(altChip.isSelected());
                    assertFalse(defaultChip.isSelected());

                    defaultChip.performClick();
                    assertEquals(defaultEnglish, SmartTextPrefs.translationLanguage(app));
                    row = content.findViewWithTag(SmartTextSettings.TAG_TRANSLATION_LANGUAGE_ROW);
                    assertNotNull(row);
                    assertFalse(isVisible(row.findViewWithTag(defaultChipTag)));
                    assertFalse(isVisible(row.findViewWithTag(altChipTag)));
                }
            }
        }
    }

    @Test public void assistedSelectionEditingRequiresDirectModeAndSeparateConsentAndClearsOnLeavingDirect() {
        var app = RuntimeEnvironment.getApplication();
        boolean assisted = BuildConfig.HAS_API && BuildConfig.HAS_DIRECT_INPUT;
        WalkiePrefs.setOnboardingDone(app, true);

        if (!assisted) {
            app.getSharedPreferences("smart_text", Context.MODE_PRIVATE)
                    .edit()
                    .putBoolean("selection_editing", true)
                    .apply();
            try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
                View content = controller.get().findViewById(android.R.id.content);
                assertNull(content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_ROW));
                assertNull(content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH));
                openSettings(content);
                assertNull(content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_ROW));
                assertNull(content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH));
                assertFalse(SmartTextPrefs.selectionEditing(app));
            }
            return;
        }

        // Assisted keeps direct-only settings out of clipboard mode and clears stale consent.
        WalkiePrefs.grantDirectConsentAndEnable(app);
        SmartTextPrefs.setSelectionEditing(app, true);
        WalkiePrefs.setClipboardMode(app);
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            assertFalse(SmartTextPrefs.selectionEditing(app));
            openSettings(content);
            assertNull(content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_ROW));
            assertNull(content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH));
            assertNull(content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_SWITCH));
            assertNull(content.findViewWithTag(MainActivity.TAG_SELECTION_CONSENT_ACCEPT));
        }

        // Assisted with direct opt-in but Accessibility still off in system settings: cannot enable.
        WalkiePrefs.grantDirectConsentAndEnable(app);
        Settings.Secure.putString(
                app.getContentResolver(),
                Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
                ""
        );
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            View content = controller.get().findViewById(android.R.id.content);
            openSettings(content);
            View row = content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_ROW);
            Switch toggle = content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH);
            assertNotNull(row);
            assertNotNull(toggle);
            assertFalse(toggle.isEnabled());
            Switch instant = content.findViewWithTag(MainActivity.TAG_INSTANT_REPLACE_SWITCH);
            assertNull(instant);
            row.performClick();
            assertFalse(SmartTextPrefs.selectionEditing(app));
            assertNull(content.findViewWithTag(MainActivity.TAG_SELECTION_CONSENT_ACCEPT));
        }

        // Assisted with direct opt-in + Accessibility enabled: opens separate consent screen from Settings and returns to Settings.
        Settings.Secure.putInt(app.getContentResolver(), Settings.Secure.ACCESSIBILITY_ENABLED, 1);
        Settings.Secure.putString(
                app.getContentResolver(),
                Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES,
                app.getPackageName() + "/" + DirectInputService.class.getName()
        );
        try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
            MainActivity activity = controller.get();
            View content = activity.findViewById(android.R.id.content);
            openSettings(content);

            Switch toggle = content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH);
            assertNotNull(toggle);
            assertTrue(toggle.isEnabled());
            assertFalse(toggle.isChecked());

            // Tapping opens separate consent screen without enabling yet.
            toggle.performClick();
            assertFalse(SmartTextPrefs.selectionEditing(app));
            assertNull(content.findViewWithTag("settings-back"));
            View acceptBtn = content.findViewWithTag(MainActivity.TAG_SELECTION_CONSENT_ACCEPT);
            View declineBtn = content.findViewWithTag(MainActivity.TAG_SELECTION_CONSENT_DECLINE);
            assertNotNull(acceptBtn);
            assertNotNull(declineBtn);

            String consentCopy = collectText(content);
            assertTrue(consentCopy.contains("منوی حباب"));
            assertTrue(consentCopy.contains("IME"));
            assertTrue(consentCopy.contains("پس‌زمینه"));
            assertTrue(consentCopy.contains("پیش‌نمایش"));
            assertTrue(consentCopy.contains("راستی‌آزمایی"));
            assertTrue(consentCopy.contains("اصلاح گرامر"));
            assertTrue(consentCopy.contains("رسمی‌تر"));
            assertTrue(consentCopy.contains("ترجمه"));
            assertFalse(consentCopy.contains("منوی انتخاب متن"));
            assertFalse(consentCopy.contains("PROCESS_TEXT"));

            // Declining leaves selectionEditing off and returns to Settings.
            declineBtn.performClick();
            assertFalse(SmartTextPrefs.selectionEditing(app));
            assertNotNull(content.findViewWithTag("settings-back"));
            Switch toggleAfterDecline = content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH);
            assertNotNull(toggleAfterDecline);
            assertFalse(toggleAfterDecline.isChecked());

            // Accepting enables selectionEditing without turning on automatic voice API and returns to Settings.
            toggleAfterDecline.performClick();
            View acceptAgain = content.findViewWithTag(MainActivity.TAG_SELECTION_CONSENT_ACCEPT);
            assertNotNull(acceptAgain);
            acceptAgain.performClick();
            assertTrue(SmartTextPrefs.selectionEditing(app));
            assertFalse(SmartTextPrefs.enabled(app));
            assertNotNull(content.findViewWithTag("settings-back"));

            Switch toggleAfterAccept = content.findViewWithTag(MainActivity.TAG_SELECTION_EDITING_SWITCH);
            assertNotNull(toggleAfterAccept);
            assertTrue(toggleAfterAccept.isChecked());

            // Turning off direct mode switch in Settings revokes direct mode and clears selectionEditing.
            Switch directSwitch = content.findViewWithTag("direct-mode");
            assertNotNull(directSwitch);
            assertTrue(directSwitch.isChecked());
            directSwitch.performClick();
            assertFalse(WalkiePrefs.isDirect(app));
            assertFalse(WalkiePrefs.hasDirectConsent(app));
            assertFalse(SmartTextPrefs.selectionEditing(app));
        }
    }

    @Test public void privacyCopyAndDirectDisclosureMatchEditionWithoutProcessText() {
        var app = RuntimeEnvironment.getApplication();
        boolean assisted = BuildConfig.HAS_API && BuildConfig.HAS_DIRECT_INPUT;

        for (boolean onboardingDone : new boolean[]{false, true}) {
            WalkiePrefs.setClipboardMode(app);
            WalkiePrefs.setOnboardingDone(app, onboardingDone);
            try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
                View content = controller.get().findViewById(android.R.id.content);
                String text = collectText(content);
                assertFalse(text.contains("منوی انتخاب متن"));
                assertFalse(text.contains("PROCESS_TEXT"));

                // Clean home / first-run layout: compact navigation, no Settings controls, no direct-mode choice cards.
                View openSettings = content.findViewWithTag("open-settings");
                assertNotNull(openSettings);
                assertTrue(openSettings.isClickable());
                assertEquals(BuildConfig.HAS_API, content.findViewWithTag("open-text-editor") != null);
                assertNoSettingsControlsOnLanding(content);
                assertNull(findClickableByText(content, "درج مستقیم (اختیاری)"));
                assertNull(findClickableByText(content, "بررسی دسترسی"));
                assertNull(findClickableByText(content, "لغو درج مستقیم و خاموش کردن Accessibility"));

                // No implicit activation on landing.
                assertFalse(WalkiePrefs.isDirect(app));
                assertFalse(WalkiePrefs.hasDirectConsent(app));
                assertFalse(SmartTextPrefs.enabled(app));
                assertFalse(SmartTextPrefs.selectionEditing(app));
            }
        }

        if (BuildConfig.HAS_DIRECT_INPUT) {
            WalkiePrefs.setClipboardMode(app);
            WalkiePrefs.setOnboardingDone(app, false);
            try (var controller = Robolectric.buildActivity(MainActivity.class).setup()) {
                MainActivity activity = controller.get();
                View content = activity.findViewById(android.R.id.content);
                openSettings(content);

                Switch directSwitch = content.findViewWithTag("direct-mode");
                assertNotNull(directSwitch);
                assertFalse(directSwitch.isChecked());

                // Turning direct mode on opens explicit disclosure screen without activating direct mode yet.
                directSwitch.performClick();
                assertFalse(WalkiePrefs.isDirect(app));
                assertFalse(WalkiePrefs.hasDirectConsent(app));
                assertFalse(SmartTextPrefs.selectionEditing(app));
                assertFalse(SmartTextPrefs.enabled(app));
                assertNull(content.findViewWithTag("settings-back"));

                String disclosureText = collectText(content);
                assertFalse(disclosureText.contains("منوی انتخاب متن"));
                assertFalse(disclosureText.contains("PROCESS_TEXT"));
                if (assisted) {
                    assertTrue(disclosureText.contains("رضایت جداگانه"));
                    assertTrue(disclosureText.contains("پس‌زمینه"));
                    assertTrue(disclosureText.contains("راستی‌آزمایی"));
                    assertTrue(disclosureText.contains("مجوز اینترنت دارد"));
                    assertFalse(disclosureText.contains("مجوز اینترنت ندارد"));
                } else {
                    assertTrue(disclosureText.contains("مجوز اینترنت ندارد"));
                    assertTrue(disclosureText.contains("متن قبلی کادر را نمی‌خواند"));
                }

                // Declining keeps clipboard mode, opens no system settings, and returns to Settings.
                View declineBtn = findClickableByText(
                        content,
                        activity.getString(R.string.walkie_ui_disclosure_decline)
                );
                assertNotNull(declineBtn);
                declineBtn.performClick();
                assertFalse(WalkiePrefs.isDirect(app));
                assertFalse(WalkiePrefs.hasDirectConsent(app));
                assertNull(Shadows.shadowOf(activity).getNextStartedActivity());
                assertNotNull(content.findViewWithTag("settings-back"));
                Switch directAfterDecline = content.findViewWithTag("direct-mode");
                assertNotNull(directAfterDecline);
                assertFalse(directAfterDecline.isChecked());

                // Explicit accept grants consent and opens Android Accessibility settings.
                directAfterDecline.performClick();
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
        }
    }

    private static void openSettings(View content) {
        View openSettings = content.findViewWithTag("open-settings");
        assertNotNull(openSettings);
        assertTrue(openSettings.isClickable());
        openSettings.performClick();
        assertNotNull(content.findViewWithTag("settings-back"));
    }

    private static void assertNoSettingsControlsOnLanding(View content) {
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
