import app.walkie.android.InputPolicy;
import app.walkie.android.InputPolicy.EditorSnapshot;
import app.walkie.android.InputPolicy.SessionToken;
import app.walkie.android.InputPolicy.SessionTracker;

/**
 * Dependency-free host JVM tests for {@link InputPolicy} field filtering and stale-target
 * invalidation.
 */
public final class InputPolicyTest {

    // Additional Android InputType / EditorInfo flags used only in test vectors.
    private static final int TYPE_TEXT_VARIATION_URI = 0x00000010;
    private static final int TYPE_TEXT_VARIATION_EMAIL_ADDRESS = 0x00000020;
    private static final int TYPE_TEXT_VARIATION_WEB_EDIT_TEXT = 0x000000a0;
    private static final int TYPE_TEXT_FLAG_CAP_SENTENCES = 0x00004000;
    private static final int TYPE_TEXT_FLAG_MULTI_LINE = 0x00020000;
    private static final int TYPE_TEXT_FLAG_NO_SUGGESTIONS = 0x00080000;
    private static final int TYPE_NUMBER_FLAG_SIGNED = 0x00001000;
    private static final int TYPE_NUMBER_FLAG_DECIMAL = 0x00002000;
    private static final int IME_ACTION_SEND = 0x00000004;
    private static final int IME_FLAG_NO_EXTRACT_UI = 0x10000000;

    private static int passed = 0;

    private InputPolicyTest() {}

    public static void main(String[] args) {
        testEditableClassFiltering();
        testPasswordVariantsBlocked();
        testNoPersonalizedLearningBlocked();
        testPrivateImeOptionsFiltering();
        testNormalEditorTypesAllowed();
        testDisconnectedAndInactiveRejections();
        testUnsafeStartInputClearsActiveInputAndInvalidatesPriorToken();
        testSamePackageFieldChangeInvalidatesTarget();
        testSameFieldRestartInvalidatesTarget();
        testFinishInputInvalidatesTargetEvenAfterReenter();
        testServiceReconnectInvalidatesTarget();
        testServiceReplacementIgnoresLateOldServiceCallbacks();
        testLiveEditorMutationInvalidatesTarget();
        testExtendedSnapshotIdentityAndOpaqueToString();
        System.out.println("InputPolicyTest: all " + passed + " checks passed.");
    }

    private static void testEditableClassFiltering() {
        assertFalse(
                "null editor snapshot must be rejected",
                InputPolicy.isSafeEditableField(null));
        assertFalse(
                "TYPE_NULL must be rejected",
                InputPolicy.isSafeEditableField(InputPolicy.TYPE_NULL, 0));
        assertFalse(
                "flags without valid input class must be rejected",
                InputPolicy.isSafeEditableField(TYPE_TEXT_FLAG_MULTI_LINE, 0));
        assertFalse(
                "unknown input class must be rejected",
                InputPolicy.isSafeEditableField(0x0000000f, 0));
        assertFalse(
                "unrecognized class 0x5 must be rejected",
                InputPolicy.isSafeEditableField(0x00000005, 0));
    }

    private static void testPasswordVariantsBlocked() {
        int[] passwordTypes = {
            InputPolicy.TYPE_CLASS_TEXT | InputPolicy.TYPE_TEXT_VARIATION_PASSWORD,
            InputPolicy.TYPE_CLASS_TEXT | InputPolicy.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD,
            InputPolicy.TYPE_CLASS_TEXT | InputPolicy.TYPE_TEXT_VARIATION_WEB_PASSWORD,
            InputPolicy.TYPE_CLASS_NUMBER | InputPolicy.TYPE_NUMBER_VARIATION_PASSWORD,
            InputPolicy.TYPE_CLASS_TEXT
                    | InputPolicy.TYPE_TEXT_VARIATION_PASSWORD
                    | TYPE_TEXT_FLAG_NO_SUGGESTIONS,
            InputPolicy.TYPE_CLASS_TEXT
                    | InputPolicy.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                    | TYPE_TEXT_FLAG_MULTI_LINE,
            InputPolicy.TYPE_CLASS_TEXT
                    | InputPolicy.TYPE_TEXT_VARIATION_WEB_PASSWORD
                    | TYPE_TEXT_FLAG_NO_SUGGESTIONS,
            InputPolicy.TYPE_CLASS_NUMBER
                    | InputPolicy.TYPE_NUMBER_VARIATION_PASSWORD
                    | TYPE_NUMBER_FLAG_SIGNED,
        };

        for (int type : passwordTypes) {
            assertTrue(
                    "password inputType 0x" + Integer.toHexString(type) + " must be detected",
                    InputPolicy.isPasswordInputType(type));
            assertFalse(
                    "password inputType 0x" + Integer.toHexString(type) + " must be blocked",
                    InputPolicy.isSafeEditableField(type, 0));
        }
    }

