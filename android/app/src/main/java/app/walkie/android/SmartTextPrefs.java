package app.walkie.android;

import android.content.Context;
import android.content.SharedPreferences;
import java.io.IOException;
import java.util.function.BooleanSupplier;

/** Capture consent at recording start and invalidate pending work on configuration changes. */
final class SmartTextPrefs {
    private static final String KEY_LEGACY_INSTANT_REPLACE = "instant_replace";
    private static final String KEY_ASSISTED_INSTANT_REPLACE = "assisted_instant_replace";
    private static final String KEY_SELECTION_EDITING = "assisted_selection_editing";
    private static final String KEY_TRANSLATION_LANGUAGE = "translation_language";
    private SmartTextPrefs() {}
    private static volatile long revision;
    record Plan(boolean english, boolean online, boolean normal, long revision) {}
    record Result(String text, boolean fallback) {}
    record ProviderConfig(String endpoint, String model, String sealed, long revision) {}

    private static boolean hasAssistedSelection() {
        return BuildConfig.HAS_API && BuildConfig.HAS_DIRECT_INPUT;
    }

    static long revision() { return revision; }

    static synchronized ProviderConfig snapshot(Context context) {
        return new ProviderConfig(url(context), model(context), sealed(context), revision);
    }

    static String openToken(String endpoint, String ciphertext) throws Exception {
        return token(endpoint, ciphertext);
    }

    private static SharedPreferences prefs(Context context) {
        Context app = context.getApplicationContext();
        return (app != null ? app : context).getSharedPreferences("smart_text", Context.MODE_PRIVATE);
    }

    static boolean english(Context context) { return prefs(context).getBoolean("english", false); }
    static void setEnglish(Context context, boolean on) {
        prefs(context).edit().putBoolean("english", on).apply();
    }

    static TranslationLanguage translationLanguage(Context context) {
        if (!BuildConfig.HAS_API || context == null) return TranslationLanguage.ENGLISH;
        return TranslationLanguage.fromName(prefs(context).getString(KEY_TRANSLATION_LANGUAGE, null));
    }

    static synchronized void setTranslationLanguage(Context context, TranslationLanguage language) {
        if (!BuildConfig.HAS_API || context == null) return;
        TranslationLanguage target = language != null ? language : TranslationLanguage.ENGLISH;
        SharedPreferences sp = prefs(context);
        TranslationLanguage current = TranslationLanguage.fromName(
                sp.getString(KEY_TRANSLATION_LANGUAGE, null));
        if (current == target) {
            String stored = sp.getString(KEY_TRANSLATION_LANGUAGE, null);
            if (!target.name().equals(stored)) {
                sp.edit().putString(KEY_TRANSLATION_LANGUAGE, target.name()).apply();
            }
            return;
        }
        sp.edit().putString(KEY_TRANSLATION_LANGUAGE, target.name()).apply();
        revision++;
    }

    static boolean selectionEditing(Context context) {
        if (!hasAssistedSelection() || context == null) return false;
        return prefs(context).getBoolean(KEY_SELECTION_EDITING, false);
    }

    static synchronized void setSelectionEditing(Context context, boolean on) {
        if (!hasAssistedSelection() || context == null) return;
        SharedPreferences sp = prefs(context);
        boolean current = sp.getBoolean(KEY_SELECTION_EDITING, false);
        boolean hadInstant = sp.getBoolean(KEY_ASSISTED_INSTANT_REPLACE, false);
        if (current == on && (on || !hadInstant)) {
            if (!on && (sp.contains(KEY_ASSISTED_INSTANT_REPLACE)
                    || sp.contains(KEY_LEGACY_INSTANT_REPLACE))) {
                sp.edit()
                        .remove(KEY_ASSISTED_INSTANT_REPLACE)
                        .remove(KEY_LEGACY_INSTANT_REPLACE)
                        .apply();
            }
            return;
        }
        SharedPreferences.Editor editor = sp.edit().putBoolean(KEY_SELECTION_EDITING, on);
        if (!on) {
            editor.remove(KEY_ASSISTED_INSTANT_REPLACE)
                    .remove(KEY_LEGACY_INSTANT_REPLACE);
        }
        editor.apply();
        revision++;
    }

    static boolean instantReplace(Context context) {
        if (!hasAssistedSelection() || context == null) return false;
        return prefs(context).getBoolean(KEY_ASSISTED_INSTANT_REPLACE, false);
    }

    static synchronized void setInstantReplace(Context context, boolean on) {
        if (!hasAssistedSelection() || context == null) return;
        prefs(context).edit()
                .putBoolean(KEY_ASSISTED_INSTANT_REPLACE, on)
                .remove(KEY_LEGACY_INSTANT_REPLACE)
                .apply();
    }

    static synchronized void clearSelectionEditing(Context context) {
        if (context == null) return;
        SharedPreferences sp = prefs(context);
        boolean hadAny = sp.contains(KEY_SELECTION_EDITING)
                || sp.contains(KEY_ASSISTED_INSTANT_REPLACE)
                || sp.contains(KEY_LEGACY_INSTANT_REPLACE);
        if (!hadAny) return;
        sp.edit()
                .remove(KEY_SELECTION_EDITING)
                .remove(KEY_ASSISTED_INSTANT_REPLACE)
                .remove(KEY_LEGACY_INSTANT_REPLACE)
                .apply();
        revision++;
    }

