package app.walkie.android;

import android.accessibilityservice.AccessibilityService;
import android.accessibilityservice.InputMethod;
import android.accessibilityservice.AccessibilityServiceInfo;
import android.content.ComponentName;
import android.content.Context;
import android.content.pm.ResolveInfo;
import android.provider.Settings;
import android.view.accessibility.AccessibilityManager;
import java.util.List;
import android.content.Intent;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.view.accessibility.AccessibilityEvent;
import android.view.autofill.AutofillId;
import android.view.inputmethod.EditorInfo;

/**
 * Optional narrow {@link AccessibilityService} for direct text insertion on Android 13+ (API 33+).
 *
 * <p>Narrow capability posture:
 * <ul>
 *   <li>Uses only {@code FLAG_INPUT_METHOD_EDITOR} and {@link #onCreateInputMethod()} /
 *       {@link InputMethod} callbacks to call
 *       {@link InputMethod.AccessibilityInputConnection#commitText(CharSequence, int,
 *       android.view.inputmethod.TextAttribute)}.</li>
 *   <li>Never requests or accesses window content, accessibility events, screenshots, key events,
 *       gestures, existing field text, clipboard, network, storage, or logging.</li>
 *   <li>Never enables itself via code; enforces {@link WalkiePrefs#isDirect(android.content.Context)}
 *       in {@link #onServiceConnected()}, {@link InputMethod#onStartInput}, {@link #captureTarget()},
 *       and {@link #commit(Target, String)}, detaching and calling {@link #disableSelf()} without
 *       creating editor snapshots if the user has not enabled direct mode or returned to clipboard
 *       mode.</li>
 * </ul>
 *
 * <p>Platform and device limitations:
 * <ul>
 *   <li>{@link InputMethod.AccessibilityInputConnection#commitText} is a {@code void} one-way IPC
 *       call; {@link #commit(Target, String)} returning {@code true} means insertion was attempted
 *       on the validated same active input session, not that the target app confirmed receipt.</li>
 *   <li>Android's {@link InputMethod#getCurrentInputConnection()} returns a fresh wrapper instance
 *       on each call; session identity is therefore enforced via monotonic service/session
 *       generations and {@link EditorInfo} metadata rather than wrapper object identity.</li>
 *   <li>Custom editors, some WebViews, games, or OEM-restricted apps may omit or delay
 *       {@link InputMethod} sessions or silently ignore accessibility {@code commitText}.</li>
 *   <li>On Android 13+, sideloaded APKs require the user to allow restricted settings in system
 *       App Info before enabling any accessibility service.</li>
 * </ul>
 */
public final class DirectInputService extends AccessibilityService {

    /**
     * Opaque handle representing one validated active editable input session captured on the main
     * thread. Holds only immutable generation and editor-attribute metadata (never a Service,
     * InputMethod, EditorInfo, or AccessibilityInputConnection reference).
     */
    public static final class Target {
        final InputPolicy.SessionToken token;

        Target(InputPolicy.SessionToken token) {
            this.token = token;
        }

        @Override
        public String toString() {
            return "DirectInputService.Target";
        }
    }

    private static final InputPolicy.SessionTracker SESSION_TRACKER =
            new InputPolicy.SessionTracker();
    // A one-shot main-thread notification. No text is read on a session change.
    private static Runnable onEditorChanged;

    static void watchEditor(Runnable callback) { onEditorChanged = callback; }
    static void unwatchEditor(Runnable callback) {
        if (onEditorChanged == callback) onEditorChanged = null;
    }
    static void editorChanged() {
        Runnable pending = onEditorChanged;
        onEditorChanged = null;
        if (pending != null) pending.run();
    }

    private static volatile DirectInputService activeService = null;

    private long serviceGeneration = 0L;
    private int composingStart = -1;
    private int composingEnd = -1;

    /**
     * Returns {@code true} if this accessibility service is currently connected.
     *
     * <p>Contract: called on the main thread (also safe to read via volatile reference).
     */
    public static boolean isConnected() {
        DirectInputService service = activeService;
        return service != null && WalkiePrefs.isDirect(service);
    }

