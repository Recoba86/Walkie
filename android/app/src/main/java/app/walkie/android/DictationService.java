package app.walkie.android;

import android.Manifest;
import android.app.ForegroundServiceStartNotAllowedException;
import android.app.KeyguardManager;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.content.res.Configuration;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.media.AudioRecordingConfiguration;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.PersistableBundle;
import android.os.PowerManager;
import android.os.SystemClock;
import android.provider.Settings;
import android.view.WindowManager;
import android.widget.Toast;
import java.io.IOException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Iterator;
import java.util.List;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.function.BooleanSupplier;

/**
 * Foreground microphone dictation service hosting {@link FloatingMic} and in-memory PCM capture.
 *
 * <p>Lifecycle contract:
 * <ul>
 *   <li>Started via {@code startForegroundService(new Intent(activity, DictationService.class))}
 *       when {@code RECORD_AUDIO} and overlay permissions are granted.</li>
 *   <li>Stopped via {@code stopService(...)} on explicit stop or mode changes, via the persistent
 *       notification's Stop action, or via the floating menu's Close action (works even without
 *       notification permission).</li>
 *   <li>Returns {@link #START_NOT_STICKY} and never auto-resumes recording after stop or
 *       interruption.</li>
 *   <li>Never reads clipboard, never falls back to clipboard on Direct mode failures, and never
 *       logs or persists audio or recognized text.</li>
 * </ul>
 */
public final class DictationService extends Service {

    private static final String CHANNEL_ID = "walkie_dictation_channel";
    private static final int NOTIFICATION_ID = 4101;
    private static final int REQ_STOP = 4102;
    private static final int REQ_CANCEL = 4103;

    private static final String ACTION_STOP = "app.walkie.android.action.STOP_DICTATION";
    private static final String ACTION_CANCEL = "app.walkie.android.action.CANCEL_DICTATION";

    private static final long MAX_RECORDING_MS = DictationState.DEFAULT_MAX_DURATION_MS;

    private static volatile boolean running = false;

    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final DictationState state = new DictationState(MAX_RECORDING_MS);
    private final List<PcmBuffer> pendingPcmBuffers = new ArrayList<>();
    private final AtomicBoolean amplitudeDispatchScheduled = new AtomicBoolean(false);

    private ExecutorService recognizerExecutor;
    private NotificationManager notificationManager;
    private AudioManager audioManager;
    private ClipboardManager clipboardManager;

    private FloatingMic floatingMic;
    private AudioCapture activeCapture;
    private AudioCapture finishingCapture;
    private RecognitionTask pendingRecognitionTask;
    private DirectInputService.Target activeDirectTarget;

    private AudioFocusRequest audioFocusRequest;
    private boolean hasAudioFocus = false;
    private boolean audioRecordingCallbackRegistered = false;
    private boolean screenOffReceiverRegistered = false;
    private SelectionOverlay selectionOverlay;
    private boolean foregroundStarted = false;
    private SmartTextPrefs.Plan textPlan;
    private boolean activeVoiceTranslate = false;
    private long activeVoiceTranslateRevision = 0L;
    private TranslationLanguage activeVoiceTranslateTarget = TranslationLanguage.DEFAULT;
    private volatile boolean destroyed = false;
    private boolean lastKnownDirectMode = false;
    private DictationState.Phase lastNotifiedPhase = null;
    private boolean lastNotifiedDirectMode = false;

    private volatile long pendingAmplitudeSessionId = -1L;
    private volatile float pendingAmplitudeLevel = 0f;

    /**
     * Coordinates deterministic PCM zeroing between main-thread cancellation/teardown and
     * background JNI transcription so buffers are wiped immediately if never started, or in the
     * worker's {@code finally} block once {@link PersianRecognizer#transcribe} returns.
     */
    private static final class PcmBuffer {
        private static final int STATE_PENDING = 0;
        private static final int STATE_IN_USE = 1;
        private static final int STATE_WIPED = 2;

        final long sessionId;
        final short[] pcm;
        final int count;
        private int bufferState = STATE_PENDING;

        PcmBuffer(long sessionId, short[] pcm, int count) {
            this.sessionId = sessionId;
            this.pcm = pcm;
            this.count = count;
        }

        synchronized boolean claimForUse() {
            if (bufferState != STATE_PENDING) {
                return false;
            }
            bufferState = STATE_IN_USE;
            return true;
        }

        synchronized boolean wipeIfPending() {
            if (bufferState == STATE_PENDING) {
                bufferState = STATE_WIPED;
                zeroPcm(pcm);
                return true;
            }
            return bufferState == STATE_WIPED;
        }

        synchronized void wipeAfterUse() {
            if (bufferState != STATE_WIPED) {
                bufferState = STATE_WIPED;
                zeroPcm(pcm);
            }
        }
    }

    /**
     * Tracks one submitted recognition/polish job so cancellation interrupts the worker only
     * during the post-ASR polish phase (after claimed PCM has already been wiped) and never
     * disturbs claimed PCM wiping or leaks a stale interrupt flag onto the reused worker thread.
     */
    private static final class RecognitionTask {
        final long sessionId;
        private Future<?> future;
        private boolean cancelled = false;
        private boolean inPolish = false;

        RecognitionTask(long sessionId) {
            this.sessionId = sessionId;
        }

        synchronized void bind(Future<?> future) {
            this.future = future;
            if (cancelled && future != null) {
                future.cancel(inPolish);
            }
        }

        synchronized boolean enterPolish() {
            if (cancelled) {
                return false;
            }
            inPolish = true;
            return true;
        }

        synchronized void exitPolish() {
            inPolish = false;
            Thread.interrupted();
        }

        synchronized void cancel() {
            cancelled = true;
            if (future != null) {
                future.cancel(inPolish);
            }
        }
    }

    public static boolean isRunning() {
        return running;
    }

    private final FloatingMic.Callbacks floatingCallbacks = new FloatingMic.Callbacks() {
        @Override
        public void onPrimaryMicClicked() {
            handlePrimaryMicClick();
        }

        @Override
        public void onVoiceTranslateClicked() {
            handleVoiceTranslateClick();
        }

        @Override
        public void onTextAction(String mode) {
            handleTextAction(mode);
        }

        @Override
        public void onCancelClicked() {
            DictationState.Phase phase = state.getPhase();
            if (phase == DictationState.Phase.RECORDING) {
                cancelActiveSession(
                        DictationState.CancelReason.USER_CANCEL,
                        "ضبط لغو شد",
                        FloatingMic.FeedbackTone.WARNING);
            } else if (phase == DictationState.Phase.PROCESSING) {
                cancelActiveSession(
                        DictationState.CancelReason.USER_CANCEL,
                        "تبدیل لغو شد",
                        FloatingMic.FeedbackTone.WARNING);
            }
        }

        @Override
        public void onStopServiceClicked() {
            stopServiceGracefully(null);
        }

        @Override
        public void onOverlayDetachedUnexpectedly() {
            if (!destroyed && state.getPhase() != DictationState.Phase.STOPPED) {
                stopServiceGracefully("دکمه شناور بسته شد");
            }
        }
    };

