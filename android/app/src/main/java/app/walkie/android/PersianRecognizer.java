// SPDX-License-Identifier: GPL-3.0-or-later
package app.walkie.android;

import android.content.Context;
import android.content.res.AssetManager;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.Closeable;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileNotFoundException;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.zip.GZIPInputStream;

/**
 * Offline Persian speech recognizer backed by Walkie's pinned native tinyasr library.
 *
 * <p>Call {@link #transcribe(Context, short[], int)} from a background thread with mono 16 kHz
 * signed PCM16 samples. No audio is retained across calls and no network access is performed.
 */
public final class PersianRecognizer {

    private static final String NATIVE_LIB = "walkie_asr";
    private static final String MODEL_CACHE_SUBDIR = "walkie-asr/tinyasr-169abbc-fa-v2";

    // Pinned to tinyasr rev 169abbc3984a909935e89b4b538fa70844863233 (decompressed payloads).
    private static final ModelSpec ASR_MODEL = new ModelSpec(
            "models/fa.tzf",
            "models/fa.tzf.gz",
            "fa.tzf",
            "a80a02ad9ebf8d07b44ab748f7117a76406dab060b4db24d919095e4aab18d8e",
            40_114_515L);

    private static final ModelSpec VAD_MODEL = new ModelSpec(
            "models/silero_vad.onnx",
            "models/silero_vad.onnx.gz",
            "silero_vad.onnx",
            "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31",
            2_204_103L);

    private static final int IO_BUFFER_BYTES = 64 * 1024;
    private static final char[] HEX_DIGITS = "0123456789abcdef".toCharArray();

    private static final Object LOCK = new Object();
    private static boolean nativeLibraryLoaded;
    private static boolean initialized;

    private PersianRecognizer() {
    }

    /**
     * Transcribes mono 16 kHz signed PCM16 audio into Persian text completely offline.
     *
     * <p>This is a blocking CPU-bound call and must be invoked off the main thread.
     *
     * @param context Android context used to locate bundled model assets and private cache storage.
     * @param pcm     Mono 16 kHz signed 16-bit PCM sample buffer. Not retained after return.
     * @param count   Number of valid samples in {@code pcm}, from index 0 to {@code count - 1}.
     * @return Recognized Persian transcript (empty string when no speech is detected).
     * @throws Exception if arguments are invalid, model extraction/verification fails, or native
     *                   recognition reports an error.
     */
    public static String transcribe(Context context, short[] pcm, int count) throws Exception {
        if (context == null) {
            throw new IllegalArgumentException("context must not be null");
        }
        if (pcm == null) {
            throw new IllegalArgumentException("pcm must not be null");
        }
        if (count < 0 || count > pcm.length) {
            throw new IllegalArgumentException(
                    "count out of range: " + count + " for pcm length " + pcm.length);
        }
        if (count == 0) {
            return "";
        }

        Context appContext = context.getApplicationContext();
        Context effectiveContext = appContext != null ? appContext : context;

        synchronized (LOCK) {
            ensureInitializedLocked(effectiveContext);
            String result = nativeTranscribe(pcm, count);
            return result != null ? result : "";
        }
    }

    static File[] prepareModels(Context context, boolean forceReextract) throws IOException {
        if (context == null) {
            throw new IllegalArgumentException("context must not be null");
        }
        Context appContext = context.getApplicationContext();
        Context effectiveContext = appContext != null ? appContext : context;
        synchronized (LOCK) {
            return prepareModelsLocked(effectiveContext, forceReextract);
        }
    }

    private static void ensureInitializedLocked(Context context) throws IOException {
        if (initialized) {
            return;
        }
        if (!nativeLibraryLoaded) {
            System.loadLibrary(NATIVE_LIB);
            nativeLibraryLoaded = true;
        }

        File[] models = prepareModelsLocked(context, false);
        try {
            nativeInit(models[0].getAbsolutePath(), models[1].getAbsolutePath());
        } catch (RuntimeException firstFailure) {
            // Self-heal once if local model files became corrupted between check and native load.
            try {
                models = prepareModelsLocked(context, true);
                nativeInit(models[0].getAbsolutePath(), models[1].getAbsolutePath());
            } catch (IOException | RuntimeException retryFailure) {
                retryFailure.addSuppressed(firstFailure);
                throw retryFailure;
            }
        }

        initialized = true;
    }

