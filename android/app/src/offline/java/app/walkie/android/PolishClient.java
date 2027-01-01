package app.walkie.android;

import java.util.function.BooleanSupplier;

/** No network implementation or Internet permission in either offline APK. */
final class PolishClient {
    private PolishClient() {}
    static String endpoint(String input) { throw new UnsupportedOperationException(); }
    static String polish(String url, String model, String key, String text, boolean english, BooleanSupplier active) {
        throw new UnsupportedOperationException();
    }
    static String polishNormal(String url, String model, String key, String text, boolean english, BooleanSupplier active) {
        throw new UnsupportedOperationException();
    }
}
