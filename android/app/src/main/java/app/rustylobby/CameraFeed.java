package app.rustylobby;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.Context;
import android.graphics.ImageFormat;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCaptureSession;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraDevice;
import android.hardware.camera2.CameraManager;
import android.hardware.camera2.CaptureRequest;
import android.media.Image;
import android.media.ImageReader;
import android.os.Handler;
import android.os.HandlerThread;
import android.util.Range;
import android.util.Size;
import android.view.Surface;
import java.nio.ByteBuffer;
import java.util.Collections;

/** Takes pictures from one camera while it's being sent, and hands them to Rust. */
final class CameraFeed {
    static native void nativePicture(ByteBuffer y, ByteBuffer u, ByteBuffer v, int yStride, int cStride, int step, int width, int height, int turn);
    static native void nativeLost(String why);

    private static CameraFeed now;

    private final Activity act;
    private final HandlerThread thread = new HandlerThread("camera");
    private final Handler handler;
    private CameraDevice device;
    private ImageReader reader;
    private volatile boolean closed;
    private int sensor;
    private boolean front;

    static synchronized void start(Activity a, boolean front) {
        stop();
        now = new CameraFeed(a);
        now.open(front);
    }

    static synchronized void stop() {
        if (now != null) now.close();
        now = null;
    }

    private CameraFeed(Activity a) {
        act = a;
        thread.start();
        handler = new Handler(thread.getLooper());
    }

    @SuppressLint("MissingPermission")
    private void open(boolean wantFront) {
        CameraManager cm = (CameraManager) act.getSystemService(Context.CAMERA_SERVICE);
        try {
            String id = null;
            for (String c : cm.getCameraIdList()) {
                Integer f = cm.getCameraCharacteristics(c).get(CameraCharacteristics.LENS_FACING);
                boolean match = f != null && f == (wantFront ? CameraCharacteristics.LENS_FACING_FRONT : CameraCharacteristics.LENS_FACING_BACK);
                if (id == null || match) id = c;
                if (match) break;
            }
            if (id == null) { lost(R.string.no_camera); return; }
            CameraCharacteristics cc = cm.getCameraCharacteristics(id);
            Integer so = cc.get(CameraCharacteristics.SENSOR_ORIENTATION), f = cc.get(CameraCharacteristics.LENS_FACING);
            sensor = so == null ? 0 : so;
            front = f != null && f == CameraCharacteristics.LENS_FACING_FRONT;
            Size s = pick(cc);
            if (s == null) { lost(R.string.no_camera); return; }
            Range<Integer> fps = rate(cc);
            reader = ImageReader.newInstance(s.getWidth(), s.getHeight(), ImageFormat.YUV_420_888, 3);
            reader.setOnImageAvailableListener(this::picture, handler);
            cm.openCamera(id, new CameraDevice.StateCallback() {
                @Override public void onOpened(CameraDevice d) {
                    if (closed) { d.close(); return; }
                    device = d;
                    run(fps);
                }
                // Another app took it, or this one left the screen.
                @Override public void onDisconnected(CameraDevice d) { d.close(); lost(R.string.camera_taken); }
                @Override public void onError(CameraDevice d, int e) { d.close(); lost(e == ERROR_CAMERA_IN_USE || e == ERROR_MAX_CAMERAS_IN_USE ? R.string.camera_busy : R.string.camera_failed); }
            }, handler);
        } catch (CameraAccessException e) {
            lost(e.getReason() == CameraAccessException.CAMERA_DISABLED ? R.string.camera_off : R.string.camera_failed);
        } catch (RuntimeException e) {
            android.util.Log.e("RustyLobby", "camera", e);
            lost(R.string.camera_failed);
        }
    }

    /** The size closest to 720p. Bigger ones would only be shrunk again. */
    private static Size pick(CameraCharacteristics cc) {
        android.hardware.camera2.params.StreamConfigurationMap m = cc.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP);
        Size[] all = m == null ? null : m.getOutputSizes(ImageFormat.YUV_420_888);
        Size best = null;
        int score = Integer.MAX_VALUE;
        if (all != null) for (Size s : all) {
            int off = Math.abs(s.getHeight() - 720) + Math.abs(s.getWidth() - 1280);
            if (off < score) { score = off; best = s; }
        }
        return best;
    }

    /** Up to 30 a second, and slower in the dark where the camera allows it. */
    private static Range<Integer> rate(CameraCharacteristics cc) {
        Range<Integer>[] all = cc.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES);
        Range<Integer> best = null;
        if (all != null) for (Range<Integer> r : all)
            if (r.getUpper() == 30 && (best == null || r.getLower() < best.getLower())) best = r;
        return best;
    }

    @SuppressWarnings("deprecation")
    private void run(Range<Integer> fps) {
        try {
            Surface out = reader.getSurface();
            CaptureRequest.Builder b = device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD);
            b.addTarget(out);
            if (fps != null) b.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, fps);
            device.createCaptureSession(Collections.singletonList(out), new CameraCaptureSession.StateCallback() {
                @Override public void onConfigured(CameraCaptureSession s) {
                    if (closed) return;
                    try { s.setRepeatingRequest(b.build(), null, handler); } catch (CameraAccessException | IllegalStateException e) { lost(R.string.camera_failed); }
                }
                @Override public void onConfigureFailed(CameraCaptureSession s) { lost(R.string.camera_failed); }
            }, handler);
        } catch (CameraAccessException | IllegalStateException e) { lost(R.string.camera_failed); }
    }

    private void picture(ImageReader r) {
        Image im;
        try { im = r.acquireLatestImage(); } catch (IllegalStateException e) { return; }
        if (im == null) return;
        try {
            if (closed) return;
            Image.Plane[] p = im.getPlanes();
            nativePicture(p[0].getBuffer(), p[1].getBuffer(), p[2].getBuffer(), p[0].getRowStride(), p[1].getRowStride(), p[1].getPixelStride(), im.getWidth(), im.getHeight(), turn());
        } finally { im.close(); }
    }

    /** How far the picture has to turn clockwise to be upright, as the phone is held now. */
    @SuppressWarnings("deprecation")
    private int turn() {
        int phone = act.getWindowManager().getDefaultDisplay().getRotation() * 90;
        return front ? (sensor + phone) % 360 : (sensor - phone + 360) % 360;
    }

    private void lost(int why) {
        if (closed) return;
        nativeLost(act.getString(why));
        handler.post(this::close);
    }

    private synchronized void close() {
        if (closed) return;
        closed = true;
        handler.post(() -> {
            if (device != null) device.close();
            if (reader != null) reader.close();
            thread.quitSafely();
        });
    }
}