    private static File[] prepareModelsLocked(Context context, boolean forceReextract)
            throws IOException {
        File modelDir = resolveModelCacheDir(context);
        AssetManager assets = context.getAssets();
        if (assets == null) {
            throw new IllegalStateException("Context AssetManager is unavailable");
        }

        File asrFile = ensureExtractedModel(assets, modelDir, ASR_MODEL, forceReextract);
        File vadFile = ensureExtractedModel(assets, modelDir, VAD_MODEL, forceReextract);
        return new File[] { asrFile, vadFile };
    }

    private static File resolveModelCacheDir(Context context) throws IOException {
        File base = context.getNoBackupFilesDir();
        if (base == null) {
            base = context.getFilesDir();
        }
        if (base == null) {
            throw new IOException("Private app storage directory is unavailable");
        }
        File dir = new File(base, MODEL_CACHE_SUBDIR);
        if (!dir.isDirectory() && !dir.mkdirs() && !dir.isDirectory()) {
            throw new IOException("Failed to create model directory: " + dir.getAbsolutePath());
        }
        return dir;
    }

    private static File ensureExtractedModel(
            AssetManager assets,
            File modelDir,
            ModelSpec spec,
            boolean forceReextract) throws IOException {
        File target = new File(modelDir, spec.fileName);
        if (!forceReextract && isValidCachedFile(target, spec)) {
            return target;
        }

        // Remove any corrupt/stale target and legacy hash markers before staging a fresh copy.
        deleteQuietly(target);
        deleteQuietly(new File(modelDir, "." + spec.fileName + ".gz.sha256"));

        File tempFile = new File(modelDir, spec.fileName + ".part");
        deleteQuietly(tempFile);

        boolean moved = false;
        try {
            MessageDigest sha256 = newSha256();
            long totalBytes = 0L;
            String sourcePath;

            try (OpenedAsset asset = openModelStream(assets, spec);
                 OutputStream out = new BufferedOutputStream(
                         new FileOutputStream(tempFile), IO_BUFFER_BYTES)) {
                sourcePath = asset.assetPath;
                byte[] buffer = new byte[IO_BUFFER_BYTES];
                int read;
                while ((read = asset.stream.read(buffer)) != -1) {
                    totalBytes += read;
                    if (totalBytes > spec.expectedBytes) {
                        throw new IOException(
                                "Model asset exceeds expected size for " + sourcePath
                                        + " (expected " + spec.expectedBytes + " bytes)");
                    }
                    sha256.update(buffer, 0, read);
                    out.write(buffer, 0, read);
                }
                out.flush();
            }

            if (totalBytes != spec.expectedBytes) {
                throw new IOException(
                        "Unexpected decompressed size for " + sourcePath
                                + " (expected " + spec.expectedBytes + ", got " + totalBytes + ")");
            }

            String actualSha256 = toLowerHex(sha256.digest());
            if (!spec.expectedSha256.equals(actualSha256)) {
                throw new IOException(
                        "Model SHA-256 mismatch for " + sourcePath
                                + " (expected " + spec.expectedSha256
                                + ", got " + actualSha256 + ")");
            }

            moveReplacing(tempFile.toPath(), target.toPath());
            moved = true;
            return target;
        } finally {
            if (!moved) {
                deleteQuietly(tempFile);
            }
        }
    }