    /**
     * Captures an opaque {@link Target} for the currently active safe editable field on the main
     * thread, or returns {@code null} when disconnected, off main thread, disabled in preferences,
     * no active editable field is focused, or the field is a password/incognito/unsafe editor.
     *
     * <p>If {@link WalkiePrefs#isDirect(android.content.Context)} is {@code false}, this method
     * immediately detaches and calls {@link #disableSelf()} before returning {@code null}.
     */
    public static Target captureTarget() {
        if (!isMainThread()) {
            return null;
        }
        DirectInputService service = activeService;
        if (service == null) {
            return null;
        }
        if (!WalkiePrefs.isDirect(service)) {
            service.disableSelfAndDetach();
            return null;
        }
        InputMethod inputMethod = service.getInputMethod();
        if (inputMethod == null || !inputMethod.getCurrentInputStarted()) {
            return null;
        }
        EditorInfo liveEditor = inputMethod.getCurrentInputEditorInfo();
        if (liveEditor == null
                || !InputPolicy.isSafeEditableField(
                        liveEditor.inputType,
                        liveEditor.imeOptions,
                        liveEditor.privateImeOptions)) {
            return null;
        }
        InputPolicy.EditorSnapshot liveSnapshot = toSnapshot(liveEditor);
        InputPolicy.SessionToken token =
                SESSION_TRACKER.capture(service.serviceGeneration, liveSnapshot);
        if (token == null) {
            return null;
        }
        // Check that an input connection currently exists, without retaining the fresh wrapper.
        if (inputMethod.getCurrentInputConnection() == null) {
            return null;
        }
        return new Target(token);
    }

    /**
     * Attempts to commit {@code text} into the exact same active input session represented by
     * {@code target}. Must be called on the main thread.
     *
     * <p>Returns {@code true} only if {@code commitText} was invoked on the validated same active
     * session. Because Android's {@code AccessibilityInputConnection.commitText} returns
     * {@code void}, a {@code true} return indicates an attempted commit, not verified receipt.
     *
     * <p>Returns {@code false} without writing if {@code target} is null or stale (field, input
     * session, restart, or service changed even within the same package), {@code text} is null or
     * empty, the service is disconnected, the field is unsafe, or the user returned to clipboard
     * mode (in which case {@link #disableSelf()} is also invoked).
     */
    public static boolean commit(Target target, String text) {
        if (target == null || text == null || text.isEmpty()) {
            return false;
        }
        InputMethod.AccessibilityInputConnection inputConnection = validatedConnection(target);
        if (inputConnection == null) {
            return false;
        }
        try {
            inputConnection.commitText(text, 1, null);
            return true;
        } catch (RuntimeException ignored) {
            return false;
        }
    }

    static boolean isTargetCurrent(Target target) {
        try {
            return target != null && validatedConnection(target) != null;
        } catch (RuntimeException unavailable) {
            return false;
        }
    }

    static InputMethod.AccessibilityInputConnection validatedConnection(Target target) {
        if (target == null || target.token == null || !isMainThread()) {
            return null;
        }
        DirectInputService service = activeService;
        if (service == null) {
            return null;
        }
        if (!WalkiePrefs.isDirect(service)) {
            service.disableSelfAndDetach();
            return null;
        }
        InputMethod inputMethod = service.getInputMethod();
        if (inputMethod == null || !inputMethod.getCurrentInputStarted()) {
            return null;
        }
        EditorInfo liveEditor = inputMethod.getCurrentInputEditorInfo();
        if (liveEditor == null
                || !InputPolicy.isSafeEditableField(
                        liveEditor.inputType,
                        liveEditor.imeOptions,
                        liveEditor.privateImeOptions)) {
            return null;
        }
        InputPolicy.EditorSnapshot liveSnapshot = toSnapshot(liveEditor);
        if (!SESSION_TRACKER.isValidForCommit(
                target.token, service.serviceGeneration, liveSnapshot)) {
            return null;
        }
        return inputMethod.getCurrentInputConnection();
    }

