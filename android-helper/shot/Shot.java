package org.androidcontroller.shot;

import android.graphics.Bitmap;
import android.graphics.ColorSpace;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.hardware.HardwareBuffer;
import android.media.Image;
import android.media.ImageReader;
import android.os.Build;
import android.os.IBinder;
import android.os.Looper;
import android.view.Surface;

import java.io.BufferedOutputStream;
import java.io.FileDescriptor;
import java.io.FileOutputStream;
import java.io.OutputStream;
import java.lang.reflect.Method;

/**
 * A screenshot that includes secure windows (apps that set FLAG_SECURE to
 * block screenshots), at the display's full resolution, written to stdout as
 * a PNG. Run by Test Bed over ADB as the shell user:
 *
 *   CLASSPATH=/data/local/tmp/test-bed-shot.jar app_process / org.androidcontroller.shot.Shot
 *
 * Up to Android 11 the shell user may create a secure virtual display (as
 * scrcpy's mirror does), which shows secure windows: one frame of it, at the
 * screen's own size, is the screenshot. A direct capture is refused there
 * whenever a secure window is visible ("FB is protected"). Newer Android
 * refuses both to the shell user; the direct capture is still tried. If
 * nothing works this exits non-zero and Test Bed falls back to `screencap`.
 */
public final class Shot {
    private Shot() {}

