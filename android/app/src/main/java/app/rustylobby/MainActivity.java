package app.rustylobby;

import android.Manifest;
import android.annotation.SuppressLint;
import android.annotation.TargetApi;
import android.app.Activity;
import android.app.NativeActivity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.ComponentName;
import android.content.Intent;
import android.content.ServiceConnection;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.hardware.biometrics.BiometricManager;
import android.hardware.biometrics.BiometricPrompt;
import android.media.projection.MediaProjectionManager;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.IBinder;
import android.os.Parcel;
import android.os.PowerManager;
import android.os.RemoteException;
import android.provider.Settings;
import android.provider.OpenableColumns;
import android.security.keystore.KeyPermanentlyInvalidatedException;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import javax.crypto.Cipher;

/** The window itself is drawn by Rust. This class only reaches what Android offers to Java alone. */
public class MainActivity extends NativeActivity {
    static { System.loadLibrary("rusty_lobby"); }

    private static final int FILES = 1, SHARE = 2, MIC = 3, NOTIFY = 4, CAMERA = 5, SAVE = 6;
    private static final int MAX_FILE = 100 * 1024 * 1024;
    private int shareHeight, shareFps;
    private boolean shareAudio;

    private native void nativeInit(android.content.Context context);
    static native void nativeVisible(boolean on);
    static native void nativeMic(boolean ok);
    static native void nativeCamera(boolean ok);
    static native void nativeShare(boolean ok);
    static native void nativeFile(String name, String mime, byte[] data);
    static native void nativeProblem(String message);
    static native void nativeFinger(byte[] result, String problem);
    static native void nativeGone();
    static native void nativeOpen(String at);

