package app.walkie.android;

import java.util.Objects;

/**
 * Pure-Java input safety policy and session-generation tracker for optional direct text insertion.
 *
 * <p>This class intentionally has zero {@code android.*} dependencies so it can be unit-tested
 * directly on a host JVM. All Android {@code InputType} and {@code EditorInfo} bitmask constants
 * mirror the Android API 33–36 framework definitions.
 */
public final class InputPolicy {

    // Mirrors android.text.InputType bitmasks and classes (API 1+).
    public static final int TYPE_NULL = 0x00000000;
    public static final int TYPE_MASK_CLASS = 0x0000000f;
    public static final int TYPE_MASK_VARIATION = 0x00000ff0;
    public static final int TYPE_MASK_FLAGS = 0x00fff000;

    public static final int TYPE_CLASS_TEXT = 0x00000001;
    public static final int TYPE_CLASS_NUMBER = 0x00000002;
    public static final int TYPE_CLASS_PHONE = 0x00000003;
    public static final int TYPE_CLASS_DATETIME = 0x00000004;

    // Mirrors android.text.InputType password variations.
    public static final int TYPE_TEXT_VARIATION_PASSWORD = 0x00000080;
    public static final int TYPE_TEXT_VARIATION_VISIBLE_PASSWORD = 0x00000090;
    public static final int TYPE_TEXT_VARIATION_WEB_PASSWORD = 0x000000e0;
    public static final int TYPE_NUMBER_VARIATION_PASSWORD = 0x00000010;

    // Mirrors android.view.inputmethod.EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING (API 26+).
    public static final int IME_FLAG_NO_PERSONALIZED_LEARNING = 0x01000000;

    private InputPolicy() {}

    /**
     * Returns {@code true} if {@code inputType} identifies any Android password field: standard
     * text password, visible text password, web password, or numeric PIN/password.
     */
    public static boolean isPasswordInputType(int inputType) {
        int inputClass = inputType & TYPE_MASK_CLASS;
        int variation = inputType & TYPE_MASK_VARIATION;
        if (inputClass == TYPE_CLASS_TEXT) {
            return variation == TYPE_TEXT_VARIATION_PASSWORD
                    || variation == TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                    || variation == TYPE_TEXT_VARIATION_WEB_PASSWORD;
        }
        if (inputClass == TYPE_CLASS_NUMBER) {
            return variation == TYPE_NUMBER_VARIATION_PASSWORD;
        }
        return false;
    }

    /**
     * Returns {@code true} if the editor requests incognito / no-personalized-learning handling.
     */
    public static boolean isNoPersonalizedLearning(int imeOptions) {
        return (imeOptions & IME_FLAG_NO_PERSONALIZED_LEARNING) != 0;
    }

    /**
     * Returns {@code true} if {@code inputType} specifies a recognized editable Android input class
     * (text, number, phone, or datetime) rather than {@link #TYPE_NULL} or an unknown class.
     */
    public static boolean isEditableInputType(int inputType) {
        if (inputType == TYPE_NULL) {
            return false;
        }
        int inputClass = inputType & TYPE_MASK_CLASS;
        return inputClass == TYPE_CLASS_TEXT
                || inputClass == TYPE_CLASS_NUMBER
                || inputClass == TYPE_CLASS_PHONE
                || inputClass == TYPE_CLASS_DATETIME;
    }

    /**
     * Returns {@code true} if {@code privateImeOptions} contains an explicit incognito or
     * no-learning directive (for example {@code incognito}, {@code *.incognito},
     * {@code *.incognito=true}, {@code noLearning}, or {@code noPersonalizedLearning}).
     *
     * <p>Ordinary editor hints such as {@code nm}, locale/layout hints, or explicit false values
     * ({@code incognito=false}, {@code incognito=0}) are allowed so normal mixed-language fields
     * remain compatible. Scans in-place with zero allocations on the hot path.
     */
    public static boolean isPrivateImeOptionsBlocked(String privateImeOptions) {
        if (privateImeOptions == null || privateImeOptions.isEmpty()) {
            return false;
        }
        int len = privateImeOptions.length();
        int i = 0;
        while (i < len) {
            int sep = i;
            while (sep < len) {
                char c = privateImeOptions.charAt(sep);
                if (c == ',' || c == ';') {
                    break;
                }
                sep++;
            }
            int tokenStart = trimStart(privateImeOptions, i, sep);
            int tokenEnd = trimEnd(privateImeOptions, tokenStart, sep);
            if (tokenStart < tokenEnd) {
                int eq = indexOfChar(privateImeOptions, '=', tokenStart, tokenEnd);
                int keyEnd = eq >= 0 ? trimEnd(privateImeOptions, tokenStart, eq) : tokenEnd;
                boolean disabledValue = false;
                if (eq >= 0) {
                    int valStart = trimStart(privateImeOptions, eq + 1, tokenEnd);
                    disabledValue =
                            equalsIgnoreCaseAscii(privateImeOptions, valStart, tokenEnd, "false")
                                    || equalsIgnoreCaseAscii(
                                            privateImeOptions, valStart, tokenEnd, "0")
                                    || equalsIgnoreCaseAscii(
                                            privateImeOptions, valStart, tokenEnd, "off")
                                    || equalsIgnoreCaseAscii(
                                            privateImeOptions, valStart, tokenEnd, "no");
                }
                if (!disabledValue && tokenStart < keyEnd) {
                    int dot = lastIndexOfChar(privateImeOptions, '.', tokenStart, keyEnd);
                    int segStart = dot >= 0 ? dot + 1 : tokenStart;
                    if (isBlockedPrivateOptionSegment(privateImeOptions, segStart, keyEnd)) {
                        return true;
                    }
                }
            }
            i = sep + 1;
        }
        return false;
    }

