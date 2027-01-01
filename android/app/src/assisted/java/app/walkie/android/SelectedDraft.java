package app.walkie.android;

import android.accessibilityservice.InputMethod;
import android.app.KeyguardManager;
import android.content.Context;
import android.os.Looper;
import android.os.PowerManager;
import android.text.InputType;
import android.view.inputmethod.SurroundingText;

/**
 * Main-thread handle for one explicitly selected span in an ordinary editable text field.
 *
 * <p>Narrow safety posture (Assisted flavor only):
 * <ul>
 *   <li>Requires both {@link WalkiePrefs#isDirect(Context)} and separate explicit
 *       {@link SmartTextPrefs#selectionEditing(Context)} consent, plus an unlocked interactive
 *       screen and a safe ordinary {@link InputType#TYPE_CLASS_TEXT} editor (never passwords,
 *       incognito/private editors, PIN/numeric, phone, URI, email, or unknown field variations).</li>
 *   <li>Reads exclusively via {@code AccessibilityInputConnection.getSurroundingText(0, 0, 0)}
 *       and never inspects accessibility windows, node trees, or clipboard, and never logs,
 *       persists, or transmits text.</li>
 *   <li>Retains the exact selected text and absolute document range, rejects active composing
 *       regions so {@code commitText} cannot overwrite unrelated text, and revalidates identical
 *       text, range, session, consents, and screen state immediately before committing once.</li>
 * </ul>
 */
final class SelectedDraft {

    static final int MAX_SELECTION_CHARS = PolishClient.MAX_INPUT_CHARS;

    interface Connection {
        SurroundingText getSurroundingText(int beforeLength, int afterLength, int flags);

        void commitText(CharSequence text, int newCursorPosition);
    }

    interface SessionBridge {
        DirectInputService.Target captureTarget();

        Connection validatedConnection(DirectInputService.Target target);

        boolean hasComposingRegion(DirectInputService.Target target);
    }

    private record SelectionSpan(String text, int start, int end) {}

    private static final SessionBridge LIVE_BRIDGE = new SessionBridge() {
        @Override
        public DirectInputService.Target captureTarget() {
            return DirectInputService.captureTarget();
        }

        @Override
        public Connection validatedConnection(DirectInputService.Target target) {
            InputMethod.AccessibilityInputConnection conn =
                    DirectInputService.validatedConnection(target);
            if (conn == null) {
                return null;
            }
            return new Connection() {
                @Override
                public SurroundingText getSurroundingText(
                        int beforeLength, int afterLength, int flags) {
                    return conn.getSurroundingText(beforeLength, afterLength, flags);
                }

                @Override
                public void commitText(CharSequence text, int newCursorPosition) {
                    conn.commitText(text, newCursorPosition, null);
                }
            };
        }

        @Override
        public boolean hasComposingRegion(DirectInputService.Target target) {
            return DirectInputService.hasComposingRegion(target);
        }
    };

    private final DirectInputService.Target target;
    private final String text;
    private final int selectionStart;
    private final int selectionEnd;
    private final SessionBridge bridge;
    private boolean consumed;

    private SelectedDraft(
            DirectInputService.Target target,
            String text,
            int selectionStart,
            int selectionEnd,
            SessionBridge bridge) {
        this.target = target;
        this.text = text;
        this.selectionStart = selectionStart;
        this.selectionEnd = selectionEnd;
        this.bridge = bridge;
    }

    /**
     * Captures the currently selected text from the active safe ordinary editable field on the
     * main thread, or returns {@code null} when off main thread, consent is missing, the device is
     * locked/non-interactive, the field is unsafe/non-ordinary, a composing region is active, or
     * no valid bounded full selection can be verified.
     */
    static SelectedDraft capture(Context context) {
        return capture(context, LIVE_BRIDGE);
    }

    static SelectedDraft capture(Context context, SessionBridge bridge) {
        if (!isEligible(context) || bridge == null) {
            return null;
        }
        final DirectInputService.Target target;
        try {
            target = bridge.captureTarget();
        } catch (RuntimeException unavailable) {
            return null;
        }
        if (target == null || target.token == null || !isSafeOrdinaryTextField(target.token.editor)) {
            return null;
        }
        if (hasComposingRegionSafely(bridge, target)) {
            return null;
        }
        Connection connection = validatedConnectionSafely(bridge, target);
        if (connection == null) {
            return null;
        }
        SelectionSpan span = readSelection(connection);
        if (span == null) {
            return null;
        }
        return new SelectedDraft(target, span.text, span.start, span.end, bridge);
    }

    /** Returns the captured non-empty selected text. */
    String text() {
        return text;
    }

    /**
     * Returns {@code true} on the main thread only if this draft has not been consumed and the
     * exact same safe editable session, non-composing state, consents, unlocked screen, selection
     * range, and selected text are still active.
     */
    boolean isCurrent(Context context) {
        if (consumed || !isEligible(context)) {
            return false;
        }
        if (target.token == null || !isSafeOrdinaryTextField(target.token.editor)) {
            return false;
        }
        Connection connection = validatedConnectionSafely(bridge, target);
        if (connection == null || hasComposingRegionSafely(bridge, target)) {
            return false;
        }
        SelectionSpan live = readSelection(connection);
        return matchesCapturedSelection(live);
    }

