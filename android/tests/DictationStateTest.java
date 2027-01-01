package app.walkie.android;

/**
 * Pure Java 17 unit tests for {@link DictationState} (no external test framework required).
 */
public final class DictationStateTest {

    private static int passed = 0;

    public static void main(String[] args) {
        testClipboardHappyPath();
        testDirectModeBlocksWhenTargetMissing();
        testDirectModeHappyPath();
        testCancelDuringRecordingInvalidatesSession();
        testCancelDuringProcessingDiscardsLateCallback();
        testModeChangeInvalidatesInFlightProcessing();
        testStopServicePreventsFutureStartsAndCallbacks();
        testDuplicateCompletionIsRejected();
        testMaxDurationTracking();
        testCancelSessionIgnoresStaleSessionId();
        testCancelSessionNoOpWhenIdle();
        testCancelRecordingSessionIgnoresStaleAndProcessingSessions();
        testScreenOffInterruptionDuringProcessingDiscardsDelayedResult();
        testNextTimerTickDelayCompensation();
        testInvalidDurationBoundsRejected();
        System.out.println("DictationStateTest: " + passed + " tests passed.");
    }

    private static void testClipboardHappyPath() {
        DictationState state = new DictationState();
        assertEqual(DictationState.Phase.IDLE, state.getPhase(), "initial phase");

        DictationState.StartResult start = state.startRecording(false, false, 1_000L);
        assertTrue(start.isStarted(), "clipboard mode starts without direct target");
        assertTrue(!start.directMode, "clipboard directMode flag");
        assertEqual(DictationState.Phase.RECORDING, state.getPhase(), "recording phase");

        DictationState.StartResult doubleStart = state.startRecording(false, false, 1_500L);
        assertEqual(DictationState.StartStatus.REJECTED_BUSY, doubleStart.status, "busy rejects second start");

        DictationState.FinishResult finish = state.finishRecording(start.sessionId, false);
        assertTrue(finish.accepted, "finish accepted");
        assertEqual(DictationState.Phase.PROCESSING, state.getPhase(), "processing phase");

        DictationState.CompletionResult completion = state.completeProcessing(start.sessionId);
        assertTrue(completion.isAccepted(), "completion accepted");
        assertTrue(!completion.directMode, "completion directMode");
        assertEqual(DictationState.Phase.IDLE, state.getPhase(), "returned to idle");
        passed++;
    }

    private static void testDirectModeBlocksWhenTargetMissing() {
        DictationState state = new DictationState();
        DictationState.StartResult start = state.startRecording(true, false, 2_000L);
        assertEqual(
                DictationState.StartStatus.BLOCKED_MISSING_DIRECT_TARGET,
                start.status,
                "direct mode must block when target is null");
        assertEqual(DictationState.Phase.IDLE, state.getPhase(), "remains idle when blocked");
        assertTrue(!state.isActive(), "not active when blocked");
        passed++;
    }

    private static void testDirectModeHappyPath() {
        DictationState state = new DictationState();
        DictationState.StartResult start = state.startRecording(true, true, 5_000L);
        assertTrue(start.isStarted(), "direct mode starts when target exists");
        assertTrue(start.directMode, "direct mode captured");

        DictationState.FinishResult finish = state.finishRecording(start.sessionId, false);
        assertTrue(finish.accepted, "direct finish accepted");
        assertTrue(finish.directMode, "direct finish preserves mode");

        DictationState.CompletionResult done = state.completeProcessing(start.sessionId);
        assertTrue(done.isAccepted(), "direct completion accepted");
        assertTrue(done.directMode, "direct completion preserves mode");
        assertEqual(DictationState.Phase.IDLE, state.getPhase(), "back to idle");
        passed++;
    }