    private static boolean isBlockedPrivateOptionSegment(String s, int start, int end) {
        return equalsIgnoreCaseAscii(s, start, end, "incognito")
                || equalsIgnoreCaseAscii(s, start, end, "incognitomode")
                || equalsIgnoreCaseAscii(s, start, end, "incognito_mode")
                || equalsIgnoreCaseAscii(s, start, end, "nolearning")
                || equalsIgnoreCaseAscii(s, start, end, "no_learning")
                || equalsIgnoreCaseAscii(s, start, end, "nopersonalizedlearning")
                || equalsIgnoreCaseAscii(s, start, end, "no_personalized_learning");
    }

    private static int trimStart(String s, int start, int end) {
        while (start < end && s.charAt(start) <= ' ') {
            start++;
        }
        return start;
    }

    private static int trimEnd(String s, int start, int end) {
        while (end > start && s.charAt(end - 1) <= ' ') {
            end--;
        }
        return end;
    }

    private static int indexOfChar(String s, char target, int start, int end) {
        for (int i = start; i < end; i++) {
            if (s.charAt(i) == target) {
                return i;
            }
        }
        return -1;
    }

    private static int lastIndexOfChar(String s, char target, int start, int end) {
        for (int i = end - 1; i >= start; i--) {
            if (s.charAt(i) == target) {
                return i;
            }
        }
        return -1;
    }

    private static boolean equalsIgnoreCaseAscii(String s, int start, int end, String lowerLiteral) {
        int len = end - start;
        if (len != lowerLiteral.length()) {
            return false;
        }
        for (int i = 0; i < len; i++) {
            char c = s.charAt(start + i);
            if (c >= 'A' && c <= 'Z') {
                c = (char) (c + ('a' - 'A'));
            }
            if (c != lowerLiteral.charAt(i)) {
                return false;
            }
        }
        return true;
    }

    /**
     * Returns {@code true} only when the field is a recognized editable input that is neither a
     * password field (in any form) nor marked with {@link #IME_FLAG_NO_PERSONALIZED_LEARNING}.
     */
    public static boolean isSafeEditableField(int inputType, int imeOptions) {
        return isEditableInputType(inputType)
                && !isPasswordInputType(inputType)
                && !isNoPersonalizedLearning(imeOptions);
    }

    /**
     * Returns {@code true} only when the field is a recognized editable input that passes
     * {@link #isSafeEditableField(int, int)} and does not declare a blocked private/incognito
     * option in {@code privateImeOptions}.
     */
    public static boolean isSafeEditableField(
            int inputType, int imeOptions, String privateImeOptions) {
        return isSafeEditableField(inputType, imeOptions)
                && !isPrivateImeOptionsBlocked(privateImeOptions);
    }

    /**
     * Returns {@code true} only when {@code editor} is non-null and passes
     * {@link #isSafeEditableField(int, int, String)}.
     */
    public static boolean isSafeEditableField(EditorSnapshot editor) {
        return editor != null
                && isSafeEditableField(
                        editor.inputType, editor.imeOptions, editor.privateImeOptions);
    }

    /**
     * Immutable metadata snapshot copied from {@code EditorInfo} without retaining framework
     * objects or reading any surrounding text.
     */
    public static final class EditorSnapshot {
        public final String packageName;
        public final int fieldId;
        public final String fieldName;
        public final int inputType;
        public final int imeOptions;
        public final String privateImeOptions;
        public final String autofillId;

        public EditorSnapshot(
                String packageName,
                int fieldId,
                String fieldName,
                int inputType,
                int imeOptions) {
            this(packageName, fieldId, fieldName, inputType, imeOptions, null, null);
        }

        public EditorSnapshot(
                String packageName,
                int fieldId,
                String fieldName,
                int inputType,
                int imeOptions,
                String privateImeOptions,
                String autofillId) {
            this.packageName = packageName;
            this.fieldId = fieldId;
            this.fieldName = fieldName;
            this.inputType = inputType;
            this.imeOptions = imeOptions;
            this.privateImeOptions = privateImeOptions;
            this.autofillId = autofillId;
        }

