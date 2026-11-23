package org.androidcontroller.keeper;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.graphics.Color;
import android.graphics.Rect;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.text.InputType;
import android.view.Gravity;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.util.ArrayList;
import java.util.List;

/**
 * The full screen picture of the PC. Touches go to the PC's pointer. A bar
 * along the top, like the one for remote PCs, has: Exit (at the top left),
 * what a tap does (left or right click), the keyboard (which types on the
 * PC), paste (types the phone's clipboard on the PC), and sending and
 * receiving files.
 */
public final class MonitorActivity extends Activity {
    /** The top bar's height, in dp. */
    private static final int TOOLBAR_DP = 48;
    private static final int REQ_SEND = 1, REQ_STORAGE = 2;
    /** The bar's background: the PC app's header bar, nearly opaque. */
    private static final int BAR_BG = 0xEE000000 | (Ui.HEADER_BG & 0xFFFFFF);
    private static final long MIN_MOVE_GAP_MS = 8;
    private static final long NOTICE_MS = 4_000;

    private final Handler handler = new Handler(Looper.getMainLooper());
    private TextView statusView, noticeView, transferView;
    private Button clickButton, keyboardButton, pasteButton;
    private long lastMoveSent;
    private FrameLayout root;
    private SurfaceView video;
    private Typing typing;
    /** A tap right-clicks instead of left-clicking. */
    private boolean rightTap;
    private boolean imeOpen;
    private int imeHeight;
    private RemoteFiles browser;
    private final Runnable hideNotice = () -> noticeView.setVisibility(View.GONE);