    private static void testCancelDuringRecordingInvalidatesSession() {
        DictationState state = new DictationState();
        DictationState.StartResult start = state.startRecording(false, false, 10_000L);

        DictationState.CancelResult cancel = state.cancel(DictationState.CancelReason.USER_CANCEL);
        assertTrue(cancel.hadActiveSession, "cancel had active recording");
        assertEqual(DictationState.Phase.IDLE, state.getPhase(), "cancel returns idle");

        DictationState.FinishResult lateFinish = state.finishRecording(start.sessionId, false);
        assertTrue(!lateFinish.accepted, "late finish rejected after cancel");
        passed++;
    }

    private static void testCancelDuringProcessingDiscardsLateCallback() {
        DictationState state = new DictationState();
        DictationState.StartResult start = state.startRecording(true, true, 10_000L);
        state.finishRecording(start.sessionId, false);

        DictationState.CancelResult cancel = state.cancel(DictationState.CancelReason.USER_CANCEL);
        assertTrue(cancel.hadActiveSession, "cancel had active processing");
        assertEqual(DictationState.Phase.IDLE, state.getPhase(), "idle after cancel");

        DictationState.CompletionResult stale = state.completeProcessing(start.sessionId);
        assertEqual(DictationState.CompletionStatus.IGNORED_STALE, stale.status, "late callback ignored");
        passed++;
    }

    private static void testModeChangeInvalidatesInFlightProcessing() {
        DictationState state = new DictationState();
        DictationState.StartResult start = state.startRecording(true, true, 10_000L);
        state.finishRecording(start.sessionId, false);

        DictationState.CancelResult changed = state.onModeChanged(false);
        assertTrue(changed.hadActiveSession, "mode change cancels in-flight session");
        assertEqual(DictationState.Phase.IDLE, state.getPhase(), "idle after mode change");

        DictationState.CompletionResult stale = state.completeProcessing(start.sessionId);
        assertEqual(
                DictationState.CompletionStatus.IGNORED_STALE,
                stale.status,
                "callback after mode change is discarded");
        passed++;
    }

    private static void testStopServicePreventsFutureStartsAndCallbacks() {
        DictationState state = new DictationState();
        DictationState.StartResult start = state.startRecording(false, false, 10_000L);
        state.finishRecording(start.sessionId, false);

        DictationState.CancelResult stop = state.stopService();
        assertTrue(stop.hadActiveSession, "stop cancelled active processing");
        assertEqual(DictationState.Phase.STOPPED, state.getPhase(), "stopped phase");

        DictationState.CompletionResult stale = state.completeProcessing(start.sessionId);
        assertEqual(DictationState.CompletionStatus.IGNORED_STALE, stale.status, "stopped ignores callback");

        DictationState.StartResult afterStop = state.startRecording(false, false, 20_000L);
        assertEqual(DictationState.StartStatus.REJECTED_STOPPED, afterStop.status, "stopped rejects new start");
        passed++;
    }

    private static void testDuplicateCompletionIsRejected() {
        DictationState state = new DictationState();
        DictationState.StartResult start = state.startRecording(false, false, 1_000L);
        state.finishRecording(start.sessionId, false);

        DictationState.CompletionResult first = state.completeProcessing(start.sessionId);
        assertTrue(first.isAccepted(), "first completion accepted");

        DictationState.CompletionResult second = state.completeProcessing(start.sessionId);
        assertEqual(DictationState.CompletionStatus.IGNORED_STALE, second.status, "duplicate completion ignored");
        passed++;
    }

    private static void testMaxDurationTracking() {
        DictationState state = new DictationState();
        assertEqual(180_000L, DictationState.DEFAULT_MAX_DURATION_MS, "default max duration is 3 minutes");
        assertEqual(180_000L, state.getMaxDurationMs(), "default state uses 3 minute cap");
        state.startRecording(false, false, 100_000L);

        assertEqual(10_000L, state.elapsedRecordingMs(110_000L), "elapsed 10s");
        assertEqual(170_000L, state.remainingRecordingMs(110_000L), "remaining 170s");
        assertTrue(!state.isMaxDurationReached(279_999L), "not yet reached at 179.999s");
        assertTrue(state.isMaxDurationReached(280_000L), "reached at 180s");
        assertEqual(0L, state.remainingRecordingMs(285_000L), "remaining clamped to 0");
        passed++;
    }

