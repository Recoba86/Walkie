package app.walkie.android;

import android.content.Context;
import android.os.Looper;
import android.view.InputDevice;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;
import android.view.WindowManager;
import android.widget.LinearLayout;
import android.widget.TextView;
import java.lang.reflect.Field;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.atomic.AtomicInteger;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.Shadows;
import org.robolectric.annotation.Config;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

/**
 * Focused Robolectric tests for {@link FloatingMic} quick-action Persian RTL menu behavior,
 * long-press/tap/drag interactions, API-gated text actions, non-focusable outside-touch handling,
 * recording/processing preservation, TouchGuard protection, and teardown cleanup.
 */
@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class FloatingMicMenuTest {
    @org.junit.Before public void manualOverlayFrames() {
        // Avoid unbounded window-insets traversal in the Android 13 simulator.
        org.robolectric.shadows.ShadowChoreographer.setPaused(true);
    }


    @Test
    public void singleTapStartsDictationAndLongPressWithoutDragOpensMenu() throws Exception {
        Context context = RuntimeEnvironment.getApplication();
        RecordingCallbacks callbacks = new RecordingCallbacks();
        FloatingMic mic = new FloatingMic(context, callbacks, true);
        mic.attach();
        try {
            View root = view(mic, "rootContainer");
            View bubble = view(mic, "idleBubble");
            View menu = view(mic, "actionMenu");
            WindowManager.LayoutParams lp = (WindowManager.LayoutParams) field(mic, "layoutParams");
            layoutRoot(root);

            assertEquals("شروع ضبط با واکی", bubble.getContentDescription().toString());
            float[] center = centerInRoot(root, bubble);

            // Single tap on collapsed idle bubble starts dictation directly and keeps menu GONE.
            dispatchTouch(root, MotionEvent.ACTION_DOWN, 100L, 100L, center[0], center[1]);
            dispatchTouch(root, MotionEvent.ACTION_UP, 100L, 140L, center[0], center[1]);
            assertEquals(View.GONE, menu.getVisibility());
            assertEquals(1, callbacks.primaryClicks.get());
            assertTrue((lp.flags & WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE) != 0);
            assertEquals(0, lp.flags & WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH);

            // Long press without drag opens menu without starting dictation and stays open after ACTION_UP.
            layoutRoot(root);
            center = centerInRoot(root, bubble);
            long longPressMs = ViewConfiguration.getLongPressTimeout();
            dispatchTouch(root, MotionEvent.ACTION_DOWN, 300L, 300L, center[0], center[1]);
            Shadows.shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(longPressMs + 50L));
            assertEquals(View.VISIBLE, menu.getVisibility());
            assertEquals(1, callbacks.primaryClicks.get());
            assertEquals("بستن منوی واکی", bubble.getContentDescription().toString());
            assertTrue((lp.flags & WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE) != 0);
            assertTrue((lp.flags & WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH) != 0);
            dispatchTouch(root, MotionEvent.ACTION_UP, 300L, 300L + longPressMs + 60L, center[0], center[1]);
            assertEquals(View.VISIBLE, menu.getVisibility());
            assertEquals(1, callbacks.primaryClicks.get());

            // Tapping idle bubble while menu is open collapses it without starting dictation.
            layoutRoot(root);
            center = centerInRoot(root, bubble);
            dispatchTouch(root, MotionEvent.ACTION_DOWN, 900L, 900L, center[0], center[1]);
            dispatchTouch(root, MotionEvent.ACTION_UP, 900L, 940L, center[0], center[1]);
            assertEquals(View.GONE, menu.getVisibility());
            assertEquals(1, callbacks.primaryClicks.get());
            assertEquals("شروع ضبط با واکی", bubble.getContentDescription().toString());
            assertEquals(0, lp.flags & WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH);

            // Re-open menu via long press, then drag -> collapses menu without starting dictation.
            assertTrue(bubble.performLongClick());
            assertEquals(View.VISIBLE, menu.getVisibility());
            assertFalse(bubble.performLongClick());
            layoutRoot(root);
            center = centerInRoot(root, bubble);
            int dragDelta = ViewConfiguration.get(context).getScaledTouchSlop() + 24;
            dispatchTouch(root, MotionEvent.ACTION_DOWN, 1_000L, 1_000L, center[0], center[1]);
            dispatchTouch(root, MotionEvent.ACTION_MOVE, 1_000L, 1_030L, center[0], center[1] + dragDelta);
            assertEquals(View.GONE, menu.getVisibility());
            dispatchTouch(root, MotionEvent.ACTION_UP, 1_000L, 1_060L, center[0], center[1] + dragDelta);
            assertEquals(View.GONE, menu.getVisibility());
            assertEquals(1, callbacks.primaryClicks.get());

            // Dragging before long-press timeout cancels long-press and triggers neither menu nor dictation.
            layoutRoot(root);
            center = centerInRoot(root, bubble);
            dispatchTouch(root, MotionEvent.ACTION_DOWN, 2_000L, 2_000L, center[0], center[1]);
            dispatchTouch(root, MotionEvent.ACTION_MOVE, 2_000L, 2_020L, center[0], center[1] + dragDelta);
            Shadows.shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(longPressMs + 50L));
            assertEquals(View.GONE, menu.getVisibility());
            dispatchTouch(root, MotionEvent.ACTION_UP, 2_000L, 2_000L + longPressMs + 60L,
                    center[0], center[1] + dragDelta);
            assertEquals(View.GONE, menu.getVisibility());
            assertEquals(1, callbacks.primaryClicks.get());
        } finally {
            mic.detach();
        }
    }

    @Test
    public void apiEnabledMenuShowsPersianRtlActionsAndHidesBeforeInvokingCallbacks()
            throws Exception {
        Context context = RuntimeEnvironment.getApplication();
        List<String> events = new ArrayList<>();
        final FloatingMic[] micHolder = new FloatingMic[1];
        FloatingMic.Callbacks callbacks = new FloatingMic.Callbacks() {
            @Override
            public void onPrimaryMicClicked() {
                assertMenuHidden(micHolder[0]);
                events.add("PRIMARY");
            }

            @Override
            public void onCancelClicked() {}

            @Override
            public void onStopServiceClicked() {
                assertMenuHidden(micHolder[0]);
                events.add("STOP");
            }

            @Override
            public void onOverlayDetachedUnexpectedly() {}

            @Override
            public void onVoiceTranslateClicked() {
                assertMenuHidden(micHolder[0]);
                events.add("VOICE_TRANSLATE");
            }

            @Override
            public void onTextAction(String mode) {
                assertMenuHidden(micHolder[0]);
                events.add("TEXT:" + mode);
            }
        };

        FloatingMic mic = new FloatingMic(context, callbacks, true);
        micHolder[0] = mic;
        mic.attach();
        try {
            View bubble = view(mic, "idleBubble");
            View menu = view(mic, "actionMenu");
            LinearLayout itemsColumn = (LinearLayout) view(mic, "menuItemsColumn");
            LinearLayout dictateRow = (LinearLayout) view(mic, "menuDictateRow");
            LinearLayout voiceTranslateRow = (LinearLayout) view(mic, "menuVoiceTranslateRow");
            LinearLayout grammarRow = (LinearLayout) view(mic, "menuGrammarRow");
            LinearLayout formalRow = (LinearLayout) view(mic, "menuFormalRow");
            LinearLayout translateRow = (LinearLayout) view(mic, "menuTranslateRow");
            LinearLayout closeRow = (LinearLayout) view(mic, "menuCloseRow");

            assertNotNull(dictateRow);
            assertNotNull(voiceTranslateRow);
            assertNotNull(grammarRow);
            assertNotNull(formalRow);
            assertNotNull(translateRow);
            assertNotNull(closeRow);
            assertEquals(itemsColumn.indexOfChild(dictateRow) + 1, itemsColumn.indexOfChild(voiceTranslateRow));
            assertEquals(itemsColumn.indexOfChild(voiceTranslateRow) + 1, itemsColumn.indexOfChild(grammarRow));

            assertTrue(bubble.performLongClick());
            layoutRoot(view(mic, "rootContainer"));
            assertEquals(View.LAYOUT_DIRECTION_RTL, menu.getLayoutDirection());
            assertEquals(View.LAYOUT_DIRECTION_RTL, dictateRow.getLayoutDirection());
            assertEquals(View.LAYOUT_DIRECTION_RTL, voiceTranslateRow.getLayoutDirection());
            assertEquals("تبدیل گفتار به متن", rowLabel(dictateRow));
            assertEquals("گفتار و ترجمه به انگلیسی", rowLabel(voiceTranslateRow));
            assertEquals("اصلاح گرامر", rowLabel(grammarRow));
            assertEquals("رسمی‌تر", rowLabel(formalRow));
            assertEquals("ترجمه به انگلیسی", rowLabel(translateRow));
            assertEquals("بستن واکی", rowLabel(closeRow));

            assertEquals(View.VISIBLE, menu.getVisibility());
            dictateRow.performClick();
            assertEquals(View.GONE, menu.getVisibility());

            if (BuildConfig.HAS_API) {
                SmartTextPrefs.setTranslationLanguage(context, TranslationLanguage.GERMAN);
                try {
                    assertTrue(bubble.performLongClick());
                    assertEquals("گفتار و ترجمه به آلمانی", rowLabel(voiceTranslateRow));
                    assertEquals("ترجمه به آلمانی", rowLabel(translateRow));
                    voiceTranslateRow.performClick();
                    assertEquals(View.GONE, menu.getVisibility());
                } finally {
                    SmartTextPrefs.setTranslationLanguage(context, TranslationLanguage.ENGLISH);
                }
            } else {
                assertTrue(bubble.performLongClick());
                voiceTranslateRow.performClick();
                assertEquals(View.GONE, menu.getVisibility());
            }

            assertTrue(bubble.performLongClick());
            grammarRow.performClick();
            assertEquals(View.GONE, menu.getVisibility());

            assertTrue(bubble.performLongClick());
            formalRow.performClick();
            assertEquals(View.GONE, menu.getVisibility());

            assertTrue(bubble.performLongClick());
            translateRow.performClick();
            assertEquals(View.GONE, menu.getVisibility());

            assertTrue(bubble.performLongClick());
            closeRow.performClick();
            assertEquals(View.GONE, menu.getVisibility());

            assertEquals(
                    List.of("PRIMARY", "VOICE_TRANSLATE", "TEXT:GRAMMAR", "TEXT:FORMAL", "TEXT:TRANSLATE", "STOP"),
                    events);
        } finally {
            mic.detach();
        }
    }

    @Test
    public void apiDisabledMenuOmitsTextActionsAndDefaultConstructorMatchesBuildConfig()
            throws Exception {
        Context context = RuntimeEnvironment.getApplication();
        RecordingCallbacks callbacks = new RecordingCallbacks();
        FloatingMic offlineMic = new FloatingMic(context, callbacks, false);
        offlineMic.attach();
        try {
            View bubble = view(offlineMic, "idleBubble");
            View menu = view(offlineMic, "actionMenu");
            LinearLayout dictateRow = (LinearLayout) view(offlineMic, "menuDictateRow");
            LinearLayout closeRow = (LinearLayout) view(offlineMic, "menuCloseRow");

            assertNotNull(dictateRow);
            assertNotNull(closeRow);
            assertNull(field(offlineMic, "menuVoiceTranslateRow"));
            assertNull(field(offlineMic, "menuGrammarRow"));
            assertNull(field(offlineMic, "menuFormalRow"));
            assertNull(field(offlineMic, "menuTranslateRow"));

            bubble.performClick();
            assertEquals(View.GONE, menu.getVisibility());
            assertEquals(1, callbacks.primaryClicks.get());

            assertTrue(bubble.performLongClick());
            assertEquals(View.VISIBLE, menu.getVisibility());
            dictateRow.performClick();
            assertEquals(2, callbacks.primaryClicks.get());
            assertTrue(callbacks.textActions.isEmpty());

            assertTrue(bubble.performLongClick());
            closeRow.performClick();
            assertEquals(1, callbacks.stopClicks.get());
        } finally {
            offlineMic.detach();
        }

        FloatingMic defaultMic = new FloatingMic(context, callbacks);
        assertEquals(BuildConfig.HAS_API, field(defaultMic, "textActionsEnabled"));
    }

    @Test
    public void lifecycleCollapseOutsideTouchTouchGuardActivePhasesAndTeardownCleanup()
            throws Exception {
        Context context = RuntimeEnvironment.getApplication();
        RecordingCallbacks callbacks = new RecordingCallbacks();
        FloatingMic mic = new FloatingMic(context, callbacks, true);
        mic.attach();
        try {
            View root = view(mic, "rootContainer");
            View bubble = view(mic, "idleBubble");
            View menu = view(mic, "actionMenu");
            View grammarRow = view(mic, "menuGrammarRow");

            // 1. Package-private collapseMenu() closes an open menu cleanly.
            assertTrue(bubble.performLongClick());
            assertEquals(View.VISIBLE, menu.getVisibility());
            mic.collapseMenu();
            assertEquals(View.GONE, menu.getVisibility());

            // 2. ACTION_OUTSIDE collapses menu and returns false (never interferes with host).
            assertTrue(bubble.performLongClick());
            assertEquals(View.VISIBLE, menu.getVisibility());
            MotionEvent outside = MotionEvent.obtain(50L, 50L, MotionEvent.ACTION_OUTSIDE, -10f, -10f, 0);
            try {
                assertFalse(root.dispatchTouchEvent(outside));
            } finally {
                outside.recycle();
            }
            assertEquals(View.GONE, menu.getVisibility());

            // 3. TouchGuard blocks obscured touches on open menu rows.
            assertTrue(bubble.performLongClick());
            layoutRoot(root);
            float[] rowCenter = centerInRoot(root, grammarRow);
            dispatchObscured(root, MotionEvent.ACTION_DOWN, 60L, rowCenter[0], rowCenter[1]);
            dispatchObscured(root, MotionEvent.ACTION_UP, 80L, rowCenter[0], rowCenter[1]);
            assertTrue(callbacks.textActions.isEmpty());
            assertEquals(View.VISIBLE, menu.getVisibility());

            // 4. Entering RECORDING/PROCESSING collapses menu and preserves tap, timer & cancel behavior.
            mic.setPhase(DictationState.Phase.RECORDING);
            assertEquals(View.GONE, menu.getVisibility());
            assertEquals(View.GONE, bubble.getVisibility());
            assertEquals(View.VISIBLE, view(mic, "activePill").getVisibility());
            TextView timerView = (TextView) view(mic, "timerView");
            assertEquals("0:00 / 3:00", timerView.getText().toString());
            mic.updateRecordingTimer(180_000L, DictationState.DEFAULT_MAX_DURATION_MS);
            assertEquals("3:00 / 3:00", timerView.getText().toString());
            view(mic, "activePrimaryCircle").performClick();
            view(mic, "cancelButton").performClick();
            assertEquals(1, callbacks.primaryClicks.get());
            assertEquals(1, callbacks.cancelClicks.get());

            mic.setPhase(DictationState.Phase.PROCESSING);
            assertEquals(View.GONE, menu.getVisibility());
            assertEquals(View.VISIBLE, view(mic, "activePill").getVisibility());
            view(mic, "cancelButton").performClick();
            assertEquals(2, callbacks.cancelClicks.get());

            mic.setPhase(DictationState.Phase.IDLE);
            assertEquals(View.VISIBLE, bubble.getVisibility());
            assertEquals(View.GONE, menu.getVisibility());

            // 5. Detach clears menu references and resets menu state.
            assertTrue(bubble.performLongClick());
            assertEquals(View.VISIBLE, menu.getVisibility());
        } finally {
            mic.detach();
        }
        assertFalse(mic.isAttached());
        assertFalse((Boolean) field(mic, "menuExpanded"));
        assertNull(field(mic, "actionMenu"));
        assertNull(field(mic, "menuDictateRow"));
        assertNull(field(mic, "menuVoiceTranslateRow"));
        assertNull(field(mic, "menuGrammarRow"));
        assertNull(field(mic, "menuFormalRow"));
        assertNull(field(mic, "menuTranslateRow"));
        assertNull(field(mic, "menuCloseRow"));
        assertNull(field(mic, "idleBubble"));
        assertNull(field(mic, "rootContainer"));
    }

    private static void assertMenuHidden(FloatingMic mic) {
        try {
            View menu = view(mic, "actionMenu");
            assertEquals(View.GONE, menu.getVisibility());
            assertFalse((Boolean) field(mic, "menuExpanded"));
        } catch (Exception e) {
            throw new AssertionError(e);
        }
    }

    private static String rowLabel(LinearLayout row) {
        TextView label = (TextView) row.getChildAt(1);
        assertEquals(View.TEXT_DIRECTION_RTL, label.getTextDirection());
        assertEquals(label.getText().toString(), row.getContentDescription().toString());
        return label.getText().toString();
    }

    private static void layoutRoot(View root) {
        root.measure(
                View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED),
                View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED));
        root.layout(0, 0, root.getMeasuredWidth(), root.getMeasuredHeight());
    }

    private static float[] centerInRoot(View root, View target) {
        float x = target.getWidth() * 0.5f;
        float y = target.getHeight() * 0.5f;
        View current = target;
        while (current != null && current != root) {
            x += current.getLeft();
            y += current.getTop();
            current = (current.getParent() instanceof View) ? (View) current.getParent() : null;
        }
        return new float[]{x, y};
    }

    private static void dispatchTouch(
            View root, int action, long downTime, long eventTime, float x, float y) {
        MotionEvent event = MotionEvent.obtain(downTime, eventTime, action, x, y, 0);
        try {
            root.dispatchTouchEvent(event);
        } finally {
            event.recycle();
        }
    }

    private static void dispatchObscured(View root, int action, long time, float x, float y) {
        MotionEvent.PointerProperties pointer = new MotionEvent.PointerProperties();
        pointer.id = 0;
        MotionEvent.PointerCoords coords = new MotionEvent.PointerCoords();
        coords.x = x;
        coords.y = y;
        MotionEvent event = MotionEvent.obtain(
                60L,
                time,
                action,
                1,
                new MotionEvent.PointerProperties[]{pointer},
                new MotionEvent.PointerCoords[]{coords},
                0,
                0,
                1f,
                1f,
                0,
                0,
                InputDevice.SOURCE_TOUCHSCREEN,
                MotionEvent.FLAG_WINDOW_IS_OBSCURED);
        try {
            root.dispatchTouchEvent(event);
        } finally {
            event.recycle();
        }
    }

    private static View view(FloatingMic mic, String name) throws Exception {
        return (View) field(mic, name);
    }

    private static Object field(FloatingMic mic, String name) throws Exception {
        Field f = FloatingMic.class.getDeclaredField(name);
        f.setAccessible(true);
        return f.get(mic);
    }

    private static final class RecordingCallbacks implements FloatingMic.Callbacks {
        final AtomicInteger primaryClicks = new AtomicInteger();
        final AtomicInteger cancelClicks = new AtomicInteger();
        final AtomicInteger stopClicks = new AtomicInteger();
        final List<String> textActions = new ArrayList<>();

        @Override
        public void onPrimaryMicClicked() {
            primaryClicks.incrementAndGet();
        }

        @Override
        public void onCancelClicked() {
            cancelClicks.incrementAndGet();
        }

        @Override
        public void onStopServiceClicked() {
            stopClicks.incrementAndGet();
        }

        @Override
        public void onOverlayDetachedUnexpectedly() {}

        @Override
        public void onTextAction(String mode) {
            textActions.add(mode);
        }
    }
}