        @Override
        public boolean equals(Object other) {
            if (this == other) {
                return true;
            }
            if (!(other instanceof EditorSnapshot)) {
                return false;
            }
            EditorSnapshot that = (EditorSnapshot) other;
            return fieldId == that.fieldId
                    && inputType == that.inputType
                    && imeOptions == that.imeOptions
                    && Objects.equals(packageName, that.packageName)
                    && Objects.equals(fieldName, that.fieldName)
                    && Objects.equals(privateImeOptions, that.privateImeOptions)
                    && Objects.equals(autofillId, that.autofillId);
        }

        @Override
        public int hashCode() {
            return Objects.hash(
                    packageName,
                    fieldId,
                    fieldName,
                    inputType,
                    imeOptions,
                    privateImeOptions,
                    autofillId);
        }

        @Override
        public String toString() {
            return "EditorSnapshot";
        }
    }

    /**
     * Opaque session token binding a captured target to one exact service generation, one exact
     * input session generation, and the immutable editor snapshot observed at capture time.
     */
    public static final class SessionToken {
        final long serviceGeneration;
        final long sessionGeneration;
        final EditorSnapshot editor;

        SessionToken(long serviceGeneration, long sessionGeneration, EditorSnapshot editor) {
            this.serviceGeneration = serviceGeneration;
            this.sessionGeneration = sessionGeneration;
            this.editor = editor;
        }

        @Override
        public String toString() {
            return "SessionToken";
        }
    }

    /**
     * Main-thread session tracker that invalidates captured targets on every input start, input
     * restart, input finish, service disconnect, and service replacement, even within the same
     * package or when Android returns identical editor attributes.
     */
    public static final class SessionTracker {
        private long serviceGeneration = 0L;
        private boolean serviceConnected = false;
        private long sessionGeneration = 0L;
        private boolean inputActive = false;
        private EditorSnapshot activeEditor = null;

        /**
         * Registers a newly connected service instance, invalidating any prior service and any
         * active input session, and returns the new monotonic service generation.
         */
        public long onServiceConnected() {
            serviceGeneration++;
            serviceConnected = true;
            clearInputSession();
            return serviceGeneration;
        }

        /**
         * Detaches the service instance matching {@code expectedServiceGeneration}. Late teardown
         * callbacks from a replaced service instance are ignored so they cannot detach a newer
         * connection.
         */
        public void onServiceDisconnected(long expectedServiceGeneration) {
            if (!serviceConnected || serviceGeneration != expectedServiceGeneration) {
                return;
            }
            serviceConnected = false;
            clearInputSession();
        }

        /**
         * Records an input start or restart for {@code expectedServiceGeneration}. Always advances
         * {@code sessionGeneration} so targets captured before a start or restart are invalidated,
         * even when the package and field attributes are unchanged.
         */
        public void onStartInput(long expectedServiceGeneration, EditorSnapshot editor) {
            if (!serviceConnected || serviceGeneration != expectedServiceGeneration) {
                return;
            }
            sessionGeneration++;
            if (isSafeEditableField(editor)) {
                activeEditor = editor;
                inputActive = true;
            } else {
                activeEditor = null;
                inputActive = false;
            }
        }

        /**
         * Records input finish for {@code expectedServiceGeneration}, clearing the active editor
         * and advancing {@code sessionGeneration} so previously captured targets fail validation.
         */
        public void onFinishInput(long expectedServiceGeneration) {
            if (!serviceConnected || serviceGeneration != expectedServiceGeneration) {
                return;
            }
            clearInputSession();
        }

        /**
         * Captures a {@link SessionToken} for the currently active safe editable session, or
         * returns {@code null} if disconnected, inactive, mismatched, or unsafe.
         */
        public SessionToken capture(long expectedServiceGeneration, EditorSnapshot liveEditor) {
            if (!serviceConnected || serviceGeneration != expectedServiceGeneration) {
                return null;
            }
            if (!inputActive || activeEditor == null || liveEditor == null) {
                return null;
            }
            if (!activeEditor.equals(liveEditor)) {
                return null;
            }
            if (!isSafeEditableField(liveEditor)) {
                return null;
            }
            return new SessionToken(serviceGeneration, sessionGeneration, liveEditor);
        }

        /**
         * Validates that {@code token} still belongs to the exact same connected service instance
         * and uninterrupted active safe input session described by {@code liveEditor}.
         */
        public boolean isValidForCommit(
                SessionToken token, long expectedServiceGeneration, EditorSnapshot liveEditor) {
            if (token == null || liveEditor == null) {
                return false;
            }
            if (!serviceConnected || serviceGeneration != expectedServiceGeneration) {
                return false;
            }
            if (!inputActive || activeEditor == null) {
                return false;
            }
            if (token.serviceGeneration != serviceGeneration
                    || token.sessionGeneration != sessionGeneration) {
                return false;
            }
            if (!isSafeEditableField(liveEditor)) {
                return false;
            }
            return activeEditor.equals(liveEditor) && token.editor.equals(liveEditor);
        }

        public boolean isConnected() {
            return serviceConnected;
        }

        public boolean hasActiveInput() {
            return serviceConnected && inputActive && activeEditor != null;
        }

        private void clearInputSession() {
            inputActive = false;
            activeEditor = null;
            sessionGeneration++;
        }
    }
}
