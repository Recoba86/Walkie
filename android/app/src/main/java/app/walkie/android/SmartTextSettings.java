package app.walkie.android;

import android.app.Activity;
import android.app.Application;
import android.app.Dialog;
import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.Insets;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.StateListDrawable;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.text.method.PasswordTransformationMethod;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;

import java.lang.ref.WeakReference;
import java.util.ArrayList;
import java.util.List;
import java.util.WeakHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.function.Consumer;

/**
 * Compact home-screen settings card for Smart Text:
 * 1) Always-available offline English technical terms switch with example (default off).
 * 2) When BuildConfig.HAS_API is true, a separate optional API polish section backed by a
 *    FLAG_SECURE, TouchGuard-protected scrollable dialog (no network or auto-enable on open).
 */
final class SmartTextSettings {

    static final int TONE_INFO = 0;
    static final int TONE_SUCCESS = 1;
    static final int TONE_WARNING = 2;
    static final int TONE_ERROR = 3;

    static final String TAG_TRANSLATION_LANGUAGE_ROW = "translation-language-row";
    static final String TAG_TRANSLATION_LANGUAGE_VALUE = "translation-language-value";
    static final String TAG_TRANSLATION_LANGUAGE_PREFIX = "translation-language-";

    // API-edition consent, help, and independent manual-vs-voice clarity
    private static final String API_BANNER_SAVED_VOICE_ON =
            "تنظیمات ذخیره شد. ویرایش خودکار دیکته روشن است.";
    private static final String API_BANNER_SAVED_MANUAL_ONLY =
            "تنظیمات ذخیره شد. فقط متن‌هایی که خودتان ارسال کنید ویرایش می‌شوند.";
    private static final String API_BANNER_CLEARED =
            "کلید و تنظیمات API پاک شد. ارسال متن متوقف شد.";
    private static final String API_DIALOG_WARNING_CONNECTED =
            "صدا روی گوشی می‌ماند و فقط متن به سرویس HTTPS انتخابی شما فرستاده می‌شود: در دیکتهٔ خودکار (اگر روشن باشد) و در ویرایشگر دستی یا ویرایشگر بازشده از منوی حباب (اصلاح گرامر، رسمی‌تر یا ترجمه) فقط با زدن «ارسال برای ویرایش». این نسخه Accessibility ندارد و کلیپ‌بورد را خودکار نمی‌خواند. سرویس ممکن است متن را نگه دارد یا هزینه بگیرد.";
    private static final String API_DIALOG_WARNING_ASSISTED =
            "صدا روی گوشی می‌ماند و فقط متن به سرویس HTTPS انتخابی شما فرستاده می‌شود: در دیکتهٔ خودکار (اگر روشن باشد)، در ویرایشگر دستی با زدن «ارسال برای ویرایش»، و در صورت روشن بودن درج مستقیم و رضایت جداگانهٔ ویرایش متن انتخاب‌شده، هنگام لمس «اصلاح گرامر»، «رسمی‌تر» یا «ترجمه» در منوی حباب آماده (با تأیید در پیش‌نمایش یا در صورت روشن بودن جایگزینی فوری، با همان لمس؛ هرگز در پس‌زمینه و با راستی‌آزمایی پیش از جایگزینی). سرویس ممکن است متن را نگه دارد یا هزینه بگیرد.";
    private static final String API_ENABLE_VOICE_TITLE = "ویرایش خودکار دیکتهٔ صوتی";
    private static final String API_ENABLE_VOICE_DESC =
            "اگر روشن باشد، متن هر دیکتهٔ جدید برای ویرایش ارسال می‌شود.";
    private static final String API_MANUAL_HELP_CONNECTED =
            "برای ویرایش و ترجمهٔ دستی، ذخیرهٔ تنظیمات کافی است و نیازی به روشن کردن ویرایش خودکار دیکته ندارید. چه ویرایشگر را مستقیم باز کنید و چه از منوی حباب آماده روی «اصلاح گرامر»، «رسمی‌تر» یا «ترجمه» بزنید، متن را خودتان می‌چسبانید و فقط با زدن «ارسال برای ویرایش» فرستاده می‌شود.";
    private static final String API_MANUAL_HELP_ASSISTED =
            "برای ویرایش و ترجمهٔ متن، ذخیرهٔ تنظیمات کافی است و نیازی به روشن کردن ویرایش خودکار دیکته ندارید. در ویرایشگر دستی، متن فقط با زدن «ارسال برای ویرایش» فرستاده می‌شود؛ با روشن بودن درج مستقیم و رضایت جداگانهٔ ویرایش متن انتخاب‌شده، لمس «اصلاح گرامر»، «رسمی‌تر» یا «ترجمه» در منوی حباب آماده پیش‌نمایش نشان می‌دهد (یا با جایگزینی فوری پس از راستی‌آزمایی جایگزین می‌کند).";
    private static final String API_BTN_CLEAR_ALL = "حذف کلید و پاک کردن تنظیمات";
    private static final String API_ERR_MODEL_INVALID =
            "نام مدل نامعتبر است. فقط نویسه‌های استاندارد انگلیسی (ASCII) و حداکثر ۱۲۸ نویسه مجاز است.";
    private static final String API_ERR_KEY_INVALID =
            "کلید API نامعتبر است. کلید باید بدون فاصله و فقط با نویسه‌های استاندارد انگلیسی (ASCII) باشد.";

    private static boolean isAssisted() {
        return BuildConfig.HAS_API && BuildConfig.HAS_DIRECT_INPUT;
    }

    private static String apiDialogWarning() {
        return isAssisted() ? API_DIALOG_WARNING_ASSISTED : API_DIALOG_WARNING_CONNECTED;
    }

    private static String apiManualHelpNote() {
        return isAssisted() ? API_MANUAL_HELP_ASSISTED : API_MANUAL_HELP_CONNECTED;
    }

    private static final int MAX_MODEL_CHARS = 128;
    private static final int MAX_API_KEY_CHARS = 4096;

    // Dedicated serialized worker for Save/Clear so a slow or cancelling network test never blocks persistence.
    private static final ExecutorService WORKER = Executors.newSingleThreadExecutor(r -> {
        Thread t = new Thread(r, "walkie-smart-text");
        t.setDaemon(true);
        return t;
    });

    // Separate daemon executor for connection tests so cancelling a test interrupts immediately without starving Save/Clear.
    private static final ExecutorService TEST_WORKER = Executors.newCachedThreadPool(r -> {
        Thread t = new Thread(r, "walkie-smart-text-test");
        t.setDaemon(true);
        return t;
    });

    private static final Handler MAIN = new Handler(Looper.getMainLooper());

    private static final WeakHashMap<MainActivity, SecureApiDialog> ACTIVE_DIALOGS =
            new WeakHashMap<>();
    private static final AtomicInteger ACTIVE_LIFECYCLE_CALLBACKS = new AtomicInteger(0);

    @FunctionalInterface
    interface ConnectionTester {
        boolean test(Context context, String url, String model, String newKey);
    }

    @FunctionalInterface
    interface DialogShower {
        void show(Dialog dialog);
    }

    // Optional package-private test hooks (null in production).
    static volatile ConnectionTester testRunnerOverride;
    static volatile ExecutorService saveWorkerOverride;
    static volatile ExecutorService testWorkerOverride;
    static volatile DialogShower dialogShowerOverride;

    private SmartTextSettings() {
    }

    interface ApiDialogCallback {
        void onStateChanged(String feedbackMessage, int feedbackTone);
    }