    private static void testCancelSessionIgnoresStaleSessionId() {
        DictationState state = new DictationState();
        DictationState.StartResult first = state.startRecording(false, false, 1_000L);
        state.cancel(DictationState.CancelReason.USER_CANCEL);

        DictationState.StartResult second = state.startRecording(false, false, 2_000L);
        DictationState.CancelResult staleCancel =
                state.cancelSession(first.sessionId, DictationState.CancelReason.AUDIO_ERROR);

        assertTrue(!staleCancel.hadActiveSession, "stale session cancel does nothing");
        assertEqual(DictationState.Phase.RECORDING, state.getPhase(), "new session still recording");
        assertEqual(second.sessionId, state.getSessionId(), "new session id preserved");
        passed++;
    }

    private static void testCancelSessionNoOpWhenIdle() {
        DictationState state = new DictationState();
        long initialId = state.getSessionId();

        DictationState.CancelResult idleCancel =
                state.cancelSession(initialId, DictationState.CancelReason.AUDIO_ERROR);
        assertTrue(!idleCancel.hadActiveSession, "idle cancelSession reports no active session");
        assertEqual(DictationState.Phase.IDLE, state.getPhase(), "idle phase unchanged");
        assertEqual(initialId, state.getSessionId(), "idle sessionId unchanged");

        DictationState.CancelResult idleStop =
                state.cancelSession(initialId, DictationState.CancelReason.SERVICE_STOPPED);
        assertTrue(!idleStop.hadActiveSession, "idle cancelSession does not stop service");
        assertEqual(DictationState.Phase.IDLE, state.getPhase(), "still idle after idle cancelSession");
        passed++;
    }

    private static void testCancelRecordingSessionIgnoresStaleAndProcessingSessions() {
        DictationState state = new DictationState();
        DictationState.StartResult first = state.startRecording(false, false, 1_000L);

        // Transition session 1 to PROCESSING: a late recording-only callback (audio focus loss /
        // mic silenced) for session 1 must NOT cancel PROCESSING.
        DictationState.FinishResult finish = state.finishRecording(first.sessionId, false);
        assertTrue(finish.accepted, "session 1 moved to processing");

        DictationState.CancelResult lateRecordingCallback =
                state.cancelRecordingSession(first.sessionId, DictationState.CancelReason.INTERRUPTION);
        assertTrue(!lateRecordingCallback.hadActiveSession, "late recording callback ignored during processing");
        assertEqual(DictationState.Phase.PROCESSING, state.getPhase(), "still processing");
        assertEqual(first.sessionId, state.getSessionId(), "processing sessionId preserved");

        // Complete session 1 and start session 2.
        DictationState.CompletionResult done = state.completeProcessing(first.sessionId);
        assertTrue(done.isAccepted(), "session 1 completed");

        DictationState.StartResult second = state.startRecording(false, false, 5_000L);
        assertTrue(second.isStarted(), "session 2 started");

        // Stale recording callback from session 1 must NOT cancel session 2.
        DictationState.CancelResult staleFromFirst =
                state.cancelRecordingSession(first.sessionId, DictationState.CancelReason.INTERRUPTION);
        assertTrue(!staleFromFirst.hadActiveSession, "stale session 1 callback ignored");
        assertEqual(DictationState.Phase.RECORDING, state.getPhase(), "session 2 still recording");
        assertEqual(second.sessionId, state.getSessionId(), "session 2 id preserved");

        // Matching recording callback for session 2 DOES cancel session 2.
        DictationState.CancelResult matchingSecond =
                state.cancelRecordingSession(second.sessionId, DictationState.CancelReason.INTERRUPTION);
        assertTrue(matchingSecond.hadActiveSession, "matching recording callback cancels session 2");
        assertEqual(DictationState.Phase.IDLE, state.getPhase(), "session 2 returned to idle");
        passed++;
    }

