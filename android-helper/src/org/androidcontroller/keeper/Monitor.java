package org.androidcontroller.keeper;

import android.content.Context;
import android.content.Intent;
import android.media.MediaCodec;
import android.media.MediaCodecList;
import android.media.MediaFormat;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.os.Handler;
import android.os.Looper;
import android.util.DisplayMetrics;
import android.util.Log;
import android.view.Surface;
import android.view.WindowManager;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.EOFException;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Monitor mode: this phone shows a display of the PC (crates/ac-monitor).
 *
 * <p>The PC connects through {@code adb forward} to a local socket that only
 * adb's shell user may use, and opens two connections. The first message on
 * each is {@code {"role": ...}}. A "control" connection stays open while the
 * phone is online and carries JSON both ways, in {@link Proto} framing. A
 * "video" connection carries H.264 from the PC, each frame as a big-endian u64
 * (bit 62 = keyframe, low bits = pts) and u32 size, then the Annex-B bytes.
 *
 * <p>Files go both ways on the control connection when the PC says so in
 * "start" ({@code "files": true}), in base64 chunks; the messages are listed
 * in crates/ac-device/src/manager/display_files.rs.
 */
final class Monitor {
    // Keeps the pre-rename name: the PC app connects to it.
    static final String SOCKET = "test-bed-multi-monitor";
    /** A press of the phone's button waits this long for the PC to answer. */
    private static final long REQUEST_VALID_MS = 60_000;
    private static final int SHELL_UID = 2000;
    private static final int MAX_FRAME = 16 << 20;
    private static final long KEY_FLAG = 1L << 62;
    private static final long PTS_MASK = (1L << 62) - 1;
    private static final long SURFACE_WAIT_MS = 10_000;
    private static final int INPUT_TIMEOUT_US = 100_000;
    private static final int OUTPUT_TIMEOUT_US = 50_000;
    /** Raw bytes per file chunk: the JSON stays well under the PC's 1 MiB cap. */
    private static final int FILE_CHUNK = 128 * 1024;
    private static final long PROGRESS_EVERY_MS = 250;

    private static final Handler main = new Handler(Looper.getMainLooper());
    /** One thread, so a touch's down, moves and up reach the PC in order. */
    private static final ExecutorService sender = Executors.newSingleThreadExecutor();
    private static final Set<DataOutputStream> controls = Collections.newSetFromMap(new ConcurrentHashMap<>());
    private static LocalServerSocket server;
    private static Context app;
    private static volatile boolean active;
    private static volatile boolean portrait;
    private static volatile boolean viewOnly;
    private static volatile String status = "";
    private static volatile long requestedAt;
    /** The PC screen a pending request asked to mirror, or null for a new screen. */
    private static volatile String requestedMirror;
    private static volatile MonitorActivity activity;
    /** The PC's own screens, left to right, which this phone may mirror. */
    private static volatile String[] outputs = new String[0];
    /** The picture's size, so the screen can keep its shape. */
    private static volatile int videoW, videoH;
    private static final Object surfaceLock = new Object();
    private static Surface surface;

    /** The PC that started the display (files and folders are its), and whether it takes files. */
    private static volatile DataOutputStream activeOut;
    private static volatile boolean files;
    /** Sends files one after another, so touches still get through between chunks. */
    private static final ExecutorService fileWork = Executors.newSingleThreadExecutor();
    /** Moves received files into Downloads, off the connection's thread. */
    private static final ExecutorService saveWork = Executors.newSingleThreadExecutor();
    private static final AtomicLong nextFileId = new AtomicLong(1);
    /** Files coming from the PC, by id. */
    private static final Map<Long, Taking> taking = new ConcurrentHashMap<>();
    /** Files on their way, each way (main thread). */
    private static int sending, receiving;

    private static final class Taking {
        final String name;
        final long size;
        final File file;
        final FileOutputStream out;
        long done, shownAt;

        Taking(String name, long size, File file) throws IOException {
            this.name = name;
            this.size = size;
            this.file = file;
            this.out = new FileOutputStream(file);
        }
    }

    private Monitor() {}

    // ---- what the rest of the app asks ----------------------------------------------

    static boolean active() {
        return active;
    }

