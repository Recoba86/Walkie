package app.walkie.android;

import android.animation.ObjectAnimator;
import android.animation.PropertyValuesHolder;
import android.animation.ValueAnimator;
import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Insets;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.PorterDuff;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.InsetDrawable;
import android.graphics.drawable.RippleDrawable;
import android.os.Handler;
import android.os.Looper;
import android.text.TextUtils;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.HapticFeedbackConstants;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.WindowMetrics;
import android.view.animation.DecelerateInterpolator;
import android.view.animation.LinearInterpolator;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.util.Locale;

/**
 * Draggable, non-focusable floating dictation overlay positioned above the IME.
 *
 * <p>Uses {@code R.drawable.ic_walkie_mic} inside a compact 30dp Studio Teal ({@code #0E9488})
 * bubble docked tight to the screen edge when idle. Tapping the collapsed idle bubble starts
 * dictation directly (tapping while the menu is open collapses it), long-pressing without
 * dragging opens a compact Persian RTL action menu without stealing host window focus or text
 * selection, recording expands into a live waveform + red stop + cancel pill, and recognition
 * shows a processing spinner + cancel control.
 */
final class FloatingMic {

    static final String TEXT_ACTION_GRAMMAR = "GRAMMAR";
    static final String TEXT_ACTION_FORMAL = "FORMAL";
    static final String TEXT_ACTION_TRANSLATE = "TRANSLATE";

    enum FeedbackTone {
        SUCCESS,
        WARNING,
        ERROR,
        INFO
    }

    interface Callbacks {
        void onPrimaryMicClicked();

        void onCancelClicked();

        void onStopServiceClicked();

        void onOverlayDetachedUnexpectedly();

        default void onVoiceTranslateClicked() {}

        default void onTextAction(String mode) {}
    }

    private static final int COLOR_TEAL = 0xFF0E9488;
    private static final int COLOR_TEAL_ACTIVE = 0xFF0B7C72;
    private static final int COLOR_TEAL_PROCESSING = 0xFF0B7C72;
    private static final int COLOR_TEAL_ACCENT = 0xFF2DD4BF;
    private static final int COLOR_RECORDING_RED = 0xFFDC2626;
    private static final int COLOR_RECORDING_HALO = 0x55DC2626;
    private static final int COLOR_PILL_BG = 0xF20F1B21;
    private static final int COLOR_PILL_STROKE = 0x33FFFFFF;
    private static final int COLOR_IDLE_STROKE = 0x40FFFFFF;
    private static final int COLOR_IDLE_OPEN_STROKE = 0x99FFFFFF;
    private static final int COLOR_MENU_BG = 0xF50F1B21;
    private static final int COLOR_MENU_STROKE = 0x33FFFFFF;
    private static final int COLOR_MENU_PRIMARY_BG = 0x260E9488;
    private static final int COLOR_MENU_PRIMARY_STROKE = 0x452DD4BF;
    private static final int COLOR_MENU_ICON_BADGE = 0x330E9488;
    private static final int COLOR_MENU_ICON_SECONDARY = 0xFFCBD5E1;
    private static final int COLOR_MENU_DIVIDER = 0x22FFFFFF;
    private static final int COLOR_MENU_CLOSE = 0xFFFCA5A5;
    private static final int COLOR_MENU_RIPPLE_LIGHT = 0x24FFFFFF;
    private static final int COLOR_MENU_RIPPLE_TEAL = 0x332DD4BF;
    private static final int COLOR_MENU_RIPPLE_CLOSE = 0x2BEF4444;
    private static final int COLOR_CANCEL_BG = 0x38FFFFFF;
    private static final int COLOR_CANCEL_STROKE = 0x55FFFFFF;
    private static final int COLOR_TEXT_PRIMARY = 0xFFF8FAFC;
    private static final int COLOR_TIMER_WARN = 0xFFFBBF24;
    private static final int COLOR_FEEDBACK_BG = 0xF50F1B21;

    private static final int COLOR_TONE_SUCCESS = 0xFF22C55E;
    private static final int COLOR_TONE_WARNING = 0xFFF59E0B;
    private static final int COLOR_TONE_ERROR = 0xFFEF4444;
    private static final int COLOR_TONE_INFO = 0xFF2DD4BF;

    private static final long FEEDBACK_DURATION_SHORT_MS = 2_600L;
    private static final long FEEDBACK_DURATION_LONG_MS = 3_400L;
    private static final long WARN_REMAINING_MS = 5_000L;

    private static final int IDLE_VISIBLE_CIRCLE_DP = 30;
    private static final int IDLE_BUBBLE_TOUCH_DP = 44;
    private static final int IDLE_BUBBLE_INSET_DP =
            (IDLE_BUBBLE_TOUCH_DP - IDLE_VISIBLE_CIRCLE_DP) / 2; // 7dp inset -> 30dp visible circle
    private static final int IDLE_MIC_ICON_DP = 15;

    private static final int VERTICAL_MARGIN_DP = 8;
    private static final int MENU_SIDE_MARGIN_DP = IDLE_BUBBLE_INSET_DP; // aligns with visible circle
    private static final int MENU_GAP_DP = 6;
    private static final int MENU_CARD_PADDING_DP = 6;
    private static final int MENU_MIN_WIDTH_DP = 164;
    private static final int MENU_MAX_WIDTH_DP = 204;
    private static final int PILL_SIDE_MARGIN_DP = 8;

    private final Context context;
    private final WindowManager windowManager;
    private final Callbacks callbacks;
    private final boolean textActionsEnabled;
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final float density;
    private final int touchSlop;
    private final int verticalMarginPx;

    private WindowManager.LayoutParams layoutParams;
    private LinearLayout rootContainer;

    // Transient feedback banner
    private LinearLayout feedbackBanner;
    private View feedbackDot;
    private TextView feedbackText;

    // Idle bubble & compact RTL menu
    private FrameLayout idleBubble;
    private BoundedMenuContainer actionMenu;
    private ScrollView menuScrollView;
    private LinearLayout menuItemsColumn;
    private LinearLayout menuDictateRow;
    private LinearLayout menuVoiceTranslateRow;
    private LinearLayout menuGrammarRow;
    private LinearLayout menuFormalRow;
    private LinearLayout menuTranslateRow;
    private LinearLayout menuCloseRow;

    // Active (recording / processing) pill views
    private LinearLayout activePill;
    private FrameLayout activePrimaryContainer;
    private View pulseHaloView;
    private FrameLayout activePrimaryCircle;
    private StopGlyphView stopGlyphView;
    private SpinnerView spinnerView;
    private LinearLayout recordingInfoColumn;
    private WaveformView waveformView;
    private TextView timerView;
    private TextView processingLabel;
    private FrameLayout cancelButton;

    private ObjectAnimator pulseAnimator;
    private ValueAnimator snapAnimator;

    private Drawable idleBubbleDrawable;
    private Drawable idleBubbleOpenDrawable;
    private GradientDrawable recordingCircleDrawable;
    private GradientDrawable processingCircleDrawable;
    private GradientDrawable feedbackDotDrawable;

    private DictationState.Phase currentPhase = DictationState.Phase.IDLE;
    private boolean attached = false;
    private boolean phaseApplied = false;
    private boolean unexpectedDetachNotified = false;
    private boolean dockedRight = true;
    private boolean menuExpanded = false;
    private boolean menuAboveBubble = false;
    private int preferredY = -1;
    private Insets lastImeInsets = Insets.NONE;
    private Insets lastSystemBarInsets = null;
    private long lastTimerElapsedSec = -1L;
    private long lastTimerMaxSec = -1L;
    private int lastTimerColor = 0;
    private boolean repositionScheduled = false;
    private final int[] overlaySizeScratch = new int[2];

    private Runnable pendingIdleLongPress;

    private final Runnable hideFeedbackRunnable = this::hideFeedbackNow;
    private final Runnable repositionRunnable = () -> {
        repositionScheduled = false;
        repositionWithinSafeBounds(false);
    };

    FloatingMic(Context context, Callbacks callbacks) {
        this(context, callbacks, BuildConfig.HAS_API);
    }

    FloatingMic(Context context, Callbacks callbacks, boolean textActionsEnabled) {
        this.context = context;
        this.windowManager = context.getSystemService(WindowManager.class);
        this.callbacks = callbacks;
        this.textActionsEnabled = textActionsEnabled;
        this.density = context.getResources().getDisplayMetrics().density;
        this.touchSlop = ViewConfiguration.get(context).getScaledTouchSlop();
        this.verticalMarginPx = dp(VERTICAL_MARGIN_DP);
    }