    private static void testNoPersonalizedLearningBlocked() {
        int textType = InputPolicy.TYPE_CLASS_TEXT | TYPE_TEXT_FLAG_CAP_SENTENCES;
        int incognitoFlag = InputPolicy.IME_FLAG_NO_PERSONALIZED_LEARNING;

        assertTrue(
                "IME_FLAG_NO_PERSONALIZED_LEARNING must be detected",
                InputPolicy.isNoPersonalizedLearning(incognitoFlag));
        assertFalse(
                "incognito text field must be blocked",
                InputPolicy.isSafeEditableField(textType, incognitoFlag));
        assertFalse(
                "incognito combined with action/layout flags must be blocked",
                InputPolicy.isSafeEditableField(
                        textType, incognitoFlag | IME_ACTION_SEND | IME_FLAG_NO_EXTRACT_UI));
        assertFalse(
                "incognito numeric field must be blocked",
                InputPolicy.isSafeEditableField(InputPolicy.TYPE_CLASS_NUMBER, incognitoFlag));
    }

    private static void testPrivateImeOptionsFiltering() {
        int textType = InputPolicy.TYPE_CLASS_TEXT | TYPE_TEXT_FLAG_CAP_SENTENCES;

        String[] blockedOptions = {
            "incognito",
            "INCOGNITO",
            "com.google.android.inputmethod.latin.incognito",
            "com.samsung.android.honeyboard.incognito=true",
            "org.mozilla.firefox.incognito=1",
            "foo=bar, incognito_mode = true",
            "foo=bar;com.vendor.incognitoMode",
            "noLearning",
            "com.vendor.no_learning=true",
            "noPersonalizedLearning",
            "com.vendor.no_personalized_learning=1",
            "com.example.incognito=false, com.example.noLearning=true",
        };
        for (String opt : blockedOptions) {
            assertTrue(
                    "privateImeOptions '" + opt + "' must be blocked",
                    InputPolicy.isPrivateImeOptionsBlocked(opt));
            assertFalse(
                    "field with privateImeOptions '" + opt + "' must be rejected",
                    InputPolicy.isSafeEditableField(textType, 0, opt));
        }

        String[] allowedOptions = {
            null,
            "",
            "   ",
            "nm",
            "com.google.android.inputmethod.latin.noMicrophoneKey",
            "defaultInputmode=persian",
            "defaultInputmode=persian;disableGifKeyboard=true",
            "com.whatsapp.emoji,disableSticker=true",
            "incognito=false",
            "incognito = 0",
            "com.google.android.inputmethod.latin.incognito=false",
            "noLearning=off",
            "no_personalized_learning=no",
            "com.example.incognito_badge=true",
            ",,,=.",
        };
        for (String opt : allowedOptions) {
            assertFalse(
                    "ordinary privateImeOptions '" + opt + "' must not be blocked",
                    InputPolicy.isPrivateImeOptionsBlocked(opt));
            assertTrue(
                    "ordinary field with privateImeOptions '" + opt + "' must stay allowed",
                    InputPolicy.isSafeEditableField(textType, 0, opt));
        }
    }