    private static OpenedAsset openModelStream(AssetManager assets, ModelSpec spec)
            throws IOException {
        try {
            InputStream raw = assets.open(spec.unpackedAssetPath);
            if (raw == null) {
                throw new IOException("AssetManager returned null stream for " + spec.unpackedAssetPath);
            }
            try {
                return new OpenedAsset(
                        spec.unpackedAssetPath,
                        new BufferedInputStream(raw, IO_BUFFER_BYTES));
            } catch (RuntimeException | Error e) {
                closeQuietly(raw);
                throw e;
            }
        } catch (FileNotFoundException unpackedMissing) {
            InputStream rawGz;
            try {
                rawGz = assets.open(spec.gzipAssetPath);
            } catch (FileNotFoundException gzMissing) {
                FileNotFoundException combined = new FileNotFoundException(
                        "Missing bundled model asset: tried "
                                + spec.unpackedAssetPath
                                + " and "
                                + spec.gzipAssetPath);
                combined.addSuppressed(unpackedMissing);
                combined.addSuppressed(gzMissing);
                throw combined;
            }
            if (rawGz == null) {
                throw new IOException("AssetManager returned null stream for " + spec.gzipAssetPath);
            }
            try {
                BufferedInputStream buffered = new BufferedInputStream(rawGz, IO_BUFFER_BYTES);
                return new OpenedAsset(
                        spec.gzipAssetPath,
                        new GZIPInputStream(buffered, IO_BUFFER_BYTES));
            } catch (IOException | RuntimeException | Error e) {
                closeQuietly(rawGz);
                throw e;
            }
        }
    }

    private static boolean isValidCachedFile(File target, ModelSpec spec) {
        if (!target.isFile() || target.length() != spec.expectedBytes) {
            return false;
        }
        MessageDigest sha256 = newSha256();
        long totalRead = 0L;
        byte[] buffer = new byte[IO_BUFFER_BYTES];
        try (InputStream in = new BufferedInputStream(
                new FileInputStream(target), IO_BUFFER_BYTES)) {
            int read;
            while ((read = in.read(buffer)) != -1) {
                totalRead += read;
                if (totalRead > spec.expectedBytes) {
                    return false;
                }
                sha256.update(buffer, 0, read);
            }
        } catch (IOException ignored) {
            return false;
        }
        return totalRead == spec.expectedBytes
                && spec.expectedSha256.equals(toLowerHex(sha256.digest()));
    }

    private static MessageDigest newSha256() {
        try {
            return MessageDigest.getInstance("SHA-256");
        } catch (NoSuchAlgorithmException e) {
            throw new IllegalStateException("SHA-256 MessageDigest is unavailable", e);
        }
    }

    private static void moveReplacing(Path source, Path target) throws IOException {
        try {
            Files.move(
                    source,
                    target,
                    StandardCopyOption.REPLACE_EXISTING,
                    StandardCopyOption.ATOMIC_MOVE);
        } catch (AtomicMoveNotSupportedException ignored) {
            Files.move(source, target, StandardCopyOption.REPLACE_EXISTING);
        }
    }

    private static void closeQuietly(Closeable closeable) {
        if (closeable != null) {
            try {
                closeable.close();
            } catch (IOException ignored) {
                // Best-effort close on error path.
            }
        }
    }

    private static void deleteQuietly(File file) {
        if (file != null && file.exists()) {
            // Best-effort cleanup of stale staging/corrupt cache files.
            //noinspection ResultOfMethodCallIgnored
            file.delete();
        }
    }

    private static String toLowerHex(byte[] bytes) {
        char[] out = new char[bytes.length * 2];
        for (int i = 0; i < bytes.length; i++) {
            int v = bytes[i] & 0xFF;
            out[i * 2] = HEX_DIGITS[v >>> 4];
            out[i * 2 + 1] = HEX_DIGITS[v & 0x0F];
        }
        return new String(out);
    }

    private static final class ModelSpec {
        final String unpackedAssetPath;
        final String gzipAssetPath;
        final String fileName;
        final String expectedSha256;
        final long expectedBytes;

        ModelSpec(
                String unpackedAssetPath,
                String gzipAssetPath,
                String fileName,
                String expectedSha256,
                long expectedBytes) {
            this.unpackedAssetPath = unpackedAssetPath;
            this.gzipAssetPath = gzipAssetPath;
            this.fileName = fileName;
            this.expectedSha256 = expectedSha256;
            this.expectedBytes = expectedBytes;
        }
    }

    private static final class OpenedAsset implements Closeable {
        final String assetPath;
        final InputStream stream;

        OpenedAsset(String assetPath, InputStream stream) {
            this.assetPath = assetPath;
            this.stream = stream;
        }

        @Override
        public void close() throws IOException {
            stream.close();
        }
    }

    private static native void nativeInit(String asrPath, String vadPath);

    private static native String nativeTranscribe(short[] pcm, int count);
}