    public static void main(String[] args) {
        try {
            Bitmap bitmap = capture();
            if (bitmap == null) {
                System.err.println("no capture method worked on Android " + Build.VERSION.SDK_INT);
                System.exit(2);
            }
            if (bitmap.getConfig() == Bitmap.Config.HARDWARE) {
                bitmap = bitmap.copy(Bitmap.Config.ARGB_8888, false);
            }
            OutputStream out = new BufferedOutputStream(new FileOutputStream(FileDescriptor.out), 1 << 16);
            if (!bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)) {
                System.err.println("PNG encoding failed");
                System.exit(3);
            }
            out.flush();
            System.exit(0);
        } catch (Throwable t) {
            t.printStackTrace();
            System.exit(1);
        }
    }

    private static Bitmap capture() {
        int sdk = Build.VERSION.SDK_INT;
        if (sdk <= 30) {
            Bitmap b = tryVirtualDisplay();
            if (b != null) return b;
        }
        if (sdk >= 34) {
            Bitmap b = tryCapture("android.window.ScreenCapture");
            if (b != null) return b;
        }
        if (sdk >= 31) {
            Bitmap b = tryCapture("android.view.SurfaceControl");
            if (b != null) return b;
        }
        if (sdk >= 29) {
            Bitmap b = tryLegacy();
            if (b != null) return b;
        }
        return null;
    }

    /** Android 12+: captureDisplay(DisplayCaptureArgs) with secure layers. */
    private static Bitmap tryCapture(String owner) {
        try {
            IBinder token = displayToken();
            if (token == null) return null;
            Class<?> cls = Class.forName(owner);
            Class<?> argsCls = Class.forName(owner + "$DisplayCaptureArgs");
            Class<?> builderCls = Class.forName(owner + "$DisplayCaptureArgs$Builder");
            Object builder = builderCls.getConstructor(IBinder.class).newInstance(token);
            Method secure = findMethod(builderCls, "setCaptureSecureLayers", boolean.class);
            secure.invoke(builder, true);
            Object captureArgs = builderCls.getMethod("build").invoke(builder);
            Object buffer = cls.getMethod("captureDisplay", argsCls).invoke(null, captureArgs);
            if (buffer == null) return null;
            return (Bitmap) buffer.getClass().getMethod("asBitmap").invoke(buffer);
        } catch (Throwable t) {
            System.err.println(owner + ": " + t);
            return null;
        }
    }

    /** Android 10 and 11: screenshotToBufferWithSecureLayersUnsafe. */
    private static Bitmap tryLegacy() {
        try {
            IBinder token = displayToken();
            if (token == null) return null;
            Class<?> sc = Class.forName("android.view.SurfaceControl");
            Method m = sc.getMethod("screenshotToBufferWithSecureLayersUnsafe",
                    IBinder.class, Rect.class, int.class, int.class, boolean.class, int.class);
            // 0x0 = the display's own size; rotation 0 as screencap asks.
            Object shot = m.invoke(null, token, new Rect(), 0, 0, false, 0);
            if (shot == null) return null;
            Object graphicBuffer = shot.getClass().getMethod("getGraphicBuffer").invoke(shot);
            ColorSpace space = ColorSpace.get(ColorSpace.Named.SRGB);
            try {
                Object s = shot.getClass().getMethod("getColorSpace").invoke(shot);
                if (s instanceof ColorSpace) space = (ColorSpace) s;
            } catch (Throwable ignored) {
            }
            HardwareBuffer hb = (HardwareBuffer) HardwareBuffer.class
                    .getMethod("createFromGraphicBuffer", graphicBuffer.getClass())
                    .invoke(null, graphicBuffer);
            return Bitmap.wrapHardwareBuffer(hb, space);
        } catch (Throwable t) {
            System.err.println("legacy: " + t);
            return null;
        }
    }

    /**
     * A secure virtual display showing the built-in one's layers, into an
     * ImageReader: its first frame.
     */
    private static Bitmap tryVirtualDisplay() {
        IBinder display = null;
        ImageReader reader = null;
        Class<?> sc;
        try {
            sc = Class.forName("android.view.SurfaceControl");
        } catch (Throwable t) {
            return null;
        }
        try {
            if (Looper.myLooper() == null) Looper.prepareMainLooper();
            Object dmg = Class.forName("android.hardware.display.DisplayManagerGlobal").getMethod("getInstance").invoke(null);
            Object info = dmg.getClass().getMethod("getDisplayInfo", int.class).invoke(dmg, 0);
            Class<?> ic = info.getClass();
            // The logical size is the current orientation's, so the picture is upright.
            int w = ic.getField("logicalWidth").getInt(info);
            int h = ic.getField("logicalHeight").getInt(info);
            int layerStack = ic.getField("layerStack").getInt(info);

            reader = ImageReader.newInstance(w, h, PixelFormat.RGBA_8888, 2);
            display = (IBinder) sc.getMethod("createDisplay", String.class, boolean.class).invoke(null, "test-bed-shot", true);
            Rect rect = new Rect(0, 0, w, h);
            sc.getMethod("openTransaction").invoke(null);
            try {
                sc.getMethod("setDisplaySurface", IBinder.class, Surface.class).invoke(null, display, reader.getSurface());
                sc.getMethod("setDisplayProjection", IBinder.class, int.class, Rect.class, Rect.class).invoke(null, display, 0, rect, rect);
                sc.getMethod("setDisplayLayerStack", IBinder.class, int.class).invoke(null, display, layerStack);
            } finally {
                sc.getMethod("closeTransaction").invoke(null);
            }

            Image image = null;
            long deadline = System.currentTimeMillis() + 3000;
            while (image == null && System.currentTimeMillis() < deadline) {
                Thread.sleep(30);
                image = reader.acquireLatestImage();
            }
            if (image == null) {
                System.err.println("virtual display: no frame");
                return null;
            }
            try {
                Image.Plane plane = image.getPlanes()[0];
                int pixelStride = plane.getPixelStride();
                int rowStride = plane.getRowStride();
                int padded = rowStride / pixelStride;
                Bitmap wide = Bitmap.createBitmap(padded, h, Bitmap.Config.ARGB_8888);
                wide.copyPixelsFromBuffer(plane.getBuffer());
                return padded == w ? wide : Bitmap.createBitmap(wide, 0, 0, w, h);
            } finally {
                image.close();
            }
        } catch (Throwable t) {
            System.err.println("virtual display: " + t);
            return null;
        } finally {
            if (display != null) {
                try {
                    sc.getMethod("destroyDisplay", IBinder.class).invoke(null, display);
                } catch (Throwable ignored) {
                }
            }
            if (reader != null) reader.close();
        }
    }

    /** The built-in display's token. */
    private static IBinder displayToken() throws Exception {
        Class<?> sc = Class.forName("android.view.SurfaceControl");
        try {
            return (IBinder) sc.getMethod("getInternalDisplayToken").invoke(null);
        } catch (NoSuchMethodException ignored) {
        }
        try {
            long[] ids = (long[]) sc.getMethod("getPhysicalDisplayIds").invoke(null);
            if (ids != null && ids.length > 0) {
                return (IBinder) sc.getMethod("getPhysicalDisplayToken", long.class).invoke(null, ids[0]);
            }
        } catch (NoSuchMethodException ignored) {
        }
        // Android 14+: DisplayControl lives in services.jar.
        Class<?> factory = Class.forName("com.android.internal.os.ClassLoaderFactory");
        Method create = factory.getDeclaredMethod("createClassLoader", String.class, String.class, String.class,
                ClassLoader.class, int.class, boolean.class, String.class);
        ClassLoader loader = (ClassLoader) create.invoke(null, "/system/framework/services.jar", null, null,
                ClassLoader.getSystemClassLoader(), 0, true, null);
        Class<?> dc = loader.loadClass("com.android.server.display.DisplayControl");
        Method load = Runtime.class.getDeclaredMethod("loadLibrary0", Class.class, String.class);
        load.setAccessible(true);
        load.invoke(Runtime.getRuntime(), dc, "android_servers");
        long[] ids = (long[]) dc.getMethod("getPhysicalDisplayIds").invoke(null);
        if (ids == null || ids.length == 0) return null;
        return (IBinder) dc.getMethod("getPhysicalDisplayToken", long.class).invoke(null, ids[0]);
    }

    private static Method findMethod(Class<?> c, String name, Class<?>... params) throws NoSuchMethodException {
        for (Class<?> k = c; k != null; k = k.getSuperclass()) {
            try {
                Method m = k.getDeclaredMethod(name, params);
                m.setAccessible(true);
                return m;
            } catch (NoSuchMethodException ignored) {
            }
        }
        throw new NoSuchMethodException(name);
    }
}
