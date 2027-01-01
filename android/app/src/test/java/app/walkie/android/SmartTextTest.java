package app.walkie.android;

import android.content.Context;
import java.io.IOException;
import java.security.GeneralSecurityException;
import javax.crypto.KeyGenerator;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.annotation.Config;
import static org.junit.Assert.*;
import static org.junit.Assume.assumeTrue;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = 33)
public class SmartTextTest {
    private final Context app = RuntimeEnvironment.getApplication();
    private static final String URL = "https://example.invalid/v1";
    private static final SmartTextPrefs.Polisher NEVER = (url, model, key, text, english, active) -> {
        throw new AssertionError("Unexpected network attempt");
    };

    @Test public void initialConsentAndOfflineChoice() throws Exception {
        assertFalse(SmartTextPrefs.english(app));
        assertFalse(SmartTextPrefs.enabled(app));
        var original = SmartTextPrefs.capture(app);
        SmartTextPrefs.setEnglish(app, true);
        String input = "سابای جنت و گوگل درایو و جیبورد";
        assertEquals(input, SmartTextPrefs.process(app, original, input, () -> true, NEVER).text());
        assertEquals("subagent و Google Drive و Gboard",
                SmartTextPrefs.process(app, SmartTextPrefs.capture(app), input, () -> true, NEVER).text());
        if (!BuildConfig.HAS_API) {
            assertThrows(IllegalArgumentException.class,
                    () -> SmartTextPrefs.save(app, URL, "demo", "", true));
            assertFalse(SmartTextPrefs.test(app, URL, "demo", ""));
        }
    }

    @Test public void onlineStartsOnlyAfterExplicitConsentAndUsesLocalResult() throws Exception {
        assumeTrue(BuildConfig.HAS_API);
        SmartTextPrefs.setEnglish(app, true);
        SmartTextPrefs.save(app, URL, "demo", "", false);
        var before = SmartTextPrefs.capture(app);
        SmartTextPrefs.save(app, URL, "demo", "", true);
        assertEquals("API", SmartTextPrefs.process(app, before, "ای پی آی", () -> true, NEVER).text());
        var plan = SmartTextPrefs.capture(app);
        SmartTextPrefs.setEnglish(app, false); // A change during recording applies to the next take.
        var output = SmartTextPrefs.process(app, plan, "گیت‌هاب", () -> true,
                (url, model, key, text, english, active) -> {
                    assertTrue(active.getAsBoolean());
                    assertTrue(english);
                    assertEquals("GitHub", text);
                    assertEquals("demo", model);
                    assertEquals("", key);
                    return text + ".";
                });
        assertEquals("GitHub.", output.text());
        assertFalse(output.fallback());
        var next = SmartTextPrefs.process(app, SmartTextPrefs.capture(app), "گیت‌هاب", () -> true,
                (url, model, key, text, english, active) -> {
                    assertFalse(english);
                    return text;
                });
        assertEquals("گیت‌هاب", next.text());
        SmartTextPrefs.setEnglish(app, true);
        assertTrue(SmartTextPrefs.process(app, plan, "سلام", () -> false, NEVER).fallback());
        var failed = SmartTextPrefs.process(app, plan, "جیبورد", () -> true,
                (url, model, key, text, english, active) -> { throw new IOException(); });
        assertTrue(failed.fallback());
        assertEquals("Gboard", failed.text());
        SmartTextPrefs.save(app, "https://new.invalid/v1", "demo", "", true);
        assertTrue(SmartTextPrefs.process(app, plan, "سلام", () -> true, NEVER).fallback());
        var changed = SmartTextPrefs.process(app, SmartTextPrefs.capture(app), "سلام", () -> true,
                (url, model, key, text, english, active) -> {
                    SmartTextPrefs.disable(app);
                    assertFalse(active.getAsBoolean());
                    return "stale";
                });
        assertEquals("سلام", changed.text());
        SmartTextPrefs.clear(app);
        assertFalse(SmartTextPrefs.enabled(app));
        assertTrue(SmartTextPrefs.english(app));
        assertEquals("", SmartTextPrefs.url(app));
    }