    /**
     * Replaces the captured selection in-place on the main thread after validating
     * {@code replacement} with {@link TextEditorSelection#validateResponse(String, String, boolean)}
     * and revalidating identical selected text, exact range, non-composing state, same active
     * session, consents, and unlocked screen immediately before committing.
     *
     * <p>Fails closed without writing if any check cannot be verified. Once a commit is attempted,
     * this handle is marked consumed and cannot be committed again.
     */
    boolean replace(Context context, String replacement) {
        if (consumed || !isEligible(context)) {
            return false;
        }
        String validated = TextEditorSelection.validateResponse(text, replacement, true);
        if (validated == null) {
            return false;
        }
        if (target.token == null || !isSafeOrdinaryTextField(target.token.editor)) {
            return false;
        }
        Connection connection = validatedConnectionSafely(bridge, target);
        if (connection == null || hasComposingRegionSafely(bridge, target)) {
            return false;
        }
        SelectionSpan live = readSelection(connection);
        if (!matchesCapturedSelection(live)) {
            return false;
        }
        consumed = true;
        try {
            connection.commitText(validated, 1);
            return true;
        } catch (RuntimeException unavailable) {
            return false;
        }
    }

    @Override
    public String toString() {
        return "SelectedDraft";
    }

    static boolean isSafeOrdinaryTextField(InputPolicy.EditorSnapshot editor) {
        if (!InputPolicy.isSafeEditableField(editor)) {
            return false;
        }
        int inputClass = editor.inputType & InputPolicy.TYPE_MASK_CLASS;
        if (inputClass != InputPolicy.TYPE_CLASS_TEXT) {
            return false;
        }
        int variation = editor.inputType & InputPolicy.TYPE_MASK_VARIATION;
        return variation == InputType.TYPE_TEXT_VARIATION_NORMAL
                || variation == InputType.TYPE_TEXT_VARIATION_SHORT_MESSAGE
                || variation == InputType.TYPE_TEXT_VARIATION_LONG_MESSAGE
                || variation == InputType.TYPE_TEXT_VARIATION_EMAIL_SUBJECT
                || variation == InputType.TYPE_TEXT_VARIATION_WEB_EDIT_TEXT;
    }

    private boolean matchesCapturedSelection(SelectionSpan live) {
        return live != null
                && live.start == selectionStart
                && live.end == selectionEnd
                && text.equals(live.text);
    }

    private static boolean isEligible(Context context) {
        if (!isMainThread() || context == null) {
            return false;
        }
        try {
            if (!WalkiePrefs.isDirect(context)) {
                DirectInputService.disableIfConnected();
                return false;
            }
            if (!SmartTextPrefs.selectionEditing(context)) {
                return false;
            }
        } catch (RuntimeException unavailable) {
            return false;
        }
        return isScreenAvailable(context);
    }

    private static boolean isScreenAvailable(Context context) {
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

    private static Connection validatedConnectionSafely(
            SessionBridge bridge, DirectInputService.Target target) {
        try {
            return bridge.validatedConnection(target);
        } catch (RuntimeException unavailable) {
            return null;
        }
    }

    private static boolean hasComposingRegionSafely(
            SessionBridge bridge, DirectInputService.Target target) {
        try {
            return bridge.hasComposingRegion(target);
        } catch (RuntimeException unavailable) {
            return true;
        }
    }

    private static SelectionSpan readSelection(Connection connection) {
        final SurroundingText surrounding;
        try {
            surrounding = connection.getSurroundingText(0, 0, 0);
        } catch (RuntimeException unavailable) {
            return null;
        }
        return parseSelection(surrounding);
    }

    private static SelectionSpan parseSelection(SurroundingText surrounding) {
        if (surrounding == null) {
            return null;
        }
        final CharSequence rawText;
        final int offset;
        final int relStart;
        final int relEnd;
        try {
            rawText = surrounding.getText();
            offset = surrounding.getOffset();
            relStart = surrounding.getSelectionStart();
            relEnd = surrounding.getSelectionEnd();
        } catch (RuntimeException malformed) {
            return null;
        }
        if (rawText == null || offset < 0) {
            return null;
        }
        int rawLen = rawText.length();
        if (relStart < 0 || relEnd < 0 || relStart >= relEnd || relEnd > rawLen) {
            return null;
        }
        int selectedLen = relEnd - relStart;
        if (selectedLen <= 0 || selectedLen > MAX_SELECTION_CHARS) {
            return null;
        }
        long absStartLong = (long) offset + relStart;
        long absEndLong = (long) offset + relEnd;
        if (absStartLong < 0L || absEndLong > Integer.MAX_VALUE || absEndLong <= absStartLong) {
            return null;
        }
        final String selected;
        try {
            CharSequence slice = rawText.subSequence(relStart, relEnd);
            if (slice == null) {
                return null;
            }
            selected = slice.toString();
        } catch (RuntimeException malformed) {
            return null;
        }
        if (selected.length() != selectedLen || selected.indexOf('\0') >= 0) {
            return null;
        }
        if (!hasVisibleText(selected)) {
            return null;
        }
        return new SelectionSpan(selected, (int) absStartLong, (int) absEndLong);
    }

    private static boolean hasVisibleText(String value) {
        return value.codePoints().anyMatch(c -> !Character.isWhitespace(c)
                && !Character.isSpaceChar(c)
                && !Character.isISOControl(c)
                && Character.getType(c) != Character.FORMAT);
    }

    private static boolean isMainThread() {
        Looper mainLooper = Looper.getMainLooper();
        return mainLooper != null && Looper.myLooper() == mainLooper;
    }
}
