package app.walkie.android;

import android.content.Context;
import android.content.SharedPreferences;
import android.view.View;
import android.view.ViewGroup;

/**
 * Opt-in Normal voice dictation polish preference and compact toggle row for the Connected flavor.
 *
 * <p>Default is off (existing Clean polish). Never enables API access, triggers network requests,
 * or renders outside {@link BuildConfig#HAS_API}.
 */
final class VoicePolishMode {

    static final String ROW_TAG = "voice-polish-normal-row";
    static final String SWITCH_TAG = "voice-polish-normal";

    private static final String PREFS_NAME = "voice_polish_mode";
    private static final String KEY_NORMAL = "normal";

    private VoicePolishMode() {}

    static boolean isNormal(Context context) {
        if (!BuildConfig.HAS_API || context == null) {
            return false;
        }
        return prefs(context).getBoolean(KEY_NORMAL, false);
    }

    static void setNormal(Context context, boolean normal) {
        if (!BuildConfig.HAS_API || context == null) {
            return;
        }
        prefs(context).edit().putBoolean(KEY_NORMAL, normal).apply();
    }

    static boolean hasStoredState(Context context) {
        if (context == null) {
            return false;
        }
        return prefs(context).contains(KEY_NORMAL);
    }

    /** Clears persisted voice polish mode even on offline builds during migration. */
    static void clear(Context context) {
        if (context == null) {
            return;
        }
        prefs(context).edit().remove(KEY_NORMAL).apply();
    }

    /**
     * Attaches the opt-in Normal voice polish toggle row to {@code parent} when
     * {@link BuildConfig#HAS_API} is enabled. Returns the attached row, or {@code null} otherwise.
     */
    static View attachToggleRow(ViewGroup parent, Context context, WalkieUi.Fonts fonts) {
        if (!BuildConfig.HAS_API || parent == null || context == null) {
            return null;
        }
        View row = createToggleRow(context, fonts);
        if (row != null) {
            parent.addView(row);
        }
        return row;
    }

    /**
     * Builds the compact opt-in Normal voice polish toggle row when {@link BuildConfig#HAS_API} is
     * enabled, or returns {@code null} on offline flavors.
     */
    static View createToggleRow(Context context, WalkieUi.Fonts fonts) {
        if (!BuildConfig.HAS_API || context == null) {
            return null;
        }
        WalkieUi.Fonts safeFonts = fonts != null ? fonts : WalkieUi.Fonts.load(context);
        Context appContext = appContext(context);
        View row = new CompactUi(context, safeFonts).toggle(SWITCH_TAG, "ویرایش حداقلی دیکته",
                "در ویرایش خودکار، لحن و تکرارها حفظ شوند.", isNormal(appContext), true,
                on -> setNormal(appContext, on));
        row.setTag(ROW_TAG);
        return row;
    }

    private static SharedPreferences prefs(Context context) {
        return appContext(context).getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE);
    }

    private static Context appContext(Context context) {
        Context app = context.getApplicationContext();
        return app != null ? app : context;
    }
}
