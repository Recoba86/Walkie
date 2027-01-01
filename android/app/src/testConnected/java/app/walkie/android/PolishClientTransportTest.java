package app.walkie.android;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.security.cert.Certificate;
import java.util.Locale;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;
import java.util.function.BooleanSupplier;
import javax.net.ssl.HttpsURLConnection;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.annotation.Config;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNotSame;
import static org.junit.Assert.assertThrows;
import static org.junit.Assert.assertTrue;

/**
 * Focused transport cancellation and total-deadline tests for {@link PolishClient} using bounded,
 * offline fake HTTPS connections with no real network I/O.
 */
@RunWith(RobolectricTestRunner.class)
@Config(sdk = {33, 36})
public class PolishClientTransportTest {

    private static final String ENDPOINT = "https://api.openai.com/v1";
    private static final String MODEL = "gpt-4o-mini";
    private static final long FAKE_BLOCK_BOUND_MS = 5_000L;
    private static final long PROMPT_ABORT_BOUND_MS = 1_500L;

    @Test
    public void blockedReadAbortsPromptlyWhenActiveBecomesFalse() throws Exception {
        AtomicBoolean active = new AtomicBoolean(true);
        AtomicReference<BlockingFakeHttpsURLConnection> connRef = new AtomicReference<>();
        AtomicReference<IOException> failure = new AtomicReference<>();
        CountDownLatch finished = new CountDownLatch(1);

        Thread worker =
                new Thread(
                        () -> {
                            try {
                                PolishClient.polish(
                                        ENDPOINT,
                                        MODEL,
                                        "sk-test",
                                        "سلام",
                                        false,
                                        active::get,
                                        url -> {
                                            BlockingFakeHttpsURLConnection conn =
                                                    new BlockingFakeHttpsURLConnection(
                                                            url, BlockPoint.READ, false);
                                            connRef.set(conn);
                                            return conn;
                                        });
                            } catch (IOException e) {
                                failure.set(e);
                            } finally {
                                finished.countDown();
                            }
                        },
                        "test-polish-cancel-active");
        worker.start();

        BlockingFakeHttpsURLConnection conn = awaitConnection(connRef);
        assertTrue("Worker did not reach blocked read", conn.awaitBlocked(worker, PROMPT_ABORT_BOUND_MS));

        long cancelStart = System.nanoTime();
        active.set(false);

        assertTrue(
                "Blocked read did not abort promptly",
                finished.await(PROMPT_ABORT_BOUND_MS, TimeUnit.MILLISECONDS));
        long elapsedMs = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - cancelStart);
        worker.join(PROMPT_ABORT_BOUND_MS);
        conn.awaitHolderExit(PROMPT_ABORT_BOUND_MS);