    static int activeLifecycleCallbackCountForTest() {
        return ACTIVE_LIFECYCLE_CALLBACKS.get();
    }

    static boolean hasActiveDialogForTest(MainActivity activity) {
        return hasActiveDialog(activity);
    }

    private static ExecutorService saveWorker() {
        ExecutorService override = saveWorkerOverride;
        return override != null ? override : WORKER;
    }

    private static ExecutorService testWorker() {
        ExecutorService override = testWorkerOverride;
        return override != null ? override : TEST_WORKER;
    }

    private static boolean runConnectionTest(Context context, String url, String model, String newKey) {
        ConnectionTester override = testRunnerOverride;
        if (override != null) {
            return override.test(context, url, model, newKey);
        }
        return SmartTextPrefs.test(context, url, model, newKey);
    }

    private static boolean hasActiveDialog(MainActivity activity) {
        if (activity == null) {
            return false;
        }
        synchronized (ACTIVE_DIALOGS) {
            SecureApiDialog existing = ACTIVE_DIALOGS.get(activity);
            if (existing == null) {
                return false;
            }
            if (!existing.isClosed() && (existing.isOpening() || existing.isShowing())) {
                return true;
            }
            ACTIVE_DIALOGS.remove(activity);
            return false;
        }
    }

    private static void removeActiveDialog(MainActivity activity, SecureApiDialog dialog) {
        if (activity == null || dialog == null) {
            return;
        }
        synchronized (ACTIVE_DIALOGS) {
            if (ACTIVE_DIALOGS.get(activity) == dialog) {
                ACTIVE_DIALOGS.remove(activity);
            }
        }
    }

    static void openApiDialog(MainActivity activity, WalkieUi.Fonts fonts, View anchor,
                              ApiDialogCallback callback) {
        if (!BuildConfig.HAS_API || !isActivityAlive(activity)) {
            return;
        }
        WalkieUi.Fonts safeFonts = fonts != null ? fonts : WalkieUi.Fonts.load(activity);
        Context appContext = appContext(activity);
        showApiDialogInternal(activity, appContext, safeFonts, anchor, callback, null);
    }

    private static SecureApiDialog showApiDialogInternal(
            MainActivity activity,
            Context appContext,
            WalkieUi.Fonts fonts,
            View anchor,
            ApiDialogCallback callback,
            Runnable extraCleanup
    ) {
        if (!BuildConfig.HAS_API || !isActivityAlive(activity) || hasActiveDialog(activity)) {
            return null;
        }
        SecureApiDialog dialog = new SecureApiDialog(activity, appContext, fonts, (msg, tone) -> {
            if (callback != null) {
                callback.onStateChanged(msg, tone);
            }
        });
        View.OnAttachStateChangeListener detachListener = anchor == null
                ? null
                : new View.OnAttachStateChangeListener() {
                    @Override
                    public void onViewAttachedToWindow(View v) {
                    }

                    @Override
                    public void onViewDetachedFromWindow(View v) {
                        if (dialog.isSuppressingAnchorDetach()) {
                            v.removeOnAttachStateChangeListener(this);
                            dialog.clearAnchorCleanup();
                            return;
                        }
                        dialog.dismissSafely();
                    }
                };
        if (anchor != null) {
            anchor.addOnAttachStateChangeListener(detachListener);
            dialog.setAnchorCleanup(() -> anchor.removeOnAttachStateChangeListener(detachListener));
        }
        dialog.setLifecycleCleanup(() -> {
            removeActiveDialog(activity, dialog);
            if (extraCleanup != null) {
                extraCleanup.run();
            }
        });
        dialog.setOnDismissListener(d -> dialog.cleanupAfterDismiss());
        synchronized (ACTIVE_DIALOGS) {
            ACTIVE_DIALOGS.put(activity, dialog);
        }
        if (!dialog.showSafe()) {
            return null;
        }
        return dialog;
    }

    static View buildTranslationLanguageRow(
            Context context,
            WalkieUi.Fonts fonts,
            Consumer<TranslationLanguage> onSelected
    ) {
        if (!BuildConfig.HAS_API || context == null) {
            return null;
        }
        TranslationLanguage[] languages = TranslationLanguage.values();
        if (languages.length == 0) {
            return null;
        }
        WalkieUi.Fonts safeFonts = fonts != null ? fonts : WalkieUi.Fonts.load(context);
        Context appContext = appContext(context);
        TranslationLanguage initial = resolveSelectedTranslationLanguage(appContext, languages);

        CompactUi ui = new CompactUi(context, safeFonts);
        LinearLayout container = ui.stack();
        container.setTag(TAG_TRANSLATION_LANGUAGE_ROW);
        LinearLayout titleRow = ui.action(null, "زبان ترجمه", null, initial.label, () -> container.performClick());
        TextView valuePill = (TextView) titleRow.getChildAt(1);
        valuePill.setTag(TAG_TRANSLATION_LANGUAGE_VALUE);
        container.addView(titleRow);

        WalkieUi.RtlWrapLayout chipsWrap = new WalkieUi.RtlWrapLayout(
                context,
                WalkieUi.dp(context, 6f),
                WalkieUi.dp(context, 6f)
        );
        chipsWrap.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(chipsWrap, context, 0f, 8f, 0f, 0f);

        List<TextView> chips = new ArrayList<>(languages.length);
        for (TranslationLanguage lang : languages) {
            TextView chip = new TextView(context);
            chip.setTag(TAG_TRANSLATION_LANGUAGE_PREFIX + lang.name());
            chip.setText(lang.label);
            chip.setContentDescription(lang.label + " · " + lang.promptName);
            chip.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12f);
            chip.setTextDirection(View.TEXT_DIRECTION_RTL);
            chip.setGravity(Gravity.CENTER);
            chip.setSingleLine(true);
            chip.setIncludeFontPadding(false);
            chip.setClickable(true);
            chip.setFocusable(true);
            chip.setMinimumHeight(WalkieUi.dp(context, 48f));
            WalkieUi.setPadding(chip, context, 11f, 6f, 11f, 6f);
            styleTranslationChip(context, safeFonts, chip, lang == initial);
            chips.add(chip);
            chipsWrap.addView(chip);
        }

        for (int i = 0; i < languages.length; i++) {
            final TranslationLanguage target = languages[i];
            chips.get(i).setOnClickListener(v -> {
                SmartTextPrefs.setTranslationLanguage(appContext, target);
                valuePill.setText(target.label);
                chipsWrap.setVisibility(View.GONE);
                titleRow.getChildAt(2).setRotation(0);
                for (int j = 0; j < languages.length; j++) {
                    styleTranslationChip(context, safeFonts, chips.get(j), languages[j] == target);
                }
                if (onSelected != null) {
                    onSelected.accept(target);
                }
            });
        }

