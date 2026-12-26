package app.rustylobby;

import android.annotation.SuppressLint;
import android.app.Notification;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.content.res.Configuration;
import android.graphics.PixelFormat;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.AudioAttributes;
import android.media.AudioDeviceInfo;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioPlaybackCaptureConfiguration;
import android.media.AudioRecord;
import android.media.Image;
import android.media.ImageReader;
import android.media.projection.MediaProjection;
import android.media.projection.MediaProjectionManager;
import android.os.Build;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.IBinder;
import android.os.SystemClock;
import android.util.DisplayMetrics;
import android.view.Display;

/** Keeps a call alive in the background, and captures the screen while it's being shared. */
public class CallService extends Service {
    static final String CALL = "call", SHARE = "share", HANG_UP = "hangup";
    static CallService running;

    private MediaProjection projection;
    private VirtualDisplay display;
    private ImageReader reader;
    private HandlerThread thread;
    private Handler handler;
    private Image last;
    private long lastSent;
    private int maxShort, gap;
    private volatile boolean recording;

    static native void nativeFrame(java.nio.ByteBuffer data, int stride, int width, int height);
    static native void nativeAudio(short[] data, int count);
    static native void nativeShareEnded();
    static native void nativeHangUp();

    @Override public IBinder onBind(Intent i) { return null; }

    @Override public void onCreate() {
        super.onCreate();
        running = this;
        routeAudio(true);
    }

    @Override public int onStartCommand(Intent i, int flags, int id) {
        String action = i == null ? null : i.getAction();
        if (HANG_UP.equals(action)) { nativeHangUp(); return START_NOT_STICKY; }
        boolean share = SHARE.equals(action);
        try { foreground(share); }
        catch (RuntimeException e) {
            // Android refuses the microphone type without its permission, for listeners who declined it.
            if (!share) { stopSelf(); return START_NOT_STICKY; }
            nativeShareEnded();
            return START_NOT_STICKY;
        }
        if (share) startShare(i);
        return START_NOT_STICKY;
    }