    static boolean portrait() {
        return portrait;
    }

    static boolean viewOnly() {
        return viewOnly;
    }

    static String status() {
        return status;
    }

    static String[] outputs() {
        return outputs;
    }

    static int videoWidth() {
        return videoW;
    }

    static int videoHeight() {
        return videoH;
    }

    /** Asks the PC for its screens again (they come in an "outputs" message). */
    static void requestOutputs() {
        sendAll(Proto.obj("op", "list_outputs"));
    }

    /** Shows the PC's screen {@code name} here, its pointer driven by touch. */
    static void userMirror(Context c, String name) {
        Keeper.turnOn(c);
        requestedAt = System.currentTimeMillis();
        requestedMirror = name;
        setStatus("Waiting for the PC…");
        sendAll(Proto.obj("op", "monitor_request", "on", true, "mirror", name));
    }

    /** Typing on the phone's keyboard, for the PC. */
    static void sendText(String text) {
        if (!text.isEmpty()) sendAll(Proto.obj("op", "text", "text", text));
    }

    static void sendKey(String key) {
        sendAll(Proto.obj("op", "key", "key", key));
    }

    // ---- files ---------------------------------------------------------------------------

    /** The PC showing here takes and gives files (Test Bed 2.5.4+). */
    static boolean filesSupported() {
        return files && target() != null;
    }

    private static DataOutputStream target() {
        DataOutputStream a = activeOut;
        if (a != null && controls.contains(a)) return a;
        for (DataOutputStream o : controls) return o;
        return null;
    }

    private static void sendActive(JSONObject o) {
        sender.execute(() -> {
            DataOutputStream out = target();
            if (out == null) return;
            try {
                Proto.write(out, o);
            } catch (IOException e) {
                Log.d(Keeper.TAG, "monitor control: " + e);
            }
        });
    }

    /** Lists folder {@code dir} on the PC (home if empty), or its subfolder {@code name}. */
    static void listFiles(long id, String dir, String name) {
        // A null name is left out.
        sendActive(Proto.obj("op", "list_files", "id", id, "dir", dir, "name", name));
    }

    /** Asks the PC for file {@code name} of {@code dir}; it lands in Downloads. */
    static void takeFile(String dir, String name) {
        receiving++;
        renderTransfer();
        sendActive(Proto.obj("op", "take_file", "id", nextFileId.getAndIncrement(), "dir", dir, "name", name));
    }

    /** Sends these files to the PC's Downloads folder. */
    static void sendFiles(Context c, List<android.net.Uri> uris) {
        android.content.ContentResolver cr = c.getApplicationContext().getContentResolver();
        sending += uris.size();
        renderTransfer();
        for (android.net.Uri u : uris) fileWork.execute(() -> sendOne(cr, u));
    }

    private static void sendOne(android.content.ContentResolver cr, android.net.Uri u) {
        String name = "file";
        long size = -1;
        try (android.database.Cursor q = cr.query(u, new String[] {android.provider.OpenableColumns.DISPLAY_NAME,
                android.provider.OpenableColumns.SIZE}, null, null, null)) {
            if (q != null && q.moveToFirst()) {
                if (q.getString(0) != null) name = q.getString(0);
                if (!q.isNull(1)) size = q.getLong(1);
            } else if (u.getLastPathSegment() != null) {
                name = u.getLastPathSegment();
            }
        } catch (RuntimeException ignored) {
            // the name stays "file"
        }
        name = Saved.safeName(name);
        long id = nextFileId.getAndIncrement();
        DataOutputStream out = target();
        boolean begun = false;
        try {
            if (out == null) throw new IOException("the PC isn't connected");
            try (InputStream in = cr.openInputStream(u)) {
                if (in == null) throw new IOException("can't open it");
                Proto.write(out, Proto.obj("op", "file_begin", "id", id, "name", name, "size", size));
                begun = true;
                byte[] buf = new byte[FILE_CHUNK];
                long done = 0, shownAt = 0;
                while (true) {
                    int n = readFull(in, buf);
                    if (n <= 0) break;
                    String data = android.util.Base64.encodeToString(buf, 0, n, android.util.Base64.NO_WRAP);
                    Proto.write(out, Proto.obj("op", "file_data", "id", id, "data", data));
                    done += n;
                    long now = System.currentTimeMillis();
                    if (now - shownAt >= PROGRESS_EVERY_MS) {
                        shownAt = now;
                        progress(true, name, done, size);
                    }
                }
                Proto.write(out, Proto.obj("op", "file_end", "id", id));
            }
            // The PC answers with "file_saved" or "file_failed".
        } catch (IOException | RuntimeException e) {
            if (begun && out != null) {
                try {
                    Proto.write(out, Proto.obj("op", "file_cancel", "id", id));
                } catch (IOException ignored) {
                    // the connection is gone
                }
            }
            String n = name;
            main.post(() -> {
                sending = Math.max(0, sending - 1);
                renderTransfer();
                notice("Couldn't send " + n + ": " + e.getMessage());
            });
        }
    }

