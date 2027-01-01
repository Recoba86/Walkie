package app.walkie.android;

import android.content.Context;
import java.io.IOException;
import java.util.function.BooleanSupplier;

/** No network translation implementation in offline flavors (Full and Clipboard). */
final class VoiceTranslateBridge {

    private VoiceTranslateBridge() {}

    static boolean isConfigured(Context context) {
        return false;
    }

    static String translate(Context context, String text, BooleanSupplier active)
            throws IOException {
        throw new UnsupportedOperationException("Voice translation is unavailable in offline builds");
    }
}