    private static void testScreenOffInterruptionDuringProcessingDiscardsDelayedResult() {
        DictationState state = new DictationState();
        DictationState.StartResult start = state.startRecording(false, false, 10_000L);
        DictationState.FinishResult finish = state.finishRecording(start.sessionId, false);
        assertTrue(finish.accepted, "entered processing");

        // Screen locks during PROCESSING: interruption cancels session immediately.
        DictationState.CancelResult cancel = state.cancel(DictationState.CancelReason.INTERRUPTION);
        assertTrue(cancel.hadActiveSession, "screen-off cancels active processing");
        assertEqual(DictationState.Phase.PROCESSING, cancel.previousPhase, "previous phase was processing");
        assertEqual(DictationState.Phase.IDLE, state.getPhase(), "returned to idle after screen-off");

        // Delayed ASR completion must be discarded so nothing writes to clipboard after lock.
        DictationState.CompletionResult delayed = state.completeProcessing(start.sessionId);
        assertEqual(
                DictationState.CompletionStatus.IGNORED_STALE,
                delayed.status,
                "delayed completion after screen-off is discarded");
        passed++;
    }

    private static void testNextTimerTickDelayCompensation() {
        DictationState state = new DictationState();
        assertEqual(0L, state.nextTimerTickDelayMs(10_000L), "idle delay is 0");

        DictationState.StartResult start = state.startRecording(false, false, 100_000L);
        assertEqual(1_000L, state.nextTimerTickDelayMs(100_000L), "start aligns to 1s");
        assertEqual(997L, state.nextTimerTickDelayMs(101_003L), "compensates 3ms drift");
        assertEqual(500L, state.nextTimerTickDelayMs(279_500L), "clamps to remaining 500ms");
        assertEqual(0L, state.nextTimerTickDelayMs(280_000L), "0 at max duration");
        assertEqual(0L, state.nextTimerTickDelayMs(281_000L), "0 past max duration");

        state.finishRecording(start.sessionId, false);
        assertEqual(0L, state.nextTimerTickDelayMs(102_000L), "processing delay is 0");

        // Non-whole-second max duration boundary check.
        DictationState custom = new DictationState(5_500L);
        custom.startRecording(false, false, 1_000L);
        assertEqual(500L, custom.nextTimerTickDelayMs(6_000L), "clamps to remaining sub-second cap");
        passed++;
    }

    private static void testInvalidDurationBoundsRejected() {
        DictationState maxAllowed = new DictationState(DictationState.MAX_ALLOWED_DURATION_MS);
        assertEqual(300_000L, maxAllowed.getMaxDurationMs(), "accepts 5 minute upper bound");

        boolean threwLow = false;
        try {
            new DictationState(1_000L);
        } catch (IllegalArgumentException expected) {
            threwLow = true;
        }
        assertTrue(threwLow, "rejects too-short max duration");

        boolean threwHigh = false;
        try {
            new DictationState(DictationState.MAX_ALLOWED_DURATION_MS + 1L);
        } catch (IllegalArgumentException expected) {
            threwHigh = true;
        }
        assertTrue(threwHigh, "rejects duration above MAX_ALLOWED_DURATION_MS");
        passed++;
    }

    private static void assertTrue(boolean condition, String message) {
        if (!condition) {
            throw new AssertionError("Expected true: " + message);
        }
    }

    private static void assertEqual(Object expected, Object actual, String message) {
        if (expected == null ? actual != null : !expected.equals(actual)) {
            throw new AssertionError(message + " (expected=" + expected + ", actual=" + actual + ")");
        }
    }
}