    void attach() {
        if (attached || windowManager == null) {
            return;
        }
        menuExpanded = false;
        menuAboveBubble = false;
        buildViews();
        applyPhaseViews(currentPhase, false);
        updateAlignmentForDockSide();

        Rect bounds = getScreenBounds();
        Rect safe = getSafeRect();
        measureOverlaySize(overlaySizeScratch, true);
        int initialW = overlaySizeScratch[0];
        int initialH = overlaySizeScratch[1];
        if (preferredY < 0) {
            preferredY = clamp(
                    Math.round(bounds.height() * 0.44f),
                    safe.top,
                    Math.max(safe.top, safe.bottom - initialH));
        }

        layoutParams = new WindowManager.LayoutParams(
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE
                        | WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL
                        | WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
                PixelFormat.TRANSLUCENT);
        // Explicit physical LEFT origin so Persian RTL locales never invert drag coordinates.
        layoutParams.gravity = Gravity.TOP | Gravity.LEFT;
        layoutParams.x = dockedRight ? Math.max(safe.left, safe.right - initialW) : safe.left;
        layoutParams.y = clamp(preferredY, safe.top, Math.max(safe.top, safe.bottom - initialH));

        rootContainer.setOnApplyWindowInsetsListener((v, insets) -> {
            Insets ime = insets.getInsets(WindowInsets.Type.ime());
            Insets sys = insets.getInsetsIgnoringVisibility(
                    WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
            if (!ime.equals(lastImeInsets) || !sys.equals(lastSystemBarInsets)) {
                lastImeInsets = ime;
                lastSystemBarInsets = sys;
                repositionWithinSafeBounds(false);
            }
            return insets;
        });

        rootContainer.addOnLayoutChangeListener(
                (v, left, top, right, bottom, oldLeft, oldTop, oldRight, oldBottom) -> {
                    int newW = right - left;
                    int newH = bottom - top;
                    int oldW = oldRight - oldLeft;
                    int oldH = oldBottom - oldTop;
                    if (newW != oldW || newH != oldH) {
                        scheduleReposition();
                    }
                });

        rootContainer.addOnAttachStateChangeListener(new View.OnAttachStateChangeListener() {
            @Override
            public void onViewAttachedToWindow(View v) {
                // Attached normally via WindowManager.
            }

            @Override
            public void onViewDetachedFromWindow(View v) {
                if (attached && v == rootContainer) {
                    handleUnexpectedDetach(false);
                }
            }
        });

        unexpectedDetachNotified = false;
        try {
            windowManager.addView(rootContainer, layoutParams);
        } catch (RuntimeException e) {
            mainHandler.removeCallbacksAndMessages(null);
            pendingIdleLongPress = null;
            stopAnimations();
            clearViewReferences();
            throw e;
        }
        attached = true;
        phaseApplied = true;
        if (currentPhase == DictationState.Phase.RECORDING) {
            startPulseAnimation();
        }
        rootContainer.requestApplyInsets();
    }

    void detach() {
        boolean wasAttached = attached;
        View viewToRemove = rootContainer;
        attached = false;
        phaseApplied = false;
        repositionScheduled = false;
        menuExpanded = false;
        menuAboveBubble = false;
        pendingIdleLongPress = null;
        mainHandler.removeCallbacksAndMessages(null);
        stopAnimations();
        clearViewReferences();
        if (wasAttached && viewToRemove != null) {
            removeViewSafely(viewToRemove);
        }
    }

    private void clearViewReferences() {
        rootContainer = null;
        layoutParams = null;
        feedbackBanner = null;
        feedbackDot = null;
        feedbackText = null;
        idleBubble = null;
        actionMenu = null;
        menuScrollView = null;
        menuItemsColumn = null;
        menuDictateRow = null;
        menuVoiceTranslateRow = null;
        menuGrammarRow = null;
        menuFormalRow = null;
        menuTranslateRow = null;
        menuCloseRow = null;
        activePill = null;
        activePrimaryContainer = null;
        pulseHaloView = null;
        activePrimaryCircle = null;
        stopGlyphView = null;
        spinnerView = null;
        recordingInfoColumn = null;
        waveformView = null;
        timerView = null;
        processingLabel = null;
        cancelButton = null;
        idleBubbleDrawable = null;
        idleBubbleOpenDrawable = null;
        recordingCircleDrawable = null;
        processingCircleDrawable = null;
        feedbackDotDrawable = null;
        pendingIdleLongPress = null;
        menuExpanded = false;
        menuAboveBubble = false;
        lastTimerElapsedSec = -1L;
        lastTimerMaxSec = -1L;
        lastTimerColor = 0;
    }

    boolean isAttached() {
        return attached && rootContainer != null && rootContainer.isAttachedToWindow();
    }

    void collapseMenu() {
        cancelPendingIdleLongPress();
        boolean wasExpanded = menuExpanded;
        menuExpanded = false;
        menuAboveBubble = false;
        if (actionMenu != null) {
            actionMenu.animate().cancel();
            actionMenu.setAlpha(1f);
            actionMenu.setScaleX(1f);
            actionMenu.setScaleY(1f);
            actionMenu.setVisibility(View.GONE);
        }
        updateIdleBubbleStyle();
        syncMenuChildOrder(false);
        boolean flagsChanged = false;
        if (layoutParams != null) {
            flagsChanged = (layoutParams.flags & WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH) != 0;
            layoutParams.flags &= ~WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH;
        }
        if ((wasExpanded || flagsChanged) && attached && rootContainer != null) {
            updateAlignmentForDockSide();
            repositionWithinSafeBounds(flagsChanged);
        }
    }

    void onConfigurationChanged() {
        if (!attached) {
            return;
        }
        lastSystemBarInsets = null;
        scheduleReposition();
    }

    void setPhase(DictationState.Phase phase) {
        if (phase == DictationState.Phase.STOPPED) {
            this.currentPhase = phase;
            detach();
            return;
        }
        if (phase != DictationState.Phase.IDLE && menuExpanded) {
            collapseMenu();
        }
        if (attached && phaseApplied && phase == currentPhase) {
            return;
        }
        this.currentPhase = phase;
        if (!attached || rootContainer == null) {
            return;
        }
        applyPhaseViews(phase, true);
        phaseApplied = true;
        updateAlignmentForDockSide();
        repositionWithinSafeBounds(false);
    }

    private void applyPhaseViews(DictationState.Phase phase, boolean allowStartAnimations) {
        switch (phase) {
            case IDLE:
            case STOPPED:
                stopPulseAnimation();
                spinnerView.setSpinning(false);
                waveformView.reset();
                idleBubble.setVisibility(View.VISIBLE);
                if (actionMenu != null) {
                    actionMenu.setVisibility(menuExpanded ? View.VISIBLE : View.GONE);
                }
                updateIdleBubbleStyle();
                activePill.setVisibility(View.GONE);
                break;

            case RECORDING:
                cancelPendingIdleLongPress();
                menuExpanded = false;
                menuAboveBubble = false;
                if (actionMenu != null) {
                    actionMenu.animate().cancel();
                    actionMenu.setVisibility(View.GONE);
                }
                syncMenuChildOrder(false);
                if (layoutParams != null) {
                    layoutParams.flags &= ~WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH;
                }
                idleBubble.setVisibility(View.GONE);
                activePill.setVisibility(View.VISIBLE);
                activePrimaryCircle.setBackground(recordingCircleDrawable);
                activePrimaryCircle.setContentDescription("پایان و تبدیل گفتار");
                stopGlyphView.setVisibility(View.VISIBLE);
                spinnerView.setVisibility(View.GONE);
                spinnerView.setSpinning(false);
                pulseHaloView.setVisibility(View.VISIBLE);
                if (allowStartAnimations) {
                    startPulseAnimation();
                }
                recordingInfoColumn.setVisibility(View.VISIBLE);
                processingLabel.setVisibility(View.GONE);
                cancelButton.setVisibility(View.VISIBLE);
                cancelButton.setContentDescription("لغو ضبط");
                waveformView.reset();
                lastTimerElapsedSec = -1L;
                lastTimerMaxSec = -1L;
                lastTimerColor = 0;
                updateRecordingTimer(0L, DictationState.DEFAULT_MAX_DURATION_MS);
                break;

            case PROCESSING:
                cancelPendingIdleLongPress();
                menuExpanded = false;
                menuAboveBubble = false;
                if (actionMenu != null) {
                    actionMenu.animate().cancel();
                    actionMenu.setVisibility(View.GONE);
                }
                syncMenuChildOrder(false);
                if (layoutParams != null) {
                    layoutParams.flags &= ~WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH;
                }
                stopPulseAnimation();
                pulseHaloView.setVisibility(View.GONE);
                idleBubble.setVisibility(View.GONE);
                activePill.setVisibility(View.VISIBLE);
                activePrimaryCircle.setBackground(processingCircleDrawable);
                activePrimaryCircle.setContentDescription("در حال تبدیل گفتار");
                stopGlyphView.setVisibility(View.GONE);
                spinnerView.setVisibility(View.VISIBLE);
                spinnerView.setSpinning(true);
                recordingInfoColumn.setVisibility(View.GONE);
                processingLabel.setVisibility(View.VISIBLE);
                cancelButton.setVisibility(View.VISIBLE);
                cancelButton.setContentDescription("لغو تبدیل");
                break;
        }
    }

    void updateAmplitude(float normalizedLevel) {
        if (attached && currentPhase == DictationState.Phase.RECORDING && waveformView != null) {
            waveformView.pushLevel(normalizedLevel);
        }
    }

    void updateRecordingTimer(long elapsedMs, long maxDurationMs) {
        if (timerView == null) {
            return;
        }
        long clampedElapsed = Math.max(0L, Math.min(elapsedMs, maxDurationMs));
        long remaining = Math.max(0L, maxDurationMs - clampedElapsed);
        long sec = clampedElapsed / 1_000L;
        long maxSec = maxDurationMs / 1_000L;
        boolean warn = remaining <= WARN_REMAINING_MS;
        if (sec != lastTimerElapsedSec || maxSec != lastTimerMaxSec) {
            lastTimerElapsedSec = sec;
            lastTimerMaxSec = maxSec;
            String text = String.format(Locale.US, "%d:%02d / %d:%02d", sec / 60, sec % 60, maxSec / 60, maxSec % 60);
            timerView.setText(text);
        }
        int targetColor = warn ? COLOR_TIMER_WARN : COLOR_TEXT_PRIMARY;
        if (targetColor != lastTimerColor) {
            lastTimerColor = targetColor;
            timerView.setTextColor(targetColor);
        }
    }

    void showFeedback(String message, FeedbackTone tone) {
        if (!attached || feedbackBanner == null || TextUtils.isEmpty(message)) {
            return;
        }
        mainHandler.removeCallbacks(hideFeedbackRunnable);

        int dotColor;
        switch (tone) {
            case SUCCESS:
                dotColor = COLOR_TONE_SUCCESS;
                break;
            case WARNING:
                dotColor = COLOR_TONE_WARNING;
                break;
            case ERROR:
                dotColor = COLOR_TONE_ERROR;
                break;
            case INFO:
            default:
                dotColor = COLOR_TONE_INFO;
                break;
        }
        feedbackDotDrawable.setColor(dotColor);
        feedbackText.setText(message);
        feedbackBanner.animate().cancel();
        feedbackBanner.setVisibility(View.VISIBLE);
        feedbackBanner.setAlpha(0f);
        feedbackBanner.animate().alpha(1f).setDuration(150L).start();
        updateAlignmentForDockSide();
        repositionWithinSafeBounds(false);
        if (!attached) {
            return;
        }

        long delay = (tone == FeedbackTone.ERROR || tone == FeedbackTone.WARNING)
                ? FEEDBACK_DURATION_LONG_MS
                : FEEDBACK_DURATION_SHORT_MS;
        mainHandler.postDelayed(hideFeedbackRunnable, delay);
    }

    private void hideFeedbackNow() {
        if (!attached || feedbackBanner == null) {
            return;
        }
        feedbackBanner.animate().cancel();
        feedbackBanner.setVisibility(View.GONE);
        repositionWithinSafeBounds(false);
    }

    private void handleIdleBubbleClick() {
        if (currentPhase != DictationState.Phase.IDLE) {
            return;
        }
        if (menuExpanded) {
            collapseMenu();
            return;
        }
        if (callbacks != null) {
            callbacks.onPrimaryMicClicked();
        }
    }

    private String voiceTranslationTitle() {
        return "گفتار و ترجمه به " + SmartTextPrefs.translationLanguage(context).label;
    }

    private String translationTitle() {
        return "ترجمه به " + SmartTextPrefs.translationLanguage(context).label;
    }

    private void expandMenu() {
        if (menuExpanded || currentPhase != DictationState.Phase.IDLE || actionMenu == null) {
            return;
        }
        cancelPendingIdleLongPress();
        if (feedbackBanner != null && feedbackBanner.getVisibility() == View.VISIBLE) {
            mainHandler.removeCallbacks(hideFeedbackRunnable);
            feedbackBanner.animate().cancel();
            feedbackBanner.setVisibility(View.GONE);
        }
        if (menuVoiceTranslateRow != null) {
            String title = voiceTranslationTitle();
            menuVoiceTranslateRow.setContentDescription(title);
            ((TextView) menuVoiceTranslateRow.getChildAt(1)).setText(title);
        }
        if (menuTranslateRow != null) {
            String title = translationTitle();
            menuTranslateRow.setContentDescription(title);
            ((TextView) menuTranslateRow.getChildAt(1)).setText(title);
        }
        menuExpanded = true;
        updateIdleBubbleStyle();
        actionMenu.animate().cancel();
        actionMenu.setVisibility(View.VISIBLE);
        if (attached && layoutParams != null) {
            boolean flagsChanged =
                    (layoutParams.flags & WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH) == 0;
            layoutParams.flags |= WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH;
            updateAlignmentForDockSide();
            repositionWithinSafeBounds(flagsChanged);
        } else {
            updateAlignmentForDockSide();
        }
        if (actionMenu != null && menuExpanded) {
            actionMenu.setAlpha(0f);
            actionMenu.setScaleX(0.94f);
            actionMenu.setScaleY(0.94f);
            actionMenu.animate()
                    .alpha(1f)
                    .scaleX(1f)
                    .scaleY(1f)
                    .setDuration(130L)
                    .setInterpolator(new DecelerateInterpolator())
                    .start();
        }
    }

    private void updateIdleBubbleStyle() {
        if (idleBubble == null) {
            return;
        }
        idleBubble.setBackground(menuExpanded ? idleBubbleOpenDrawable : idleBubbleDrawable);
        idleBubble.setContentDescription(menuExpanded ? "بستن منوی واکی" : "شروع ضبط با واکی");
    }

    private void cancelPendingIdleLongPress() {
        if (pendingIdleLongPress != null) {
            mainHandler.removeCallbacks(pendingIdleLongPress);
            pendingIdleLongPress = null;
        }
    }

    private void buildViews() {
        idleBubbleDrawable = new InsetDrawable(
                makeCircle(COLOR_TEAL, COLOR_IDLE_STROKE, 1.25f), dp(IDLE_BUBBLE_INSET_DP));
        idleBubbleOpenDrawable = new InsetDrawable(
                makeCircle(COLOR_TEAL_ACTIVE, COLOR_IDLE_OPEN_STROKE, 1.5f), dp(IDLE_BUBBLE_INSET_DP));
        recordingCircleDrawable = makeCircle(COLOR_RECORDING_RED, 0x38FFFFFF, 1.5f);
        processingCircleDrawable = makeCircle(COLOR_TEAL_PROCESSING, 0x38FFFFFF, 1.5f);
        feedbackDotDrawable = makeCircle(COLOR_TONE_INFO, 0, 0f);

        rootContainer = new OverlayRootLayout(context);
        rootContainer.setOrientation(LinearLayout.VERTICAL);
        rootContainer.setLayoutDirection(View.LAYOUT_DIRECTION_LTR);
        rootContainer.setClipChildren(false);
        rootContainer.setClipToPadding(false);

        // 1. Compact idle teal bubble (30dp visible circle inside 44dp hit target, no X badge)
        idleBubble = new FrameLayout(context);
        idleBubble.setBackground(idleBubbleDrawable);
        idleBubble.setElevation(dp(5));
        idleBubble.setContentDescription("شروع ضبط با واکی");
        idleBubble.setClickable(true);
        idleBubble.setFocusable(false);

        ImageView micIcon = new ImageView(context);
        micIcon.setImageResource(R.drawable.ic_walkie_mic);
        micIcon.setColorFilter(Color.WHITE, PorterDuff.Mode.SRC_IN);
        micIcon.setScaleType(ImageView.ScaleType.FIT_CENTER);
        idleBubble.addView(micIcon, new FrameLayout.LayoutParams(
                dp(IDLE_MIC_ICON_DP), dp(IDLE_MIC_ICON_DP), Gravity.CENTER));

        LinearLayout.LayoutParams idleLp = new LinearLayout.LayoutParams(
                dp(IDLE_BUBBLE_TOUCH_DP), dp(IDLE_BUBBLE_TOUCH_DP));
        idleLp.gravity = Gravity.RIGHT;
        attachIdleBubbleTouch(idleBubble);
        rootContainer.addView(idleBubble, idleLp);

        // 2. Compact Persian RTL quick-action menu (opened on idle long press)
        actionMenu = buildActionMenu();
        LinearLayout.LayoutParams menuLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT);
        menuLp.gravity = Gravity.RIGHT;
        menuLp.leftMargin = dp(MENU_SIDE_MARGIN_DP);
        menuLp.rightMargin = dp(MENU_SIDE_MARGIN_DP);
        menuLp.topMargin = dp(MENU_GAP_DP);
        rootContainer.addView(actionMenu, menuLp);

        // 3. Active pill (recording & processing)
        activePill = new LinearLayout(context);
        activePill.setOrientation(LinearLayout.HORIZONTAL);
        activePill.setGravity(Gravity.CENTER_VERTICAL);
        activePill.setBackground(makeRoundedRect(COLOR_PILL_BG, COLOR_PILL_STROKE, 1f, 30f));
        activePill.setElevation(dp(10));
        activePill.setPadding(dp(6), dp(6), dp(10), dp(6));
        activePill.setVisibility(View.GONE);
        activePill.setClipChildren(false);
        activePill.setClipToPadding(false);

        activePrimaryContainer = new FrameLayout(context);
        activePrimaryContainer.setClipChildren(false);
        activePrimaryContainer.setClipToPadding(false);

        pulseHaloView = new View(context);
        pulseHaloView.setBackground(makeCircle(COLOR_RECORDING_HALO, 0, 0f));
        activePrimaryContainer.addView(
                pulseHaloView,
                new FrameLayout.LayoutParams(dp(48), dp(48), Gravity.CENTER));

        activePrimaryCircle = new FrameLayout(context);
        activePrimaryCircle.setBackground(recordingCircleDrawable);
        activePrimaryCircle.setElevation(dp(4));
        activePrimaryCircle.setClickable(true);

        stopGlyphView = new StopGlyphView(context);
        activePrimaryCircle.addView(
                stopGlyphView,
                new FrameLayout.LayoutParams(dp(18), dp(18), Gravity.CENTER));

        spinnerView = new SpinnerView(context);
        spinnerView.setVisibility(View.GONE);
        activePrimaryCircle.addView(
                spinnerView,
                new FrameLayout.LayoutParams(dp(26), dp(26), Gravity.CENTER));

        activePrimaryContainer.addView(
                activePrimaryCircle,
                new FrameLayout.LayoutParams(dp(48), dp(48), Gravity.CENTER));

        activePill.addView(activePrimaryContainer, new LinearLayout.LayoutParams(dp(50), dp(50)));

        // Center waveform + timer (recording)
        recordingInfoColumn = new LinearLayout(context);
        recordingInfoColumn.setOrientation(LinearLayout.VERTICAL);
        recordingInfoColumn.setGravity(Gravity.CENTER_HORIZONTAL);
        LinearLayout.LayoutParams infoLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT);
        infoLp.leftMargin = dp(10);
        infoLp.rightMargin = dp(10);