    static boolean hasStoredApiState(Context context) {
        if (context == null) return false;
        SharedPreferences sp = prefs(context);
        return sp.contains("enabled")
                || sp.contains("url")
                || sp.contains("model")
                || sp.contains("sealed")
                || sp.contains(KEY_LEGACY_INSTANT_REPLACE)
                || sp.contains(KEY_ASSISTED_INSTANT_REPLACE)
                || sp.contains(KEY_SELECTION_EDITING)
                || sp.contains(KEY_TRANSLATION_LANGUAGE)
                || VoicePolishMode.hasStoredState(context);
    }

    static boolean enabled(Context context) {
        return BuildConfig.HAS_API && prefs(context).getBoolean("enabled", false);
    }
    static String url(Context context) { return prefs(context).getString("url", ""); }
    static String model(Context context) { return prefs(context).getString("model", ""); }
    private static String sealed(Context context) { return prefs(context).getString("sealed", ""); }
    static boolean hasKey(Context context) { return !sealed(context).isEmpty(); }

    static synchronized void disable(Context context) {
        revision++;
        prefs(context).edit().putBoolean("enabled", false).apply();
    }
    static synchronized void clear(Context context) {
        revision++;
        if (context == null) return;
        prefs(context).edit()
                .remove("enabled")
                .remove("url")
                .remove("model")
                .remove("sealed")
                .remove(KEY_LEGACY_INSTANT_REPLACE)
                .remove(KEY_ASSISTED_INSTANT_REPLACE)
                .remove(KEY_SELECTION_EDITING)
                .remove(KEY_TRANSLATION_LANGUAGE)
                .apply();
        VoicePolishMode.clear(context);
    }

    private static String validate(String url, String model, String key) {
        if (!BuildConfig.HAS_API || url == null || model == null || model.trim().isEmpty()
                || model.length() > 128 || model.chars().anyMatch(c -> c < 32 || c > 126)
                || key == null || key.length() > 4096 || key.chars().anyMatch(c -> c < 33 || c > 126)) {
            throw new IllegalArgumentException();
        }
        return PolishClient.endpoint(url.trim());
    }

    static synchronized void save(Context context, String input, String model, String newKey,
            boolean enable) throws Exception {
        String endpoint = validate(input, model, newKey);
        String ciphertext = endpoint.equals(url(context)) ? sealed(context) : "";
        if (!newKey.isEmpty()) ciphertext = ApiSecret.seal(ApiSecret.key(true), endpoint, newKey);
        revision++;
        if (!prefs(context).edit().putString("url", endpoint).putString("model", model.trim())
                .putString("sealed", ciphertext).putBoolean("enabled", enable).commit()) {
            disable(context);
            throw new IOException();
        }
    }

    private static String token(String endpoint, String ciphertext) throws Exception {
        return ciphertext.isEmpty() ? "" : ApiSecret.open(ApiSecret.key(false), endpoint, ciphertext);
    }

    static boolean test(Context context, String input, String model, String newKey) {
        try {
            String endpoint = validate(input, model, newKey);
            long start = revision;
            String secret = newKey.isEmpty() && endpoint.equals(url(context))
                    ? token(endpoint, sealed(context)) : newKey;
            BooleanSupplier active = () -> start == revision && !Thread.currentThread().isInterrupted();
            String result = PolishClient.polish(endpoint, model.trim(), secret,
                    "سلام این یک آزمایش است", english(context), active);
            return active.getAsBoolean() && result != null && !result.trim().isEmpty();
        } catch (Exception unavailable) {
            return false;
        }
    }

    static synchronized Plan capture(Context context) {
        return new Plan(english(context), enabled(context), VoicePolishMode.isNormal(context), revision);
    }

    interface Polisher {
        String run(String endpoint, String model, String token, String text, boolean english, BooleanSupplier active)
                throws IOException;
    }

    static Result process(Context context, Plan plan, String raw, BooleanSupplier permitted,
            Polisher polisher) {
        if (raw == null || raw.trim().isEmpty()) return new Result(raw, false);
        String local = plan.english() ? EnglishTerms.apply(raw) : raw;
        if (!BuildConfig.HAS_API || !plan.online()) return new Result(local, false);
        BooleanSupplier active = () -> !Thread.currentThread().isInterrupted()
                && revision == plan.revision() && enabled(context) && permitted.getAsBoolean();
        try {
            if (active.getAsBoolean()) {
                String endpoint = url(context);
                String model = model(context);
                String key = token(endpoint, sealed(context));
                if (active.getAsBoolean()) {
                    String result = polisher.run(endpoint, model, key, local, plan.english(), active);
                    if (active.getAsBoolean() && result != null && !result.trim().isEmpty()) {
                        return new Result(result.trim(), false);
                    }
                }
            }
        } catch (Exception ignored) {
            // Keep the local text. Never log transcripts, credentials or provider responses.
        }
        return new Result(local, true);
    }
}
