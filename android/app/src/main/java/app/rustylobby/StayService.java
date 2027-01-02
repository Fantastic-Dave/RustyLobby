package app.rustylobby;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Binder;
import android.os.Build;
import android.os.IBinder;
import android.os.Parcel;
import android.os.Process;
import android.os.RemoteException;

/**
 * Notifications without the window. Runs in a small process of its own, which signs in and does nothing
 * else. While the window is on screen it's bound to this service, and this side stays signed out.
 */
public class StayService extends Service {
    static { System.loadLibrary("rusty_lobby"); }

    /** The window is on screen. Android also clears this if the window's process dies. */
    private boolean bound;

    /** 0: nothing to do. 1: running. 2: the app has to be unlocked first. */
    private native int nativeWatch(String dir, byte[] key);
    private static native void nativeUnwatch();

    /** `shown`: the window is on screen and about to bind. */
    static void start(Context c, boolean shown) {
        try { c.startForegroundService(new Intent(c, StayService.class).putExtra("shown", shown)); }
        // Android can refuse this from the background. It starts with the next opening instead.
        catch (IllegalStateException | SecurityException e) { android.util.Log.w("RustyLobby", e); }
    }

    static void stop(Context c) { c.stopService(new Intent(c, StayService.class)); }

    static final int KEY = 1;
    /** Opens the sign-ins when there's a fingerprint or password lock. Only ever in memory. */
    private volatile byte[] key;
    private final Binder link = new Binder() {
        @Override protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) throws RemoteException {
            if (code != KEY || getCallingUid() != Process.myUid()) return super.onTransact(code, data, reply, flags);
            key = data.createByteArray();
            return true;
        }
    };

    private void watch() {
        Networks.watch(this);
        int r = nativeWatch(getFilesDir().getPath(), key);
        // After a restart of the phone nobody has unlocked the app yet, and messages would just stop.
        if (r == 2) show(this, getString(R.string.app_name), getString(R.string.open_me), "");
        if (r != 1) stopSelf();
    }

    @Override public IBinder onBind(Intent i) { bound = true; nativeUnwatch(); return link; }
    @Override public void onRebind(Intent i) { bound = true; nativeUnwatch(); }
    @Override public boolean onUnbind(Intent i) { bound = false; watch(); return true; }

    /** The quiet notification Android asks for in return for staying awake. */
    static Notification steady(Context c) {
        channels(c);
        PendingIntent open = PendingIntent.getActivity(c, 0, new Intent(c, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP), PendingIntent.FLAG_IMMUTABLE);
        return new Notification.Builder(c, "stay").setSmallIcon(R.drawable.ic_note).setContentTitle(c.getString(R.string.connected)).setContentIntent(open).setOngoing(true).setShowWhen(false).build();
    }

    @Override public int onStartCommand(Intent i, int flags, int id) {
        Notification n = steady(this);
        try {
            if (Build.VERSION.SDK_INT >= 34) startForeground(2, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
            else startForeground(2, n);
        } catch (RuntimeException e) { android.util.Log.w("RustyLobby", e); stopSelf(); return START_NOT_STICKY; }
        if (!bound && (i == null || !i.getBooleanExtra("shown", false))) watch();
        return START_STICKY;
    }

    static void channels(Context c) {
        NotificationManager nm = c.getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel("messages", c.getString(R.string.channel_messages), NotificationManager.IMPORTANCE_HIGH));
        nm.createNotificationChannel(new NotificationChannel("call", c.getString(R.string.channel_call), NotificationManager.IMPORTANCE_LOW));
        nm.createNotificationChannel(new NotificationChannel("stay", c.getString(R.string.channel_stay), NotificationManager.IMPORTANCE_MIN));
    }

    private static int last = 99;

    /** `at`: the message it's about, which a tap opens. */
    static synchronized void show(Context c, String title, String body, String at) {
        last = 100 + (last - 99) % 40;
        Intent i = new Intent(c, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        if (!at.isEmpty()) i.putExtra("open", at);
        // Its own number, or Android would give every notification the same place to go.
        PendingIntent open = PendingIntent.getActivity(c, last, i, PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        // What a message says stays off the lock screen unless the person allows that in Android's settings.
        Notification hidden = new Notification.Builder(c, "messages").setSmallIcon(R.drawable.ic_note).setContentTitle(c.getString(R.string.new_message)).build();
        Notification n = new Notification.Builder(c, "messages").setSmallIcon(R.drawable.ic_note).setContentTitle(title).setContentText(body)
            .setStyle(new Notification.BigTextStyle().bigText(body)).setContentIntent(open).setAutoCancel(true).setVisibility(Notification.VISIBILITY_PRIVATE).setPublicVersion(hidden).build();
        // Hidden without a word if the person turned notifications off.
        c.getSystemService(NotificationManager.class).notify(last, n);
    }

    // Called from Rust, by the same names as on the window.
    byte[] seal(byte[] d) { return Keys.seal(d); }
    byte[] unseal(byte[] d) { return Keys.unseal(d); }
    void notifyMessage(String title, String body, String at) { show(this, title, body, at); }

    @Override public void onDestroy() { nativeUnwatch(); super.onDestroy(); }

    /** After the phone restarts or the app updates. */
    public static class Boot extends BroadcastReceiver {
        @Override public void onReceive(Context c, Intent i) {
            String a = i.getAction();
            if (Intent.ACTION_BOOT_COMPLETED.equals(a) || Intent.ACTION_MY_PACKAGE_REPLACED.equals(a)) StayService.start(c, false);
        }
    }
}
