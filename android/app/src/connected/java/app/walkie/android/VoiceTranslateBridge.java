package app.walkie.android;

import android.content.Context;
import java.io.IOException;
import java.util.function.BooleanSupplier;

/**
 * Bridge for direct voice-to-translation in API-enabled flavors (Connected and Assisted).
 *
 * <p>Delegates configuration checks and HTTPS translation requests to {@link TextEditorClient}
 * using {@link TextEditorClient.Mode#TRANSLATE}, keeping {@link PolishClient} stateless and free
 * of Android {@code Context} references.
 */
final class VoiceTranslateBridge {

    @FunctionalInterface
    interface Translator {
        String translate(Context context, String text, BooleanSupplier active) throws IOException;
    }

    private static volatile BooleanSupplier configuredOverride;
    private static volatile Translator translatorOverride;

    private VoiceTranslateBridge() {}

    static boolean isConfigured(Context context) {
        if (!BuildConfig.HAS_API || context == null) {
            return false;
        }
        BooleanSupplier override = configuredOverride;
        if (override != null) {
            return override.getAsBoolean();
        }
        return TextEditorClient.configured(context);
    }

    static String translate(Context context, String text, BooleanSupplier active)
            throws IOException {
        if (!BuildConfig.HAS_API) {
            throw new IOException("Voice translation is unavailable");
        }
        Translator override = translatorOverride;
        if (override != null) {
            return override.translate(context, text, active);
        }
        return TextEditorClient.edit(context, text, TextEditorClient.Mode.TRANSLATE, active);
    }

    static void setTestOverrides(BooleanSupplier configured, Translator translator) {
        configuredOverride = configured;
        translatorOverride = translator;
    }

    static void clearTestOverrides() {
        configuredOverride = null;
        translatorOverride = null;
    }
}