    private static int readFull(InputStream in, byte[] buf) throws IOException {
        int got = 0;
        while (got < buf.length) {
            int n = in.read(buf, got, buf.length - got);
            if (n < 0) break;
            got += n;
        }
        return got;
    }

    /** File messages from the PC (connection thread). */
    private static void fileMessage(JSONObject m) {
        long id = m.optLong("id");
        String name = m.optString("name");
        String error = m.optString("error");
        switch (m.optString("op")) {
            case "listing":
                main.post(() -> {
                    MonitorActivity a = activity;
                    if (a != null) a.onListing(id, m);
                });
                break;
            case "file_saved":
                main.post(() -> {
                    sending = Math.max(0, sending - 1);
                    renderTransfer();
                    notice("Sent " + name + " to the PC: " + m.optString("path"));
                });
                break;
            case "file_failed":
                main.post(() -> {
                    sending = Math.max(0, sending - 1);
                    renderTransfer();
                    notice("Couldn't send " + name + ": " + error);
                });
                break;
            case "take_begin":
                try {
                    File dir = new File(app.getCacheDir(), "monitor-take");
                    if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("no room on this phone");
                    taking.put(id, new Taking(Saved.safeName(name), m.optLong("size", -1), new File(dir, Long.toString(id))));
                } catch (IOException e) {
                    takeFailed(name, e.getMessage());
                }
                break;
            case "take_data": {
                Taking t = taking.get(id);
                if (t == null) break;
                try {
                    byte[] b = android.util.Base64.decode(m.optString("data"), android.util.Base64.DEFAULT);
                    t.out.write(b);
                    t.done += b.length;
                    long now = System.currentTimeMillis();
                    if (now - t.shownAt >= PROGRESS_EVERY_MS) {
                        t.shownAt = now;
                        progress(false, t.name, t.done, t.size);
                    }
                } catch (IOException | IllegalArgumentException e) {
                    dropTaking(id);
                    takeFailed(t.name, e.getMessage());
                }
                break;
            }
            case "take_end": {
                Taking t = taking.remove(id);
                if (t == null) break;
                saveWork.execute(() -> {
                    String msg;
                    try {
                        t.out.close();
                        msg = "Received " + t.name + " from the PC: " + Saved.download(app, t.file, t.name);
                    } catch (IOException | RuntimeException e) {
                        msg = "Couldn't save " + t.name + ": " + e.getMessage();
                    } finally {
                        //noinspection ResultOfMethodCallIgnored
                        t.file.delete();
                    }
                    String text = msg;
                    main.post(() -> {
                        receiving = Math.max(0, receiving - 1);
                        renderTransfer();
                        notice(text);
                    });
                });
                break;
            }
            case "take_failed":
                dropTaking(id);
                takeFailed(name, error);
                break;
            default:
                break;
        }
    }

    private static void takeFailed(String name, String why) {
        main.post(() -> {
            receiving = Math.max(0, receiving - 1);
            renderTransfer();
            notice("Couldn't receive " + name + ": " + why);
        });
    }

    private static void dropTaking(long id) {
        Taking t = taking.remove(id);
        if (t == null) return;
        try {
            t.out.close();
        } catch (IOException ignored) {
            // deleted next
        }
        //noinspection ResultOfMethodCallIgnored
        t.file.delete();
    }

