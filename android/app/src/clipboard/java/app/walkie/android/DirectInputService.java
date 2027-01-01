package app.walkie.android;

/** Inert implementation of the dictation API. This flavor has no Android input service. */
final class DirectInputService {
    private DirectInputService() {}

    static final class Target {
        private Target() {}
    }

    static boolean isConnected() { return false; }
    static boolean isEnabledInSystem(android.content.Context context) { return false; }
    static void disableIfConnected() {}
    static Target captureTarget() { return null; }
    static boolean isTargetCurrent(Target target) { return false; }
    static boolean commit(Target target, String text) { return false; }
}