    @Override
    protected void onCreate(Bundle saved) {
        super.onCreate(saved);
        requestWindowFeature(Window.FEATURE_NO_TITLE);
        Window w = getWindow();
        w.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON | WindowManager.LayoutParams.FLAG_FULLSCREEN);
        // The keyboard covers the picture's bottom instead of squeezing it.
        w.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING);
        if (Keeper.isAtLeast(28)) {
            WindowManager.LayoutParams lp = w.getAttributes();
            lp.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            w.setAttributes(lp);
        }
        setRequestedOrientation(Monitor.portrait() ? ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                : ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE);

        root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);
        root.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or, ob) -> {
            if (r - l != or - ol || b - t != ob - ot) v.post(this::onVideoSize);
        });
        if (Keeper.isAtLeast(30)) {
            // Full screen, the visible frame doesn't shrink for the keyboard; its inset does.
            root.setOnApplyWindowInsetsListener((v, insets) -> {
                imeHeight = insets.getInsets(android.view.WindowInsets.Type.ime()).bottom;
                renderKeyboard();
                return insets;
            });
        } else {
            root.getViewTreeObserver().addOnGlobalLayoutListener(() -> {
                Rect r = new Rect();
                root.getWindowVisibleDisplayFrame(r);
                imeHeight = root.getRootView().getHeight() - r.bottom;
                renderKeyboard();
            });
        }

        typing = new Typing(this);
        root.addView(typing, new FrameLayout.LayoutParams(1, 1));

        video = new SurfaceView(this);
        video.getHolder().addCallback(new SurfaceHolder.Callback() {
            @Override
            public void surfaceCreated(SurfaceHolder h) {
                Monitor.setSurface(h.getSurface());
            }

            @Override
            public void surfaceChanged(SurfaceHolder h, int format, int width, int height) {
                Monitor.setSurface(h.getSurface());
            }

            @Override
            public void surfaceDestroyed(SurfaceHolder h) {
                Monitor.setSurface(null);
            }
        });
        FrameLayout.LayoutParams vlp = new FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT, Gravity.TOP | Gravity.CENTER_HORIZONTAL);
        vlp.topMargin = dp(TOOLBAR_DP);
        root.addView(video, vlp);

        statusView = new TextView(this);
        statusView.setTextColor(Color.WHITE);
        statusView.setTextSize(20);
        statusView.setGravity(Gravity.CENTER);
        root.addView(statusView, new FrameLayout.LayoutParams(FrameLayout.LayoutParams.WRAP_CONTENT, FrameLayout.LayoutParams.WRAP_CONTENT, Gravity.CENTER));

        noticeView = new TextView(this);
        noticeView.setTextColor(Color.WHITE);
        noticeView.setTextSize(14);
        noticeView.setPadding(dp(12), dp(6), dp(12), dp(6));
        GradientDrawable bg = new GradientDrawable();
        bg.setColor(0xE6000000 | (Ui.WINDOW_BG & 0xFFFFFF));
        bg.setCornerRadius(dp(12));
        noticeView.setBackground(bg);
        noticeView.setVisibility(View.GONE);
        FrameLayout.LayoutParams nlp = new FrameLayout.LayoutParams(FrameLayout.LayoutParams.WRAP_CONTENT,
                FrameLayout.LayoutParams.WRAP_CONTENT, Gravity.TOP | Gravity.CENTER_HORIZONTAL);
        nlp.topMargin = dp(TOOLBAR_DP + 12);
        root.addView(noticeView, nlp);

        root.addView(makeToolbar(), new FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, dp(TOOLBAR_DP), Gravity.TOP));

        setContentView(root);
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (!Monitor.active() && !Monitor.pcConnected()) {
            finish(); // reopened from recents after the session ended
            return;
        }
        hideSystemBars();
        Monitor.attach(this);
        root.post(this::onVideoSize);
    }

    @Override
    protected void onPause() {
        Monitor.detach(this);
        super.onPause();
    }

    @Override
    protected void onDestroy() {
        if (browser != null) browser.dismiss();
        super.onDestroy();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) hideSystemBars();
    }

    @SuppressWarnings("deprecation")
    private void hideSystemBars() {
        getWindow().getDecorView().setSystemUiVisibility(View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION | View.SYSTEM_UI_FLAG_FULLSCREEN
                | View.SYSTEM_UI_FLAG_LAYOUT_STABLE | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN);
    }

    // ---- the bar -------------------------------------------------------------------------------

    /** Exit first, at the top left; the rest scrolls sideways on a narrow phone. */
    private LinearLayout makeToolbar() {
        LinearLayout bar = new LinearLayout(this);
        bar.setGravity(Gravity.CENTER_VERTICAL);
        bar.setPadding(dp(6), 0, dp(6), 0);
        bar.setBackgroundColor(BAR_BG);
        // Touches between the buttons don't reach the PC.
        bar.setClickable(true);

        Button exit = barButton("✕ Exit");
        Ui.style(exit, Ui.Kind.DESTRUCTIVE);
        exit.setContentDescription("Stop being the PC's monitor");
        exit.setOnClickListener(v -> Monitor.userToggle(this, false));
        LinearLayout.LayoutParams elp = barParams();
        elp.setMarginEnd(dp(10));
        bar.addView(exit, elp);

        LinearLayout actions = new LinearLayout(this);
        actions.setGravity(Gravity.CENTER_VERTICAL);
        boolean input = !Monitor.viewOnly();

        clickButton = barButton("");
        clickButton.setOnClickListener(v -> {
            rightTap = !rightTap;
            renderClick();
            notice(rightTap ? "A tap is now a right click" : "A tap is now a left click");
        });
        renderClick();
        if (input) actions.addView(clickButton, barParams());

        keyboardButton = barButton("⌨ Keyboard");
        keyboardButton.setOnClickListener(v -> {
            if (imeOpen) typing.hide();
            else typing.show();
        });
        if (input) actions.addView(keyboardButton, barParams());

        pasteButton = barButton("Paste");
        pasteButton.setContentDescription("Type this phone's clipboard on the PC");
        pasteButton.setOnClickListener(v -> paste());
        if (input) actions.addView(pasteButton, barParams());

        Button send = barButton("Send file");
        send.setContentDescription("Send files from this phone to the PC's Downloads folder");
        send.setOnClickListener(v -> chooseFiles());
        actions.addView(send, barParams());

        Button receive = barButton("Receive files");
        receive.setContentDescription("Copy files from the PC to this phone's Downloads");
        receive.setOnClickListener(v -> browseFiles());
        actions.addView(receive, barParams());

        transferView = new TextView(this);
        transferView.setTextColor(Ui.DIM);
        transferView.setTextSize(12);
        transferView.setSingleLine(true);
        transferView.setPadding(dp(4), 0, dp(8), 0);
        transferView.setVisibility(View.GONE);
        actions.addView(transferView);

        HorizontalScrollView scroller = new HorizontalScrollView(this);
        scroller.setHorizontalScrollBarEnabled(false);
        scroller.addView(actions);
        bar.addView(scroller, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        return bar;
    }

    private Button barButton(String label) {
        Button b = Ui.button(this, label, Ui.Kind.NORMAL);
        b.setTextSize(13);
        b.setPadding(dp(12), 0, dp(12), 0);
        return b;
    }

    private LinearLayout.LayoutParams barParams() {
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, dp(36));
        lp.setMarginEnd(dp(4));
        return lp;
    }

    private void renderClick() {
        clickButton.setText(rightTap ? "Tap: Right click" : "Tap: Left click");
        Ui.style(clickButton, rightTap ? Ui.Kind.CHECKED : Ui.Kind.NORMAL);
    }

    private void renderKeyboard() {
        boolean open = imeHeight > dp(120);
        if (open == imeOpen) return;
        imeOpen = open;
        if (keyboardButton != null) Ui.style(keyboardButton, open ? Ui.Kind.CHECKED : Ui.Kind.NORMAL);
    }

    void notice(String text) {
        noticeView.setText(text);
        noticeView.setVisibility(View.VISIBLE);
        handler.removeCallbacks(hideNotice);
        handler.postDelayed(hideNotice, NOTICE_MS);
    }

    /** What is being sent or received, or "" when nothing is. */
    void onTransfer(String text) {
        transferView.setText(text);
        transferView.setVisibility(text.isEmpty() ? View.GONE : View.VISIBLE);
    }

    /** Types the phone's clipboard on the PC. */
    private void paste() {
        ClipboardManager cm = getSystemService(ClipboardManager.class);
        String text = "";
        try {
            ClipData d = cm == null ? null : cm.getPrimaryClip();
            CharSequence t = d == null || d.getItemCount() == 0 ? null : d.getItemAt(0).coerceToText(this);
            text = t == null ? "" : t.toString();
        } catch (RuntimeException ignored) {
            // not readable now
        }
        if (text.isEmpty()) {
            notice("The clipboard is empty");
            return;
        }
        Monitor.sendText(text);
    }

    // ---- files ---------------------------------------------------------------------------------

    private boolean filesReady() {
        if (Monitor.filesSupported()) return true;
        notice(Monitor.pcConnected() ? "Update Test Bed on the PC to send and receive files" : "The PC isn't connected");
        return false;
    }

    private void chooseFiles() {
        if (!filesReady()) return;
        Intent i = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*")
                .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
        try {
            startActivityForResult(i, REQ_SEND);
        } catch (android.content.ActivityNotFoundException e) {
            notice("This phone has no file picker");
        }
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != REQ_SEND || result != RESULT_OK || data == null) return;
        List<Uri> uris = new ArrayList<>();
        if (data.getClipData() != null) {
            for (int i = 0; i < data.getClipData().getItemCount(); i++) uris.add(data.getClipData().getItemAt(i).getUri());
        } else if (data.getData() != null) {
            uris.add(data.getData());
        }
        if (!uris.isEmpty()) Monitor.sendFiles(this, uris);
    }

    /** Receive files: browse the PC's folders and copy files from it. */
    private void browseFiles() {
        if (!filesReady() || browser != null) return;
        if (Saved.needsPermission(this)) {
            requestPermissions(new String[] {android.Manifest.permission.WRITE_EXTERNAL_STORAGE}, REQ_STORAGE);
        }
        browser = new RemoteFiles(this, "the PC", new RemoteFiles.Ask() {
            @Override
            public void list(long id, String dir, String name) {
                Monitor.listFiles(id, dir, name);
            }

            @Override
            public void take(String dir, List<String> names) {
                for (String n : names) Monitor.takeFile(dir, n);
            }

            @Override
            public void closed() {
                browser = null;
                hideSystemBars();
            }
        });
    }

    void onListing(long id, JSONObject o) {
        if (browser != null) browser.listing(id, o);
    }

    // ---- the picture ---------------------------------------------------------------------------

    /** Keeps the picture's shape (a mirrored PC screen may not match the phone's), below the bar. */
    void onVideoSize() {
        int vw = Monitor.videoWidth(), vh = Monitor.videoHeight();
        int barH = dp(TOOLBAR_DP);
        int rw = root.getWidth(), rh = root.getHeight() - barH;
        if (vw <= 0 || vh <= 0 || rw <= 0 || rh <= 0) return;
        float scale = Math.min((float) rw / vw, (float) rh / vh);
        FrameLayout.LayoutParams lp = (FrameLayout.LayoutParams) video.getLayoutParams();
        int w = Math.round(vw * scale), h = Math.round(vh * scale);
        int top = barH + (rh - h) / 2;
        if (lp.width == w && lp.height == h && lp.topMargin == top) return;
        lp.width = w;
        lp.height = h;
        lp.topMargin = top;
        video.setLayoutParams(lp);
    }

    void onStatus(String text) {
        statusView.setText(text);
        statusView.setVisibility(text.isEmpty() ? View.GONE : View.VISIBLE);
    }

    @Override
    public void onBackPressed() {
        // A stray swipe must not close the display.
        Toast.makeText(this, "Tap Exit at the top left to stop", Toast.LENGTH_SHORT).show();
    }

    @Override
    public boolean onTouchEvent(MotionEvent e) {
        if (Monitor.viewOnly()) return true;
        switch (e.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
            case MotionEvent.ACTION_POINTER_DOWN:
                sendTouch("down", e);
                break;
            case MotionEvent.ACTION_MOVE:
                long now = System.currentTimeMillis();
                if (now - lastMoveSent >= MIN_MOVE_GAP_MS) {
                    lastMoveSent = now;
                    sendTouch("move", e);
                }
                break;
            case MotionEvent.ACTION_UP:
                sendTouch("up", e);
                break;
            case MotionEvent.ACTION_POINTER_UP:
                sendTouch("pointer_up", e);
                break;
            case MotionEvent.ACTION_CANCEL:
                sendTouch("cancel", e);
                break;
            default:
                break;
        }
        return true;
    }

    /** Positions are 0..1 of the picture, so the PC needs no phone sizes. */
    private void sendTouch(String action, MotionEvent e) {
        int[] at = new int[2];
        video.getLocationInWindow(at);
        float w = Math.max(1, video.getWidth()), h = Math.max(1, video.getHeight());
        try {
            JSONArray points = new JSONArray();
            for (int i = 0; i < e.getPointerCount(); i++) {
                JSONArray p = new JSONArray();
                p.put(e.getPointerId(i));
                p.put((double) clamp((e.getX(i) - at[0]) / w));
                p.put((double) clamp((e.getY(i) - at[1]) / h));
                points.put(p);
            }
            JSONObject o = Proto.obj("op", "touch", "a", action, "t", e.getEventTime(), "p", points, "right", rightTap);
            Monitor.sendTouch(o);
        } catch (JSONException ex) {
            throw new IllegalStateException(ex);
        }
    }

    private static float clamp(float v) {
        return Math.max(0f, Math.min(1f, v));
    }

    private int dp(int v) {
        return Math.round(v * getResources().getDisplayMetrics().density);
    }

    /** An invisible editor: what the keyboard types goes to the PC, nothing stays here. */
    private static final class Typing extends View {
        Typing(Context c) {
            super(c);
            setFocusable(true);
            setFocusableInTouchMode(true);
        }

        @SuppressWarnings("deprecation")
        void show() {
            requestFocus();
            // The keyboard only answers once this view is the one it serves.
            post(() -> {
                InputMethodManager imm = getContext().getSystemService(InputMethodManager.class);
                if (imm == null) return;
                imm.restartInput(this);
                if (!imm.showSoftInput(this, 0)) imm.toggleSoftInput(InputMethodManager.SHOW_FORCED, 0);
            });
        }

        void hide() {
            InputMethodManager imm = getContext().getSystemService(InputMethodManager.class);
            if (imm != null) imm.hideSoftInputFromWindow(getWindowToken(), 0);
        }

        /** Keys that skip the keyboard's text path (a hardware keyboard, or adb). */
        @Override
        public boolean onKeyDown(int code, KeyEvent e) {
            if (code == KeyEvent.KEYCODE_BACK) return super.onKeyDown(code, e);
            ToPc.send(e);
            return true;
        }

        @Override
        public boolean onCheckIsTextEditor() {
            return true;
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo out) {
            // No suggestions: keyboards then send each letter as it is typed.
            out.inputType = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                    | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            out.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_FLAG_NO_FULLSCREEN | EditorInfo.IME_ACTION_NONE;
            return new ToPc(this);
        }
    }

    /** Turns the keyboard's edits into text and keys for the PC. */
    private static final class ToPc extends BaseInputConnection {
        /** Text the keyboard is still composing; the PC already has it typed. */
        private String composing = "";

        ToPc(View v) {
            super(v, false);
        }

        /** Types the difference between what the PC has and {@code now}. */
        private void retype(String now) {
            int same = 0;
            while (same < composing.length() && same < now.length() && composing.charAt(same) == now.charAt(same)) same++;
            for (int i = same; i < composing.length(); i++) Monitor.sendKey("BackSpace");
            Monitor.sendText(now.substring(same));
            composing = now;
        }

        @Override
        public boolean setComposingText(CharSequence text, int newCursorPosition) {
            retype(text.toString());
            return true;
        }

        @Override
        public boolean finishComposingText() {
            composing = "";
            return true;
        }

        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            retype(text.toString());
            composing = "";
            return true;
        }

        @Override
        public boolean deleteSurroundingText(int before, int after) {
            for (int i = 0; i < before; i++) Monitor.sendKey("BackSpace");
            for (int i = 0; i < after; i++) Monitor.sendKey("Delete");
            return true;
        }

        @Override
        public boolean performEditorAction(int action) {
            Monitor.sendKey("Return");
            return true;
        }

        @Override
        public boolean sendKeyEvent(KeyEvent e) {
            if (e.getAction() == KeyEvent.ACTION_DOWN) {
                composing = "";
                send(e);
            }
            return true;
        }

        static void send(KeyEvent e) {
            String key = keyName(e.getKeyCode());
            if (key != null) {
                Monitor.sendKey(key);
            } else {
                int c = e.getUnicodeChar();
                if (c != 0) Monitor.sendText(new String(Character.toChars(c)));
            }
        }

        private static String keyName(int code) {
            switch (code) {
                case KeyEvent.KEYCODE_DEL: return "BackSpace";
                case KeyEvent.KEYCODE_FORWARD_DEL: return "Delete";
                case KeyEvent.KEYCODE_ENTER:
                case KeyEvent.KEYCODE_NUMPAD_ENTER: return "Return";
                case KeyEvent.KEYCODE_TAB: return "Tab";
                case KeyEvent.KEYCODE_ESCAPE: return "Escape";
                case KeyEvent.KEYCODE_DPAD_LEFT: return "Left";
                case KeyEvent.KEYCODE_DPAD_RIGHT: return "Right";
                case KeyEvent.KEYCODE_DPAD_UP: return "Up";
                case KeyEvent.KEYCODE_DPAD_DOWN: return "Down";
                case KeyEvent.KEYCODE_MOVE_HOME: return "Home";
                case KeyEvent.KEYCODE_MOVE_END: return "End";
                default: return null;
            }
        }
    }
}