    static boolean hasComposingRegion(Target target) {
        if (target == null || target.token == null || !isMainThread()) {
            return false;
        }
        DirectInputService service = activeService;
        if (service == null || !WalkiePrefs.isDirect(service)) {
            return false;
        }
        return target.token.serviceGeneration == service.serviceGeneration
                && (service.composingStart != -1 || service.composingEnd != -1);
    }

    /**
     * Explicitly disables this accessibility service if currently connected (for UI opt-out when
     * the user chooses clipboard mode or revokes direct insertion). Never enables the service.
     */
    public static void disableIfConnected() {
        if (!isMainThread()) {
            Looper mainLooper = Looper.getMainLooper();
            if (mainLooper != null) {
                new Handler(mainLooper).post(DirectInputService::disableIfConnected);
            }
            return;
        }
        DirectInputService service = activeService;
        if (service != null) {
            service.disableSelfAndDetach();
        }
    }

    @Override
    protected void onServiceConnected() {
        super.onServiceConnected();
        if (!WalkiePrefs.isDirect(this)) {
            detachAnyActiveService(this);
            disableSelfSafely();
            return;
        }
        attachService(this);
    }

    @Override
    public InputMethod onCreateInputMethod() {
        return new DirectInputMethod(this);
    }

    @Override
    public void onAccessibilityEvent(AccessibilityEvent event) {
        // Intentionally empty: no accessibility event types are requested or inspected.
    }

    @Override
    public void onInterrupt() {
        // Intentionally empty: this service provides no spoken/haptic accessibility feedback.
    }

    @Override
    public boolean onUnbind(Intent intent) {
        detachService(this);
        return super.onUnbind(intent);
    }

    @Override
    public void onDestroy() {
        detachService(this);
        super.onDestroy();
    }

    private boolean isCurrentActiveService() {
        return activeService == this;
    }

    private void disableSelfAndDetach() {
        detachService(this);
        disableSelfSafely();
    }

    private void disableSelfSafely() {
        try {
            disableSelf();
        } catch (RuntimeException ignored) {
            // Fail closed even if the platform rejects disableSelf during teardown.
        }
    }

    private void clearComposingRegion() {
        composingStart = -1;
        composingEnd = -1;
    }

    private static void attachService(DirectInputService service) {
        service.clearComposingRegion();
        service.serviceGeneration = SESSION_TRACKER.onServiceConnected();
        activeService = service;
        editorChanged();
    }

    private static void detachService(DirectInputService service) {
        service.clearComposingRegion();
        if (activeService == service) {
            activeService = null;
            editorChanged();
        }
        SESSION_TRACKER.onServiceDisconnected(service.serviceGeneration);
    }

    private static void detachAnyActiveService(DirectInputService service) {
        DirectInputService current = activeService;
        if (current != null && current != service) {
            detachService(current);
        }
        detachService(service);
    }

    private static boolean isMainThread() {
        Looper mainLooper = Looper.getMainLooper();
        return mainLooper != null && Looper.myLooper() == mainLooper;
    }

    private static InputPolicy.EditorSnapshot toSnapshot(EditorInfo editorInfo) {
        return new InputPolicy.EditorSnapshot(
                editorInfo.packageName,
                editorInfo.fieldId,
                editorInfo.fieldName,
                editorInfo.inputType,
                editorInfo.imeOptions,
                editorInfo.privateImeOptions,
                extractAutofillId(editorInfo));
    }

