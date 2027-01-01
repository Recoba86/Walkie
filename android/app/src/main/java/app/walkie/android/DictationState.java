package app.walkie.android;

/**
 * Thread-safe state machine for {@link DictationService}.
 *
 * <p>Tracks lifecycle phases, monotonic session generations, mode snapshots, and bounded
 * recording duration so stale callbacks from cancelled, interrupted, mode-changed, or stopped
 * sessions are always discarded. Pure Java with no Android framework dependencies.
 */
public final class DictationState {

    public static final long DEFAULT_MAX_DURATION_MS = 180_000L;
    public static final long MIN_MAX_DURATION_MS = 5_000L;
    public static final long MAX_ALLOWED_DURATION_MS = 300_000L;

    public enum Phase {
        IDLE,
        RECORDING,
        PROCESSING,
        STOPPED
    }

    public enum StartStatus {
        STARTED,
        BLOCKED_MISSING_DIRECT_TARGET,
        REJECTED_BUSY,
        REJECTED_STOPPED
    }

    public enum CancelReason {
        USER_CANCEL,
        INTERRUPTION,
        AUDIO_ERROR,
        PERMISSION_REVOKED,
        MODE_CHANGED,
        SERVICE_STOPPED,
        EMPTY_AUDIO
    }

    public enum CompletionStatus {
        ACCEPTED,
        IGNORED_STALE
    }

    public static final class StartResult {
        public final StartStatus status;
        public final long sessionId;
        public final boolean directMode;

        StartResult(StartStatus status, long sessionId, boolean directMode) {
            this.status = status;
            this.sessionId = sessionId;
            this.directMode = directMode;
        }

        public boolean isStarted() {
            return status == StartStatus.STARTED;
        }
    }

    public static final class FinishResult {
        public final boolean accepted;
        public final long sessionId;
        public final boolean directMode;
        public final boolean reachedMaxDuration;

        FinishResult(boolean accepted, long sessionId, boolean directMode, boolean reachedMaxDuration) {
            this.accepted = accepted;
            this.sessionId = sessionId;
            this.directMode = directMode;
            this.reachedMaxDuration = reachedMaxDuration;
        }
    }

    public static final class CompletionResult {
        public final CompletionStatus status;
        public final boolean directMode;

        CompletionResult(CompletionStatus status, boolean directMode) {
            this.status = status;
            this.directMode = directMode;
        }

        public boolean isAccepted() {
            return status == CompletionStatus.ACCEPTED;
        }
    }

    public static final class CancelResult {
        public final boolean hadActiveSession;
        public final Phase previousPhase;
        public final Phase newPhase;
        public final long newSessionId;
        public final CancelReason reason;

        CancelResult(
                boolean hadActiveSession,
                Phase previousPhase,
                Phase newPhase,
                long newSessionId,
                CancelReason reason) {
            this.hadActiveSession = hadActiveSession;
            this.previousPhase = previousPhase;
            this.newPhase = newPhase;
            this.newSessionId = newSessionId;
            this.reason = reason;
        }
    }

    private final long maxDurationMs;

    private Phase phase = Phase.IDLE;
    private long sessionId = 0L;
    private boolean directMode = false;
    private long recordingStartedAtMs = 0L;

    public DictationState() {
        this(DEFAULT_MAX_DURATION_MS);
    }

    public DictationState(long maxDurationMs) {
        if (maxDurationMs < MIN_MAX_DURATION_MS || maxDurationMs > MAX_ALLOWED_DURATION_MS) {
            throw new IllegalArgumentException(
                    "maxDurationMs must be between " + MIN_MAX_DURATION_MS + " and " + MAX_ALLOWED_DURATION_MS);
        }
        this.maxDurationMs = maxDurationMs;
    }

    public long getMaxDurationMs() {
        return maxDurationMs;
    }

    public synchronized Phase getPhase() {
        return phase;
    }

    public synchronized long getSessionId() {
        return sessionId;
    }

    public synchronized boolean isSessionDirectMode() {
        return directMode;
    }

    public synchronized boolean isActive() {
        return phase == Phase.RECORDING || phase == Phase.PROCESSING;
    }

    public synchronized boolean isRecordingSession(long expectedSessionId) {
        return phase == Phase.RECORDING && sessionId == expectedSessionId;
    }

    public synchronized boolean isProcessingSession(long expectedSessionId) {
        return phase == Phase.PROCESSING && sessionId == expectedSessionId;
    }

    /**
     * Attempts to begin a new recording session.
     *
     * <p>In direct mode, starting is strictly blocked if {@code hasDirectTarget} is {@code false}.
     */
    public synchronized StartResult startRecording(
            boolean directMode,
            boolean hasDirectTarget,
            long nowMs) {
        if (phase == Phase.STOPPED) {
            return new StartResult(StartStatus.REJECTED_STOPPED, sessionId, this.directMode);
        }
        if (phase != Phase.IDLE) {
            return new StartResult(StartStatus.REJECTED_BUSY, sessionId, this.directMode);
        }
        if (directMode && !hasDirectTarget) {
            return new StartResult(StartStatus.BLOCKED_MISSING_DIRECT_TARGET, sessionId, true);
        }
        sessionId++;
        this.phase = Phase.RECORDING;
        this.directMode = directMode;
        this.recordingStartedAtMs = nowMs;
        return new StartResult(StartStatus.STARTED, sessionId, directMode);
    }