    private void foreground(boolean share) {
        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP), PendingIntent.FLAG_IMMUTABLE);
        PendingIntent end = PendingIntent.getService(this, 1, new Intent(this, CallService.class).setAction(HANG_UP), PendingIntent.FLAG_IMMUTABLE);
        Notification n = new Notification.Builder(this, "call").setSmallIcon(R.drawable.ic_note).setContentTitle(getString(share ? R.string.sharing : R.string.in_call))
            .setContentIntent(open).setOngoing(true).addAction(new Notification.Action.Builder(null, getString(R.string.leave), end).build()).build();
        if (Build.VERSION.SDK_INT < 30) { startForeground(1, n); return; }
        boolean mic = checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED;
        int type = (mic ? ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE : ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK) | (share ? ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION : 0);
        startForeground(1, n, type);
    }

    private void startShare(Intent i) {
        endShare();
        maxShort = i.getIntExtra("height", 1080);
        gap = 1000 / Math.max(5, i.getIntExtra("fps", 30));
        Intent data = Build.VERSION.SDK_INT >= 33 ? i.getParcelableExtra("data", Intent.class) : i.getParcelableExtra("data");
        thread = new HandlerThread("screen");
        thread.start();
        handler = new Handler(thread.getLooper());
        try {
            projection = getSystemService(MediaProjectionManager.class).getMediaProjection(i.getIntExtra("result", 0), data);
            projection.registerCallback(new MediaProjection.Callback() {
                @Override public void onStop() { nativeShareEnded(); endShare(); }
            }, handler);
            int[] s = size();
            open(s);
            display = projection.createVirtualDisplay("Rusty Lobby", s[0], s[1], s[2], DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, reader.getSurface(), null, handler);
        } catch (RuntimeException e) {
            android.util.Log.e("RustyLobby", "screen capture", e);
            nativeShareEnded();
            endShare();
            return;
        }
        handler.postDelayed(repeat, 500);
        if (i.getBooleanExtra("audio", false) && Build.VERSION.SDK_INT >= 29) startAudio();
    }

    /** Captures at the sending size, so full-resolution frames are never copied. */
    private int[] size() {
        DisplayMetrics m = new DisplayMetrics();
        getSystemService(DisplayManager.class).getDisplay(Display.DEFAULT_DISPLAY).getRealMetrics(m);
        float k = Math.min(1f, maxShort / (float) Math.min(m.widthPixels, m.heightPixels));
        return new int[]{(int) (m.widthPixels * k) & ~1, (int) (m.heightPixels * k) & ~1, m.densityDpi};
    }

    @SuppressLint("WrongConstant")
    private void open(int[] s) {
        reader = ImageReader.newInstance(s[0], s[1], PixelFormat.RGBA_8888, 3);
        reader.setOnImageAvailableListener(r -> {
            Image im;
            try { im = r.acquireLatestImage(); } catch (IllegalStateException e) { return; }
            if (im == null) return;
            if (last != null) last.close();
            last = im;
            if (SystemClock.uptimeMillis() - lastSent >= gap - 4) push();
        }, handler);
    }

    private void push() {
        Image.Plane p = last.getPlanes()[0];
        nativeFrame(p.getBuffer(), p.getRowStride(), last.getWidth(), last.getHeight());
        lastSent = SystemClock.uptimeMillis();
    }

    /** A still screen produces no frames, so the last one is repeated for people who join late. */
    private final Runnable repeat = new Runnable() {
        @Override public void run() {
            if (last != null && SystemClock.uptimeMillis() - lastSent > 400) push();
            Handler h = handler;
            if (h != null) h.postDelayed(this, 500);
        }
    };

    @Override public void onConfigurationChanged(Configuration c) {
        super.onConfigurationChanged(c);
        Handler h = handler;
        if (h == null) return;
        // Turning the phone swaps width and height.
        h.post(() -> {
            if (display == null) return;
            int[] s = size();
            if (reader.getWidth() == s[0] && reader.getHeight() == s[1]) return;
            ImageReader old = reader;
            if (last != null) { last.close(); last = null; }
            open(s);
            display.resize(s[0], s[1], s[2]);
            display.setSurface(reader.getSurface());
            old.close();
        });
    }

    /** What games and media play. This app's own call sound isn't captured, so nobody hears an echo. */
    @SuppressLint({"MissingPermission", "NewApi"})
    private void startAudio() {
        if (checkSelfPermission(android.Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) return;
        AudioRecord rec;
        try {
            AudioPlaybackCaptureConfiguration cfg = new AudioPlaybackCaptureConfiguration.Builder(projection)
                .addMatchingUsage(AudioAttributes.USAGE_MEDIA).addMatchingUsage(AudioAttributes.USAGE_GAME).addMatchingUsage(AudioAttributes.USAGE_UNKNOWN).build();
            rec = new AudioRecord.Builder().setAudioPlaybackCaptureConfig(cfg).setBufferSizeInBytes(38400)
                .setAudioFormat(new AudioFormat.Builder().setEncoding(AudioFormat.ENCODING_PCM_16BIT).setSampleRate(48000).setChannelMask(AudioFormat.CHANNEL_IN_STEREO).build()).build();
            rec.startRecording();
        } catch (RuntimeException e) { android.util.Log.w("RustyLobby", "no sound with the screen", e); return; }
        recording = true;
        new Thread(() -> {
            short[] buf = new short[1920];
            while (recording) {
                int n = rec.read(buf, 0, buf.length);
                if (n < 0) break;
                if (n > 0) nativeAudio(buf, n);
            }
            rec.stop();
            rec.release();
        }, "screen-audio").start();
    }

    static void stopShare() {
        CallService s = running;
        Handler h = s == null ? null : s.handler;
        if (h != null) h.post(s::endShare);
    }

    private synchronized void endShare() {
        recording = false;
        Handler h = handler;
        handler = null;
        if (h != null) h.removeCallbacksAndMessages(null);
        if (display != null) { display.release(); display = null; }
        if (last != null) { last.close(); last = null; }
        if (reader != null) { reader.close(); reader = null; }
        MediaProjection p = projection;
        projection = null;
        if (p != null) p.stop();
        if (thread != null) { thread.quitSafely(); thread = null; }
    }

    /** Calls start on the loudspeaker unless something is plugged in or paired. */
    private void routeAudio(boolean on) { routeAudio(this, on); }

    static void routeAudio(Context c, boolean on) {
        AudioManager am = c.getSystemService(AudioManager.class);
        am.setMode(on ? AudioManager.MODE_IN_COMMUNICATION : AudioManager.MODE_NORMAL);
        if (Build.VERSION.SDK_INT >= 31) {
            if (!on) { am.clearCommunicationDevice(); return; }
            AudioDeviceInfo pick = null;
            for (AudioDeviceInfo d : am.getAvailableCommunicationDevices()) {
                int t = d.getType();
                if (t == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER && pick == null) pick = d;
                if (t == AudioDeviceInfo.TYPE_WIRED_HEADSET || t == AudioDeviceInfo.TYPE_WIRED_HEADPHONES || t == AudioDeviceInfo.TYPE_USB_HEADSET || t == AudioDeviceInfo.TYPE_BLUETOOTH_SCO || t == AudioDeviceInfo.TYPE_BLE_HEADSET) pick = d;
            }
            if (pick != null) am.setCommunicationDevice(pick);
        } else {
            boolean headset = false;
            for (AudioDeviceInfo d : am.getDevices(AudioManager.GET_DEVICES_OUTPUTS)) {
                int t = d.getType();
                headset |= t == AudioDeviceInfo.TYPE_WIRED_HEADSET || t == AudioDeviceInfo.TYPE_WIRED_HEADPHONES || t == AudioDeviceInfo.TYPE_USB_HEADSET || t == AudioDeviceInfo.TYPE_BLUETOOTH_SCO;
            }
            am.setSpeakerphoneOn(on && !headset);
        }
    }

    @Override public void onDestroy() {
        endShare();
        routeAudio(false);
        running = null;
        super.onDestroy();
    }
}