    private static void testNormalEditorTypesAllowed() {
        int normalIme = IME_ACTION_SEND | IME_FLAG_NO_EXTRACT_UI;
        int[] safeTypes = {
            InputPolicy.TYPE_CLASS_TEXT,
            InputPolicy.TYPE_CLASS_TEXT | TYPE_TEXT_FLAG_MULTI_LINE | TYPE_TEXT_FLAG_CAP_SENTENCES,
            // TYPE_TEXT_VARIATION_URI shares bit value 0x10 with TYPE_NUMBER_VARIATION_PASSWORD;
            // class masking must keep text URI fields allowed.
            InputPolicy.TYPE_CLASS_TEXT | TYPE_TEXT_VARIATION_URI,
            InputPolicy.TYPE_CLASS_TEXT | TYPE_TEXT_VARIATION_EMAIL_ADDRESS,
            InputPolicy.TYPE_CLASS_TEXT | TYPE_TEXT_VARIATION_WEB_EDIT_TEXT,
            InputPolicy.TYPE_CLASS_NUMBER,
            InputPolicy.TYPE_CLASS_NUMBER | TYPE_NUMBER_FLAG_DECIMAL,
            InputPolicy.TYPE_CLASS_PHONE,
            InputPolicy.TYPE_CLASS_DATETIME,
        };

        for (int type : safeTypes) {
            assertFalse(
                    "safe inputType 0x" + Integer.toHexString(type) + " must not look like password",
                    InputPolicy.isPasswordInputType(type));
            assertTrue(
                    "safe inputType 0x" + Integer.toHexString(type) + " must be allowed",
                    InputPolicy.isSafeEditableField(type, normalIme));
        }
    }

    private static void testDisconnectedAndInactiveRejections() {
        SessionTracker tracker = new SessionTracker();
        EditorSnapshot chatBox =
                new EditorSnapshot("org.example.chat", 101, "message", InputPolicy.TYPE_CLASS_TEXT, 0);

        assertFalse("new tracker must start disconnected", tracker.isConnected());
        assertNull("capture while disconnected must return null", tracker.capture(1L, chatBox));

        long gen = tracker.onServiceConnected();
        assertTrue("tracker must report connected", tracker.isConnected());
        assertFalse("no active input before onStartInput", tracker.hasActiveInput());
        assertNull("capture before onStartInput must return null", tracker.capture(gen, chatBox));

        EditorSnapshot webPassword =
                new EditorSnapshot(
                        "com.android.chrome",
                        0,
                        "pwd",
                        InputPolicy.TYPE_CLASS_TEXT | InputPolicy.TYPE_TEXT_VARIATION_WEB_PASSWORD,
                        0);
        tracker.onStartInput(gen, webPassword);
        assertNull("capture on password field must return null", tracker.capture(gen, webPassword));

        EditorSnapshot incognitoBox =
                new EditorSnapshot(
                        "com.android.chrome",
                        0,
                        "search",
                        InputPolicy.TYPE_CLASS_TEXT,
                        InputPolicy.IME_FLAG_NO_PERSONALIZED_LEARNING);
        tracker.onStartInput(gen, incognitoBox);
        assertNull(
                "capture on incognito field must return null", tracker.capture(gen, incognitoBox));

        tracker.onStartInput(gen, null);
        assertFalse("null EditorInfo must leave input inactive", tracker.hasActiveInput());
    }