        chipsWrap.setVisibility(View.GONE);
        container.setOnClickListener(v -> {
            boolean expand = chipsWrap.getVisibility() != View.VISIBLE;
            chipsWrap.setVisibility(expand ? View.VISIBLE : View.GONE);
            titleRow.getChildAt(2).setRotation(expand ? -90 : 0);
        });
        container.setFocusable(false);
        container.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        container.addView(chipsWrap);
        return container;
    }

    private static TranslationLanguage resolveSelectedTranslationLanguage(
            Context appContext,
            TranslationLanguage[] languages
    ) {
        TranslationLanguage selected = SmartTextPrefs.translationLanguage(appContext);
        if (selected != null) {
            return selected;
        }
        for (TranslationLanguage lang : languages) {
            if ("English".equalsIgnoreCase(lang.promptName)) {
                return lang;
            }
        }
        return languages[0];
    }

    private static void styleTranslationChip(
            Context context,
            WalkieUi.Fonts fonts,
            TextView chip,
            boolean selected
    ) {
        chip.setSelected(selected);
        chip.setTypeface(selected ? fonts.bold : fonts.medium);
        chip.setTextColor(selected
                ? Color.WHITE
                : WalkieUi.color(context, R.color.walkie_ink));
        int fill = selected
                ? WalkieUi.color(context, R.color.walkie_teal_dark)
                : WalkieUi.color(context, R.color.walkie_surface);
        int border = selected
                ? Color.TRANSPARENT
                : WalkieUi.color(context, R.color.walkie_border_strong);
        int strokePx = selected ? 0 : Math.max(1, WalkieUi.dp(context, 1f));
        chip.setBackground(WalkieUi.rippleBg(
                fill,
                selected
                        ? WalkieUi.color(context, R.color.walkie_ripple_light)
                        : WalkieUi.color(context, R.color.walkie_ripple_teal),
                border,
                strokePx,
                WalkieUi.dpF(context, 999f)
        ));
    }

    private static Switch createWalkieSwitch(Context context, TextView labelView) {
        Switch toggle = new Switch(context);
        int toggleId = View.generateViewId();
        toggle.setId(toggleId);
        toggle.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        toggle.setShowText(false);
        toggle.setGravity(Gravity.CENTER);
        int minTouchPx = WalkieUi.dp(context, 48f);
        toggle.setMinimumWidth(minTouchPx);
        toggle.setMinimumHeight(minTouchPx);
        toggle.setLayoutParams(WalkieUi.lpWrap());

        int[][] states = new int[][]{
                new int[]{-android.R.attr.state_enabled},
                new int[]{android.R.attr.state_checked},
                new int[]{}
        };
        toggle.setThumbTintList(new ColorStateList(states, new int[]{
                WalkieUi.color(context, R.color.walkie_surface_warm),
                WalkieUi.color(context, R.color.walkie_teal_dark),
                WalkieUi.color(context, R.color.walkie_surface)
        }));
        toggle.setTrackTintList(new ColorStateList(states, new int[]{
                WalkieUi.color(context, R.color.walkie_divider),
                WalkieUi.color(context, R.color.walkie_teal_border),
                WalkieUi.color(context, R.color.walkie_border_strong)
        }));
        if (labelView != null) {
            labelView.setLabelFor(toggleId);
        }
        return toggle;
    }

    private static void applyToggleContainerStyle(Context context, View container, boolean checked) {
        int fill = checked
                ? WalkieUi.color(context, R.color.walkie_surface_teal)
                : WalkieUi.color(context, R.color.walkie_bg);
        int border = checked
                ? WalkieUi.color(context, R.color.walkie_teal_border)
                : WalkieUi.color(context, R.color.walkie_border);
        float borderDp = checked ? 1.2f : 1.0f;
        container.setBackground(WalkieUi.rippleBg(
                fill,
                WalkieUi.color(context, R.color.walkie_ripple_teal),
                border,
                WalkieUi.dp(context, borderDp),
                WalkieUi.dpF(context, 14f)
        ));
    }

    private static void applyBannerStyle(Context context, TextView banner, CharSequence text, int tone) {
        int bg;
        int fg;
        int border;
        if (tone == TONE_SUCCESS) {
            bg = WalkieUi.color(context, R.color.walkie_emerald_bg);
            fg = WalkieUi.color(context, R.color.walkie_emerald);
            border = WalkieUi.color(context, R.color.walkie_emerald_border);
        } else if (tone == TONE_WARNING) {
            bg = WalkieUi.color(context, R.color.walkie_amber_bg);
            fg = WalkieUi.color(context, R.color.walkie_amber);
            border = WalkieUi.color(context, R.color.walkie_amber_border);
        } else if (tone == TONE_ERROR) {
            bg = WalkieUi.color(context, R.color.walkie_rose_bg);
            fg = WalkieUi.color(context, R.color.walkie_rose);
            border = WalkieUi.color(context, R.color.walkie_rose_border);
        } else {
            bg = WalkieUi.color(context, R.color.walkie_teal_soft);
            fg = WalkieUi.color(context, R.color.walkie_teal_dark);
            border = WalkieUi.color(context, R.color.walkie_teal_border);
        }
        banner.setText(text);
        banner.setTextColor(fg);
        banner.setBackground(WalkieUi.roundedBg(
                bg,
                border,
                Math.max(1, WalkieUi.dp(context, 1f)),
                WalkieUi.dpF(context, 10f)
        ));
        banner.setVisibility(View.VISIBLE);
    }

    private static void setActionEnabled(View button, boolean enabled) {
        button.setEnabled(enabled);
        button.setClickable(enabled);
        button.setAlpha(enabled ? 1f : 0.52f);
    }

    private static Context appContext(Context context) {
        Context app = context.getApplicationContext();
        return app != null ? app : context;
    }

    private static boolean isActivityAlive(MainActivity activity) {
        return activity != null && !activity.isFinishing() && !activity.isDestroyed();
    }

    private static String safeTrim(String value) {
        return value == null ? "" : value.trim();
    }

    private static String readText(EditText editText) {
        if (editText == null || editText.getText() == null) {
            return "";
        }
        return editText.getText().toString();
    }

    private static boolean hasControlChars(String value) {
        if (value == null) {
            return false;
        }
        for (int i = 0; i < value.length(); i++) {
            char c = value.charAt(i);
            if (c < 0x20 || c == 0x7f) {
                return true;
            }
        }
        return false;
    }

    private static boolean isValidModelInput(String rawModel, String trimmedModel) {
        if (rawModel == null || trimmedModel == null || trimmedModel.isEmpty()
                || trimmedModel.length() > MAX_MODEL_CHARS
                || hasControlChars(rawModel)) {
            return false;
        }
        for (int i = 0; i < trimmedModel.length(); i++) {
            char c = trimmedModel.charAt(i);
            if (c < 32 || c > 126) {
                return false;
            }
        }
        return true;
    }

    private static boolean isValidApiKeyInput(String rawKey, String trimmedKey) {
        if (rawKey == null || trimmedKey == null || trimmedKey.length() > MAX_API_KEY_CHARS
                || hasControlChars(rawKey)) {
            return false;
        }
        for (int i = 0; i < trimmedKey.length(); i++) {
            char c = trimmedKey.charAt(i);
            if (c < 33 || c > 126) {
                return false;
            }
        }
        return true;
    }

    private static boolean isValidHttpsUrl(String url) {
        return !normalizeEndpoint(url).isEmpty();
    }

    private static boolean endpointsMatch(String savedUrl, String currentUrl) {
        String saved = normalizeEndpoint(savedUrl);
        return !saved.isEmpty() && saved.equals(normalizeEndpoint(currentUrl));
    }

    private static String normalizeEndpoint(String raw) {
        if (!BuildConfig.HAS_API) return "";
        try {
            return PolishClient.endpoint(safeTrim(raw));
        } catch (IllegalArgumentException invalid) {
            return "";
        }
    }

    private static String extractSafeHost(String url) {
        if (url.isEmpty()) {
            return "";
        }
        Uri uri = Uri.parse(url);
        String host = uri.getHost();
        return host != null ? host : "";
    }

    private static void clearSensitiveInput(EditText editText) {
        if (editText == null) {
            return;
        }
        Editable editable = editText.getText();
        if (editable != null && editable.length() > 0) {
            editable.clear();
        }
    }

    // -------------------------------------------------------------------------
    // Secure Scrollable API Settings Dialog (FLAG_SECURE + TouchGuard)
    // -------------------------------------------------------------------------

    private static final class SecureApiDialog extends Dialog {

        private final TouchGuard touchGuard = new TouchGuard();
        private final WeakReference<MainActivity> activityRef;
        private final Context appContext;
        private final WalkieUi.Fonts fonts;
        private final ApiDialogCallback callback;

        private ScrollView scrollView;
        private TextView bannerView;
        private EditText urlInput;
        private EditText modelInput;
        private EditText keyInput;
        private TextView keyNoteView;
        private LinearLayout enableRow;
        private Switch enableSwitch;
        private LinearLayout saveBtn;
        private LinearLayout testBtn;
        private LinearLayout clearBtn;

        private String savedUrl;
        private boolean savedHasKey;
        private boolean mutating = false;
        private boolean testing = false;
        private long testGeneration = 0L;
        private long mutateGeneration = 0L;
        private Future<?> activeTestFuture;
        private AtomicBoolean activeTestCancelled;
        private boolean closed = false;
        private boolean opening = false;
        private boolean lifecycleRegistered = false;
        private boolean suppressAnchorDetach = false;
        private Runnable anchorCleanup;
        private Runnable lifecycleCleanup;

        private final Application.ActivityLifecycleCallbacks lifecycleCallbacks =
                new Application.ActivityLifecycleCallbacks() {
                    @Override
                    public void onActivityCreated(Activity activity, Bundle savedInstanceState) {
                    }

                    @Override
                    public void onActivityStarted(Activity activity) {
                    }

                    @Override
                    public void onActivityResumed(Activity activity) {
                    }

                    @Override
                    public void onActivityPaused(Activity activity) {
                    }

                    @Override
                    public void onActivityStopped(Activity activity) {
                    }

                    @Override
                    public void onActivitySaveInstanceState(Activity activity, Bundle outState) {
                        clearSensitiveInput(keyInput);
                    }

                    @Override
                    public void onActivityDestroyed(Activity activity) {
                        if (activity != activityRef.get()) {
                            return;
                        }
                        dismissSafely(activity);
                    }
                };

        SecureApiDialog(MainActivity activity, Context appContext, WalkieUi.Fonts fonts,
                        ApiDialogCallback callback) {
            super(activity, R.style.Theme_Walkie);
            this.activityRef = new WeakReference<>(activity);
            this.appContext = appContext;
            this.fonts = fonts;
            this.callback = callback;

            requestWindowFeature(Window.FEATURE_NO_TITLE);
            setCancelable(true);
            setCanceledOnTouchOutside(true);

            this.savedUrl = safeTrim(SmartTextPrefs.url(appContext));
            this.savedHasKey = SmartTextPrefs.hasKey(appContext);

            setContentView(buildContent(activity));
            configureWindow();
        }

        void setAnchorCleanup(Runnable cleanup) {
            this.anchorCleanup = cleanup;
        }

        void clearAnchorCleanup() {
            this.anchorCleanup = null;
        }

        void setLifecycleCleanup(Runnable cleanup) {
            this.lifecycleCleanup = cleanup;
        }

        boolean isClosed() {
            return closed;
        }

        boolean isOpening() {
            return opening;
        }

        boolean isSuppressingAnchorDetach() {
            return suppressAnchorDetach;
        }

        @Override
        public boolean dispatchTouchEvent(MotionEvent ev) {
            return touchGuard.dispatch(ev, super::dispatchTouchEvent);
        }

        @Override
        public void dismiss() {
            cleanupAfterDismiss();
            super.dismiss();
        }

        boolean showSafe() {
            MainActivity activity = activityRef.get();
            if (closed || !isActivityAlive(activity)) {
                cleanupAfterDismiss(activity);
                return false;
            }
            opening = true;
            boolean shown = false;
            try {
                if (!lifecycleRegistered) {
                    activity.registerActivityLifecycleCallbacks(lifecycleCallbacks);
                    lifecycleRegistered = true;
                    ACTIVE_LIFECYCLE_CALLBACKS.incrementAndGet();
                }
                DialogShower shower = dialogShowerOverride;
                if (shower != null) {
                    shower.show(this);
                } else {
                    super.show();
                }
                shown = isShowing();
                return shown;
            } catch (RuntimeException failed) {
                return false;
            } finally {
                opening = false;
                if (!shown) {
                    cleanupAfterDismiss(activity);
                }
            }
        }

        void dismissSafely() {
            dismissSafely(activityRef.get());
        }

        private void dismissSafely(Activity activity) {
            cleanupAfterDismiss(activity);
            if (isShowing()) {
                try {
                    super.dismiss();
                } catch (RuntimeException ignored) {
                    // Window already detached or torn down.
                }
            }
        }

        void cleanupAfterDismiss() {
            cleanupAfterDismiss(activityRef.get());
        }

        private void cleanupAfterDismiss(Activity activity) {
            closed = true;
            cancelActiveTest();
            mutateGeneration++;
            mutating = false;
            clearSensitiveInput(keyInput);
            Activity target = activity != null ? activity : activityRef.get();
            if (target != null) {
                unregisterLifecycle(target);
            }
            Runnable anchorClean = anchorCleanup;
            anchorCleanup = null;
            if (anchorClean != null) {
                try {
                    anchorClean.run();
                } catch (RuntimeException ignored) {
                    // Ignore already-detached view listener cleanup errors.
                }
            }
            Runnable lifeClean = lifecycleCleanup;
            lifecycleCleanup = null;
            if (lifeClean != null) {
                lifeClean.run();
            }
        }

        private void cancelActiveTest() {
            testGeneration++;
            AtomicBoolean cancelFlag = activeTestCancelled;
            activeTestCancelled = null;
            if (cancelFlag != null) {
                cancelFlag.set(true);
            }
            Future<?> future = activeTestFuture;
            activeTestFuture = null;
            if (future != null) {
                future.cancel(true);
            }
            if (testing) {
                testing = false;
                if (!closed) {
                    updateControlsEnabled();
                }
            }
        }

        private void unregisterLifecycle(Activity activity) {
            if (lifecycleRegistered && activity != null) {
                lifecycleRegistered = false;
                ACTIVE_LIFECYCLE_CALLBACKS.decrementAndGet();
                try {
                    activity.unregisterActivityLifecycleCallbacks(lifecycleCallbacks);
                } catch (RuntimeException ignored) {
                    // Already unregistered.
                }
            }
        }

        private void configureWindow() {
            Window window = getWindow();
            if (window == null) {
                return;
            }
            window.addFlags(WindowManager.LayoutParams.FLAG_SECURE);
            window.setDecorFitsSystemWindows(false);
            window.setBackgroundDrawable(new ColorDrawable(0x7A0F1B21));
            window.setSoftInputMode(
                    WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
                            | WindowManager.LayoutParams.SOFT_INPUT_STATE_HIDDEN
            );
            window.setLayout(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT);
        }

        private View buildContent(MainActivity activity) {
            FrameLayout backdrop = new FrameLayout(activity);
            backdrop.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
            backdrop.setClickable(true);
            backdrop.setFocusable(false);
            backdrop.setOnClickListener(v -> dismiss());

            int basePadH = WalkieUi.dp(activity, 14f);
            int basePadV = WalkieUi.dp(activity, 18f);
            backdrop.setPadding(basePadH, basePadV, basePadH, basePadV);
            backdrop.setOnApplyWindowInsetsListener((v, insets) -> {
                Insets bars = insets.getInsets(
                        WindowInsets.Type.systemBars()
                                | WindowInsets.Type.displayCutout()
                                | WindowInsets.Type.ime()
                );
                v.setPadding(
                        basePadH + bars.left,
                        basePadV + bars.top,
                        basePadH + bars.right,
                        basePadV + bars.bottom
                );
                return insets;
            });

            FrameLayout outer = new FrameLayout(activity);
            outer.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
            outer.setClickable(true);
            outer.setFocusable(false);
            outer.setBackground(WalkieUi.roundedBg(
                    WalkieUi.color(activity, R.color.walkie_surface),
                    WalkieUi.color(activity, R.color.walkie_border),
                    WalkieUi.dp(activity, 1.2f),
                    WalkieUi.dpF(activity, 20f)
            ));
            outer.setElevation(WalkieUi.dpF(activity, 6f));

            int maxCardW = WalkieUi.dp(activity, 460f);
            int screenW = activity.getResources().getDisplayMetrics().widthPixels;
            int cardW = (screenW - basePadH * 2 > maxCardW)
                    ? maxCardW
                    : ViewGroup.LayoutParams.MATCH_PARENT;
            FrameLayout.LayoutParams outerLp = new FrameLayout.LayoutParams(
                    cardW,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    Gravity.CENTER
            );
            outer.setLayoutParams(outerLp);

            scrollView = new ScrollView(activity);
            scrollView.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
            scrollView.setFillViewport(false);
            scrollView.setOverScrollMode(View.OVER_SCROLL_IF_CONTENT_SCROLLS);
            scrollView.setVerticalScrollBarEnabled(true);

            LinearLayout body = new LinearLayout(activity);
            body.setOrientation(LinearLayout.VERTICAL);
            body.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
            WalkieUi.setPadding(body, activity, 16f, 14f, 16f, 16f);

            // Top bar: Title + Close
            LinearLayout topBar = new LinearLayout(activity);
            topBar.setOrientation(LinearLayout.HORIZONTAL);
            topBar.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
            topBar.setGravity(Gravity.CENTER_VERTICAL);
            topBar.setLayoutParams(WalkieUi.lpMatchWrap());

            TextView title = WalkieUi.text(
                    activity,
                    activity.getString(R.string.walkie_smart_dialog_title),
                    16f,
                    WalkieUi.color(activity, R.color.walkie_ink),
                    fonts.bold
            );
            title.setLayoutParams(WalkieUi.lpWeight(1f));
            topBar.addView(title);

            TextView closeBtn = WalkieUi.textLinkButton(
                    activity,
                    fonts,
                    activity.getString(R.string.walkie_smart_dialog_close),
                    WalkieUi.color(activity, R.color.walkie_ink_secondary)
            );
            closeBtn.setOnClickListener(v -> dismiss());
            topBar.addView(closeBtn);
            body.addView(topBar);

            // Prominent privacy warning: transcript only, never audio
            LinearLayout warningBox = new LinearLayout(activity);
            warningBox.setOrientation(LinearLayout.HORIZONTAL);
            warningBox.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
            warningBox.setGravity(Gravity.TOP);
            warningBox.setLayoutParams(WalkieUi.lpMatchWrap());
            warningBox.setBackground(WalkieUi.roundedBg(
                    WalkieUi.color(activity, R.color.walkie_amber_bg),
                    WalkieUi.color(activity, R.color.walkie_amber_border),
                    Math.max(1, WalkieUi.dp(activity, 1f)),
                    WalkieUi.dpF(activity, 12f)
            ));
            WalkieUi.setPadding(warningBox, activity, 10f, 9f, 10f, 9f);
            WalkieUi.setMargins(warningBox, activity, 0f, 8f, 0f, 0f);

            ImageView shieldIcon = new ImageView(activity);
            int iconPx = WalkieUi.dp(activity, 18f);
            LinearLayout.LayoutParams iconLp = new LinearLayout.LayoutParams(iconPx, iconPx);
            iconLp.topMargin = WalkieUi.dp(activity, 2f);
            iconLp.setMarginEnd(WalkieUi.dp(activity, 8f));
            shieldIcon.setLayoutParams(iconLp);
            shieldIcon.setImageResource(R.drawable.ic_walkie_shield);
            shieldIcon.setColorFilter(WalkieUi.color(activity, R.color.walkie_amber));
            shieldIcon.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            warningBox.addView(shieldIcon);

            TextView warningText = WalkieUi.text(
                    activity,
                    "صدا روی گوشی می‌ماند. سرور انتخابی شما متن را دریافت می‌کند و ممکن است آن را نگه دارد یا هزینه بگیرد.",
                    12f,
                    WalkieUi.color(activity, R.color.walkie_amber),
                    fonts.medium
            );
            warningText.setTag("api-privacy");
            warningText.setLayoutParams(WalkieUi.lpWeight(1f));
            warningBox.addView(warningText);
            body.addView(warningBox);

            // Inline status / error banner (hidden until needed)
            bannerView = WalkieUi.text(
                    activity,
                    "",
                    12f,
                    WalkieUi.color(activity, R.color.walkie_teal_dark),
                    fonts.medium
            );
            bannerView.setTag("api-banner");
            WalkieUi.setPadding(bannerView, activity, 10f, 8f, 10f, 8f);
            bannerView.setLayoutParams(WalkieUi.lpMatchWrap());
            WalkieUi.setMargins(bannerView, activity, 0f, 10f, 0f, 0f);
            bannerView.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
            bannerView.setVisibility(View.GONE);
            body.addView(bannerView);

            // Field 1: HTTPS OpenAI-compatible base URL
            TextView urlLabel = fieldLabel(activity, activity.getString(R.string.walkie_smart_field_url_label));
            WalkieUi.setMargins(urlLabel, activity, 0f, 12f, 0f, 4f);
            body.addView(urlLabel);

            urlInput = createTechnicalInput(
                    activity,
                    urlLabel,
                    activity.getString(R.string.walkie_smart_field_url_hint),
                    InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_URI | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS,
                    EditorInfo.IME_ACTION_NEXT,
                    false
            );
            urlInput.setTag("api-url");
            urlInput.setText(savedUrl);
            body.addView(urlInput);

            // Field 2: Model
            TextView modelLabel = fieldLabel(activity, activity.getString(R.string.walkie_smart_field_model_label));
            WalkieUi.setMargins(modelLabel, activity, 0f, 10f, 0f, 4f);
            body.addView(modelLabel);

            modelInput = createTechnicalInput(
                    activity,
                    modelLabel,
                    activity.getString(R.string.walkie_smart_field_model_hint),
                    InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS,
                    EditorInfo.IME_ACTION_NEXT,
                    false
            );
            modelInput.setTag("api-model");
            modelInput.setText(safeTrim(SmartTextPrefs.model(appContext)));
            body.addView(modelInput);

            // Field 3: Optional masked API key (never pre-filled, never saved in state, no autofill)
            TextView keyLabel = fieldLabel(activity, activity.getString(R.string.walkie_smart_field_key_label));
            WalkieUi.setMargins(keyLabel, activity, 0f, 10f, 0f, 4f);
            body.addView(keyLabel);

            keyInput = createTechnicalInput(
                    activity,
                    keyLabel,
                    activity.getString(R.string.walkie_smart_field_key_hint),
                    InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS,
                    EditorInfo.IME_ACTION_DONE,
                    true
            );
            keyInput.setTag("api-secret");
            body.addView(keyInput);

            keyNoteView = WalkieUi.text(
                    activity,
                    "",
                    11.5f,
                    WalkieUi.color(activity, R.color.walkie_ink_muted),
                    fonts.regular
            );
            keyNoteView.setLayoutParams(WalkieUi.lpMatchWrap());
            WalkieUi.setMargins(keyNoteView, activity, 0f, 5f, 0f, 0f);
            body.addView(keyNoteView);

            urlInput.addTextChangedListener(new TextWatcher() {
                @Override
                public void beforeTextChanged(CharSequence s, int start, int count, int after) {
                }

                @Override
                public void onTextChanged(CharSequence s, int start, int before, int count) {
                }

                @Override
                public void afterTextChanged(Editable s) {
                    updateKeyRetentionNote(activity);
                }
            });
            updateKeyRetentionNote(activity);

            // Explicit Enable switch (off by default, never auto-enabled)
            boolean initialEnabled = SmartTextPrefs.enabled(appContext);
            enableRow = new LinearLayout(activity);
            enableRow.setOrientation(LinearLayout.HORIZONTAL);
            enableRow.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
            enableRow.setGravity(Gravity.CENTER_VERTICAL);
            enableRow.setClickable(true);
            enableRow.setFocusable(false);
            enableRow.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            enableRow.setLayoutParams(WalkieUi.lpMatchWrap());
            WalkieUi.setPadding(enableRow, activity, 12f, 9f, 12f, 9f);
            WalkieUi.setMargins(enableRow, activity, 0f, 12f, 0f, 0f);
            applyToggleContainerStyle(activity, enableRow, initialEnabled);

            LinearLayout enableTextCol = new LinearLayout(activity);
            enableTextCol.setOrientation(LinearLayout.VERTICAL);
            enableTextCol.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
            enableTextCol.setLayoutParams(WalkieUi.lpWeight(1f));

            TextView enableTitle = WalkieUi.text(
                    activity,
                    API_ENABLE_VOICE_TITLE,
                    13.5f,
                    WalkieUi.color(activity, R.color.walkie_ink),
                    fonts.bold
            );
            enableTextCol.addView(enableTitle);

            TextView enableDesc = WalkieUi.text(
                    activity,
                    API_ENABLE_VOICE_DESC,
                    11.5f,
                    WalkieUi.color(activity, R.color.walkie_ink_secondary),
                    fonts.regular
            );
            enableDesc.setLayoutParams(WalkieUi.lpMatchWrap());
            WalkieUi.setMargins(enableDesc, activity, 0f, 2f, 0f, 0f);
            enableTextCol.addView(enableDesc);
            enableRow.addView(enableTextCol);

            enableSwitch = createWalkieSwitch(activity, enableTitle);
            enableSwitch.setTag("api-enable-voice");
            WalkieUi.setMargins(enableSwitch, activity, 8f, 0f, 0f, 0f);
            enableSwitch.setChecked(initialEnabled);
            enableSwitch.setOnCheckedChangeListener((btn, isChecked) ->
                    applyToggleContainerStyle(activity, enableRow, isChecked));
            enableRow.addView(enableSwitch);
            enableRow.setOnClickListener(v -> {
                if (!mutating && !testing) {
                    enableSwitch.performClick();
                }
            });
            body.addView(enableRow);

            // Independent manual text editing guidance
            TextView manualHelpNote = WalkieUi.text(
                    activity,
                    apiManualHelpNote(),
                    11.5f,
                    WalkieUi.color(activity, R.color.walkie_teal_dark),
                    fonts.regular
            );
            manualHelpNote.setTag("api-manual-help");
            manualHelpNote.setBackground(WalkieUi.roundedBg(
                    WalkieUi.color(activity, R.color.walkie_surface_teal),
                    WalkieUi.color(activity, R.color.walkie_teal_border),
                    Math.max(1, WalkieUi.dp(activity, 1f)),
                    WalkieUi.dpF(activity, 10f)
            ));
            WalkieUi.setPadding(manualHelpNote, activity, 10f, 8f, 10f, 8f);
            manualHelpNote.setLayoutParams(WalkieUi.lpMatchWrap());
            WalkieUi.setMargins(manualHelpNote, activity, 0f, 10f, 0f, 0f);
            TextView detail = WalkieUi.textLinkButton(activity, fonts, "چه متنی ارسال می‌شود؟",
                    activity.getColor(R.color.walkie_teal_dark));
            TextView policy = WalkieUi.text(activity, apiDialogWarning(), 12f,
                    activity.getColor(R.color.walkie_ink_secondary), fonts.regular);
            policy.setTag("api-warning");
            policy.setVisibility(View.GONE);
            manualHelpNote.setVisibility(View.GONE);
            detail.setTag("api-privacy-detail");
            detail.setOnClickListener(v -> {
                boolean show = policy.getVisibility() != View.VISIBLE;
                policy.setVisibility(show ? View.VISIBLE : View.GONE);
                manualHelpNote.setVisibility(show ? View.VISIBLE : View.GONE);
                detail.setText(show ? "بستن توضیحات" : "چه متنی ارسال می‌شود؟");
            });
            body.addView(detail);
            body.addView(policy);
            body.addView(manualHelpNote);

            // Synthetic test clarification
            TextView testNote = WalkieUi.text(
                    activity,
                    activity.getString(R.string.walkie_smart_test_note),
                    11.5f,
                    WalkieUi.color(activity, R.color.walkie_ink_muted),
                    fonts.regular
            );
            testNote.setLayoutParams(WalkieUi.lpMatchWrap());
            WalkieUi.setMargins(testNote, activity, 0f, 10f, 0f, 0f);
            body.addView(testNote);

            // Save button (background worker)
            saveBtn = WalkieUi.primaryButton(
                    activity,
                    fonts,
                    activity.getString(R.string.walkie_smart_btn_save),
                    0
            );
            saveBtn.setTag("api-save");
            saveBtn.setLayoutParams(WalkieUi.lpMatchWrap());
            WalkieUi.setMargins(saveBtn, activity, 0f, 10f, 0f, 0f);
            saveBtn.setOnClickListener(v -> onSaveClicked());


            // Test button (synthetic text only, background worker, never saves or enables)
            testBtn = WalkieUi.tonalTealButton(
                    activity,
                    fonts,
                    activity.getString(R.string.walkie_smart_btn_test),
                    0
            );
            testBtn.setTag("api-test");
            testBtn.setLayoutParams(WalkieUi.lpMatchWrap());
            WalkieUi.setMargins(testBtn, activity, 0f, 8f, 0f, 0f);
            testBtn.setOnClickListener(v -> onTestClicked());
            LinearLayout actions = new CompactUi(activity, fonts).line();
            saveBtn.setLayoutParams(WalkieUi.lpWeight(1f));
            testBtn.setLayoutParams(WalkieUi.lpWeight(1f));
            WalkieUi.setMargins(testBtn, activity, 8, 0, 0, 0);
            WalkieUi.setMargins(actions, activity, 0, 8, 0, 0);
            actions.addView(saveBtn);
            actions.addView(testBtn);
            body.addView(actions);

            // Explicit remove key & disable section
            View sep = WalkieUi.divider(activity);
            WalkieUi.setMargins(sep, activity, 0f, 12f, 0f, 10f);
            body.addView(sep);

            clearBtn = WalkieUi.dangerButton(
                    activity,
                    fonts,
                    API_BTN_CLEAR_ALL,
                    0
            );
            clearBtn.setTag("api-clear");
            clearBtn.setLayoutParams(WalkieUi.lpMatchWrap());
            clearBtn.setOnClickListener(v -> onClearClicked());
            body.addView(clearBtn);
            if (savedUrl.isEmpty() && !SmartTextPrefs.hasKey(appContext)
                    && SmartTextPrefs.model(appContext).isEmpty()) {
                clearBtn.setVisibility(View.GONE);
                sep.setVisibility(View.GONE);
            }

            scrollView.addView(body, new FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT
            ));
            outer.addView(scrollView, new FrameLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT
            ));
            backdrop.addView(outer);
            return backdrop;
        }

        private TextView fieldLabel(Context context, String text) {
            TextView tv = WalkieUi.text(
                    context,
                    text,
                    12.5f,
                    WalkieUi.color(context, R.color.walkie_ink),
                    fonts.bold
            );
            tv.setLayoutParams(WalkieUi.lpMatchWrap());
            return tv;
        }

        private EditText createTechnicalInput(Context context, TextView labelView, String hint,
                                              int inputType, int imeAction, boolean isSecretKey) {
            EditText input = new EditText(context);
            int id = View.generateViewId();
            input.setId(id);
            input.setLayoutParams(WalkieUi.lpMatchWrap());
            input.setMinimumHeight(WalkieUi.dp(context, 48f));
            input.setHint(hint);
            input.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13.5f);
            input.setTextColor(WalkieUi.color(context, R.color.walkie_ink));
            input.setHintTextColor(WalkieUi.color(context, R.color.walkie_ink_muted));
            input.setHighlightColor(WalkieUi.color(context, R.color.walkie_teal_soft));
            input.setInputType(inputType);
            input.setSingleLine(true);
            input.setMaxLines(1);
            input.setHorizontallyScrolling(true);
            input.setTextDirection(View.TEXT_DIRECTION_LTR);
            input.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
            input.setImeOptions(imeAction
                    | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                    | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
            input.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
            input.setAutofillHints((String[]) null);
            input.setBackground(createInputBackground(context));
            input.setTextCursorDrawable(createTealCursor(context));
            WalkieUi.setPadding(input, context, 12f, 10f, 12f, 10f);

            if (isSecretKey) {
                input.setSaveEnabled(false);
                input.setTransformationMethod(PasswordTransformationMethod.getInstance());
                input.setPrivateImeOptions("nm");
            }
            input.setTypeface(fonts.regular);

            if (labelView != null) {
                labelView.setLabelFor(id);
            }
            return input;
        }

        private static Drawable createInputBackground(Context context) {
            float radius = WalkieUi.dpF(context, 12f);
            StateListDrawable states = new StateListDrawable();
            states.addState(
                    new int[]{-android.R.attr.state_enabled},
                    WalkieUi.roundedBg(
                            WalkieUi.color(context, R.color.walkie_surface_warm),
                            WalkieUi.color(context, R.color.walkie_border),
                            Math.max(1, WalkieUi.dp(context, 1f)),
                            radius
                    )
            );
            states.addState(
                    new int[]{android.R.attr.state_focused},
                    WalkieUi.roundedBg(
                            WalkieUi.color(context, R.color.walkie_surface),
                            WalkieUi.color(context, R.color.walkie_teal),
                            WalkieUi.dp(context, 1.8f),
                            radius
                    )
            );
            states.addState(
                    new int[]{},
                    WalkieUi.roundedBg(
                            WalkieUi.color(context, R.color.walkie_surface),
                            WalkieUi.color(context, R.color.walkie_border_strong),
                            WalkieUi.dp(context, 1.1f),
                            radius
                    )
            );
            return states;
        }

        private static Drawable createTealCursor(Context context) {
            GradientDrawable cursor = new GradientDrawable();
            cursor.setShape(GradientDrawable.RECTANGLE);
            cursor.setColor(WalkieUi.color(context, R.color.walkie_teal_dark));
            cursor.setSize(WalkieUi.dp(context, 2f), WalkieUi.dp(context, 18f));
            return cursor;
        }

        private void updateKeyRetentionNote(Context context) {
            String currentUrl = safeTrim(urlInput.getText() != null ? urlInput.getText().toString() : "");
            if (!savedHasKey) {
                keyInput.setHint(context.getString(R.string.walkie_smart_field_key_hint));
                keyNoteView.setText(context.getString(R.string.walkie_smart_key_note_empty));
                keyNoteView.setTextColor(WalkieUi.color(context, R.color.walkie_ink_muted));
                keyNoteView.setBackground(null);
                keyNoteView.setPaddingRelative(0, 0, 0, 0);
                return;
            }
            if (endpointsMatch(savedUrl, currentUrl)) {
                keyInput.setHint(context.getString(R.string.walkie_smart_field_key_hint_saved));
                keyNoteView.setText(context.getString(R.string.walkie_smart_key_note_retained));
                keyNoteView.setTextColor(WalkieUi.color(context, R.color.walkie_teal_dark));
                keyNoteView.setBackground(null);
                keyNoteView.setPaddingRelative(0, 0, 0, 0);
            } else {
                keyInput.setHint(context.getString(R.string.walkie_smart_field_key_hint));
                keyNoteView.setText(context.getString(R.string.walkie_smart_key_note_endpoint_changed));
                keyNoteView.setTextColor(WalkieUi.color(context, R.color.walkie_amber));
                keyNoteView.setBackground(WalkieUi.roundedBg(
                        WalkieUi.color(context, R.color.walkie_amber_bg),
                        WalkieUi.color(context, R.color.walkie_amber_border),
                        Math.max(1, WalkieUi.dp(context, 1f)),
                        WalkieUi.dpF(context, 8f)
                ));
                WalkieUi.setPadding(keyNoteView, context, 8f, 5f, 8f, 5f);
            }
        }

        private void showDialogBanner(Context context, String message, int tone) {
            applyBannerStyle(context, bannerView, message, tone);
            if (scrollView != null) {
                scrollView.post(() -> {
                    if (!closed && isShowing() && scrollView != null) {
                        scrollView.smoothScrollTo(0, 0);
                    }
                });
            }
        }

        private void updateControlsEnabled() {
            boolean inputsEnabled = !mutating && !testing;
            urlInput.setEnabled(inputsEnabled);
            modelInput.setEnabled(inputsEnabled);
            keyInput.setEnabled(inputsEnabled);
            enableSwitch.setEnabled(inputsEnabled);
            enableRow.setClickable(inputsEnabled);
            // Keep Save and Clear usable while a connection test is in-flight;
            // tapping Save or Clear immediately cancels the test.
            setActionEnabled(saveBtn, !mutating);
            setActionEnabled(clearBtn, !mutating);
            setActionEnabled(testBtn, !mutating && !testing);
        }

        private void notifyStateChangedWhileOpen(String message, int tone) {
            if (callback == null) {
                return;
            }
            suppressAnchorDetach = true;
            try {
                callback.onStateChanged(message, tone);
            } finally {
                suppressAnchorDetach = false;
            }
        }

        private boolean validateInputs(MainActivity activity, String url,
                                       String rawModel, String model,
                                       String rawKey, String newKey) {
            if (!isValidHttpsUrl(url)) {
                showDialogBanner(activity, activity.getString(R.string.walkie_smart_err_url_https), TONE_ERROR);
                return false;
            }
            if (model.isEmpty() && !hasControlChars(rawModel)) {
                showDialogBanner(activity, activity.getString(R.string.walkie_smart_err_model_required), TONE_ERROR);
                return false;
            }
            if (!isValidModelInput(rawModel, model)) {
                showDialogBanner(activity, API_ERR_MODEL_INVALID, TONE_ERROR);
                return false;
            }
            if (!isValidApiKeyInput(rawKey, newKey)) {
                showDialogBanner(activity, API_ERR_KEY_INVALID, TONE_ERROR);
                return false;
            }
            return true;
        }

        private void onSaveClicked() {
            MainActivity activity = activityRef.get();
            if (closed || mutating || !isActivityAlive(activity) || !isShowing()) {
                return;
            }
            cancelActiveTest();

            String url = safeTrim(readText(urlInput));
            String rawModel = readText(modelInput);
            String rawKey = readText(keyInput);
            String model = safeTrim(rawModel);
            String newKey = safeTrim(rawKey);
            boolean wantEnable = enableSwitch.isChecked();

            if (!validateInputs(activity, url, rawModel, model, rawKey, newKey)) {
                return;
            }

            final long myGen = ++mutateGeneration;
            mutating = true;
            updateControlsEnabled();
            showDialogBanner(activity, activity.getString(R.string.walkie_smart_status_saving), TONE_INFO);

            try {
                saveWorker().execute(() -> {
                    int failureKind = 0; // 0 = ok, 1 = invalid arg, 2 = other error
                    try {
                        SmartTextPrefs.save(appContext, url, model, newKey, wantEnable);
                    } catch (IllegalArgumentException e) {
                        failureKind = 1;
                    } catch (Exception e) {
                        failureKind = 2;
                    }
                    int finalFailure = failureKind;
                    MAIN.post(() -> {
                        MainActivity act = activityRef.get();
                        if (closed || myGen != mutateGeneration || !isActivityAlive(act) || !isShowing()) {
                            return;
                        }
                        if (finalFailure == 0) {
                            mutating = false;
                            clearSensitiveInput(keyInput);
                            dismissSafely();
                            if (callback != null) {
                                callback.onStateChanged(
                                        wantEnable ? API_BANNER_SAVED_VOICE_ON : API_BANNER_SAVED_MANUAL_ONLY,
                                        TONE_SUCCESS
                                );
                            }
                            return;
                        }
                        mutating = false;
                        updateControlsEnabled();
                        String err = finalFailure == 1
                                ? act.getString(R.string.walkie_smart_err_invalid_input)
                                : act.getString(R.string.walkie_smart_err_save_failed);
                        showDialogBanner(act, err, TONE_ERROR);
                    });
                });
            } catch (RuntimeException rejected) {
                if (myGen == mutateGeneration) {
                    mutating = false;
                    if (!closed && isActivityAlive(activity) && isShowing()) {
                        updateControlsEnabled();
                        showDialogBanner(activity, activity.getString(R.string.walkie_smart_err_save_failed), TONE_ERROR);
                    }
                }
            }
        }

        private void onTestClicked() {
            MainActivity activity = activityRef.get();
            if (closed || mutating || testing || !isActivityAlive(activity) || !isShowing()) {
                return;
            }
            String url = safeTrim(readText(urlInput));
            String rawModel = readText(modelInput);
            String rawKey = readText(keyInput);
            String model = safeTrim(rawModel);
            String newKey = safeTrim(rawKey);

            if (!validateInputs(activity, url, rawModel, model, rawKey, newKey)) {
                return;
            }

            final long myGen = ++testGeneration;
            final AtomicBoolean cancelled = new AtomicBoolean(false);
            activeTestCancelled = cancelled;
            testing = true;
            updateControlsEnabled();
            showDialogBanner(activity, activity.getString(R.string.walkie_smart_status_testing), TONE_INFO);

            try {
                Future<?> future = testWorker().submit(() -> {
                    if (cancelled.get() || Thread.currentThread().isInterrupted()) {
                        return;
                    }
                    boolean ok = false;
                    boolean invalidArg = false;
                    try {
                        ok = runConnectionTest(appContext, url, model, newKey);
                    } catch (IllegalArgumentException e) {
                        invalidArg = true;
                    } catch (RuntimeException e) {
                        ok = false;
                    }
                    if (cancelled.get() || Thread.currentThread().isInterrupted()) {
                        return;
                    }
                    boolean finalOk = ok;
                    boolean finalInvalid = invalidArg;
                    MAIN.post(() -> {
                        MainActivity act = activityRef.get();
                        if (closed || cancelled.get() || myGen != testGeneration
                                || !isActivityAlive(act) || !isShowing()) {
                            return;
                        }
                        testing = false;
                        activeTestFuture = null;
                        activeTestCancelled = null;
                        updateControlsEnabled();
                        if (finalOk) {
                            showDialogBanner(act, act.getString(R.string.walkie_smart_test_ok), TONE_SUCCESS);
                        } else if (finalInvalid) {
                            showDialogBanner(act, act.getString(R.string.walkie_smart_err_invalid_input), TONE_ERROR);
                        } else {
                            showDialogBanner(act, act.getString(R.string.walkie_smart_test_fail), TONE_ERROR);
                        }
                    });
                });
                if (myGen == testGeneration && !closed && !cancelled.get()) {
                    activeTestFuture = future;
                } else if (closed || cancelled.get()) {
                    future.cancel(true);
                }
            } catch (RuntimeException rejected) {
                if (myGen == testGeneration) {
                    testing = false;
                    activeTestFuture = null;
                    activeTestCancelled = null;
                    if (!closed && isActivityAlive(activity) && isShowing()) {
                        updateControlsEnabled();
                        showDialogBanner(activity, activity.getString(R.string.walkie_smart_test_fail), TONE_ERROR);
                    }
                }
            }
        }

        private void onClearClicked() {
            MainActivity activity = activityRef.get();
            if (closed || mutating || !isActivityAlive(activity) || !isShowing()) {
                return;
            }
            cancelActiveTest();

            final long myGen = ++mutateGeneration;
            mutating = true;
            updateControlsEnabled();
            showDialogBanner(activity, activity.getString(R.string.walkie_smart_status_clearing), TONE_INFO);

            try {
                saveWorker().execute(() -> {
                    boolean failed = false;
                    try {
                        SmartTextPrefs.clear(appContext);
                    } catch (RuntimeException e) {
                        failed = true;
                    }
                    boolean finalFailed = failed;
                    MAIN.post(() -> {
                        MainActivity act = activityRef.get();
                        if (closed || myGen != mutateGeneration || !isActivityAlive(act) || !isShowing()) {
                            return;
                        }
                        mutating = false;
                        updateControlsEnabled();
                        if (finalFailed) {
                            showDialogBanner(act, act.getString(R.string.walkie_smart_err_clear_failed), TONE_ERROR);
                            return;
                        }
                        savedUrl = "";
                        savedHasKey = false;
                        urlInput.setText("");
                        modelInput.setText("");
                        clearSensitiveInput(keyInput);
                        enableSwitch.setChecked(false);
                        updateKeyRetentionNote(act);
                        showDialogBanner(act, API_BANNER_CLEARED, TONE_SUCCESS);
                        notifyStateChangedWhileOpen(API_BANNER_CLEARED, TONE_INFO);
                    });
                });
            } catch (RuntimeException rejected) {
                if (myGen == mutateGeneration) {
                    mutating = false;
                    if (!closed && isActivityAlive(activity) && isShowing()) {
                        updateControlsEnabled();
                        showDialogBanner(activity, activity.getString(R.string.walkie_smart_err_clear_failed), TONE_ERROR);
                    }
                }
            }
        }
    }
}
