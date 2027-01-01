package app.walkie.android;

import android.Manifest;
import android.app.Activity;
import android.app.NotificationManager;
import android.content.ActivityNotFoundException;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Color;
import android.graphics.drawable.ColorDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.provider.Settings;
import android.text.BidiFormatter;
import android.text.TextDirectionHeuristics;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.Window;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.accessibility.AccessibilityNodeInfo;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;


/**
 * SingleTop entry point for Walkie Android.
 * Provides offline-first Persian RTL onboarding, separate prominent Accessibility disclosure,
 * on-demand staged permission management, and daily floating-mic controls.
 */
public class MainActivity extends Activity {

    private final TouchGuard touchGuard = new TouchGuard();

    @Override
    public boolean dispatchTouchEvent(MotionEvent event) {
        return touchGuard.dispatch(event, super::dispatchTouchEvent);
    }

    private static final int STEP_ONBOARDING = 0;
    private static final int STEP_DISCLOSURE = 1;
    private static final int STEP_PERMISSIONS = 2;
    private static final int STEP_HOME = 3;
    private static final int STEP_SELECTION_DISCLOSURE = 4;
    private static final int STEP_SETTINGS = 5;
    private int permissionsReturnStep = STEP_HOME;

    private static final int TONE_NEUTRAL = 0;
    private static final int TONE_SUCCESS = 1;
    private static final int TONE_WARNING = 2;

    private static final int REQ_RECORD_AUDIO = 1001;
    private static final int REQ_POST_NOTIFICATIONS = 1002;

    private static final String STATE_STEP = "walkie_step";
    private static final String STATE_DISCLOSURE_RETURN = "walkie_disclosure_return";
    private static final String STATE_BANNER_MSG = "walkie_banner_msg";
    private static final String STATE_BANNER_TONE = "walkie_banner_tone";
    private static final String STATE_SCROLL_Y = "walkie_scroll_y";
    private static final String STATE_PENDING_SETTINGS = "walkie_pending_settings";

    private static final long REFRESH_FIRST_DELAY_MS = 180L;
    private static final long REFRESH_SECOND_DELAY_MS = 340L;

    // Namespace class name stays app.walkie.android.TextEditorActivity even when .debug suffix is active.
    private static final String TEXT_EDITOR_CLASS = "app.walkie.android.TextEditorActivity";

    static final String TAG_INSTANT_REPLACE_ROW = "instant-replace-row";
    static final String TAG_INSTANT_REPLACE_SWITCH = "instant-replace";
    static final String TAG_SELECTION_EDITING_ROW = "selection-editing-row";
    static final String TAG_SELECTION_EDITING_SWITCH = "selection-editing";
    static final String TAG_SELECTION_CONSENT_ACCEPT = "selection-consent-accept";
    static final String TAG_SELECTION_CONSENT_DECLINE = "selection-consent-decline";
    static final String TAG_A11Y_STILL_ON = "a11y-still-on-warning";
    static final String TAG_A11Y_DISABLE_NOW = "a11y-disable-now";

    private static boolean isAssisted() {
        return BuildConfig.HAS_API && BuildConfig.HAS_DIRECT_INPUT;
    }

    private record RenderSnapshot(
            int step,
            String bannerMessage,
            int bannerTone,
            boolean onboardingDone,
            boolean direct,
            boolean clipboardPreviewHidden,
            long smartTextRevision,
            boolean instantReplace,
            boolean selectionEditing,
            TranslationLanguage translationLanguage,
            boolean voiceNormal,
            boolean running,
            boolean overlayOk,
            boolean micOk,
            boolean micBlocked,
            boolean a11yConnected,
            boolean a11yEnabledInSystem,
            boolean notifOk,
            boolean notifBlocked
    ) {
    }

    private WalkieUi.Fonts fonts;
    private ScrollView scrollView;
    private LinearLayout contentHost;
    private WalkieUi.HeroWaveformView activeHeroView;
    private RenderSnapshot lastRenderedSnapshot;

    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private int pendingRefreshChecks = 0;
    private Boolean expectedRunningState = null;
    private boolean pendingServiceStart = false;
    private boolean pendingSettingsReturn = false;
    private Runnable pendingScrollRunnable;
    private final int[] stepScrollY = new int[STEP_SETTINGS + 1];
    private int pendingInitialScrollY = 0;

    private final Runnable refreshStateRunnable = this::onScheduledRefreshTick;

    private int currentStep = STEP_ONBOARDING;
    private int disclosureReturnStep = STEP_ONBOARDING;
    private String bannerMessage = null;
    private int bannerTone = TONE_NEUTRAL;

    private boolean isActivityResumed = false;
    private int insetLeft = 0;
    private int insetTop = 0;
    private int insetRight = 0;
    private int insetBottom = 0;

    private OnBackInvokedCallback backCallback;
    private boolean backCallbackRegistered = false;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        fonts = WalkieUi.Fonts.load(this);

        configureWindow();
        if (!BuildConfig.HAS_API && SmartTextPrefs.hasStoredApiState(this)) {
            SmartTextPrefs.clear(this);
        }
        if (!isAssisted()) {
            SmartTextPrefs.clearSelectionEditing(this);
        }
        boolean changedDelivery = WalkiePrefs.resetUnsupportedDirectMode(this);
        if (isAssisted() && !WalkiePrefs.isDirect(this)) {
            SmartTextPrefs.clearSelectionEditing(this);
        }
        restoreOrInitState(changedDelivery ? null : savedInstanceState);
        if (!BuildConfig.HAS_DIRECT_INPUT) {
            if (currentStep == STEP_DISCLOSURE) {
                currentStep = STEP_ONBOARDING;
            }
        }
        if (!isAssisted() || !WalkiePrefs.isDirect(this)) {
            if (currentStep == STEP_SELECTION_DISCLOSURE) {
                currentStep = WalkiePrefs.isOnboardingDone(this) ? STEP_HOME : STEP_ONBOARDING;
            }
        }
        buildRootHierarchy();
        setupPredictiveBack();
        renderIfChanged();
        if (pendingInitialScrollY > 0) {
            int restoreY = pendingInitialScrollY;
            pendingInitialScrollY = 0;
            postScrollTo(restoreY);
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        renderIfChanged();
    }

