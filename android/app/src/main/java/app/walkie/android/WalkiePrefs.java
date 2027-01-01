package app.walkie.android;

import android.content.Context;
import android.content.SharedPreferences;

/**
 * Local preference storage for Walkie delivery mode, explicit Direct Input consent,
 * clipboard preview visibility, onboarding progress, and permission-request history.
 */
public final class WalkiePrefs {

    private static final String PREFS_NAME = "walkie_prefs";

    private static final String KEY_DIRECT_MODE = "direct_mode";
    private static final String KEY_DIRECT_CONSENT = "direct_consent";
    // A disclosure accepted in offline Full is not consent for the Assisted edition.
    private static final String KEY_DIRECT_ASSISTED = "direct_consent_assisted";
    private static final String KEY_CLIPBOARD_PREVIEW_HIDDEN = "clipboard_preview_hidden";
    private static final String KEY_ONBOARDING_DONE = "onboarding_done";
    private static final String KEY_MIC_REQUESTED = "mic_permission_requested";
    private static final String KEY_NOTIF_REQUESTED = "notif_permission_requested";

    private WalkiePrefs() {
    }

    private static SharedPreferences prefs(Context context) {
        Context appContext = context.getApplicationContext();
        Context target = appContext != null ? appContext : context;
        return target.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE);
    }

    /**
     * Returns true only when the user has explicitly consented to optional Direct Input
     * and selected Direct Input as the active delivery mode. Defaults to false (Clipboard).
     */
    public static boolean isDirect(Context context) {
        if (!BuildConfig.HAS_DIRECT_INPUT || context == null) {
            return false;
        }
        SharedPreferences sp = prefs(context);
        return sp.getBoolean(KEY_DIRECT_MODE, false)
                && hasDirectConsent(context);
    }

    /**
     * Returns whether the user has explicitly accepted the prominent Accessibility disclosure.
     */
    public static boolean hasDirectConsent(Context context) {
        if (!BuildConfig.HAS_DIRECT_INPUT || context == null) {
            return false;
        }
        SharedPreferences sp = prefs(context);
        return sp.getBoolean(KEY_DIRECT_CONSENT, false)
                && sp.getBoolean(KEY_DIRECT_ASSISTED, false) == BuildConfig.HAS_API;
    }

    /**
     * Persists explicit Direct Input consent across recreation/restarts and activates Direct mode.
     */
    public static void grantDirectConsentAndEnable(Context context) {
        if (!BuildConfig.HAS_DIRECT_INPUT || context == null) {
            return;
        }
        prefs(context).edit()
                .putBoolean(KEY_DIRECT_CONSENT, true)
                .putBoolean(KEY_DIRECT_ASSISTED, BuildConfig.HAS_API)
                .putBoolean(KEY_DIRECT_MODE, true)
                .putBoolean(KEY_ONBOARDING_DONE, true)
                .apply();
    }

    /**
     * Activates Direct mode only if explicit disclosure consent is already stored.
     */
    public static boolean enableDirectIfConsented(Context context) {
        if (!BuildConfig.HAS_DIRECT_INPUT || context == null) {
            return false;
        }
        SharedPreferences sp = prefs(context);
        if (!hasDirectConsent(context)) {
            return false;
        }
        sp.edit()
                .putBoolean(KEY_DIRECT_MODE, true)
                .putBoolean(KEY_ONBOARDING_DONE, true)
                .apply();
        return true;
    }

    /**
     * Switches to Clipboard mode and revokes stored Direct Input consent so any future
     * opt-in presents the separate prominent disclosure again.
     */
    public static void setClipboardMode(Context context) {
        if (context == null) {
            return;
        }
        SmartTextPrefs.clearSelectionEditing(context);
        prefs(context).edit()
                .remove(KEY_DIRECT_ASSISTED)
                .putBoolean(KEY_DIRECT_MODE, false)
                .putBoolean(KEY_DIRECT_CONSENT, false)
                .apply();
    }

    // A user who chose direct insertion must see the clipboard disclosure before switching.
    static boolean resetUnsupportedDirectMode(Context context) {
        SharedPreferences sp = prefs(context);
        if (BuildConfig.HAS_DIRECT_INPUT && hasDirectConsent(context)) {
            return false;
        }
        if (!sp.getBoolean(KEY_DIRECT_MODE, false) && !sp.getBoolean(KEY_DIRECT_CONSENT, false)) {
            return false;
        }
        SmartTextPrefs.clearSelectionEditing(context);
        sp.edit().remove(KEY_DIRECT_MODE).remove(KEY_DIRECT_CONSENT).remove(KEY_DIRECT_ASSISTED)
                .remove(KEY_ONBOARDING_DONE).apply();
        return true;
    }

    /**
     * Returns whether Clipboard mode should mark copied dictation text with
     * {@link android.content.ClipDescription#EXTRA_IS_SENSITIVE} to hide keyboard and system
     * clipboard previews. Defaults to false (normal readable preview for ordinary dictation).
     */
    public static boolean isClipboardPreviewHidden(Context context) {
        if (context == null) {
            return false;
        }
        return prefs(context).getBoolean(KEY_CLIPBOARD_PREVIEW_HIDDEN, false);
    }

    /**
     * Persists whether Clipboard mode hides keyboard and system clipboard previews.
     */
    public static void setClipboardPreviewHidden(Context context, boolean hidden) {
        if (context == null) {
            return;
        }
        prefs(context).edit()
                .putBoolean(KEY_CLIPBOARD_PREVIEW_HIDDEN, hidden)
                .apply();
    }

    public static boolean isOnboardingDone(Context context) {
        if (context == null) {
            return false;
        }
        return prefs(context).getBoolean(KEY_ONBOARDING_DONE, false);
    }

    public static void setOnboardingDone(Context context, boolean done) {
        if (context == null) {
            return;
        }
        prefs(context).edit()
                .putBoolean(KEY_ONBOARDING_DONE, done)
                .apply();
    }

    public static boolean wasMicPermissionRequested(Context context) {
        if (context == null) {
            return false;
        }
        return prefs(context).getBoolean(KEY_MIC_REQUESTED, false);
    }

    public static void markMicPermissionRequested(Context context) {
        if (context == null) {
            return;
        }
        prefs(context).edit()
                .putBoolean(KEY_MIC_REQUESTED, true)
                .apply();
    }

    public static boolean wasNotifPermissionRequested(Context context) {
        if (context == null) {
            return false;
        }
        return prefs(context).getBoolean(KEY_NOTIF_REQUESTED, false);
    }

    public static void markNotifPermissionRequested(Context context) {
        if (context == null) {
            return;
        }
        prefs(context).edit()
                .putBoolean(KEY_NOTIF_REQUESTED, true)
                .apply();
    }
}
