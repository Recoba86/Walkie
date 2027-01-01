package app.walkie.android;

import android.Manifest;
import android.app.KeyguardManager;
import android.content.BroadcastReceiver;
import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.Intent;
import android.os.Looper;
import android.os.PersistableBundle;
import android.os.PowerManager;
import java.lang.reflect.Constructor;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.util.Arrays;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Future;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.Shadows;
import org.robolectric.android.controller.ServiceController;
import org.robolectric.annotation.Config;
import org.robolectric.shadows.ShadowService;
import org.robolectric.shadows.ShadowSettings;

import static org.junit.Assert.assertArrayEquals;
import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertTrue;

/**
 * Regression tests for {@link DictationService} screen-off cancellation and pending PCM cleanup.
 */
@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class DictationInterruptionTest {

    private static final String EXISTING_CLIPBOARD = "existing-clipboard";
    private static final String NEW_TRANSCRIPT = "سلام، این یک متن آزمایشی است";

    private enum Block { NONE, LOCKED, SCREEN_OFF, MIC_REVOKED, OVERLAY_REVOKED }

    @Test
    public void missingDirectSessionStopsRecordingAtNextTick() throws Exception {
        ServiceController<DictationService> controller =
                Robolectric.buildService(DictationService.class).create();
        DictationService service = controller.get();
        try {
            Shadows.shadowOf(service.getApplication()).grantPermissions(Manifest.permission.RECORD_AUDIO);
            WalkiePrefs.grantDirectConsentAndEnable(service);
            DictationState state = (DictationState) getField(service, "state");
            long sessionId = state.startRecording(true, true, 1L).sessionId;
            assertTrue(state.isRecordingSession(sessionId));
            // Simulate loss of the target while the dictation state is still recording.
            ((Runnable) getField(service, "timerTickRunnable")).run();
            assertEquals(DictationState.Phase.IDLE, state.getPhase());
            assertFalse(state.finishRecording(sessionId, false).accepted);
        } finally {
            controller.destroy();
        }
    }

    @Test
    public void lockedBeforeBroadcastDropsTranscript() throws Exception {
        runScenario(false, false, false, Block.LOCKED);
    }

    @Test
    public void inactiveBeforeBroadcastDropsTranscript() throws Exception {
        runScenario(false, false, false, Block.SCREEN_OFF);
    }

    @Test
    public void micRevokedDuringRecognitionDropsTranscript() throws Exception {
        runScenario(false, false, false, Block.MIC_REVOKED);
    }

    @Test
    public void overlayRevokedDuringRecognitionDropsTranscript() throws Exception {
        runScenario(false, false, false, Block.OVERLAY_REVOKED);
    }

    @Test
    public void normalClipboardDeliversTranscript() throws Exception {
        runScreenOffScenario(false, false, false);
    }

    @Test
    public void clipboardPreviewChoiceAppliesToFutureDictationsOnly() throws Exception {
        ServiceController<DictationService> controller =
                Robolectric.buildService(DictationService.class).create();
        DictationService service = controller.get();
        try {
            Shadows.shadowOf(service.getApplication()).grantPermissions(Manifest.permission.RECORD_AUDIO);
            ShadowSettings.setCanDrawOverlays(true);
            WalkiePrefs.setClipboardMode(service);
            assertFalse(WalkiePrefs.isClipboardPreviewHidden(service));
            DictationState state = (DictationState) getField(service, "state");
            ClipboardManager clipboard = service.getSystemService(ClipboardManager.class);
            Method handler = DictationService.class.getDeclaredMethod(
                    "handleRecognitionResult", long.class, String.class, boolean.class);
            handler.setAccessible(true);

            WalkiePrefs.setClipboardPreviewHidden(service, true);
            long first = state.startRecording(false, false, 1L).sessionId;
            assertTrue(state.finishRecording(first, false).accepted);
            handler.invoke(service, first, NEW_TRANSCRIPT, false);
            assertEquals(NEW_TRANSCRIPT, clipboard.getPrimaryClip().getItemAt(0).getText().toString());
            assertTrue(clipboard.getPrimaryClipDescription().getExtras()
                    .getBoolean(ClipDescription.EXTRA_IS_SENSITIVE, false));

            WalkiePrefs.setClipboardPreviewHidden(service, false);
            assertTrue(clipboard.getPrimaryClipDescription().getExtras()
                    .getBoolean(ClipDescription.EXTRA_IS_SENSITIVE, false));
            long second = state.startRecording(false, false, 2L).sessionId;
            assertTrue(state.finishRecording(second, false).accepted);
            handler.invoke(service, second, "متن بعدی", false);
            assertEquals("متن بعدی", clipboard.getPrimaryClip().getItemAt(0).getText().toString());
            PersistableBundle extras = clipboard.getPrimaryClipDescription().getExtras();
            assertFalse(extras != null && extras.containsKey(ClipDescription.EXTRA_IS_SENSITIVE));
        } finally {
            controller.destroy();
        }
    }

    @Test
    public void screenOffDuringRecordingCancelsSession() throws Exception {
        runScreenOffScenario(false, true, true);
    }

    @Test
    public void screenOffDuringProcessingCancelsClipboardDelivery() throws Exception {
        runScreenOffScenario(false, false, true);
    }

    @Test
    public void screenOffDuringProcessingCancelsDirectMode() throws Exception {
        runScreenOffScenario(true, false, true);
    }

    @Test
    public void destroyWipesPendingCapturedPcm() throws Exception {
        ServiceController<DictationService> controller =
                Robolectric.buildService(DictationService.class).create();
        DictationService service = controller.get();
        DictationState state = (DictationState) getField(service, "state");
        long sessionId = state.startRecording(false, true, 1L).sessionId;
        assertTrue(state.finishRecording(sessionId, false).accepted);
        short[] pcm = new short[16_000];
        Arrays.fill(pcm, (short) 1_234);
        ((AudioCapture.Listener) getField(service, "audioCaptureListener"))
                .onCaptured(sessionId, pcm, pcm.length, false);
        controller.destroy();
        Shadows.shadowOf(Looper.getMainLooper()).idle();
        assertArrayEquals(new short[16_000], pcm);
    }

    @Test
    public void micRevokedDuringProcessingStopsForegroundServiceAndTearsDownMic() throws Exception {
        assertRecognitionRevocationStopsService(Block.MIC_REVOKED, false);
    }

    @Test
    public void overlayRevokedDuringProcessingStopsForegroundServiceAndTearsDownMic() throws Exception {
        assertRecognitionRevocationStopsService(Block.OVERLAY_REVOKED, false);
    }

    @Test
    public void micRevokedDuringRecognitionErrorStopsForegroundServiceAndTearsDownMic() throws Exception {
        assertRecognitionRevocationStopsService(Block.MIC_REVOKED, true);
    }

    @Test
    public void overlayRevokedDuringRecognitionErrorStopsForegroundServiceAndTearsDownMic() throws Exception {
        assertRecognitionRevocationStopsService(Block.OVERLAY_REVOKED, true);
    }

    @Test
    public void screenLockAloneDuringProcessingDiscardsWithoutStoppingService() throws Exception {
        ServiceController<DictationService> controller = startActiveClipboardService();
        DictationService service = controller.get();
        try {
            DictationState state = (DictationState) getField(service, "state");
            long sessionId = state.startRecording(false, false, 1L).sessionId;
            assertTrue(state.finishRecording(sessionId, false).accepted);

            ClipboardManager clipboard = service.getSystemService(ClipboardManager.class);
            assertNotNull(clipboard);
            clipboard.setPrimaryClip(ClipData.newPlainText("test", EXISTING_CLIPBOARD));

            Shadows.shadowOf(service.getSystemService(KeyguardManager.class)).setKeyguardLocked(true);
            invokeRecognitionResult(service, sessionId, NEW_TRANSCRIPT, false);

            assertEquals(EXISTING_CLIPBOARD, clipboard.getPrimaryClip().getItemAt(0).getText().toString());
            assertEquals(DictationState.Phase.IDLE, state.getPhase());
            assertTrue(DictationService.isRunning());
            assertTrue((Boolean) getField(service, "foregroundStarted"));
            assertNotNull(getField(service, "floatingMic"));
            ShadowService shadowService = Shadows.shadowOf(service);
            assertFalse(shadowService.isStoppedBySelf());
            assertFalse(shadowService.isForegroundStopped());
        } finally {
            controller.destroy();
        }
    }

    @Test
    public void overlayRevokedDuringCaptureErrorStopsForegroundServiceAndTearsDownMic() throws Exception {
        assertCaptureErrorRevocationStopsService(Block.OVERLAY_REVOKED, false);
    }

    @Test
    public void micRevokedDuringProcessingCaptureErrorStopsForegroundServiceAndTearsDownMic() throws Exception {
        assertCaptureErrorRevocationStopsService(Block.MIC_REVOKED, true);
    }

    @Test
    public void overlayRevokedDuringProcessingCaptureErrorStopsForegroundServiceAndTearsDownMic()
            throws Exception {
        assertCaptureErrorRevocationStopsService(Block.OVERLAY_REVOKED, true);
    }

    @Test
    public void captureErrorWithPermissionsGrantedKeepsServiceIdle() throws Exception {
        ServiceController<DictationService> controller = startActiveClipboardService();
        DictationService service = controller.get();
        try {
            DictationState state = (DictationState) getField(service, "state");
            long sessionId = state.startRecording(false, false, 1L).sessionId;

            invokeCaptureError(service, sessionId);

            assertEquals(DictationState.Phase.IDLE, state.getPhase());
            assertTrue(DictationService.isRunning());
            assertTrue((Boolean) getField(service, "foregroundStarted"));
            assertNotNull(getField(service, "floatingMic"));
            assertFalse(Shadows.shadowOf(service).isStoppedBySelf());
        } finally {
            controller.destroy();
        }
    }

    @Test
    public void overlayRevokedBeforeStartDoesNotStartForegroundService() throws Exception {
        ServiceController<DictationService> controller =
                Robolectric.buildService(DictationService.class).create();
        DictationService service = controller.get();
        try {
            Shadows.shadowOf(service.getApplication()).grantPermissions(Manifest.permission.RECORD_AUDIO);
            ShadowSettings.setCanDrawOverlays(false);
            WalkiePrefs.setClipboardMode(service);

            controller.startCommand(0, 1);

            ShadowService shadowService = Shadows.shadowOf(service);
            assertNull(shadowService.getLastForegroundNotification());
            assertFalse((Boolean) getField(service, "foregroundStarted"));
            assertFalse(DictationService.isRunning());
            assertNull(getField(service, "floatingMic"));
            assertEquals(DictationState.Phase.STOPPED, ((DictationState) getField(service, "state")).getPhase());
            assertTrue(shadowService.isStoppedBySelf());
        } finally {
            controller.destroy();
        }
    }

    @Test
    public void micRevokedBeforeStartDoesNotStartForegroundService() throws Exception {
        ServiceController<DictationService> controller =
                Robolectric.buildService(DictationService.class).create();
        DictationService service = controller.get();
        try {
            Shadows.shadowOf(service.getApplication()).denyPermissions(Manifest.permission.RECORD_AUDIO);
            ShadowSettings.setCanDrawOverlays(true);
            WalkiePrefs.setClipboardMode(service);

            controller.startCommand(0, 1);

            ShadowService shadowService = Shadows.shadowOf(service);
            assertNull(shadowService.getLastForegroundNotification());
            assertFalse((Boolean) getField(service, "foregroundStarted"));
            assertFalse(DictationService.isRunning());
            assertNull(getField(service, "floatingMic"));
            assertEquals(DictationState.Phase.STOPPED, ((DictationState) getField(service, "state")).getPhase());
            assertTrue(shadowService.isStoppedBySelf());
        } finally {
            controller.destroy();
        }
    }

    @Test
    public void stopThenRestartSameInstanceStaysStoppedAndNeverReusesSessionIds() throws Exception {
        ServiceController<DictationService> controller = startActiveClipboardService();
        DictationService service = controller.get();
        try {
            DictationState state = (DictationState) getField(service, "state");
            long sessionId = state.startRecording(false, false, 1L).sessionId;
            assertTrue(state.finishRecording(sessionId, false).accepted);

            ClipboardManager clipboard = service.getSystemService(ClipboardManager.class);
            assertNotNull(clipboard);
            clipboard.setPrimaryClip(ClipData.newPlainText("test", EXISTING_CLIPBOARD));

            Intent stopIntent = new Intent(service, DictationService.class)
                    .setAction("app.walkie.android.action.STOP_DICTATION");
            service.onStartCommand(stopIntent, 0, 2);

            assertEquals(DictationState.Phase.STOPPED, state.getPhase());
            assertFalse(DictationService.isRunning());
            assertFalse((Boolean) getField(service, "foregroundStarted"));
            assertNull(getField(service, "floatingMic"));

            // Simulate a restart intent reaching the same instance before onDestroy().
            service.onStartCommand(new Intent(service, DictationService.class), 0, 3);

            assertEquals(DictationState.Phase.STOPPED, state.getPhase());
            assertFalse(DictationService.isRunning());
            assertFalse((Boolean) getField(service, "foregroundStarted"));
            assertTrue(Shadows.shadowOf(service).isForegroundStopped());
            assertNull(getField(service, "floatingMic"));
            assertEquals(
                    DictationState.StartStatus.REJECTED_STOPPED,
                    state.startRecording(false, false, 2L).status);

            // Late result for the pre-stop session ID must remain discarded.
            invokeRecognitionResult(service, sessionId, NEW_TRANSCRIPT, false);
            assertEquals(EXISTING_CLIPBOARD, clipboard.getPrimaryClip().getItemAt(0).getText().toString());
        } finally {
            controller.destroy();
        }
    }

    @Test
    public void cancelInterruptsPendingPolishAndClearsWorkerInterruptFlag() throws Exception {
        ServiceController<DictationService> controller =
                Robolectric.buildService(DictationService.class).create();
        DictationService service = controller.get();
        try {
            ExecutorService executor = (ExecutorService) getField(service, "recognizerExecutor");
            assertNotNull(executor);

            Class<?> taskClass = Class.forName("app.walkie.android.DictationService$RecognitionTask");
            Constructor<?> taskCtor = taskClass.getDeclaredConstructor(long.class);
            taskCtor.setAccessible(true);
            Object task = taskCtor.newInstance(1L);
            Method bind = taskClass.getDeclaredMethod("bind", Future.class);
            bind.setAccessible(true);
            Method enterPolish = taskClass.getDeclaredMethod("enterPolish");
            enterPolish.setAccessible(true);
            Method exitPolish = taskClass.getDeclaredMethod("exitPolish");
            exitPolish.setAccessible(true);

            CountDownLatch enteredPolish = new CountDownLatch(1);
            CountDownLatch polishFinished = new CountDownLatch(1);
            AtomicBoolean interruptedInPolish = new AtomicBoolean(false);

            Future<?> future = executor.submit(() -> {
                try {
                    assertTrue((Boolean) enterPolish.invoke(task));
                    try {
                        enteredPolish.countDown();
                        new CountDownLatch(1).await();
                    } catch (InterruptedException e) {
                        interruptedInPolish.set(true);
                    } finally {
                        exitPolish.invoke(task);
                    }
                } catch (Exception e) {
                    throw new AssertionError(e);
                } finally {
                    polishFinished.countDown();
                }
            });
            bind.invoke(task, future);
            setField(service, "pendingRecognitionTask", task);

            assertTrue("Worker should enter polish phase", enteredPolish.await(3, TimeUnit.SECONDS));

            Method cancelPending = DictationService.class.getDeclaredMethod("cancelPendingRecognitionAndWipePcm");
            cancelPending.setAccessible(true);
            cancelPending.invoke(service);

            assertTrue("Interrupted polish should exit promptly", polishFinished.await(3, TimeUnit.SECONDS));
            assertTrue("Pending polish must be interrupted on cancel", interruptedInPolish.get());

            // Next job on the same single-threaded executor must not see a stale interrupt flag.
            AtomicBoolean nextSawInterrupt = new AtomicBoolean(true);
            CountDownLatch nextDone = new CountDownLatch(1);
            executor.submit(() -> {
                nextSawInterrupt.set(Thread.currentThread().isInterrupted());
                nextDone.countDown();
            });
            assertTrue(nextDone.await(3, TimeUnit.SECONDS));
            assertFalse("Pooled worker must not retain stale interrupt flag", nextSawInterrupt.get());
        } finally {
            controller.destroy();
        }
    }

    @Test
    public void cancelDuringClaimedPcmDoesNotInterruptAsrAndWipesInFinally() throws Exception {
        ServiceController<DictationService> controller =
                Robolectric.buildService(DictationService.class).create();
        DictationService service = controller.get();
        try {
            ExecutorService executor = (ExecutorService) getField(service, "recognizerExecutor");
            assertNotNull(executor);

            Class<?> pcmClass = Class.forName("app.walkie.android.DictationService$PcmBuffer");
            Constructor<?> pcmCtor = pcmClass.getDeclaredConstructor(long.class, short[].class, int.class);
            pcmCtor.setAccessible(true);
            short[] pcm = new short[1_024];
            Arrays.fill(pcm, (short) 4_321);
            Object pcmBuffer = pcmCtor.newInstance(1L, pcm, pcm.length);
            Method claimForUse = pcmClass.getDeclaredMethod("claimForUse");
            claimForUse.setAccessible(true);
            Method wipeAfterUse = pcmClass.getDeclaredMethod("wipeAfterUse");
            wipeAfterUse.setAccessible(true);

            Method trackPcm = DictationService.class.getDeclaredMethod("trackPcmBuffer", pcmClass);
            trackPcm.setAccessible(true);
            trackPcm.invoke(service, pcmBuffer);
            Method untrackPcm = DictationService.class.getDeclaredMethod("untrackPcmBuffer", pcmClass);
            untrackPcm.setAccessible(true);

            Class<?> taskClass = Class.forName("app.walkie.android.DictationService$RecognitionTask");
            Constructor<?> taskCtor = taskClass.getDeclaredConstructor(long.class);
            taskCtor.setAccessible(true);
            Object task = taskCtor.newInstance(1L);
            Method bind = taskClass.getDeclaredMethod("bind", Future.class);
            bind.setAccessible(true);
            Method enterPolish = taskClass.getDeclaredMethod("enterPolish");
            enterPolish.setAccessible(true);

            CountDownLatch inAsr = new CountDownLatch(1);
            CountDownLatch releaseAsr = new CountDownLatch(1);
            CountDownLatch asrFinished = new CountDownLatch(1);
            AtomicBoolean interruptedInAsr = new AtomicBoolean(false);
            AtomicBoolean polishAllowedAfterCancel = new AtomicBoolean(true);

            Future<?> future = executor.submit(() -> {
                try {
                    assertTrue((Boolean) claimForUse.invoke(pcmBuffer));
                    try {
                        inAsr.countDown();
                        assertTrue(releaseAsr.await(3, TimeUnit.SECONDS));
                        interruptedInAsr.set(Thread.currentThread().isInterrupted());
                    } catch (InterruptedException e) {
                        interruptedInAsr.set(true);
                    } finally {
                        wipeAfterUse.invoke(pcmBuffer);
                        untrackPcm.invoke(service, pcmBuffer);
                    }
                    polishAllowedAfterCancel.set((Boolean) enterPolish.invoke(task));
                } catch (Exception e) {
                    throw new AssertionError(e);
                } finally {
                    asrFinished.countDown();
                }
            });
            bind.invoke(task, future);
            setField(service, "pendingRecognitionTask", task);

            assertTrue("Worker should claim PCM", inAsr.await(3, TimeUnit.SECONDS));

            Method cancelPending = DictationService.class.getDeclaredMethod("cancelPendingRecognitionAndWipePcm");
            cancelPending.setAccessible(true);
            cancelPending.invoke(service);

            // Claimed PCM must remain untouched until ASR finishes and wipes it in finally.
            assertEquals((short) 4_321, pcm[0]);
            releaseAsr.countDown();

            assertTrue("ASR worker should finish cleanly", asrFinished.await(3, TimeUnit.SECONDS));
            assertFalse("ASR with claimed PCM must not be interrupted", interruptedInAsr.get());
            assertFalse("Cancelled task must not enter polish after ASR", polishAllowedAfterCancel.get());
            assertArrayEquals("Claimed PCM must be zeroed in finally", new short[1_024], pcm);
        } finally {
            controller.destroy();
        }
    }

    private ServiceController<DictationService> startActiveClipboardService() throws Exception {
        ServiceController<DictationService> controller =
                Robolectric.buildService(DictationService.class).create();
        DictationService service = controller.get();
        Shadows.shadowOf(service.getApplication()).grantPermissions(Manifest.permission.RECORD_AUDIO);
        ShadowSettings.setCanDrawOverlays(true);
        WalkiePrefs.setClipboardMode(service);
        // An overlay causes repeated inset relayouts on simulated Android 13.
        // Keep frames manual while testing service state and permission transitions.
        org.robolectric.shadows.ShadowChoreographer.setPaused(true);
        controller.startCommand(0, 1);
        assertTrue(DictationService.isRunning());
        assertTrue((Boolean) getField(service, "foregroundStarted"));
        assertNotNull(getField(service, "floatingMic"));
        return controller;
    }

    private void assertRecognitionRevocationStopsService(Block block, boolean failed) throws Exception {
        ServiceController<DictationService> controller = startActiveClipboardService();
        DictationService service = controller.get();
        try {
            DictationState state = (DictationState) getField(service, "state");
            long sessionId = state.startRecording(false, false, 1L).sessionId;
            assertTrue(state.finishRecording(sessionId, false).accepted);

            ClipboardManager clipboard = service.getSystemService(ClipboardManager.class);
            assertNotNull(clipboard);
            clipboard.setPrimaryClip(ClipData.newPlainText("test", EXISTING_CLIPBOARD));

            applyRevocation(service, block);
            invokeRecognitionResult(service, sessionId, failed ? null : NEW_TRANSCRIPT, failed);

            assertEquals(EXISTING_CLIPBOARD, clipboard.getPrimaryClip().getItemAt(0).getText().toString());
            assertEquals(DictationState.Phase.STOPPED, state.getPhase());
            assertFalse(DictationService.isRunning());
            assertFalse((Boolean) getField(service, "foregroundStarted"));
            assertNull(getField(service, "floatingMic"));
            ShadowService shadowService = Shadows.shadowOf(service);
            assertTrue(shadowService.isStoppedBySelf());
            assertTrue(shadowService.isForegroundStopped());
        } finally {
            controller.destroy();
        }
    }

    private void assertCaptureErrorRevocationStopsService(Block block, boolean inProcessing)
            throws Exception {
        ServiceController<DictationService> controller = startActiveClipboardService();
        DictationService service = controller.get();
        try {
            DictationState state = (DictationState) getField(service, "state");
            long sessionId = state.startRecording(false, false, 1L).sessionId;
            if (inProcessing) {
                assertTrue(state.finishRecording(sessionId, false).accepted);
            }

            applyRevocation(service, block);
            invokeCaptureError(service, sessionId);

            assertEquals(DictationState.Phase.STOPPED, state.getPhase());
            assertFalse(DictationService.isRunning());
            assertFalse((Boolean) getField(service, "foregroundStarted"));
            assertNull(getField(service, "floatingMic"));
            ShadowService shadowService = Shadows.shadowOf(service);
            assertTrue(shadowService.isStoppedBySelf());
            assertTrue(shadowService.isForegroundStopped());
        } finally {
            controller.destroy();
        }
    }

    private static void applyRevocation(DictationService service, Block block) {
        switch (block) {
            case MIC_REVOKED -> Shadows.shadowOf(service.getApplication())
                    .denyPermissions(Manifest.permission.RECORD_AUDIO);
            case OVERLAY_REVOKED -> ShadowSettings.setCanDrawOverlays(false);
            default -> throw new IllegalArgumentException("Expected permission revocation block: " + block);
        }
    }

    private static void invokeRecognitionResult(
            DictationService service, long sessionId, String rawText, boolean failed) throws Exception {
        Method handler = DictationService.class.getDeclaredMethod(
                "handleRecognitionResult", long.class, String.class, boolean.class);
        handler.setAccessible(true);
        handler.invoke(service, sessionId, rawText, failed);
    }

    private static void invokeCaptureError(DictationService service, long sessionId) throws Exception {
        Method handler = DictationService.class.getDeclaredMethod("handleCaptureError", long.class);
        handler.setAccessible(true);
        handler.invoke(service, sessionId);
    }

    private void runScreenOffScenario(boolean directMode, boolean stayRecording, boolean screenOff)
            throws Exception {
        runScenario(directMode, stayRecording, screenOff, Block.NONE);
    }

    private void runScenario(boolean directMode, boolean stayRecording, boolean screenOff, Block block)
            throws Exception {
        ServiceController<DictationService> controller =
                Robolectric.buildService(DictationService.class).create();
        DictationService service = controller.get();
        try {
            Shadows.shadowOf(service.getApplication()).grantPermissions(Manifest.permission.RECORD_AUDIO);
            ShadowSettings.setCanDrawOverlays(true);
            if (directMode) {
                WalkiePrefs.grantDirectConsentAndEnable(service);
            } else {
                WalkiePrefs.setClipboardMode(service);
            }
            DictationState state = (DictationState) getField(service, "state");
            long sessionId = state.startRecording(directMode, true, 1L).sessionId;
            if (!stayRecording) {
                assertTrue(state.finishRecording(sessionId, false).accepted);
            }
            ClipboardManager clipboard = service.getSystemService(ClipboardManager.class);
            assertNotNull(clipboard);
            clipboard.setPrimaryClip(ClipData.newPlainText("test", EXISTING_CLIPBOARD));
            if (screenOff) {
                ((BroadcastReceiver) getField(service, "screenOffReceiver"))
                        .onReceive(service, new Intent(Intent.ACTION_SCREEN_OFF));
                assertFalse("Session must be cancelled after ACTION_SCREEN_OFF", state.isActive());
            }
            // The code under test cannot rely on the broadcast or process teardown winning the race.
            switch (block) {
                case LOCKED -> Shadows.shadowOf(service.getSystemService(KeyguardManager.class))
                        .setKeyguardLocked(true);
                case SCREEN_OFF -> Shadows.shadowOf(service.getSystemService(PowerManager.class))
                        .setIsInteractive(false);
                case MIC_REVOKED -> Shadows.shadowOf(service.getApplication())
                        .denyPermissions(Manifest.permission.RECORD_AUDIO);
                case OVERLAY_REVOKED -> ShadowSettings.setCanDrawOverlays(false);
                case NONE -> { }
            }
            Method handler = DictationService.class.getDeclaredMethod(
                    "handleRecognitionResult", long.class, String.class, boolean.class);
            handler.setAccessible(true);
            handler.invoke(service, sessionId, NEW_TRANSCRIPT, false);
            String current = clipboard.getPrimaryClip().getItemAt(0).getText().toString();
            if (screenOff || directMode || block != Block.NONE) {
                assertEquals(EXISTING_CLIPBOARD, current);
            } else {
                assertEquals(NEW_TRANSCRIPT, current);
                PersistableBundle extras = clipboard.getPrimaryClipDescription().getExtras();
                assertFalse(extras != null && extras.containsKey(ClipDescription.EXTRA_IS_SENSITIVE));
            }
        } finally {
            controller.destroy();
        }
    }

    private static Object getField(Object target, String name) throws Exception {
        Field field = target.getClass().getDeclaredField(name);
        field.setAccessible(true);
        return field.get(target);
    }

    private static void setField(Object target, String name, Object value) throws Exception {
        Field field = target.getClass().getDeclaredField(name);
        field.setAccessible(true);
        field.set(target, value);
    }
}