    private final Runnable timerTickRunnable = new Runnable() {
        @Override
        public void run() {
            if (destroyed || state.getPhase() != DictationState.Phase.RECORDING) {
                return;
            }
            if (!hasRecordAudioPermission()) {
                stopServiceGracefully("دسترسی میکروفون قطع شده است");
                return;
            }
            if (!isScreenAvailable()) {
                cancelActiveSession(DictationState.CancelReason.INTERRUPTION,
                        "ضبط با قفل شدن صفحه لغو شد", FloatingMic.FeedbackTone.WARNING);
                return;
            }
            if (state.isSessionDirectMode() && !DirectInputService.isTargetCurrent(activeDirectTarget)) {
                cancelActiveSession(DictationState.CancelReason.INTERRUPTION,
                        "کادر متن تغییر کرد. ضبط لغو شد", FloatingMic.FeedbackTone.WARNING);
                return;
            }
            if (!Settings.canDrawOverlays(DictationService.this)
                    || floatingMic == null
                    || !floatingMic.isAttached()) {
                stopServiceGracefully("دکمه شناور بسته شد و ضبط متوقف گردید");
                return;
            }
            long nowMs = SystemClock.elapsedRealtime();
            long elapsedMs = state.elapsedRecordingMs(nowMs);
            floatingMic.updateRecordingTimer(elapsedMs, MAX_RECORDING_MS);
            long nextDelayMs = state.nextTimerTickDelayMs(nowMs);
            if (nextDelayMs <= 0L) {
                finishActiveRecording(true);
                return;
            }
            mainHandler.postDelayed(this, nextDelayMs);
        }
    };

    private final Runnable amplitudeDispatchRunnable = () -> {
        amplitudeDispatchScheduled.set(false);
        if (destroyed || floatingMic == null) {
            return;
        }
        long sessionId = pendingAmplitudeSessionId;
        float level = pendingAmplitudeLevel;
        if (state.isRecordingSession(sessionId)) {
            floatingMic.updateAmplitude(level);
        }
    };

    private final AudioManager.AudioRecordingCallback audioRecordingCallback =
            new AudioManager.AudioRecordingCallback() {
                @Override
                public void onRecordingConfigChanged(List<AudioRecordingConfiguration> configs) {
                    if (destroyed || configs == null) {
                        return;
                    }
                    AudioCapture capture = activeCapture;
                    if (capture == null) {
                        return;
                    }
                    int audioSessionId = capture.getAudioSessionId();
                    if (audioSessionId < 0) {
                        return;
                    }
                    final long dictationSessionId = capture.getSessionId();
                    for (AudioRecordingConfiguration config : configs) {
                        if (config.getClientAudioSessionId() == audioSessionId && config.isClientSilenced()) {
                            cancelRecordingSessionOnMain(
                                    dictationSessionId,
                                    "میکروفون توسط سیستم قطع شد");
                            return;
                        }
                    }
                }
            };