    /**
     * Transitions an active recording session into {@link Phase#PROCESSING}.
     */
    public synchronized FinishResult finishRecording(
            long expectedSessionId,
            boolean reachedMaxDuration) {
        if (phase != Phase.RECORDING || sessionId != expectedSessionId) {
            return new FinishResult(false, sessionId, directMode, false);
        }
        phase = Phase.PROCESSING;
        recordingStartedAtMs = 0L;
        return new FinishResult(true, sessionId, directMode, reachedMaxDuration);
    }

    /**
     * Validates and consumes the completion of background recognition for {@code expectedSessionId}.
     *
     * <p>Returns {@link CompletionStatus#IGNORED_STALE} if the session was cancelled, interrupted,
     * mode-changed, or stopped before completion.
     */
    public synchronized CompletionResult completeProcessing(long expectedSessionId) {
        if (phase != Phase.PROCESSING || sessionId != expectedSessionId) {
            return new CompletionResult(CompletionStatus.IGNORED_STALE, false);
        }
        boolean sessionDirect = directMode;
        phase = Phase.IDLE;
        recordingStartedAtMs = 0L;
        // Advance generation so duplicate delivery for the same sessionId is impossible.
        sessionId++;
        return new CompletionResult(CompletionStatus.ACCEPTED, sessionDirect);
    }

    /**
     * Cancels any active session (recording or processing) and invalidates all pending callbacks.
     */
    public synchronized CancelResult cancel(CancelReason reason) {
        CancelReason effectiveReason = reason != null ? reason : CancelReason.USER_CANCEL;
        Phase prev = phase;
        if (prev == Phase.STOPPED) {
            return new CancelResult(false, Phase.STOPPED, Phase.STOPPED, sessionId, effectiveReason);
        }
        boolean hadActive = prev == Phase.RECORDING || prev == Phase.PROCESSING;
        sessionId++;
        recordingStartedAtMs = 0L;
        phase = (effectiveReason == CancelReason.SERVICE_STOPPED) ? Phase.STOPPED : Phase.IDLE;
        return new CancelResult(hadActive, prev, phase, sessionId, effectiveReason);
    }

    /**
     * Cancels only if {@code expectedSessionId} is still the active session.
     */
    public synchronized CancelResult cancelSession(long expectedSessionId, CancelReason reason) {
        CancelReason effectiveReason = reason != null ? reason : CancelReason.USER_CANCEL;
        if (!isActive() || sessionId != expectedSessionId) {
            return new CancelResult(false, phase, phase, sessionId, effectiveReason);
        }
        return cancel(effectiveReason);
    }

    /**
     * Cancels only if {@code expectedSessionId} is still actively recording.
     *
     * <p>Prevents late recording-only callbacks (audio focus loss, system mic silencing) from
     * cancelling a session that already advanced to {@link Phase#PROCESSING} or a later session.
     */
    synchronized CancelResult cancelRecordingSession(long expectedSessionId, CancelReason reason) {
        CancelReason effectiveReason = reason != null ? reason : CancelReason.USER_CANCEL;
        if (phase != Phase.RECORDING || sessionId != expectedSessionId) {
            return new CancelResult(false, phase, phase, sessionId, effectiveReason);
        }
        return cancel(effectiveReason);
    }

    /**
     * Handles an input-mode change by invalidating any in-flight recording or processing session.
     */
    public synchronized CancelResult onModeChanged(boolean newDirectMode) {
        if (phase == Phase.STOPPED) {
            return new CancelResult(false, Phase.STOPPED, Phase.STOPPED, sessionId, CancelReason.MODE_CHANGED);
        }
        Phase prev = phase;
        boolean hadActive = prev == Phase.RECORDING || prev == Phase.PROCESSING;
        this.directMode = newDirectMode;
        this.recordingStartedAtMs = 0L;
        this.sessionId++;
        this.phase = Phase.IDLE;
        return new CancelResult(hadActive, prev, Phase.IDLE, sessionId, CancelReason.MODE_CHANGED);
    }

    /**
     * Permanently stops this state machine instance; no further transitions or callbacks succeed.
     */
    public synchronized CancelResult stopService() {
        return cancel(CancelReason.SERVICE_STOPPED);
    }

    public synchronized long elapsedRecordingMs(long nowMs) {
        if (phase != Phase.RECORDING) {
            return 0L;
        }
        return Math.max(0L, nowMs - recordingStartedAtMs);
    }

    public synchronized long remainingRecordingMs(long nowMs) {
        if (phase != Phase.RECORDING) {
            return maxDurationMs;
        }
        return Math.max(0L, maxDurationMs - elapsedRecordingMs(nowMs));
    }

    public synchronized boolean isMaxDurationReached(long nowMs) {
        return phase == Phase.RECORDING && elapsedRecordingMs(nowMs) >= maxDurationMs;
    }

    /**
     * Returns the delay in milliseconds until the next whole-second display boundary or until
     * {@link #getMaxDurationMs()} is reached, or {@code 0L} when not recording or already capped.
     */
    synchronized long nextTimerTickDelayMs(long nowMs) {
        if (phase != Phase.RECORDING) {
            return 0L;
        }
        long elapsed = elapsedRecordingMs(nowMs);
        long remaining = maxDurationMs - elapsed;
        if (remaining <= 0L) {
            return 0L;
        }
        long msUntilNextSecond = 1_000L - (elapsed % 1_000L);
        return Math.min(remaining, msUntilNextSecond);
    }
}