    @Override protected void onCreate(Bundle state) {
        nativeInit(getApplicationContext());
        Networks.watch(this);
        StayService.channels(this);
        super.onCreate(state);
        // NativeActivity has just replaced the manifest's choice. Without this, Android opens the keyboard by itself.
        getWindow().setSoftInputMode(android.view.WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN | android.view.WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE);
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED)
            requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, NOTIFY);
        if (state == null) opened(getIntent());
    }

    @Override protected void onNewIntent(Intent i) { super.onNewIntent(i); opened(i); }

    /** A tapped notification says which message it was about. Another app could say so too, which only opens that channel. */
    private void opened(Intent i) {
        String at = i == null ? null : i.getStringExtra("open");
        if (at == null || (i.getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) != 0) return;
        i.removeExtra("open");
        nativeOpen(at);
    }

    @Override protected void onResume() { super.onResume(); resumed = true; nativeVisible(true); if (waiting != null) { Runnable r = waiting; waiting = null; r.run(); } }
    @Override protected void onStart() { super.onStart(); shown = true; bind(); }
    @Override protected void onStop() { shown = false; nativeGone(); if (!held) { unbind(); if (staying) StayService.start(this, false); } super.onStop(); }
    @Override protected void onDestroy() {
        CameraFeed.stop();
        // The other service signs in as soon as this one lets go.
        if (held && isFinishing()) HoldService.set(this, false);
        unbind();
        super.onDestroy();
    }
    @Override protected void onPause() { resumed = false; nativeVisible(false); super.onPause(); }

    byte[] seal(byte[] d) { return Keys.seal(d); }
    byte[] unseal(byte[] d) { return Keys.unseal(d); }

    private boolean resumed;
    private Runnable waiting;

    /** 0: not here. 1: only the phone's screen lock. 2: a fingerprint or a face too. */
    int fingerState() {
        if (Build.VERSION.SDK_INT < 30) return 0;
        BiometricManager m = getSystemService(BiometricManager.class);
        if (m == null || m.canAuthenticate(Keys.WHO) != BiometricManager.BIOMETRIC_SUCCESS) return 0;
        return m.canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_STRONG) == BiometricManager.BIOMETRIC_SUCCESS ? 2 : 1;
    }

    /** Wraps or unwraps the key to the sign-ins. The secure hardware does it only after a fingerprint. */
    void finger(byte[] data, boolean lock) {
        // Android refuses to ask while the window isn't in front yet.
        runOnUiThread(() -> { Runnable r = () -> askFinger(data, lock); if (resumed) r.run(); else waiting = r; });
    }

    @TargetApi(30)
    private void askFinger(byte[] data, boolean lock) {
        try {
            if (Build.VERSION.SDK_INT < 30) throw new UnsupportedOperationException();
            Cipher c = Keys.finger(lock ? null : data);
            new BiometricPrompt.Builder(this).setTitle(getString(lock ? R.string.unlock_set : R.string.unlock)).setAllowedAuthenticators(Keys.WHO).setConfirmationRequired(false).build()
                .authenticate(new BiometricPrompt.CryptoObject(c), new CancellationSignal(), getMainExecutor(), new BiometricPrompt.AuthenticationCallback() {
                    @Override public void onAuthenticationSucceeded(BiometricPrompt.AuthenticationResult r) {
                        try {
                            Cipher ok = r.getCryptoObject().getCipher();
                            byte[] out = lock ? Keys.wrap(ok, data) : ok.doFinal(data, 12, data.length - 12);
                            nativeFinger(out, null);
                            java.util.Arrays.fill(lock ? data : out, (byte) 0);
                        } catch (Exception e) { fingerFailed(e); }
                    }
                    @Override public void onAuthenticationError(int code, CharSequence m) {
                        boolean cancelled = code == BiometricPrompt.BIOMETRIC_ERROR_USER_CANCELED || code == BiometricPrompt.BIOMETRIC_ERROR_CANCELED;
                        nativeFinger(null, cancelled ? "" : String.valueOf(m));
                    }
                });
        } catch (Exception e) { fingerFailed(e); }
    }

    private void fingerFailed(Exception e) {
        android.util.Log.e("RustyLobby", "finger", e);
        nativeFinger(null, getString(e instanceof KeyPermanentlyInvalidatedException ? R.string.unlock_gone : R.string.unlock_failed));
    }

    /** Keeps what's on screen out of the list of recent apps. */
    void hideRecents(boolean on) { runOnUiThread(() -> { if (Build.VERSION.SDK_INT >= 33) setRecentsScreenshotEnabled(!on); }); }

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

    void notifyMessage(String title, String body, String at) { StayService.show(this, title, body, at); }

    private boolean staying, shown, bound, held;
    private final ServiceConnection link = new ServiceConnection() {
        @Override public void onServiceConnected(ComponentName n, IBinder b) { service = b; giveKey(); }
        @Override public void onServiceDisconnected(ComponentName n) { service = null; }
    };

    private IBinder service;
    private byte[] key;

    /** With a lock on, the service can't open the sign-ins itself. It gets the key straight from here, and never writes it down. */
    void stayKey(byte[] k) { runOnUiThread(() -> { key = k.length == 0 ? null : k; giveKey(); }); }

    private void giveKey() {
        if (service == null) return;
        Parcel p = Parcel.obtain();
        try { p.writeByteArray(key); service.transact(StayService.KEY, p, null, IBinder.FLAG_ONEWAY); }
        catch (RemoteException e) { android.util.Log.w("RustyLobby", e); }
        finally { p.recycle(); }
    }

    /** Tells the background service that the window is on screen, so it stays signed out. */
    private void bind() { if (staying && shown && !bound) bound = bindService(new Intent(this, StayService.class), link, 0); }
    private void unbind() { if (bound) unbindService(link); bound = false; }

    void stay(boolean on) {
        runOnUiThread(() -> {
            staying = on;
            if (on) { StayService.start(this, shown); bind(); } else { unbind(); StayService.stop(this); }
        });
    }

    /**
     * The app itself stays connected in the background, for plugins. The binding then stays too, which
     * keeps the background service signed out, until Android ends this process or the app is closed.
     */
    void hold(boolean on) {
        runOnUiThread(() -> {
            if (held == on) return;
            held = on;
            HoldService.set(this, on);
            if (!on && !shown) { unbind(); if (staying) StayService.start(this, false); }
        });
    }

    private byte[] saving;

    /** Asks where to put a file, then writes it there. */
    void saveFile(String name, String mime, byte[] data) {
        runOnUiThread(() -> {
            saving = data;
            Intent i = new Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType(mime).putExtra(Intent.EXTRA_TITLE, name);
            try { startActivityForResult(i, SAVE); } catch (ActivityNotFoundException e) { saving = null; nativeProblem(getString(R.string.no_files)); }
        });
    }

    private void write(Uri to, byte[] data) {
        try (java.io.OutputStream out = getContentResolver().openOutputStream(to, "wt")) { out.write(data); nativeProblem(getString(R.string.saved)); }
        catch (Exception e) { android.util.Log.w("RustyLobby", e); nativeProblem(getString(R.string.not_saved)); }
    }

    /** Without this, Android holds messages back while the phone sleeps. */
    @SuppressLint("BatteryLife")
    void allowBattery() {
        runOnUiThread(() -> {
            if (getSystemService(PowerManager.class).isIgnoringBatteryOptimizations(getPackageName())) { nativeProblem(getString(R.string.battery_done)); return; }
            try { startActivity(new Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:" + getPackageName()))); }
            catch (ActivityNotFoundException e) { startActivity(new Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)); }
        });
    }

    private boolean wantFront;

    void startCamera(boolean front) {
        wantFront = front;
        runOnUiThread(() -> {
            if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) film();
            else requestPermissions(new String[]{Manifest.permission.CAMERA}, CAMERA);
        });
    }

    private void film() { CameraFeed.start(this, wantFront); nativeCamera(true); }

    void stopCamera() { runOnUiThread(CameraFeed::stop); }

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
        boolean ok = results.length > 0 && results[0] == PackageManager.PERMISSION_GRANTED;
        if (code == MIC) nativeMic(ok);
        if (code == CAMERA) { if (ok) film(); else nativeCamera(false); }
    }

    void callStarted() {
        runOnUiThread(() -> {
            try { startForegroundService(new Intent(this, CallService.class).setAction(CallService.CALL)); }
            // Android 12 and later refuses this from the background. The call still works while the app is open.
            catch (IllegalStateException e) { android.util.Log.w("RustyLobby", e); }
        });
    }

    void callEnded() { runOnUiThread(() -> stopService(new Intent(this, CallService.class))); }

    /** A call routes its own sound, so this must not undo that. */
    void loudspeaker(boolean on) { runOnUiThread(() -> { if (CallService.running == null) CallService.routeAudio(this, on); }); }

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
        } else if (code == SAVE) {
            byte[] d = saving;
            saving = null;
            if (d != null && result == Activity.RESULT_OK && data != null && data.getData() != null) { Uri to = data.getData(); new Thread(() -> write(to, d)).start(); }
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