    @Override
    protected void onResume() {
        super.onResume();
        isActivityResumed = true;
        boolean changed = renderIfChanged();
        if (activeHeroView != null) {
            activeHeroView.setAnimating(true);
        }
        if (pendingSettingsReturn) {
            pendingSettingsReturn = false;
            if (!changed || (WalkiePrefs.isDirect(this) && !safeIsDirectConnected())) {
                scheduleStateRefresh(null);
            }
        }
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus && isActivityResumed && !isFinishing() && !isDestroyed()) {
            renderIfChanged();
        }
    }

    @Override
    protected void onPause() {
        isActivityResumed = false;
        cancelPendingRefreshes();
        if (activeHeroView != null) {
            activeHeroView.setAnimating(false);
        }
        super.onPause();
    }

    @Override
    protected void onStop() {
        if (activeHeroView != null) {
            activeHeroView.setAnimating(false);
        }
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        cancelPendingRefreshes();
        cancelPendingScroll();
        if (activeHeroView != null) {
            activeHeroView.setAnimating(false);
            activeHeroView = null;
        }
        unregisterBackCallback();
        super.onDestroy();
    }

    @Override
    protected void onSaveInstanceState(Bundle outState) {
        super.onSaveInstanceState(outState);
        outState.putInt(STATE_STEP, currentStep);
        outState.putInt("permission_return", permissionsReturnStep);
        outState.putInt(STATE_DISCLOSURE_RETURN, disclosureReturnStep);
        outState.putBoolean(STATE_PENDING_SETTINGS, pendingSettingsReturn);
        if (scrollView != null) {
            outState.putInt(STATE_SCROLL_Y, scrollView.getScrollY());
        }
        if (bannerMessage != null) {
            outState.putString(STATE_BANNER_MSG, bannerMessage);
            outState.putInt(STATE_BANNER_TONE, bannerTone);
        }
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (permissions == null || grantResults == null || permissions.length == 0 || grantResults.length == 0) {
            renderIfChanged();
            return;
        }
        boolean granted = grantResults[0] == PackageManager.PERMISSION_GRANTED;
        if (requestCode == REQ_RECORD_AUDIO) {
            if (granted) {
                setBanner(getString(R.string.walkie_ui_banner_mic_granted), TONE_SUCCESS);
            } else {
                setBanner(getString(R.string.walkie_ui_banner_mic_denied), TONE_WARNING);
            }
            renderIfChanged();
        } else if (requestCode == REQ_POST_NOTIFICATIONS) {
            if (granted) {
                setBanner(getString(R.string.walkie_ui_banner_notif_granted), TONE_SUCCESS);
            } else {
                setBanner(getString(R.string.walkie_ui_banner_notif_skipped), TONE_NEUTRAL);
            }
            renderIfChanged();
        }
    }

    @SuppressWarnings("deprecation")
    private void configureWindow() {
        Window window = getWindow();
        int bgColor = WalkieUi.color(this, R.color.walkie_bg);
        window.setBackgroundDrawable(new ColorDrawable(bgColor));
        window.setDecorFitsSystemWindows(false);
        if (Build.VERSION.SDK_INT < 35) {
            window.setStatusBarColor(Color.TRANSPARENT);
            window.setNavigationBarColor(Color.TRANSPARENT);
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

    private void restoreOrInitState(Bundle savedInstanceState) {
        if (savedInstanceState != null) {
            currentStep = savedInstanceState.getInt(STATE_STEP, STEP_ONBOARDING);
            permissionsReturnStep = savedInstanceState.getInt("permission_return", STEP_HOME);
            disclosureReturnStep = savedInstanceState.getInt(STATE_DISCLOSURE_RETURN, STEP_ONBOARDING);
            bannerMessage = savedInstanceState.getString(STATE_BANNER_MSG, null);
            bannerTone = savedInstanceState.getInt(STATE_BANNER_TONE, TONE_NEUTRAL);
            pendingSettingsReturn = savedInstanceState.getBoolean(STATE_PENDING_SETTINGS, false);
            pendingInitialScrollY = Math.max(0, savedInstanceState.getInt(STATE_SCROLL_Y, 0));
            return;
        }
        if (WalkiePrefs.isOnboardingDone(this)) {
            currentStep = STEP_HOME;
        } else {
            currentStep = STEP_ONBOARDING;
        }
    }

    private void buildRootHierarchy() {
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

        contentHost = new LinearLayout(this);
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
            android.graphics.Insets bars = insets.getInsets(
                    WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout()
            );
            if (bars.left != insetLeft || bars.top != insetTop
                    || bars.right != insetRight || bars.bottom != insetBottom) {
                insetLeft = bars.left;
                insetTop = bars.top;
                insetRight = bars.right;
                insetBottom = bars.bottom;
                applyScrollPadding();
            }
            return insets;
        });

        setContentView(root);
        applyLightSystemBars();
        applyScrollPadding();
    }

    private void applyScrollPadding() {
        if (scrollView == null) {
            return;
        }
        int baseH = WalkieUi.dp(this, 14f);
        int baseTop = WalkieUi.dp(this, 8f);
        int baseBottom = WalkieUi.dp(this, 18f);
        scrollView.setPadding(
                baseH + insetLeft,
                baseTop + insetTop,
                baseH + insetRight,
                baseBottom + insetBottom
        );
    }

    private void setupPredictiveBack() {
        backCallback = this::handleInAppBack;
        updateBackCallbackRegistration();
    }

    private void updateBackCallbackRegistration() {
        updateBackCallbackRegistration(WalkiePrefs.isOnboardingDone(this));
    }

    private void unregisterBackCallback() {
        if (backCallback != null && backCallbackRegistered) {
            try {
                getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(backCallback);
            } catch (RuntimeException ignored) {
                // Ignore if dispatcher already detached during teardown.
            }
            backCallbackRegistered = false;
        }
    }

    private void handleInAppBack() {
        if (currentStep == STEP_DISCLOSURE) {
            onDeclineDirectDisclosure();
        } else if (currentStep == STEP_SELECTION_DISCLOSURE) {
            onDeclineSelectionDisclosure();
        } else if (currentStep == STEP_PERMISSIONS && permissionsReturnStep == STEP_SETTINGS) {
            clearBanner();
            navigateTo(STEP_SETTINGS, false);
        } else if (currentStep == STEP_PERMISSIONS || currentStep == STEP_SETTINGS) {
            clearBanner();
            navigateTo(WalkiePrefs.isOnboardingDone(this) ? STEP_HOME : STEP_ONBOARDING, false);
        } else if (currentStep == STEP_ONBOARDING && WalkiePrefs.isOnboardingDone(this)) {
            navigateTo(STEP_HOME, false);
        }
    }

    private void navigateTo(int step, boolean resetScroll) {
        boolean stepChanged = (step != currentStep);
        if (stepChanged) {
            if (scrollView != null && currentStep >= 0 && currentStep < stepScrollY.length) {
                stepScrollY[currentStep] = scrollView.getScrollY();
            }
            currentStep = step;
            if (resetScroll && currentStep >= 0 && currentStep < stepScrollY.length) {
                stepScrollY[currentStep] = 0;
            }
        }
        updateBackCallbackRegistration();
        renderIfChanged();
        if (stepChanged && scrollView != null) {
            int targetY = (currentStep >= 0 && currentStep < stepScrollY.length)
                    ? stepScrollY[currentStep]
                    : 0;
            if (targetY == 0) {
                cancelPendingScroll();
                scrollView.scrollTo(0, 0);
            }
            postScrollTo(targetY);
        }
    }

    private void postScrollTo(int y) {
        if (scrollView == null) {
            return;
        }
        cancelPendingScroll();
        int targetY = Math.max(0, y);
        pendingScrollRunnable = () -> {
            pendingScrollRunnable = null;
            if (scrollView != null && !isFinishing() && !isDestroyed()) {
                scrollView.scrollTo(0, targetY);
            }
        };
        scrollView.post(pendingScrollRunnable);
    }

    private void cancelPendingScroll() {
        if (pendingScrollRunnable != null && scrollView != null) {
            scrollView.removeCallbacks(pendingScrollRunnable);
        }
        pendingScrollRunnable = null;
    }

    private void setBanner(String message, int tone) {
        bannerMessage = message;
        bannerTone = tone;
    }

    private void clearBanner() {
        bannerMessage = null;
        bannerTone = TONE_NEUTRAL;
    }

    // -------------------------------------------------------------------------
    // Rendering Dispatcher
    // -------------------------------------------------------------------------

    private RenderSnapshot captureRenderSnapshot() {
        boolean onboardingDone = WalkiePrefs.isOnboardingDone(this);
        boolean direct = WalkiePrefs.isDirect(this);
        boolean clipboardPreviewHidden = WalkiePrefs.isClipboardPreviewHidden(this);

        long smartTextRevision = 0L;
        boolean instantReplace = false;
        boolean selectionEditing = false;
        TranslationLanguage translationLanguage = null;
        boolean voiceNormal = false;
        if (BuildConfig.HAS_API
                && (currentStep == STEP_ONBOARDING
                || currentStep == STEP_HOME || currentStep == STEP_SETTINGS
                || currentStep == STEP_SELECTION_DISCLOSURE)) {
            smartTextRevision = SmartTextPrefs.revision();
            translationLanguage = SmartTextPrefs.translationLanguage(this);
            if (isAssisted()) {
                instantReplace = SmartTextPrefs.instantReplace(this);
                selectionEditing = direct && SmartTextPrefs.selectionEditing(this);
            }
            if (currentStep == STEP_SETTINGS) {
                voiceNormal = VoicePolishMode.isNormal(this);
            }
        }

        boolean running = false;
        boolean overlayOk = false;
        boolean micOk = false;
        boolean micBlocked = false;
        boolean a11yConnected = false;
        boolean a11yEnabledInSystem = false;
        boolean notifOk = false;
        boolean notifBlocked = false;

        if (currentStep != STEP_DISCLOSURE && currentStep != STEP_SELECTION_DISCLOSURE) {
            overlayOk = isOverlayGranted();
            micOk = isMicGranted();
            a11yConnected = safeIsDirectConnected();
            a11yEnabledInSystem = safeIsDirectEnabledInSystem();

            boolean notifPermOk = checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)
                    == PackageManager.PERMISSION_GRANTED;
            NotificationManager nm = getSystemService(NotificationManager.class);
            boolean notifEnabled = nm == null || nm.areNotificationsEnabled();
            notifOk = notifPermOk && notifEnabled;

            if (currentStep == STEP_PERMISSIONS) {
                micBlocked = !micOk
                        && WalkiePrefs.wasMicPermissionRequested(this)
                        && !shouldShowRequestPermissionRationale(Manifest.permission.RECORD_AUDIO);
                notifBlocked = !notifOk && (notifPermOk
                        || (WalkiePrefs.wasNotifPermissionRequested(this)
                        && !shouldShowRequestPermissionRationale(Manifest.permission.POST_NOTIFICATIONS)));
            } else {
                running = safeIsDictationRunning();
            }
        } else if (isAssisted()
                && (currentStep == STEP_ONBOARDING || currentStep == STEP_SELECTION_DISCLOSURE)) {
            a11yConnected = safeIsDirectConnected();
            a11yEnabledInSystem = safeIsDirectEnabledInSystem();
        }

        return new RenderSnapshot(
                currentStep,
                bannerMessage,
                bannerTone,
                onboardingDone,
                direct,
                clipboardPreviewHidden,
                smartTextRevision,
                instantReplace,
                selectionEditing,
                translationLanguage,
                voiceNormal,
                running,
                overlayOk,
                micOk,
                micBlocked,
                a11yConnected,
                a11yEnabledInSystem,
                notifOk,
                notifBlocked
        );
    }

    private boolean renderIfChanged() {
        if (contentHost == null) {
            return false;
        }
        RenderSnapshot snapshot = captureRenderSnapshot();
        updateBackCallbackRegistration(snapshot.onboardingDone);
        if (snapshot.equals(lastRenderedSnapshot)) {
            return false;
        }
        boolean sameStep = lastRenderedSnapshot != null && lastRenderedSnapshot.step == snapshot.step;
        int preservedScrollY = (sameStep && scrollView != null) ? scrollView.getScrollY() : 0;
        boolean hadHero = sameStep && activeHeroView != null;
        float preservedHeroPhase = hadHero ? activeHeroView.getPhase() : 0f;

        if (activeHeroView != null) {
            activeHeroView.setAnimating(false);
            activeHeroView = null;
        }
        contentHost.removeAllViews();

        switch (snapshot.step) {
            case STEP_ONBOARDING -> renderHome(snapshot);
            case STEP_SETTINGS -> renderSettings(snapshot);
            case STEP_DISCLOSURE -> renderDisclosure();
            case STEP_SELECTION_DISCLOSURE -> renderSelectionDisclosure();
            case STEP_PERMISSIONS -> renderPermissions(snapshot);
            case STEP_HOME -> renderHome(snapshot);
            default -> renderHome(snapshot);
        }

        lastRenderedSnapshot = snapshot;

        if (activeHeroView != null) {
            if (hadHero) {
                activeHeroView.setPhase(preservedHeroPhase);
            }
            activeHeroView.setAnimating(isActivityResumed);
        }
        if (sameStep && preservedScrollY > 0) {
            postScrollTo(preservedScrollY);
        }
        return true;
    }

    private void updateBackCallbackRegistration(boolean onboardingDone) {
        if (backCallback == null) {
            return;
        }
        boolean shouldIntercept = (currentStep == STEP_DISCLOSURE
                || currentStep == STEP_SELECTION_DISCLOSURE
                || currentStep == STEP_PERMISSIONS || currentStep == STEP_SETTINGS
                || (currentStep == STEP_ONBOARDING && onboardingDone));
        if (shouldIntercept && !backCallbackRegistered) {
            getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                    backCallback
            );
            backCallbackRegistered = true;
        } else if (!shouldIntercept && backCallbackRegistered) {
            unregisterBackCallback();
        }
    }

    // -------------------------------------------------------------------------
    // Screen 2: Separate Prominent Accessibility Disclosure (Direct Opt-In)
    // -------------------------------------------------------------------------

    private void renderDisclosure() {
        contentHost.addView(buildBrandTopBar());

        LinearLayout heroCard = WalkieUi.card(
                this,
                WalkieUi.color(this, R.color.walkie_surface),
                WalkieUi.color(this, R.color.walkie_teal_border),
                1.4f,
                20f,
                16f,
                16f
        );
        heroCard.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(heroCard, this, 0f, 12f, 0f, 0f);

        // Kicker row
        LinearLayout topRow = new LinearLayout(this);
        topRow.setOrientation(LinearLayout.HORIZONTAL);
        topRow.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        topRow.setGravity(Gravity.CENTER_VERTICAL);
        topRow.setLayoutParams(WalkieUi.lpMatchWrap());

        FrameLayout shieldWell = WalkieUi.iconWell(
                this,
                R.drawable.ic_walkie_shield,
                WalkieUi.color(this, R.color.walkie_teal_dark),
                WalkieUi.color(this, R.color.walkie_teal_soft),
                40f,
                22f
        );
        WalkieUi.setMargins(shieldWell, this, 0f, 0f, 10f, 0f);
        topRow.addView(shieldWell);

        TextView kicker = WalkieUi.pill(
                this,
                fonts,
                getString(R.string.walkie_ui_disclosure_kicker),
                WalkieUi.color(this, R.color.walkie_teal_soft),
                WalkieUi.color(this, R.color.walkie_teal_dark),
                WalkieUi.color(this, R.color.walkie_teal_border)
        );
        topRow.addView(kicker);
        heroCard.addView(topRow);

        boolean assisted = isAssisted();
        TextView title = WalkieUi.text(
                this,
                getString(assisted
                        ? R.string.walkie_ui_assisted_disclosure_title
                        : R.string.walkie_ui_disclosure_title),
                18f,
                WalkieUi.color(this, R.color.walkie_ink),
                fonts.bold
        );
        title.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(title, this, 0f, 12f, 0f, 0f);
        heroCard.addView(title);

        TextView intro = WalkieUi.text(
                this,
                getString(assisted
                        ? R.string.walkie_ui_assisted_disclosure_intro
                        : R.string.walkie_ui_disclosure_intro),
                13.5f,
                WalkieUi.color(this, R.color.walkie_ink_secondary),
                fonts.regular
        );
        intro.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(intro, this, 0f, 6f, 0f, 0f);
        heroCard.addView(intro);

        View sep = WalkieUi.divider(this);
        WalkieUi.setMargins(sep, this, 0f, 12f, 0f, 4f);
        heroCard.addView(sep);

        if (assisted) {
            addDisclosurePoint(heroCard,
                    getString(R.string.walkie_ui_assisted_disclosure_p1_title),
                    getString(R.string.walkie_ui_assisted_disclosure_p1_body));
            addDisclosurePoint(heroCard,
                    getString(R.string.walkie_ui_assisted_disclosure_p2_title),
                    getString(R.string.walkie_ui_assisted_disclosure_p2_body));
            addDisclosurePoint(heroCard,
                    getString(R.string.walkie_ui_assisted_disclosure_p3_title),
                    getString(R.string.walkie_ui_assisted_disclosure_p3_body));
            addDisclosurePoint(heroCard,
                    getString(R.string.walkie_ui_assisted_disclosure_p4_title),
                    getString(R.string.walkie_ui_assisted_disclosure_p4_body));
            addDisclosurePoint(heroCard,
                    getString(R.string.walkie_ui_assisted_disclosure_p5_title),
                    getString(R.string.walkie_ui_assisted_disclosure_p5_body));
        } else {
            addDisclosurePoint(heroCard,
                    getString(R.string.walkie_ui_disclosure_p1_title),
                    getString(R.string.walkie_ui_disclosure_p1_body));
            addDisclosurePoint(heroCard,
                    getString(R.string.walkie_ui_disclosure_p2_title),
                    getString(R.string.walkie_ui_disclosure_p2_body));
            addDisclosurePoint(heroCard,
                    getString(R.string.walkie_ui_disclosure_p3_title),
                    getString(R.string.walkie_ui_disclosure_p3_body));
            addDisclosurePoint(heroCard,
                    getString(R.string.walkie_ui_disclosure_p4_title),
                    getString(R.string.walkie_ui_disclosure_p4_body));
            addDisclosurePoint(heroCard,
                    getString(R.string.walkie_ui_disclosure_p5_title),
                    getString(R.string.walkie_ui_disclosure_p5_body));
        }

        contentHost.addView(heroCard);

        // Explicit Accept (consent + open Android Accessibility settings)
        LinearLayout acceptBtn = WalkieUi.primaryButton(
                this,
                fonts,
                getString(R.string.walkie_ui_disclosure_accept),
                R.drawable.ic_walkie_accessibility
        );
        acceptBtn.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(acceptBtn, this, 0f, 14f, 0f, 0f);
        acceptBtn.setOnClickListener(v -> onAcceptDirectDisclosure());
        contentHost.addView(acceptBtn);

        // Prominent Decline / Opt-out (stays on Clipboard, never opens Accessibility settings)
        LinearLayout declineBtn = WalkieUi.secondaryButton(
                this,
                fonts,
                getString(R.string.walkie_ui_disclosure_decline),
                R.drawable.ic_walkie_clipboard
        );
        declineBtn.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(declineBtn, this, 0f, 10f, 0f, 0f);
        declineBtn.setOnClickListener(v -> onDeclineDirectDisclosure());
        contentHost.addView(declineBtn);
    }

    private void addDisclosurePoint(LinearLayout parent, String title, String body) {
        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        row.setGravity(Gravity.TOP);
        row.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(row, this, 0f, 10f, 0f, 0f);

        View dot = new View(this);
        int dotPx = WalkieUi.dp(this, 7f);
        LinearLayout.LayoutParams dotLp = new LinearLayout.LayoutParams(dotPx, dotPx);
        dotLp.topMargin = WalkieUi.dp(this, 7f);
        dotLp.setMarginEnd(WalkieUi.dp(this, 10f));
        dot.setLayoutParams(dotLp);
        dot.setBackground(WalkieUi.roundedBg(
                WalkieUi.color(this, R.color.walkie_teal),
                Color.TRANSPARENT,
                0,
                WalkieUi.dpF(this, 999f)
        ));
        row.addView(dot);

        LinearLayout textCol = new LinearLayout(this);
        textCol.setOrientation(LinearLayout.VERTICAL);
        textCol.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        textCol.setLayoutParams(WalkieUi.lpWeight(1f));

        TextView t = WalkieUi.text(this, title, 13.5f, WalkieUi.color(this, R.color.walkie_ink), fonts.bold);
        TextView b = WalkieUi.text(this, body, 12.5f, WalkieUi.color(this, R.color.walkie_ink_secondary), fonts.regular);
        b.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(b, this, 0f, 2f, 0f, 0f);
        textCol.addView(t);
        textCol.addView(b);

        row.addView(textCol);
        parent.addView(row);
    }

    private void onAcceptDirectDisclosure() {
        clearBanner();
        stopDictationServiceSafe();
        WalkiePrefs.grantDirectConsentAndEnable(this);
        navigateTo(disclosureReturnStep == STEP_SETTINGS ? STEP_SETTINGS : STEP_PERMISSIONS, false);
        openAccessibilitySettings();
    }

    private void onDeclineDirectDisclosure() {
        if (WalkiePrefs.isDirect(this) || safeIsDictationRunning()) {
            stopDictationServiceSafe();
        }
        WalkiePrefs.setClipboardMode(this);
        SmartTextPrefs.clearSelectionEditing(this);
        safeDisableDirectService();
        setBanner(getString(R.string.walkie_ui_banner_clipboard_kept), TONE_NEUTRAL);
        navigateTo(disclosureReturnStep == STEP_PERMISSIONS ? STEP_PERMISSIONS : STEP_SETTINGS, true);
    }

    // -------------------------------------------------------------------------
    // Screen 2b: Separate Consent for Assisted Direct Selection Editing
    // -------------------------------------------------------------------------

    private void renderSelectionDisclosure() {
        contentHost.addView(buildBrandTopBar());

        LinearLayout heroCard = WalkieUi.card(
                this,
                WalkieUi.color(this, R.color.walkie_surface),
                WalkieUi.color(this, R.color.walkie_teal_border),
                1.4f,
                20f,
                16f,
                16f
        );
        heroCard.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(heroCard, this, 0f, 12f, 0f, 0f);

        LinearLayout topRow = new LinearLayout(this);
        topRow.setOrientation(LinearLayout.HORIZONTAL);
        topRow.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        topRow.setGravity(Gravity.CENTER_VERTICAL);
        topRow.setLayoutParams(WalkieUi.lpMatchWrap());

        FrameLayout shieldWell = WalkieUi.iconWell(
                this,
                R.drawable.ic_walkie_shield,
                WalkieUi.color(this, R.color.walkie_teal_dark),
                WalkieUi.color(this, R.color.walkie_teal_soft),
                40f,
                22f
        );
        WalkieUi.setMargins(shieldWell, this, 0f, 0f, 10f, 0f);
        topRow.addView(shieldWell);

        TextView kicker = WalkieUi.pill(
                this,
                fonts,
                getString(R.string.walkie_ui_selection_disclosure_kicker),
                WalkieUi.color(this, R.color.walkie_teal_soft),
                WalkieUi.color(this, R.color.walkie_teal_dark),
                WalkieUi.color(this, R.color.walkie_teal_border)
        );
        topRow.addView(kicker);
        heroCard.addView(topRow);

        TextView title = WalkieUi.text(
                this,
                getString(R.string.walkie_ui_selection_disclosure_title),
                18f,
                WalkieUi.color(this, R.color.walkie_ink),
                fonts.bold
        );
        title.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(title, this, 0f, 12f, 0f, 0f);
        heroCard.addView(title);

        TextView intro = WalkieUi.text(
                this,
                getString(R.string.walkie_ui_selection_disclosure_intro),
                13.5f,
                WalkieUi.color(this, R.color.walkie_ink_secondary),
                fonts.regular
        );
        intro.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(intro, this, 0f, 6f, 0f, 0f);
        heroCard.addView(intro);

        View sep = WalkieUi.divider(this);
        WalkieUi.setMargins(sep, this, 0f, 12f, 0f, 4f);
        heroCard.addView(sep);

        addDisclosurePoint(heroCard,
                getString(R.string.walkie_ui_selection_disclosure_p1_title),
                getString(R.string.walkie_ui_selection_disclosure_p1_body));
        addDisclosurePoint(heroCard,
                getString(R.string.walkie_ui_selection_disclosure_p2_title),
                getString(R.string.walkie_ui_selection_disclosure_p2_body));
        addDisclosurePoint(heroCard,
                getString(R.string.walkie_ui_selection_disclosure_p3_title),
                getString(R.string.walkie_ui_selection_disclosure_p3_body));
        addDisclosurePoint(heroCard,
                getString(R.string.walkie_ui_selection_disclosure_p4_title),
                getString(R.string.walkie_ui_selection_disclosure_p4_body));

        contentHost.addView(heroCard);

        LinearLayout acceptBtn = WalkieUi.primaryButton(
                this,
                fonts,
                getString(R.string.walkie_ui_selection_disclosure_accept),
                R.drawable.ic_walkie_check
        );
        acceptBtn.setTag(TAG_SELECTION_CONSENT_ACCEPT);
        acceptBtn.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(acceptBtn, this, 0f, 14f, 0f, 0f);
        acceptBtn.setOnClickListener(v -> onAcceptSelectionDisclosure());
        contentHost.addView(acceptBtn);

        LinearLayout declineBtn = WalkieUi.secondaryButton(
                this,
                fonts,
                getString(R.string.walkie_ui_selection_disclosure_decline),
                0
        );
        declineBtn.setTag(TAG_SELECTION_CONSENT_DECLINE);
        declineBtn.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(declineBtn, this, 0f, 10f, 0f, 0f);
        declineBtn.setOnClickListener(v -> onDeclineSelectionDisclosure());
        contentHost.addView(declineBtn);
    }

    private void onAcceptSelectionDisclosure() {
        if (!isAssisted() || !WalkiePrefs.isDirect(this) || !safeIsDirectEnabledInSystem()) {
            SmartTextPrefs.clearSelectionEditing(this);
            setBanner(getString(R.string.walkie_ui_banner_selection_needs_direct), TONE_WARNING);
            navigateTo(STEP_SETTINGS, false);
            return;
        }
        SmartTextPrefs.setSelectionEditing(this, true);
        setBanner(getString(R.string.walkie_ui_banner_selection_enabled), TONE_SUCCESS);
        navigateTo(STEP_SETTINGS, false);
    }

    private void onDeclineSelectionDisclosure() {
        setBanner(getString(R.string.walkie_ui_banner_selection_declined), TONE_NEUTRAL);
        navigateTo(STEP_SETTINGS, false);
    }

    // -------------------------------------------------------------------------
    // Screen 3: Detailed Staged Permissions & Recovery (On Demand)
    // -------------------------------------------------------------------------

    private void renderHome(RenderSnapshot s) {
        CompactUi ui = new CompactUi(this, fonts);
        LinearLayout header = ui.line();
        header.addView(ui.icon(R.drawable.ic_walkie, 30));
        TextView title = ui.label("واکی", 19, R.color.walkie_ink, true);
        title.setLayoutParams(WalkieUi.lpWeight(1f));
        header.addView(title);
        TextView settings = WalkieUi.textLinkButton(this, fonts, "تنظیمات",
                getColor(R.color.walkie_teal_dark));
        settings.setCompoundDrawablesRelativeWithIntrinsicBounds(R.drawable.ic_walkie_settings, 0, 0, 0);
        settings.setCompoundDrawablePadding(WalkieUi.dp(this, 7));
        settings.setTag("open-settings");
        settings.setOnClickListener(v -> {
            clearBanner();
            navigateTo(STEP_SETTINGS, true);
        });
        header.addView(settings);
        contentHost.addView(header);
        if (s.bannerMessage != null) contentHost.addView(buildBanner(s.bannerMessage, s.bannerTone));

        boolean ready = s.micOk && s.overlayOk && (!s.direct || s.a11yConnected);
        boolean running = s.running;
        LinearLayout hero = ui.stack();
        hero.setGravity(Gravity.CENTER_HORIZONTAL);
        int gap = Math.min(64, Math.max(20, getResources().getConfiguration().screenHeightDp / 13));
        WalkieUi.setPadding(hero, this, 12, gap, 12, gap);
        activeHeroView = new WalkieUi.HeroWaveformView(this, false);
        activeHeroView.setActive(running);
        activeHeroView.setLayoutParams(WalkieUi.lpMatchWrap());
        hero.addView(activeHeroView);
        String headline = running ? "میکروفون شناور روشن است"
                : ready ? "آمادهٔ دیکته" : "تبدیل گفتار به متن";
        TextView state = ui.label(headline, 20, R.color.walkie_ink, true);
        state.setGravity(Gravity.CENTER);
        state.setAccessibilityHeading(true);
        WalkieUi.setMargins(state, this, 0, 20, 0, 0);
        hero.addView(state);
        String detail = running
                ? (BuildConfig.HAS_API ? "برای دیکته یا ویرایش، روی میکروفون شناور بزنید." : "برای شروع دیکته، روی میکروفون شناور بزنید.")
                : ready ? (s.direct ? "متن در کادر فعال نوشته می‌شود." : "متن را از کلیپ‌بورد در چت بچسبانید.")
                : !s.overlayOk && !s.micOk ? "برای دیکته، میکروفون و نمایش روی برنامه‌ها را فعال کنید."
                : !s.overlayOk ? "نمایش روی برنامه‌ها را فعال کنید."
                : !s.micOk ? "دسترسی به میکروفون را فعال کنید."
                : "برای تایپ مستقیم، دسترسی واکی را بررسی کنید.";
        TextView hint = ui.label(detail, 14, R.color.walkie_ink_secondary, false);
        hint.setGravity(Gravity.CENTER);
        WalkieUi.setMargins(hint, this, 4, 8, 4, 0);
        hero.addView(hint);
        String action = running ? "خاموش کردن" : ready ? "روشن کردن میکروفون" : "راه‌اندازی میکروفون";
        LinearLayout button = running ? WalkieUi.secondaryButton(this, fonts, action, R.drawable.ic_walkie_stop)
                : WalkieUi.primaryButton(this, fonts, action, 0);
        button.setLayoutParams(WalkieUi.lpWrap());
        WalkieUi.setMargins(button, this, 0, 22, 0, 0);
        WalkieUi.setPadding(button, this, 24, 6, 24, 6);
        button.setTag("mic-control");
        button.setOnClickListener(v -> {
            clearBanner();
            if (running) onUserStopFloatingMic();
            else if (ready) startDictationServiceIfReady();
            else openPermissions();
        });
        hero.addView(button);
        contentHost.addView(hero);

        if (BuildConfig.HAS_API) {
            LinearLayout editor = ui.action("open-text-editor", "ویرایش متن",
                    "اصلاح گرامر، رسمی‌تر کردن و ترجمه", null, this::openTextEditor);
            ((ViewGroup) editor.getChildAt(0)).getChildAt(0).setTag("text-editor-title");
            editor.setContentDescription(getString(R.string.walkie_ui_editor_cd_open));
            editor.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_YES);
            editor.setAccessibilityDelegate(new View.AccessibilityDelegate() {
                @Override public void onInitializeAccessibilityNodeInfo(View host, AccessibilityNodeInfo info) {
                    super.onInitializeAccessibilityNodeInfo(host, info);
                    info.setClassName(Button.class.getName());
                }
            });
            ImageView icon = ui.icon(R.drawable.ic_walkie_direct, 23);
            icon.setColorFilter(getColor(R.color.walkie_teal_dark));
            editor.addView(icon, 0);
            WalkieUi.setPadding(editor, this, 16, 6, 16, 6);
            editor.setBackground(WalkieUi.rippleBg(getColor(R.color.walkie_surface),
                    getColor(R.color.walkie_ripple_teal), 0, 0, WalkieUi.dpF(this, 16)));
            contentHost.addView(editor);
        }
        String privacy = !BuildConfig.HAS_API ? "تشخیص گفتار روی گوشی است. این نسخه مجوز اینترنت ندارد."
                : SmartTextPrefs.enabled(this) ? "صدا روی گوشی می‌ماند. متن دیکته برای ویرایش به سرور شما می‌رود."
                : "تشخیص گفتار روی گوشی است. ویرایش آنلاین به سرور شما نیاز دارد.";
        if (!s.onboardingDone && BuildConfig.HAS_DIRECT_INPUT && !s.direct) {
            privacy += " تایپ مستقیم با دسترسی اختیاری در تنظیمات فعال می‌شود.";
        }
        TextView note = ui.label(privacy, 12, R.color.walkie_ink_secondary, false);
        note.setGravity(Gravity.CENTER);
        WalkieUi.setMargins(note, this, 16, 18, 16, 0);
        contentHost.addView(note);
    }

    private void openPermissions() {
        permissionsReturnStep = currentStep;
        clearBanner();
        navigateTo(STEP_PERMISSIONS, true);
    }

    private void subpageHeader(CompactUi ui, String title, String backTag) {
        LinearLayout header = ui.line();
        TextView name = ui.label(title, 20, R.color.walkie_ink, true);
        name.setAccessibilityHeading(true);
        name.setLayoutParams(WalkieUi.lpWeight(1f));
        header.addView(name);
        TextView back = WalkieUi.textLinkButton(this, fonts, "بازگشت", getColor(R.color.walkie_teal_dark));
        back.setTag(backTag);
        back.setOnClickListener(v -> handleInAppBack());
        header.addView(back);
        contentHost.addView(header);
        if (bannerMessage != null) contentHost.addView(buildBanner(bannerMessage, bannerTone));
    }

    private void renderSettings(RenderSnapshot s) {
        CompactUi ui = new CompactUi(this, fonts);
        subpageHeader(ui, "تنظیمات", "settings-back");
        LinearLayout input = ui.group(contentHost, "دیکته");
        if (BuildConfig.HAS_DIRECT_INPUT) {
            ui.add(input, ui.toggle("direct-mode", "تایپ مستقیم",
                    s.direct ? "درج در کادر فعال به‌جای کپی"
                            : isAssisted() ? "برای درج و ویرایش در چت با Accessibility"
                            : "اختیاری، با دسترسی Accessibility",
                    s.direct, true, checked -> {
                        if (checked) beginSwitchToDirect(STEP_SETTINGS);
                        else {
                            switchToClipboardAndRevokeDirect(true);
                            renderIfChanged();
                        }
                    }));
            if (!s.direct && s.a11yEnabledInSystem) {
                LinearLayout warning = ui.action(TAG_A11Y_DISABLE_NOW, "لغو دسترسی باقی‌مانده",
                        getString(R.string.walkie_ui_a11y_still_on_note), null, () -> {
                            safeDisableDirectService();
                            if (safeIsDirectEnabledInSystem()) openAccessibilitySettings();
                            scheduleStateRefresh(null);
                            renderIfChanged();
                        });
                warning.getChildAt(0).setTag(TAG_A11Y_STILL_ON);
                ui.add(input, warning);
            }
        }
        if (!s.direct) {
            ui.add(input, ui.toggle("clipboard-preview", "پنهان کردن پیش‌نمایش کلیپ‌بورد",
                    null, s.clipboardPreviewHidden, true,
                    hidden -> WalkiePrefs.setClipboardPreviewHidden(this, hidden)));
        }
        ui.add(input, ui.toggle("english-terms", "اصطلاحات انگلیسی",
                "نوشتن واژه‌های فنی به لاتین، آفلاین", SmartTextPrefs.english(this), true,
                on -> SmartTextPrefs.setEnglish(this, on)));

        if (BuildConfig.HAS_API) {
            LinearLayout edits = ui.group(contentHost, "ویرایش و ترجمه");
            boolean configured = !SmartTextPrefs.url(this).isBlank() && !SmartTextPrefs.model(this).isBlank();
            boolean voice = SmartTextPrefs.enabled(this);
            ui.add(edits, ui.action("api-config", "اتصال به سرور", "کلید API و ویرایش خودکار دیکته",
                    configured ? "تنظیم شده" : "تنظیم نشده", () -> openProvider(edits)));
            if (voice) {
                ui.add(edits, ui.toggle("api-disable-voice", "ویرایش خودکار دیکته",
                        "متن هر دیکته به سرور ارسال می‌شود.", true, true, on -> {
                            if (!on) {
                                SmartTextPrefs.disable(this);
                                renderIfChanged();
                            }
                        }));
            }
            ui.add(edits, VoicePolishMode.createToggleRow(this, fonts));
            ui.add(edits, SmartTextSettings.buildTranslationLanguageRow(this, fonts, lang -> renderIfChanged()));
            if (isAssisted() && s.direct) {
                boolean ready = s.a11yConnected || s.a11yEnabledInSystem;
                LinearLayout selection = ui.toggle(TAG_SELECTION_EDITING_SWITCH, "ویرایش متن انتخاب‌شده",
                        ready ? "از منوی میکروفون در همان برنامه" : "دسترسی تایپ مستقیم در اندروید خاموش است.",
                        s.selectionEditing, ready || s.selectionEditing, enabled -> {
                            if (!enabled) {
                                SmartTextPrefs.setSelectionEditing(this, false);
                                renderIfChanged();
                            } else {
                                clearBanner();
                                navigateTo(STEP_SELECTION_DISCLOSURE, true);
                            }
                        });
                selection.setTag(TAG_SELECTION_EDITING_ROW);
                ui.add(edits, selection);
                if (s.selectionEditing) {
                    LinearLayout instant = ui.toggle(TAG_INSTANT_REPLACE_SWITCH, "جایگزینی فوری",
                            "با انتخاب ابزار، متن بدون پیش‌نمایش ارسال و جایگزین می‌شود.",
                            s.instantReplace, ready || s.instantReplace,
                            on -> SmartTextPrefs.setInstantReplace(this, on));
                    instant.setTag(TAG_INSTANT_REPLACE_ROW);
                    ui.add(edits, instant);
                }
            }
        }
        LinearLayout privacy = ui.group(contentHost, "حریم خصوصی");
        boolean ready = s.micOk && s.overlayOk && (!s.direct || s.a11yConnected);
        ui.add(privacy, ui.action("settings-permissions", "دسترسی‌های واکی", null,
                ready ? "آماده" : "بررسی", this::openPermissions));
        TextView version = buildVersionFooter();
        version.setGravity(Gravity.CENTER);
        WalkieUi.setMargins(version, this, 0, 16, 0, 0);
        contentHost.addView(version);
    }

    private void openProvider(View anchor) {
        SmartTextSettings.openApiDialog(this, fonts, anchor, (message, tone) -> {
            if (message != null && !message.isBlank()) {
                setBanner(message, tone == SmartTextSettings.TONE_SUCCESS ? TONE_SUCCESS : TONE_NEUTRAL);
            }
            renderIfChanged();
        });
    }

    private void renderPermissions(RenderSnapshot s) {
        CompactUi ui = new CompactUi(this, fonts);
        subpageHeader(ui, getString(R.string.walkie_ui_perm_title), "permissions-back");
        LinearLayout required = ui.group(contentHost, "برای میکروفون شناور");
        ui.add(required, accessRow(ui, getString(R.string.walkie_ui_perm_overlay_title), "برای نمایش دکمهٔ شناور",
                s.overlayOk, this::openOverlaySettings));
        ui.add(required, accessRow(ui, getString(R.string.walkie_ui_perm_mic_title), "برای ضبط پس از لمس دکمه",
                s.micOk, s.micBlocked ? this::openAppDetailsSettings : this::requestMicPermission));
        if (s.direct) {
            ui.add(required, accessRow(ui, "تایپ مستقیم", "برای نوشتن در کادر فعال",
                    s.a11yConnected, this::openAccessibilityIfConsented));
            ui.add(required, ui.action("use-clipboard", "بازگشت به کلیپ‌بورد", null, null, () -> {
                switchToClipboardAndRevokeDirect(true);
                renderIfChanged();
            }));
        }
        LinearLayout optional = ui.group(contentHost, "اختیاری");
        ui.add(optional, accessRow(ui, "اعلان‌ها", "برای کنترل ضبط از نوار اعلان",
                s.notifOk, s.notifBlocked ? this::openAppNotificationSettings : this::requestNotificationPermission));
        if (s.overlayOk && s.micOk && (!s.direct || s.a11yConnected) && !safeIsDictationRunning()) {
            LinearLayout start = WalkieUi.primaryButton(this, fonts, "روشن کردن میکروفون", 0);
            LinearLayout.LayoutParams lp = WalkieUi.lpWrap();
            lp.gravity = Gravity.CENTER_HORIZONTAL;
            start.setLayoutParams(lp);
            WalkieUi.setMargins(start, this, 0, 24, 0, 0);
            start.setOnClickListener(v -> startDictationServiceIfReady());
            contentHost.addView(start);
        }
    }

    private LinearLayout accessRow(CompactUi ui, String name, String hint, boolean granted, Runnable request) {
        return ui.action(null, name, hint, granted ? "فعال" : "فعال‌سازی",
                granted ? this::openAppDetailsSettings : request);
    }

    private void openTextEditor() {
        if (!BuildConfig.HAS_API) {
            return;
        }
        Intent intent = new Intent().setClassName(this, TEXT_EDITOR_CLASS);
        try {
            startActivity(intent);
        } catch (ActivityNotFoundException | SecurityException e) {
            setBanner(getString(R.string.walkie_ui_editor_open_failed), TONE_WARNING);
            renderIfChanged();
        }
    }

    private TextView buildVersionFooter() {
        String versionName = BuildConfig.VERSION_NAME != null ? BuildConfig.VERSION_NAME : "";
        String versionMeta = versionName.isEmpty()
                ? String.valueOf(BuildConfig.VERSION_CODE)
                : versionName + " (" + BuildConfig.VERSION_CODE + ")";
        BidiFormatter bidi = BidiFormatter.getInstance(true);
        String label = "نسخهٔ " + bidi.unicodeWrap(versionMeta, TextDirectionHeuristics.LTR);
        TextView tv = WalkieUi.text(
                this,
                label,
                11.5f,
                WalkieUi.color(this, R.color.walkie_ink_muted),
                fonts.medium
        );
        tv.setTag("app-version");
        tv.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(tv, this, 4f, 6f, 4f, 0f);
        return tv;
    }

    private LinearLayout buildBrandTopBar() {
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

        LinearLayout nameCol = new LinearLayout(this);
        nameCol.setOrientation(LinearLayout.VERTICAL);
        nameCol.setLayoutDirection(View.LAYOUT_DIRECTION_RTL);
        nameCol.setLayoutParams(WalkieUi.lpWeight(1f));

        TextView brand = WalkieUi.text(
                this,
                getString(R.string.walkie_ui_brand_title),
                17f,
                WalkieUi.color(this, R.color.walkie_ink),
                fonts.bold
        );
        TextView tagline = WalkieUi.text(
                this,
                getString(R.string.walkie_ui_brand_tagline),
                11.5f,
                WalkieUi.color(this, R.color.walkie_ink_muted),
                fonts.regular
        );
        nameCol.addView(brand);
        nameCol.addView(tagline);
        bar.addView(nameCol);

        TextView offlinePill = WalkieUi.pill(
                this,
                fonts,
                getString(isAssisted()
                        ? R.string.walkie_ui_assisted_pill
                        : R.string.walkie_ui_offline_pill),
                WalkieUi.color(this, R.color.walkie_emerald_bg),
                WalkieUi.color(this, R.color.walkie_emerald),
                WalkieUi.color(this, R.color.walkie_emerald_border)
        );
        WalkieUi.setMargins(offlinePill, this, 6f, 0f, 0f, 0f);
        bar.addView(offlinePill);
        return bar;
    }

    private View buildBanner(String message, int tone) {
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
        } else {
            bg = WalkieUi.color(this, R.color.walkie_surface_warm);
            fg = WalkieUi.color(this, R.color.walkie_ink_secondary);
            border = WalkieUi.color(this, R.color.walkie_border);
        }

        TextView tv = WalkieUi.text(this, message, 12.5f, fg, fonts.medium);
        tv.setBackground(WalkieUi.roundedBg(bg, border, Math.max(1, WalkieUi.dp(this, 1f)), WalkieUi.dpF(this, 12f)));
        WalkieUi.setPadding(tv, this, 12f, 9f, 12f, 9f);
        tv.setLayoutParams(WalkieUi.lpMatchWrap());
        WalkieUi.setMargins(tv, this, 0f, 10f, 0f, 0f);
        tv.setOnClickListener(v -> {
            clearBanner();
            renderIfChanged();
        });
        return tv;
    }

    // -------------------------------------------------------------------------
    // Mode Switching & Service Integration
    // -------------------------------------------------------------------------

    private void beginSwitchToDirect(int returnStep) {
        stopDictationServiceSafe();
        clearBanner();
        if (WalkiePrefs.hasDirectConsent(this)) {
            WalkiePrefs.enableDirectIfConsented(this);
            if (hasAllRequiredPermissions()) renderIfChanged(); else openPermissions();
        } else {
            disclosureReturnStep = returnStep;
            navigateTo(STEP_DISCLOSURE, true);
        }
    }

    private void switchToClipboardAndRevokeDirect(boolean showBanner) {
        stopDictationServiceSafe();
        WalkiePrefs.setClipboardMode(this);
        SmartTextPrefs.clearSelectionEditing(this);
        safeDisableDirectService();
        if (showBanner) {
            setBanner(getString(R.string.walkie_ui_banner_direct_revoked), TONE_NEUTRAL);
        }
        if (safeIsDirectEnabledInSystem() && expectedRunningState == null) {
            scheduleStateRefresh(null);
        }
    }

    private void onScheduledRefreshTick() {
        if (!isActivityResumed || isFinishing() || isDestroyed()) {
            cancelPendingRefreshes();
            return;
        }
        boolean changed = renderIfChanged();
        boolean runningNow = safeIsDictationRunning();
        if (runningNow) {
            pendingServiceStart = false;
        }
        boolean settled = (expectedRunningState != null && runningNow == expectedRunningState)
                || (expectedRunningState == null && changed);
        if (settled || pendingRefreshChecks <= 0) {
            expectedRunningState = null;
            pendingRefreshChecks = 0;
            return;
        }
        pendingRefreshChecks--;
        mainHandler.postDelayed(refreshStateRunnable, REFRESH_SECOND_DELAY_MS);
    }

    private void startDictationServiceIfReady() {
        if (!isActivityResumed || isFinishing() || isDestroyed()) {
            return;
        }
        if (!hasAllRequiredPermissions()) {
            navigateTo(STEP_PERMISSIONS, true);
            return;
        }
        WalkiePrefs.setOnboardingDone(this, true);
        try {
            pendingServiceStart = true;
            startForegroundService(new Intent(this, DictationService.class));
            setBanner(getString(R.string.walkie_ui_banner_bubble_started), TONE_SUCCESS);
            navigateTo(STEP_HOME, true);
            scheduleStateRefresh(Boolean.TRUE);
        } catch (RuntimeException e) {
            pendingServiceStart = false;
            setBanner(getString(R.string.walkie_ui_banner_start_failed), TONE_WARNING);
            renderIfChanged();
        }
    }

    private void onUserStopFloatingMic() {
        stopDictationServiceExplicit();
        setBanner(getString(R.string.walkie_ui_banner_bubble_stopped), TONE_NEUTRAL);
        renderIfChanged();
    }

    private void stopDictationServiceSafe() {
        if (!safeIsDictationRunning() && !pendingServiceStart) {
            return;
        }
        stopDictationServiceExplicit();
    }

    private void stopDictationServiceExplicit() {
        boolean shouldRefresh = safeIsDictationRunning() || pendingServiceStart;
        pendingServiceStart = false;
        try {
            stopService(new Intent(this, DictationService.class));
        } catch (RuntimeException ignored) {
            // Ignore if service was not active.
        }
        if (shouldRefresh) {
            scheduleStateRefresh(Boolean.FALSE);
        }
    }

    private void scheduleStateRefresh(Boolean expectedRunning) {
        if (!isActivityResumed || isFinishing() || isDestroyed()) {
            return;
        }
        mainHandler.removeCallbacks(refreshStateRunnable);
        expectedRunningState = expectedRunning;
        pendingRefreshChecks = 1;
        mainHandler.postDelayed(refreshStateRunnable, REFRESH_FIRST_DELAY_MS);
    }

    private void cancelPendingRefreshes() {
        mainHandler.removeCallbacks(refreshStateRunnable);
        pendingRefreshChecks = 0;
        expectedRunningState = null;
    }

    private boolean safeIsDictationRunning() {
        try {
            return DictationService.isRunning();
        } catch (RuntimeException ignored) {
            return false;
        }
    }

    private boolean safeIsDirectConnected() {
        try {
            return DirectInputService.isConnected();
        } catch (RuntimeException ignored) {
            return false;
        }
    }

    private boolean safeIsDirectEnabledInSystem() {
        return BuildConfig.HAS_DIRECT_INPUT
                && (safeIsDirectConnected() || DirectInputService.isEnabledInSystem(this));
    }

    private void safeDisableDirectService() {
        try {
            DirectInputService.disableIfConnected();
        } catch (RuntimeException ignored) {
            // Ignore if accessibility service is already disconnected.
        }
    }

    // -------------------------------------------------------------------------
    // Live Permission Checks, Staged Requests & Settings Recovery
    // -------------------------------------------------------------------------

    private boolean isOverlayGranted() {
        return Settings.canDrawOverlays(this);
    }

    private boolean isMicGranted() {
        return checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED;
    }

    private boolean hasAllRequiredPermissions() {
        if (!isOverlayGranted() || !isMicGranted()) {
            return false;
        }
        if (WalkiePrefs.isDirect(this)) {
            return WalkiePrefs.hasDirectConsent(this) && safeIsDirectConnected();
        }
        return true;
    }

    private void requestMicPermission() {
        WalkiePrefs.markMicPermissionRequested(this);
        requestPermissions(new String[]{Manifest.permission.RECORD_AUDIO}, REQ_RECORD_AUDIO);
    }

    private void requestNotificationPermission() {
        WalkiePrefs.markNotifPermissionRequested(this);
        requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, REQ_POST_NOTIFICATIONS);
    }

    private void openOverlaySettings() {
        Intent specific = new Intent(
                Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                Uri.parse("package:" + getPackageName())
        );
        if (!launchSettingsIntent(specific)) {
            launchSettingsIntent(new Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION));
        }
    }

    private void openAccessibilityIfConsented() {
        if (!WalkiePrefs.hasDirectConsent(this)) {
            disclosureReturnStep = STEP_PERMISSIONS;
            navigateTo(STEP_DISCLOSURE, true);
            return;
        }
        openAccessibilitySettings();
    }

    private void openAccessibilitySettings() {
        if (BuildConfig.HAS_DIRECT_INPUT) {
            launchSettingsIntent(new Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS));
        }
    }

    private void openAppDetailsSettings() {
        Intent intent = new Intent(
                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                Uri.fromParts("package", getPackageName(), null)
        );
        launchSettingsIntent(intent);
    }

    private void openAppNotificationSettings() {
        Intent intent = new Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                .putExtra(Settings.EXTRA_APP_PACKAGE, getPackageName());
        if (!launchSettingsIntent(intent)) {
            openAppDetailsSettings();
        }
    }

    private boolean launchSettingsIntent(Intent intent) {
        try {
            pendingSettingsReturn = true;
            startActivity(intent);
            return true;
        } catch (ActivityNotFoundException | SecurityException e) {
            pendingSettingsReturn = false;
            setBanner(getString(R.string.walkie_ui_banner_settings_failed), TONE_WARNING);
            renderIfChanged();
            return false;
        }
    }
}