    /** The PC went away: files still on their way won't arrive. */
    private static void filesLost() {
        for (Long id : taking.keySet()) dropTaking(id);
        main.post(() -> {
            int lost = sending + receiving;
            if (lost == 0) return;
            sending = receiving = 0;
            renderTransfer();
            notice((lost == 1 ? "A file transfer" : lost + " file transfers") + " stopped: the PC's connection dropped");
        });
    }

    private static void progress(boolean out, String name, long done, long total) {
        main.post(() -> {
            int waiting = (out ? sending : receiving) - 1;
            String pct = total > 0 ? " · " + done * 100 / total + "%" : "";
            String more = waiting > 0 ? " (+" + waiting + ")" : "";
            MonitorActivity a = activity;
            if (a != null && sending + receiving > 0) a.onTransfer((out ? "Sending " : "Receiving ") + name + pct + more);
        });
    }

    /** Main thread. */
    private static void renderTransfer() {
        MonitorActivity a = activity;
        if (a == null) return;
        if (sending + receiving == 0) a.onTransfer("");
        else a.onTransfer(sending > 0 ? "Sending…" : "Receiving…");
    }

    /** On the screen if it is showing, a toast otherwise (main thread). */
    private static void notice(String text) {
        MonitorActivity a = activity;
        if (a != null) a.notice(text);
        else if (app != null) android.widget.Toast.makeText(app, text, android.widget.Toast.LENGTH_LONG).show();
    }

    static boolean pcConnected() {
        return !controls.isEmpty();
    }

    /** One line for the app's screen. */
    static String statusLine() {
        if (active) return "Showing the PC";
        if (requestPending()) return "Waiting for the PC… open Test Bed and press Reconnect";
        return pcConnected() ? "Ready" : "Test Bed is not connected";
    }

    private static boolean requestPending() {
        return requestedAt != 0 && System.currentTimeMillis() - requestedAt < REQUEST_VALID_MS;
    }

    /** The phone's button: asks the PC to start, or tells it to stop. */
    static void userToggle(Context c, boolean on) {
        Keeper.turnOn(c); // the PC cannot answer without it
        requestedMirror = null;
        if (on) {
            requestedAt = System.currentTimeMillis();
            setStatus("Waiting for the PC…");
            sendAll(Proto.obj("op", "monitor_request", "on", true));
        } else {
            requestedAt = 0;
            sendAll(Proto.obj("op", "monitor_request", "on", false));
            stopLocally();
        }
    }

    static void sendTouch(JSONObject touch) {
        sendAll(touch);
    }

    static void askKeyframe() {
        sendAll(Proto.obj("op", "keyframe"));
    }

    private static void sendAll(JSONObject o) {
        sender.execute(() -> {
            for (DataOutputStream out : controls) {
                try {
                    Proto.write(out, o);
                } catch (IOException e) {
                    Log.d(Keeper.TAG, "monitor control: " + e);
                }
            }
        });
    }

    // ---- the screen ---------------------------------------------------------------------

    static void attach(MonitorActivity a) {
        activity = a;
        a.onStatus(status);
        renderTransfer();
    }

    static void detach(MonitorActivity a) {
        if (activity == a) activity = null;
    }

    static void setSurface(Surface s) {
        synchronized (surfaceLock) {
            surface = s;
            surfaceLock.notifyAll();
        }
    }

    private static Surface waitSurface() throws InterruptedException {
        long until = System.currentTimeMillis() + SURFACE_WAIT_MS;
        synchronized (surfaceLock) {
            while (surface == null) {
                long left = until - System.currentTimeMillis();
                if (left <= 0) return null;
                surfaceLock.wait(left);
            }
            return surface;
        }
    }

    private static void setStatus(String s) {
        status = s;
        main.post(() -> {
            MonitorActivity a = activity;
            if (a != null) a.onStatus(s);
        });
    }

    private static void startLocally(JSONObject m, DataOutputStream from) {
        requestedAt = 0;
        activeOut = from;
        files = m.optBoolean("files", false);
        active = true;
        portrait = m.optBoolean("portrait", false);
        viewOnly = m.optBoolean("view_only", false);
        setStatus("Connecting…");
        MonitorService.start(app);
    }