    private static void testUnsafeStartInputClearsActiveInputAndInvalidatesPriorToken() {
        SessionTracker tracker = new SessionTracker();
        long gen = tracker.onServiceConnected();

        EditorSnapshot safeChat =
                new EditorSnapshot(
                        "org.example.chat",
                        101,
                        "message",
                        InputPolicy.TYPE_CLASS_TEXT,
                        0,
                        "defaultInputmode=persian",
                        "1073741824");
        tracker.onStartInput(gen, safeChat);
        assertTrue("safe field must mark input active", tracker.hasActiveInput());
        SessionToken safeToken = tracker.capture(gen, safeChat);
        assertNotNull("safe field must capture", safeToken);

        // Moving to a password field must invalidate prior token and never retain active input.
        EditorSnapshot password =
                new EditorSnapshot(
                        "org.example.bank",
                        202,
                        "pin",
                        InputPolicy.TYPE_CLASS_NUMBER | InputPolicy.TYPE_NUMBER_VARIATION_PASSWORD,
                        0);
        tracker.onStartInput(gen, password);
        assertFalse("password field must not mark input active", tracker.hasActiveInput());
        assertFalse(
                "prior safe token must fail after moving to password field",
                tracker.isValidForCommit(safeToken, gen, safeChat));
        assertNull("capture on password field must return null", tracker.capture(gen, password));

        // Moving to a privateImeOptions incognito field must also keep input inactive.
        EditorSnapshot privateImeIncognito =
                new EditorSnapshot(
                        "org.mozilla.firefox",
                        0,
                        "url",
                        InputPolicy.TYPE_CLASS_TEXT,
                        0,
                        "com.google.android.inputmethod.latin.incognito",
                        "1073741825");
        tracker.onStartInput(gen, privateImeIncognito);
        assertFalse(
                "privateImeOptions incognito field must not mark input active",
                tracker.hasActiveInput());
        assertNull(
                "capture on privateImeOptions incognito field must return null",
                tracker.capture(gen, privateImeIncognito));

        // Moving to TYPE_NULL non-editable view must clear active input and invalidate prior token.
        tracker.onStartInput(gen, safeChat);
        SessionToken secondSafeToken = tracker.capture(gen, safeChat);
        assertNotNull("re-focused safe field must capture", secondSafeToken);
        EditorSnapshot nonEditable =
                new EditorSnapshot("com.android.launcher", 0, null, InputPolicy.TYPE_NULL, 0);
        tracker.onStartInput(gen, nonEditable);
        assertFalse("TYPE_NULL view must not mark input active", tracker.hasActiveInput());
        assertFalse(
                "token must fail after moving to TYPE_NULL view",
                tracker.isValidForCommit(secondSafeToken, gen, safeChat));
    }

    private static void testSamePackageFieldChangeInvalidatesTarget() {
        SessionTracker tracker = new SessionTracker();
        long gen = tracker.onServiceConnected();

        EditorSnapshot subject =
                new EditorSnapshot("org.example.mail", 1, "subject", InputPolicy.TYPE_CLASS_TEXT, 0);
        EditorSnapshot body =
                new EditorSnapshot("org.example.mail", 2, "body", InputPolicy.TYPE_CLASS_TEXT, 0);

        tracker.onStartInput(gen, subject);
        SessionToken subjectToken = tracker.capture(gen, subject);
        assertNotNull("safe subject field must capture", subjectToken);
        assertTrue(
                "token must be valid for same active session",
                tracker.isValidForCommit(subjectToken, gen, subject));
        assertFalse(
                "null token must fail commit validation",
                tracker.isValidForCommit(null, gen, subject));
        assertFalse(
                "null live editor must fail commit validation",
                tracker.isValidForCommit(subjectToken, gen, null));

        // Focus moves to another field in the SAME package.
        tracker.onStartInput(gen, body);
        assertFalse(
                "old token must be invalid after moving to another field in same package",
                tracker.isValidForCommit(subjectToken, gen, body));
        assertFalse(
                "old token must be invalid even if compared against old snapshot",
                tracker.isValidForCommit(subjectToken, gen, subject));

        SessionToken bodyToken = tracker.capture(gen, body);
        assertNotNull("new body field must capture", bodyToken);
        assertTrue(
                "new body token must be valid for current session",
                tracker.isValidForCommit(bodyToken, gen, body));
    }

    private static void testSameFieldRestartInvalidatesTarget() {
        SessionTracker tracker = new SessionTracker();
        long gen = tracker.onServiceConnected();

        // Two anonymous WebView fields or an input restart share identical EditorSnapshot values.
        EditorSnapshot webInput =
                new EditorSnapshot("com.android.chrome", 0, null, InputPolicy.TYPE_CLASS_TEXT, 0);

        tracker.onStartInput(gen, webInput);
        SessionToken firstToken = tracker.capture(gen, webInput);
        assertNotNull("initial web input must capture", firstToken);
        assertTrue(
                "initial token must validate before restart",
                tracker.isValidForCommit(firstToken, gen, webInput));

        // Input restarts (or moves to another anonymous field in the same WebView).
        tracker.onStartInput(gen, webInput);
        assertFalse(
                "token must be invalidated on start/restart even with identical EditorSnapshot",
                tracker.isValidForCommit(firstToken, gen, webInput));

        SessionToken secondToken = tracker.capture(gen, webInput);
        assertNotNull("post-restart capture must succeed", secondToken);
        assertTrue(
                "post-restart token must validate",
                tracker.isValidForCommit(secondToken, gen, webInput));
    }

