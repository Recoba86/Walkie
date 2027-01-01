package app.walkie.android;

import android.content.Context;
import android.content.ContextWrapper;
import android.view.View;
import android.view.WindowManager;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.RuntimeEnvironment;
import org.robolectric.annotation.Config;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNull;

/**
 * Focused Robolectric tests for {@link FloatingMic} cleanup and single unexpected-detach
 * notification when overlay permission is revoked during layout updates or teardown.
 */
@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class FloatingMicRevocationTest {

    @Test
    public void updateViewLayoutSecurityExceptionCleansUpAndNotifiesOnce() throws Exception {
        verifyUpdateFailure(
                new SecurityException("overlay revoked"),
                new SecurityException("remove denied"),
                false);
    }

    @Test
    public void updateViewLayoutIllegalStateExceptionCleansUpAndNotifiesOnce() throws Exception {
        verifyUpdateFailure(
                new IllegalStateException("window token invalid"),
                null,
                true);
    }

    @Test
    public void detachSwallowsSecurityExceptionWithoutUnexpectedNotification() throws Exception {
        verifyDetachFailure(new SecurityException("overlay revoked"));
    }

    @Test
    public void detachSwallowsIllegalStateExceptionWithoutUnexpectedNotification() throws Exception {
        verifyDetachFailure(new IllegalStateException("window already removed"));
    }

    private void verifyUpdateFailure(
            RuntimeException updateFailure,
            RuntimeException removeFailure,
            boolean delegateRemove) throws Exception {
        Context base = RuntimeEnvironment.getApplication();
        WindowManager realWm = base.getSystemService(WindowManager.class);
        AtomicInteger removeCalls = new AtomicInteger(0);
        AtomicInteger unexpectedDetachCount = new AtomicInteger(0);
        AtomicReference<FloatingMic> micRef = new AtomicReference<>();

        WindowManager fakeWm = (WindowManager) Proxy.newProxyInstance(
                WindowManager.class.getClassLoader(),
                new Class<?>[]{WindowManager.class},
                (proxy, method, args) -> {
                    String name = method.getName();
                    if ("updateViewLayout".equals(name)) {
                        throw updateFailure;
                    }
                    if ("removeViewImmediate".equals(name)) {
                        removeCalls.incrementAndGet();
                        if (removeFailure != null) {
                            throw removeFailure;
                        }
                        if (delegateRemove) {
                            return method.invoke(realWm, args);
                        }
                        return null;
                    }
                    return method.invoke(realWm, args);
                });

        Context wrapped = wrapWithWindowManager(base, fakeWm);
        FloatingMic mic = new FloatingMic(wrapped, new FloatingMic.Callbacks() {
            @Override
            public void onPrimaryMicClicked() {}

            @Override
            public void onCancelClicked() {}

            @Override
            public void onStopServiceClicked() {}

            @Override
            public void onOverlayDetachedUnexpectedly() {
                unexpectedDetachCount.incrementAndGet();
                FloatingMic current = micRef.get();
                if (current != null) {
                    current.detach();
                }
            }
        });
        micRef.set(mic);

        mic.attach();
        View attachedRoot = (View) getField(mic, "rootContainer");
        try {
            Method updateSafe = FloatingMic.class.getDeclaredMethod("updateViewLayoutSafe");
            updateSafe.setAccessible(true);
            updateSafe.invoke(mic);

            // Even if the system delivers a late detach callback for the old view, notify only once.
            if (attachedRoot != null && attachedRoot.isAttachedToWindow()) {
                realWm.removeViewImmediate(attachedRoot);
            }

            assertEquals(1, removeCalls.get());
            assertEquals(1, unexpectedDetachCount.get());
            assertFalse(mic.isAttached());
            assertNull(getField(mic, "rootContainer"));
            assertNull(getField(mic, "layoutParams"));
        } finally {
            if (attachedRoot != null && attachedRoot.isAttachedToWindow()) {
                try {
                    realWm.removeViewImmediate(attachedRoot);
                } catch (RuntimeException ignored) {
                    // Best-effort cleanup of Robolectric WindowManager state.
                }
            }
        }
    }

    private void verifyDetachFailure(RuntimeException removeFailure) throws Exception {
        Context base = RuntimeEnvironment.getApplication();
        WindowManager realWm = base.getSystemService(WindowManager.class);
        AtomicInteger removeCalls = new AtomicInteger(0);
        AtomicInteger unexpectedDetachCount = new AtomicInteger(0);

        WindowManager fakeWm = (WindowManager) Proxy.newProxyInstance(
                WindowManager.class.getClassLoader(),
                new Class<?>[]{WindowManager.class},
                (proxy, method, args) -> {
                    if ("removeViewImmediate".equals(method.getName())) {
                        removeCalls.incrementAndGet();
                        throw removeFailure;
                    }
                    return method.invoke(realWm, args);
                });

        Context wrapped = wrapWithWindowManager(base, fakeWm);
        FloatingMic mic = new FloatingMic(wrapped, new FloatingMic.Callbacks() {
            @Override
            public void onPrimaryMicClicked() {}

            @Override
            public void onCancelClicked() {}

            @Override
            public void onStopServiceClicked() {}

            @Override
            public void onOverlayDetachedUnexpectedly() {
                unexpectedDetachCount.incrementAndGet();
            }
        });

        mic.attach();
        View attachedRoot = (View) getField(mic, "rootContainer");
        try {
            mic.detach();

            // Even if the system later detaches the view after a failed explicit detach, do not notify.
            if (attachedRoot != null && attachedRoot.isAttachedToWindow()) {
                realWm.removeViewImmediate(attachedRoot);
            }

            assertEquals(1, removeCalls.get());
            assertEquals(0, unexpectedDetachCount.get());
            assertFalse(mic.isAttached());
            assertNull(getField(mic, "rootContainer"));
            assertNull(getField(mic, "layoutParams"));
        } finally {
            if (attachedRoot != null && attachedRoot.isAttachedToWindow()) {
                try {
                    realWm.removeViewImmediate(attachedRoot);
                } catch (RuntimeException ignored) {
                    // Best-effort cleanup of Robolectric WindowManager state.
                }
            }
        }
    }

    private static Context wrapWithWindowManager(Context base, WindowManager wm) {
        return new ContextWrapper(base) {
            @Override
            public Object getSystemService(String name) {
                if (Context.WINDOW_SERVICE.equals(name)) {
                    return wm;
                }
                return super.getSystemService(name);
            }
        };
    }

    private static Object getField(Object target, String name) throws Exception {
        Field field = target.getClass().getDeclaredField(name);
        field.setAccessible(true);
        return field.get(target);
    }
}
