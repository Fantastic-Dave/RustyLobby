package app.rustylobby;

import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;

/**
 * Keeps the app itself awake in the background while a plugin's network or a chat log needs it. Plugins
 * run nowhere else, so nothing has to sign in again, or loses a log, each time the window goes.
 */
public class HoldService extends Service {
    static void set(Context c, boolean on) {
        Intent i = new Intent(c, HoldService.class);
        if (!on) { c.stopService(i); return; }
        try { c.startForegroundService(i); }
        // Android can refuse this from the background. It starts with the next opening instead.
        catch (IllegalStateException | SecurityException e) { android.util.Log.w("RustyLobby", e); }
    }

    @Override public IBinder onBind(Intent i) { return null; }

    @Override public int onStartCommand(Intent i, int flags, int id) {
        try {
            // The same notification as the other service, so there's only ever one.
            if (Build.VERSION.SDK_INT >= 34) startForeground(2, StayService.steady(this), ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE);
            else startForeground(2, StayService.steady(this));
        } catch (RuntimeException e) { android.util.Log.w("RustyLobby", e); stopSelf(); }
        // Without the window's process there's nothing to hold.
        return START_NOT_STICKY;
    }

    @Override public void onTaskRemoved(Intent i) { stopSelf(); }
}