        assertTrue("Expected prompt abort, took " + elapsedMs + "ms", elapsedMs < PROMPT_ABORT_BOUND_MS);
        assertNotNull(failure.get());
        assertTrue(failure.get().getMessage().toLowerCase(Locale.ROOT).contains("cancelled"));
        assertTrue(conn.disconnected.get());
        assertEquals(1, conn.disconnectCount.get());
        assertNotNull(conn.disconnectThread.get());
        assertNotSame(worker, conn.disconnectThread.get());
        assertNotSame(Thread.currentThread(), conn.disconnectThread.get());
        assertTrue(conn.responseStreamClosed.get());
        assertNoWatchdogThreadsAlive();
    }

    @Test
    public void blockedReadAbortsPromptlyOnThreadInterruptEvenWhenActiveCapturesCurrentThread()
            throws Exception {
        // Mirrors SmartTextPrefs / TextEditorClient / TextEditorActivity lambdas that check
        // !Thread.currentThread().isInterrupted() inside active.
        BooleanSupplier threadCapturingActive = () -> !Thread.currentThread().isInterrupted();
        AtomicReference<BlockingFakeHttpsURLConnection> connRef = new AtomicReference<>();
        AtomicReference<IOException> failure = new AtomicReference<>();
        AtomicBoolean interruptPreserved = new AtomicBoolean(false);
        CountDownLatch finished = new CountDownLatch(1);

        Thread worker =
                new Thread(
                        () -> {
                            try {
                                PolishClient.polish(
                                        ENDPOINT,
                                        MODEL,
                                        "sk-test",
                                        "سلام",
                                        false,
                                        threadCapturingActive,
                                        url -> {
                                            BlockingFakeHttpsURLConnection conn =
                                                    new BlockingFakeHttpsURLConnection(
                                                            url, BlockPoint.READ, false);
                                            connRef.set(conn);
                                            return conn;
                                        });
                            } catch (IOException e) {
                                failure.set(e);
                                interruptPreserved.set(Thread.currentThread().isInterrupted());
                            } finally {
                                Thread.interrupted();
                                finished.countDown();
                            }
                        },
                        "test-polish-cancel-interrupt");
        worker.start();

        BlockingFakeHttpsURLConnection conn = awaitConnection(connRef);
        assertTrue("Worker did not reach blocked read", conn.awaitBlocked(worker, PROMPT_ABORT_BOUND_MS));

        long cancelStart = System.nanoTime();
        worker.interrupt();

        assertTrue(
                "Blocked read did not abort promptly on interrupt",
                finished.await(PROMPT_ABORT_BOUND_MS, TimeUnit.MILLISECONDS));
        long elapsedMs = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - cancelStart);
        worker.join(PROMPT_ABORT_BOUND_MS);
        conn.awaitHolderExit(PROMPT_ABORT_BOUND_MS);

        assertTrue(
                "Expected prompt abort on interrupt, took " + elapsedMs + "ms",
                elapsedMs < PROMPT_ABORT_BOUND_MS);
        assertNotNull(failure.get());
        assertTrue(failure.get().getMessage().toLowerCase(Locale.ROOT).contains("cancelled"));
        assertTrue("Caller thread interrupt status must be preserved", interruptPreserved.get());
        assertTrue(conn.disconnected.get());
        assertEquals(1, conn.disconnectCount.get());
        assertNotNull(conn.disconnectThread.get());
        assertNotSame(worker, conn.disconnectThread.get());
        assertNotSame(Thread.currentThread(), conn.disconnectThread.get());
        assertTrue(conn.responseStreamClosed.get());
        assertNoWatchdogThreadsAlive();
    }

    @Test
    public void blockedReadReturningEofOnDisconnectStillFailsAsCancelled() throws Exception {
        AtomicBoolean active = new AtomicBoolean(true);
        AtomicReference<BlockingFakeHttpsURLConnection> connRef = new AtomicReference<>();
        AtomicReference<IOException> failure = new AtomicReference<>();
        CountDownLatch finished = new CountDownLatch(1);

        Thread worker =
                new Thread(
                        () -> {
                            try {
                                PolishClient.polish(
                                        ENDPOINT,
                                        MODEL,
                                        null,
                                        "سلام",
                                        false,
                                        active::get,
                                        url -> {
                                            BlockingFakeHttpsURLConnection conn =
                                                    new BlockingFakeHttpsURLConnection(
                                                            url, BlockPoint.READ, true);
                                            connRef.set(conn);
                                            return conn;
                                        });
                            } catch (IOException e) {
                                failure.set(e);
                            } finally {
                                finished.countDown();
                            }
                        },
                        "test-polish-eof-cancel");
        worker.start();

        BlockingFakeHttpsURLConnection conn = awaitConnection(connRef);
        assertTrue(conn.awaitBlocked(worker, PROMPT_ABORT_BOUND_MS));
        active.set(false);

        assertTrue(finished.await(PROMPT_ABORT_BOUND_MS, TimeUnit.MILLISECONDS));
        worker.join(PROMPT_ABORT_BOUND_MS);
        conn.awaitHolderExit(PROMPT_ABORT_BOUND_MS);

        assertNotNull(failure.get());
        assertTrue(failure.get().getMessage().toLowerCase(Locale.ROOT).contains("cancelled"));
        assertTrue(conn.disconnected.get());
        assertEquals(1, conn.disconnectCount.get());
        assertTrue(conn.responseStreamClosed.get());
        assertNoWatchdogThreadsAlive();
    }

    @Test
    public void blockedReadAbortsPromptlyAtTotalDeadline() throws Exception {
        AtomicReference<BlockingFakeHttpsURLConnection> connRef = new AtomicReference<>();
        AtomicReference<IOException> failure = new AtomicReference<>();
        CountDownLatch finished = new CountDownLatch(1);
        long shortDeadlineMs = 150L;

        long startNanos = System.nanoTime();
        Thread worker =
                new Thread(
                        () -> {
                            try {
                                PolishClient.complete(
                                        ENDPOINT,
                                        MODEL,
                                        "sk-test",
                                        "Edit text.",
                                        "سلام",
                                        () -> true,
                                        url -> {
                                            BlockingFakeHttpsURLConnection conn =
                                                    new BlockingFakeHttpsURLConnection(
                                                            url, BlockPoint.READ, false);
                                            connRef.set(conn);
                                            return conn;
                                        },
                                        shortDeadlineMs);
                            } catch (IOException e) {
                                failure.set(e);
                            } finally {
                                finished.countDown();
                            }
                        },
                        "test-polish-total-deadline");
        worker.start();

        assertTrue(
                "Blocked read did not abort at total deadline",
                finished.await(PROMPT_ABORT_BOUND_MS, TimeUnit.MILLISECONDS));
        long elapsedMs = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - startNanos);
        worker.join(PROMPT_ABORT_BOUND_MS);

        BlockingFakeHttpsURLConnection conn = connRef.get();
        assertNotNull(conn);
        conn.awaitHolderExit(PROMPT_ABORT_BOUND_MS);
        assertTrue(
                "Expected prompt deadline abort, took " + elapsedMs + "ms",
                elapsedMs < PROMPT_ABORT_BOUND_MS);
        assertNotNull(failure.get());
        assertTrue(failure.get().getMessage().toLowerCase(Locale.ROOT).contains("timed out"));
        assertTrue(conn.disconnected.get());
        assertEquals(1, conn.disconnectCount.get());
        assertNotNull(conn.disconnectThread.get());
        assertNotSame(worker, conn.disconnectThread.get());
        assertNotSame(Thread.currentThread(), conn.disconnectThread.get());
        assertTrue(conn.responseStreamClosed.get());
        assertNoWatchdogThreadsAlive();
    }

    @Test
    public void blockedConnectAndResponseHeadersAbortPromptlyWithoutLeakingBody() throws Exception {
        for (BlockPoint point : new BlockPoint[] {BlockPoint.CONNECT_OUTPUT, BlockPoint.RESPONSE_CODE}) {
            AtomicBoolean active = new AtomicBoolean(true);
            AtomicReference<BlockingFakeHttpsURLConnection> connRef = new AtomicReference<>();
            AtomicReference<IOException> failure = new AtomicReference<>();
            CountDownLatch finished = new CountDownLatch(1);

            Thread worker =
                    new Thread(
                            () -> {
                                try {
                                    PolishClient.polish(
                                            ENDPOINT,
                                            MODEL,
                                            "sk-test",
                                            "سلام",
                                            false,
                                            active::get,
                                            url -> {
                                                BlockingFakeHttpsURLConnection conn =
                                                        new BlockingFakeHttpsURLConnection(
                                                                url, point, false);
                                                connRef.set(conn);
                                                return conn;
                                            });
                                } catch (IOException e) {
                                    failure.set(e);
                                } finally {
                                    finished.countDown();
                                }
                            },
                            "test-polish-block-" + point.name());
            worker.start();

            BlockingFakeHttpsURLConnection conn = awaitConnection(connRef);
            assertTrue("Worker did not reach " + point, conn.awaitBlocked(worker, PROMPT_ABORT_BOUND_MS));

            long cancelStart = System.nanoTime();
            active.set(false);

            assertTrue(
                    "Blocked " + point + " did not abort promptly",
                    finished.await(PROMPT_ABORT_BOUND_MS, TimeUnit.MILLISECONDS));
            long elapsedMs = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - cancelStart);
            worker.join(PROMPT_ABORT_BOUND_MS);
            conn.awaitHolderExit(PROMPT_ABORT_BOUND_MS);

            assertTrue(
                    "Expected prompt abort at " + point + ", took " + elapsedMs + "ms",
                    elapsedMs < PROMPT_ABORT_BOUND_MS);
            assertNotNull(failure.get());
            assertTrue(failure.get().getMessage().toLowerCase(Locale.ROOT).contains("cancelled"));
            assertTrue(conn.disconnected.get());
            assertEquals(1, conn.disconnectCount.get());
            if (point == BlockPoint.CONNECT_OUTPUT) {
                assertEquals(0, conn.requestBody.size());
            }
            assertNoWatchdogThreadsAlive();
        }
    }

    @Test
    public void alreadyInterruptedThreadFailsClosedWithoutOpeningConnection() {
        AtomicInteger calls = new AtomicInteger(0);
        Thread.currentThread().interrupt();
        try {
            IOException err =
                    assertThrows(
                            IOException.class,
                            () ->
                                    PolishClient.polish(
                                            ENDPOINT,
                                            MODEL,
                                            "sk-key",
                                            "سلام",
                                            false,
                                            () -> true,
                                            url -> {
                                                calls.incrementAndGet();
                                                throw new AssertionError("Should not open connection");
                                            }));
            assertTrue(err.getMessage().toLowerCase(Locale.ROOT).contains("cancelled"));
            assertTrue("Interrupt flag must remain set", Thread.currentThread().isInterrupted());
            assertEquals(0, calls.get());
        } finally {
            Thread.interrupted();
        }
        assertNoWatchdogThreadsAlive();
    }

    @Test
    public void normalRequestCompletesDisconnectsOnceAndLeavesNoWatchdogThread() throws Exception {
        byte[] okReply =
                "{\"choices\":[{\"finish_reason\":\"stop\",\"message\":{\"content\":\"سلام!\"}}]}"
                        .getBytes(StandardCharsets.UTF_8);
        AtomicReference<BlockingFakeHttpsURLConnection> connRef = new AtomicReference<>();

        String result =
                PolishClient.polish(
                        ENDPOINT,
                        MODEL,
                        "sk-test",
                        "سلام",
                        false,
                        () -> true,
                        url -> {
                            BlockingFakeHttpsURLConnection conn =
                                    new BlockingFakeHttpsURLConnection(url, okReply);
                            connRef.set(conn);
                            return conn;
                        });

        assertEquals("سلام!", result);
        BlockingFakeHttpsURLConnection conn = connRef.get();
        assertNotNull(conn);
        assertTrue(conn.disconnected.get());
        assertEquals(1, conn.disconnectCount.get());
        assertTrue(conn.responseStreamClosed.get());
        assertFalse(Thread.currentThread().isInterrupted());
        assertNoWatchdogThreadsAlive();
    }

    private static BlockingFakeHttpsURLConnection awaitConnection(
            AtomicReference<BlockingFakeHttpsURLConnection> connRef) throws InterruptedException {
        long deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(PROMPT_ABORT_BOUND_MS);
        while (System.nanoTime() < deadline) {
            BlockingFakeHttpsURLConnection conn = connRef.get();
            if (conn != null) {
                return conn;
            }
            Thread.sleep(5L);
        }
        throw new AssertionError("Timed out waiting for fake HTTPS connection to open");
    }

    private static void assertNoWatchdogThreadsAlive() {
        for (Thread t : Thread.getAllStackTraces().keySet()) {
            if ("walkie-polish-watchdog".equals(t.getName())) {
                assertFalse("Leaked watchdog thread: " + t, t.isAlive());
            }
        }
    }

    private enum BlockPoint {
        NONE,
        CONNECT_OUTPUT,
        RESPONSE_CODE,
        READ
    }

    /**
     * Bounded fake HTTPS connection that simulates real blocking socket I/O via monitor entry:
     * {@link Thread#interrupt()} alone neither unblocks the call nor clears the worker's interrupt
     * status; only {@link #disconnect()} (or the safety bound) releases the monitor.
     */
    private static final class BlockingFakeHttpsURLConnection extends HttpsURLConnection {
        final ByteArrayOutputStream requestBody = new ByteArrayOutputStream();
        final AtomicBoolean disconnected = new AtomicBoolean(false);
        final AtomicInteger disconnectCount = new AtomicInteger(0);
        final AtomicReference<Thread> disconnectThread = new AtomicReference<>();
        final AtomicBoolean responseStreamClosed = new AtomicBoolean(false);

        private final BlockPoint blockPoint;
        private final boolean returnEofOnDisconnect;
        private final byte[] immediateReply;
        private final Object blockMonitor = new Object();
        private final CountDownLatch enteredBlock = new CountDownLatch(1);
        private final CountDownLatch released = new CountDownLatch(1);
        private final AtomicReference<Thread> holderThread = new AtomicReference<>();

        BlockingFakeHttpsURLConnection(URL url, BlockPoint blockPoint, boolean returnEofOnDisconnect) {
            super(url);
            this.blockPoint = blockPoint;
            this.returnEofOnDisconnect = returnEofOnDisconnect;
            this.immediateReply = null;
        }

        BlockingFakeHttpsURLConnection(URL url, byte[] immediateReply) {
            super(url);
            this.blockPoint = BlockPoint.NONE;
            this.returnEofOnDisconnect = false;
            this.immediateReply = immediateReply;
        }

        boolean awaitBlocked(Thread worker, long timeoutMs) throws InterruptedException {
            long deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(timeoutMs);
            if (!enteredBlock.await(timeoutMs, TimeUnit.MILLISECONDS)) {
                return false;
            }
            while (System.nanoTime() < deadline) {
                if (worker.getState() == Thread.State.BLOCKED || disconnected.get()) {
                    return true;
                }
                Thread.sleep(2L);
            }
            return worker.getState() == Thread.State.BLOCKED;
        }

        void awaitHolderExit(long timeoutMs) throws InterruptedException {
            Thread holder = holderThread.get();
            if (holder != null) {
                holder.join(timeoutMs);
            }
        }

        @Override
        public OutputStream getOutputStream() throws IOException {
            if (blockPoint == BlockPoint.CONNECT_OUTPUT) {
                if (awaitDisconnectBounded()) {
                    throw new IOException("Socket closed");
                }
                throw new IOException("Fake connect safety timeout");
            }
            return requestBody;
        }

        @Override
        public int getResponseCode() throws IOException {
            if (blockPoint == BlockPoint.RESPONSE_CODE) {
                if (awaitDisconnectBounded()) {
                    throw new IOException("Socket closed");
                }
                throw new IOException("Fake response header safety timeout");
            }
            return 200;
        }

        @Override
        public long getContentLengthLong() {
            return immediateReply != null ? immediateReply.length : -1L;
        }

        @Override
        public InputStream getInputStream() {
            if (immediateReply != null) {
                return new InputStream() {
                    private int offset = 0;

                    @Override
                    public int read() {
                        return offset < immediateReply.length ? (immediateReply[offset++] & 0xff) : -1;
                    }

                    @Override
                    public int read(byte[] b, int off, int len) {
                        if (offset >= immediateReply.length) {
                            return -1;
                        }
                        int count = Math.min(len, immediateReply.length - offset);
                        System.arraycopy(immediateReply, offset, b, off, count);
                        offset += count;
                        return count;
                    }

                    @Override
                    public void close() {
                        responseStreamClosed.set(true);
                    }
                };
            }
            return new InputStream() {
                @Override
                public int read() throws IOException {
                    byte[] one = new byte[1];
                    int n = read(one, 0, 1);
                    return n < 0 ? -1 : (one[0] & 0xff);
                }

                @Override
                public int read(byte[] b, int off, int len) throws IOException {
                    boolean unblockedByDisconnect = awaitDisconnectBounded();
                    if (unblockedByDisconnect) {
                        if (returnEofOnDisconnect) {
                            return -1;
                        }
                        throw new IOException("Socket closed");
                    }
                    throw new IOException("Fake read safety timeout");
                }

                @Override
                public void close() {
                    responseStreamClosed.set(true);
                }
            };
        }

        private boolean awaitDisconnectBounded() {
            if (disconnected.get()) {
                enteredBlock.countDown();
                return true;
            }
            CountDownLatch monitorAcquired = new CountDownLatch(1);
            Thread holder =
                    new Thread(
                            () -> {
                                synchronized (blockMonitor) {
                                    monitorAcquired.countDown();
                                    try {
                                        released.await(FAKE_BLOCK_BOUND_MS, TimeUnit.MILLISECONDS);
                                    } catch (InterruptedException ignored) {
                                        Thread.currentThread().interrupt();
                                    }
                                }
                            },
                            "test-fake-socket-holder");
            holder.setDaemon(true);
            holderThread.set(holder);
            holder.start();
            try {
                monitorAcquired.await(PROMPT_ABORT_BOUND_MS, TimeUnit.MILLISECONDS);
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
            }
            enteredBlock.countDown();
            synchronized (blockMonitor) {
                return disconnected.get();
            }
        }

        @Override
        public void connect() {}

        @Override
        public void disconnect() {
            disconnectThread.compareAndSet(null, Thread.currentThread());
            disconnectCount.incrementAndGet();
            disconnected.set(true);
            released.countDown();
        }

        @Override
        public boolean usingProxy() {
            return false;
        }

        @Override
        public String getCipherSuite() {
            return "TLS_AES_128_GCM_SHA256";
        }

        @Override
        public Certificate[] getLocalCertificates() {
            return null;
        }

        @Override
        public Certificate[] getServerCertificates() {
            return new Certificate[0];
        }
    }
}