    private static void stopLocally() {
        active = false;
        setStatus("");
        MonitorService.stop(app);
        main.post(() -> {
            MonitorActivity a = activity;
            if (a != null) a.finish();
        });
    }

    // ---- connections ----------------------------------------------------------------------

    static synchronized void startServer(Context context) {
        if (server != null) return;
        app = context.getApplicationContext();
        try {
            server = new LocalServerSocket(SOCKET);
        } catch (IOException e) {
            Log.w(Keeper.TAG, "monitor socket: " + e);
            return;
        }
        LocalServerSocket s = server;
        Thread t = new Thread(() -> {
            while (true) {
                LocalSocket conn;
                try {
                    conn = s.accept();
                } catch (IOException e) {
                    return; // closed
                }
                new Thread(() -> connection(conn), "monitor-conn").start();
            }
        }, "monitor-accept");
        t.setDaemon(true);
        t.start();
    }

    private static void connection(LocalSocket s) {
        try {
            int uid = s.getPeerCredentials().getUid();
            if (uid != SHELL_UID && uid != 0) {
                Log.w(Keeper.TAG, "monitor socket: refused uid " + uid);
                return;
            }
            DataInputStream in = new DataInputStream(new BufferedInputStream(s.getInputStream(), 1 << 16));
            DataOutputStream out = new DataOutputStream(new BufferedOutputStream(s.getOutputStream()));
            JSONObject first = Proto.read(in);
            if ("video".equals(first.optString("role"))) {
                video(in, first.optInt("w"), first.optInt("h"));
            } else if ("control".equals(first.optString("role"))) {
                control(in, out);
            }
        } catch (EOFException e) {
            Log.d(Keeper.TAG, "monitor connection closed");
        } catch (IOException e) {
            Log.d(Keeper.TAG, "monitor connection: " + e);
        } catch (RuntimeException e) {
            Log.w(Keeper.TAG, "monitor connection failed", e);
        } finally {
            try {
                s.close();
            } catch (IOException ignored) {
                // closing
            }
        }
    }

    private static void control(DataInputStream in, DataOutputStream out) throws IOException {
        controls.add(out);
        try {
            Proto.write(out, hello());
            String mirror = requestedMirror;
            // A mirror asked for while the PC was away: say which screen.
            if (mirror != null && requestPending()) Proto.write(out, Proto.obj("op", "monitor_request", "on", true, "mirror", mirror));
            while (true) {
                JSONObject m = Proto.read(in);
                switch (m.optString("op")) {
                    case "start":
                        startLocally(m, out);
                        break;
                    case "stop":
                        stopLocally();
                        break;
                    case "ping":
                        Proto.write(out, Proto.obj("op", "pong"));
                        break;
                    case "outputs":
                        outputs = names(m.optJSONArray("outputs"));
                        break;
                    case "listing":
                    case "file_saved":
                    case "file_failed":
                    case "take_begin":
                    case "take_data":
                    case "take_end":
                    case "take_failed":
                        fileMessage(m);
                        break;
                    default:
                        break;
                }
            }
        } finally {
            controls.remove(out);
            if (out == activeOut) {
                activeOut = null;
                filesLost();
            }
            if (controls.isEmpty()) outputs = new String[0];
            if (active) setStatus("Reconnecting to the PC…");
        }
    }

    private static String[] names(JSONArray a) {
        if (a == null) return new String[0];
        String[] n = new String[a.length()];
        for (int i = 0; i < n.length; i++) {
            JSONObject o = a.optJSONObject(i);
            n[i] = o == null ? "" : o.optString("name");
        }
        return n;
    }

    private static JSONObject hello() {
        DisplayMetrics dm = new DisplayMetrics();
        WindowManager wm = app.getSystemService(WindowManager.class);
        wm.getDefaultDisplay().getRealMetrics(dm);
        return Proto.obj("op", "hello", "version", Apps.versionCode(app), "width", dm.widthPixels, "height", dm.heightPixels,
                "density", dm.densityDpi, "avc", hasAvcDecoder(), "requested", requestPending() && requestedMirror == null);
    }

