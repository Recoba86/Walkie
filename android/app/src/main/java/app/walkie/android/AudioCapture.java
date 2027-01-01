package app.walkie.android;

import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.MediaRecorder;
import android.os.Process;
import java.util.Arrays;

/**
 * In-memory 16 kHz mono signed 16-bit PCM microphone capture with a strict duration cap.
 *
 * <p>Audio never touches disk or logs. Internal buffers are zeroed immediately upon completion,
 * cancellation, or error.
 */
final class AudioCapture {

    static final int SAMPLE_RATE_HZ = 16_000;
    static final int CHANNEL_CONFIG = AudioFormat.CHANNEL_IN_MONO;
    static final int AUDIO_ENCODING = AudioFormat.ENCODING_PCM_16BIT;
    static final int MIN_SAMPLES = SAMPLE_RATE_HZ / 5; // 200 ms minimum meaningful utterance

    private static final int INITIAL_CAPACITY_SAMPLES = SAMPLE_RATE_HZ * 4; // 4 seconds initial buffer
    private static final int READ_CHUNK_SAMPLES = 800; // 50 ms chunks for responsive metering & stop

    interface Listener {
        void onAmplitude(long sessionId, float normalizedLevel);

        void onCaptured(long sessionId, short[] pcm, int count, boolean reachedMaxDuration);

        void onCaptureError(long sessionId);
    }

    private final long sessionId;
    private final int maxSamples;
    private final Listener listener;
    private final Object recordLock = new Object();

    private AudioRecord audioRecord;
    private volatile int audioSessionId = -1;

    private volatile boolean finishRequested = false;
    private volatile boolean cancelled = false;
    private volatile boolean started = false;

    AudioCapture(long sessionId, int maxDurationSeconds, Listener listener) {
        if (maxDurationSeconds <= 0) {
            throw new IllegalArgumentException("maxDurationSeconds must be positive");
        }
        this.sessionId = sessionId;
        this.maxSamples = SAMPLE_RATE_HZ * maxDurationSeconds;
        this.listener = listener;
    }

    /**
     * Initializes and starts microphone recording.
     *
     * @return the underlying {@link AudioRecord} audio session id on success, or {@code -1} on failure.
     * @throws SecurityException if {@code RECORD_AUDIO} permission is missing or revoked.
     */
    int start() throws SecurityException {
        synchronized (recordLock) {
            if (started || cancelled) {
                return -1;
            }
            int minBufBytes = AudioRecord.getMinBufferSize(SAMPLE_RATE_HZ, CHANNEL_CONFIG, AUDIO_ENCODING);
            if (minBufBytes <= 0) {
                return -1;
            }
            int bufferBytes = Math.max(minBufBytes * 2, SAMPLE_RATE_HZ / 2); // >= 250 ms ring buffer

            AudioRecord record = createAudioRecord(MediaRecorder.AudioSource.VOICE_RECOGNITION, bufferBytes);
            if (record == null) {
                record = createAudioRecord(MediaRecorder.AudioSource.MIC, bufferBytes);
            }
            if (record == null) {
                return -1;
            }

            try {
                record.startRecording();
                if (record.getRecordingState() != AudioRecord.RECORDSTATE_RECORDING) {
                    safeRelease(record);
                    return -1;
                }
            } catch (IllegalStateException e) {
                safeRelease(record);
                return -1;
            } catch (SecurityException e) {
                safeRelease(record);
                throw e;
            }

            final AudioRecord activeRecord = record;
            this.audioRecord = activeRecord;
            this.audioSessionId = activeRecord.getAudioSessionId();
            this.started = true;

            Thread worker = new Thread(() -> runCaptureLoop(activeRecord), "walkie-audio-capture");
            worker.setDaemon(true);
            try {
                worker.start();
            } catch (RuntimeException | Error e) {
                this.audioRecord = null;
                this.audioSessionId = -1;
                this.started = false;
                safeRelease(activeRecord);
                throw e;
            }
            return this.audioSessionId;
        }
    }

    long getSessionId() {
        return sessionId;
    }

    int getAudioSessionId() {
        return audioSessionId;
    }

    /**
     * Requests a graceful stop so captured PCM is delivered to {@link Listener#onCaptured}.
     */
    void finish() {
        finishRequested = true;
        stopHardwareRecord();
    }

    /**
     * Requests immediate abort and discards all buffered audio without notifying completion.
     */
    void cancel() {
        cancelled = true;
        stopHardwareRecord();
    }

    private void stopHardwareRecord() {
        synchronized (recordLock) {
            AudioRecord record = this.audioRecord;
            if (record != null) {
                try {
                    if (record.getRecordingState() == AudioRecord.RECORDSTATE_RECORDING) {
                        record.stop();
                    }
                } catch (IllegalStateException ignored) {
                    // Already stopped or released.
                }
            }
        }
    }

