package app.walkie.android;

import android.app.Service;

/** Non-assisted editions never read editor selections. */
final class SelectionOverlay {
    SelectionOverlay(Service service) {}
    boolean open(String mode) { return false; }
    boolean isShowing() { return false; }
    void dismiss() {}
}