    @Test public void savedTokenCannotMoveBetweenEndpoints() throws Exception {
        var key = KeyGenerator.getInstance("AES").generateKey();
        String ciphertext = ApiSecret.seal(key, URL, "test-secret");
        assertFalse(ciphertext.contains("test-secret"));
        assertNotEquals(ciphertext, ApiSecret.seal(key, URL, "test-secret"));
        assertEquals("test-secret", ApiSecret.open(key, URL, ciphertext));
        assertThrows(GeneralSecurityException.class,
                () -> ApiSecret.open(key, "https://other.invalid", ciphertext));
        if (BuildConfig.HAS_API) {
            SmartTextPrefs.save(app, URL, "demo", "", false);
            app.getSharedPreferences("smart_text", 0).edit().putString("sealed", ciphertext).apply();
            SmartTextPrefs.save(app, URL, "demo2", "", false);
            assertTrue(SmartTextPrefs.hasKey(app));
            SmartTextPrefs.save(app, "https://other.invalid/v1", "demo2", "", true);
            assertFalse(SmartTextPrefs.hasKey(app));
            assertThrows(IllegalArgumentException.class, () ->
                    SmartTextPrefs.save(app, URL, "demo", "token\nmore", true));
        }
    }

    @Test public void instantReplaceDefaultsFalsePersistsOnlyInAssisted() throws Exception {
        assertFalse(SmartTextPrefs.instantReplace(null));
        assertFalse(SmartTextPrefs.instantReplace(app));
        boolean assisted = BuildConfig.HAS_API && BuildConfig.HAS_DIRECT_INPUT;

        if (assisted) {
            long revBefore = SmartTextPrefs.revision();
            SmartTextPrefs.setInstantReplace(app, true);
            assertTrue(SmartTextPrefs.instantReplace(app));
            assertFalse(SmartTextPrefs.enabled(app));
            assertFalse(SmartTextPrefs.capture(app).online());
            assertEquals(revBefore, SmartTextPrefs.revision());

            SmartTextPrefs.setInstantReplace(app, false);
            assertFalse(SmartTextPrefs.instantReplace(app));

            SmartTextPrefs.setEnglish(app, true);
            SmartTextPrefs.save(app, URL, "demo", "", true);
            SmartTextPrefs.setInstantReplace(app, true);
            VoicePolishMode.setNormal(app, true);

            // Quick disable keeps saved credentials and independent preferences.
            SmartTextPrefs.disable(app);
            assertFalse(SmartTextPrefs.enabled(app));
            assertTrue(SmartTextPrefs.instantReplace(app));
            assertTrue(VoicePolishMode.isNormal(app));

            // Clearing API config resets instantReplace and voice mode while preserving offline English terms.
            long revBeforeClear = SmartTextPrefs.revision();
            SmartTextPrefs.clear(app);
            assertTrue(SmartTextPrefs.revision() > revBeforeClear);
            assertFalse(SmartTextPrefs.instantReplace(app));
            assertFalse(VoicePolishMode.isNormal(app));
            assertFalse(VoicePolishMode.hasStoredState(app));
            assertFalse(SmartTextPrefs.enabled(app));
            assertFalse(SmartTextPrefs.hasStoredApiState(app));
            assertTrue(SmartTextPrefs.english(app));
        } else {
            SmartTextPrefs.setInstantReplace(app, true);
            assertFalse(SmartTextPrefs.instantReplace(app));
            app.getSharedPreferences("smart_text", Context.MODE_PRIVATE)
                    .edit()
                    .putBoolean("instant_replace", true)
                    .apply();
            assertFalse(SmartTextPrefs.instantReplace(app));

            if (BuildConfig.HAS_API) {
                SmartTextPrefs.setEnglish(app, true);
                SmartTextPrefs.save(app, URL, "demo", "", true);
                VoicePolishMode.setNormal(app, true);
                SmartTextPrefs.disable(app);
                assertFalse(SmartTextPrefs.enabled(app));
                assertTrue(VoicePolishMode.isNormal(app));

                long revBeforeClear = SmartTextPrefs.revision();
                SmartTextPrefs.clear(app);
                assertTrue(SmartTextPrefs.revision() > revBeforeClear);
                assertFalse(VoicePolishMode.isNormal(app));
                assertFalse(VoicePolishMode.hasStoredState(app));
                assertFalse(SmartTextPrefs.hasStoredApiState(app));
                assertTrue(SmartTextPrefs.english(app));
            }
        }
    }

