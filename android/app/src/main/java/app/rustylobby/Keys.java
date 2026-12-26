package app.rustylobby;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/** The key that opens the saved sign-ins. It's made in the phone's secure hardware and can't leave it. */
final class Keys {
    private static SecretKey vaultKey() throws Exception {
        java.security.KeyStore ks = java.security.KeyStore.getInstance("AndroidKeyStore");
        ks.load(null);
        if (ks.containsAlias("vault")) return (SecretKey) ks.getKey("vault", null);
        KeyGenerator g = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        g.init(new KeyGenParameterSpec.Builder("vault", KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
            .setKeySize(256).setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build());
        return g.generateKey();
    }

    static final int WHO = android.hardware.biometrics.BiometricManager.Authenticators.BIOMETRIC_STRONG | android.hardware.biometrics.BiometricManager.Authenticators.DEVICE_CREDENTIAL;

    /**
     * For the fingerprint lock: a key that works once, right after a fingerprint, face or the phone's screen lock.
     * `wrapped` is null to lock, which makes a new key and is only done while there's no lock, and otherwise what to unlock.
     */
    @android.annotation.TargetApi(30)
    static Cipher finger(byte[] wrapped) throws Exception {
        java.security.KeyStore ks = java.security.KeyStore.getInstance("AndroidKeyStore");
        ks.load(null);
        Cipher c = Cipher.getInstance("AES/GCM/NoPadding");
        if (wrapped != null) {
            SecretKey k = (SecretKey) ks.getKey("finger", null);
            if (k == null) throw new android.security.keystore.KeyPermanentlyInvalidatedException();
            c.init(Cipher.DECRYPT_MODE, k, new GCMParameterSpec(128, wrapped, 0, 12));
            return c;
        }
        KeyGenerator g = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        g.init(new KeyGenParameterSpec.Builder("finger", KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
            .setKeySize(256).setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setUserAuthenticationRequired(true)
            .setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG | KeyProperties.AUTH_DEVICE_CREDENTIAL).build());
        c.init(Cipher.ENCRYPT_MODE, g.generateKey());
        return c;
    }

    static byte[] wrap(Cipher c, byte[] data) throws Exception {
        byte[] iv = c.getIV(), body = c.doFinal(data), out = new byte[12 + body.length];
        if (iv.length != 12) throw new java.security.GeneralSecurityException("unexpected IV");
        System.arraycopy(iv, 0, out, 0, 12);
        System.arraycopy(body, 0, out, 12, body.length);
        return out;
    }

    /** The IV, then the encrypted key. Null when the phone's key storage fails. */
    static byte[] seal(byte[] data) {
        try {
            Cipher c = Cipher.getInstance("AES/GCM/NoPadding");
            c.init(Cipher.ENCRYPT_MODE, vaultKey());
            return wrap(c, data);
        } catch (Exception e) { android.util.Log.e("RustyLobby", "seal", e); return null; }
    }

    static byte[] unseal(byte[] data) {
        try {
            Cipher c = Cipher.getInstance("AES/GCM/NoPadding");
            c.init(Cipher.DECRYPT_MODE, vaultKey(), new GCMParameterSpec(128, data, 0, 12));
            return c.doFinal(data, 12, data.length - 12);
        } catch (Exception e) { android.util.Log.e("RustyLobby", "unseal", e); return null; }
    }
}
