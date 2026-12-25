package app.rustylobby;

import android.Manifest;
import android.app.Activity;
import android.app.NativeActivity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.media.projection.MediaProjectionManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.OpenableColumns;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;

/** The window itself is drawn by Rust. This class only reaches what Android offers to Java alone. */
public class MainActivity extends NativeActivity {
    static { System.loadLibrary("rusty_lobby"); }

    private static final int FILES = 1, SHARE = 2, MIC = 3, NOTIFY = 4;
    private static final int MAX_FILE = 100 * 1024 * 1024;
    private int shareHeight, shareFps, noteId = 100;
    private boolean shareAudio;

    private native void nativeInit(android.content.Context context);
    static native void nativeVisible(boolean on);
    static native void nativeMic(boolean ok);
    static native void nativeShare(boolean ok);
    static native void nativeFile(String name, String mime, byte[] data);
    static native void nativeProblem(String message);

    @Override protected void onCreate(Bundle state) {
        nativeInit(getApplicationContext());
        NotificationManager nm = getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel("messages", getString(R.string.channel_messages), NotificationManager.IMPORTANCE_HIGH));
        nm.createNotificationChannel(new NotificationChannel("call", getString(R.string.channel_call), NotificationManager.IMPORTANCE_LOW));
        super.onCreate(state);
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED)
            requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, NOTIFY);
    }

    @Override protected void onResume() { super.onResume(); nativeVisible(true); }
    @Override protected void onPause() { nativeVisible(false); super.onPause(); }

    private static javax.crypto.SecretKey vaultKey() throws Exception {
        java.security.KeyStore ks = java.security.KeyStore.getInstance("AndroidKeyStore");
        ks.load(null);
        if (ks.containsAlias("vault")) return (javax.crypto.SecretKey) ks.getKey("vault", null);
        javax.crypto.KeyGenerator g = javax.crypto.KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        g.init(new KeyGenParameterSpec.Builder("vault", KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT)
            .setKeySize(256).setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build());
        return g.generateKey();
    }

    /** The IV, then the encrypted key. Null when the phone's key storage fails. */
    byte[] seal(byte[] data) {
        try {
            javax.crypto.Cipher c = javax.crypto.Cipher.getInstance("AES/GCM/NoPadding");
            c.init(javax.crypto.Cipher.ENCRYPT_MODE, vaultKey());
            byte[] iv = c.getIV(), body = c.doFinal(data), out = new byte[12 + body.length];
            if (iv.length != 12) return null;
            System.arraycopy(iv, 0, out, 0, 12);
            System.arraycopy(body, 0, out, 12, body.length);
            return out;
        } catch (Exception e) { android.util.Log.e("RustyLobby", "seal", e); return null; }
    }

    byte[] unseal(byte[] data) {
        try {
            javax.crypto.Cipher c = javax.crypto.Cipher.getInstance("AES/GCM/NoPadding");
            c.init(javax.crypto.Cipher.DECRYPT_MODE, vaultKey(), new javax.crypto.spec.GCMParameterSpec(128, data, 0, 12));
            return c.doFinal(data, 12, data.length - 12);
        } catch (Exception e) { android.util.Log.e("RustyLobby", "unseal", e); return null; }
    }

    void toBackground() { runOnUiThread(() -> moveTaskToBack(true)); }

    void openUrl(String url) {
        runOnUiThread(() -> {
            try { startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)).addCategory(Intent.CATEGORY_BROWSABLE)); }
            catch (ActivityNotFoundException e) { nativeProblem(getString(R.string.no_browser)); }
        });
    }

    void copy(String text) {
        runOnUiThread(() -> getSystemService(ClipboardManager.class).setPrimaryClip(ClipData.newPlainText("", text)));
    }

    void notifyMessage(String title, String body) {
        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP), PendingIntent.FLAG_IMMUTABLE);
        Notification n = new Notification.Builder(this, "messages").setSmallIcon(R.drawable.ic_note).setContentTitle(title).setContentText(body)
            .setStyle(new Notification.BigTextStyle().bigText(body)).setContentIntent(open).setAutoCancel(true).build();
        // Hidden without a word if the person turned notifications off.
        getSystemService(NotificationManager.class).notify(noteId = 100 + (noteId - 99) % 40, n);
    }

    void pickFiles() {
        runOnUiThread(() -> {
            Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*").putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
            try { startActivityForResult(i, FILES); } catch (ActivityNotFoundException e) { nativeProblem(getString(R.string.no_files)); }
        });
    }

    void askMic() {
        runOnUiThread(() -> {
            if (checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED) nativeMic(true);
            else requestPermissions(new String[]{Manifest.permission.RECORD_AUDIO}, MIC);
        });
    }

    @Override public void onRequestPermissionsResult(int code, String[] names, int[] results) {
        if (code == MIC) nativeMic(results.length > 0 && results[0] == PackageManager.PERMISSION_GRANTED);
    }

    void callStarted() {
        runOnUiThread(() -> {
            try { startForegroundService(new Intent(this, CallService.class).setAction(CallService.CALL)); }
            // Android 12 and later refuses this from the background. The call still works while the app is open.
            catch (IllegalStateException e) { android.util.Log.w("RustyLobby", e); }
        });
    }

    void callEnded() { runOnUiThread(() -> stopService(new Intent(this, CallService.class))); }

    void startShare(int height, int fps, boolean audio) {
        shareHeight = height; shareFps = fps; shareAudio = audio;
        runOnUiThread(() -> startActivityForResult(getSystemService(MediaProjectionManager.class).createScreenCaptureIntent(), SHARE));
    }

    void stopShare() { CallService.stopShare(); }

    @Override protected void onActivityResult(int code, int result, Intent data) {
        super.onActivityResult(code, result, data);
        if (code == SHARE) {
            boolean ok = result == Activity.RESULT_OK && data != null;
            if (ok) {
                Intent i = new Intent(this, CallService.class).setAction(CallService.SHARE).putExtra("result", result).putExtra("data", data)
                    .putExtra("height", shareHeight).putExtra("fps", shareFps).putExtra("audio", shareAudio);
                try { startForegroundService(i); } catch (IllegalStateException e) { ok = false; }
            }
            nativeShare(ok);
        } else if (code == FILES && result == Activity.RESULT_OK && data != null) {
            java.util.ArrayList<Uri> uris = new java.util.ArrayList<>();
            if (data.getClipData() != null) for (int i = 0; i < Math.min(10, data.getClipData().getItemCount()); i++) uris.add(data.getClipData().getItemAt(i).getUri());
            else if (data.getData() != null) uris.add(data.getData());
            new Thread(() -> { for (Uri u : uris) read(u); }).start();
        }
    }

    private void read(Uri uri) {
        String name = "file", mime = getContentResolver().getType(uri);
        try (Cursor c = getContentResolver().query(uri, new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst() && !c.isNull(0)) name = c.getString(0);
        } catch (RuntimeException ignored) { }
        try (InputStream in = getContentResolver().openInputStream(uri)) {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buf = new byte[65536];
            for (int n; (n = in.read(buf)) > 0; ) {
                out.write(buf, 0, n);
                if (out.size() > MAX_FILE) { nativeProblem(getString(R.string.too_big, name)); return; }
            }
            nativeFile(name, mime == null ? "application/octet-stream" : mime, out.toByteArray());
        } catch (Exception | OutOfMemoryError e) { nativeProblem(getString(R.string.unreadable, name)); }
    }
}