    private static boolean hasAvcDecoder() {
        MediaFormat f = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, 1280, 720);
        return new MediaCodecList(MediaCodecList.REGULAR_CODECS).findDecoderForFormat(f) != null;
    }

    // ---- video -------------------------------------------------------------------------------

    /** Decodes until the PC closes the connection. The screen may come and go meanwhile. */
    private static void video(DataInputStream in, int w, int h) throws IOException {
        if (w <= 0 || h <= 0) throw new IOException("bad video size");
        videoW = w;
        videoH = h;
        main.post(() -> {
            MonitorActivity a = activity;
            if (a != null) a.onVideoSize();
        });
        setStatus("Connecting…");
        MediaCodec codec = null;
        Thread drain = null;
        Surface current = null;
        boolean needKey = true;
        byte[] data = new byte[1 << 20];
        try {
            while (true) {
                long header = in.readLong();
                int size = in.readInt();
                if (size <= 0 || size > MAX_FRAME) throw new IOException("bad frame size " + size);
                if (size > data.length) data = new byte[size * 2];
                in.readFully(data, 0, size);
                boolean key = (header & KEY_FLAG) != 0;

                Surface now;
                synchronized (surfaceLock) {
                    now = surface;
                }
                if (now != current || codec == null) {
                    // A new screen needs a new decoder, starting at a keyframe.
                    closeCodec(codec, drain);
                    codec = null;
                    drain = null;
                    current = null;
                    needKey = true;
                    if (now == null) {
                        now = waitSurface();
                        if (now == null) continue;
                    }
                    MediaFormat f = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h);
                    codec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_VIDEO_AVC);
                    // Asking a decoder without it fails the whole setup (Schok Volt, Android 11).
                    if (Keeper.isAtLeast(30) && lowLatency(codec)) f.setInteger(MediaFormat.KEY_LOW_LATENCY, 1);
                    codec.configure(f, now, null, 0);
                    codec.start();
                    current = now;
                    drain = startDrain(codec);
                    askKeyframe();
                }
                if (needKey && !key) continue;
                needKey = false;
                try {
                    if (!queue(codec, data, size, header & PTS_MASK)) {
                        // A dropped frame breaks the ones after it until a keyframe.
                        needKey = true;
                        askKeyframe();
                    }
                } catch (IllegalStateException e) {
                    // The surface went away under the decoder.
                    Log.d(Keeper.TAG, "decoder: " + e);
                    closeCodec(codec, drain);
                    codec = null;
                    drain = null;
                    current = null;
                }
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        } finally {
            closeCodec(codec, drain);
            if (active) setStatus("Reconnecting to the PC…");
        }
    }

    private static boolean lowLatency(MediaCodec codec) {
        try {
            return codec.getCodecInfo().getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_AVC)
                    .isFeatureSupported(android.media.MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency);
        } catch (RuntimeException e) {
            return false;
        }
    }

    private static boolean queue(MediaCodec codec, byte[] data, int size, long pts) {
        int i = codec.dequeueInputBuffer(INPUT_TIMEOUT_US);
        if (i < 0) return false;
        ByteBuffer b = codec.getInputBuffer(i);
        if (b == null) return false;
        b.clear();
        b.put(data, 0, size);
        codec.queueInputBuffer(i, 0, size, pts, 0);
        return true;
    }

    private static Thread startDrain(MediaCodec codec) {
        Thread t = new Thread(() -> {
            MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
            boolean first = true;
            try {
                while (!Thread.currentThread().isInterrupted()) {
                    int i = codec.dequeueOutputBuffer(info, OUTPUT_TIMEOUT_US);
                    if (i >= 0) {
                        codec.releaseOutputBuffer(i, true);
                        if (first) {
                            first = false;
                            setStatus("");
                        }
                    }
                }
            } catch (IllegalStateException e) {
                Log.d(Keeper.TAG, "decoder output ended: " + e);
            }
        }, "monitor-drain");
        t.start();
        return t;
    }

    private static void closeCodec(MediaCodec codec, Thread drain) {
        if (drain != null) drain.interrupt();
        if (codec == null) return;
        try {
            if (drain != null) drain.join(500);
            codec.stop();
        } catch (IllegalStateException e) {
            Log.d(Keeper.TAG, "stopping decoder: " + e);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
        codec.release();
    }
}