    private static void testFinishInputInvalidatesTargetEvenAfterReenter() {
        SessionTracker tracker = new SessionTracker();
        long gen = tracker.onServiceConnected();

        EditorSnapshot note =
                new EditorSnapshot("org.example.notes", 42, "note", InputPolicy.TYPE_CLASS_TEXT, 0);
        tracker.onStartInput(gen, note);
        SessionToken beforeFinish = tracker.capture(gen, note);
        assertNotNull("note field must capture", beforeFinish);

        tracker.onFinishInput(gen);
        assertFalse("input must be inactive after onFinishInput", tracker.hasActiveInput());
        assertFalse(
                "token must fail validation after onFinishInput",
                tracker.isValidForCommit(beforeFinish, gen, note));
        assertNull("capture must fail after onFinishInput", tracker.capture(gen, note));

        // User re-focuses the exact same field later.
        tracker.onStartInput(gen, note);
        assertFalse(
                "token from before onFinishInput must remain invalid after re-entering same field",
                tracker.isValidForCommit(beforeFinish, gen, note));

        SessionToken afterReenter = tracker.capture(gen, note);
        assertNotNull("re-entered field must capture a fresh token", afterReenter);
        assertTrue(
                "fresh token after re-enter must validate",
                tracker.isValidForCommit(afterReenter, gen, note));
    }

    private static void testServiceReconnectInvalidatesTarget() {
        SessionTracker tracker = new SessionTracker();
        long gen1 = tracker.onServiceConnected();

        EditorSnapshot editor =
                new EditorSnapshot("org.example.app", 7, "box", InputPolicy.TYPE_CLASS_TEXT, 0);
        tracker.onStartInput(gen1, editor);
        SessionToken token1 = tracker.capture(gen1, editor);
        assertNotNull("capture under gen1 must succeed", token1);

        tracker.onServiceDisconnected(gen1);
        assertFalse("service must be disconnected", tracker.isConnected());
        assertFalse(
                "token from gen1 must fail while disconnected",
                tracker.isValidForCommit(token1, gen1, editor));

        long gen2 = tracker.onServiceConnected();
        assertTrue("reconnect must advance service generation", gen2 > gen1);
        tracker.onStartInput(gen2, editor);
        assertFalse(
                "token from gen1 must fail under gen2 even with same field",
                tracker.isValidForCommit(token1, gen2, editor));
        assertFalse(
                "token from gen1 must fail with old generation argument",
                tracker.isValidForCommit(token1, gen1, editor));

        SessionToken token2 = tracker.capture(gen2, editor);
        assertNotNull("capture under gen2 must succeed", token2);
        assertTrue(
                "token2 must validate under gen2", tracker.isValidForCommit(token2, gen2, editor));
    }

    private static void testServiceReplacementIgnoresLateOldServiceCallbacks() {
        SessionTracker tracker = new SessionTracker();
        long oldGen = tracker.onServiceConnected();

        EditorSnapshot editor =
                new EditorSnapshot("org.example.app", 10, "msg", InputPolicy.TYPE_CLASS_TEXT, 0);
        tracker.onStartInput(oldGen, editor);
        SessionToken oldToken = tracker.capture(oldGen, editor);
        assertNotNull("old service capture must succeed", oldToken);

        // Replacement service connects BEFORE old service receives onUnbind/onDestroy.
        long newGen = tracker.onServiceConnected();
        assertFalse(
                "old token must be invalid immediately upon service replacement",
                tracker.isValidForCommit(oldToken, newGen, editor));

        tracker.onStartInput(newGen, editor);
        SessionToken newToken = tracker.capture(newGen, editor);
        assertNotNull("new service capture must succeed", newToken);

        // Late callbacks from old service must be ignored completely.
        tracker.onFinishInput(oldGen);
        tracker.onStartInput(oldGen, editor);
        tracker.onServiceDisconnected(oldGen);

        assertTrue("new service must remain connected", tracker.isConnected());
        assertTrue(
                "new token must remain valid despite late old-service callbacks",
                tracker.isValidForCommit(newToken, newGen, editor));
    }