    private static String extractAutofillId(EditorInfo editorInfo) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.BAKLAVA) {
            return null;
        }
        AutofillId autofillId = editorInfo.getAutofillId();
        return autofillId != null ? autofillId.toString() : null;
    }

    private final class DirectInputMethod extends InputMethod {

        DirectInputMethod(DirectInputService service) {
            super(service);
        }

        @Override
        public void onStartInput(EditorInfo attribute, boolean restarting) {
            super.onStartInput(attribute, restarting);
            if (!WalkiePrefs.isDirect(DirectInputService.this)) {
                disableSelfAndDetach();
                return;
            }
            if (!isCurrentActiveService()) {
                return;
            }
            clearComposingRegion();
            InputPolicy.EditorSnapshot snapshot =
                    (attribute != null
                                    && InputPolicy.isSafeEditableField(
                                            attribute.inputType,
                                            attribute.imeOptions,
                                            attribute.privateImeOptions))
                            ? toSnapshot(attribute)
                            : null;
            SESSION_TRACKER.onStartInput(serviceGeneration, snapshot);
            editorChanged();
        }

        @Override
        public void onUpdateSelection(
                int oldSelStart,
                int oldSelEnd,
                int newSelStart,
                int newSelEnd,
                int candidatesStart,
                int candidatesEnd) {
            super.onUpdateSelection(
                    oldSelStart, oldSelEnd, newSelStart, newSelEnd, candidatesStart, candidatesEnd);
            if (!WalkiePrefs.isDirect(DirectInputService.this)) {
                disableSelfAndDetach();
                return;
            }
            if (!isCurrentActiveService()) {
                return;
            }
            if (!SESSION_TRACKER.hasActiveInput()) {
                clearComposingRegion();
                return;
            }
            composingStart = candidatesStart;
            composingEnd = candidatesEnd;
        }

        @Override
        public void onFinishInput() {
            // Do NOT call super.onFinishInput(): AOSP InputMethod.onFinishInput() calls
            // finishComposingText() on the current InputConnection, which would interfere with
            // active keyboard composition in other apps while Walkie is idle.
            if (!WalkiePrefs.isDirect(DirectInputService.this)) {
                disableSelfAndDetach();
                return;
            }
            if (!isCurrentActiveService()) {
                return;
            }
            clearComposingRegion();
            SESSION_TRACKER.onFinishInput(serviceGeneration);
            editorChanged();
        }
    }

    /** Full only. Check whether our service is still enabled after switching to clipboard. */
    static boolean isEnabledInSystem(Context context) {
        try {
            AccessibilityManager am = context.getSystemService(AccessibilityManager.class);
            if (am != null) {
                List<AccessibilityServiceInfo> enabled =
                        am.getEnabledAccessibilityServiceList(AccessibilityServiceInfo.FEEDBACK_ALL_MASK);
                if (enabled != null) {
                    for (AccessibilityServiceInfo info : enabled) {
                        if (matchesDirectInputService(context, info)) {
                            return true;
                        }
                    }
                }
            }
            if (Settings.Secure.getInt(context.getContentResolver(), Settings.Secure.ACCESSIBILITY_ENABLED, 1) == 0) {
                return false;
            }
            String enabledServices = Settings.Secure.getString(
                    context.getContentResolver(),
                    Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES
            );
            if (enabledServices != null && !enabledServices.isEmpty()) {
                for (String entry : enabledServices.split(":")) {
                    if (matchesDirectComponentString(context, entry.trim())) {
                        return true;
                    }
                }
            }
            return false;
        } catch (RuntimeException ignored) {
            return false;
        }
    }

    private static boolean matchesDirectInputService(Context context, AccessibilityServiceInfo info) {
        if (info == null) {
            return false;
        }
        ResolveInfo resolveInfo = info.getResolveInfo();
        if (resolveInfo != null && resolveInfo.serviceInfo != null) {
            String pkg = resolveInfo.serviceInfo.packageName;
            String name = resolveInfo.serviceInfo.name;
            if (context.getPackageName().equals(pkg)
                    && (DirectInputService.class.getName().equals(name)
                    || (context.getPackageName() + ".DirectInputService").equals(name))) {
                return true;
            }
        }
        return matchesDirectComponentString(context, info.getId());
    }

    private static boolean matchesDirectComponentString(Context context, String entry) {
        if (entry == null || entry.isEmpty()) {
            return false;
        }
        ComponentName component = ComponentName.unflattenFromString(entry);
        if (component == null || !context.getPackageName().equals(component.getPackageName())) {
            return false;
        }
        String className = component.getClassName();
        return DirectInputService.class.getName().equals(className)
                || (context.getPackageName() + ".DirectInputService").equals(className);
    }
}
