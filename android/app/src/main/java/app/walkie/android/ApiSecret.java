package app.walkie.android;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import java.util.Arrays;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/** Store only ciphertext in preferences. Never transfer a token to a different endpoint. */
final class ApiSecret {
    private static final String STORE = "AndroidKeyStore";
    private static final String ALIAS = "walkie.api.v1";
    private ApiSecret() {}

    static synchronized SecretKey key(boolean create) throws Exception {
        KeyStore store = KeyStore.getInstance(STORE);
        store.load(null);
        SecretKey key = (SecretKey) store.getKey(ALIAS, null);
        if (key != null) return key;
        if (!create) throw new GeneralSecurityException();
        KeyGenerator generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE);
        generator.init(new KeyGenParameterSpec.Builder(ALIAS,
                KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256).build());
        return generator.generateKey();
    }

    static String seal(SecretKey key, String endpoint, String token) throws GeneralSecurityException {
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.ENCRYPT_MODE, key);
        cipher.updateAAD(endpoint.getBytes(StandardCharsets.UTF_8));
        byte[] raw = token.getBytes(StandardCharsets.UTF_8);
        try {
            return Base64.encodeToString(cipher.getIV(), Base64.NO_WRAP) + "."
                    + Base64.encodeToString(cipher.doFinal(raw), Base64.NO_WRAP);
        } finally {
            Arrays.fill(raw, (byte) 0);
        }
    }

    static String open(SecretKey key, String endpoint, String sealed) throws GeneralSecurityException {
        int split = sealed.indexOf('.');
        if (split <= 0) throw new GeneralSecurityException();
        Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(Cipher.DECRYPT_MODE, key, new GCMParameterSpec(128,
                Base64.decode(sealed.substring(0, split), Base64.NO_WRAP)));
        cipher.updateAAD(endpoint.getBytes(StandardCharsets.UTF_8));
        byte[] raw = cipher.doFinal(Base64.decode(sealed.substring(split + 1), Base64.NO_WRAP));
        try {
            return new String(raw, StandardCharsets.UTF_8);
        } finally {
            Arrays.fill(raw, (byte) 0);
        }
    }
}
