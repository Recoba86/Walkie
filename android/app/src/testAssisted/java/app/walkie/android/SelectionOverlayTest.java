package app.walkie.android;

import android.app.Service;
import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.os.Looper;
import android.os.PersistableBundle;
import android.view.InputDevice;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewParent;
import android.view.WindowManager;
import android.widget.EditText;
import android.widget.ScrollView;
import android.widget.TextView;
import java.io.IOException;
import java.lang.reflect.Proxy;
import java.util.ArrayDeque;
import java.util.Queue;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.Executor;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;
import org.junit.After;
import org.junit.Before;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.Shadows;
import org.robolectric.android.controller.ServiceController;
import org.robolectric.annotation.Config;
import org.robolectric.shadows.ShadowSettings;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

/**
 * Focused Robolectric contract and security tests for Assisted {@link SelectionOverlay}.
 */
@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class SelectionOverlayTest {

    private Context app;
    private ServiceController<DictationService> serviceController;
    private DictationService service;
    private FakeEnvironment env;
    private FakeDraftProvider draftProvider;
    private ManualExecutor manualExecutor;
    private SelectionOverlay overlay;

    @Before
    public void setUp() {
        org.robolectric.shadows.ShadowChoreographer.setPaused(true);
        app = RuntimeEnvironment.getApplication();
        ShadowSettings.setCanDrawOverlays(true);
        WalkiePrefs.setClipboardPreviewHidden(app, false);
        serviceController = Robolectric.buildService(DictationService.class).create();
        service = serviceController.get();

        env = new FakeEnvironment();
        draftProvider = new FakeDraftProvider();
        manualExecutor = new ManualExecutor();

        SelectionOverlay.environmentOverride = env;
        SelectionOverlay.draftProviderOverride = draftProvider;
        SelectionOverlay.executorOverride = manualExecutor;

        overlay = new SelectionOverlay(service);
    }

    // Give WindowManager a traversal to attach the overlay and clear its sync barrier.
    private void advanceFrame() {
        Shadows.shadowOf(Looper.getMainLooper()).idleFor(java.time.Duration.ofMillis(32));
    }

    @After
    public void tearDown() {
        if (overlay != null) {
            overlay.dismiss();
        }
        SelectionOverlay.environmentOverride = null;
        SelectionOverlay.draftProviderOverride = null;
        SelectionOverlay.executorOverride = null;
        WalkiePrefs.setClipboardPreviewHidden(app, false);
        if (serviceController != null) {
            serviceController.destroy();
        }
    }

    @Test
    public void openReturnsFalseForFallbackWhenUnoptedUnconfiguredLockedOrInvalidSelection() {
        draftProvider.nextDraft = new FakeDraft("Valid selection");

        // Invalid / unknown modes
        for (String badMode : new String[] {null, "", "UNKNOWN", "grammar", "POLISH"}) {
            assertFalse(overlay.open(badMode));
            assertFalse(overlay.isShowing());
        }
        assertEquals(0, draftProvider.captureCalls);

        // Missing Direct Input opt-in
        env.direct = false;
        assertFalse(overlay.open("GRAMMAR"));
        assertFalse(overlay.isShowing());
        assertEquals(0, draftProvider.captureCalls);
        env.direct = true;

        // Missing separate selection-editing consent
        env.selectionEditing = false;
        assertFalse(overlay.open("GRAMMAR"));
        assertFalse(overlay.isShowing());
        assertEquals(0, draftProvider.captureCalls);
        env.selectionEditing = true;

        // Unconfigured API provider
        env.configured = false;
        assertFalse(overlay.open("FORMAL"));
        assertFalse(overlay.isShowing());
        assertEquals(0, draftProvider.captureCalls);
        env.configured = true;

        // Locked screen
        env.unlocked = false;
        assertFalse(overlay.open("TRANSLATE"));
        assertFalse(overlay.isShowing());
        assertEquals(0, draftProvider.captureCalls);
        env.unlocked = true;

        // Overlay permission revoked
        env.canDrawOverlays = false;
        assertFalse(overlay.open("GRAMMAR"));
        assertFalse(overlay.isShowing());
        assertEquals(0, draftProvider.captureCalls);
        env.canDrawOverlays = true;

        // Null draft
        draftProvider.nextDraft = null;
        assertFalse(overlay.open("GRAMMAR"));
        assertFalse(overlay.isShowing());
        assertEquals(1, draftProvider.captureCalls);

        // Blank, invisible-only, NUL-containing, and over-limit selections
        String overLimit = "a".repeat(PolishClient.MAX_INPUT_CHARS + 1);
        for (String badText : new String[] {
                null,
                "",
                "   \n\t ",
                "\u200c\u200b\u00a0\u202f\u200f",
                "hello\0world",
                overLimit
        }) {
            draftProvider.nextDraft = new FakeDraft(badText);
            assertFalse(overlay.open("GRAMMAR"));
            assertFalse(overlay.isShowing());
        }

        assertEquals(0, env.editCalls);
        assertEquals(0, manualExecutor.pendingCount());
    }

    @Test
    public void overlayWindowIsNonFocusableSecureBoundedScrollableRtlAndFiltersObscuredTouches() {
        String longSource = "متن آزمایشی بسیار طولانی برای بررسی محدودیت ارتفاع. ".repeat(70);
        assertTrue(longSource.length() <= PolishClient.MAX_INPUT_CHARS);
        draftProvider.nextDraft = new FakeDraft(longSource);
        env.nextResponse = "نسخه ویرایش‌شده طولانی. ".repeat(120);

        assertTrue(overlay.open("GRAMMAR"));
        assertTrue(overlay.isShowing());

        WindowManager.LayoutParams params = overlay.currentLayoutParamsForTest();
        View root = overlay.currentRootViewForTest();
        assertNotNull(params);
        assertNotNull(root);

        assertEquals(WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY, params.type);
        assertNotEquals(0, params.flags & WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE);
        assertNotEquals(0, params.flags & WindowManager.LayoutParams.FLAG_SECURE);
        assertEquals(View.LAYOUT_DIRECTION_RTL, root.getLayoutDirection());
        assertTrue(root.getFilterTouchesWhenObscured());

        // Host selection preservation: entire overlay tree is non-focusable with no EditText.
        assertNoFocusableOrEditTextViews(root);

        TextView sourceView = root.findViewWithTag(SelectionOverlay.TAG_SOURCE);
        assertNotNull(sourceView);
        assertFalse(sourceView.isSaveEnabled());
        assertFalse(sourceView.onCheckIsTextEditor());
        assertEquals(View.IMPORTANT_FOR_AUTOFILL_NO, sourceView.getImportantForAutofill());
        assertEquals(View.IMPORTANT_FOR_CONTENT_CAPTURE_NO, sourceView.getImportantForContentCapture());

        ScrollView scrollView = root.findViewWithTag(SelectionOverlay.TAG_SCROLL);
        assertNotNull(scrollView);

        // Measure and verify bounded height even with a long selection.
        int wSpec = View.MeasureSpec.makeMeasureSpec(params.width, View.MeasureSpec.EXACTLY);
        int hSpec = View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED);
        root.measure(wSpec, hSpec);
        root.layout(0, 0, root.getMeasuredWidth(), root.getMeasuredHeight());
        assertTrue("Overlay height must stay bounded", root.getMeasuredHeight() <= WalkieUi.dp(service, 360f));

        View sendBtn = root.findViewWithTag(SelectionOverlay.TAG_SEND);
        assertNotNull(sendBtn);
        advanceFrame();
        assertTrue(sendBtn.getHeight() >= WalkieUi.dp(service, 48));
        assertTrue(scrollView.getHeight() > 0);
        float[] center = centerInAncestor(sendBtn, root);
        assertTrue(center[1] < root.getHeight());

        // Obscured tap must be blocked by TouchGuard.
        dispatchTap(root, center[0], center[1], MotionEvent.FLAG_WINDOW_IS_OBSCURED);
        assertEquals(0, manualExecutor.pendingCount());

        // Partially obscured tap mid-gesture must also be blocked.
        dispatchPartiallyObscuredTap(root, center[0], center[1]);
        assertEquals(0, manualExecutor.pendingCount());

        // Clean tap succeeds.
        dispatchTap(root, center[0], center[1], 0);
        advanceFrame();
        assertEquals(1, manualExecutor.pendingCount());
        manualExecutor.runAll();
        advanceFrame();
        View replace = root.findViewWithTag(SelectionOverlay.TAG_REPLACE);
        assertEquals(View.VISIBLE, root.findViewWithTag(SelectionOverlay.TAG_PREVIEW_CARD).getVisibility());
        root.measure(wSpec, hSpec);
        root.layout(0, 0, root.getMeasuredWidth(), root.getMeasuredHeight());
        assertTrue(replace.getHeight() >= WalkieUi.dp(service, 48));
        assertTrue(centerInAncestor(replace, root)[1] < root.getHeight());
        assertTrue(scrollView.getHeight() > 0);
    }

    @Test
    public void defaultFlowShowsSourceProviderAndTranslationLabelThenPreviewsBeforeReplaceAndCopy() {
        ClipboardManager clipboard = seedClipboard("SECRET_CLIPBOARD");
        String source = "  سلام دنیا  ";
        FakeDraft draft = new FakeDraft(source);
        draftProvider.nextDraft = draft;
        env.instantReplace = false;
        env.translationLabel = "انگلیسی";
        env.nextResponse = "  Hello world  ";

        assertTrue(overlay.open("TRANSLATE"));
        assertTrue(overlay.isShowing());
        assertEquals(0, env.editCalls);
        assertEquals(0, manualExecutor.pendingCount());
        assertEquals("SECRET_CLIPBOARD", readClipboardText(clipboard));

        View root = overlay.currentRootViewForTest();
        TextView titleView = root.findViewWithTag(SelectionOverlay.TAG_TITLE);
        TextView destView = root.findViewWithTag(SelectionOverlay.TAG_DESTINATION);
        TextView disclosureView = root.findViewWithTag(SelectionOverlay.TAG_DISCLOSURE);
        TextView sourceView = root.findViewWithTag(SelectionOverlay.TAG_SOURCE);
        View sendBtn = root.findViewWithTag(SelectionOverlay.TAG_SEND);
        View previewCard = root.findViewWithTag(SelectionOverlay.TAG_PREVIEW_CARD);

        assertTrue(titleView.getText().toString().contains("انگلیسی"));
        assertTrue(destView.getText().toString().contains("api.example.invalid"));
        assertTrue(destView.getText().toString().contains("demo-model"));
        assertTrue(disclosureView.getText().toString().contains("انگلیسی"));
        assertEquals(source, sourceView.getText().toString());
        assertEquals(View.VISIBLE, sendBtn.getVisibility());
        assertEquals(View.GONE, previewCard.getVisibility());

        // Explicit Send button triggers off-main edit.
        sendBtn.performClick();
        assertEquals(1, manualExecutor.pendingCount());
        assertEquals(View.VISIBLE, root.findViewWithTag(SelectionOverlay.TAG_PROGRESS).getVisibility());

        manualExecutor.runAll();
        advanceFrame();

        assertEquals(1, env.editCalls);
        assertEquals(TextEditorClient.Mode.TRANSLATE, env.lastMode);
        assertEquals(source, env.lastSource);
        assertEquals(0, draft.replaceCalls);
        assertEquals("SECRET_CLIPBOARD", readClipboardText(clipboard));

        // Preview displays validated output with preserved outer whitespace.
        assertEquals(View.VISIBLE, previewCard.getVisibility());
        TextView previewText = root.findViewWithTag(SelectionOverlay.TAG_PREVIEW_TEXT);
        assertEquals("  Hello world  ", previewText.getText().toString());

        // Explicit Copy writes to clipboard honoring sensitive-preview preference without replacing.
        WalkiePrefs.setClipboardPreviewHidden(app, false);
        root.findViewWithTag(SelectionOverlay.TAG_COPY).performClick();
        assertEquals("  Hello world  ", readClipboardText(clipboard));
        PersistableBundle plainExtras = clipboard.getPrimaryClipDescription().getExtras();
        assertFalse(plainExtras != null && plainExtras.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE, false));

        WalkiePrefs.setClipboardPreviewHidden(app, true);
        root.findViewWithTag(SelectionOverlay.TAG_COPY).performClick();
        assertEquals("  Hello world  ", readClipboardText(clipboard));
        PersistableBundle extras = clipboard.getPrimaryClipDescription().getExtras();
        assertNotNull(extras);
        assertTrue(extras.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE, false));
        assertEquals(0, draft.replaceCalls);
        assertTrue(overlay.isShowing());

        // Explicit Replace writes to the current draft and dismisses cleanly.
        root.findViewWithTag(SelectionOverlay.TAG_REPLACE).performClick();
        assertEquals(1, draft.replaceCalls);
        assertEquals("  Hello world  ", draft.lastReplacement);
        assertFalse(overlay.isShowing());
    }

    @Test
    public void editorChangeClosesPreviewAndCancelsPendingInstantSend() {
        FakeDraft draft = new FakeDraft("Private selection");
        draftProvider.nextDraft = draft;
        assertTrue(overlay.open("GRAMMAR"));
        DirectInputService.editorChanged();
        assertFalse(overlay.isShowing());
        assertNull(overlay.currentRootViewForTest());
        env.instantReplace = true;
        assertTrue(overlay.open("TRANSLATE"));
        DirectInputService.editorChanged();
        manualExecutor.runAll();
        advanceFrame();
        assertEquals(0, env.editCalls);
        assertEquals(0, draft.replaceCalls);
        assertFalse(overlay.isShowing());
    }

    @Test
    public void instantReplaceSubmitsAtModeTapAndReplacesOnlyValidatedIdenticalSelection() {
        ClipboardManager clipboard = seedClipboard("UNTOUCHED_CLIPBOARD");
        env.instantReplace = true;

        // 1) Happy path with preserved outer whitespace
        FakeDraft draft = new FakeDraft("\tshe go to work ");
        draftProvider.nextDraft = draft;
        env.nextResponse = "  She goes to work  ";

        assertTrue(overlay.open("GRAMMAR"));
        assertTrue(overlay.isShowing());
        assertEquals(1, manualExecutor.pendingCount());

        manualExecutor.runAll();
        advanceFrame();

        assertEquals(1, env.editCalls);
        assertEquals(TextEditorClient.Mode.GRAMMAR, env.lastMode);
        assertEquals(1, draft.replaceCalls);
        assertEquals("\tShe goes to work ", draft.lastReplacement);
        assertFalse(overlay.isShowing());
        assertEquals("UNTOUCHED_CLIPBOARD", readClipboardText(clipboard));

        // 2) Invalid invisible-only response must NEVER replace
        FakeDraft invalidDraft = new FakeDraft("fix me");
        draftProvider.nextDraft = invalidDraft;
        env.nextResponse = "\u200c\u200b\u00a0 ";

        assertTrue(overlay.open("FORMAL"));
        manualExecutor.runAll();
        advanceFrame();

        assertEquals(0, invalidDraft.replaceCalls);
        assertTrue(overlay.isShowing());
        assertEquals(View.VISIBLE,
                overlay.currentRootViewForTest().findViewWithTag(SelectionOverlay.TAG_STATUS).getVisibility());
        overlay.dismiss();

        // 3) Turning instantReplace OFF mid-flight falls back to preview instead of auto-replacing
        FakeDraft toggledOffDraft = new FakeDraft("please check");
        draftProvider.nextDraft = toggledOffDraft;
        env.nextResponse = "Please check.";

        assertTrue(overlay.open("GRAMMAR"));
        env.instantReplace = false;
        manualExecutor.runAll();
        advanceFrame();

        assertEquals(0, toggledOffDraft.replaceCalls);
        assertTrue(overlay.isShowing());
        assertEquals(View.VISIBLE,
                overlay.currentRootViewForTest().findViewWithTag(SelectionOverlay.TAG_PREVIEW_CARD).getVisibility());
    }

    @Test
    public void cancelsAndSuppressesOnLockOverlayRevocationStaleSettingsDismissAndSessionChange() {
        // 1) Screen off broadcast cancels in-flight request and dismisses
        FakeDraft lockDraft = new FakeDraft("keep private");
        draftProvider.nextDraft = lockDraft;
        env.instantReplace = true;
        env.nextResponse = "Keep private.";

        assertTrue(overlay.open("GRAMMAR"));
        assertEquals(1, manualExecutor.pendingCount());
        overlay.screenOffReceiverForTest().onReceive(service, new Intent(Intent.ACTION_SCREEN_OFF));
        assertFalse(overlay.isShowing());
        manualExecutor.runAll();
        advanceFrame();
        assertEquals(0, lockDraft.replaceCalls);

        // 1b) Locked state without broadcast aborts in-flight request and suppresses replace
        FakeDraft lockedStateDraft = new FakeDraft("locked state");
        draftProvider.nextDraft = lockedStateDraft;
        assertTrue(overlay.open("GRAMMAR"));
        env.unlocked = false;
        manualExecutor.runAll();
        advanceFrame();
        assertEquals(0, lockedStateDraft.replaceCalls);
        assertFalse(overlay.isShowing());
        env.unlocked = true;

        // 2) Overlay permission revoked mid-flight aborts and suppresses replace
        FakeDraft overlayDraft = new FakeDraft("overlay test");
        draftProvider.nextDraft = overlayDraft;
        assertTrue(overlay.open("GRAMMAR"));
        env.canDrawOverlays = false;
        manualExecutor.runAll();
        advanceFrame();
        assertEquals(0, overlayDraft.replaceCalls);
        assertFalse(overlay.isShowing());
        env.canDrawOverlays = true;

        // 3) Settings revision changed mid-flight suppresses instant replace
        FakeDraft revDraft = new FakeDraft("settings changed");
        draftProvider.nextDraft = revDraft;
        assertTrue(overlay.open("GRAMMAR"));
        env.revision++;
        manualExecutor.runAll();
        advanceFrame();
        assertEquals(0, revDraft.replaceCalls);
        assertFalse(overlay.isShowing());

        // 4) Session changed mid-flight suppresses instant replace and dismisses
        FakeDraft sessionDraft = new FakeDraft("old field");
        draftProvider.nextDraft = sessionDraft;
        assertTrue(overlay.open("GRAMMAR"));
        sessionDraft.current = false;
        manualExecutor.runAll();
        advanceFrame();
        assertEquals(0, sessionDraft.replaceCalls);
        assertFalse(overlay.isShowing());

        // 5) Default mode: stale selection before Send blocks network call; dismiss is idempotent & reusable
        env.instantReplace = false;
        FakeDraft staleBeforeSend = new FakeDraft("changed before send");
        draftProvider.nextDraft = staleBeforeSend;
        assertTrue(overlay.open("FORMAL"));
        staleBeforeSend.current = false;
        int editsBefore = env.editCalls;
        overlay.currentRootViewForTest().findViewWithTag(SelectionOverlay.TAG_SEND).performClick();
        assertEquals(editsBefore, env.editCalls);
        assertEquals(0, manualExecutor.pendingCount());

        overlay.dismiss();
        overlay.dismiss(); // idempotent
        assertFalse(overlay.isShowing());

        // 6) Reusable after dismiss; stale session before Replace tap disables Replace and keeps Copy
        FakeDraft staleBeforeReplace = new FakeDraft("edited text");
        draftProvider.nextDraft = staleBeforeReplace;
        env.nextResponse = "Edited text.";
        assertTrue(overlay.open("FORMAL"));
        View root = overlay.currentRootViewForTest();
        root.findViewWithTag(SelectionOverlay.TAG_SEND).performClick();
        manualExecutor.runAll();
        advanceFrame();

        staleBeforeReplace.current = false;
        View replaceBtn = root.findViewWithTag(SelectionOverlay.TAG_REPLACE);
        replaceBtn.performClick();
        assertEquals(0, staleBeforeReplace.replaceCalls);
        assertFalse(replaceBtn.isEnabled());
        assertTrue(root.findViewWithTag(SelectionOverlay.TAG_COPY).isEnabled());
        assertTrue(overlay.isShowing());

        // 7) Host replace() returning false shows error banner instead of dismissing
        FakeDraft failingReplace = new FakeDraft("cannot commit");
        failingReplace.replaceResult = false;
        draftProvider.nextDraft = failingReplace;
        assertTrue(overlay.open("GRAMMAR"));
        View root2 = overlay.currentRootViewForTest();
        root2.findViewWithTag(SelectionOverlay.TAG_SEND).performClick();
        manualExecutor.runAll();
        advanceFrame();

        root2.findViewWithTag(SelectionOverlay.TAG_REPLACE).performClick();
        assertEquals(1, failingReplace.replaceCalls);
        assertTrue(overlay.isShowing());
        assertFalse(root2.findViewWithTag(SelectionOverlay.TAG_REPLACE).isEnabled());
        assertEquals(View.VISIBLE, root2.findViewWithTag(SelectionOverlay.TAG_STATUS).getVisibility());
    }

    @Test
    public void neverPollsDraftAndCallsDraftMethodsStrictlyOnMainThread() throws Exception {
        // Off-main open must fail closed without touching draft provider.
        AtomicBoolean offMainOpen = new AtomicBoolean(true);
        CountDownLatch openLatch = new CountDownLatch(1);
        Thread offMain = new Thread(() -> {
            offMainOpen.set(overlay.open("GRAMMAR"));
            openLatch.countDown();
        });
        offMain.start();
        assertTrue(openLatch.await(3, TimeUnit.SECONDS));
        assertFalse(offMainOpen.get());
        assertEquals(0, draftProvider.captureCalls);

        // Background request repeatedly polls active.getAsBoolean() off-main without touching draft.
        FakeDraft draft = new FakeDraft("check thread affinity");
        draft.assertMainThread = true;
        draftProvider.nextDraft = draft;
        env.instantReplace = true;
        env.nextResponse = "Check thread affinity.";
        env.activeChecksDuringEdit = 15;

        CountDownLatch workerDone = new CountDownLatch(1);
        AtomicReference<Throwable> workerError = new AtomicReference<>();
        SelectionOverlay.executorOverride = runnable -> {
            Thread worker = new Thread(() -> {
                try {
                    runnable.run();
                } catch (Throwable t) {
                    workerError.set(t);
                } finally {
                    workerDone.countDown();
                }
            }, "test-worker");
            worker.start();
        };

        assertTrue(overlay.open("GRAMMAR"));
        assertTrue(workerDone.await(3, TimeUnit.SECONDS));
        assertNull(workerError.get());
        assertEquals(0, draft.isCurrentCalls);

        advanceFrame();
        assertEquals(1, draftProvider.captureCalls);
        assertEquals(1, draft.textCalls);
        assertEquals(1, draft.isCurrentCalls);
        assertEquals(1, draft.replaceCalls);
        assertFalse(overlay.isShowing());
    }

    @Test
    public void windowManagerAddViewFailureAndUnexpectedDetachCleanUpSafely() {
        WindowManager realWm = service.getSystemService(WindowManager.class);
        AtomicBoolean failAddView = new AtomicBoolean(true);
        AtomicInteger removeCalls = new AtomicInteger(0);

        WindowManager proxiedWm = (WindowManager) Proxy.newProxyInstance(
                WindowManager.class.getClassLoader(),
                new Class<?>[] {WindowManager.class},
                (proxy, method, args) -> {
                    String name = method.getName();
                    if ("addView".equals(name) && failAddView.get()) {
                        throw new SecurityException("overlay denied");
                    }
                    if ("removeViewImmediate".equals(name)) {
                        removeCalls.incrementAndGet();
                    }
                    return method.invoke(realWm, args);
                }
        );

        Service wrappedService = new Service() {
            {
                attachBaseContext(service);
            }

            @Override
            public Object getSystemService(String name) {
                if (Context.WINDOW_SERVICE.equals(name)) {
                    return proxiedWm;
                }
                return super.getSystemService(name);
            }

            @Override
            public android.os.IBinder onBind(Intent intent) {
                return null;
            }
        };

        SelectionOverlay isolated = new SelectionOverlay(wrappedService);
        draftProvider.nextDraft = new FakeDraft("hello world");

        assertFalse(isolated.open("GRAMMAR"));
        assertFalse(isolated.isShowing());

        // Succeeds once WindowManager permits addView, then handles unexpected detach cleanly.
        failAddView.set(false);
        assertTrue(isolated.open("GRAMMAR"));
        assertTrue(isolated.isShowing());
        View attachedRoot = isolated.currentRootViewForTest();
        assertNotNull(attachedRoot);
        advanceFrame();
        assertTrue(attachedRoot.isAttachedToWindow());
        realWm.removeViewImmediate(attachedRoot);
        assertFalse(isolated.isShowing());

        isolated.dismiss();
        assertEquals(0, removeCalls.get());
    }

    // -------------------------------------------------------------------------
    // Test Helpers & Fakes
    // -------------------------------------------------------------------------

    private ClipboardManager seedClipboard(String secret) {
        ClipboardManager clipboard = app.getSystemService(ClipboardManager.class);
        assertNotNull(clipboard);
        clipboard.setPrimaryClip(ClipData.newPlainText("seed", secret));
        return clipboard;
    }

    private static String readClipboardText(ClipboardManager clipboard) {
        ClipData clip = clipboard.getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0) {
            return null;
        }
        CharSequence cs = clip.getItemAt(0).getText();
        return cs != null ? cs.toString() : null;
    }

    private static void assertNoFocusableOrEditTextViews(View view) {
        assertFalse("Overlay must not contain EditText", view instanceof EditText);
        assertFalse("Overlay view must not be focusable: " + view, view.isFocusable());
        assertFalse("Overlay view must not be focusable in touch mode: " + view,
                view.isFocusableInTouchMode());
        if (view instanceof ViewGroup group) {
            for (int i = 0; i < group.getChildCount(); i++) {
                assertNoFocusableOrEditTextViews(group.getChildAt(i));
            }
        }
    }

    private static float[] centerInAncestor(View child, View ancestor) {
        float x = child.getWidth() * 0.5f;
        float y = child.getHeight() * 0.5f;
        View current = child;
        while (current != null && current != ancestor) {
            x += current.getLeft() - current.getScrollX();
            y += current.getTop() - current.getScrollY();
            ViewParent parent = current.getParent();
            current = parent instanceof View ? (View) parent : null;
        }
        return new float[] {x, y};
    }

    private static void dispatchTap(View root, float x, float y, int flags) {
        MotionEvent down = obtainEvent(MotionEvent.ACTION_DOWN, x, y, flags);
        MotionEvent up = obtainEvent(MotionEvent.ACTION_UP, x, y, flags);
        try {
            root.dispatchTouchEvent(down);
            root.dispatchTouchEvent(up);
        } finally {
            down.recycle();
            up.recycle();
        }
    }

    private static void dispatchPartiallyObscuredTap(View root, float x, float y) {
        MotionEvent down = obtainEvent(MotionEvent.ACTION_DOWN, x, y, 0);
        MotionEvent move = obtainEvent(
                MotionEvent.ACTION_MOVE, x, y, MotionEvent.FLAG_WINDOW_IS_PARTIALLY_OBSCURED);
        MotionEvent up = obtainEvent(MotionEvent.ACTION_UP, x, y, 0);
        try {
            root.dispatchTouchEvent(down);
            root.dispatchTouchEvent(move);
            root.dispatchTouchEvent(up);
        } finally {
            down.recycle();
            move.recycle();
            up.recycle();
        }
    }

    private static MotionEvent obtainEvent(int action, float x, float y, int flags) {
        MotionEvent.PointerProperties props = new MotionEvent.PointerProperties();
        props.id = 0;
        MotionEvent.PointerCoords coords = new MotionEvent.PointerCoords();
        coords.x = x;
        coords.y = y;
        return MotionEvent.obtain(
                0L,
                1L,
                action,
                1,
                new MotionEvent.PointerProperties[] {props},
                new MotionEvent.PointerCoords[] {coords},
                0,
                0,
                1f,
                1f,
                0,
                0,
                InputDevice.SOURCE_TOUCHSCREEN,
                flags
        );
    }

    private static final class FakeDraft implements SelectionOverlay.DraftHandle {
        final String text;
        boolean current = true;
        boolean replaceResult = true;
        boolean assertMainThread = false;
        int textCalls = 0;
        int isCurrentCalls = 0;
        int replaceCalls = 0;
        String lastReplacement;

        FakeDraft(String text) {
            this.text = text;
        }

        @Override
        public String text() {
            checkThread();
            textCalls++;
            return text;
        }

        @Override
        public boolean isCurrent(Context context) {
            checkThread();
            isCurrentCalls++;
            return current;
        }

        @Override
        public boolean replace(Context context, String replacement) {
            checkThread();
            replaceCalls++;
            lastReplacement = replacement;
            return replaceResult;
        }

        private void checkThread() {
            if (assertMainThread) {
                assertEquals("Draft adapter must be called on main thread only",
                        Looper.getMainLooper(), Looper.myLooper());
            }
        }
    }

    private static final class FakeDraftProvider implements SelectionOverlay.DraftProvider {
        FakeDraft nextDraft;
        int captureCalls = 0;

        @Override
        public SelectionOverlay.DraftHandle capture(Context context) {
            assertEquals(Looper.getMainLooper(), Looper.myLooper());
            captureCalls++;
            return nextDraft;
        }
    }

    private static final class FakeEnvironment implements SelectionOverlay.Environment {
        volatile boolean direct = true;
        volatile boolean selectionEditing = true;
        volatile boolean configured = true;
        volatile long revision = 1L;
        volatile boolean instantReplace = false;
        volatile String url = "https://api.example.invalid/v1";
        volatile String model = "demo-model";
        volatile String translationLabel = "انگلیسی";
        volatile boolean canDrawOverlays = true;
        volatile boolean unlocked = true;
        volatile String nextResponse = "Edited.";
        volatile IOException nextError;
        volatile int activeChecksDuringEdit = 1;

        volatile int editCalls = 0;
        volatile TextEditorClient.Mode lastMode;
        volatile String lastSource;

        @Override
        public boolean isDirect(Context context) {
            return direct;
        }

        @Override
        public boolean selectionEditing(Context context) {
            return selectionEditing;
        }

        @Override
        public boolean configured(Context context) {
            return configured;
        }

        @Override
        public long revision() {
            return revision;
        }

        @Override
        public boolean instantReplace(Context context) {
            return instantReplace;
        }

        @Override
        public String url(Context context) {
            return url;
        }

        @Override
        public String model(Context context) {
            return model;
        }

        @Override
        public String translationLanguageLabel(Context context) {
            return translationLabel;
        }

        @Override
        public String edit(
                Context context,
                String source,
                TextEditorClient.Mode mode,
                BooleanSupplier active
        ) throws IOException {
            editCalls++;
            lastSource = source;
            lastMode = mode;
            for (int i = 0; i < activeChecksDuringEdit; i++) {
                if (!active.getAsBoolean()) {
                    throw new IOException("cancelled");
                }
            }
            if (nextError != null) {
                throw nextError;
            }
            return nextResponse;
        }

        @Override
        public boolean canDrawOverlays(Context context) {
            return canDrawOverlays;
        }

        @Override
        public boolean isScreenUnlocked(Context context) {
            return unlocked;
        }
    }

    private static final class ManualExecutor implements Executor {
        private final Queue<Runnable> queue = new ArrayDeque<>();

        @Override
        public void execute(Runnable command) {
            queue.add(command);
        }

        int pendingCount() {
            return queue.size();
        }

        void runAll() {
            while (!queue.isEmpty()) {
                queue.poll().run();
            }
        }
    }
}