    private static void testLiveEditorMutationInvalidatesTarget() {
        SessionTracker tracker = new SessionTracker();
        long gen = tracker.onServiceConnected();

        EditorSnapshot plain =
                new EditorSnapshot("org.example.auth", 5, "field", InputPolicy.TYPE_CLASS_TEXT, 0);
        EditorSnapshot becamePassword =
                new EditorSnapshot(
                        "org.example.auth",
                        5,
                        "field",
                        InputPolicy.TYPE_CLASS_TEXT | InputPolicy.TYPE_TEXT_VARIATION_PASSWORD,
                        0);
        EditorSnapshot becameIncognito =
                new EditorSnapshot(
                        "org.example.auth",
                        5,
                        "field",
                        InputPolicy.TYPE_CLASS_TEXT,
                        InputPolicy.IME_FLAG_NO_PERSONALIZED_LEARNING);

        tracker.onStartInput(gen, plain);
        SessionToken token = tracker.capture(gen, plain);
        assertNotNull("plain field must capture", token);

        assertFalse(
                "commit must fail if live EditorInfo became password",
                tracker.isValidForCommit(token, gen, becamePassword));
        assertFalse(
                "commit must fail if live EditorInfo became incognito",
                tracker.isValidForCommit(token, gen, becameIncognito));
        assertNull(
                "capture must fail if live EditorInfo differs from active session snapshot",
                tracker.capture(gen, becamePassword));
    }

    private static void testExtendedSnapshotIdentityAndOpaqueToString() {
        SessionTracker tracker = new SessionTracker();
        long gen = tracker.onServiceConnected();

        // Two anonymous fields in the same WebView/Compose screen differentiated only by autofillId.
        EditorSnapshot fieldA =
                new EditorSnapshot(
                        "com.android.chrome",
                        -1,
                        null,
                        InputPolicy.TYPE_CLASS_TEXT,
                        0,
                        null,
                        "1073741824:1");
        EditorSnapshot fieldB =
                new EditorSnapshot(
                        "com.android.chrome",
                        -1,
                        null,
                        InputPolicy.TYPE_CLASS_TEXT,
                        0,
                        null,
                        "1073741824:2");
        EditorSnapshot becamePrivateOpt =
                new EditorSnapshot(
                        "com.android.chrome",
                        -1,
                        null,
                        InputPolicy.TYPE_CLASS_TEXT,
                        0,
                        "com.google.android.inputmethod.latin.incognito",
                        "1073741824:1");

        tracker.onStartInput(gen, fieldA);
        SessionToken tokenA = tracker.capture(gen, fieldA);
        assertNotNull("fieldA with autofillId must capture", tokenA);
        assertTrue(
                "fieldA token must validate against matching autofillId",
                tracker.isValidForCommit(tokenA, gen, fieldA));
        assertFalse(
                "commit must reject different autofillId even when legacy attributes match",
                tracker.isValidForCommit(tokenA, gen, fieldB));
        assertNull(
                "capture must reject different autofillId from active session",
                tracker.capture(gen, fieldB));
        assertFalse(
                "commit must reject live EditorInfo whose privateImeOptions turned incognito",
                tracker.isValidForCommit(tokenA, gen, becamePrivateOpt));

        assertTrue(
                "EditorSnapshot.toString() must remain opaque",
                "EditorSnapshot".equals(becamePrivateOpt.toString()));
        assertTrue(
                "SessionToken.toString() must remain opaque",
                "SessionToken".equals(tokenA.toString()));
    }

    private static void assertTrue(String message, boolean condition) {
        if (!condition) {
            throw new AssertionError("FAIL: " + message);
        }
        passed++;
    }

    private static void assertFalse(String message, boolean condition) {
        if (condition) {
            throw new AssertionError("FAIL: " + message);
        }
        passed++;
    }

    private static void assertNull(String message, Object value) {
        if (value != null) {
            throw new AssertionError("FAIL: " + message + " (got " + value + ")");
        }
        passed++;
    }

    private static void assertNotNull(String message, Object value) {
        if (value == null) {
            throw new AssertionError("FAIL: " + message + " (got null)");
        }
        passed++;
    }
}