        waveformView = new WaveformView(context);
        recordingInfoColumn.addView(waveformView, new LinearLayout.LayoutParams(dp(64), dp(22)));

        timerView = new TextView(context);
        timerView.setTextColor(COLOR_TEXT_PRIMARY);
        timerView.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11f);
        timerView.setTypeface(Typeface.MONOSPACE, Typeface.BOLD);
        timerView.setText("0:00 / 3:00");
        LinearLayout.LayoutParams timerLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT);
        timerLp.topMargin = dp(2);
        recordingInfoColumn.addView(timerView, timerLp);

        activePill.addView(recordingInfoColumn, infoLp);

        // Center processing text
        processingLabel = new TextView(context);
        processingLabel.setText("در حال تبدیل…");
        processingLabel.setTextColor(COLOR_TEXT_PRIMARY);
        processingLabel.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f);
        processingLabel.setTextDirection(View.TEXT_DIRECTION_RTL);
        processingLabel.setVisibility(View.GONE);
        LinearLayout.LayoutParams procLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT);
        procLp.leftMargin = dp(10);
        procLp.rightMargin = dp(10);
        activePill.addView(processingLabel, procLp);

        // Cancel button (explicit cancel for both recording and processing)
        cancelButton = new FrameLayout(context);
        cancelButton.setBackground(makeCircle(COLOR_CANCEL_BG, COLOR_CANCEL_STROKE, 1f));
        cancelButton.setContentDescription("لغو ضبط");
        cancelButton.setClickable(true);
        CloseGlyphView cancelCross = new CloseGlyphView(context, dp(12), dp(2f));
        cancelButton.addView(cancelCross, new FrameLayout.LayoutParams(dp(16), dp(16), Gravity.CENTER));
        cancelButton.setOnClickListener(v -> {
            if (callbacks != null) {
                callbacks.onCancelClicked();
            }
        });

        activePill.addView(cancelButton, new LinearLayout.LayoutParams(dp(36), dp(36)));

        attachDragOrClickTouch(activePrimaryCircle, () -> {
            if (callbacks != null) {
                callbacks.onPrimaryMicClicked();
            }
        });
        attachDragOrClickTouch(activePill, null);

        LinearLayout.LayoutParams pillLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT);
        pillLp.gravity = Gravity.RIGHT;
        pillLp.leftMargin = dp(PILL_SIDE_MARGIN_DP);
        pillLp.rightMargin = dp(PILL_SIDE_MARGIN_DP);
        rootContainer.addView(activePill, pillLp);

        // 4. Compact feedback banner anchored below the control so the bubble stays steady
        feedbackBanner = new LinearLayout(context);
        feedbackBanner.setOrientation(LinearLayout.HORIZONTAL);
        feedbackBanner.setGravity(Gravity.CENTER_VERTICAL);
        feedbackBanner.setBackground(makeRoundedRect(COLOR_FEEDBACK_BG, COLOR_PILL_STROKE, 1f, 16f));
        feedbackBanner.setElevation(dp(8));
        feedbackBanner.setPadding(dp(12), dp(7), dp(12), dp(7));
        feedbackBanner.setVisibility(View.GONE);
        feedbackBanner.setOnClickListener(v -> hideFeedbackNow());

        feedbackText = new TextView(context);
        feedbackText.setTextColor(COLOR_TEXT_PRIMARY);
        feedbackText.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f);
        feedbackText.setMaxLines(2);
        feedbackText.setMaxWidth(dp(220));
        feedbackText.setEllipsize(TextUtils.TruncateAt.END);
        feedbackText.setTextDirection(View.TEXT_DIRECTION_RTL);
        feedbackBanner.addView(feedbackText, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT));

        feedbackDot = new View(context);
        feedbackDot.setBackground(feedbackDotDrawable);
        LinearLayout.LayoutParams dotLp = new LinearLayout.LayoutParams(dp(8), dp(8));
        dotLp.leftMargin = dp(8);
        feedbackBanner.addView(feedbackDot, dotLp);

        LinearLayout.LayoutParams bannerLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT);
        bannerLp.topMargin = dp(8);
        bannerLp.leftMargin = dp(PILL_SIDE_MARGIN_DP);
        bannerLp.rightMargin = dp(PILL_SIDE_MARGIN_DP);
        bannerLp.gravity = Gravity.RIGHT;
        rootContainer.addView(feedbackBanner, bannerLp);
    }

    private BoundedMenuContainer buildActionMenu() {
        BoundedMenuContainer card = new BoundedMenuContainer(context);
        card.setBackground(makeRoundedRect(COLOR_MENU_BG, COLOR_MENU_STROKE, 1f, 16f));
        card.setElevation(dp(12));
        int pad = dp(MENU_CARD_PADDING_DP);
        card.setPadding(pad, pad, pad, pad);
        card.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        card.setClickable(true);
        card.setFocusable(false);
        card.setVisibility(View.GONE);
        card.setMaxDimensions(dp(MENU_MAX_WIDTH_DP), 0);

        menuScrollView = new ScrollView(context);
        menuScrollView.setOverScrollMode(View.OVER_SCROLL_NEVER);
        menuScrollView.setVerticalScrollBarEnabled(false);
        menuScrollView.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);

        menuItemsColumn = new LinearLayout(context);
        menuItemsColumn.setOrientation(LinearLayout.VERTICAL);
        menuItemsColumn.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        menuItemsColumn.setMinimumWidth(dp(MENU_MIN_WIDTH_DP) - pad * 2);

        ImageView dictateIcon = new ImageView(context);
        dictateIcon.setImageResource(R.drawable.ic_walkie_mic);
        dictateIcon.setColorFilter(COLOR_TEAL_ACCENT, PorterDuff.Mode.SRC_IN);
        dictateIcon.setScaleType(ImageView.ScaleType.FIT_CENTER);

        menuDictateRow = buildMenuRow(
                "تبدیل گفتار به متن",
                dictateIcon,
                COLOR_TEXT_PRIMARY,
                true,
                COLOR_MENU_RIPPLE_TEAL,
                COLOR_MENU_PRIMARY_BG,
                COLOR_MENU_PRIMARY_STROKE,
                () -> {
                    if (callbacks != null) {
                        callbacks.onPrimaryMicClicked();
                    }
                });
        menuItemsColumn.addView(menuDictateRow, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT));

        if (textActionsEnabled) {
            menuVoiceTranslateRow = buildMenuRow(
                    voiceTranslationTitle(),
                    new MenuGlyphView(context, MenuGlyphView.KIND_VOICE_TRANSLATE, COLOR_TEAL_ACCENT),
                    COLOR_TEXT_PRIMARY,
                    false,
                    COLOR_MENU_RIPPLE_TEAL,
                    0,
                    0,
                    () -> {
                        if (callbacks != null) {
                            callbacks.onVoiceTranslateClicked();
                        }
                    });
            addMenuRowWithTopGap(menuVoiceTranslateRow, dp(4));

            menuGrammarRow = buildMenuRow(
                    "اصلاح گرامر",
                    new MenuGlyphView(context, MenuGlyphView.KIND_GRAMMAR, COLOR_MENU_ICON_SECONDARY),
                    COLOR_TEXT_PRIMARY,
                    false,
                    COLOR_MENU_RIPPLE_LIGHT,
                    0,
                    0,
                    () -> {
                        if (callbacks != null) {
                            callbacks.onTextAction(TEXT_ACTION_GRAMMAR);
                        }
                    });
            addMenuRowWithTopGap(menuGrammarRow, dp(4));

            menuFormalRow = buildMenuRow(
                    "رسمی‌تر",
                    new MenuGlyphView(context, MenuGlyphView.KIND_FORMAL, COLOR_MENU_ICON_SECONDARY),
                    COLOR_TEXT_PRIMARY,
                    false,
                    COLOR_MENU_RIPPLE_LIGHT,
                    0,
                    0,
                    () -> {
                        if (callbacks != null) {
                            callbacks.onTextAction(TEXT_ACTION_FORMAL);
                        }
                    });
            addMenuRowWithTopGap(menuFormalRow, dp(2));

            menuTranslateRow = buildMenuRow(
                    translationTitle(),
                    new MenuGlyphView(context, MenuGlyphView.KIND_TRANSLATE, COLOR_MENU_ICON_SECONDARY),
                    COLOR_TEXT_PRIMARY,
                    false,
                    COLOR_MENU_RIPPLE_LIGHT,
                    0,
                    0,
                    () -> {
                        if (callbacks != null) {
                            callbacks.onTextAction(TEXT_ACTION_TRANSLATE);
                        }
                    });
            addMenuRowWithTopGap(menuTranslateRow, dp(2));
        } else {
            menuVoiceTranslateRow = null;
            menuGrammarRow = null;
            menuFormalRow = null;
            menuTranslateRow = null;
        }

        View divider = new View(context);
        divider.setBackgroundColor(COLOR_MENU_DIVIDER);
        LinearLayout.LayoutParams dividerLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, Math.max(1, dp(1)));
        dividerLp.leftMargin = dp(8);
        dividerLp.rightMargin = dp(8);
        dividerLp.topMargin = dp(4);
        dividerLp.bottomMargin = dp(4);
        menuItemsColumn.addView(divider, dividerLp);

        menuCloseRow = buildMenuRow(
                "بستن واکی",
                new MenuGlyphView(context, MenuGlyphView.KIND_CLOSE, COLOR_MENU_CLOSE),
                COLOR_MENU_CLOSE,
                false,
                COLOR_MENU_RIPPLE_CLOSE,
                0,
                0,
                () -> {
                    if (callbacks != null) {
                        callbacks.onStopServiceClicked();
                    }
                });
        menuItemsColumn.addView(menuCloseRow, new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT));

        menuScrollView.addView(menuItemsColumn, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT));
        card.addView(menuScrollView, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT));
        return card;
    }

    private void addMenuRowWithTopGap(LinearLayout row, int topGapPx) {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT);
        lp.topMargin = topGapPx;
        menuItemsColumn.addView(row, lp);
    }

    private LinearLayout buildMenuRow(
            String label,
            View iconView,
            int textColor,
            boolean emphasized,
            int rippleColor,
            int bgFillColor,
            int bgStrokeColor,
            Runnable action) {
        LinearLayout row = new LinearLayout(context);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setMinimumHeight(dp(38));
        row.setPadding(dp(10), dp(7), dp(10), dp(7));
        row.setClickable(true);
        row.setFocusable(false);
        row.setContentDescription(label);
        row.setBackground(makeRowBackground(rippleColor, bgFillColor, bgStrokeColor));

        FrameLayout iconSlot = new FrameLayout(context);
        if (emphasized) {
            iconSlot.setBackground(makeCircle(COLOR_MENU_ICON_BADGE, 0, 0f));
        }
        iconSlot.addView(iconView, new FrameLayout.LayoutParams(
                dp(16), dp(16), Gravity.CENTER));
        row.addView(iconSlot, new LinearLayout.LayoutParams(dp(24), dp(24)));

        TextView labelView = new TextView(context);
        labelView.setText(label);
        labelView.setTextColor(textColor);
        labelView.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13f);
        WalkieUi.Fonts fonts = WalkieUi.Fonts.load(context);
        labelView.setTypeface(emphasized ? fonts.bold : fonts.medium);
        labelView.setMaxLines(2);
        labelView.setEllipsize(TextUtils.TruncateAt.END);
        labelView.setTextDirection(View.TEXT_DIRECTION_RTL);
        labelView.setGravity(Gravity.RIGHT | Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams labelLp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
                1f);
        labelLp.rightMargin = dp(8);
        row.addView(labelView, labelLp);

        row.setOnClickListener(v -> {
            boolean wasAttached = attached;
            collapseMenu();
            if (wasAttached && !attached) {
                return;
            }
            if (action != null) {
                action.run();
            }
        });
        return row;
    }

    private Drawable makeRowBackground(int rippleColor, int fillColor, int strokeColor) {
        Drawable content = fillColor != 0
                ? makeRoundedRect(fillColor, strokeColor, strokeColor != 0 ? 1f : 0f, 10f)
                : null;
        GradientDrawable mask = makeRoundedRect(Color.WHITE, 0, 0f, 10f);
        return new RippleDrawable(ColorStateList.valueOf(rippleColor), content, mask);
    }

    private void attachIdleBubbleTouch(View target) {
        target.setOnClickListener(v -> handleIdleBubbleClick());
        target.setOnLongClickListener(v -> {
            if (!attached || currentPhase != DictationState.Phase.IDLE || menuExpanded) {
                return false;
            }
            expandMenu();
            return true;
        });
        target.setOnTouchListener(new View.OnTouchListener() {
            private float downRawX;
            private float downRawY;
            private int startX;
            private int startY;
            private boolean dragging;
            private boolean longPressTriggered;
            private Rect dragSafeRect;
            private int dragWidth;
            private int dragHeight;

            @Override
            public boolean onTouch(View v, MotionEvent event) {
                if (!attached || layoutParams == null || rootContainer == null) {
                    return false;
                }
                switch (event.getActionMasked()) {
                    case MotionEvent.ACTION_DOWN:
                        cancelSnapAnimator();
                        cancelPendingIdleLongPress();
                        downRawX = event.getRawX();
                        downRawY = event.getRawY();
                        startX = layoutParams.x;
                        startY = layoutParams.y;
                        dragging = false;
                        longPressTriggered = false;
                        dragSafeRect = null;
                        v.setScaleX(0.94f);
                        v.setScaleY(0.94f);
                        if (currentPhase == DictationState.Phase.IDLE && !menuExpanded) {
                            Runnable longPress = () -> {
                                pendingIdleLongPress = null;
                                if (!attached
                                        || dragging
                                        || currentPhase != DictationState.Phase.IDLE
                                        || menuExpanded) {
                                    return;
                                }
                                longPressTriggered = true;
                                if (idleBubble != null) {
                                    idleBubble.setScaleX(1f);
                                    idleBubble.setScaleY(1f);
                                    idleBubble.performHapticFeedback(
                                            HapticFeedbackConstants.LONG_PRESS);
                                }
                                expandMenu();
                            };
                            pendingIdleLongPress = longPress;
                            mainHandler.postDelayed(
                                    longPress, ViewConfiguration.getLongPressTimeout());
                        }
                        return true;

                    case MotionEvent.ACTION_MOVE:
                        float dx = event.getRawX() - downRawX;
                        float dy = event.getRawY() - downRawY;
                        if (!dragging && (Math.abs(dx) > touchSlop || Math.abs(dy) > touchSlop)) {
                            cancelPendingIdleLongPress();
                            dragging = true;
                            if (menuExpanded) {
                                collapseMenu();
                                if (!attached || layoutParams == null) {
                                    dragging = false;
                                    return true;
                                }
                                // Re-anchor drag to the collapsed bubble position so it moves smoothly.
                                startX = layoutParams.x;
                                startY = layoutParams.y;
                                downRawX = event.getRawX();
                                downRawY = event.getRawY();
                                dx = 0f;
                                dy = 0f;
                            }
                            dragSafeRect = getSafeRect();
                            measureOverlaySize(overlaySizeScratch, true);
                            dragWidth = overlaySizeScratch[0];
                            dragHeight = overlaySizeScratch[1];
                        }
                        if (dragging) {
                            Rect safe = dragSafeRect != null ? dragSafeRect : getSafeRect();
                            int newX = clamp(
                                    Math.round(startX + dx),
                                    safe.left,
                                    Math.max(safe.left, safe.right - dragWidth));
                            int newY = clamp(
                                    Math.round(startY + dy),
                                    safe.top,
                                    Math.max(safe.top, safe.bottom - dragHeight));
                            if (newX != layoutParams.x || newY != layoutParams.y) {
                                layoutParams.x = newX;
                                layoutParams.y = newY;
                                preferredY = newY;
                                updateViewLayoutSafe();
                            }
                        }
                        return true;

                    case MotionEvent.ACTION_UP:
                        cancelPendingIdleLongPress();
                        v.setScaleX(1f);
                        v.setScaleY(1f);
                        dragSafeRect = null;
                        if (dragging) {
                            dragging = false;
                            longPressTriggered = false;
                            snapToNearestHorizontalEdge();
                        } else if (longPressTriggered) {
                            longPressTriggered = false;
                        } else {
                            v.performClick();
                        }
                        return true;

                    case MotionEvent.ACTION_CANCEL:
                        cancelPendingIdleLongPress();
                        v.setScaleX(1f);
                        v.setScaleY(1f);
                        dragSafeRect = null;
                        longPressTriggered = false;
                        if (dragging) {
                            dragging = false;
                            snapToNearestHorizontalEdge();
                        }
                        return true;

                    default:
                        return false;
                }
            }
        });
    }

    private void attachDragOrClickTouch(View target, Runnable onClick) {
        if (onClick != null) {
            target.setOnClickListener(v -> onClick.run());
        }
        target.setOnTouchListener(new View.OnTouchListener() {
            private float downRawX;
            private float downRawY;
            private int startX;
            private int startY;
            private boolean dragging;
            private Rect dragSafeRect;
            private int dragWidth;
            private int dragHeight;

            @Override
            public boolean onTouch(View v, MotionEvent event) {
                if (!attached || layoutParams == null || rootContainer == null) {
                    return false;
                }
                switch (event.getActionMasked()) {
                    case MotionEvent.ACTION_DOWN:
                        cancelSnapAnimator();
                        downRawX = event.getRawX();
                        downRawY = event.getRawY();
                        startX = layoutParams.x;
                        startY = layoutParams.y;
                        dragging = false;
                        dragSafeRect = null;
                        v.setScaleX(0.95f);
                        v.setScaleY(0.95f);
                        return true;

                    case MotionEvent.ACTION_MOVE:
                        float dx = event.getRawX() - downRawX;
                        float dy = event.getRawY() - downRawY;
                        if (!dragging && (Math.abs(dx) > touchSlop || Math.abs(dy) > touchSlop)) {
                            dragging = true;
                            dragSafeRect = getSafeRect();
                            measureOverlaySize(overlaySizeScratch, false);
                            dragWidth = overlaySizeScratch[0];
                            dragHeight = overlaySizeScratch[1];
                        }
                        if (dragging) {
                            Rect safe = dragSafeRect != null ? dragSafeRect : getSafeRect();
                            int newX = clamp(
                                    Math.round(startX + dx),
                                    safe.left,
                                    Math.max(safe.left, safe.right - dragWidth));
                            int newY = clamp(
                                    Math.round(startY + dy),
                                    safe.top,
                                    Math.max(safe.top, safe.bottom - dragHeight));
                            if (newX != layoutParams.x || newY != layoutParams.y) {
                                layoutParams.x = newX;
                                layoutParams.y = newY;
                                preferredY = newY;
                                updateViewLayoutSafe();
                            }
                        }
                        return true;

                    case MotionEvent.ACTION_UP:
                        v.setScaleX(1f);
                        v.setScaleY(1f);
                        dragSafeRect = null;
                        if (dragging) {
                            dragging = false;
                            snapToNearestHorizontalEdge();
                        } else if (onClick != null) {
                            v.performClick();
                        }
                        return true;

                    case MotionEvent.ACTION_CANCEL:
                        v.setScaleX(1f);
                        v.setScaleY(1f);
                        dragSafeRect = null;
                        if (dragging) {
                            dragging = false;
                            snapToNearestHorizontalEdge();
                        }
                        return true;

                    default:
                        return false;
                }
            }
        });
    }

    private void snapToNearestHorizontalEdge() {
        if (!attached || layoutParams == null) {
            return;
        }
        Rect bounds = getScreenBounds();
        Rect safe = getSafeRect();
        measureOverlaySize(overlaySizeScratch, false);
        int w = overlaySizeScratch[0];
        int h = overlaySizeScratch[1];

        int centerX = layoutParams.x + w / 2;
        dockedRight = centerX >= (bounds.width() / 2);
        updateAlignmentForDockSide();

        int targetX = dockedRight ? Math.max(safe.left, safe.right - w) : safe.left;
        int targetY = clamp(layoutParams.y, safe.top, Math.max(safe.top, safe.bottom - h));
        boolean yChanged = targetY != layoutParams.y;
        layoutParams.y = targetY;
        preferredY = targetY;

        cancelSnapAnimator();
        if (layoutParams.x == targetX) {
            if (yChanged) {
                updateViewLayoutSafe();
            }
            return;
        }
        snapAnimator = ValueAnimator.ofInt(layoutParams.x, targetX);
        snapAnimator.setDuration(180L);
        snapAnimator.setInterpolator(new DecelerateInterpolator());
        snapAnimator.addUpdateListener(anim -> {
            if (!attached || layoutParams == null) {
                return;
            }
            int nextX = (Integer) anim.getAnimatedValue();
            if (nextX != layoutParams.x) {
                layoutParams.x = nextX;
                updateViewLayoutSafe();
            }
        });
        snapAnimator.start();
    }

    private void updateAlignmentForDockSide() {
        if (rootContainer == null) {
            return;
        }
        int gravity = dockedRight ? Gravity.RIGHT : Gravity.LEFT;
        setChildGravity(feedbackBanner, gravity);
        setChildGravity(idleBubble, gravity);
        setChildGravity(actionMenu, gravity);
        setChildGravity(activePill, gravity);
    }

    private void syncMenuChildOrder(boolean placeAbove) {
        if (rootContainer == null || idleBubble == null || actionMenu == null) {
            return;
        }
        int bubbleIndex = rootContainer.indexOfChild(idleBubble);
        int menuIndex = rootContainer.indexOfChild(actionMenu);
        if (bubbleIndex < 0 || menuIndex < 0) {
            return;
        }
        boolean currentlyAbove = menuIndex < bubbleIndex;
        if (currentlyAbove != placeAbove) {
            // Move only actionMenu so idleBubble stays attached and active touch gestures survive.
            rootContainer.removeView(actionMenu);
            if (placeAbove) {
                rootContainer.addView(actionMenu, bubbleIndex);
            } else {
                int newBubbleIndex = rootContainer.indexOfChild(idleBubble);
                rootContainer.addView(actionMenu, newBubbleIndex + 1);
            }
        }
        LinearLayout.LayoutParams menuLp = (LinearLayout.LayoutParams) actionMenu.getLayoutParams();
        if (menuLp != null) {
            int gap = dp(MENU_GAP_DP);
            int desiredTop = placeAbove ? 0 : gap;
            int desiredBottom = placeAbove ? gap : 0;
            if (menuLp.topMargin != desiredTop || menuLp.bottomMargin != desiredBottom) {
                menuLp.topMargin = desiredTop;
                menuLp.bottomMargin = desiredBottom;
                actionMenu.setLayoutParams(menuLp);
            }
        }
    }

    private static void setChildGravity(View child, int gravity) {
        if (child == null) {
            return;
        }
        LinearLayout.LayoutParams lp = (LinearLayout.LayoutParams) child.getLayoutParams();
        if (lp != null && lp.gravity != gravity) {
            lp.gravity = gravity;
            child.setLayoutParams(lp);
        }
    }

    private void scheduleReposition() {
        if (!attached || repositionScheduled) {
            return;
        }
        repositionScheduled = true;
        mainHandler.post(repositionRunnable);
    }

    private void repositionWithinSafeBounds(boolean forceLayoutUpdate) {
        if (!attached || layoutParams == null || rootContainer == null) {
            return;
        }
        Rect safe = getSafeRect();
        int idleH = dp(IDLE_BUBBLE_TOUCH_DP);
        int menuGap = dp(MENU_GAP_DP);
        int menuH = 0;
        int clampedAnchorY = 0;

        boolean showingMenu = menuExpanded
                && currentPhase == DictationState.Phase.IDLE
                && actionMenu != null
                && actionMenu.getVisibility() == View.VISIBLE;
        if (showingMenu) {
            int horizontalPad = dp(MENU_SIDE_MARGIN_DP) * 2;
            int availableW = Math.max(dp(96), safe.width() - horizontalPad);
            int maxMenuW = Math.min(dp(MENU_MAX_WIDTH_DP), availableW);
            int availableMenuH = Math.max(dp(44), safe.height() - idleH - menuGap);
            int minMenuW = Math.min(dp(MENU_MIN_WIDTH_DP), maxMenuW);
            if (menuItemsColumn != null) {
                int innerMin = Math.max(0, minMenuW - dp(MENU_CARD_PADDING_DP) * 2);
                if (menuItemsColumn.getMinimumWidth() != innerMin) {
                    menuItemsColumn.setMinimumWidth(innerMin);
                }
            }
            actionMenu.setMaxDimensions(maxMenuW, availableMenuH);
            actionMenu.measure(
                    View.MeasureSpec.makeMeasureSpec(maxMenuW, View.MeasureSpec.AT_MOST),
                    View.MeasureSpec.makeMeasureSpec(availableMenuH, View.MeasureSpec.AT_MOST));
            int menuW = actionMenu.getMeasuredWidth();
            menuH = actionMenu.getMeasuredHeight();

            int anchorY = preferredY >= 0 ? preferredY : layoutParams.y;
            clampedAnchorY = clamp(anchorY, safe.top, Math.max(safe.top, safe.bottom - idleH));
            int spaceBelow = safe.bottom - (clampedAnchorY + idleH);
            int spaceAbove = clampedAnchorY - safe.top;
            boolean placeAbove = (spaceBelow < menuH + menuGap) && (spaceAbove > spaceBelow);
            menuAboveBubble = placeAbove;
            syncMenuChildOrder(placeAbove);
            actionMenu.setPivotX(dockedRight ? menuW : 0f);
            actionMenu.setPivotY(placeAbove ? menuH : 0f);
        } else {
            menuAboveBubble = false;
            syncMenuChildOrder(false);
        }

        measureOverlaySize(overlaySizeScratch, showingMenu || forceLayoutUpdate);
        int w = overlaySizeScratch[0];
        int h = overlaySizeScratch[1];

        int targetX = dockedRight ? Math.max(safe.left, safe.right - w) : safe.left;
        int targetY;
        if (showingMenu && menuAboveBubble) {
            int desiredTop = clampedAnchorY - (menuH + menuGap);
            targetY = clamp(desiredTop, safe.top, Math.max(safe.top, safe.bottom - h));
        } else {
            int desiredY = preferredY >= 0 ? preferredY : layoutParams.y;
            targetY = clamp(desiredY, safe.top, Math.max(safe.top, safe.bottom - h));
        }

        if (forceLayoutUpdate || layoutParams.x != targetX || layoutParams.y != targetY) {
            layoutParams.x = targetX;
            layoutParams.y = targetY;
            updateViewLayoutSafe();
        }
    }

    private Rect getScreenBounds() {
        WindowMetrics metrics = windowManager.getCurrentWindowMetrics();
        return metrics.getBounds();
    }

    private Rect getSafeRect() {
        WindowMetrics metrics = windowManager.getCurrentWindowMetrics();
        Rect bounds = metrics.getBounds();
        WindowInsets windowInsets = metrics.getWindowInsets();

        Insets sysBars = lastSystemBarInsets != null
                ? lastSystemBarInsets
                : windowInsets.getInsetsIgnoringVisibility(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
        Insets metricIme = windowInsets.getInsets(WindowInsets.Type.ime());
        int imeBottom = Math.max(lastImeInsets.bottom, metricIme.bottom);
        int bottomInset = Math.max(sysBars.bottom, imeBottom);

        int left = sysBars.left;
        int top = sysBars.top + verticalMarginPx;
        int right = Math.max(left + dp(IDLE_BUBBLE_TOUCH_DP), bounds.width() - sysBars.right);
        int bottom = Math.max(
                top + dp(IDLE_BUBBLE_TOUCH_DP),
                bounds.height() - bottomInset - verticalMarginPx);
        return new Rect(left, top, right, bottom);
    }

    private void measureOverlaySize(int[] outSize) {
        measureOverlaySize(outSize, false);
    }

    private void measureOverlaySize(int[] outSize, boolean forceMeasure) {
        if (rootContainer == null) {
            outSize[0] = dp(IDLE_BUBBLE_TOUCH_DP);
            outSize[1] = dp(IDLE_BUBBLE_TOUCH_DP);
            return;
        }
        int w = rootContainer.getWidth();
        int h = rootContainer.getHeight();
        if (!forceMeasure && !rootContainer.isLayoutRequested() && w > 0 && h > 0) {
            outSize[0] = w;
            outSize[1] = h;
            return;
        }
        rootContainer.measure(
                View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED),
                View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED));
        outSize[0] = Math.max(dp(IDLE_BUBBLE_TOUCH_DP), rootContainer.getMeasuredWidth());
        outSize[1] = Math.max(dp(IDLE_BUBBLE_TOUCH_DP), rootContainer.getMeasuredHeight());
    }

    private void updateViewLayoutSafe() {
        if (!attached || windowManager == null || rootContainer == null || layoutParams == null) {
            return;
        }
        try {
            windowManager.updateViewLayout(rootContainer, layoutParams);
        } catch (IllegalArgumentException
                | IllegalStateException
                | SecurityException
                | WindowManager.BadTokenException ignored) {
            handleUnexpectedDetach(true);
        }
    }

    private void handleUnexpectedDetach(boolean attemptRemove) {
        if (!attached) {
            return;
        }
        View viewToRemove = rootContainer;
        attached = false;
        phaseApplied = false;
        repositionScheduled = false;
        menuExpanded = false;
        menuAboveBubble = false;
        pendingIdleLongPress = null;
        mainHandler.removeCallbacksAndMessages(null);
        stopAnimations();
        clearViewReferences();
        if (attemptRemove && viewToRemove != null) {
            removeViewSafely(viewToRemove);
        }
        if (!unexpectedDetachNotified) {
            unexpectedDetachNotified = true;
            if (callbacks != null) {
                callbacks.onOverlayDetachedUnexpectedly();
            }
        }
    }

    private void removeViewSafely(View view) {
        if (windowManager == null || view == null) {
            return;
        }
        try {
            windowManager.removeViewImmediate(view);
        } catch (IllegalArgumentException
                | IllegalStateException
                | SecurityException
                | WindowManager.BadTokenException ignored) {
            // Overlay permission may have been revoked or the view was already detached.
        }
    }

    private void handleWindowVisibilityChanged(boolean isVisible) {
        if (!isVisible) {
            if (menuExpanded) {
                collapseMenu();
            }
            if (pulseAnimator != null && pulseAnimator.isRunning()) {
                pulseAnimator.pause();
            }
        } else if (attached && currentPhase == DictationState.Phase.RECORDING) {
            if (pulseAnimator != null && pulseAnimator.isPaused()) {
                pulseAnimator.resume();
            } else if (pulseAnimator == null) {
                startPulseAnimation();
            }
        }
    }

    private void startPulseAnimation() {
        if (pulseHaloView == null) {
            return;
        }
        if (pulseAnimator != null) {
            if (pulseAnimator.isPaused()) {
                pulseAnimator.resume();
            } else if (!pulseAnimator.isRunning()) {
                pulseAnimator.start();
            }
            return;
        }
        PropertyValuesHolder scaleX = PropertyValuesHolder.ofFloat(View.SCALE_X, 1.0f, 1.26f);
        PropertyValuesHolder scaleY = PropertyValuesHolder.ofFloat(View.SCALE_Y, 1.0f, 1.26f);
        PropertyValuesHolder alpha = PropertyValuesHolder.ofFloat(View.ALPHA, 0.75f, 0.15f);
        pulseAnimator = ObjectAnimator.ofPropertyValuesHolder(pulseHaloView, scaleX, scaleY, alpha);
        pulseAnimator.setDuration(850L);
        pulseAnimator.setRepeatCount(ValueAnimator.INFINITE);
        pulseAnimator.setRepeatMode(ValueAnimator.REVERSE);
        pulseAnimator.start();
    }

    private void stopPulseAnimation() {
        if (pulseAnimator != null) {
            pulseAnimator.cancel();
            pulseAnimator = null;
        }
        if (pulseHaloView != null) {
            pulseHaloView.setScaleX(1f);
            pulseHaloView.setScaleY(1f);
            pulseHaloView.setAlpha(0f);
        }
    }

    private void cancelSnapAnimator() {
        if (snapAnimator != null) {
            snapAnimator.cancel();
            snapAnimator = null;
        }
    }

    private void stopAnimations() {
        stopPulseAnimation();
        cancelSnapAnimator();
        if (actionMenu != null) {
            actionMenu.animate().cancel();
        }
        if (feedbackBanner != null) {
            feedbackBanner.animate().cancel();
        }
        if (spinnerView != null) {
            spinnerView.setSpinning(false);
        }
    }

    private final class OverlayRootLayout extends LinearLayout {
        private final TouchGuard touchGuard = new TouchGuard();

        OverlayRootLayout(Context context) {
            super(context);
        }

        @Override
        public boolean dispatchTouchEvent(MotionEvent event) {
            if (event.getActionMasked() == MotionEvent.ACTION_OUTSIDE) {
                if (menuExpanded) {
                    collapseMenu();
                }
                return false;
            }
            return touchGuard.dispatch(event, super::dispatchTouchEvent);
        }

        @Override
        public boolean onTouchEvent(MotionEvent event) {
            if (!menuExpanded) {
                return false;
            }
            int action = event.getActionMasked();
            if (action == MotionEvent.ACTION_DOWN) {
                return true;
            }
            if (action == MotionEvent.ACTION_UP) {
                collapseMenu();
                return true;
            }
            return false;
        }

        @Override
        public void onVisibilityAggregated(boolean isVisible) {
            super.onVisibilityAggregated(isVisible);
            handleWindowVisibilityChanged(isVisible);
        }
    }

    /** FrameLayout that constrains its measured width and height for compact / small-screen menus. */
    private static final class BoundedMenuContainer extends FrameLayout {
        private int maxWidthPx;
        private int maxHeightPx;

        BoundedMenuContainer(Context context) {
            super(context);
        }

        void setMaxDimensions(int maxWidthPx, int maxHeightPx) {
            if (this.maxWidthPx != maxWidthPx || this.maxHeightPx != maxHeightPx) {
                this.maxWidthPx = maxWidthPx;
                this.maxHeightPx = maxHeightPx;
                requestLayout();
            }
        }

        @Override
        protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
            int constrainedW = constrainMeasureSpec(widthMeasureSpec, maxWidthPx);
            int constrainedH = constrainMeasureSpec(heightMeasureSpec, maxHeightPx);
            super.onMeasure(constrainedW, constrainedH);
        }

        private static int constrainMeasureSpec(int spec, int maxPx) {
            if (maxPx <= 0) {
                return spec;
            }
            int mode = MeasureSpec.getMode(spec);
            int size = MeasureSpec.getSize(spec);
            if (mode == MeasureSpec.UNSPECIFIED) {
                return MeasureSpec.makeMeasureSpec(maxPx, MeasureSpec.AT_MOST);
            }
            if (size > maxPx) {
                return MeasureSpec.makeMeasureSpec(maxPx, mode);
            }
            return spec;
        }
    }

    private GradientDrawable makeCircle(int fillColor, int strokeColor, float strokeDp) {
        GradientDrawable d = new GradientDrawable();
        d.setShape(GradientDrawable.OVAL);
        d.setColor(fillColor);
        if (strokeDp > 0f && strokeColor != 0) {
            d.setStroke(Math.max(1, Math.round(strokeDp * density)), strokeColor);
        }
        return d;
    }

    private GradientDrawable makeRoundedRect(int fillColor, int strokeColor, float strokeDp, float radiusDp) {
        GradientDrawable d = new GradientDrawable();
        d.setShape(GradientDrawable.RECTANGLE);
        d.setColor(fillColor);
        d.setCornerRadius(radiusDp * density);
        if (strokeDp > 0f && strokeColor != 0) {
            d.setStroke(Math.max(1, Math.round(strokeDp * density)), strokeColor);
        }
        return d;
    }

    private int dp(float value) {
        return Math.round(value * density);
    }

    private static int clamp(int value, int min, int max) {
        return Math.max(min, Math.min(value, max));
    }

    /** Crisp 16dp vector glyphs for quick-menu actions without external icon dependencies. */
    private static final class MenuGlyphView extends View {
        static final int KIND_GRAMMAR = 1;
        static final int KIND_FORMAL = 2;
        static final int KIND_TRANSLATE = 3;
        static final int KIND_CLOSE = 4;
        static final int KIND_VOICE_TRANSLATE = 5;

        private final int kind;
        private final Paint strokePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint fillPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF oval = new RectF();
        private final Path path = new Path();

        MenuGlyphView(Context context, int kind, int color) {
            super(context);
            this.kind = kind;
            float stroke = context.getResources().getDisplayMetrics().density * 1.55f;
            strokePaint.setColor(color);
            strokePaint.setStyle(Paint.Style.STROKE);
            strokePaint.setStrokeWidth(stroke);
            strokePaint.setStrokeCap(Paint.Cap.ROUND);
            strokePaint.setStrokeJoin(Paint.Join.ROUND);

            fillPaint.setColor(color);
            fillPaint.setStyle(Paint.Style.FILL);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            float w = getWidth();
            float h = getHeight();
            if (w <= 0f || h <= 0f) {
                return;
            }
            float s = Math.min(w, h);
            float ox = (w - s) * 0.5f;
            float oy = (h - s) * 0.5f;

            switch (kind) {
                case KIND_GRAMMAR:
                    // Text lines + verification checkmark
                    canvas.drawLine(ox + s * 0.16f, oy + s * 0.28f, ox + s * 0.84f, oy + s * 0.28f, strokePaint);
                    canvas.drawLine(ox + s * 0.16f, oy + s * 0.52f, ox + s * 0.54f, oy + s * 0.52f, strokePaint);
                    path.reset();
                    path.moveTo(ox + s * 0.48f, oy + s * 0.72f);
                    path.lineTo(ox + s * 0.62f, oy + s * 0.84f);
                    path.lineTo(ox + s * 0.86f, oy + s * 0.56f);
                    canvas.drawPath(path, strokePaint);
                    break;

                case KIND_FORMAL:
                    // Refined 4-point sparkle + small accent star
                    float cx = ox + s * 0.46f;
                    float cy = oy + s * 0.52f;
                    float r = s * 0.34f;
                    float inner = r * 0.28f;
                    path.reset();
                    path.moveTo(cx, cy - r);
                    path.quadTo(cx + inner, cy - inner, cx + r, cy);
                    path.quadTo(cx + inner, cy + inner, cx, cy + r);
                    path.quadTo(cx - inner, cy + inner, cx - r, cy);
                    path.quadTo(cx - inner, cy - inner, cx, cy - r);
                    path.close();
                    canvas.drawPath(path, strokePaint);
                    canvas.drawCircle(ox + s * 0.80f, oy + s * 0.24f, s * 0.08f, fillPaint);
                    break;

                case KIND_TRANSLATE:
                    // Clean globe with meridian and equator
                    float pad = s * 0.14f;
                    oval.set(ox + pad, oy + pad, ox + s - pad, oy + s - pad);
                    canvas.drawOval(oval, strokePaint);
                    oval.set(ox + s * 0.33f, oy + pad, ox + s * 0.67f, oy + s - pad);
                    canvas.drawOval(oval, strokePaint);
                    canvas.drawLine(ox + pad, oy + s * 0.5f, ox + s - pad, oy + s * 0.5f, strokePaint);
                    break;

                case KIND_VOICE_TRANSLATE:
                    // Compact microphone capsule + sound-to-translation globe arc
                    oval.set(ox + s * 0.16f, oy + s * 0.14f, ox + s * 0.44f, oy + s * 0.56f);
                    canvas.drawRoundRect(oval, s * 0.14f, s * 0.14f, strokePaint);
                    oval.set(ox + s * 0.08f, oy + s * 0.28f, ox + s * 0.52f, oy + s * 0.68f);
                    canvas.drawArc(oval, 0f, 180f, false, strokePaint);
                    canvas.drawLine(ox + s * 0.30f, oy + s * 0.68f, ox + s * 0.30f, oy + s * 0.84f, strokePaint);
                    // Small globe beside the mic
                    float gPad = s * 0.52f;
                    oval.set(ox + gPad, oy + s * 0.36f, ox + s * 0.90f, oy + s * 0.74f);
                    canvas.drawOval(oval, strokePaint);
                    canvas.drawLine(ox + gPad, oy + s * 0.55f, ox + s * 0.90f, oy + s * 0.55f, strokePaint);
                    canvas.drawLine(ox + s * 0.71f, oy + s * 0.36f, ox + s * 0.71f, oy + s * 0.74f, strokePaint);
                    break;

                case KIND_CLOSE:
                default:
                    float half = s * 0.28f;
                    float midX = w * 0.5f;
                    float midY = h * 0.5f;
                    canvas.drawLine(midX - half, midY - half, midX + half, midY + half, strokePaint);
                    canvas.drawLine(midX + half, midY - half, midX - half, midY + half, strokePaint);
                    break;
            }
        }
    }

    /** Crisp white rounded-square Stop icon. */
    private static final class StopGlyphView extends View {
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF rect = new RectF();

        StopGlyphView(Context context) {
            super(context);
            paint.setColor(Color.WHITE);
            paint.setStyle(Paint.Style.FILL);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            float inset = getWidth() * 0.14f;
            float radius = getWidth() * 0.22f;
            rect.set(inset, inset, getWidth() - inset, getHeight() - inset);
            canvas.drawRoundRect(rect, radius, radius, paint);
        }
    }

    /** Crisp white X glyph for cancel buttons. */
    private static final class CloseGlyphView extends View {
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final float sizePx;

        CloseGlyphView(Context context, float sizePx, float strokeWidthPx) {
            super(context);
            this.sizePx = sizePx;
            paint.setColor(Color.WHITE);
            paint.setStyle(Paint.Style.STROKE);
            paint.setStrokeWidth(strokeWidthPx);
            paint.setStrokeCap(Paint.Cap.ROUND);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            float half = Math.min(sizePx, Math.min(getWidth(), getHeight())) * 0.36f;
            float cx = getWidth() * 0.5f;
            float cy = getHeight() * 0.5f;
            canvas.drawLine(cx - half, cy - half, cx + half, cy + half, paint);
            canvas.drawLine(cx + half, cy - half, cx - half, cy + half, paint);
        }
    }

    /** Smooth 5-bar live audio waveform driven by real microphone RMS amplitude. */
    private static final class WaveformView extends View {
        private static final int BAR_COUNT = 5;
        private static final float[] WEIGHTS = {0.55f, 0.85f, 1.0f, 0.80f, 0.50f};

        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF barRect = new RectF();
        private final float[] bars = new float[BAR_COUNT];

        WaveformView(Context context) {
            super(context);
            paint.setColor(0xFFFCA5A5);
            paint.setStyle(Paint.Style.FILL);
            reset();
        }

        private static final float BASELINE_BAR = 0.16f;
        private static final float CHANGE_EPSILON = 0.004f;
        private static final float SNAP_BASELINE_EPSILON = 0.005f;

        void reset() {
            boolean changed = false;
            for (int i = 0; i < BAR_COUNT; i++) {
                if (bars[i] != BASELINE_BAR) {
                    bars[i] = BASELINE_BAR;
                    changed = true;
                }
            }
            if (changed) {
                invalidate();
            }
        }

        void pushLevel(float level) {
            float clamped = Math.max(0f, Math.min(1f, level));
            boolean changed = false;
            // Shift history slightly and modulate by bar weight so all 5 bars feel alive.
            for (int i = 0; i < BAR_COUNT - 1; i++) {
                float prev = bars[i];
                float shifted = prev * 0.55f + bars[i + 1] * 0.45f;
                float target = BASELINE_BAR + clamped * 0.84f * WEIGHTS[i];
                float next = Math.max(BASELINE_BAR, Math.min(1f, shifted * 0.5f + target * 0.5f));
                if (clamped == 0f && next - BASELINE_BAR < SNAP_BASELINE_EPSILON) {
                    next = BASELINE_BAR;
                }
                if (Math.abs(next - prev) >= CHANGE_EPSILON || (next == BASELINE_BAR && prev != BASELINE_BAR)) {
                    changed = true;
                }
                bars[i] = next;
            }
            float prevLast = bars[BAR_COUNT - 1];
            float newest = BASELINE_BAR + clamped * 0.84f;
            float shiftedLast = prevLast * 0.35f + newest * 0.65f;
            float targetLast = BASELINE_BAR + clamped * 0.84f * WEIGHTS[BAR_COUNT - 1];
            float nextLast = Math.max(BASELINE_BAR, Math.min(1f, shiftedLast * 0.5f + targetLast * 0.5f));
            if (clamped == 0f && nextLast - BASELINE_BAR < SNAP_BASELINE_EPSILON) {
                nextLast = BASELINE_BAR;
            }
            if (Math.abs(nextLast - prevLast) >= CHANGE_EPSILON || (nextLast == BASELINE_BAR && prevLast != BASELINE_BAR)) {
                changed = true;
            }
            bars[BAR_COUNT - 1] = nextLast;
            if (changed) {
                invalidate();
            }
        }

        @Override
        protected void onDraw(Canvas canvas) {
            int w = getWidth();
            int h = getHeight();
            if (w <= 0 || h <= 0) {
                return;
            }
            float gap = w * 0.08f;
            float barWidth = (w - gap * (BAR_COUNT - 1)) / BAR_COUNT;
            float radius = barWidth * 0.5f;
            float cy = h * 0.5f;

            for (int i = 0; i < BAR_COUNT; i++) {
                float barHeight = Math.max(barWidth, h * bars[i]);
                float left = i * (barWidth + gap);
                barRect.set(left, cy - barHeight * 0.5f, left + barWidth, cy + barHeight * 0.5f);
                paint.setColor(i == 2 ? Color.WHITE : 0xFFFCA5A5);
                canvas.drawRoundRect(barRect, radius, radius, paint);
            }
        }
    }

    /** Lightweight rotating arc for the processing state using GPU view rotation. */
    private static final class SpinnerView extends View {
        private final Paint trackPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint arcPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF bounds = new RectF();
        private ObjectAnimator animator;
        private boolean spinning = false;

        SpinnerView(Context context) {
            super(context);
            float stroke = context.getResources().getDisplayMetrics().density * 2.5f;
            trackPaint.setColor(0x40FFFFFF);
            trackPaint.setStyle(Paint.Style.STROKE);
            trackPaint.setStrokeWidth(stroke);

            arcPaint.setColor(Color.WHITE);
            arcPaint.setStyle(Paint.Style.STROKE);
            arcPaint.setStrokeWidth(stroke);
            arcPaint.setStrokeCap(Paint.Cap.ROUND);
        }

        void setSpinning(boolean spinning) {
            this.spinning = spinning;
            if (spinning) {
                if (isAttachedToWindow() && getVisibility() == VISIBLE) {
                    startAnimator();
                }
            } else {
                stopAnimator();
            }
        }

        @Override
        public void onVisibilityAggregated(boolean isVisible) {
            super.onVisibilityAggregated(isVisible);
            if (isVisible && spinning) {
                startAnimator();
            } else if (!isVisible) {
                stopAnimator();
            }
        }

        @Override
        protected void onDetachedFromWindow() {
            stopAnimator();
            super.onDetachedFromWindow();
        }

        private void startAnimator() {
            if (animator == null) {
                float startDeg = getRotation();
                animator = ObjectAnimator.ofFloat(this, View.ROTATION, startDeg, startDeg + 360f);
                animator.setDuration(900L);
                animator.setRepeatCount(ValueAnimator.INFINITE);
                animator.setInterpolator(new LinearInterpolator());
                animator.start();
            }
        }

        private void stopAnimator() {
            if (animator != null) {
                animator.cancel();
                animator = null;
            }
        }

        @Override
        protected void onDraw(Canvas canvas) {
            float pad = arcPaint.getStrokeWidth();
            bounds.set(pad, pad, getWidth() - pad, getHeight() - pad);
            canvas.drawOval(bounds, trackPaint);
            canvas.drawArc(bounds, 0f, 110f, false, arcPaint);
        }
    }
}
