package app.walkie.android;

import android.app.KeyguardManager;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.graphics.Color;
import android.graphics.Insets;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.os.Handler;
import android.os.Looper;
import android.os.PersistableBundle;
import android.os.PowerManager;
import android.provider.Settings;
import android.text.BidiFormatter;
import android.text.TextDirectionHeuristics;
import android.util.DisplayMetrics;
import android.view.ContextThemeWrapper;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.WindowMetrics;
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
 * Non-focusable, secure ({@link WindowManager.LayoutParams#FLAG_SECURE}) compact
 * {@link WindowManager.LayoutParams#TYPE_APPLICATION_OVERLAY} card for Assisted selection editing
 * ({@code GRAMMAR}, {@code FORMAL}, or {@code TRANSLATE}).
 *
 * <p>Contract:
 * <ul>
 *   <li>Requires both {@link WalkiePrefs#isDirect(Context)} and
 *       {@link SmartTextPrefs#selectionEditing(Context)}, a configured API provider, unlocked
 *       interactive screen, overlay permission, and a valid captured {@link SelectedDraft}.</li>
 *   <li>Preserves the host app's focus and text selection via {@code FLAG_NOT_FOCUSABLE} and
 *       non-focusable, non-editable views.</li>
 *   <li>Default mode shows source text and provider disclosure with an explicit Send button, then
 *       a validated preview with Replace / Copy / Cancel.</li>
 *   <li>Instant replace (when explicitly opted in via {@link SmartTextPrefs#instantReplace(Context)})
 *       submits on mode tap and replaces only if the validated response arrives while the exact
 *       same selection, settings revision, consent, overlay permission, and unlocked screen remain
 *       valid.</li>
 *   <li>Never polls host text, never reads the clipboard (write-only on explicit Copy), filters
 *       obscured touches via {@link TouchGuard}, and never logs or persists user text.</li>
 * </ul>
 */
public final class SelectionOverlay {

    static final String TAG_ROOT = "selection-overlay-root";
    static final String TAG_TITLE = "selection-overlay-title";
    static final String TAG_MODE_PILL = "selection-overlay-mode-pill";
    static final String TAG_CLOSE = "selection-overlay-close";
    static final String TAG_DESTINATION = "selection-overlay-destination";
    static final String TAG_DISCLOSURE = "selection-overlay-disclosure";
    static final String TAG_SOURCE = "selection-overlay-source";
    static final String TAG_COUNTER = "selection-overlay-counter";
    static final String TAG_STATUS = "selection-overlay-status";
    static final String TAG_SEND = "selection-overlay-send";
    static final String TAG_PROGRESS = "selection-overlay-progress";
    static final String TAG_PROGRESS_LABEL = "selection-overlay-progress-label";
    static final String TAG_PREVIEW_CARD = "selection-overlay-preview-card";
    static final String TAG_PREVIEW_TEXT = "selection-overlay-preview-text";
    static final String TAG_REPLACE = "selection-overlay-replace";
    static final String TAG_COPY = "selection-overlay-copy";
    static final String TAG_CANCEL = "selection-overlay-cancel";
    static final String TAG_SCROLL = "selection-overlay-scroll";

    private static final int TONE_INFO = 0;
    private static final int TONE_SUCCESS = 1;
    private static final int TONE_WARNING = 2;
    private static final int TONE_ERROR = 3;

    private static final String LABEL_CLOSE = "بستن";
    private static final String LABEL_CANCEL = "لغو";
    private static final String LABEL_SOURCE = "متن انتخاب‌شده";
    private static final String LABEL_PREVIEW_TITLE = "پیش‌نمایش نتیجه";
    private static final String LABEL_REPLACE = "جایگزینی";
    private static final String LABEL_COPY = "کپی";
    private static final String LABEL_INSTANT_BADGE = "جایگزینی فوری";
    private static final String LABEL_MODE_GRAMMAR = "اصلاح گرامر";
    private static final String LABEL_MODE_FORMAL = "رسمی‌تر";
    private static final String LABEL_MODE_TRANSLATE = "ترجمه";
    private static final String LABEL_SEND_EDIT = "ارسال برای ویرایش";
    private static final String LABEL_SEND_TRANSLATE = "ارسال برای ترجمه";
    private static final String LABEL_DEST_FALLBACK = "سرور API تنظیم‌شده";
    private static final String LABEL_INFO_COPIED = "نتیجه در کلیپ‌بورد کپی شد.";
    private static final String LABEL_ERR_COPY_FAILED = "کپی در کلیپ‌بورد انجام نشد.";
    private static final String LABEL_ERR_STALE_SETTINGS =
            "تنظیمات تغییر کرده است. پنجره را ببندید و دوباره تلاش کنید.";
    private static final String LABEL_ERR_STALE_SELECTION =
            "کادر یا متن انتخاب‌شده تغییر کرده است. دوباره متن را انتخاب کنید.";
    private static final String LABEL_ERR_REPLACE_FAILED =
            "جایگزینی ممکن نشد یا متن انتخاب‌شده تغییر کرده است. می‌توانید نتیجه را کپی کنید یا ببندید.";
    private static final String LABEL_ERR_EMPTY_RESPONSE =
            "پاسخ معتبری از سرور دریافت نشد. دوباره تلاش کنید.";
    private static final String LABEL_ERR_AUTH =
            "دسترسی به سرور رد شد. کلید API را در تنظیمات واکی بررسی کنید.";
    private static final String LABEL_ERR_NOT_CONFIGURED =
            "سرور ویرایش متن تنظیم نشده است.";
    private static final String LABEL_ERR_RATE_LIMIT =
            "محدودیت درخواست سرور (۴۲۹). کمی صبر کنید و دوباره تلاش کنید.";
    private static final String LABEL_ERR_NOT_FOUND =
            "مسیر سرور یا نام مدل پیدا نشد. تنظیمات API را بررسی کنید.";
    private static final String LABEL_ERR_SERVER =
            "سرور موقتاً در دسترس نیست. کمی بعد دوباره تلاش کنید.";
    private static final String LABEL_ERR_TIMEOUT =
            "زمان پاسخ سرور به پایان رسید. اتصال اینترنت را بررسی کنید.";
    private static final String LABEL_ERR_OVERSIZED =
            "پاسخ سرور بیش از حد طولانی بود.";
    private static final String LABEL_ERR_GENERIC =
            "ویرایش متن انجام نشد. اتصال اینترنت و تنظیمات سرور را بررسی کنید.";

    interface DraftHandle {
        String text();

        boolean isCurrent(Context context);

        boolean replace(Context context, String replacement);
    }

    interface DraftProvider {
        DraftHandle capture(Context context);
    }

    interface Environment {
        boolean isDirect(Context context);

        boolean selectionEditing(Context context);

        boolean configured(Context context);

        long revision();

        boolean instantReplace(Context context);

        String url(Context context);

        String model(Context context);

        String translationLanguageLabel(Context context);

        String edit(Context context, String source, TextEditorClient.Mode mode, BooleanSupplier active)
                throws IOException;

        boolean canDrawOverlays(Context context);

        boolean isScreenUnlocked(Context context);
    }

    private static final DraftProvider DEFAULT_DRAFT_PROVIDER = context -> {
        SelectedDraft draft = SelectedDraft.capture(context);
        if (draft == null) {
            return null;
        }
        return new DraftHandle() {
            @Override
            public String text() {
                return draft.text();
            }

            @Override
            public boolean isCurrent(Context ctx) {
                return draft.isCurrent(ctx);
            }

            @Override
            public boolean replace(Context ctx, String replacement) {
                return draft.replace(ctx, replacement);
            }
        };
    };

    private static final Environment DEFAULT_ENVIRONMENT = new Environment() {
        @Override
        public boolean isDirect(Context context) {
            return WalkiePrefs.isDirect(context);
        }

        @Override
        public boolean selectionEditing(Context context) {
            return SmartTextPrefs.selectionEditing(context);
        }

        @Override
        public boolean configured(Context context) {
            return TextEditorClient.configured(context);
        }

        @Override
        public long revision() {
            return SmartTextPrefs.revision();
        }

        @Override
        public boolean instantReplace(Context context) {
            return SmartTextPrefs.instantReplace(context);
        }

        @Override
        public String url(Context context) {
            return SmartTextPrefs.url(context);
        }

        @Override
        public String model(Context context) {
            return SmartTextPrefs.model(context);
        }

        @Override
        public String translationLanguageLabel(Context context) {
            var lang = SmartTextPrefs.translationLanguage(context);
            return (lang != null && lang.label != null) ? lang.label.trim() : "";
        }

        @Override
        public String edit(
                Context context,
                String source,
                TextEditorClient.Mode mode,
                BooleanSupplier active
        ) throws IOException {
            return TextEditorClient.edit(context, source, mode, active);
        }

        @Override
        public boolean canDrawOverlays(Context context) {
            try {
                return Settings.canDrawOverlays(context);
            } catch (RuntimeException unavailable) {
                return false;
            }
        }

        @Override
        public boolean isScreenUnlocked(Context context) {
            return checkScreenUnlocked(context);
        }
    };

    static volatile DraftProvider draftProviderOverride;
    static volatile Environment environmentOverride;
    static volatile Executor executorOverride;

    private final Service service;
    private final Context appContext;
    private final WindowManager windowManager;
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final AtomicLong activeSessionId = new AtomicLong(0L);
    private final AtomicLong activeRequestId = new AtomicLong(0L);

    private volatile boolean showing = false;
    private volatile boolean attachedToWindowSeen = false;
    private volatile AtomicBoolean currentCancelFlag;
    private volatile Future<?> currentFuture;
    private ExecutorService ownedExecutor;

    private boolean screenOffReceiverRegistered = false;
    private OverlayRootView rootView;
    private BoundedCardLayout cardLayout;
    private WindowManager.LayoutParams layoutParams;
    private Context uiContext;
    private WalkieUi.Fonts fonts;

    // Session state (main-thread only; cleared completely on dismiss)
    private long currentSessionId = 0L;
    private long openedRevision = 0L;
    private TextEditorClient.Mode activeMode;
    private String activeTranslationLabel = "";
    private boolean instantAtOpen = false;
    private DraftHandle activeDraft;
    private String activeSource;
    private String previewText;
    private boolean loading = false;
    private boolean replaceBlocked = false;
    private boolean sendBlocked = false;

    // View references (main-thread only; cleared completely on dismiss)
    private MaxHeightScrollView mainScrollView;
    private TextView statusBanner;
    private LinearLayout sendButton;
    private LinearLayout progressRow;
    private TextView progressLabel;
    private LinearLayout previewCard;
    private TextView previewTextView;
    private LinearLayout previewActionsRow;
    private LinearLayout replaceButton;
    private LinearLayout copyButton;
    private View cancelButton;

    private final BroadcastReceiver screenOffReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            if (intent != null && Intent.ACTION_SCREEN_OFF.equals(intent.getAction())) {
                dismiss();
            }
        }
    };

    public SelectionOverlay(Service service) {
        this.service = service;
        Context app = service != null ? service.getApplicationContext() : null;
        this.appContext = app != null ? app : service;
        this.windowManager = service != null ? service.getSystemService(WindowManager.class) : null;
    }

    /**
     * Opens the secure non-focusable selection overlay for {@code mode} ({@code GRAMMAR},
     * {@code FORMAL}, or {@code TRANSLATE}) on the main thread.
     *
     * @return {@code true} if the overlay attached for a valid selection; {@code false} if the
     *     caller should fall back to the private manual paste editor.
     */
    public boolean open(String mode) {
        if (!isMainThread() || service == null || windowManager == null) {
            return false;
        }

        dismiss();

        TextEditorClient.Mode parsedMode = parseMode(mode);
        if (parsedMode == null) {
            return false;
        }

        Environment env = env();
        if (!env.isScreenUnlocked(service)
                || !env.canDrawOverlays(service)
                || !env.isDirect(appContext)
                || !env.selectionEditing(appContext)
                || !env.configured(appContext)) {
            return false;
        }

        DraftHandle draft;
        try {
            draft = draftProvider().capture(appContext);
        } catch (RuntimeException unavailable) {
            return false;
        }
        if (draft == null) {
            return false;
        }

        String source;
        try {
            source = draft.text();
        } catch (RuntimeException unavailable) {
            return false;
        }
        if (!isValidSelectionText(source)) {
            return false;
        }

        long sessionId = activeSessionId.incrementAndGet();
        long startRevision = env.revision();
        boolean instantOptedIn = env.instantReplace(appContext);
        String translationLabel = parsedMode == TextEditorClient.Mode.TRANSLATE
                ? safeTrim(env.translationLanguageLabel(appContext))
                : "";
        String destination = formatDestinationLabel(env);

        currentSessionId = sessionId;
        openedRevision = startRevision;
        activeMode = parsedMode;
        activeTranslationLabel = translationLabel;
        instantAtOpen = instantOptedIn;
        activeDraft = draft;
        activeSource = source;
        previewText = null;
        loading = false;
        replaceBlocked = false;
        sendBlocked = false;
        attachedToWindowSeen = false;

        uiContext = new ContextThemeWrapper(service, R.style.Theme_Walkie);
        fonts = WalkieUi.Fonts.load(uiContext);

        int[] dims = new int[3];
        computeOverlayDimensions(dims);
        int cardWidthPx = dims[0];
        int maxHeightPx = dims[1];
        int topYPx = dims[2];

        OverlayRootView builtRoot = buildOverlayView(
                parsedMode,
                translationLabel,
                destination,
                source,
                instantOptedIn,
                maxHeightPx
        );
        WindowManager.LayoutParams params = new WindowManager.LayoutParams(
                cardWidthPx,
                WindowManager.LayoutParams.WRAP_CONTENT,
                WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE
                        | WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL
                        | WindowManager.LayoutParams.FLAG_SECURE
                        | WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
                PixelFormat.TRANSLUCENT
        );
        params.gravity = Gravity.TOP | Gravity.CENTER_HORIZONTAL;
        params.x = 0;
        params.y = topYPx;

        builtRoot.setOnApplyWindowInsetsListener((v, insets) -> {
            if (showing && v == rootView) {
                updateOverlayBounds();
            }
            return insets;
        });

        builtRoot.addOnAttachStateChangeListener(new View.OnAttachStateChangeListener() {
            @Override
            public void onViewAttachedToWindow(View v) {
                if (v == rootView) {
                    attachedToWindowSeen = true;
                }
            }

            @Override
            public void onViewDetachedFromWindow(View v) {
                if (showing && v == rootView) {
                    handleUnexpectedDetach();
                }
            }
        });

        rootView = builtRoot;
        layoutParams = params;
        registerScreenOffReceiver();

        try {
            windowManager.addView(builtRoot, params);
        } catch (RuntimeException failed) {
            unregisterScreenOffReceiver();
            clearStateAndViews();
            return false;
        }

        showing = true;
        DirectInputService.watchEditor(editorChanged);
        if (builtRoot.isAttachedToWindow()) {
            attachedToWindowSeen = true;
        }
        refreshUiState();
        builtRoot.requestApplyInsets();

        if (instantOptedIn) {
            // Instant mode explicitly submits on mode tap without an extra Send tap or extra read.
            submitEditRequest(true);
        }
        return true;
    }

    private final Runnable editorChanged = this::dismiss;

    public boolean isShowing() {
        View root = rootView;
        return showing && root != null && (!attachedToWindowSeen || root.isAttachedToWindow());
    }

    /**
     * Idempotently cancels any in-flight request, clears all pending state and references,
     * removes the overlay window, and leaves this instance ready for reuse.
     */
    public void dismiss() {
        activeSessionId.incrementAndGet();
        cancelInFlightRequestAtomic();
        showing = false;

        if (!isMainThread()) {
            View detachedView = rootView;
            mainHandler.post(() -> {
                if (!showing) {
                    teardownUiOnMain(detachedView, true);
                } else if (detachedView != null && detachedView != rootView) {
                    removeViewSafely(detachedView);
                }
            });
            return;
        }

        teardownUiOnMain(rootView, true);
    }

    View currentRootViewForTest() {
        return rootView;
    }

    WindowManager.LayoutParams currentLayoutParamsForTest() {
        return layoutParams;
    }

    BroadcastReceiver screenOffReceiverForTest() {
        return screenOffReceiver;
    }

    private void handleUnexpectedDetach() {
        activeSessionId.incrementAndGet();
        cancelInFlightRequestAtomic();
        showing = false;
        teardownUiOnMain(null, false);
    }

    private void teardownUiOnMain(View viewToRemove, boolean removeFromWindowManager) {
        DirectInputService.unwatchEditor(editorChanged);
        mainHandler.removeCallbacksAndMessages(null);
        unregisterScreenOffReceiver();
        View target = viewToRemove != null ? viewToRemove : rootView;
        clearStateAndViews();
        shutdownOwnedExecutor();
        if (removeFromWindowManager && target != null) {
            removeViewSafely(target);
        }
    }

    private void clearStateAndViews() {
        showing = false;
        attachedToWindowSeen = false;
        currentSessionId = 0L;
        openedRevision = 0L;
        activeMode = null;
        activeTranslationLabel = "";
        instantAtOpen = false;
        activeDraft = null;
        activeSource = null;
        previewText = null;
        loading = false;
        replaceBlocked = false;
        sendBlocked = false;
        rootView = null;
        cardLayout = null;
        layoutParams = null;
        uiContext = null;
        mainScrollView = null;
        statusBanner = null;
        sendButton = null;
        progressRow = null;
        progressLabel = null;
        previewCard = null;
        previewTextView = null;
        previewActionsRow = null;
        replaceButton = null;
        copyButton = null;
        cancelButton = null;
    }

    private void cancelInFlightRequestAtomic() {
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
            // Window may already be detached or overlay permission revoked.
        }
    }

    private void registerScreenOffReceiver() {
        if (screenOffReceiverRegistered || service == null) {
            return;
        }
        try {
            IntentFilter filter = new IntentFilter(Intent.ACTION_SCREEN_OFF);
            service.registerReceiver(screenOffReceiver, filter, Context.RECEIVER_NOT_EXPORTED);
            screenOffReceiverRegistered = true;
        } catch (RuntimeException ignored) {
            screenOffReceiverRegistered = false;
        }
    }

    private void unregisterScreenOffReceiver() {
        if (!screenOffReceiverRegistered || service == null) {
            return;
        }
        screenOffReceiverRegistered = false;
        try {
            service.unregisterReceiver(screenOffReceiver);
        } catch (RuntimeException ignored) {
            // Receiver was already unregistered or service is tearing down.
        }
    }

    // -------------------------------------------------------------------------
    // Explicit User Actions & Off-Main Request Pipeline
    // -------------------------------------------------------------------------

    private void onSendClicked() {
        if (!showing || loading || sendBlocked || activeDraft == null || activeSource == null) {
            return;
        }
        Environment env = env();
        if (!env.isScreenUnlocked(service)
                || !env.canDrawOverlays(service)
                || !env.isDirect(appContext)
                || !env.selectionEditing(appContext)
                || !env.configured(appContext)) {
            dismiss();
            return;
        }
        if (env.revision() != openedRevision) {
            sendBlocked = true;
            replaceBlocked = true;
            previewText = null;
            showBanner(LABEL_ERR_STALE_SETTINGS, TONE_WARNING);
            refreshUiState();
            return;
        }
        if (!isDraftCurrentSafe(activeDraft)) {
            sendBlocked = true;
            replaceBlocked = true;
            previewText = null;
            showBanner(LABEL_ERR_STALE_SELECTION, TONE_WARNING);
            refreshUiState();
            return;
        }
        submitEditRequest(false);
    }

    private void submitEditRequest(boolean instantModeTap) {
        if (!showing || loading || activeDraft == null || activeSource == null || activeMode == null) {
            return;
        }

        final Environment activeEnv = env();
        final long sessionId = currentSessionId;
        final long startRevision = openedRevision;
        final TextEditorClient.Mode modeSnapshot = activeMode;
        final String sourceSnapshot = activeSource;
        final long reqId = activeRequestId.incrementAndGet();
        final AtomicBoolean cancelFlag = new AtomicBoolean(false);

        currentCancelFlag = cancelFlag;
        loading = true;
        previewText = null;
        hideBanner();
        refreshUiState();

        // Off-main cancellation supplier: NEVER touches SelectedDraft or host text.
        final BooleanSupplier active = () -> !cancelFlag.get()
                && !Thread.currentThread().isInterrupted()
                && isBackgroundRequestActive(activeEnv, sessionId, reqId, startRevision);

        Runnable task = () -> {
            if (!active.getAsBoolean()) {
                mainHandler.post(() -> handleEditResponse(
                        activeEnv,
                        sessionId,
                        reqId,
                        startRevision,
                        sourceSnapshot,
                        instantModeTap,
                        null,
                        null,
                        true
                ));
                return;
            }
            String edited = null;
            IOException failure = null;
            try {
                edited = activeEnv.edit(appContext, sourceSnapshot, modeSnapshot, active);
            } catch (IOException e) {
                failure = e;
            } catch (RuntimeException e) {
                failure = new IOException("Unexpected editor error");
            }
            final boolean abandoned = !active.getAsBoolean();
            final String finalEdited = abandoned ? null : edited;
            final IOException finalFailure = abandoned ? null : failure;
            mainHandler.post(() -> handleEditResponse(
                    activeEnv,
                    sessionId,
                    reqId,
                    startRevision,
                    sourceSnapshot,
                    instantModeTap,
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
            currentCancelFlag = null;
            currentFuture = null;
            showBanner(LABEL_ERR_GENERIC, TONE_ERROR);
            refreshUiState();
        }
    }

    private void handleEditResponse(
            Environment activeEnv,
            long sessionId,
            long reqId,
            long startRevision,
            String sourceSnapshot,
            boolean instantAtTap,
            String edited,
            IOException failure,
            boolean abandoned
    ) {
        if (!showing || currentSessionId != sessionId || activeSessionId.get() != sessionId
                || activeRequestId.get() != reqId) {
            return;
        }

        if (!activeEnv.isScreenUnlocked(service)
                || !activeEnv.canDrawOverlays(service)
                || !activeEnv.isDirect(appContext)
                || !activeEnv.selectionEditing(appContext)
                || !activeEnv.configured(appContext)) {
            dismiss();
            return;
        }

        loading = false;
        currentCancelFlag = null;
        currentFuture = null;

        boolean revisionChanged = activeEnv.revision() != startRevision;
        if (abandoned || revisionChanged) {
            if (instantAtTap) {
                dismiss();
                return;
            }
            sendBlocked = true;
            replaceBlocked = true;
            previewText = null;
            if (revisionChanged) {
                showBanner(LABEL_ERR_STALE_SETTINGS, TONE_WARNING);
            }
            refreshUiState();
            return;
        }

        if (failure != null) {
            showBanner(mapErrorMessage(failure), TONE_ERROR);
            refreshUiState();
            return;
        }

        String validated = TextEditorSelection.validateResponse(sourceSnapshot, edited, true);
        if (!isValidValidatedOutput(validated)) {
            showBanner(LABEL_ERR_EMPTY_RESPONSE, TONE_ERROR);
            refreshUiState();
            return;
        }

        // Main-thread session check: suppress stale output if host session or selection changed.
        if (!isDraftCurrentSafe(activeDraft)) {
            dismiss();
            return;
        }

        boolean instantEligible = instantAtTap
                && activeEnv.instantReplace(appContext)
                && activeEnv.revision() == startRevision
                && activeEnv.isScreenUnlocked(service)
                && activeEnv.canDrawOverlays(service)
                && activeEnv.isDirect(appContext)
                && activeEnv.selectionEditing(appContext)
                && activeEnv.configured(appContext);

        if (instantEligible) {
            boolean replaced = replaceDraftSafe(activeDraft, validated);
            if (replaced) {
                dismiss();
                return;
            }
            // Host IME rejected replacement or selection became stale right at replace time.
            previewText = validated;
            replaceBlocked = true;
            sendBlocked = true;
            showBanner(LABEL_ERR_REPLACE_FAILED, TONE_WARNING);
            refreshUiState();
            return;
        }

        previewText = validated;
        replaceBlocked = false;
        hideBanner();
        refreshUiState();
        if (mainScrollView != null && previewCard != null) {
            mainScrollView.post(() -> {
                if (showing && previewCard != null && previewCard.getVisibility() == View.VISIBLE) {
                    mainScrollView.smoothScrollTo(0, previewCard.getTop());
                }
            });
        }
    }

    private void onReplaceClicked() {
        if (!showing || loading || replaceBlocked || previewText == null || previewText.isEmpty()
                || activeDraft == null || activeSource == null) {
            return;
        }

        Environment env = env();
        if (!env.isScreenUnlocked(service)
                || !env.canDrawOverlays(service)
                || !env.isDirect(appContext)
                || !env.selectionEditing(appContext)
                || !env.configured(appContext)) {
            dismiss();
            return;
        }

        if (env.revision() != openedRevision) {
            sendBlocked = true;
            replaceBlocked = true;
            previewText = null;
            showBanner(LABEL_ERR_STALE_SETTINGS, TONE_WARNING);
            refreshUiState();
            return;
        }

        if (!isValidValidatedOutput(previewText)) {
            replaceBlocked = true;
            showBanner(LABEL_ERR_EMPTY_RESPONSE, TONE_ERROR);
            refreshUiState();
            return;
        }

        if (!isDraftCurrentSafe(activeDraft)) {
            replaceBlocked = true;
            sendBlocked = true;
            showBanner(LABEL_ERR_REPLACE_FAILED, TONE_WARNING);
            refreshUiState();
            return;
        }

        boolean replaced = replaceDraftSafe(activeDraft, previewText);
        if (replaced) {
            dismiss();
        } else {
            replaceBlocked = true;
            sendBlocked = true;
            showBanner(LABEL_ERR_REPLACE_FAILED, TONE_WARNING);
            refreshUiState();
        }
    }

    private void onCopyClicked() {
        if (!showing || loading || previewText == null || previewText.isEmpty()) {
            return;
        }
        Environment env = env();
        if (!env.isScreenUnlocked(service) || !env.canDrawOverlays(service)) {
            dismiss();
            return;
        }
        if (copyToClipboardWriteOnly(previewText)) {
            showBanner(LABEL_INFO_COPIED, TONE_SUCCESS);
        } else {
            showBanner(LABEL_ERR_COPY_FAILED, TONE_ERROR);
        }
    }

    /**
     * Write-only clipboard copy. Never inspects existing clipboard contents and honors
     * {@link WalkiePrefs#isClipboardPreviewHidden(Context)}.
     */
    private boolean copyToClipboardWriteOnly(String text) {
        if (appContext == null || text == null || text.isEmpty()) {
            return false;
        }
        ClipboardManager clipboard = appContext.getSystemService(ClipboardManager.class);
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

    private boolean isBackgroundRequestActive(
            Environment env,
            long sessionId,
            long reqId,
            long startRevision
    ) {
        return showing
                && activeSessionId.get() == sessionId
                && activeRequestId.get() == reqId
                && env.revision() == startRevision
                && env.isScreenUnlocked(service)
                && env.canDrawOverlays(service)
                && env.isDirect(appContext)
                && env.selectionEditing(appContext)
                && env.configured(appContext);
    }

    private boolean isDraftCurrentSafe(DraftHandle draft) {
        if (draft == null) {
            return false;
        }
        try {
            return draft.isCurrent(appContext);
        } catch (RuntimeException unavailable) {
            return false;
        }
    }

    private boolean replaceDraftSafe(DraftHandle draft, String validatedText) {
        if (draft == null || !isValidValidatedOutput(validatedText)) {
            return false;
        }
        try {
            return draft.replace(appContext, validatedText);
        } catch (RuntimeException unavailable) {
            return false;
        }
    }

    // -------------------------------------------------------------------------
    // Compact Persian RTL Walkie UI (Non-Focusable, Bounded & Scrollable)
    // -------------------------------------------------------------------------

    private OverlayRootView buildOverlayView(
            TextEditorClient.Mode mode,
            String translationLabel,
            String destination,
            String source,
            boolean instantMode,
            int maxHeightPx
    ) {
        OverlayRootView root = new OverlayRootView(uiContext, maxHeightPx);
        root.setTag(TAG_ROOT);
        root.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        root.setBackgroundColor(Color.TRANSPARENT);
        root.setFilterTouchesWhenObscured(true);

        mainScrollView = new MaxHeightScrollView(uiContext, maxHeightPx);
        mainScrollView.setTag(TAG_SCROLL);
        mainScrollView.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        mainScrollView.setFillViewport(false);
        mainScrollView.setVerticalScrollBarEnabled(true);
        mainScrollView.setLayoutParams(WalkieUi.lpMatchWrap());

        BoundedCardLayout card = new BoundedCardLayout(uiContext, mainScrollView, maxHeightPx);
        cardLayout = card;
        card.setOrientation(LinearLayout.VERTICAL);
        card.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        card.setBackground(WalkieUi.roundedBg(
                WalkieUi.color(uiContext, R.color.walkie_surface),
                WalkieUi.color(uiContext, R.color.walkie_border),
                Math.max(1, WalkieUi.dp(uiContext, 1f)),
                WalkieUi.dpF(uiContext, 18f)
        ));
        card.setElevation(WalkieUi.dpF(uiContext, 8f));
        card.setClipToOutline(true);
        WalkieUi.setPadding(card, uiContext, 13f, 10f, 13f, 12f);

        card.addView(buildHeader(mode, translationLabel, instantMode));

        View divider = WalkieUi.divider(uiContext);
        WalkieUi.setMargins(divider, uiContext, 0f, 7f, 0f, 0f);
        card.addView(divider);

        LinearLayout body = new LinearLayout(uiContext);
        body.setOrientation(LinearLayout.VERTICAL);
        body.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);

        body.addView(buildProviderNotice(mode, translationLabel, destination, instantMode));
        body.addView(buildStatusBanner());
        body.addView(buildSourceBox(source));
        body.addView(buildProgressRow(mode, translationLabel));
        body.addView(buildPreviewCard(mode, translationLabel));

        mainScrollView.addView(body, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
        ));
        card.addView(mainScrollView);

        // Pin primary/preview action buttons at the bottom so controls never scroll out of reach.
        card.addView(buildFooterActions(mode));

        root.addView(card, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
        ));

        makeNonFocusableTree(root);
        return root;
    }

    private View buildHeader(
            TextEditorClient.Mode mode,
            String translationLabel,
            boolean instantMode
    ) {
        LinearLayout header = new LinearLayout(uiContext);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        header.setGravity(Gravity.CENTER_VERTICAL);
        header.setLayoutParams(WalkieUi.lpMatchWrap());

        ImageView logo = new ImageView(uiContext);
        int logoPx = WalkieUi.dp(uiContext, 24f);
        LinearLayout.LayoutParams logoLp = new LinearLayout.LayoutParams(logoPx, logoPx);
        logoLp.setMarginEnd(WalkieUi.dp(uiContext, 8f));
        logo.setLayoutParams(logoLp);
        logo.setImageResource(R.drawable.ic_walkie);
        logo.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        header.addView(logo);

        WalkieUi.RtlWrapLayout titleRow = new WalkieUi.RtlWrapLayout(
                uiContext,
                WalkieUi.dp(uiContext, 6f),
                WalkieUi.dp(uiContext, 4f)
        );
        titleRow.setLayoutParams(WalkieUi.lpWeight(1f));

        TextView title = WalkieUi.text(
                uiContext,
                modeTitle(mode, translationLabel),
                14.5f,
                WalkieUi.color(uiContext, R.color.walkie_ink),
                fonts.bold
        );
        title.setTag(TAG_TITLE);
        titleRow.addView(title);

        if (instantMode) {
            TextView instantPill = WalkieUi.pill(
                    uiContext,
                    fonts,
                    LABEL_INSTANT_BADGE,
                    WalkieUi.color(uiContext, R.color.walkie_teal_dark),
                    Color.WHITE,
                    Color.TRANSPARENT
            );
            titleRow.addView(instantPill);
        }
        header.addView(titleRow);

        TextView closeBtn = WalkieUi.textLinkButton(
                uiContext,
                fonts,
                LABEL_CLOSE,
                WalkieUi.color(uiContext, R.color.walkie_ink_secondary)
        );
        closeBtn.setTag(TAG_CLOSE);
        closeBtn.setMinimumHeight(WalkieUi.dp(uiContext, 40f));
        closeBtn.setOnClickListener(v -> dismiss());
        header.addView(closeBtn);
        return header;
    }

    private View buildProviderNotice(
            TextEditorClient.Mode mode,
            String translationLabel,
            String destination,
            boolean instantMode
    ) {
        LinearLayout strip = new LinearLayout(uiContext);
        strip.setOrientation(LinearLayout.HORIZONTAL);
        strip.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        strip.setGravity(Gravity.TOP);
        strip.setLayoutParams(WalkieUi.lpMatchWrap());
        int fill = instantMode
                ? WalkieUi.color(uiContext, R.color.walkie_surface_teal)
                : WalkieUi.color(uiContext, R.color.walkie_surface_warm);
        int border = instantMode
                ? WalkieUi.color(uiContext, R.color.walkie_teal_border)
                : WalkieUi.color(uiContext, R.color.walkie_border);
        strip.setBackground(WalkieUi.roundedBg(
                fill,
                border,
                Math.max(1, WalkieUi.dp(uiContext, 1f)),
                WalkieUi.dpF(uiContext, 12f)
        ));
        WalkieUi.setPadding(strip, uiContext, 10f, 8f, 10f, 8f);
        WalkieUi.setMargins(strip, uiContext, 0f, 8f, 0f, 0f);

        ImageView shield = new ImageView(uiContext);
        int iconPx = WalkieUi.dp(uiContext, 16f);
        LinearLayout.LayoutParams iconLp = new LinearLayout.LayoutParams(iconPx, iconPx);
        iconLp.topMargin = WalkieUi.dp(uiContext, 2f);
        iconLp.setMarginEnd(WalkieUi.dp(uiContext, 7f));
        shield.setLayoutParams(iconLp);
        shield.setImageResource(R.drawable.ic_walkie_shield);
        shield.setColorFilter(WalkieUi.color(uiContext, R.color.walkie_teal_dark));
        shield.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        strip.addView(shield);

        LinearLayout textCol = new LinearLayout(uiContext);
        textCol.setOrientation(LinearLayout.VERTICAL);
        textCol.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        textCol.setLayoutParams(WalkieUi.lpWeight(1f));

        TextView destView = WalkieUi.text(
                uiContext,
                "مقصد ارسال: " + destination,
                12f,
                WalkieUi.color(uiContext, R.color.walkie_ink),
                fonts.bold
        );
        destView.setTag(TAG_DESTINATION);
        destView.setLayoutParams(WalkieUi.lpMatchWrap());
        textCol.addView(destView);

        TextView disclosure = WalkieUi.text(
                uiContext,
                disclosureCopy(mode, translationLabel, instantMode),
                11.5f,
                instantMode
                        ? WalkieUi.color(uiContext, R.color.walkie_teal_dark)
                        : WalkieUi.color(uiContext, R.color.walkie_ink_secondary),
                instantMode ? fonts.medium : fonts.regular
        );
        disclosure.setTag(TAG_DISCLOSURE);
        disclosure.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(disclosure, uiContext, 0f, 3f, 0f, 0f);
        textCol.addView(disclosure);

        strip.addView(textCol);
        return strip;
    }

    private View buildStatusBanner() {
        statusBanner = WalkieUi.text(
                uiContext,
                "",
                12f,
                WalkieUi.color(uiContext, R.color.walkie_teal_dark),
                fonts.medium
        );
        statusBanner.setTag(TAG_STATUS);
        WalkieUi.setPadding(statusBanner, uiContext, 11f, 8f, 11f, 8f);
        statusBanner.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(statusBanner, uiContext, 0f, 8f, 0f, 0f);
        statusBanner.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        statusBanner.setVisibility(View.GONE);
        return statusBanner;
    }

    private View buildSourceBox(String source) {
        LinearLayout box = new LinearLayout(uiContext);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        box.setLayoutParams(WalkieUi.lpMatchWrap());
        box.setBackground(WalkieUi.roundedBg(
                WalkieUi.color(uiContext, R.color.walkie_bg),
                WalkieUi.color(uiContext, R.color.walkie_border),
                Math.max(1, WalkieUi.dp(uiContext, 1f)),
                WalkieUi.dpF(uiContext, 13f)
        ));
        WalkieUi.setPadding(box, uiContext, 10f, 8f, 10f, 8f);
        WalkieUi.setMargins(box, uiContext, 0f, 8f, 0f, 0f);

        LinearLayout headerRow = new LinearLayout(uiContext);
        headerRow.setOrientation(LinearLayout.HORIZONTAL);
        headerRow.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        headerRow.setGravity(Gravity.CENTER_VERTICAL);
        headerRow.setLayoutParams(WalkieUi.lpMatchWrap());

        TextView label = WalkieUi.text(
                uiContext,
                LABEL_SOURCE,
                11.5f,
                WalkieUi.color(uiContext, R.color.walkie_ink_secondary),
                fonts.bold
        );
        label.setLayoutParams(WalkieUi.lpWeight(1f));
        headerRow.addView(label);

        TextView counter = WalkieUi.text(
                uiContext,
                String.format(Locale.US, "%d / %d", source.length(), PolishClient.MAX_INPUT_CHARS),
                11f,
                WalkieUi.color(uiContext, R.color.walkie_ink_muted),
                fonts.medium
        );
        counter.setTag(TAG_COUNTER);
        counter.setTextDirection(View.TEXT_DIRECTION_LTR);
        counter.setLayoutParams(WalkieUi.lpWrap());
        headerRow.addView(counter);
        box.addView(headerRow);

        MaxHeightScrollView sourceScroll = new MaxHeightScrollView(
                uiContext,
                WalkieUi.dp(uiContext, 92f)
        );
        sourceScroll.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        sourceScroll.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(sourceScroll, uiContext, 0f, 5f, 0f, 0f);
        sourceScroll.setVerticalScrollBarEnabled(true);
        enableNestedVerticalScroll(sourceScroll);

        TextView sourceView = WalkieUi.text(
                uiContext,
                source,
                13.5f,
                WalkieUi.color(uiContext, R.color.walkie_ink),
                fonts.regular
        );
        sourceView.setTag(TAG_SOURCE);
        sourceView.setLayoutParams(new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
        ));
        sourceView.setTextDirection(View.TEXT_DIRECTION_FIRST_STRONG_RTL);
        sourceView.setLineSpacing(WalkieUi.dpF(uiContext, 2.5f), 1.15f);
        hardenSensitiveTextView(sourceView);
        sourceScroll.addView(sourceView);
        box.addView(sourceScroll);
        return box;
    }

    private View buildProgressRow(TextEditorClient.Mode mode, String translationLabel) {
        progressRow = new LinearLayout(uiContext);
        progressRow.setTag(TAG_PROGRESS);
        progressRow.setOrientation(LinearLayout.HORIZONTAL);
        progressRow.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        progressRow.setGravity(Gravity.CENTER_VERTICAL);
        progressRow.setLayoutParams(WalkieUi.lpMatchWrap());
        progressRow.setBackground(WalkieUi.roundedBg(
                WalkieUi.color(uiContext, R.color.walkie_surface_teal),
                WalkieUi.color(uiContext, R.color.walkie_teal_border),
                Math.max(1, WalkieUi.dp(uiContext, 1f)),
                WalkieUi.dpF(uiContext, 12f)
        ));
        WalkieUi.setPadding(progressRow, uiContext, 11f, 9f, 11f, 9f);
        WalkieUi.setMargins(progressRow, uiContext, 0f, 8f, 0f, 0f);
        progressRow.setVisibility(View.GONE);

        ProgressBar spinner = new ProgressBar(uiContext, null, android.R.attr.progressBarStyleSmall);
        int spinPx = WalkieUi.dp(uiContext, 18f);
        LinearLayout.LayoutParams spinLp = new LinearLayout.LayoutParams(spinPx, spinPx);
        spinLp.setMarginEnd(WalkieUi.dp(uiContext, 8f));
        spinner.setLayoutParams(spinLp);
        spinner.setIndeterminate(true);
        progressRow.addView(spinner);

        progressLabel = WalkieUi.text(
                uiContext,
                loadingCopy(mode, translationLabel),
                12.5f,
                WalkieUi.color(uiContext, R.color.walkie_teal_dark),
                fonts.medium
        );
        progressLabel.setTag(TAG_PROGRESS_LABEL);
        progressLabel.setLayoutParams(WalkieUi.lpWeight(1f));
        progressRow.addView(progressLabel);
        return progressRow;
    }

    private View buildPreviewCard(TextEditorClient.Mode mode, String translationLabel) {
        previewCard = WalkieUi.card(
                uiContext,
                WalkieUi.color(uiContext, R.color.walkie_surface_teal),
                WalkieUi.color(uiContext, R.color.walkie_teal_border),
                1.1f,
                14f,
                11f,
                9f
        );
        previewCard.setElevation(0f);
        previewCard.setTag(TAG_PREVIEW_CARD);
        previewCard.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(previewCard, uiContext, 0f, 8f, 0f, 0f);
        previewCard.setVisibility(View.GONE);

        LinearLayout headerRow = new LinearLayout(uiContext);
        headerRow.setOrientation(LinearLayout.HORIZONTAL);
        headerRow.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        headerRow.setGravity(Gravity.CENTER_VERTICAL);
        headerRow.setLayoutParams(WalkieUi.lpMatchWrap());

        TextView title = WalkieUi.text(
                uiContext,
                LABEL_PREVIEW_TITLE,
                13f,
                WalkieUi.color(uiContext, R.color.walkie_teal_dark),
                fonts.bold
        );
        title.setLayoutParams(WalkieUi.lpWeight(1f));
        headerRow.addView(title);

        TextView modePill = WalkieUi.pill(
                uiContext,
                fonts,
                modeTitle(mode, translationLabel),
                WalkieUi.color(uiContext, R.color.walkie_surface),
                WalkieUi.color(uiContext, R.color.walkie_teal_dark),
                WalkieUi.color(uiContext, R.color.walkie_teal_border)
        );
        modePill.setTag(TAG_MODE_PILL);
        headerRow.addView(modePill);
        previewCard.addView(headerRow);

        MaxHeightScrollView previewScroll = new MaxHeightScrollView(
                uiContext,
                WalkieUi.dp(uiContext, 120f)
        );
        previewScroll.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        previewScroll.setBackground(WalkieUi.roundedBg(
                WalkieUi.color(uiContext, R.color.walkie_surface),
                WalkieUi.color(uiContext, R.color.walkie_teal_border),
                Math.max(1, WalkieUi.dp(uiContext, 1f)),
                WalkieUi.dpF(uiContext, 11f)
        ));
        WalkieUi.setPadding(previewScroll, uiContext, 10f, 8f, 10f, 8f);
        previewScroll.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(previewScroll, uiContext, 0f, 7f, 0f, 0f);
        previewScroll.setVerticalScrollBarEnabled(true);
        enableNestedVerticalScroll(previewScroll);

        previewTextView = WalkieUi.text(
                uiContext,
                "",
                14f,
                WalkieUi.color(uiContext, R.color.walkie_ink),
                fonts.regular
        );
        previewTextView.setTag(TAG_PREVIEW_TEXT);
        previewTextView.setLayoutParams(new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
        ));
        previewTextView.setTextDirection(View.TEXT_DIRECTION_FIRST_STRONG_RTL);
        previewTextView.setLineSpacing(WalkieUi.dpF(uiContext, 2.5f), 1.15f);
        hardenSensitiveTextView(previewTextView);
        previewScroll.addView(previewTextView);
        previewCard.addView(previewScroll);
        return previewCard;
    }

    private View buildFooterActions(TextEditorClient.Mode mode) {
        LinearLayout footer = new LinearLayout(uiContext);
        footer.setOrientation(LinearLayout.VERTICAL);
        footer.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        footer.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(footer, uiContext, 0f, 8f, 0f, 0f);

        previewActionsRow = new LinearLayout(uiContext);
        previewActionsRow.setOrientation(LinearLayout.HORIZONTAL);
        previewActionsRow.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        previewActionsRow.setLayoutParams(WalkieUi.lpMatchWrap());

        previewActionsRow.setVisibility(View.GONE);

        replaceButton = WalkieUi.primaryButton(
                uiContext,
                fonts,
                LABEL_REPLACE,
                R.drawable.ic_walkie_check
        );
        replaceButton.setTag(TAG_REPLACE);
        WalkieUi.setPadding(replaceButton, uiContext, 10f, 9f, 10f, 9f);
        LinearLayout.LayoutParams replaceLp = WalkieUi.lpWeight(1f);
        replaceLp.setMarginEnd(WalkieUi.dp(uiContext, 8f));
        replaceButton.setLayoutParams(replaceLp);
        replaceButton.setOnClickListener(v -> onReplaceClicked());
        previewActionsRow.addView(replaceButton);

        copyButton = WalkieUi.secondaryButton(
                uiContext,
                fonts,
                LABEL_COPY,
                R.drawable.ic_walkie_clipboard
        );
        copyButton.setTag(TAG_COPY);
        WalkieUi.setPadding(copyButton, uiContext, 10f, 9f, 10f, 9f);
        copyButton.setLayoutParams(WalkieUi.lpWeight(1f));
        copyButton.setOnClickListener(v -> onCopyClicked());
        previewActionsRow.addView(copyButton);
        footer.addView(previewActionsRow);

        LinearLayout bottomRow = new LinearLayout(uiContext);
        bottomRow.setOrientation(LinearLayout.HORIZONTAL);
        bottomRow.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        bottomRow.setGravity(Gravity.CENTER_VERTICAL);
        bottomRow.setLayoutParams(WalkieUi.lpMatchWrap());

        String sendLabel = mode == TextEditorClient.Mode.TRANSLATE
                ? LABEL_SEND_TRANSLATE
                : LABEL_SEND_EDIT;
        sendButton = WalkieUi.primaryButton(uiContext, fonts, sendLabel, 0);
        sendButton.setTag(TAG_SEND);
        LinearLayout.LayoutParams sendLp = WalkieUi.lpWeight(1f);
        sendLp.setMarginEnd(WalkieUi.dp(uiContext, 8f));
        sendButton.setLayoutParams(sendLp);
        sendButton.setOnClickListener(v -> onSendClicked());
        bottomRow.addView(sendButton);

        LinearLayout cancelBtn = WalkieUi.secondaryButton(uiContext, fonts, LABEL_CANCEL, 0);
        cancelBtn.setTag(TAG_CANCEL);
        cancelBtn.setLayoutParams(WalkieUi.lpWrap());
        cancelBtn.setOnClickListener(v -> dismiss());
        cancelButton = cancelBtn;
        bottomRow.addView(cancelBtn);

        footer.addView(bottomRow);
        return footer;
    }

    private void refreshUiState() {
        if (!showing || rootView == null) {
            return;
        }
        boolean hasPreview = previewText != null && !previewText.isEmpty();

        if (progressRow != null) {
            progressRow.setVisibility(loading ? View.VISIBLE : View.GONE);
        }
        if (previewCard != null) {
            previewCard.setVisibility(hasPreview ? View.VISIBLE : View.GONE);
        }
        if (previewActionsRow != null) {
            previewActionsRow.setVisibility(hasPreview ? View.VISIBLE : View.GONE);
        }
        if (previewTextView != null) {
            previewTextView.setText(hasPreview ? previewText : "");
        }
        if (sendButton != null) {
            boolean showSend = !instantAtOpen && !loading && !hasPreview;
            sendButton.setVisibility(showSend ? View.VISIBLE : View.GONE);
            setButtonEnabled(sendButton, showSend && !sendBlocked);
        }
        if (replaceButton != null) {
            setButtonEnabled(replaceButton, !loading && hasPreview && !replaceBlocked);
        }
        if (copyButton != null) {
            setButtonEnabled(copyButton, !loading && hasPreview);
        }
        if (cancelButton != null) {
            cancelButton.setVisibility(hasPreview ? View.GONE : View.VISIBLE);
            setButtonEnabled(cancelButton, true);
            LinearLayout.LayoutParams lp = (LinearLayout.LayoutParams) cancelButton.getLayoutParams();
            if (lp != null) {
                boolean fullWidthCancel = sendButton == null || sendButton.getVisibility() != View.VISIBLE;
                int desiredWidth = fullWidthCancel
                        ? ViewGroup.LayoutParams.MATCH_PARENT
                        : ViewGroup.LayoutParams.WRAP_CONTENT;
                if (lp.width != desiredWidth) {
                    lp.width = desiredWidth;
                    cancelButton.setLayoutParams(lp);
                }
            }
        }
    }

    private void showBanner(CharSequence message, int tone) {
        if (statusBanner == null || uiContext == null) {
            return;
        }
        int bg;
        int fg;
        int border;
        if (tone == TONE_SUCCESS) {
            bg = WalkieUi.color(uiContext, R.color.walkie_emerald_bg);
            fg = WalkieUi.color(uiContext, R.color.walkie_emerald);
            border = WalkieUi.color(uiContext, R.color.walkie_emerald_border);
        } else if (tone == TONE_WARNING) {
            bg = WalkieUi.color(uiContext, R.color.walkie_amber_bg);
            fg = WalkieUi.color(uiContext, R.color.walkie_amber);
            border = WalkieUi.color(uiContext, R.color.walkie_amber_border);
        } else if (tone == TONE_ERROR) {
            bg = WalkieUi.color(uiContext, R.color.walkie_rose_bg);
            fg = WalkieUi.color(uiContext, R.color.walkie_rose);
            border = WalkieUi.color(uiContext, R.color.walkie_rose_border);
        } else {
            bg = WalkieUi.color(uiContext, R.color.walkie_teal_soft);
            fg = WalkieUi.color(uiContext, R.color.walkie_teal_dark);
            border = WalkieUi.color(uiContext, R.color.walkie_teal_border);
        }
        statusBanner.setText(message);
        statusBanner.setTextColor(fg);
        statusBanner.setBackground(WalkieUi.roundedBg(
                bg,
                border,
                Math.max(1, WalkieUi.dp(uiContext, 1f)),
                WalkieUi.dpF(uiContext, 11f)
        ));
        statusBanner.setVisibility(View.VISIBLE);
    }

    private void hideBanner() {
        if (statusBanner != null) {
            statusBanner.setVisibility(View.GONE);
            statusBanner.setText("");
        }
    }

    // -------------------------------------------------------------------------
    // Window Metrics & Layout Helpers
    // -------------------------------------------------------------------------

    private void computeOverlayDimensions(int[] outWidthMaxHeightY) {
        int screenW = 0;
        int screenH = 0;
        int sysLeft = 0;
        int sysTop = 0;
        int sysRight = 0;
        int sysBottom = 0;
        int imeBottom = 0;

        try {
            WindowMetrics metrics = windowManager.getCurrentWindowMetrics();
            if (metrics != null) {
                Rect bounds = metrics.getBounds();
                screenW = bounds.width();
                screenH = bounds.height();
                WindowInsets insets = metrics.getWindowInsets();
                if (insets != null) {
                    Insets sys = insets.getInsetsIgnoringVisibility(
                            WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout()
                    );
                    Insets ime = insets.getInsets(WindowInsets.Type.ime());
                    sysLeft = sys.left;
                    sysTop = sys.top;
                    sysRight = sys.right;
                    sysBottom = sys.bottom;
                    imeBottom = ime.bottom;
                }
            }
        } catch (RuntimeException ignored) {
            // Fall back to display metrics below.
        }

        DisplayMetrics dm = uiContext.getResources().getDisplayMetrics();
        if (screenW <= 0) {
            screenW = dm.widthPixels;
        }
        if (screenH <= 0) {
            screenH = dm.heightPixels;
        }

        int marginPx = WalkieUi.dp(uiContext, 12f);
        int availW = screenW - sysLeft - sysRight - marginPx * 2;
        int maxCardW = WalkieUi.dp(uiContext, 360f);
        int cardWidth = availW > 0
                ? Math.min(maxCardW, availW)
                : WalkieUi.dp(uiContext, 320f);

        int bottomInset = Math.max(sysBottom, imeBottom);
        int availH = Math.max(
                WalkieUi.dp(uiContext, 180f),
                screenH - sysTop - bottomInset - marginPx * 2
        );
        int maxHeight = Math.min(
                WalkieUi.dp(uiContext, 360f),
                Math.max(WalkieUi.dp(uiContext, 180f), Math.round(availH * 0.56f))
        );
        maxHeight = Math.min(maxHeight, availH);

        outWidthMaxHeightY[0] = cardWidth;
        outWidthMaxHeightY[1] = maxHeight;
        outWidthMaxHeightY[2] = sysTop + marginPx;
    }

    private void updateOverlayBounds() {
        if (!showing || rootView == null || layoutParams == null || uiContext == null) {
            return;
        }
        int[] dims = new int[3];
        computeOverlayDimensions(dims);
        boolean changed = false;
        if (layoutParams.width != dims[0]) {
            layoutParams.width = dims[0];
            changed = true;
        }
        if (layoutParams.y != dims[2]) {
            layoutParams.y = dims[2];
            changed = true;
        }
        if (rootView.setMaxHeightPx(dims[1])) {
            changed = true;
        }
        if (cardLayout != null && cardLayout.setMaxHeightPx(dims[1])) {
            changed = true;
        }
        if (changed) {
            try {
                windowManager.updateViewLayout(rootView, layoutParams);
            } catch (IllegalArgumentException
                    | IllegalStateException
                    | SecurityException
                    | WindowManager.BadTokenException failed) {
                dismiss();
            }
        }
    }

    // -------------------------------------------------------------------------
    // Copy, Validation & Environment Helpers
    // -------------------------------------------------------------------------

    private String formatDestinationLabel(Environment env) {
        BidiFormatter bidi = BidiFormatter.getInstance(true);
        String host = TextEditorSelection.extractSafeDestinationHost(env.url(appContext));
        String model = TextEditorSelection.safeTrim(env.model(appContext));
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
        return LABEL_DEST_FALLBACK;
    }

    private static String modeTitle(TextEditorClient.Mode mode, String translationLabel) {
        if (mode == TextEditorClient.Mode.FORMAL) {
            return LABEL_MODE_FORMAL;
        }
        if (mode == TextEditorClient.Mode.TRANSLATE) {
            return translationLabel.isEmpty()
                    ? LABEL_MODE_TRANSLATE
                    : LABEL_MODE_TRANSLATE + " به " + translationLabel;
        }
        return LABEL_MODE_GRAMMAR;
    }

    private static String disclosureCopy(
            TextEditorClient.Mode mode,
            String translationLabel,
            boolean instantMode
    ) {
        if (mode == TextEditorClient.Mode.TRANSLATE) {
            String target = translationLabel.isEmpty() ? "زبان انتخاب‌شده" : translationLabel;
            if (instantMode) {
                return "جایگزینی فوری روشن است: متن انتخاب‌شده برای ترجمه به "
                        + target
                        + " ارسال شده و تنها در صورت معتبر بودن پاسخ و تغییر نکردن انتخاب جایگزین می‌شود.";
            }
            return "فقط متن انتخاب‌شده با لمس «ارسال برای ترجمه» برای ترجمه به "
                    + target
                    + " ارسال می‌شود و نتیجه پیش از جایگزینی نمایش داده می‌شود.";
        }
        if (instantMode) {
            return "جایگزینی فوری روشن است: متن انتخاب‌شده برای ویرایش ارسال شده و تنها در صورت معتبر بودن پاسخ و تغییر نکردن انتخاب جایگزین می‌شود.";
        }
        return "فقط متن انتخاب‌شده با لمس «ارسال برای ویرایش» به این سرور ارسال می‌شود و نتیجه پیش از جایگزینی نمایش داده می‌شود.";
    }

    private static String loadingCopy(TextEditorClient.Mode mode, String translationLabel) {
        if (mode == TextEditorClient.Mode.FORMAL) {
            return "در حال رسمی‌تر کردن…";
        }
        if (mode == TextEditorClient.Mode.TRANSLATE) {
            return translationLabel.isEmpty()
                    ? "در حال ترجمه…"
                    : "در حال ترجمه به " + translationLabel + "…";
        }
        return "در حال اصلاح گرامر…";
    }

    private static String mapErrorMessage(IOException error) {
        String msg = error != null && error.getMessage() != null
                ? error.getMessage().toLowerCase(Locale.ROOT)
                : "";
        if (msg.contains("http 401")
                || msg.contains("http 403")
                || msg.contains("authorization")
                || msg.contains("credentials")) {
            return LABEL_ERR_AUTH;
        }
        if (msg.contains("not configured")) {
            return LABEL_ERR_NOT_CONFIGURED;
        }
        if (msg.contains("http 429")) {
            return LABEL_ERR_RATE_LIMIT;
        }
        if (msg.contains("http 404")) {
            return LABEL_ERR_NOT_FOUND;
        }
        if (msg.contains("http 5")) {
            return LABEL_ERR_SERVER;
        }
        if (msg.contains("timed out") || msg.contains("timeout")) {
            return LABEL_ERR_TIMEOUT;
        }
        if (msg.contains("size limit") || msg.contains("oversized")) {
            return LABEL_ERR_OVERSIZED;
        }
        if (msg.contains("empty") || msg.contains("incomplete") || msg.contains("refused")) {
            return LABEL_ERR_EMPTY_RESPONSE;
        }
        return LABEL_ERR_GENERIC;
    }

    private static TextEditorClient.Mode parseMode(String mode) {
        if (mode == null) {
            return null;
        }
        if (!"GRAMMAR".equals(mode) && !"FORMAL".equals(mode) && !"TRANSLATE".equals(mode)) {
            return null;
        }
        try {
            return TextEditorClient.Mode.valueOf(mode);
        } catch (IllegalArgumentException invalid) {
            return null;
        }
    }

    private static boolean isValidSelectionText(String text) {
        return text != null
                && !text.isEmpty()
                && text.length() <= PolishClient.MAX_INPUT_CHARS
                && text.indexOf('\0') < 0
                && hasVisibleText(text);
    }

    private static boolean isValidValidatedOutput(String text) {
        return text != null
                && !text.isEmpty()
                && text.indexOf('\0') < 0
                && text.length() <= PolishClient.MAX_OUTPUT_CHARS;
    }

    private static boolean hasVisibleText(String text) {
        return text != null && text.codePoints().anyMatch(c ->
                !Character.isWhitespace(c)
                        && !Character.isSpaceChar(c)
                        && !Character.isISOControl(c)
                        && Character.getType(c) != Character.FORMAT);
    }

    private static String safeTrim(String value) {
        return value == null ? "" : value.trim();
    }

    private static boolean checkScreenUnlocked(Context context) {
        if (context == null) {
            return false;
        }
        try {
            PowerManager power = context.getSystemService(PowerManager.class);
            KeyguardManager keyguard = context.getSystemService(KeyguardManager.class);
            return power != null
                    && power.isInteractive()
                    && keyguard != null
                    && !keyguard.isKeyguardLocked()
                    && !keyguard.isDeviceLocked();
        } catch (RuntimeException unavailable) {
            return false;
        }
    }

    private static boolean isMainThread() {
        Looper main = Looper.getMainLooper();
        return main != null && Looper.myLooper() == main;
    }

    private static DraftProvider draftProvider() {
        DraftProvider override = draftProviderOverride;
        return override != null ? override : DEFAULT_DRAFT_PROVIDER;
    }

    private static Environment env() {
        Environment override = environmentOverride;
        return override != null ? override : DEFAULT_ENVIRONMENT;
    }

    private ExecutorService getOrCreateExecutor() {
        if (ownedExecutor == null || ownedExecutor.isShutdown()) {
            ownedExecutor = Executors.newSingleThreadExecutor(r -> {
                Thread t = new Thread(r, "walkie-selection-overlay");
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

    private static void hardenSensitiveTextView(TextView view) {
        view.setFocusable(false);
        view.setFocusableInTouchMode(false);
        view.setTextIsSelectable(false);
        view.setSaveEnabled(false);
        view.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        view.setAutofillHints((String[]) null);
        view.setImportantForContentCapture(View.IMPORTANT_FOR_CONTENT_CAPTURE_NO);
    }

    private static void makeNonFocusableTree(View view) {
        view.setFocusable(false);
        view.setFocusableInTouchMode(false);
        if (view instanceof ViewGroup group) {
            for (int i = 0; i < group.getChildCount(); i++) {
                makeNonFocusableTree(group.getChildAt(i));
            }
        }
    }

    private static void setButtonEnabled(View button, boolean enabled) {
        if (button == null) {
            return;
        }
        button.setEnabled(enabled);
        button.setClickable(enabled);
        button.setAlpha(enabled ? 1f : 0.52f);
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

    /**
     * Root overlay container with {@link TouchGuard} tapjacking protection and bounded max height.
     */
    private static final class OverlayRootView extends FrameLayout {
        private final TouchGuard touchGuard = new TouchGuard();
        private int maxHeightPx;

        OverlayRootView(Context context, int maxHeightPx) {
            super(context);
            this.maxHeightPx = Math.max(0, maxHeightPx);
        }

        boolean setMaxHeightPx(int nextMaxHeightPx) {
            int clamped = Math.max(0, nextMaxHeightPx);
            if (this.maxHeightPx == clamped) {
                return false;
            }
            this.maxHeightPx = clamped;
            requestLayout();
            return true;
        }

        int maxHeightPx() {
            return maxHeightPx;
        }

        @Override
        public boolean dispatchTouchEvent(MotionEvent event) {
            return touchGuard.dispatch(event, super::dispatchTouchEvent);
        }

        @Override
        protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
            int boundedHeightSpec = heightMeasureSpec;
            if (maxHeightPx > 0) {
                int mode = MeasureSpec.getMode(heightMeasureSpec);
                int size = MeasureSpec.getSize(heightMeasureSpec);
                if (mode == MeasureSpec.UNSPECIFIED || size > maxHeightPx) {
                    boundedHeightSpec = MeasureSpec.makeMeasureSpec(maxHeightPx, MeasureSpec.AT_MOST);
                }
            }
            super.onMeasure(widthMeasureSpec, boundedHeightSpec);
        }
    }

    /**
     * Vertical card layout that pins header and footer controls while bounding the middle
     * {@link MaxHeightScrollView} to remaining height so long selections scroll cleanly.
     */
    private static final class BoundedCardLayout extends LinearLayout {
        private final MaxHeightScrollView scrollBody;
        private int maxHeightPx;

        BoundedCardLayout(Context context, MaxHeightScrollView scrollBody, int maxHeightPx) {
            super(context);
            this.scrollBody = scrollBody;
            this.maxHeightPx = Math.max(0, maxHeightPx);
        }

        boolean setMaxHeightPx(int nextMaxHeightPx) {
            int clamped = Math.max(0, nextMaxHeightPx);
            if (this.maxHeightPx == clamped) {
                return false;
            }
            this.maxHeightPx = clamped;
            requestLayout();
            return true;
        }

        @Override
        protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
            int cap = maxHeightPx;
            int hMode = MeasureSpec.getMode(heightMeasureSpec);
            int hSize = MeasureSpec.getSize(heightMeasureSpec);
            if (hMode != MeasureSpec.UNSPECIFIED) {
                cap = cap > 0 ? Math.min(cap, hSize) : hSize;
            }
            if (cap > 0 && scrollBody != null) {
                int fixedHeight = getPaddingTop() + getPaddingBottom();
                int scrollMargins = 0;
                int childHSpec = MeasureSpec.makeMeasureSpec(cap, MeasureSpec.AT_MOST);
                for (int i = 0; i < getChildCount(); i++) {
                    View child = getChildAt(i);
                    if (child.getVisibility() == GONE) {
                        continue;
                    }
                    int vMargins = 0;
                    if (child.getLayoutParams() instanceof MarginLayoutParams mlp) {
                        vMargins = mlp.topMargin + mlp.bottomMargin;
                    }
                    if (child == scrollBody) {
                        scrollMargins = vMargins;
                    } else {
                        // Respect fixed-height dividers and match-parent headers. Measuring
                        // a plain divider with AT_MOST would reserve the entire window.
                        measureChildWithMargins(child, widthMeasureSpec, 0, childHSpec, 0);
                        fixedHeight += child.getMeasuredHeight() + vMargins;
                    }
                }
                scrollBody.setMaxHeightPxInMeasure(Math.max(1, cap - fixedHeight - scrollMargins));
                super.onMeasure(widthMeasureSpec, MeasureSpec.makeMeasureSpec(cap, MeasureSpec.AT_MOST));
                return;
            }
            super.onMeasure(widthMeasureSpec, heightMeasureSpec);
        }
    }

    /** Bounded vertical ScrollView for long source/preview snippets inside the compact card. */
    private static final class MaxHeightScrollView extends ScrollView {
        private int maxHeightPx;

        MaxHeightScrollView(Context context, int maxHeightPx) {
            super(context);
            this.maxHeightPx = Math.max(0, maxHeightPx);
            setFocusable(false);
            setFocusableInTouchMode(false);
            setOverScrollMode(View.OVER_SCROLL_IF_CONTENT_SCROLLS);
        }

        void setMaxHeightPxInMeasure(int nextMaxHeightPx) {
            this.maxHeightPx = Math.max(0, nextMaxHeightPx);
        }

        @Override
        protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
            int boundedHeightSpec = heightMeasureSpec;
            if (maxHeightPx > 0) {
                int mode = MeasureSpec.getMode(heightMeasureSpec);
                int size = MeasureSpec.getSize(heightMeasureSpec);
                if (mode == MeasureSpec.UNSPECIFIED || size > maxHeightPx) {
                    boundedHeightSpec = MeasureSpec.makeMeasureSpec(maxHeightPx, MeasureSpec.AT_MOST);
                }
            }
            super.onMeasure(widthMeasureSpec, boundedHeightSpec);
        }
    }
}
