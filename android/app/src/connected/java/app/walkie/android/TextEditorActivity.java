package app.walkie.android;

import android.app.Activity;
import android.app.KeyguardManager;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.graphics.Color;
import android.graphics.Insets;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.StateListDrawable;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.PersistableBundle;
import android.os.PowerManager;
import android.text.BidiFormatter;
import android.text.Editable;
import android.text.InputType;
import android.text.TextDirectionHeuristics;
import android.text.TextWatcher;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.view.inputmethod.EditorInfo;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.TextView;
import java.io.IOException;
import java.util.Locale;
import java.util.concurrent.Executor;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicLong;
import java.util.function.BooleanSupplier;

/**
 * Private Connected-only native Persian text editor and translator.
 *
 * <p>Supports two internal launch presentations sharing the same privacy, lifecycle, and revision
 * safeguards:
 * <ul>
 *   <li>Compact floating dialog ({@link R.style#Theme_Walkie_QuickEditor}) when launched explicitly
 *       from the floating mic bubble fallback with {@link #EXTRA_EDIT_MODE} set to
 *       {@code GRAMMAR}, {@code FORMAL}, or {@code TRANSLATE}.</li>
 *   <li>Full-screen manual paste editor ({@link R.style#Theme_Walkie}) when launched from Home or
 *       without a valid {@link #EXTRA_EDIT_MODE}.</li>
 * </ul>
 *
 * <p>Never reads the clipboard implicitly, never pre-fills from foreign intent extras, never
 * silently truncates oversized text, never auto-sends or auto-replaces, and always requires
 * explicit user submission followed by a secure preview and write-only Copy action.
 */
public final class TextEditorActivity extends Activity {

    static final String EXTRA_EDIT_MODE = TextEditorSelection.EXTRA_EDIT_MODE;

    static final String TAG_SOURCE = "editor-source";
    static final String TAG_PASTE = "editor-paste";
    static final String TAG_PASTE_AND_RUN = "editor-paste-and-run";
    static final String TAG_COUNTER = "editor-counter";
    static final String TAG_DESTINATION = "editor-destination";
    static final String TAG_DISCLOSURE = "editor-disclosure";
    static final String TAG_UNCONFIGURED_CARD = "editor-unconfigured";
    static final String TAG_OPEN_SETTINGS = "editor-open-settings";
    static final String TAG_MODE_GRAMMAR = "editor-mode-grammar";
    static final String TAG_MODE_FORMAL = "editor-mode-formal";
    static final String TAG_MODE_TRANSLATE = "editor-mode-translate";
    static final String TAG_SUBMIT = "editor-submit";
    static final String TAG_CANCEL = "editor-cancel";
    static final String TAG_STATUS = "editor-status";
    static final String TAG_PREVIEW_CARD = "editor-preview-card";
    static final String TAG_PREVIEW_TEXT = "editor-preview-text";
    static final String TAG_COPY = "editor-copy";
    static final String TAG_COPY_AND_CLOSE = "editor-copy-and-close";
    static final String TAG_CLOSE = "editor-close";

    private static final String STATE_MODE = "walkie_editor_mode";

    private static final int TONE_INFO = 0;
    private static final int TONE_SUCCESS = 1;
    private static final int TONE_WARNING = 2;
    private static final int TONE_ERROR = 3;

    interface EditorBackend {
        boolean configured(Context context);

        long revision();

        String edit(Context context, String input, TextEditorClient.Mode mode, BooleanSupplier active)
                throws IOException;
    }

    private static final EditorBackend DEFAULT_BACKEND = new EditorBackend() {
        @Override
        public boolean configured(Context context) {
            return TextEditorClient.configured(context);
        }

        @Override
        public long revision() {
            return TextEditorClient.revision();
        }

        @Override
        public String edit(Context context, String input, TextEditorClient.Mode mode, BooleanSupplier active)
                throws IOException {
            return TextEditorClient.edit(context, input, mode, active);
        }
    };

    static volatile EditorBackend backendOverride;
    static volatile Executor executorOverride;

    private final TouchGuard touchGuard = new TouchGuard();
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final AtomicLong activeRequestId = new AtomicLong(0L);

    private Context appContext;
    private WalkieUi.Fonts fonts;
    private ScrollView scrollView;

    private LinearLayout destinationCard;
    private TextView destinationText;
    private TextView disclosureText;
    private LinearLayout unconfiguredCard;
    private TextView statusBanner;

    private EditText sourceInput;
    private LinearLayout pasteAndRunButton;
    private TextView pasteAndRunButtonLabel;
    private LinearLayout pasteButton;
    private TextView counterView;

    private LinearLayout grammarOptionCard;
    private FrameLayout grammarRadioHost;
    private LinearLayout formalOptionCard;
    private FrameLayout formalRadioHost;
    private LinearLayout translateOptionCard;
    private FrameLayout translateRadioHost;
    private TextView translateTitleView;
    private TextView translateDescView;

    private LinearLayout submitButton;
    private TextView submitButtonLabel;
    private ProgressBar submitSpinner;
    private View cancelButton;

    private LinearLayout previewCard;
    private TextView previewModePill;
    private TextView previewTextView;
    private LinearLayout copyButton;
    private LinearLayout copyAndCloseButton;

    private int insetLeft = 0;
    private int insetTop = 0;
    private int insetRight = 0;
    private int insetBottom = 0;

    private boolean popupMode = false;
    private TextEditorClient.Mode selectedMode = TextEditorClient.Mode.GRAMMAR;
    private boolean loading = false;
    private TextEditorClient.Mode loadingMode = null;
    private String previewText = null;
    private TextEditorClient.Mode previewMode = null;
    private String previewTranslationLabel = null;
    private boolean showingOverLimitBanner = false;

    private volatile boolean lifecycleActive = false;
    private volatile boolean resumed = false;
    private volatile long seenRevision = 0L;
    private volatile String seenTranslationLabel = "";
    private AtomicBoolean currentCancelFlag;
    private Future<?> currentFuture;
    private ExecutorService ownedExecutor;

    @Override
    public boolean dispatchTouchEvent(MotionEvent event) {
        return touchGuard.dispatch(event, super::dispatchTouchEvent);
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        TextEditorClient.Mode requestedPopupMode = TextEditorSelection.parsePopupMode(getIntent());
        popupMode = (requestedPopupMode != null);
        setTheme(popupMode ? R.style.Theme_Walkie_QuickEditor : R.style.Theme_Walkie);

        super.onCreate(savedInstanceState);
        setResult(RESULT_CANCELED);

        Context app = getApplicationContext();
        appContext = app != null ? app : this;
        fonts = WalkieUi.Fonts.load(this);

        selectedMode = resolveInitialMode(savedInstanceState, requestedPopupMode);

        if (popupMode) {
            configurePopupWindow();
        } else {
            configureManualWindow();
        }

        seenRevision = backend().revision();
        seenTranslationLabel = currentTranslationTargetLabel();
        lifecycleActive = true;
        resumed = false;

        if (popupMode) {
            buildPopupDialogView();
            applyPopupWindowLayout();
        } else {
            buildManualContentView();
        }

        refreshConfigurationViews();
        refreshModeViews();
        refreshSourceMeta();
        refreshPreviewViews();
        refreshActionButtons();
    }

    @Override
    protected void onStart() {
        super.onStart();
        lifecycleActive = true;
    }

    @Override
    protected void onResume() {
        super.onResume();
        lifecycleActive = true;
        resumed = true;
        syncRevisionAndConfig();
    }

    @Override
    protected void onPause() {
        resumed = false;
        cancelInFlightRequest(false);
        super.onPause();
    }

    @Override
    protected void onStop() {
        resumed = false;
        lifecycleActive = false;
        cancelInFlightRequest(false);
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        resumed = false;
        lifecycleActive = false;
        cancelInFlightRequest(false);
        mainHandler.removeCallbacksAndMessages(null);
        shutdownOwnedExecutor();
        super.onDestroy();
    }

    @Override
    public void finish() {
        resumed = false;
        cancelInFlightRequest(false);
        super.finish();
    }

    @Override
    protected void onSaveInstanceState(Bundle outState) {
        super.onSaveInstanceState(outState);
        outState.putString(STATE_MODE, selectedMode.name());
    }

    private EditorBackend backend() {
        EditorBackend override = backendOverride;
        return override != null ? override : DEFAULT_BACKEND;
    }

    private static TextEditorClient.Mode resolveInitialMode(
            Bundle savedInstanceState,
            TextEditorClient.Mode requestedPopupMode
    ) {
        if (savedInstanceState != null) {
            TextEditorClient.Mode restored =
                    TextEditorSelection.parseModeName(savedInstanceState.getString(STATE_MODE));
            if (restored != null) {
                return restored;
            }
        }
        return requestedPopupMode != null ? requestedPopupMode : TextEditorClient.Mode.GRAMMAR;
    }

    private String currentTranslationTargetLabel() {
        String label = null;
        try {
            var language = SmartTextPrefs.translationLanguage(appContext);
            if (language != null) {
                label = TextEditorSelection.safeTrim(language.label);
            }
        } catch (RuntimeException ignored) {
            label = null;
        }
        return (label != null && !label.isEmpty())
                ? label
                : getString(R.string.walkie_editor_translate_target_fallback);
    }

    // -------------------------------------------------------------------------
    // Window Configuration (Compact Floating Popup vs Full-Screen Manual)
    // -------------------------------------------------------------------------

