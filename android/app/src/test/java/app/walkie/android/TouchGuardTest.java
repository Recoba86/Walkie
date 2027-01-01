package app.walkie.android;

import android.view.InputDevice;
import android.view.MotionEvent;
import java.util.ArrayList;
import java.util.List;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.annotation.Config;

import static org.junit.Assert.assertEquals;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class TouchGuardTest {
    private final TouchGuard guard = new TouchGuard();
    private final List<Integer> received = new ArrayList<>();

    private void send(int action, int flags) {
        MotionEvent.PointerProperties pointer = new MotionEvent.PointerProperties();
        pointer.id = 0;
        MotionEvent event = MotionEvent.obtain(0, 1, action, 1,
                new MotionEvent.PointerProperties[]{pointer},
                new MotionEvent.PointerCoords[]{new MotionEvent.PointerCoords()},
                0, 0, 1f, 1f, 0, 0, InputDevice.SOURCE_TOUCHSCREEN, flags);
        try {
            guard.dispatch(event, e -> received.add(e.getActionMasked()));
            assertEquals(action, event.getActionMasked());
        } finally {
            event.recycle();
        }
    }

    @Test
    public void obscuredDownBlocksGestureButNextCleanTapWorks() {
        send(MotionEvent.ACTION_DOWN, MotionEvent.FLAG_WINDOW_IS_OBSCURED);
        send(MotionEvent.ACTION_UP, 0);
        assertEquals(List.of(), received);
        send(MotionEvent.ACTION_DOWN, 0);
        send(MotionEvent.ACTION_UP, 0);
        assertEquals(List.of(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP), received);
    }

    @Test
    public void partialOcclusionMidGestureCancelsClick() {
        send(MotionEvent.ACTION_DOWN, 0);
        send(MotionEvent.ACTION_MOVE, MotionEvent.FLAG_WINDOW_IS_PARTIALLY_OBSCURED);
        send(MotionEvent.ACTION_UP, 0);
        assertEquals(List.of(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_CANCEL), received);
    }

    @Test
    public void obscuredReleaseCancelsClick() {
        send(MotionEvent.ACTION_DOWN, 0);
        send(MotionEvent.ACTION_UP, MotionEvent.FLAG_WINDOW_IS_OBSCURED);
        assertEquals(List.of(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_CANCEL), received);
    }
}