    private final BroadcastReceiver screenOffReceiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            if (intent != null && Intent.ACTION_SCREEN_OFF.equals(intent.getAction())) {
                if (destroyed) {
                    return;
                }
                dismissEditing();
                if (floatingMic != null) floatingMic.collapseMenu();
                DictationState.Phase phase = state.getPhase();
                if (phase == DictationState.Phase.RECORDING) {
                    cancelActiveSession(
                            DictationState.CancelReason.INTERRUPTION,
                            "ضبط با خاموش شدن صفحه لغو شد",
                            FloatingMic.FeedbackTone.WARNING);
                } else if (phase == DictationState.Phase.PROCESSING) {
                    cancelActiveSession(
                            DictationState.CancelReason.INTERRUPTION,
                            "تبدیل با خاموش شدن صفحه لغو شد",
                            FloatingMic.FeedbackTone.WARNING);
                }
            }
        }
    };

    private final AudioCapture.Listener audioCaptureListener = new AudioCapture.Listener() {
        @Override
        public void onAmplitude(long sessionId, float normalizedLevel) {
            if (destroyed || !state.isRecordingSession(sessionId)) {
                return;
            }
            pendingAmplitudeSessionId = sessionId;
            pendingAmplitudeLevel = normalizedLevel;
            if (amplitudeDispatchScheduled.compareAndSet(false, true)) {
                if (!mainHandler.post(amplitudeDispatchRunnable)) {
                    amplitudeDispatchScheduled.set(false);
                }
            }
        }

        @Override
        public void onCaptured(long sessionId, short[] pcm, int count, boolean reachedMaxDuration) {
            if (pcm == null) {
                return;
            }
            if (destroyed || (!state.isRecordingSession(sessionId) && !state.isProcessingSession(sessionId))) {
                zeroPcm(pcm);
                return;
            }
            PcmBuffer buffer = trackPcmBuffer(new PcmBuffer(sessionId, pcm, count));
            if (destroyed || (!state.isRecordingSession(sessionId) && !state.isProcessingSession(sessionId))) {
                untrackAndWipePending(buffer);
                return;
            }
            if (!mainHandler.post(() -> handleCapturedAudio(buffer, reachedMaxDuration))) {
                untrackAndWipePending(buffer);
            }
        }

        @Override
        public void onCaptureError(long sessionId) {
            mainHandler.post(() -> handleCaptureError(sessionId));
        }
    };

    @Override
    public void onCreate() {
        super.onCreate();
        notificationManager = getSystemService(NotificationManager.class);
        audioManager = getSystemService(AudioManager.class);
        clipboardManager = getSystemService(ClipboardManager.class);
        recognizerExecutor = Executors.newSingleThreadExecutor(r -> {
            Thread t = new Thread(r, "walkie-asr");
            t.setDaemon(true);
            return t;
        });
        ensureNotificationChannel();
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (destroyed || state.getPhase() == DictationState.Phase.STOPPED) {
            running = false;
            stopSelf();
            return START_NOT_STICKY;
        }

        String action = intent != null ? intent.getAction() : null;
        if (ACTION_STOP.equals(action)) {
            stopServiceGracefully(null);
            return START_NOT_STICKY;
        }
        if (ACTION_CANCEL.equals(action)) {
            if (!foregroundStarted && !running) {
                stopServiceGracefully(null);
                return START_NOT_STICKY;
            }
            DictationState.Phase phase = state.getPhase();
            String msg = (phase == DictationState.Phase.PROCESSING) ? "تبدیل لغو شد" : "ضبط لغو شد";
            cancelActiveSession(
                    DictationState.CancelReason.USER_CANCEL,
                    msg,
                    FloatingMic.FeedbackTone.WARNING);
            stopIfPermissionsRevoked();
            return START_NOT_STICKY;
        }

        if (!hasRecordAudioPermission()) {
            stopServiceGracefully("دسترسی میکروفون لازم است");
            return START_NOT_STICKY;
        }

        if (!Settings.canDrawOverlays(this)) {
            stopServiceGracefully("دسترسی نمایش روی برنامه‌ها لازم است");
            return START_NOT_STICKY;
        }

        Boolean currentDirectModeObj = readDirectModeOrNull();
        if (currentDirectModeObj == null) {
            stopServiceGracefully("خطا در خواندن تنظیمات برنامه");
            return START_NOT_STICKY;
        }
        boolean currentDirectMode = currentDirectModeObj;

        if (!foregroundStarted) {
            try {
                DictationState.Phase initialPhase = state.getPhase();
                Notification notification = buildNotification(initialPhase, currentDirectMode);
                startForeground(
                        NOTIFICATION_ID,
                        notification,
                        ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE);
                foregroundStarted = true;
                lastNotifiedPhase = initialPhase;
                lastNotifiedDirectMode = currentDirectMode;
            } catch (SecurityException | ForegroundServiceStartNotAllowedException e) {
                stopServiceGracefully("امکان شروع سرویس میکروفون وجود ندارد");
                return START_NOT_STICKY;
            }
        }

        if (running && currentDirectMode != lastKnownDirectMode) {
            handleModeChanged(currentDirectMode);
        } else {
            lastKnownDirectMode = currentDirectMode;
        }

        if (floatingMic == null) {
            floatingMic = new FloatingMic(this, floatingCallbacks);
        }
        if (!floatingMic.isAttached()) {
            try {
                floatingMic.attach();
            } catch (SecurityException | WindowManager.BadTokenException | IllegalStateException e) {
                stopServiceGracefully("امکان نمایش دکمه شناور وجود ندارد");
                return START_NOT_STICKY;
            }
        }

        // An open editor must also disappear on screen-off when the recorder is idle.
        if (BuildConfig.HAS_API) registerScreenOffReceiver();
        running = true;
        updateNotification(state.getPhase(), lastKnownDirectMode);
        return START_NOT_STICKY;
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        dismissEditing();
        if (floatingMic != null) {
            floatingMic.onConfigurationChanged();
        }
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public void onDestroy() {
        destroyed = true;
        running = false;
        state.stopService();
        dismissEditing();
        activeDirectTarget = null;
        clearSessionTextState();
        amplitudeDispatchScheduled.set(false);
        mainHandler.removeCallbacksAndMessages(null);

        cancelActiveCaptures();
        cancelPendingRecognitionAndWipePcm();

        abandonAudioFocus();
        unregisterSystemListeners();

        if (recognizerExecutor != null) {
            recognizerExecutor.shutdown();
            recognizerExecutor = null;
        }
        wipePendingPcmBuffers();
        if (floatingMic != null) {
            floatingMic.detach();
            floatingMic = null;
        }
        if (foregroundStarted) {
            stopForeground(STOP_FOREGROUND_REMOVE);
            foregroundStarted = false;
            lastNotifiedPhase = null;
        }
        super.onDestroy();
    }

    private void dismissEditing() {
        if (selectionOverlay != null) {
            selectionOverlay.dismiss();
            selectionOverlay = null;
        }
    }

    private void handleTextAction(String mode) {
        if (!BuildConfig.HAS_API || destroyed || !running || !foregroundStarted
                || state.getPhase() != DictationState.Phase.IDLE
                || floatingMic == null || !floatingMic.isAttached() || !isScreenAvailable()
                || stopIfPermissionsRevoked()) return;
        if (!"GRAMMAR".equals(mode) && !"FORMAL".equals(mode) && !"TRANSLATE".equals(mode)) return;

        if (selectionOverlay != null && selectionOverlay.isShowing()) return;
        if (BuildConfig.HAS_DIRECT_INPUT && WalkiePrefs.isDirect(this)
                && SmartTextPrefs.selectionEditing(this)) {
            if (selectionOverlay == null) selectionOverlay = new SelectionOverlay(this);
            if (selectionOverlay.open(mode)) return;
        }
        // Keep the host underneath this private, ephemeral dialog. Never pass the draft
        // through a launch intent, and never inspect a clipboard in the background.
        Intent edit = new Intent().setClassName(this, "app.walkie.android.TextEditorActivity")
                .putExtra("walkie.edit_mode", mode)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_MULTIPLE_TASK
                        | Intent.FLAG_ACTIVITY_EXCLUDE_FROM_RECENTS | Intent.FLAG_ACTIVITY_NO_HISTORY);
        try {
            startActivity(edit);
        } catch (android.content.ActivityNotFoundException | SecurityException unavailable) {
            floatingMic.showFeedback("ویرایشگر را از داخل واکی باز کنید", FloatingMic.FeedbackTone.ERROR);
        }
    }

    private void clearSessionTextState() {
        textPlan = null;
        activeVoiceTranslate = false;
        activeVoiceTranslateRevision = 0L;
        activeVoiceTranslateTarget = TranslationLanguage.DEFAULT;
    }

    private void handleVoiceTranslateClick() {
        if (destroyed || !BuildConfig.HAS_API || !running || !foregroundStarted
                || state.getPhase() != DictationState.Phase.IDLE
                || floatingMic == null || !floatingMic.isAttached()
                || !isScreenAvailable() || stopIfPermissionsRevoked()) {
            return;
        }
        if (!VoiceTranslateBridge.isConfigured(this)) {
            floatingMic.showFeedback(
                    "ابتدا سرور AI را در تنظیمات وارد کنید",
                    FloatingMic.FeedbackTone.WARNING);
            return;
        }
        dismissEditing();
        startNewRecording(true);
    }

    private void handlePrimaryMicClick() {
        if (destroyed || state.getPhase() == DictationState.Phase.STOPPED) {
            return;
        }
        DictationState.Phase phase = state.getPhase();
        if (phase == DictationState.Phase.IDLE) {
            dismissEditing();
            startNewRecording(false);
        } else if (phase == DictationState.Phase.RECORDING) {
            finishActiveRecording(false);
        }
    }

    private boolean isScreenAvailable() {
        try {
            PowerManager power = getSystemService(PowerManager.class);
            KeyguardManager keyguard = getSystemService(KeyguardManager.class);
            return power != null && power.isInteractive() && keyguard != null
                    && !keyguard.isKeyguardLocked() && !keyguard.isDeviceLocked();
        } catch (RuntimeException unavailable) {
            return false;
        }
    }

    private void startNewRecording(boolean voiceTranslate) {
        if (!isScreenAvailable()) {
            return;
        }
        if (!hasRecordAudioPermission()) {
            stopServiceGracefully("دسترسی میکروفون قطع شده است");
            return;
        }
        if (!Settings.canDrawOverlays(this)) {
            stopServiceGracefully("دسترسی نمایش روی برنامه‌ها قطع شده است");
            return;
        }

        if (floatingMic == null || !floatingMic.isAttached()) {
            stopServiceGracefully("دکمه شناور فعال نیست");
            return;
        }

        Boolean directModeObj = readDirectModeOrNull();
        if (directModeObj == null) {
            floatingMic.showFeedback("خطا در خواندن حالت خروجی", FloatingMic.FeedbackTone.ERROR);
            return;
        }
        boolean directMode = directModeObj;
        if (directMode != lastKnownDirectMode) {
            lastKnownDirectMode = directMode;
            updateNotification(DictationState.Phase.IDLE, directMode);
        }

        DirectInputService.Target capturedTarget = null;
        if (directMode) {
            try {
                capturedTarget = DirectInputService.captureTarget();
            } catch (RuntimeException e) {
                capturedTarget = null;
            }
        }

        long nowMs = SystemClock.elapsedRealtime();
        DictationState.StartResult startResult = state.startRecording(directMode, capturedTarget != null, nowMs);
        if (startResult.status == DictationState.StartStatus.BLOCKED_MISSING_DIRECT_TARGET) {
            floatingMic.showFeedback("یک کادر نوشتن عادی انتخاب کنید", FloatingMic.FeedbackTone.WARNING);
            return;
        }
        if (!startResult.isStarted()) {
            return;
        }

        textPlan = SmartTextPrefs.capture(this);
        boolean useVoiceTranslate = voiceTranslate && BuildConfig.HAS_API;
        activeVoiceTranslate = useVoiceTranslate;
        activeVoiceTranslateRevision = useVoiceTranslate ? SmartTextPrefs.revision() : 0L;
        activeVoiceTranslateTarget = useVoiceTranslate
                ? SmartTextPrefs.translationLanguage(getApplicationContext())
                : TranslationLanguage.DEFAULT;
        long sessionId = startResult.sessionId;
        if (!requestAudioFocus(sessionId)) {
            clearSessionTextState();
            state.cancelRecordingSession(sessionId, DictationState.CancelReason.INTERRUPTION);
            if (floatingMic != null) {
                floatingMic.showFeedback("صدا یا میکروفون در اختیار برنامه دیگری است", FloatingMic.FeedbackTone.WARNING);
            }
            return;
        }

        AudioCapture capture = new AudioCapture(sessionId, (int) (MAX_RECORDING_MS / 1_000L), audioCaptureListener);
        int audioSessionId;
        try {
            // Register before opening the mic so a screen-off event cannot slip past startup.
            registerRecordingListeners();
            if (!isScreenAvailable()) {
                cancelActiveSession(DictationState.CancelReason.INTERRUPTION, null,
                        FloatingMic.FeedbackTone.WARNING);
                return;
            }
            audioSessionId = capture.start();
        } catch (SecurityException e) {
            clearSessionTextState();
            abandonAudioFocus();
            state.cancelRecordingSession(sessionId, DictationState.CancelReason.PERMISSION_REVOKED);
            stopServiceGracefully("دسترسی میکروفون قطع شده است");
            return;
        } catch (RuntimeException unavailable) {
            clearSessionTextState();
            capture.cancel();
            stopServiceGracefully("شروع ضبط امکان‌پذیر نیست");
            return;
        }

        if (audioSessionId < 0) {
            clearSessionTextState();
            capture.cancel();
            unregisterSystemListeners();
            abandonAudioFocus();
            state.cancelRecordingSession(sessionId, DictationState.CancelReason.AUDIO_ERROR);
            if (floatingMic != null) {
                floatingMic.showFeedback("میکروفون آماده نشد", FloatingMic.FeedbackTone.ERROR);
            }
            return;
        }

        activeCapture = capture;
        activeDirectTarget = capturedTarget;

        if (floatingMic != null) {
            floatingMic.setPhase(DictationState.Phase.RECORDING);
            floatingMic.updateRecordingTimer(0L, MAX_RECORDING_MS);
            if (activeVoiceTranslate) {
                floatingMic.showFeedback(
                        "ضبط برای ترجمه به " + activeVoiceTranslateTarget.label,
                        FloatingMic.FeedbackTone.INFO);
            }
        }
        updateNotification(DictationState.Phase.RECORDING, directMode);
        mainHandler.removeCallbacks(timerTickRunnable);
        long firstDelayMs = state.nextTimerTickDelayMs(SystemClock.elapsedRealtime());
        mainHandler.postDelayed(timerTickRunnable, Math.max(1L, firstDelayMs));
    }

    private void finishActiveRecording(boolean reachedMaxDuration) {
        if (destroyed || state.getPhase() != DictationState.Phase.RECORDING) {
            return;
        }
        long sessionId = state.getSessionId();
        DictationState.FinishResult finish = state.finishRecording(sessionId, reachedMaxDuration);
        if (!finish.accepted) {
            return;
        }

        mainHandler.removeCallbacks(timerTickRunnable);
        mainHandler.removeCallbacks(amplitudeDispatchRunnable);
        amplitudeDispatchScheduled.set(false);
        abandonAudioFocus();
        unregisterAudioRecordingCallback();

        if (floatingMic != null) {
            floatingMic.setPhase(DictationState.Phase.PROCESSING);
            if (destroyed || state.getPhase() == DictationState.Phase.STOPPED) {
                return;
            }
            if (reachedMaxDuration) {
                floatingMic.showFeedback("حداکثر زمان ضبط (۳ دقیقه)", FloatingMic.FeedbackTone.INFO);
            }
        }
        updateNotification(DictationState.Phase.PROCESSING, finish.directMode);

        AudioCapture capture = activeCapture;
        activeCapture = null;
        if (capture != null) {
            finishingCapture = capture;
            capture.finish();
        } else {
            activeDirectTarget = null;
            clearSessionTextState();
            unregisterSystemListeners();
            state.cancelSession(sessionId, DictationState.CancelReason.AUDIO_ERROR);
            if (floatingMic != null) {
                floatingMic.setPhase(DictationState.Phase.IDLE);
                floatingMic.showFeedback("خطا در ضبط صدا", FloatingMic.FeedbackTone.ERROR);
            }
            updateNotification(DictationState.Phase.IDLE, lastKnownDirectMode);
        }
    }

    private void handleCapturedAudio(PcmBuffer buffer, boolean reachedMaxDuration) {
        long sessionId = buffer.sessionId;
        if (finishingCapture != null && finishingCapture.getSessionId() == sessionId) {
            finishingCapture = null;
        }
        if (activeCapture != null && activeCapture.getSessionId() == sessionId) {
            activeCapture = null;
        }

        if (destroyed) {
            untrackAndWipePending(buffer);
            return;
        }

        // Handle auto-finish when AudioCapture reached the max-duration sample limit first.
        if (reachedMaxDuration && state.isRecordingSession(sessionId)) {
            DictationState.FinishResult finish = state.finishRecording(sessionId, true);
            if (finish.accepted) {
                mainHandler.removeCallbacks(timerTickRunnable);
                mainHandler.removeCallbacks(amplitudeDispatchRunnable);
                amplitudeDispatchScheduled.set(false);
                abandonAudioFocus();
                unregisterAudioRecordingCallback();
                if (floatingMic != null) {
                    floatingMic.setPhase(DictationState.Phase.PROCESSING);
                    if (destroyed || state.getPhase() == DictationState.Phase.STOPPED) {
                        untrackAndWipePending(buffer);
                        return;
                    }
                    floatingMic.showFeedback("حداکثر زمان ضبط (۳ دقیقه)", FloatingMic.FeedbackTone.INFO);
                }
                updateNotification(DictationState.Phase.PROCESSING, finish.directMode);
            }
        }

        if (!state.isProcessingSession(sessionId)) {
            untrackAndWipePending(buffer);
            return;
        }

        if (!hasRecordAudioPermission() || !Settings.canDrawOverlays(this)) {
            untrackAndWipePending(buffer);
            stopIfPermissionsRevoked();
            return;
        }

        if (buffer.count < AudioCapture.MIN_SAMPLES) {
            untrackAndWipePending(buffer);
            activeDirectTarget = null;
            clearSessionTextState();
            unregisterSystemListeners();
            state.cancelSession(sessionId, DictationState.CancelReason.EMPTY_AUDIO);
            if (floatingMic != null) {
                floatingMic.setPhase(DictationState.Phase.IDLE);
                floatingMic.showFeedback("ضبط خیلی کوتاه بود", FloatingMic.FeedbackTone.WARNING);
            }
            updateNotification(DictationState.Phase.IDLE, lastKnownDirectMode);
            return;
        }

        ExecutorService executor = recognizerExecutor;
        if (executor == null || executor.isShutdown()) {
            untrackAndWipePending(buffer);
            activeDirectTarget = null;
            clearSessionTextState();
            unregisterSystemListeners();
            state.cancelSession(sessionId, DictationState.CancelReason.AUDIO_ERROR);
            if (floatingMic != null) {
                floatingMic.setPhase(DictationState.Phase.IDLE);
                floatingMic.showFeedback("خطا در شروع پردازش گفتار", FloatingMic.FeedbackTone.ERROR);
            }
            updateNotification(DictationState.Phase.IDLE, lastKnownDirectMode);
            return;
        }

        final Context appContext = getApplicationContext();
        final SmartTextPrefs.Plan plan = textPlan;
        final boolean voiceTranslate = activeVoiceTranslate;
        final long capturedRevision = activeVoiceTranslateRevision;
        final TranslationLanguage capturedTargetLang =
                activeVoiceTranslateTarget != null ? activeVoiceTranslateTarget : TranslationLanguage.DEFAULT;
        final boolean sessionDirectMode = state.isSessionDirectMode();
        final RecognitionTask task = new RecognitionTask(sessionId);
        pendingRecognitionTask = task;
        try {
            Future<?> future = executor.submit(() -> {
                if (destroyed || !state.isProcessingSession(sessionId) || !buffer.claimForUse()) {
                    untrackAndWipePending(buffer);
                    return;
                }
                String recognizedText = null;
                boolean failed = false;
                try {
                    recognizedText = PersianRecognizer.transcribe(appContext, buffer.pcm, buffer.count);
                } catch (Exception | LinkageError e) {
                    failed = true;
                } finally {
                    buffer.wipeAfterUse();
                    untrackPcmBuffer(buffer);
                }
                if (destroyed || !state.isProcessingSession(sessionId)) {
                    return;
                }
                final boolean finalFailed = failed;
                SmartTextPrefs.Result result = new SmartTextPrefs.Result(recognizedText, false);
                if (!failed && voiceTranslate && recognizedText != null && !recognizedText.trim().isEmpty()) {
                    if (!task.enterPolish()) {
                        return;
                    }
                    try {
                        result = translateCapturedText(
                                appContext,
                                sessionId,
                                sessionDirectMode,
                                capturedRevision,
                                recognizedText);
                    } finally {
                        task.exitPolish();
                    }
                } else if (!failed && !voiceTranslate && plan != null) {
                    if (!task.enterPolish()) {
                        return;
                    }
                    try {
                        SmartTextPrefs.Polisher polisher = plan.normal()
                                ? PolishClient::polishNormal
                                : PolishClient::polish;
                        result = SmartTextPrefs.process(appContext, plan, recognizedText,
                                () -> !destroyed && state.isProcessingSession(sessionId)
                                        && isScreenAvailable() && hasRecordAudioPermission()
                                        && Settings.canDrawOverlays(this) && !WalkiePrefs.isDirect(this),
                                polisher);
                    } catch (RuntimeException unavailable) {
                        result = new SmartTextPrefs.Result(recognizedText, true);
                    } finally {
                        task.exitPolish();
                    }
                }
                if (destroyed || !state.isProcessingSession(sessionId)) {
                    return;
                }
                final SmartTextPrefs.Result output = result;
                mainHandler.post(() -> handleRecognitionResult(
                        sessionId,
                        output.text(),
                        finalFailed,
                        output.fallback(),
                        voiceTranslate,
                        capturedTargetLang));
            });
            task.bind(future);
        } catch (RuntimeException e) {
            if (pendingRecognitionTask == task) {
                pendingRecognitionTask = null;
            }
            untrackAndWipePending(buffer);
            activeDirectTarget = null;
            clearSessionTextState();
            unregisterSystemListeners();
            state.cancelSession(sessionId, DictationState.CancelReason.AUDIO_ERROR);
            if (floatingMic != null) {
                floatingMic.setPhase(DictationState.Phase.IDLE);
                floatingMic.showFeedback("خطا در شروع پردازش گفتار", FloatingMic.FeedbackTone.ERROR);
            }
            updateNotification(DictationState.Phase.IDLE, lastKnownDirectMode);
        }
    }

    SmartTextPrefs.Result translateCapturedText(
            Context appContext,
            long sessionId,
            boolean sessionDirectMode,
            long capturedRevision,
            String recognizedText) {
        if (recognizedText == null || recognizedText.trim().isEmpty()) {
            return new SmartTextPrefs.Result(recognizedText, false);
        }
        if (!BuildConfig.HAS_API) {
            return new SmartTextPrefs.Result(recognizedText, true);
        }
        BooleanSupplier active = () -> !Thread.currentThread().isInterrupted()
                && !destroyed
                && state.isProcessingSession(sessionId)
                && isScreenAvailable()
                && hasRecordAudioPermission()
                && Settings.canDrawOverlays(this)
                && SmartTextPrefs.revision() == capturedRevision
                && isDeliveryModeUnchanged(sessionDirectMode);
        if (!active.getAsBoolean()) {
            return new SmartTextPrefs.Result(recognizedText, true);
        }
        try {
            String translated = VoiceTranslateBridge.translate(appContext, recognizedText, active);
            if (active.getAsBoolean() && translated != null && !translated.trim().isEmpty()) {
                return new SmartTextPrefs.Result(translated.trim(), false);
            }
        } catch (IOException | RuntimeException unavailable) {
            // Fall back safely to the offline Persian transcript without logging audio or text.
        }
        return new SmartTextPrefs.Result(recognizedText, true);
    }

    private boolean isDeliveryModeUnchanged(boolean expectedDirectMode) {
        Boolean current = readDirectModeOrNull();
        return current != null && current == expectedDirectMode;
    }

    private void handleCaptureError(long sessionId) {
        if (finishingCapture != null && finishingCapture.getSessionId() == sessionId) {
            finishingCapture = null;
        }
        if (activeCapture != null && activeCapture.getSessionId() == sessionId) {
            activeCapture = null;
        }
        if (destroyed) {
            return;
        }
        DictationState.CancelResult cancel = state.cancelSession(sessionId, DictationState.CancelReason.AUDIO_ERROR);
        if (!cancel.hadActiveSession) {
            if (state.getPhase() != DictationState.Phase.STOPPED) {
                stopIfPermissionsRevoked();
            }
            return;
        }
        mainHandler.removeCallbacks(timerTickRunnable);
        mainHandler.removeCallbacks(amplitudeDispatchRunnable);
        amplitudeDispatchScheduled.set(false);
        activeDirectTarget = null;
        clearSessionTextState();
        abandonAudioFocus();
        unregisterSystemListeners();

        if (stopIfPermissionsRevoked()) {
            return;
        }
        if (floatingMic != null) {
            floatingMic.setPhase(DictationState.Phase.IDLE);
            if (destroyed || state.getPhase() == DictationState.Phase.STOPPED) {
                return;
            }
            floatingMic.showFeedback("ضبط صدا با خطا متوقف شد", FloatingMic.FeedbackTone.ERROR);
        }
        updateNotification(DictationState.Phase.IDLE, lastKnownDirectMode);
    }

    private void handleRecognitionResult(long sessionId, String rawText, boolean failed) {
        handleRecognitionResult(sessionId, rawText, failed, false, false, TranslationLanguage.DEFAULT);
    }

    private void handleRecognitionResult(long sessionId, String rawText, boolean failed, boolean fallback) {
        handleRecognitionResult(sessionId, rawText, failed, fallback, false, TranslationLanguage.DEFAULT);
    }

    void handleRecognitionResult(
            long sessionId,
            String rawText,
            boolean failed,
            boolean fallback,
            boolean voiceTranslate,
            TranslationLanguage targetLang) {
        if (destroyed) {
            return;
        }
        DictationState.CompletionResult completion = state.completeProcessing(sessionId);
        if (!completion.isAccepted()) {
            // Session was cancelled, interrupted, mode-changed, or stopped while transcribing.
            if (state.getPhase() != DictationState.Phase.STOPPED) {
                stopIfPermissionsRevoked();
            }
            return;
        }

        if (pendingRecognitionTask != null && pendingRecognitionTask.sessionId == sessionId) {
            pendingRecognitionTask = null;
        }
        DirectInputService.Target target = activeDirectTarget;
        activeDirectTarget = null;
        clearSessionTextState();
        unregisterSystemListeners();

        if (stopIfPermissionsRevoked()) {
            return;
        }

        if (floatingMic != null) {
            floatingMic.setPhase(DictationState.Phase.IDLE);
            if (destroyed || state.getPhase() == DictationState.Phase.STOPPED) {
                return;
            }
        }

        if (failed) {
            updateNotification(DictationState.Phase.IDLE, lastKnownDirectMode);
            if (floatingMic != null) {
                floatingMic.showFeedback("خطا در تبدیل گفتار", FloatingMic.FeedbackTone.ERROR);
            }
            return;
        }

        Boolean currentDirectModeObj = readDirectModeOrNull();
        if (currentDirectModeObj == null) {
            // Never fall back to clipboard copy when mode preferences cannot be verified.
            updateNotification(DictationState.Phase.IDLE, lastKnownDirectMode);
            if (floatingMic != null) {
                floatingMic.showFeedback("خطا در خواندن حالت خروجی. متن ذخیره نشد", FloatingMic.FeedbackTone.ERROR);
            }
            return;
        }
        boolean currentDirectMode = currentDirectModeObj;
        lastKnownDirectMode = currentDirectMode;
        updateNotification(DictationState.Phase.IDLE, currentDirectMode);

        // Guard against mode changes that happened without restarting the service.
        if (currentDirectMode != completion.directMode) {
            if (floatingMic != null) {
                floatingMic.showFeedback("حالت خروجی تغییر کرد. دوباره ضبط کنید", FloatingMic.FeedbackTone.WARNING);
            }
            return;
        }

        String finalText = rawText != null ? rawText.trim() : "";
        if (finalText.isEmpty()) {
            if (floatingMic != null) {
                floatingMic.showFeedback("گفتاری تشخیص داده نشد", FloatingMic.FeedbackTone.WARNING);
            }
            return;
        }

        // The result can reach the main queue before ACTION_SCREEN_OFF or service teardown.
        // Check screen availability here, after the last asynchronous boundary.
        if (!isScreenAvailable()) {
            if (floatingMic != null) {
                floatingMic.showFeedback("صفحه قفل شد. متن ارسال نشد",
                        FloatingMic.FeedbackTone.WARNING);
            }
            return;
        }

        TranslationLanguage safeTarget = targetLang != null ? targetLang : TranslationLanguage.DEFAULT;
        if (completion.directMode) {
            boolean committed = false;
            if (target != null) {
                try {
                    committed = DirectInputService.commit(target, finalText);
                } catch (RuntimeException e) {
                    committed = false;
                }
            }
            if (floatingMic != null) {
                if (committed) {
                    if (voiceTranslate) {
                        if (fallback) {
                            floatingMic.showFeedback(
                                    "ترجمه ناموفق؛ متن فارسی وارد شد",
                                    FloatingMic.FeedbackTone.WARNING);
                        } else {
                            floatingMic.showFeedback(
                                    "ترجمه وارد شد",
                                    FloatingMic.FeedbackTone.SUCCESS);
                        }
                    } else {
                        floatingMic.showFeedback("متن به کادر فرستاده شد", FloatingMic.FeedbackTone.SUCCESS);
                    }
                } else {
                    // Direct mode failure: NEVER fall back to clipboard automatically.
                    floatingMic.showFeedback("فرستادن متن ناموفق بود. کادر متن عوض یا بسته شد", FloatingMic.FeedbackTone.ERROR);
                }
            }
        } else {
            boolean copied = copyToClipboardWriteOnly(finalText);
            if (floatingMic != null) {
                if (copied) {
                    if (voiceTranslate) {
                        if (fallback) {
                            floatingMic.showFeedback(
                                    "ترجمه ناموفق؛ متن فارسی کپی شد",
                                    FloatingMic.FeedbackTone.WARNING);
                        } else {
                            floatingMic.showFeedback(
                                    "ترجمه به " + safeTarget.label + " کپی شد",
                                    FloatingMic.FeedbackTone.SUCCESS);
                        }
                    } else if (fallback) {
                        floatingMic.showFeedback("ویرایش انجام نشد. متن آفلاین کپی شد", FloatingMic.FeedbackTone.WARNING);
                    } else {
                        floatingMic.showFeedback("کپی شد. حالا متن را بچسبانید", FloatingMic.FeedbackTone.SUCCESS);
                    }
                } else {
                    floatingMic.showFeedback("خطا در کپی کردن متن", FloatingMic.FeedbackTone.ERROR);
                }
            }
        }
    }

    private void handleModeChanged(boolean newDirectMode) {
        lastKnownDirectMode = newDirectMode;
        DictationState.CancelResult cancel = state.onModeChanged(newDirectMode);
        mainHandler.removeCallbacks(timerTickRunnable);
        mainHandler.removeCallbacks(amplitudeDispatchRunnable);
        amplitudeDispatchScheduled.set(false);
        activeDirectTarget = null;
        clearSessionTextState();
        abandonAudioFocus();
        unregisterSystemListeners();

        cancelActiveCaptures();
        cancelPendingRecognitionAndWipePcm();
        if (floatingMic != null) {
            floatingMic.setPhase(DictationState.Phase.IDLE);
            if (cancel.hadActiveSession) {
                floatingMic.showFeedback("حالت خروجی تغییر کرد و ضبط لغو شد", FloatingMic.FeedbackTone.INFO);
            }
        }
        updateNotification(DictationState.Phase.IDLE, newDirectMode);
    }

    private void cancelRecordingSessionOnMain(long expectedSessionId, String feedbackMessage) {
        Runnable action = () -> {
            if (destroyed) {
                return;
            }
            DictationState.CancelResult cancel = state.cancelRecordingSession(
                    expectedSessionId,
                    DictationState.CancelReason.INTERRUPTION);
            if (!cancel.hadActiveSession) {
                return;
            }
            cleanupAfterCancellation(cancel, feedbackMessage, FloatingMic.FeedbackTone.WARNING);
        };
        if (Looper.myLooper() == Looper.getMainLooper()) {
            action.run();
        } else {
            mainHandler.post(action);
        }
    }

    private void cancelActiveSession(
            DictationState.CancelReason reason,
            String feedbackMessage,
            FloatingMic.FeedbackTone tone) {
        if (destroyed) {
            return;
        }
        DictationState.CancelResult cancel = state.cancel(reason);
        cleanupAfterCancellation(cancel, feedbackMessage, tone);
    }

    private void cleanupAfterCancellation(
            DictationState.CancelResult cancel,
            String feedbackMessage,
            FloatingMic.FeedbackTone tone) {
        mainHandler.removeCallbacks(timerTickRunnable);
        mainHandler.removeCallbacks(amplitudeDispatchRunnable);
        amplitudeDispatchScheduled.set(false);
        activeDirectTarget = null;
        clearSessionTextState();
        abandonAudioFocus();
        unregisterSystemListeners();

        cancelActiveCaptures();
        cancelPendingRecognitionAndWipePcm();

        if (!cancel.hadActiveSession) {
            return;
        }

        if (floatingMic != null && state.getPhase() != DictationState.Phase.STOPPED) {
            floatingMic.setPhase(DictationState.Phase.IDLE);
            if (feedbackMessage != null) {
                floatingMic.showFeedback(feedbackMessage, tone);
            }
        }
        if (foregroundStarted && !destroyed) {
            updateNotification(DictationState.Phase.IDLE, lastKnownDirectMode);
        }
    }

    private void stopServiceGracefully(String toastMessage) {
        boolean alreadyStopped = state.getPhase() == DictationState.Phase.STOPPED;
        running = false;
        state.stopService();
        dismissEditing();
        activeDirectTarget = null;
        clearSessionTextState();
        amplitudeDispatchScheduled.set(false);
        mainHandler.removeCallbacksAndMessages(null);

        cancelActiveCaptures();
        cancelPendingRecognitionAndWipePcm();
        abandonAudioFocus();
        unregisterSystemListeners();

        if (recognizerExecutor != null) {
            recognizerExecutor.shutdown();
            recognizerExecutor = null;
        }
        wipePendingPcmBuffers();

        if (floatingMic != null) {
            floatingMic.detach();
            floatingMic = null;
        }
        if (!alreadyStopped && toastMessage != null) {
            showToast(toastMessage);
        }
        if (foregroundStarted) {
            stopForeground(STOP_FOREGROUND_REMOVE);
            foregroundStarted = false;
            lastNotifiedPhase = null;
        }
        stopSelf();
    }

    private boolean stopIfPermissionsRevoked() {
        if (!hasRecordAudioPermission()) {
            stopServiceGracefully("دسترسی میکروفون قطع شده است");
            return true;
        }
        if (!Settings.canDrawOverlays(this)) {
            stopServiceGracefully("دسترسی نمایش روی برنامه‌ها قطع شده است");
            return true;
        }
        return false;
    }

    private void cancelActiveCaptures() {
        AudioCapture capture = activeCapture;
        activeCapture = null;
        if (capture != null) {
            capture.cancel();
        }
        AudioCapture finishing = finishingCapture;
        finishingCapture = null;
        if (finishing != null && finishing != capture) {
            finishing.cancel();
        }
    }

    private void cancelPendingRecognitionAndWipePcm() {
        RecognitionTask task = pendingRecognitionTask;
        pendingRecognitionTask = null;
        if (task != null) {
            task.cancel();
        }
        wipePendingPcmBuffers();
    }

    private PcmBuffer trackPcmBuffer(PcmBuffer buffer) {
        synchronized (pendingPcmBuffers) {
            pendingPcmBuffers.add(buffer);
        }
        return buffer;
    }

    private void untrackPcmBuffer(PcmBuffer buffer) {
        synchronized (pendingPcmBuffers) {
            pendingPcmBuffers.remove(buffer);
        }
    }

    private void untrackAndWipePending(PcmBuffer buffer) {
        buffer.wipeIfPending();
        untrackPcmBuffer(buffer);
    }

    private void wipePendingPcmBuffers() {
        synchronized (pendingPcmBuffers) {
            Iterator<PcmBuffer> it = pendingPcmBuffers.iterator();
            while (it.hasNext()) {
                if (it.next().wipeIfPending()) {
                    it.remove();
                }
            }
        }
    }

    /**
     * Write-only clipboard copy. Marks the clip with {@link ClipDescription#EXTRA_IS_SENSITIVE}
     * only when {@link WalkiePrefs#isClipboardPreviewHidden(Context)} is enabled; otherwise omits
     * clip extras so keyboard/system clipboard previews remain readable. Fails closed if the
     * preference cannot be read, and never reads or inspects existing clipboard contents.
     */
    private boolean copyToClipboardWriteOnly(String text) {
        if (clipboardManager == null) {
            return false;
        }
        try {
            ClipData clip = ClipData.newPlainText("Walkie", text);
            if (WalkiePrefs.isClipboardPreviewHidden(this)) {
                PersistableBundle extras = new PersistableBundle();
                extras.putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true);
                clip.getDescription().setExtras(extras);
            }
            clipboardManager.setPrimaryClip(clip);
            return true;
        } catch (RuntimeException e) {
            return false;
        }
    }

    /**
     * Reads delivery mode from {@link WalkiePrefs} without silently falling back to clipboard copy
     * if preferences throw.
     */
    private Boolean readDirectModeOrNull() {
        try {
            return WalkiePrefs.isDirect(this);
        } catch (RuntimeException e) {
            return null;
        }
    }

    private boolean hasRecordAudioPermission() {
        return checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED;
    }

    private boolean requestAudioFocus(final long sessionId) {
        if (audioManager == null) {
            return true;
        }
        AudioAttributes attrs = new AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_ASSISTANCE_ACCESSIBILITY)
                .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                .build();
        AudioManager.OnAudioFocusChangeListener listener = focusChange -> {
            if (focusChange == AudioManager.AUDIOFOCUS_LOSS
                    || focusChange == AudioManager.AUDIOFOCUS_LOSS_TRANSIENT) {
                cancelRecordingSessionOnMain(sessionId, "ضبط به‌دلیل وقفه صوتی متوقف شد");
            }
        };
        AudioFocusRequest request = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_EXCLUSIVE)
                .setAudioAttributes(attrs)
                .setOnAudioFocusChangeListener(listener, mainHandler)
                .build();
        int res = audioManager.requestAudioFocus(request);
        if (res == AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
            audioFocusRequest = request;
            hasAudioFocus = true;
            return true;
        }
        return false;
    }

    private void abandonAudioFocus() {
        if (hasAudioFocus && audioManager != null && audioFocusRequest != null) {
            try {
                audioManager.abandonAudioFocusRequest(audioFocusRequest);
            } catch (RuntimeException ignored) {
                // Ignore audio manager teardown issues.
            }
        }
        hasAudioFocus = false;
        audioFocusRequest = null;
    }

    /**
     * Audio callbacks are only needed while recording. API editions also observe screen-off
     * while idle so a pending selection or preview never outlives the unlocked screen.
     */
    private void registerRecordingListeners() {
        if (!audioRecordingCallbackRegistered && audioManager != null) {
            audioManager.registerAudioRecordingCallback(audioRecordingCallback, mainHandler);
            audioRecordingCallbackRegistered = true;
        }
        registerScreenOffReceiver();
    }

    private void registerScreenOffReceiver() {
        if (!screenOffReceiverRegistered) {
            IntentFilter filter = new IntentFilter(Intent.ACTION_SCREEN_OFF);
            registerReceiver(screenOffReceiver, filter, Context.RECEIVER_NOT_EXPORTED);
            screenOffReceiverRegistered = true;
        }
    }

    private void unregisterAudioRecordingCallback() {
        if (audioRecordingCallbackRegistered && audioManager != null) {
            try {
                audioManager.unregisterAudioRecordingCallback(audioRecordingCallback);
            } catch (RuntimeException ignored) {
                // Already unregistered.
            }
            audioRecordingCallbackRegistered = false;
        }
    }

    private void unregisterSystemListeners() {
        unregisterAudioRecordingCallback();
        if (screenOffReceiverRegistered && (!BuildConfig.HAS_API || destroyed
                || state.getPhase() == DictationState.Phase.STOPPED)) {
            try {
                unregisterReceiver(screenOffReceiver);
            } catch (IllegalArgumentException ignored) {
                // Already unregistered.
            }
            screenOffReceiverRegistered = false;
        }
    }

    private void ensureNotificationChannel() {
        if (notificationManager == null) {
            return;
        }
        NotificationChannel channel = new NotificationChannel(
                CHANNEL_ID,
                "تایپ صوتی واکی",
                NotificationManager.IMPORTANCE_LOW);
        channel.setDescription("وضعیت میکروفون شناور و ضبط صوتی واکی");
        channel.setShowBadge(false);
        channel.setSound(null, null);
        channel.enableVibration(false);
        notificationManager.createNotificationChannel(channel);
    }

    private void updateNotification(DictationState.Phase phase, boolean directMode) {
        if (!foregroundStarted || destroyed || notificationManager == null) {
            return;
        }
        if (phase == lastNotifiedPhase && directMode == lastNotifiedDirectMode) {
            return;
        }
        try {
            notificationManager.notify(NOTIFICATION_ID, buildNotification(phase, directMode));
            lastNotifiedPhase = phase;
            lastNotifiedDirectMode = directMode;
        } catch (RuntimeException ignored) {
            // Notifications may be disabled by user; overlay remains stoppable independently.
        }
    }

    private Notification buildNotification(DictationState.Phase phase, boolean directMode) {
        String modeLabel = directMode ? "حالت تایپ مستقیم" : "حالت کپی خودکار";
        if (BuildConfig.HAS_API && activeVoiceTranslate
                && (phase == DictationState.Phase.RECORDING || phase == DictationState.Phase.PROCESSING)) {
            TranslationLanguage target = activeVoiceTranslateTarget != null
                    ? activeVoiceTranslateTarget : TranslationLanguage.DEFAULT;
            modeLabel = "گفتار و ترجمه به " + target.label;
        } else if (BuildConfig.HAS_API && textPlan != null && textPlan.online()
                && (phase == DictationState.Phase.RECORDING || phase == DictationState.Phase.PROCESSING)
                && SmartTextPrefs.enabled(this)) {
            modeLabel = "ویرایش آنلاین متن با API";
        }
        String title;
        String body;
        switch (phase) {
            case RECORDING:
                title = "واکی در حال ضبط صدا…";
                body = "برای پایان روی دکمه قرمز بزنید • " + modeLabel;
                break;
            case PROCESSING:
                title = "در حال تبدیل گفتار…";
                body = modeLabel;
                break;
            case IDLE:
            case STOPPED:
            default:
                title = "میکروفون شناور واکی فعال است";
                body = "برای باز کردن منو روی میکروفون بزنید • " + modeLabel;
                break;
        }

        Intent stopIntent = new Intent(this, DictationService.class).setAction(ACTION_STOP);
        PendingIntent stopPi = PendingIntent.getService(
                this,
                REQ_STOP,
                stopIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);

        Notification.Builder builder = new Notification.Builder(this, CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_walkie_mic)
                .setContentTitle(title)
                .setContentText(body)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setCategory(Notification.CATEGORY_SERVICE)
                .setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
                .addAction(new Notification.Action.Builder(null, "توقف", stopPi).build());

        if (phase == DictationState.Phase.RECORDING || phase == DictationState.Phase.PROCESSING) {
            Intent cancelIntent = new Intent(this, DictationService.class).setAction(ACTION_CANCEL);
            PendingIntent cancelPi = PendingIntent.getService(
                    this,
                    REQ_CANCEL,
                    cancelIntent,
                    PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
            builder.addAction(new Notification.Action.Builder(null, "لغو", cancelPi).build());
        }

        return builder.build();
    }

    private void showToast(String message) {
        if (message == null || message.isEmpty()) {
            return;
        }
        Runnable show = () -> {
            try {
                Toast.makeText(getApplicationContext(), message, Toast.LENGTH_SHORT).show();
            } catch (RuntimeException ignored) {
                // Best-effort notice when service is tearing down.
            }
        };
        if (Looper.myLooper() == Looper.getMainLooper()) {
            show.run();
        } else {
            mainHandler.post(show);
        }
    }

    private static void zeroPcm(short[] pcm) {
        if (pcm != null) {
            Arrays.fill(pcm, (short) 0);
        }
    }
}