    @Test public void selectionEditingDefaultsFalsePersistsOnlyInAssistedAndClearsCleanly() {
        assertFalse(SmartTextPrefs.selectionEditing(null));
        assertFalse(SmartTextPrefs.selectionEditing(app));
        boolean assisted = BuildConfig.HAS_API && BuildConfig.HAS_DIRECT_INPUT;

        if (assisted) {
            SmartTextPrefs.setSelectionEditing(app, true);
            assertTrue(SmartTextPrefs.selectionEditing(app));
            assertFalse(SmartTextPrefs.enabled(app));
            assertFalse(SmartTextPrefs.capture(app).online());

            SmartTextPrefs.setSelectionEditing(app, false);
            assertFalse(SmartTextPrefs.selectionEditing(app));

            SmartTextPrefs.setSelectionEditing(app, true);
            assertTrue(SmartTextPrefs.selectionEditing(app));
            SmartTextPrefs.clearSelectionEditing(app);
            assertFalse(SmartTextPrefs.selectionEditing(app));
        } else {
            SmartTextPrefs.setSelectionEditing(app, true);
            assertFalse(SmartTextPrefs.selectionEditing(app));
            SmartTextPrefs.clearSelectionEditing(app);
            assertFalse(SmartTextPrefs.selectionEditing(app));
        }
    }

    @Test public void translationLanguageDefaultsEnglishAndPersistsInApiEditions() {
        TranslationLanguage[] values = TranslationLanguage.values();
        assertTrue(values.length >= 2);
        for (TranslationLanguage lang : values) {
            assertNotNull(lang.label);
            assertFalse(lang.label.trim().isEmpty());
            assertNotNull(lang.promptName);
            assertFalse(lang.promptName.trim().isEmpty());
        }

        TranslationLanguage initial = SmartTextPrefs.translationLanguage(app);
        assertNotNull(initial);
        assertEquals("English", initial.promptName);

        TranslationLanguage other = null;
        for (TranslationLanguage lang : values) {
            if (lang != initial) {
                other = lang;
                break;
            }
        }
        assertNotNull(other);

        if (BuildConfig.HAS_API) {
            SmartTextPrefs.setTranslationLanguage(app, other);
            assertEquals(other, SmartTextPrefs.translationLanguage(app));
            assertFalse(SmartTextPrefs.enabled(app));

            SmartTextPrefs.setTranslationLanguage(app, initial);
            assertEquals(initial, SmartTextPrefs.translationLanguage(app));
        }
    }

    @Test public void clearWipesIncompleteApiStateWithoutUrlAndPreservesOfflineEnglishTerms() {
        SmartTextPrefs.setEnglish(app, true);
        assertFalse(SmartTextPrefs.hasStoredApiState(app));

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

        assertEquals("", SmartTextPrefs.url(app));
        assertTrue(SmartTextPrefs.hasStoredApiState(app));

        SmartTextPrefs.clear(app);

        assertFalse(SmartTextPrefs.hasStoredApiState(app));
        assertFalse(SmartTextPrefs.enabled(app));
        assertEquals("", SmartTextPrefs.model(app));
        assertFalse(SmartTextPrefs.hasKey(app));
        assertFalse(SmartTextPrefs.instantReplace(app));
        assertFalse(SmartTextPrefs.selectionEditing(app));
        assertFalse(VoicePolishMode.isNormal(app));
        assertFalse(VoicePolishMode.hasStoredState(app));
        assertTrue(SmartTextPrefs.english(app));
    }
}
