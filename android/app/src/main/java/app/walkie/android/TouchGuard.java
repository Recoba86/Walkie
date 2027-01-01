package app.walkie.android;

import android.view.MotionEvent;

/** Reject the entire gesture if another window obscures any part of it. */
final class TouchGuard {
    interface Dispatcher {
        boolean dispatch(MotionEvent event);
    }

    private static final int OBSCURED = MotionEvent.FLAG_WINDOW_IS_OBSCURED
            | MotionEvent.FLAG_WINDOW_IS_PARTIALLY_OBSCURED;
    private boolean blocked;

    boolean dispatch(MotionEvent event, Dispatcher target) {
        boolean down = event.getActionMasked() == MotionEvent.ACTION_DOWN;
        if (down) {
            blocked = false;
        }
        if (blocked) {
            return true;
        }
        if ((event.getFlags() & OBSCURED) == 0) {
            return target.dispatch(event);
        }
        blocked = true;
        if (!down) {
            // Clear pressed state and pending long-press callbacks without sending a click.
            MotionEvent cancel = MotionEvent.obtain(event);
            try {
                cancel.setAction(MotionEvent.ACTION_CANCEL);
                target.dispatch(cancel);
            } finally {
                cancel.recycle();
            }
        }
        return true;
    }
}
