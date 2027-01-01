package app.walkie.android;

import android.content.Context;
import android.content.ContextWrapper;
import android.graphics.Rect;
import android.graphics.drawable.InsetDrawable;
import android.os.Looper;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.WindowMetrics;
import android.widget.LinearLayout;
import java.lang.reflect.Field;
import java.lang.reflect.Proxy;
import java.time.Duration;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.Shadows;
import org.robolectric.annotation.Config;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertTrue;

/**
 * Focused Robolectric tests for {@link FloatingMic} compact idle geometry, absence of any X close
 * badge, tight default right docking, non-focusable window flags, and menu placement within
 * normal, bottom-edge, left-docked, and small-screen bounds.
 */
@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class FloatingMicLayoutTest {
    @org.junit.Before public void manualOverlayFrames() {
        // Avoid unbounded window-insets traversal in the Android 13 simulator.
        org.robolectric.shadows.ShadowChoreographer.setPaused(true);
    }


    @Test
    public void compactIdleBubbleIs30dpVisibleWithoutCloseBadgeAndDocksTightRight() throws Exception {
        Context base = RuntimeEnvironment.getApplication();
        float density = base.getResources().getDisplayMetrics().density;
        Rect screen = new Rect(0, 0, Math.round(360 * density), Math.round(780 * density));
        Context context = wrapWithBounds(base, screen);
        FloatingMic mic = new FloatingMic(context, noopCallbacks(), true);
        mic.attach();
        try {
            // No legacy close badge field or extra idle close control exists.
            boolean hasCloseBadgeField = false;
            for (Field f : FloatingMic.class.getDeclaredFields()) {
                if (f.getName().toLowerCase().contains("closebadge")) {
                    hasCloseBadgeField = true;
                    break;
                }
            }
            assertFalse(hasCloseBadgeField);

            View root = view(mic, "rootContainer");
            ViewGroup bubble = (ViewGroup) view(mic, "idleBubble");
            View menu = view(mic, "actionMenu");
            View activePill = view(mic, "activePill");
            WindowManager.LayoutParams lp = (WindowManager.LayoutParams) field(mic, "layoutParams");

            assertEquals(View.VISIBLE, bubble.getVisibility());
            assertEquals(View.GONE, menu.getVisibility());
            assertEquals(View.GONE, activePill.getVisibility());
            assertEquals(1, bubble.getChildCount());
            assertTrue(bubble.isClickable());
            assertTrue(bubble.isLongClickable());

            layoutRoot(root);
            int expectedTouch = Math.round(44 * density);
            int expectedVisible = Math.round(30 * density);
            int expectedIcon = Math.round(15 * density);
            int expectedInset = Math.round(7 * density);

            assertEquals(expectedTouch, root.getMeasuredWidth());
            assertEquals(expectedTouch, root.getMeasuredHeight());
            assertEquals(expectedTouch, bubble.getMeasuredWidth());
            assertEquals(expectedTouch, bubble.getMeasuredHeight());

            assertTrue(bubble.getBackground() instanceof InsetDrawable);
            Rect inset = new Rect();
            assertTrue(bubble.getBackground().getPadding(inset));
            assertEquals(expectedInset, inset.left);
            assertEquals(expectedInset, inset.right);
            assertEquals(expectedVisible, bubble.getMeasuredWidth() - inset.left - inset.right);
            assertEquals(expectedVisible, bubble.getMeasuredHeight() - inset.top - inset.bottom);

            View icon = bubble.getChildAt(0);
            assertEquals(expectedIcon, icon.getMeasuredWidth());
            assertEquals(expectedIcon, icon.getMeasuredHeight());

            // Docked right by default with a tight visual gap from the right screen edge.
            assertTrue((Boolean) field(mic, "dockedRight"));
            int visibleRightEdge = lp.x + bubble.getMeasuredWidth() - inset.right;
            int rightGapPx = screen.right - visibleRightEdge;
            assertTrue(rightGapPx > 0);
            assertTrue(rightGapPx <= Math.round(8 * density));

            // Always non-focusable and non-touch-modal to preserve host selection.
            assertTrue((lp.flags & WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE) != 0);
            assertTrue((lp.flags & WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL) != 0);
            assertEquals(0, lp.flags & WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH);
        } finally {
            mic.detach();
        }
    }

    @Test
    public void menuOpensAboveBubbleNearBottomEdgeAndStaysInBoundsOnLeftDockAndSmallScreen()
            throws Exception {
        Context base = RuntimeEnvironment.getApplication();
        float density = base.getResources().getDisplayMetrics().density;

        // 1. Near bottom edge: menu opens above the bubble without pushing off screen.
        Rect phoneBounds = new Rect(0, 0, Math.round(360 * density), Math.round(640 * density));
        FloatingMic bottomMic = new FloatingMic(wrapWithBounds(base, phoneBounds), noopCallbacks(), true);
        bottomMic.attach();
        try {
            setField(bottomMic, "preferredY", Math.round(580 * density));
            View root = view(bottomMic, "rootContainer");
            View bubble = view(bottomMic, "idleBubble");
            View menu = view(bottomMic, "actionMenu");
            assertTrue(bubble.performLongClick());

            assertEquals(View.VISIBLE, menu.getVisibility());
            assertTrue((Boolean) field(bottomMic, "menuAboveBubble"));
            LinearLayout rootGroup = (LinearLayout) root;
            assertTrue(rootGroup.indexOfChild(menu) < rootGroup.indexOfChild(bubble));

            layoutRoot(root);
            WindowManager.LayoutParams lp = (WindowManager.LayoutParams) field(bottomMic, "layoutParams");
            assertTrue(lp.y >= 0);
            assertTrue(lp.y + root.getMeasuredHeight() <= phoneBounds.height());
            assertTrue(lp.x >= 0);
            assertTrue(lp.x + root.getMeasuredWidth() <= phoneBounds.width());

            // Collapsing restores normal child order and original bottom preferredY.
            bottomMic.collapseMenu();
            assertEquals(View.GONE, menu.getVisibility());
            assertFalse((Boolean) field(bottomMic, "menuAboveBubble"));
            assertTrue(rootGroup.indexOfChild(bubble) < rootGroup.indexOfChild(menu));
            assertEquals(Math.round(580 * density), lp.y);
        } finally {
            bottomMic.detach();
        }

        // 2. Drag to left side -> snaps to left edge and aligns menu on left.
        FloatingMic dragMic = new FloatingMic(wrapWithBounds(base, phoneBounds), noopCallbacks(), true);
        dragMic.attach();
        try {
            View root = view(dragMic, "rootContainer");
            View bubble = view(dragMic, "idleBubble");
            layoutRoot(root);
            float cx = bubble.getLeft() + bubble.getWidth() * 0.5f;
            float cy = bubble.getTop() + bubble.getHeight() * 0.5f;
            dispatchTouch(root, MotionEvent.ACTION_DOWN, 100L, cx, cy);
            dispatchTouch(root, MotionEvent.ACTION_MOVE, 120L, cx - Math.round(300 * density), cy);
            dispatchTouch(root, MotionEvent.ACTION_UP, 140L, cx - Math.round(300 * density), cy);
            Shadows.shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(300));

            assertFalse((Boolean) field(dragMic, "dockedRight"));
            WindowManager.LayoutParams lp = (WindowManager.LayoutParams) field(dragMic, "layoutParams");
            assertEquals(0, lp.x);

            assertTrue(bubble.performLongClick());
            View menu = view(dragMic, "actionMenu");
            assertEquals(View.VISIBLE, menu.getVisibility());
            LinearLayout.LayoutParams menuLp = (LinearLayout.LayoutParams) menu.getLayoutParams();
            assertEquals(Gravity.LEFT, menuLp.gravity);
            assertEquals(0, lp.x);
        } finally {
            dragMic.detach();
        }

        // 3. Small screen (e.g. split-screen / landscape with IME): menu shrinks to fit bounds.
        Rect smallBounds = new Rect(0, 0, Math.round(190 * density), Math.round(210 * density));
        FloatingMic smallMic = new FloatingMic(wrapWithBounds(base, smallBounds), noopCallbacks(), true);
        smallMic.attach();
        try {
            View root = view(smallMic, "rootContainer");
            View bubble = view(smallMic, "idleBubble");
            View menu = view(smallMic, "actionMenu");
            assertTrue(bubble.performLongClick());

            assertEquals(View.VISIBLE, menu.getVisibility());
            layoutRoot(root);
            WindowManager.LayoutParams lp = (WindowManager.LayoutParams) field(smallMic, "layoutParams");
            assertTrue(root.getMeasuredWidth() <= smallBounds.width());
            assertTrue(root.getMeasuredHeight() <= smallBounds.height());
            assertTrue(lp.x >= 0);
            assertTrue(lp.x + root.getMeasuredWidth() <= smallBounds.width());
            assertTrue(lp.y >= 0);
            assertTrue(lp.y + root.getMeasuredHeight() <= smallBounds.height());
        } finally {
            smallMic.detach();
        }
    }

    private static FloatingMic.Callbacks noopCallbacks() {
        return new FloatingMic.Callbacks() {
            @Override
            public void onPrimaryMicClicked() {}

            @Override
            public void onCancelClicked() {}

            @Override
            public void onStopServiceClicked() {}

            @Override
            public void onOverlayDetachedUnexpectedly() {}
        };
    }

    private static Context wrapWithBounds(Context base, Rect bounds) {
        WindowManager realWm = base.getSystemService(WindowManager.class);
        WindowManager fakeWm = (WindowManager) Proxy.newProxyInstance(
                WindowManager.class.getClassLoader(),
                new Class<?>[]{WindowManager.class},
                (proxy, method, args) -> {
                    if ("getCurrentWindowMetrics".equals(method.getName())) {
                        WindowInsets insets = realWm.getCurrentWindowMetrics().getWindowInsets();
                        return new WindowMetrics(new Rect(bounds), insets);
                    }
                    return method.invoke(realWm, args);
                });
        return new ContextWrapper(base) {
            @Override
            public Object getSystemService(String name) {
                if (Context.WINDOW_SERVICE.equals(name)) {
                    return fakeWm;
                }
                return super.getSystemService(name);
            }
        };
    }

    private static void layoutRoot(View root) {
        root.measure(
                View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED),
                View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED));
        root.layout(0, 0, root.getMeasuredWidth(), root.getMeasuredHeight());
        assertNotNull(root);
    }

    private static void dispatchTouch(View root, int action, long time, float x, float y) {
        MotionEvent event = MotionEvent.obtain(100L, time, action, x, y, 0);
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

    private static void setField(FloatingMic mic, String name, Object value) throws Exception {
        Field f = FloatingMic.class.getDeclaredField(name);
        f.setAccessible(true);
        f.set(mic, value);
    }
}