    private AudioRecord createAudioRecord(int source, int bufferBytes) throws SecurityException {
        AudioFormat format = new AudioFormat.Builder()
                .setEncoding(AUDIO_ENCODING)
                .setSampleRate(SAMPLE_RATE_HZ)
                .setChannelMask(CHANNEL_CONFIG)
                .build();
        AudioRecord record = null;
        try {
            record = new AudioRecord.Builder()
                    .setAudioSource(source)
                    .setAudioFormat(format)
                    .setBufferSizeInBytes(bufferBytes)
                    .build();
            if (record.getState() != AudioRecord.STATE_INITIALIZED) {
                safeRelease(record);
                return null;
            }
            return record;
        } catch (IllegalArgumentException | UnsupportedOperationException e) {
            if (record != null) {
                safeRelease(record);
            }
            return null;
        }
    }

    private void runCaptureLoop(AudioRecord record) {
        Process.setThreadPriority(Process.THREAD_PRIORITY_AUDIO);

        short[] storage = new short[Math.min(INITIAL_CAPACITY_SAMPLES, maxSamples)];
        short[] chunk = new short[READ_CHUNK_SAMPLES];
        int totalSamples = 0;
        boolean readError = false;
        boolean reachedMax = false;

        try {
            while (!cancelled && !finishRequested && totalSamples < maxSamples) {
                int remaining = maxSamples - totalSamples;
                int toRead = Math.min(chunk.length, remaining);
                int read = record.read(chunk, 0, toRead, AudioRecord.READ_BLOCKING);
                if (cancelled) {
                    break;
                }

                if (read > 0) {
                    if (totalSamples + read > storage.length) {
                        int newCapacity = Math.min(maxSamples, Math.max(storage.length * 2, totalSamples + read));
                        short[] expanded = Arrays.copyOf(storage, newCapacity);
                        Arrays.fill(storage, (short) 0);
                        storage = expanded;
                    }
                    System.arraycopy(chunk, 0, storage, totalSamples, read);
                    totalSamples += read;

                    if (!cancelled && !finishRequested && listener != null) {
                        listener.onAmplitude(sessionId, computeNormalizedLevel(chunk, read));
                    }
                    if (totalSamples >= maxSamples) {
                        reachedMax = true;
                        break;
                    }
                } else if (read == 0) {
                    if (cancelled || finishRequested) {
                        break;
                    }
                    if (record.getRecordingState() != AudioRecord.RECORDSTATE_RECORDING) {
                        readError = true;
                        break;
                    }
                } else {
                    if (!cancelled && !finishRequested) {
                        readError = true;
                    }
                    break;
                }
            }
        } catch (RuntimeException e) {
            if (!cancelled && !finishRequested) {
                readError = true;
            }
        } finally {
            synchronized (recordLock) {
                if (this.audioRecord == record) {
                    this.audioRecord = null;
                    this.audioSessionId = -1;
                }
            }
            safeRelease(record);
            Arrays.fill(chunk, (short) 0);

            if (cancelled) {
                Arrays.fill(storage, (short) 0);
            } else if (readError) {
                Arrays.fill(storage, (short) 0);
                if (listener != null) {
                    listener.onCaptureError(sessionId);
                }
            } else if (listener == null) {
                Arrays.fill(storage, (short) 0);
            } else {
                short[] result;
                if (storage.length == totalSamples) {
                    result = storage;
                } else {
                    result = Arrays.copyOf(storage, totalSamples);
                    Arrays.fill(storage, (short) 0);
                }
                try {
                    listener.onCaptured(sessionId, result, totalSamples, reachedMax);
                } catch (RuntimeException | Error e) {
                    Arrays.fill(result, (short) 0);
                    throw e;
                }
            }
        }
    }

    private static float computeNormalizedLevel(short[] samples, int count) {
        if (count <= 0) {
            return 0f;
        }
        double sumSquares = 0.0;
        for (int i = 0; i < count; i++) {
            double s = samples[i] / 32768.0;
            sumSquares += s * s;
        }
        double rms = Math.sqrt(sumSquares / count);
        if (rms <= 0.002) {
            return 0f;
        }
        // Map roughly -54 dBFS..0 dBFS onto 0..1 for natural visual voice response.
        double db = 20.0 * Math.log10(rms);
        double normalized = (db + 54.0) / 48.0;
        if (normalized < 0.0) {
            return 0f;
        }
        if (normalized > 1.0) {
            return 1f;
        }
        return (float) normalized;
    }

    private static void safeRelease(AudioRecord record) {
        try {
            if (record.getRecordingState() == AudioRecord.RECORDSTATE_RECORDING) {
                record.stop();
            }
        } catch (IllegalStateException ignored) {
            // Already stopped.
        }
        try {
            record.release();
        } catch (RuntimeException ignored) {
            // Already released.
        }
    }
}