    private void configurePopupWindow() {
        setActivityTranslucentSafe(true);
        setFinishOnTouchOutside(true);
        Window window = getWindow();
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        window.addFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND);
        window.setDimAmount(0.46f);
        window.setBackgroundDrawable(new ColorDrawable(Color.TRANSPARENT));
        window.setGravity(Gravity.CENTER);
        window.setSoftInputMode(
                WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
                        | WindowManager.LayoutParams.SOFT_INPUT_STATE_HIDDEN
        );
    }

    private void applyPopupWindowLayout() {
        Window window = getWindow();
        if (window == null) {
            return;
        }
        int screenWidth = getResources().getDisplayMetrics().widthPixels;
        int maxCardWidth = WalkieUi.dp(this, 400f);
        int horizontalMargin = WalkieUi.dp(this, 24f);
        int available = screenWidth - horizontalMargin;
        int dialogWidth = available > 0
                ? Math.min(maxCardWidth, available)
                : ViewGroup.LayoutParams.MATCH_PARENT;
        window.setLayout(dialogWidth, ViewGroup.LayoutParams.WRAP_CONTENT);
        window.setGravity(Gravity.CENTER);
    }

    @SuppressWarnings("deprecation")
    private void configureManualWindow() {
        setActivityTranslucentSafe(false);
        Window window = getWindow();
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE);
        window.setBackgroundDrawable(new ColorDrawable(WalkieUi.color(this, R.color.walkie_bg)));
        window.setDecorFitsSystemWindows(false);
        window.setSoftInputMode(
                WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
                        | WindowManager.LayoutParams.SOFT_INPUT_STATE_HIDDEN
        );
        if (Build.VERSION.SDK_INT < 35) {
            window.setStatusBarColor(Color.TRANSPARENT);
            window.setNavigationBarColor(Color.TRANSPARENT);
        }
    }

    private void setActivityTranslucentSafe(boolean translucent) {
        try {
            setTranslucent(translucent);
        } catch (RuntimeException ignored) {
            // Manifest launch theme + window flags handle translucency when host client is stubbed.
        }
    }

    private void applyLightSystemBars() {
        WindowInsetsController controller = getWindow().getInsetsController();
        if (controller != null) {
            int lightMask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                    | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
            controller.setSystemBarsAppearance(lightMask, lightMask);
        }
    }

    // -------------------------------------------------------------------------
    // Compact Floating Popup Dialog UI (Bubble Fallback with walkie.edit_mode)
    // -------------------------------------------------------------------------

    private void buildPopupDialogView() {
        FrameLayout dialogFrame = new FrameLayout(this);
        dialogFrame.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        dialogFrame.setBackgroundColor(Color.TRANSPARENT);
        dialogFrame.setClipChildren(false);
        dialogFrame.setClipToPadding(false);
        WalkieUi.setPadding(dialogFrame, this, 0f, 8f, 0f, 8f);

        FrameLayout cardContainer = new FrameLayout(this);
        cardContainer.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        cardContainer.setBackground(WalkieUi.roundedBg(
                WalkieUi.color(this, R.color.walkie_surface),
                WalkieUi.color(this, R.color.walkie_border),
                Math.max(1, WalkieUi.dp(this, 1f)),
                WalkieUi.dpF(this, 20f)
        ));
        cardContainer.setElevation(WalkieUi.dpF(this, 8f));
        cardContainer.setClipToOutline(true);

        scrollView = new ScrollView(this);
        scrollView.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        scrollView.setFillViewport(false);
        scrollView.setOverScrollMode(View.OVER_SCROLL_IF_CONTENT_SCROLLS);
        scrollView.setVerticalScrollBarEnabled(true);

        LinearLayout cardBody = new LinearLayout(this);
        cardBody.setOrientation(LinearLayout.VERTICAL);
        cardBody.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        WalkieUi.setPadding(cardBody, this, 14f, 12f, 14f, 14f);

        cardBody.addView(buildPopupHeader());

        View headerDivider = WalkieUi.divider(this);
        WalkieUi.setMargins(headerDivider, this, 0f, 8f, 0f, 0f);
        cardBody.addView(headerDivider);

        cardBody.addView(buildDestinationCard(true));
        cardBody.addView(buildUnconfiguredCard(R.string.walkie_editor_popup_unconfigured_body));
        cardBody.addView(buildStatusBanner());
        cardBody.addView(buildPopupModeRow());
        cardBody.addView(buildSourceCard(true));
        cardBody.addView(buildSubmitRow(true));
        cardBody.addView(buildPreviewCard(true));

        scrollView.addView(cardBody, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
        ));
        cardContainer.addView(scrollView, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
        ));
        dialogFrame.addView(cardContainer, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
        ));

        setContentView(dialogFrame);
    }

    private View buildPopupHeader() {
        LinearLayout bar = new LinearLayout(this);
        bar.setOrientation(LinearLayout.HORIZONTAL);
        bar.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        bar.setLayoutParams(WalkieUi.lpMatchWrap());

        ImageView logo = new ImageView(this);
        int logoPx = WalkieUi.dp(this, 28f);
        LinearLayout.LayoutParams logoLp = new LinearLayout.LayoutParams(logoPx, logoPx);
        logoLp.setMarginEnd(WalkieUi.dp(this, 8f));
        logo.setLayoutParams(logoLp);
        logo.setImageResource(R.drawable.ic_walkie);
        logo.setContentDescription(getString(R.string.walkie_ui_cd_logo));
        bar.addView(logo);

        WalkieUi.RtlWrapLayout titleRow = new WalkieUi.RtlWrapLayout(
                this,
                WalkieUi.dp(this, 6f),
                WalkieUi.dp(this, 4f)
        );
        titleRow.setLayoutParams(WalkieUi.lpWeight(1f));

        TextView title = WalkieUi.text(
                this,
                getString(R.string.walkie_editor_popup_title),
                15f,
                WalkieUi.color(this, R.color.walkie_ink),
                fonts.bold
        );
        titleRow.addView(title);

        titleRow.addView(WalkieUi.pill(
                this,
                fonts,
                getString(R.string.walkie_editor_badge_popup),
                WalkieUi.color(this, R.color.walkie_teal_soft),
                WalkieUi.color(this, R.color.walkie_teal_dark),
                WalkieUi.color(this, R.color.walkie_teal_border)
        ));
        bar.addView(titleRow);

        TextView closeBtn = WalkieUi.textLinkButton(
                this,
                fonts,
                getString(R.string.walkie_editor_close),
                WalkieUi.color(this, R.color.walkie_ink_secondary)
        );
        closeBtn.setTag(TAG_CLOSE);
        closeBtn.setOnClickListener(v -> {
            setResult(RESULT_CANCELED);
            finish();
        });
        bar.addView(closeBtn);
        return bar;
    }

    private View buildPopupModeRow() {
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        row.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(row, this, 0f, 10f, 0f, 0f);

        grammarOptionCard = buildPopupModeChip(
                TAG_MODE_GRAMMAR,
                getString(R.string.walkie_editor_mode_grammar_title),
                () -> selectMode(TextEditorClient.Mode.GRAMMAR)
        );
        LinearLayout.LayoutParams grammarLp = WalkieUi.lpWeight(1f);
        grammarLp.setMarginEnd(WalkieUi.dp(this, 6f));
        grammarOptionCard.setLayoutParams(grammarLp);
        row.addView(grammarOptionCard);

        formalOptionCard = buildPopupModeChip(
                TAG_MODE_FORMAL,
                getString(R.string.walkie_editor_mode_formal_title),
                () -> selectMode(TextEditorClient.Mode.FORMAL)
        );
        LinearLayout.LayoutParams formalLp = WalkieUi.lpWeight(1f);
        formalLp.setMarginEnd(WalkieUi.dp(this, 6f));
        formalOptionCard.setLayoutParams(formalLp);
        row.addView(formalOptionCard);

        translateOptionCard = buildPopupModeChip(
                TAG_MODE_TRANSLATE,
                getString(R.string.walkie_editor_mode_translate_title, currentTranslationTargetLabel()),
                () -> selectMode(TextEditorClient.Mode.TRANSLATE)
        );
        translateOptionCard.setLayoutParams(WalkieUi.lpWeight(1f));
        translateTitleView = findFirstTextView(translateOptionCard);
        row.addView(translateOptionCard);
        return row;
    }

    private LinearLayout buildPopupModeChip(String tag, String title, Runnable onSelect) {
        LinearLayout chip = new LinearLayout(this);
        chip.setOrientation(LinearLayout.VERTICAL);
        chip.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        chip.setGravity(Gravity.CENTER);
        chip.setClickable(true);
        chip.setFocusable(true);
        chip.setMinimumHeight(WalkieUi.dp(this, 48f));
        chip.setTag(tag);
        WalkieUi.setPadding(chip, this, 6f, 8f, 6f, 8f);
        chip.setOnClickListener(v -> onSelect.run());

        TextView titleView = WalkieUi.text(
                this,
                title,
                12.5f,
                WalkieUi.color(this, R.color.walkie_ink),
                fonts.bold
        );
        titleView.setGravity(Gravity.CENTER);
        titleView.setMaxLines(2);
        titleView.setLayoutParams(WalkieUi.lpMatchWrap());
        chip.addView(titleView);
        return chip;
    }

    // -------------------------------------------------------------------------
    // Full-Screen Manual Editor UI (Home Launch)
    // -------------------------------------------------------------------------

    private void buildManualContentView() {
        FrameLayout root = new FrameLayout(this);
        root.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        root.setBackgroundColor(WalkieUi.color(this, R.color.walkie_bg));

        scrollView = new ScrollView(this);
        scrollView.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        scrollView.setFillViewport(true);
        scrollView.setClipToPadding(false);
        scrollView.setOverScrollMode(View.OVER_SCROLL_IF_CONTENT_SCROLLS);
        scrollView.setVerticalScrollBarEnabled(false);

        FrameLayout centerFrame = new FrameLayout(this);
        centerFrame.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);

        LinearLayout contentHost = new LinearLayout(this);
        contentHost.setOrientation(LinearLayout.VERTICAL);
        contentHost.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);

        int maxWidthPx = WalkieUi.dp(this, 480f);
        FrameLayout.LayoutParams hostLp = new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.CENTER_HORIZONTAL
        );
        int screenWidthPx = getResources().getDisplayMetrics().widthPixels;
        if (screenWidthPx > maxWidthPx) {
            hostLp.width = maxWidthPx;
        }
        contentHost.setLayoutParams(hostLp);

        contentHost.addView(buildManualTopBar());
        contentHost.addView(buildDestinationCard(false));
        contentHost.addView(buildUnconfiguredCard(R.string.walkie_editor_unconfigured_body));
        contentHost.addView(buildStatusBanner());
        contentHost.addView(buildSourceCard(false));
        contentHost.addView(buildManualModeCard());
        contentHost.addView(buildSubmitRow(false));
        contentHost.addView(buildPreviewCard(false));

        centerFrame.addView(contentHost);
        scrollView.addView(centerFrame, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
        ));
        root.addView(scrollView, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
        ));

        root.setOnApplyWindowInsetsListener((v, insets) -> {
            Insets bars = insets.getInsets(
                    WindowInsets.Type.systemBars()
                            | WindowInsets.Type.displayCutout()
                            | WindowInsets.Type.ime()
            );
            if (bars.left != insetLeft || bars.top != insetTop
                    || bars.right != insetRight || bars.bottom != insetBottom) {
                insetLeft = bars.left;
                insetTop = bars.top;
                insetRight = bars.right;
                insetBottom = bars.bottom;
                applyManualScrollPadding();
            }
            return insets;
        });

        setContentView(root);
        applyLightSystemBars();
        applyManualScrollPadding();
        root.requestApplyInsets();
    }

    private void applyManualScrollPadding() {
        if (scrollView == null || popupMode) {
            return;
        }
        int baseH = WalkieUi.dp(this, 14f);
        int baseTop = WalkieUi.dp(this, 10f);
        int baseBottom = WalkieUi.dp(this, 22f);
        scrollView.setPadding(
                baseH + insetLeft,
                baseTop + insetTop,
                baseH + insetRight,
                baseBottom + insetBottom
        );
    }

    private View buildManualTopBar() {
        LinearLayout bar = new LinearLayout(this);
        bar.setOrientation(LinearLayout.HORIZONTAL);
        bar.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        bar.setLayoutParams(WalkieUi.lpMatchWrap());

        ImageView logo = new ImageView(this);
        int logoPx = WalkieUi.dp(this, 34f);
        LinearLayout.LayoutParams logoLp = new LinearLayout.LayoutParams(logoPx, logoPx);
        logoLp.setMarginEnd(WalkieUi.dp(this, 10f));
        logo.setLayoutParams(logoLp);
        logo.setImageResource(R.drawable.ic_walkie);
        logo.setContentDescription(getString(R.string.walkie_ui_cd_logo));
        bar.addView(logo);

        LinearLayout titleCol = new LinearLayout(this);
        titleCol.setOrientation(LinearLayout.VERTICAL);
        titleCol.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        titleCol.setLayoutParams(WalkieUi.lpWeight(1f));

        WalkieUi.RtlWrapLayout titleRow = new WalkieUi.RtlWrapLayout(
                this,
                WalkieUi.dp(this, 6f),
                WalkieUi.dp(this, 4f)
        );
        titleRow.setLayoutParams(WalkieUi.lpMatchWrap());

        TextView title = WalkieUi.text(
                this,
                getString(R.string.walkie_editor_title),
                16.5f,
                WalkieUi.color(this, R.color.walkie_ink),
                fonts.bold
        );
        titleRow.addView(title);

        titleRow.addView(WalkieUi.pill(
                this,
                fonts,
                getString(R.string.walkie_editor_badge_manual),
                WalkieUi.color(this, R.color.walkie_surface_warm),
                WalkieUi.color(this, R.color.walkie_ink_secondary),
                WalkieUi.color(this, R.color.walkie_border)
        ));
        titleCol.addView(titleRow);

        TextView subtitle = WalkieUi.text(
                this,
                getString(R.string.walkie_editor_subtitle),
                11.5f,
                WalkieUi.color(this, R.color.walkie_ink_muted),
                fonts.regular
        );
        subtitle.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(subtitle, this, 0f, 2f, 0f, 0f);
        titleCol.addView(subtitle);
        bar.addView(titleCol);

        TextView closeBtn = WalkieUi.textLinkButton(
                this,
                fonts,
                getString(R.string.walkie_editor_close),
                WalkieUi.color(this, R.color.walkie_ink_secondary)
        );
        closeBtn.setTag(TAG_CLOSE);
        closeBtn.setOnClickListener(v -> {
            setResult(RESULT_CANCELED);
            finish();
        });
        bar.addView(closeBtn);
        return bar;
    }

    private View buildManualModeCard() {
        LinearLayout card = WalkieUi.card(
                this,
                WalkieUi.color(this, R.color.walkie_surface),
                WalkieUi.color(this, R.color.walkie_border),
                1.1f,
                18f,
                14f,
                12f
        );
        card.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(card, this, 0f, 10f, 0f, 0f);

        TextView label = WalkieUi.text(
                this,
                getString(R.string.walkie_editor_mode_label),
                13.5f,
                WalkieUi.color(this, R.color.walkie_ink),
                fonts.bold
        );
        label.setLayoutParams(WalkieUi.lpMatchWrap());
        card.addView(label);

        String targetLabel = currentTranslationTargetLabel();

        grammarRadioHost = new FrameLayout(this);
        grammarOptionCard = buildManualModeOption(
                TAG_MODE_GRAMMAR,
                getString(R.string.walkie_editor_mode_grammar_title),
                getString(R.string.walkie_editor_mode_grammar_desc),
                grammarRadioHost,
                () -> selectMode(TextEditorClient.Mode.GRAMMAR)
        );
        grammarOptionCard.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(grammarOptionCard, this, 0f, 8f, 0f, 0f);
        card.addView(grammarOptionCard);

        formalRadioHost = new FrameLayout(this);
        formalOptionCard = buildManualModeOption(
                TAG_MODE_FORMAL,
                getString(R.string.walkie_editor_mode_formal_title),
                getString(R.string.walkie_editor_mode_formal_desc),
                formalRadioHost,
                () -> selectMode(TextEditorClient.Mode.FORMAL)
        );
        formalOptionCard.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(formalOptionCard, this, 0f, 8f, 0f, 0f);
        card.addView(formalOptionCard);

        translateRadioHost = new FrameLayout(this);
        translateOptionCard = buildManualModeOption(
                TAG_MODE_TRANSLATE,
                getString(R.string.walkie_editor_mode_translate_title, targetLabel),
                getString(R.string.walkie_editor_mode_translate_desc, targetLabel),
                translateRadioHost,
                () -> selectMode(TextEditorClient.Mode.TRANSLATE)
        );
        translateOptionCard.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(translateOptionCard, this, 0f, 8f, 0f, 0f);
        card.addView(translateOptionCard);

        return card;
    }

    private LinearLayout buildManualModeOption(
            String tag,
            String title,
            String desc,
            FrameLayout radioHost,
            Runnable onSelect
    ) {
        LinearLayout option = new LinearLayout(this);
        option.setOrientation(LinearLayout.VERTICAL);
        option.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        option.setClickable(true);
        option.setFocusable(true);
        option.setMinimumHeight(WalkieUi.dp(this, 60f));
        option.setTag(tag);
        WalkieUi.setPadding(option, this, 12f, 9f, 12f, 9f);
        option.setOnClickListener(v -> onSelect.run());

        LinearLayout top = new LinearLayout(this);
        top.setOrientation(LinearLayout.HORIZONTAL);
        top.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        top.setGravity(Gravity.CENTER_VERTICAL);
        top.setLayoutParams(WalkieUi.lpMatchWrap());

        TextView titleView = WalkieUi.text(
                this,
                title,
                13.5f,
                WalkieUi.color(this, R.color.walkie_ink),
                fonts.bold
        );
        titleView.setLayoutParams(WalkieUi.lpWeight(1f));
        top.addView(titleView);

        radioHost.setLayoutParams(WalkieUi.lpWrap());
        WalkieUi.setMargins(radioHost, this, 6f, 0f, 0f, 0f);
        top.addView(radioHost);
        option.addView(top);

        TextView descView = WalkieUi.text(
                this,
                desc,
                11.5f,
                WalkieUi.color(this, R.color.walkie_ink_secondary),
                fonts.regular
        );
        descView.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(descView, this, 0f, 3f, 0f, 0f);
        option.addView(descView);

        if (TAG_MODE_TRANSLATE.equals(tag)) {
            translateTitleView = titleView;
            translateDescView = descView;
        }
        return option;
    }

    // -------------------------------------------------------------------------
    // Shared UI Components (Destination, Source Paste Box, Submit, Preview)
    // -------------------------------------------------------------------------

    private View buildDestinationCard(boolean compact) {
        destinationCard = new LinearLayout(this);
        destinationCard.setOrientation(LinearLayout.HORIZONTAL);
        destinationCard.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        destinationCard.setGravity(Gravity.TOP);
        destinationCard.setLayoutParams(WalkieUi.lpMatchWrap());
        destinationCard.setBackground(WalkieUi.roundedBg(
                WalkieUi.color(this, R.color.walkie_surface_warm),
                WalkieUi.color(this, R.color.walkie_border),
                Math.max(1, WalkieUi.dp(this, 1f)),
                WalkieUi.dpF(this, compact ? 12f : 14f)
        ));
        WalkieUi.setPadding(destinationCard, this, compact ? 10f : 11f, compact ? 8f : 9f,
                compact ? 10f : 11f, compact ? 8f : 9f);
        WalkieUi.setMargins(destinationCard, this, 0f, 10f, 0f, 0f);

        ImageView shield = new ImageView(this);
        int iconPx = WalkieUi.dp(this, compact ? 16f : 17f);
        LinearLayout.LayoutParams iconLp = new LinearLayout.LayoutParams(iconPx, iconPx);
        iconLp.topMargin = WalkieUi.dp(this, 2f);
        iconLp.setMarginEnd(WalkieUi.dp(this, compact ? 7f : 8f));
        shield.setLayoutParams(iconLp);
        shield.setImageResource(R.drawable.ic_walkie_shield);
        shield.setColorFilter(WalkieUi.color(this, R.color.walkie_teal_dark));
        shield.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        destinationCard.addView(shield);

        LinearLayout textCol = new LinearLayout(this);
        textCol.setOrientation(LinearLayout.VERTICAL);
        textCol.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        textCol.setLayoutParams(WalkieUi.lpWeight(1f));

        destinationText = WalkieUi.text(
                this,
                "",
                compact ? 12f : 12.5f,
                WalkieUi.color(this, R.color.walkie_ink),
                fonts.bold
        );
        destinationText.setTag(TAG_DESTINATION);
        destinationText.setLayoutParams(WalkieUi.lpMatchWrap());
        textCol.addView(destinationText);

        disclosureText = WalkieUi.text(
                this,
                getString(compact
                        ? R.string.walkie_editor_popup_consent_note
                        : R.string.walkie_editor_dest_consent_note),
                11.5f,
                WalkieUi.color(this, R.color.walkie_ink_secondary),
                fonts.regular
        );
        disclosureText.setTag(TAG_DISCLOSURE);
        disclosureText.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(disclosureText, this, 0f, 2f, 0f, 0f);
        textCol.addView(disclosureText);

        destinationCard.addView(textCol);
        return destinationCard;
    }

    private View buildSourceCard(boolean compact) {
        LinearLayout card = compact
                ? WalkieUi.card(
                        this,
                        WalkieUi.color(this, R.color.walkie_bg),
                        WalkieUi.color(this, R.color.walkie_border),
                        1.0f,
                        14f,
                        11f,
                        9f
                )
                : WalkieUi.card(
                        this,
                        WalkieUi.color(this, R.color.walkie_surface),
                        WalkieUi.color(this, R.color.walkie_border),
                        1.1f,
                        18f,
                        14f,
                        12f
                );
        if (compact) {
            card.setElevation(0f);
        }
        card.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(card, this, 0f, 10f, 0f, 0f);

        LinearLayout headerRow = new LinearLayout(this);
        headerRow.setOrientation(LinearLayout.HORIZONTAL);
        headerRow.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        headerRow.setGravity(Gravity.CENTER_VERTICAL);
        headerRow.setLayoutParams(WalkieUi.lpMatchWrap());

        TextView label = WalkieUi.text(
                this,
                getString(compact
                        ? R.string.walkie_editor_popup_source_label
                        : R.string.walkie_editor_source_label),
                compact ? 12.5f : 13.5f,
                WalkieUi.color(this, R.color.walkie_ink),
                fonts.bold
        );
        label.setLayoutParams(WalkieUi.lpWeight(1f));
        headerRow.addView(label);

        counterView = WalkieUi.text(
                this,
                "",
                compact ? 11f : 11.5f,
                WalkieUi.color(this, R.color.walkie_ink_muted),
                fonts.medium
        );
        counterView.setTag(TAG_COUNTER);
        counterView.setTextDirection(View.TEXT_DIRECTION_LTR);
        LinearLayout.LayoutParams counterLp = WalkieUi.lpWrap();
        counterLp.setMarginStart(WalkieUi.dp(this, 8f));
        counterView.setLayoutParams(counterLp);
        headerRow.addView(counterView);
        card.addView(headerRow);

        WalkieUi.RtlWrapLayout quickActionsRow = new WalkieUi.RtlWrapLayout(
                this,
                WalkieUi.dp(this, 8f),
                WalkieUi.dp(this, 6f)
        );
        quickActionsRow.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(quickActionsRow, this, 0f, compact ? 7f : 8f, 0f, 0f);

        pasteAndRunButton = WalkieUi.tonalTealButton(
                this,
                fonts,
                formatPasteAndRunLabel(selectedMode),
                R.drawable.ic_walkie_clipboard
        );
        pasteAndRunButton.setTag(TAG_PASTE_AND_RUN);
        pasteAndRunButton.setMinimumHeight(WalkieUi.dp(this, compact ? 40f : 44f));
        WalkieUi.setPadding(pasteAndRunButton, this, 12f, 7f, 12f, 7f);
        pasteAndRunButtonLabel = findFirstTextView(pasteAndRunButton);
        if (pasteAndRunButtonLabel != null) {
            pasteAndRunButtonLabel.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f);
            pasteAndRunButtonLabel.setMaxLines(2);
        }
        pasteAndRunButton.setLayoutParams(WalkieUi.lpWrap());
        pasteAndRunButton.setOnClickListener(v -> onPasteAndRunClicked());
        quickActionsRow.addView(pasteAndRunButton);

        pasteButton = WalkieUi.secondaryButton(
                this,
                fonts,
                getString(R.string.walkie_editor_btn_paste),
                0
        );
        pasteButton.setTag(TAG_PASTE);
        pasteButton.setMinimumHeight(WalkieUi.dp(this, compact ? 40f : 44f));
        WalkieUi.setPadding(pasteButton, this, 12f, 7f, 12f, 7f);
        TextView pasteLabel = findFirstTextView(pasteButton);
        if (pasteLabel != null) {
            pasteLabel.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f);
            pasteLabel.setMaxLines(2);
        }
        pasteButton.setLayoutParams(WalkieUi.lpWrap());
        pasteButton.setOnClickListener(v -> onPasteClicked());
        quickActionsRow.addView(pasteButton);
        card.addView(quickActionsRow);

        sourceInput = new EditText(this);
        int sourceId = View.generateViewId();
        sourceInput.setId(sourceId);
        sourceInput.setTag(TAG_SOURCE);
        sourceInput.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(sourceInput, this, 0f, 8f, 0f, 0f);
        sourceInput.setMinimumHeight(WalkieUi.dp(this, compact ? 84f : 108f));
        sourceInput.setMinLines(compact ? 3 : 4);
        sourceInput.setMaxLines(compact ? 6 : 8);
        sourceInput.setVerticalScrollBarEnabled(true);
        enableNestedVerticalScroll(sourceInput);
        sourceInput.setTextSize(TypedValue.COMPLEX_UNIT_SP, compact ? 14f : 14.5f);
        sourceInput.setTextColor(WalkieUi.color(this, R.color.walkie_ink));
        sourceInput.setHintTextColor(WalkieUi.color(this, R.color.walkie_ink_muted));
        sourceInput.setHighlightColor(WalkieUi.color(this, R.color.walkie_teal_soft));
        sourceInput.setTypeface(fonts.regular);
        sourceInput.setLineSpacing(WalkieUi.dpF(this, 3f), 1.15f);
        sourceInput.setTextDirection(View.TEXT_DIRECTION_FIRST_STRONG_RTL);
        sourceInput.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        sourceInput.setGravity(Gravity.TOP | Gravity.START);
        sourceInput.setInputType(
                InputType.TYPE_CLASS_TEXT
                        | InputType.TYPE_TEXT_FLAG_MULTI_LINE
                        | InputType.TYPE_TEXT_FLAG_CAP_SENTENCES
        );
        sourceInput.setImeOptions(
                EditorInfo.IME_FLAG_NO_EXTRACT_UI
                        | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
        );
        hardenSensitiveTextView(sourceInput);
        sourceInput.setHint(getString(compact
                ? R.string.walkie_editor_source_hint_popup
                : R.string.walkie_editor_source_hint_manual));
        sourceInput.setBackground(createInputBackground());
        sourceInput.setTextCursorDrawable(createTealCursor());
        WalkieUi.setPadding(sourceInput, this, 12f, 10f, 12f, 10f);
        label.setLabelFor(sourceId);

        sourceInput.addTextChangedListener(new TextWatcher() {
            @Override
            public void beforeTextChanged(CharSequence s, int start, int count, int after) {
            }

            @Override
            public void onTextChanged(CharSequence s, int start, int before, int count) {
            }

            @Override
            public void afterTextChanged(Editable s) {
                if (loading) {
                    cancelInFlightRequest(false);
                }
                if (previewText != null) {
                    clearPreview();
                }
                refreshSourceMeta();
                int len = s != null ? s.length() : 0;
                if (len > PolishClient.MAX_INPUT_CHARS) {
                    showBanner(
                            getString(R.string.walkie_editor_err_too_long, PolishClient.MAX_INPUT_CHARS),
                            TONE_ERROR
                    );
                    showingOverLimitBanner = true;
                } else if (showingOverLimitBanner) {
                    hideBanner();
                }
                refreshActionButtons();
            }
        });

        card.addView(sourceInput);
        return card;
    }

    private View buildSubmitRow(boolean compact) {
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(row, this, 0f, compact ? 10f : 12f, 0f, 0f);

        submitButton = WalkieUi.primaryButton(
                this,
                fonts,
                getString(R.string.walkie_editor_btn_submit),
                0
        );
        submitButton.setTag(TAG_SUBMIT);
        submitButton.setLayoutParams(WalkieUi.lpWeight(1f));
        submitButtonLabel = findFirstTextView(submitButton);

        submitSpinner = new ProgressBar(this, null, android.R.attr.progressBarStyleSmall);
        int spinnerPx = WalkieUi.dp(this, 18f);
        LinearLayout.LayoutParams spinLp = new LinearLayout.LayoutParams(spinnerPx, spinnerPx);
        spinLp.setMarginEnd(WalkieUi.dp(this, 8f));
        submitSpinner.setLayoutParams(spinLp);
        submitSpinner.setIndeterminate(true);
        submitSpinner.setVisibility(View.GONE);
        submitButton.addView(submitSpinner, 0);

        submitButton.setOnClickListener(v -> startEditRequest(selectedMode));
        row.addView(submitButton);

        LinearLayout cancelBtn = WalkieUi.secondaryButton(
                this,
                fonts,
                getString(R.string.walkie_editor_btn_cancel),
                0
        );
        cancelBtn.setTag(TAG_CANCEL);
        LinearLayout.LayoutParams cancelLp = WalkieUi.lpWrap();
        cancelLp.setMarginStart(WalkieUi.dp(this, 8f));
        cancelBtn.setLayoutParams(cancelLp);
        cancelBtn.setVisibility(View.GONE);
        cancelBtn.setOnClickListener(v -> cancelInFlightRequest(true));
        cancelButton = cancelBtn;
        row.addView(cancelBtn);
        return row;
    }

    private View buildUnconfiguredCard(int bodyResId) {
        unconfiguredCard = WalkieUi.card(
                this,
                WalkieUi.color(this, R.color.walkie_amber_bg),
                WalkieUi.color(this, R.color.walkie_amber_border),
                1.1f,
                16f,
                13f,
                11f
        );
        unconfiguredCard.setElevation(0f);
        unconfiguredCard.setTag(TAG_UNCONFIGURED_CARD);
        unconfiguredCard.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(unconfiguredCard, this, 0f, 10f, 0f, 0f);

        TextView title = WalkieUi.text(
                this,
                getString(R.string.walkie_editor_unconfigured_title),
                13.5f,
                WalkieUi.color(this, R.color.walkie_amber),
                fonts.bold
        );
        title.setLayoutParams(WalkieUi.lpMatchWrap());
        unconfiguredCard.addView(title);

        TextView body = WalkieUi.text(
                this,
                getString(bodyResId),
                12f,
                WalkieUi.color(this, R.color.walkie_ink_secondary),
                fonts.regular
        );
        body.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(body, this, 0f, 3f, 0f, 0f);
        unconfiguredCard.addView(body);

        LinearLayout openSettingsBtn = WalkieUi.secondaryButton(
                this,
                fonts,
                getString(R.string.walkie_editor_btn_open_settings),
                0
        );
        openSettingsBtn.setTag(TAG_OPEN_SETTINGS);
        openSettingsBtn.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(openSettingsBtn, this, 0f, 9f, 0f, 0f);
        openSettingsBtn.setOnClickListener(v -> openWalkieSettings());
        unconfiguredCard.addView(openSettingsBtn);
        return unconfiguredCard;
    }

    private View buildStatusBanner() {
        statusBanner = WalkieUi.text(
                this,
                "",
                12.5f,
                WalkieUi.color(this, R.color.walkie_teal_dark),
                fonts.medium
        );
        statusBanner.setTag(TAG_STATUS);
        WalkieUi.setPadding(statusBanner, this, 12f, 9f, 12f, 9f);
        statusBanner.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(statusBanner, this, 0f, 10f, 0f, 0f);
        statusBanner.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        statusBanner.setVisibility(View.GONE);
        return statusBanner;
    }

    private View buildPreviewCard(boolean compact) {
        previewCard = WalkieUi.card(
                this,
                WalkieUi.color(this, R.color.walkie_surface_teal),
                WalkieUi.color(this, R.color.walkie_teal_border),
                1.2f,
                compact ? 16f : 18f,
                compact ? 12f : 14f,
                compact ? 10f : 12f
        );
        previewCard.setElevation(0f);
        previewCard.setTag(TAG_PREVIEW_CARD);
        previewCard.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(previewCard, this, 0f, 10f, 0f, 0f);
        previewCard.setVisibility(View.GONE);

        LinearLayout headerRow = new LinearLayout(this);
        headerRow.setOrientation(LinearLayout.HORIZONTAL);
        headerRow.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        headerRow.setGravity(Gravity.CENTER_VERTICAL);
        headerRow.setLayoutParams(WalkieUi.lpMatchWrap());

        TextView title = WalkieUi.text(
                this,
                getString(R.string.walkie_editor_preview_title),
                13.5f,
                WalkieUi.color(this, R.color.walkie_teal_dark),
                fonts.bold
        );
        title.setLayoutParams(WalkieUi.lpWeight(1f));
        headerRow.addView(title);

        previewModePill = WalkieUi.pill(
                this,
                fonts,
                "",
                WalkieUi.color(this, R.color.walkie_surface),
                WalkieUi.color(this, R.color.walkie_teal_dark),
                WalkieUi.color(this, R.color.walkie_teal_border)
        );
        headerRow.addView(previewModePill);
        previewCard.addView(headerRow);

        previewTextView = WalkieUi.text(
                this,
                "",
                14.5f,
                WalkieUi.color(this, R.color.walkie_ink),
                fonts.regular
        );
        previewTextView.setTag(TAG_PREVIEW_TEXT);
        previewTextView.setTextDirection(View.TEXT_DIRECTION_FIRST_STRONG_RTL);
        previewTextView.setTextIsSelectable(true);
        previewTextView.setHighlightColor(WalkieUi.color(this, R.color.walkie_teal_soft));
        previewTextView.setLineSpacing(WalkieUi.dpF(this, 3f), 1.15f);
        hardenSensitiveTextView(previewTextView);
        previewTextView.setBackground(WalkieUi.roundedBg(
                WalkieUi.color(this, R.color.walkie_surface),
                WalkieUi.color(this, R.color.walkie_teal_border),
                Math.max(1, WalkieUi.dp(this, 1f)),
                WalkieUi.dpF(this, 12f)
        ));
        WalkieUi.setPadding(previewTextView, this, 12f, 10f, 12f, 10f);
        previewTextView.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(previewTextView, this, 0f, 8f, 0f, 0f);
        previewCard.addView(previewTextView);

        if (compact) {
            LinearLayout actionsRow = new LinearLayout(this);
            actionsRow.setOrientation(LinearLayout.HORIZONTAL);
            actionsRow.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
            actionsRow.setGravity(Gravity.CENTER_VERTICAL);
            actionsRow.setLayoutParams(WalkieUi.lpMatchWrap());
            WalkieUi.setMargins(actionsRow, this, 0f, 10f, 0f, 0f);

            copyAndCloseButton = WalkieUi.primaryButton(
                    this,
                    fonts,
                    getString(R.string.walkie_editor_btn_copy_and_close),
                    R.drawable.ic_walkie_clipboard
            );
            copyAndCloseButton.setTag(TAG_COPY_AND_CLOSE);
            copyAndCloseButton.setMinimumHeight(WalkieUi.dp(this, 46f));
            WalkieUi.setPadding(copyAndCloseButton, this, 10f, 9f, 10f, 9f);
            TextView copyAndCloseLabel = findFirstTextView(copyAndCloseButton);
            if (copyAndCloseLabel != null) {
                copyAndCloseLabel.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f);
                copyAndCloseLabel.setMaxLines(2);
            }
            LinearLayout.LayoutParams copyAndCloseLp = WalkieUi.lpWeight(1.35f);
            copyAndCloseLp.setMarginEnd(WalkieUi.dp(this, 8f));
            copyAndCloseButton.setLayoutParams(copyAndCloseLp);
            copyAndCloseButton.setOnClickListener(v -> onCopyAndCloseClicked());
            actionsRow.addView(copyAndCloseButton);

            copyButton = WalkieUi.secondaryButton(
                    this,
                    fonts,
                    getString(R.string.walkie_editor_btn_copy),
                    0
            );
            copyButton.setTag(TAG_COPY);
            copyButton.setMinimumHeight(WalkieUi.dp(this, 46f));
            WalkieUi.setPadding(copyButton, this, 10f, 9f, 10f, 9f);
            TextView copyLabel = findFirstTextView(copyButton);
            if (copyLabel != null) {
                copyLabel.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f);
                copyLabel.setMaxLines(2);
            }
            copyButton.setLayoutParams(WalkieUi.lpWeight(1f));
            copyButton.setOnClickListener(v -> onCopyClicked());
            actionsRow.addView(copyButton);

            previewCard.addView(actionsRow);
        } else {
            copyAndCloseButton = null;
            copyButton = WalkieUi.primaryButton(
                    this,
                    fonts,
                    getString(R.string.walkie_editor_btn_copy),
                    R.drawable.ic_walkie_clipboard
            );
            copyButton.setTag(TAG_COPY);
            copyButton.setLayoutParams(WalkieUi.lpMatchWrap());
            WalkieUi.setMargins(copyButton, this, 0f, 10f, 0f, 0f);
            copyButton.setOnClickListener(v -> onCopyClicked());
            previewCard.addView(copyButton);
        }
        return previewCard;
    }

    // -------------------------------------------------------------------------
    // State Synchronization & Mode Controls
    // -------------------------------------------------------------------------

    private boolean syncRevisionAndConfig() {
        long currentRev = backend().revision();
        String currentTarget = currentTranslationTargetLabel();
        boolean revisionChanged = (currentRev != seenRevision);
        boolean targetChanged = !currentTarget.equals(seenTranslationLabel);
        if (revisionChanged) {
            seenRevision = currentRev;
            seenTranslationLabel = currentTarget;
            cancelInFlightRequest(false);
            clearPreview();
        } else if (targetChanged) {
            seenTranslationLabel = currentTarget;
            if (loading && loadingMode == TextEditorClient.Mode.TRANSLATE) {
                cancelInFlightRequest(false);
            }
            if (previewMode == TextEditorClient.Mode.TRANSLATE) {
                clearPreview();
            }
        }
        refreshConfigurationViews();
        refreshModeViews();
        refreshActionButtons();
        return revisionChanged || (targetChanged && selectedMode == TextEditorClient.Mode.TRANSLATE);
    }

    private void refreshConfigurationViews() {
        boolean configured = backend().configured(appContext);
        if (!configured) {
            destinationCard.setVisibility(View.GONE);
            unconfiguredCard.setVisibility(View.VISIBLE);
            return;
        }

        destinationCard.setVisibility(View.VISIBLE);
        unconfiguredCard.setVisibility(View.GONE);
        destinationText.setText(getString(
                R.string.walkie_editor_dest_ready,
                formatDestinationLabel()
        ));
    }

    private String formatDestinationLabel() {
        BidiFormatter bidi = BidiFormatter.getInstance(true);
        String host = TextEditorSelection.extractSafeDestinationHost(SmartTextPrefs.url(appContext));
        String model = TextEditorSelection.safeTrim(SmartTextPrefs.model(appContext));
        if (!host.isEmpty() && !model.isEmpty()) {
            return bidi.unicodeWrap(host, TextDirectionHeuristics.LTR)
                    + " · "
                    + bidi.unicodeWrap(model, TextDirectionHeuristics.LTR);
        }
        if (!host.isEmpty()) {
            return bidi.unicodeWrap(host, TextDirectionHeuristics.LTR);
        }
        if (!model.isEmpty()) {
            return bidi.unicodeWrap(model, TextDirectionHeuristics.LTR);
        }
        return getString(R.string.walkie_editor_dest_fallback);
    }

    private void selectMode(TextEditorClient.Mode mode) {
        if (selectedMode == mode) {
            return;
        }
        selectedMode = mode;
        if (loading) {
            cancelInFlightRequest(false);
        }
        if (previewText != null) {
            clearPreview();
        }
        refreshModeViews();
        refreshActionButtons();
    }

    private void refreshModeViews() {
        String targetLabel = currentTranslationTargetLabel();
        if (translateTitleView != null) {
            translateTitleView.setText(getString(
                    R.string.walkie_editor_mode_translate_title,
                    targetLabel
            ));
        }
        if (translateDescView != null) {
            translateDescView.setText(getString(
                    R.string.walkie_editor_mode_translate_desc,
                    targetLabel
            ));
        }

        boolean grammarSelected = (selectedMode == TextEditorClient.Mode.GRAMMAR);
        boolean formalSelected = (selectedMode == TextEditorClient.Mode.FORMAL);
        boolean translateSelected = (selectedMode == TextEditorClient.Mode.TRANSLATE);

        if (popupMode) {
            applyPopupModeChipStyle(grammarOptionCard, grammarSelected);
            applyPopupModeChipStyle(formalOptionCard, formalSelected);
            applyPopupModeChipStyle(translateOptionCard, translateSelected);
            return;
        }
        applyManualModeCardStyle(grammarOptionCard, grammarRadioHost, grammarSelected);
        applyManualModeCardStyle(formalOptionCard, formalRadioHost, formalSelected);
        applyManualModeCardStyle(translateOptionCard, translateRadioHost, translateSelected);
    }

    private void applyPopupModeChipStyle(LinearLayout chip, boolean selected) {
        if (chip == null) {
            return;
        }
        int fill = selected
                ? WalkieUi.color(this, R.color.walkie_teal_soft)
                : WalkieUi.color(this, R.color.walkie_bg);
        int border = selected
                ? WalkieUi.color(this, R.color.walkie_teal)
                : WalkieUi.color(this, R.color.walkie_border);
        float borderDp = selected ? 1.8f : 1.0f;
        chip.setBackground(WalkieUi.rippleBg(
                fill,
                WalkieUi.color(this, R.color.walkie_ripple_teal),
                border,
                WalkieUi.dp(this, borderDp),
                WalkieUi.dpF(this, 12f)
        ));
        chip.setSelected(selected);
        TextView label = findFirstTextView(chip);
        if (label != null) {
            label.setTextColor(WalkieUi.color(
                    this,
                    selected ? R.color.walkie_teal_dark : R.color.walkie_ink
            ));
        }
    }

    private void applyManualModeCardStyle(LinearLayout option, FrameLayout radioHost, boolean selected) {
        int fill = selected
                ? WalkieUi.color(this, R.color.walkie_surface_teal)
                : WalkieUi.color(this, R.color.walkie_bg);
        int border = selected
                ? WalkieUi.color(this, R.color.walkie_teal)
                : WalkieUi.color(this, R.color.walkie_border);
        float borderDp = selected ? 1.8f : 1.0f;
        option.setBackground(WalkieUi.rippleBg(
                fill,
                WalkieUi.color(this, R.color.walkie_ripple_teal),
                border,
                WalkieUi.dp(this, borderDp),
                WalkieUi.dpF(this, 14f)
        ));
        option.setSelected(selected);
        radioHost.removeAllViews();
        radioHost.addView(WalkieUi.selectionRadio(this, selected));
    }

    private void refreshSourceMeta() {
        int length = (sourceInput != null && sourceInput.getText() != null)
                ? sourceInput.getText().length()
                : 0;
        counterView.setText(getString(R.string.walkie_editor_counter, length, PolishClient.MAX_INPUT_CHARS));
        counterView.setTextColor(length > PolishClient.MAX_INPUT_CHARS
                ? WalkieUi.color(this, R.color.walkie_rose)
                : WalkieUi.color(this, R.color.walkie_ink_muted));
    }

    private void refreshPreviewViews() {
        boolean hasPreview = (previewText != null && !previewText.isEmpty());
        previewCard.setVisibility(hasPreview ? View.VISIBLE : View.GONE);
        if (!hasPreview) {
            previewTextView.setText("");
            return;
        }
        previewTextView.setText(previewText);
        previewModePill.setText(formatModeLabel(previewMode, previewTranslationLabel));
    }

    private String formatModeLabel(TextEditorClient.Mode mode, String targetLabel) {
        if (mode == TextEditorClient.Mode.FORMAL) {
            return getString(R.string.walkie_editor_mode_formal_title);
        }
        if (mode == TextEditorClient.Mode.TRANSLATE) {
            String resolved = (targetLabel != null && !targetLabel.isEmpty())
                    ? targetLabel
                    : currentTranslationTargetLabel();
            return getString(R.string.walkie_editor_mode_translate_title, resolved);
        }
        return getString(R.string.walkie_editor_mode_grammar_title);
    }

    private String formatSubmitLabel(TextEditorClient.Mode mode, boolean isLoading) {
        String target = currentTranslationTargetLabel();
        if (isLoading) {
            if (mode == TextEditorClient.Mode.FORMAL) {
                return getString(R.string.walkie_editor_loading_formal);
            }
            if (mode == TextEditorClient.Mode.TRANSLATE) {
                return getString(R.string.walkie_editor_loading_translate, target);
            }
            if (mode == TextEditorClient.Mode.GRAMMAR) {
                return getString(R.string.walkie_editor_loading_grammar);
            }
            return getString(R.string.walkie_editor_btn_submitting);
        }
        if (mode == TextEditorClient.Mode.FORMAL) {
            return getString(R.string.walkie_editor_btn_submit_formal);
        }
        if (mode == TextEditorClient.Mode.TRANSLATE) {
            return getString(R.string.walkie_editor_btn_submit_translate, target);
        }
        return getString(R.string.walkie_editor_btn_submit_grammar);
    }

    private String formatPasteAndRunLabel(TextEditorClient.Mode mode) {
        if (mode == TextEditorClient.Mode.FORMAL) {
            return getString(R.string.walkie_editor_btn_paste_and_run_formal);
        }
        if (mode == TextEditorClient.Mode.TRANSLATE) {
            return getString(R.string.walkie_editor_btn_paste_and_run_translate);
        }
        return getString(R.string.walkie_editor_btn_paste_and_run_grammar);
    }

    private void refreshActionButtons() {
        if (pasteAndRunButtonLabel != null) {
            pasteAndRunButtonLabel.setText(formatPasteAndRunLabel(selectedMode));
        }
        if (submitButtonLabel != null) {
            submitButtonLabel.setText(formatSubmitLabel(loading ? loadingMode : selectedMode, loading));
        }
        if (submitSpinner != null) {
            submitSpinner.setVisibility(loading ? View.VISIBLE : View.GONE);
        }
        if (cancelButton != null) {
            cancelButton.setVisibility(loading ? View.VISIBLE : View.GONE);
        }
        setButtonEnabled(submitButton, !loading);
        setButtonEnabled(pasteButton, !loading);
        setButtonEnabled(pasteAndRunButton, !loading);

        boolean previewReady = !loading && previewText != null && !previewText.isEmpty();
        setButtonEnabled(copyButton, previewReady);
        setButtonEnabled(copyAndCloseButton, previewReady);
    }

    private void clearPreview() {
        previewText = null;
        previewMode = null;
        previewTranslationLabel = null;
        if (previewCard != null) {
            refreshPreviewViews();
        }
    }

    /**
     * Explicit user-initiated paste delegating strictly to Android's standard {@link EditText}
     * context-menu paste action without reading the clipboard directly.
     */
    private void onPasteClicked() {
        if (loading || sourceInput == null || !isForegroundUnlocked()) {
            return;
        }
        sourceInput.requestFocus();
        Editable editable = sourceInput.getText();
        if (editable != null
                && (sourceInput.getSelectionStart() < 0 || sourceInput.getSelectionEnd() < 0)) {
            sourceInput.setSelection(editable.length());
        }
        boolean handled = sourceInput.onTextContextMenuItem(android.R.id.pasteAsPlainText);
        if (!handled) {
            handled = sourceInput.onTextContextMenuItem(android.R.id.paste);
        }
        if (!handled) {
            showBanner(getString(R.string.walkie_editor_info_paste_hint), TONE_INFO);
        }
    }

    /**
     * Explicit user-initiated 1-tap paste and submit delegating strictly to Android's standard
     * {@link EditText} context-menu paste action without reading the clipboard directly.
     */
    private void onPasteAndRunClicked() {
        if (loading || sourceInput == null || !isForegroundUnlocked()) {
            return;
        }
        clearPreview();
        String prior = sourceInput.getText() != null ? sourceInput.getText().toString() : "";
        sourceInput.requestFocus();
        sourceInput.setText("");
        sourceInput.setSelection(0);
        boolean handled = sourceInput.onTextContextMenuItem(android.R.id.pasteAsPlainText);
        if (!handled) {
            handled = sourceInput.onTextContextMenuItem(android.R.id.paste);
        }
        String pasted = sourceInput.getText() != null ? sourceInput.getText().toString() : "";
        if (!TextEditorSelection.hasVisibleText(pasted) && pasted.indexOf('\0') < 0) {
            if (!prior.isEmpty()) {
                sourceInput.setText(prior);
                sourceInput.setSelection(prior.length());
            } else if (!pasted.isEmpty()) {
                sourceInput.setText("");
            }
            showBanner(getString(R.string.walkie_editor_info_paste_hint), TONE_INFO);
            return;
        }
        startEditRequest(selectedMode);
    }

    // -------------------------------------------------------------------------
    // Shared Request, Lifecycle, Revision & Security Pipeline
    // -------------------------------------------------------------------------

    private void startEditRequest(TextEditorClient.Mode mode) {
        if (loading || !isForegroundUnlocked()) {
            return;
        }

        boolean configChanged = syncRevisionAndConfig();
        EditorBackend activeBackend = backend();
        if (!activeBackend.configured(appContext)) {
            showBanner(getString(R.string.walkie_editor_err_not_configured), TONE_WARNING);
            return;
        }
        if (configChanged) {
            showBanner(getString(R.string.walkie_editor_err_config_changed), TONE_WARNING);
            return;
        }

        final String rawInput = (sourceInput != null && sourceInput.getText() != null)
                ? sourceInput.getText().toString()
                : "";

        TextEditorSelection.InputIssue inputIssue = TextEditorSelection.validateInput(rawInput);
        if (inputIssue == TextEditorSelection.InputIssue.CONTAINS_NUL) {
            showBanner(getString(R.string.walkie_editor_err_invalid_chars), TONE_ERROR);
            return;
        }
        if (inputIssue == TextEditorSelection.InputIssue.EMPTY) {
            showBanner(getString(R.string.walkie_editor_err_empty), TONE_WARNING);
            return;
        }
        if (inputIssue == TextEditorSelection.InputIssue.OVER_LIMIT) {
            showBanner(
                    getString(R.string.walkie_editor_err_too_long, PolishClient.MAX_INPUT_CHARS),
                    TONE_ERROR
            );
            showingOverLimitBanner = true;
            return;
        }

        hideBanner();
        clearPreview();

        final long reqId = activeRequestId.incrementAndGet();
        final long startRevision = seenRevision;
        final TextEditorClient.Mode modeSnapshot = mode;
        final String startTranslationLabel = currentTranslationTargetLabel();
        final AtomicBoolean cancelFlag = new AtomicBoolean(false);
        currentCancelFlag = cancelFlag;
        loading = true;
        loadingMode = modeSnapshot;
        refreshActionButtons();

        final BooleanSupplier active = () -> !cancelFlag.get()
                && !Thread.currentThread().isInterrupted()
                && isRequestStillValid(
                        activeBackend,
                        reqId,
                        startRevision,
                        modeSnapshot,
                        startTranslationLabel
                );

        Runnable task = () -> {
            if (!active.getAsBoolean()) {
                mainHandler.post(() -> handleEditResponse(
                        activeBackend,
                        reqId,
                        startRevision,
                        modeSnapshot,
                        startTranslationLabel,
                        rawInput,
                        null,
                        null,
                        true
                ));
                return;
            }
            String edited = null;
            IOException failure = null;
            try {
                edited = activeBackend.edit(appContext, rawInput, modeSnapshot, active);
            } catch (IOException e) {
                failure = e;
            } catch (RuntimeException e) {
                failure = new IOException("Unexpected editor error");
            }
            final boolean abandoned = !active.getAsBoolean();
            final String finalEdited = abandoned ? null : edited;
            final IOException finalFailure = abandoned ? null : failure;
            mainHandler.post(() -> handleEditResponse(
                    activeBackend,
                    reqId,
                    startRevision,
                    modeSnapshot,
                    startTranslationLabel,
                    rawInput,
                    finalEdited,
                    finalFailure,
                    abandoned
            ));
        };

        try {
            Executor injected = executorOverride;
            if (injected != null) {
                currentFuture = null;
                injected.execute(task);
            } else {
                currentFuture = getOrCreateExecutor().submit(task);
            }
        } catch (RuntimeException rejected) {
            loading = false;
            loadingMode = null;
            currentCancelFlag = null;
            currentFuture = null;
            refreshActionButtons();
            showBanner(getString(R.string.walkie_editor_err_generic), TONE_ERROR);
        }
    }

    private void handleEditResponse(
            EditorBackend activeBackend,
            long reqId,
            long startRevision,
            TextEditorClient.Mode modeSnapshot,
            String startTranslationLabel,
            String rawInput,
            String edited,
            IOException failure,
            boolean abandoned
    ) {
        if (activeRequestId.get() != reqId) {
            return;
        }
        if (!isForegroundUnlocked()) {
            cancelInFlightRequest(false);
            return;
        }

        boolean configChanged = activeBackend.revision() != startRevision
                || (modeSnapshot == TextEditorClient.Mode.TRANSLATE
                        && !startTranslationLabel.equals(currentTranslationTargetLabel()));
        boolean stillConfigured = activeBackend.configured(appContext);
        if (abandoned || configChanged || !stillConfigured) {
            loading = false;
            loadingMode = null;
            currentCancelFlag = null;
            currentFuture = null;
            syncRevisionAndConfig();
            if (!stillConfigured) {
                showBanner(getString(R.string.walkie_editor_err_not_configured), TONE_WARNING);
            } else if (configChanged) {
                showBanner(getString(R.string.walkie_editor_err_config_changed), TONE_WARNING);
            }
            return;
        }

        loading = false;
        loadingMode = null;
        currentCancelFlag = null;
        currentFuture = null;

        if (failure != null) {
            showBanner(mapErrorMessage(failure), TONE_ERROR);
            refreshActionButtons();
            return;
        }

        String result = TextEditorSelection.validateResponse(rawInput, edited, false);
        if (result == null) {
            showBanner(getString(R.string.walkie_editor_err_empty_response), TONE_ERROR);
            refreshActionButtons();
            return;
        }

        previewText = result;
        previewMode = modeSnapshot;
        previewTranslationLabel = startTranslationLabel;
        hideBanner();
        refreshPreviewViews();
        refreshActionButtons();
        if (scrollView != null && previewCard != null) {
            scrollView.post(() -> {
                if (isForegroundUnlocked() && previewCard.getVisibility() == View.VISIBLE) {
                    scrollView.smoothScrollTo(0, previewCard.getTop());
                }
            });
        }
    }

    private boolean isForegroundUnlocked() {
        if (!lifecycleActive || !resumed || isFinishing() || isDestroyed()) {
            return false;
        }
        KeyguardManager km = getSystemService(KeyguardManager.class);
        if (km != null && km.isKeyguardLocked()) {
            return false;
        }
        PowerManager pm = getSystemService(PowerManager.class);
        if (pm != null && !pm.isInteractive()) {
            return false;
        }
        return true;
    }

    private boolean isRequestStillValid(
            EditorBackend activeBackend,
            long reqId,
            long startRevision,
            TextEditorClient.Mode modeSnapshot,
            String startTranslationLabel
    ) {
        if (!isForegroundUnlocked()
                || activeRequestId.get() != reqId
                || activeBackend.revision() != startRevision
                || !activeBackend.configured(appContext)) {
            return false;
        }
        if (modeSnapshot == TextEditorClient.Mode.TRANSLATE
                && !startTranslationLabel.equals(currentTranslationTargetLabel())) {
            return false;
        }
        return true;
    }

    private void cancelInFlightRequest(boolean showNotice) {
        boolean wasLoading = loading;
        activeRequestId.incrementAndGet();
        AtomicBoolean flag = currentCancelFlag;
        currentCancelFlag = null;
        if (flag != null) {
            flag.set(true);
        }
        Future<?> future = currentFuture;
        currentFuture = null;
        if (future != null) {
            future.cancel(true);
        }
        loading = false;
        loadingMode = null;
        if (submitButton != null) {
            refreshActionButtons();
        }
        if (showNotice && wasLoading && statusBanner != null) {
            showBanner(getString(R.string.walkie_editor_info_cancelled), TONE_INFO);
        }
    }

    private void onCopyClicked() {
        if (loading || previewText == null || previewText.isEmpty() || !isForegroundUnlocked()) {
            return;
        }
        if (copyToClipboardWriteOnly(previewText)) {
            showBanner(getString(R.string.walkie_editor_info_copied), TONE_SUCCESS);
        } else {
            showBanner(getString(R.string.walkie_editor_err_copy_failed), TONE_ERROR);
        }
    }

    private void onCopyAndCloseClicked() {
        if (loading || previewText == null || previewText.isEmpty() || !isForegroundUnlocked()) {
            return;
        }
        if (copyToClipboardWriteOnly(previewText)) {
            finish();
        } else {
            showBanner(getString(R.string.walkie_editor_err_copy_failed), TONE_ERROR);
        }
    }

    /**
     * Write-only clipboard copy matching {@link DictationService}. Never inspects existing
     * clipboard contents and honors the user's sensitive-preview preference.
     */
    private boolean copyToClipboardWriteOnly(String text) {
        ClipboardManager clipboard = getSystemService(ClipboardManager.class);
        if (clipboard == null) {
            return false;
        }
        try {
            ClipData clip = ClipData.newPlainText("Walkie", text);
            if (WalkiePrefs.isClipboardPreviewHidden(appContext)) {
                PersistableBundle extras = new PersistableBundle();
                extras.putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true);
                clip.getDescription().setExtras(extras);
            }
            clipboard.setPrimaryClip(clip);
            return true;
        } catch (RuntimeException failed) {
            return false;
        }
    }

    private void openWalkieSettings() {
        try {
            Intent intent = new Intent(this, MainActivity.class);
            intent.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
            if (popupMode) {
                // Keep MainActivity in Walkie's own task rather than stacking inside the host chat.
                intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            }
            startActivity(intent);
        } catch (ActivityNotFoundException | SecurityException failed) {
            showBanner(getString(R.string.walkie_editor_err_open_settings_failed), TONE_ERROR);
        }
    }

    private String mapErrorMessage(IOException error) {
        String msg = error != null && error.getMessage() != null
                ? error.getMessage().toLowerCase(Locale.ROOT)
                : "";
        if (msg.contains("http 401")
                || msg.contains("http 403")
                || msg.contains("authorization")
                || msg.contains("credentials")) {
            return getString(R.string.walkie_editor_err_auth);
        }
        if (msg.contains("not configured")) {
            return getString(R.string.walkie_editor_err_not_configured);
        }
        if (msg.contains("http 429")) {
            return getString(R.string.walkie_editor_err_rate_limit);
        }
        if (msg.contains("http 404")) {
            return getString(R.string.walkie_editor_err_not_found);
        }
        if (msg.contains("http 5")) {
            return getString(R.string.walkie_editor_err_server);
        }
        if (msg.contains("timed out") || msg.contains("timeout")) {
            return getString(R.string.walkie_editor_err_timeout);
        }
        if (msg.contains("size limit") || msg.contains("oversized")) {
            return getString(R.string.walkie_editor_err_oversized);
        }
        if (msg.contains("empty") || msg.contains("incomplete") || msg.contains("refused")) {
            return getString(R.string.walkie_editor_err_empty_response);
        }
        return getString(R.string.walkie_editor_err_generic);
    }

    private void showBanner(CharSequence message, int tone) {
        showingOverLimitBanner = false;
        int bg;
        int fg;
        int border;
        if (tone == TONE_SUCCESS) {
            bg = WalkieUi.color(this, R.color.walkie_emerald_bg);
            fg = WalkieUi.color(this, R.color.walkie_emerald);
            border = WalkieUi.color(this, R.color.walkie_emerald_border);
        } else if (tone == TONE_WARNING) {
            bg = WalkieUi.color(this, R.color.walkie_amber_bg);
            fg = WalkieUi.color(this, R.color.walkie_amber);
            border = WalkieUi.color(this, R.color.walkie_amber_border);
        } else if (tone == TONE_ERROR) {
            bg = WalkieUi.color(this, R.color.walkie_rose_bg);
            fg = WalkieUi.color(this, R.color.walkie_rose);
            border = WalkieUi.color(this, R.color.walkie_rose_border);
        } else {
            bg = WalkieUi.color(this, R.color.walkie_teal_soft);
            fg = WalkieUi.color(this, R.color.walkie_teal_dark);
            border = WalkieUi.color(this, R.color.walkie_teal_border);
        }
        statusBanner.setText(message);
        statusBanner.setTextColor(fg);
        statusBanner.setBackground(WalkieUi.roundedBg(
                bg,
                border,
                Math.max(1, WalkieUi.dp(this, 1f)),
                WalkieUi.dpF(this, 12f)
        ));
        statusBanner.setVisibility(View.VISIBLE);
    }

    private void hideBanner() {
        showingOverLimitBanner = false;
        if (statusBanner != null) {
            statusBanner.setVisibility(View.GONE);
            statusBanner.setText("");
        }
    }

    private ExecutorService getOrCreateExecutor() {
        if (ownedExecutor == null || ownedExecutor.isShutdown()) {
            ownedExecutor = Executors.newSingleThreadExecutor(r -> {
                Thread t = new Thread(r, "walkie-text-editor");
                t.setDaemon(true);
                return t;
            });
        }
        return ownedExecutor;
    }

    private void shutdownOwnedExecutor() {
        ExecutorService executor = ownedExecutor;
        ownedExecutor = null;
        if (executor != null) {
            executor.shutdownNow();
        }
    }

    private Drawable createInputBackground() {
        float radius = WalkieUi.dpF(this, 12f);
        StateListDrawable states = new StateListDrawable();
        states.addState(
                new int[]{android.R.attr.state_focused},
                WalkieUi.roundedBg(
                        WalkieUi.color(this, R.color.walkie_surface),
                        WalkieUi.color(this, R.color.walkie_teal),
                        WalkieUi.dp(this, 1.8f),
                        radius
                )
        );
        states.addState(
                new int[]{},
                WalkieUi.roundedBg(
                        WalkieUi.color(this, R.color.walkie_bg),
                        WalkieUi.color(this, R.color.walkie_border_strong),
                        WalkieUi.dp(this, 1.1f),
                        radius
                )
        );
        return states;
    }

    private Drawable createTealCursor() {
        GradientDrawable cursor = new GradientDrawable();
        cursor.setShape(GradientDrawable.RECTANGLE);
        cursor.setColor(WalkieUi.color(this, R.color.walkie_teal_dark));
        cursor.setSize(WalkieUi.dp(this, 2f), WalkieUi.dp(this, 18f));
        return cursor;
    }

    private static void hardenSensitiveTextView(TextView view) {
        view.setSaveEnabled(false);
        view.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        view.setAutofillHints((String[]) null);
        view.setImportantForContentCapture(View.IMPORTANT_FOR_CONTENT_CAPTURE_NO);
    }

    private static void enableNestedVerticalScroll(View scrollable) {
        scrollable.setOnTouchListener((v, event) -> {
            if (v.canScrollVertically(-1) || v.canScrollVertically(1)) {
                if (v.getParent() != null) {
                    v.getParent().requestDisallowInterceptTouchEvent(true);
                    int action = event.getActionMasked();
                    if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                        v.getParent().requestDisallowInterceptTouchEvent(false);
                    }
                }
            }
            return false;
        });
    }

    private static void setButtonEnabled(View button, boolean enabled) {
        if (button == null) {
            return;
        }
        button.setEnabled(enabled);
        button.setClickable(enabled);
        button.setAlpha(enabled ? 1f : 0.52f);
    }

    private static TextView findFirstTextView(ViewGroup group) {
        for (int i = 0; i < group.getChildCount(); i++) {
            View child = group.getChildAt(i);
            if (child instanceof TextView tv) {
                return tv;
            }
        }
        return null;
    }
}
