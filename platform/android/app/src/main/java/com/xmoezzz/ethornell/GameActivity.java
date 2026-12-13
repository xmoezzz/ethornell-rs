package com.xmoezzz.ethornell;

import android.app.Activity;
import android.app.AlertDialog;
import android.media.AudioAttributes;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.os.Looper;
import android.text.InputType;
import android.util.Log;
import android.view.Choreographer;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.window.OnBackInvokedDispatcher;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * Plays one game. The engine runs on its own thread, stepped by that
 * thread's Choreographer; the UI thread forwards surface, touch and key
 * events to it and shows the game's confirmation dialogs.
 */
public final class GameActivity extends Activity
        implements SurfaceHolder.Callback, Choreographer.FrameCallback {
    static final String EXTRA_GAME = "game";
    private static final String TAG = "ethornell";

    // Native sessions and their windows must be created and destroyed on the
    // same thread. Keep it alive across Activity recreation.
    private static final class EngineQueue {
        static final Handler HANDLER = start();
        static final Map<File, GameActivity> owners = new HashMap<>();

        private static Handler start() {
            HandlerThread thread = new HandlerThread("ethornell-engine");
            thread.start();
            return new Handler(thread.getLooper());
        }
    }

    private final Handler ui = new Handler(Looper.getMainLooper());
    private final Handler engine = EngineQueue.HANDLER;
    private SurfaceView view;

    // Engine thread only.
    private long handle;
    private long generation;
    private boolean running;
    private File sessionUser;
    private final long[] eventMeta = new long[3];

    // Written on the engine thread after native teardown, read by UI callbacks.
    private volatile boolean sessionEnded;

    // UI thread only: lifecycle and audio focus.
    private final PauseState pauseState = new PauseState();
    private AudioManager audioManager;
    private AudioFocusRequest audioFocusRequest;
    private int audioFocusGeneration;
    private boolean destroyed;

    // Complete masks preserve overlapping Activity, window and audio focus
    // interruptions. Regaining one focus must not clear the other pause.
    static final class PauseState {
        boolean resumed;
        boolean windowFocused;
        boolean audioFocused;

        int mask() {
            return (resumed ? 0 : NativeEngine.PAUSE_ACTIVITY)
                    | (windowFocused && audioFocused ? 0 : NativeEngine.PAUSE_FOCUS);
        }
    }

    // UI thread only: the touch gesture in progress.
    private boolean leftDown;
    private boolean twoFinger;
    private boolean twoFingerMoved;
    private float twoFingerY;
    private float wheelTravel;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        view = new SurfaceView(this);
        view.setFocusable(true);
        view.setFocusableInTouchMode(true);
        view.setOnTouchListener((v, event) -> onTouch(event));
        setContentView(view);
        hideSystemBars();
        audioManager = getSystemService(AudioManager.class);
        setVolumeControlStream(AudioManager.STREAM_MUSIC);
        if (Build.VERSION.SDK_INT >= 33) {
            getOnBackInvokedDispatcher()
                    .registerOnBackInvokedCallback(
                            OnBackInvokedDispatcher.PRIORITY_DEFAULT, this::rightClickCenter);
        }

        String game = getIntent().getStringExtra(EXTRA_GAME);
        GameLibrary library = new GameLibrary(this);
        File root = library.gameDir(game);
        File user = library.userDir(game);
        int encoding = library.textEncoding(game);
        int flags = library.hidpiText() ? NativeEngine.CONFIG_HIDPI_TEXT : 0;
        setTitle(game);

        engine.post(() -> {
            if (library.isLinked(game) && !root.isDirectory()) {
                fail(getString(R.string.link_folder_unavailable));
                return;
            }
            if (NativeEngine.nativeInit(getApplicationContext()) != 0) {
                fail(NativeEngine.nativeLastError());
                return;
            }
            GameActivity previous = EngineQueue.owners.get(user);
            if (previous != null) {
                previous.stopSession();
                ui.post(previous::finish);
            }
            handle = NativeEngine.nativeCreate(
                    root.getAbsolutePath(), user.getAbsolutePath(), "", encoding, flags);
            if (handle == 0) {
                fail(NativeEngine.nativeLastError());
                return;
            }
            sessionUser = user;
            EngineQueue.owners.put(user, this);
            running = true;
            Choreographer.getInstance().postFrameCallback(this);
        });
        view.getHolder().addCallback(this);
    }

    // ---- engine thread ----

    @Override
    public void doFrame(long frameTimeNanos) {
        if (!running) {
            return;
        }
        int status = NativeEngine.nativeStep(handle, System.nanoTime());
        if (status < 0) {
            fail(NativeEngine.nativeLastError());
            return;
        }
        drainEvents();
        if (running) {
            Choreographer.getInstance().postFrameCallback(this);
        }
    }

    private void drainEvents() {
        String text;
        while ((text = NativeEngine.nativePollEvent(handle, eventMeta)) != null) {
            int kind = (int) eventMeta[0];
            long requestId = eventMeta[1];
            int code = (int) eventMeta[2];
            String message = text;
            switch (kind) {
                case NativeEngine.EVENT_DIAGNOSTIC:
                    Log.i(TAG, message);
                    break;
                case NativeEngine.EVENT_CONFIRMATION:
                    postToUi(() -> showRequest(requestId, code, message));
                    break;
                case NativeEngine.EVENT_CLOSED:
                    running = false;
                    postToUi(this::finish);
                    return;
                case NativeEngine.EVENT_TITLE:
                    postToUi(() -> setTitle(message));
                    break;
                case NativeEngine.EVENT_DIALOG: {
                    String payload = NativeEngine.nativeRequestPayload(handle, requestId);
                    postToUi(() -> showDialog(requestId, payload));
                    break;
                }
                default:
                    break;
            }
        }
    }

    private void postToUi(Runnable callback) {
        ui.post(() -> {
            if (!sessionEnded && !destroyed && !isFinishing()) {
                callback.run();
            }
        });
    }

    private void fail(String message) {
        running = false;
        Log.e(TAG, "engine stopped: " + message);
        postToUi(() -> {
            new AlertDialog.Builder(this)
                    .setTitle(R.string.engine_error)
                    .setMessage(message)
                    .setCancelable(false)
                    .setPositiveButton(android.R.string.ok, (dialog, which) -> finish())
                    .show();
        });
    }

    private void input(int kind, float x, float y, int code, float value) {
        engine.post(() -> {
            if (handle != 0 && running) {
                NativeEngine.nativeInput(handle, kind, x, y, code, value);
            }
        });
    }

    // ---- UI thread ----

    /** A request that takes a result is a yes/no question (1 yes, 0 no). */
    private void showRequest(long requestId, int outputs, String text) {
        AlertDialog.Builder builder = new AlertDialog.Builder(this)
                .setMessage(text)
                .setCancelable(false);
        if (outputs != 0) {
            builder.setPositiveButton(android.R.string.yes, (d, w) -> complete(requestId, 1))
                    .setNegativeButton(android.R.string.no, (d, w) -> complete(requestId, 0));
        } else {
            builder.setPositiveButton(android.R.string.ok, (d, w) -> complete(requestId, 0));
        }
        builder.show();
    }

    /**
     * An input dialog (event kind 5). The engine filters and limits the
     * answers itself, so plain text fields are enough here.
     */
    private void showDialog(long requestId, String payload) {
        JSONObject request;
        try {
            request = new JSONObject(payload == null ? "" : payload);
        } catch (JSONException e) {
            completeDialog(requestId, null);
            return;
        }
        String type = request.optString("type");
        AlertDialog.Builder builder = new AlertDialog.Builder(this)
                .setTitle(request.optString("title", null))
                .setCancelable(false)
                .setNegativeButton(android.R.string.cancel, (d, w) -> completeDialog(requestId, null));
        String prompt = request.optString("prompt", "");
        List<EditText> fields = new ArrayList<>();
        LinearLayout form = new LinearLayout(this);
        form.setOrientation(LinearLayout.VERTICAL);
        int padding = (int) (16 * getResources().getDisplayMetrics().density);
        form.setPadding(padding, 0, padding, 0);
        switch (type) {
            case "input": {
                JSONArray specs = request.optJSONArray("fields");
                for (int i = 0; specs != null && i < specs.length(); i++) {
                    JSONObject spec = specs.optJSONObject(i);
                    fields.add(addField(form, spec.optString("label"), spec.optString("initial"),
                            spec.optBoolean("numeric")));
                }
                break;
            }
            case "segmented": {
                int count = request.optInt("segments");
                for (int i = 0; i < count; i++) {
                    fields.add(addField(form, (i + 1) + "/" + count, "", request.optBoolean("numeric")));
                }
                break;
            }
            case "select": {
                JSONArray options = request.optJSONArray("options");
                String[] labels = new String[options == null ? 0 : options.length()];
                for (int i = 0; i < labels.length; i++) {
                    labels[i] = options.optString(i);
                }
                builder.setItems(labels, (d, which) -> {
                    JSONObject answer = new JSONObject();
                    try {
                        answer.put("index", which);
                    } catch (JSONException e) {
                        throw new IllegalStateException(e);
                    }
                    completeDialog(requestId, answer);
                }).show();
                return;
            }
            case "date": {
                JSONArray initial = request.optJSONArray("fields");
                for (int i = 0; i < 4; i++) {
                    fields.add(addField(form, getString(R.string.dialog_field, i + 1),
                            initial == null ? "" : initial.optString(i), false));
                }
                fields.add(addField(form, getString(R.string.dialog_month),
                        String.valueOf(request.optInt("month") + 1), true));
                fields.add(addField(form, getString(R.string.dialog_day),
                        String.valueOf(request.optInt("day") + 1), true));
                break;
            }
            default:
                completeDialog(requestId, null);
                return;
        }
        if (!prompt.isEmpty()) {
            builder.setMessage(prompt);
        }
        builder.setView(form).setPositiveButton(android.R.string.ok, (d, w) -> {
            JSONObject answer = new JSONObject();
            JSONArray texts = new JSONArray();
            try {
                if (type.equals("date")) {
                    for (int i = 0; i < 4; i++) {
                        texts.put(fields.get(i).getText().toString());
                    }
                    answer.put("month", number(fields.get(4)) - 1);
                    answer.put("day", number(fields.get(5)) - 1);
                } else {
                    for (EditText field : fields) {
                        texts.put(field.getText().toString());
                    }
                }
                answer.put("texts", texts);
            } catch (JSONException e) {
                throw new IllegalStateException(e);
            }
            completeDialog(requestId, answer);
        }).show();
    }

    private EditText addField(LinearLayout form, String hint, String initial, boolean numeric) {
        EditText field = new EditText(this);
        field.setHint(hint);
        field.setText(initial);
        field.setSingleLine(true);
        if (numeric) {
            field.setInputType(InputType.TYPE_CLASS_NUMBER | InputType.TYPE_NUMBER_FLAG_SIGNED);
        }
        form.addView(field);
        return field;
    }

    private static int number(EditText field) {
        try {
            return Integer.parseInt(field.getText().toString().trim());
        } catch (NumberFormatException e) {
            return 1;
        }
    }

    /** {@code answer} null cancels the dialog. */
    private void completeDialog(long requestId, JSONObject answer) {
        String json;
        try {
            JSONObject object = answer == null ? new JSONObject() : answer;
            object.put("accepted", answer != null);
            json = object.toString();
        } catch (JSONException e) {
            throw new IllegalStateException(e);
        }
        engine.post(() -> {
            if (handle != 0) {
                NativeEngine.nativeCompleteDialog(handle, requestId, json);
            }
        });
    }

    private void complete(long requestId, int result) {
        engine.post(() -> {
            if (handle != 0) {
                NativeEngine.nativeCompleteRequest(handle, requestId, result);
            }
        });
    }

    @Override
    public void surfaceCreated(SurfaceHolder holder) {}

    @Override
    public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        Surface surface = holder.getSurface();
        engine.post(() -> {
            if (handle == 0) {
                return;
            }
            if (width == 0 || height == 0) {
                NativeEngine.nativeDetachSurface(handle, generation);
                return;
            }
            generation++;
            if (NativeEngine.nativeSetSurface(handle, surface, width, height, generation) < 0) {
                fail(NativeEngine.nativeLastError());
            }
        });
    }

    @Override
    public void surfaceDestroyed(SurfaceHolder holder) {
        if (sessionEnded) {
            return;
        }
        // The engine must be done with the window before it goes away.
        CountDownLatch detached = new CountDownLatch(1);
        engine.post(() -> {
            if (handle != 0) {
                NativeEngine.nativeDetachSurface(handle, generation);
            }
            detached.countDown();
        });
        try {
            detached.await(5, TimeUnit.SECONDS);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    private void publishPauseState() {
        int mask = pauseState.mask();
        if (!destroyed && !sessionEnded) {
            engine.post(() -> {
                if (handle != 0 && running && NativeEngine.nativeSetPaused(handle, mask) < 0) {
                    fail(NativeEngine.nativeLastError());
                }
            });
        }
    }

    private void requestAudioFocus() {
        if (!pauseState.resumed || destroyed || audioFocusRequest != null) {
            return;
        }
        if (audioManager == null) {
            pauseState.audioFocused = true;
            publishPauseState();
            return;
        }
        int generation = ++audioFocusGeneration;
        audioFocusRequest = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(new AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_GAME)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
                .setAcceptsDelayedFocusGain(true)
                .setWillPauseWhenDucked(true)
                .setOnAudioFocusChangeListener(change -> {
                    if (destroyed || generation != audioFocusGeneration) {
                        return;
                    }
                    pauseState.audioFocused = change == AudioManager.AUDIOFOCUS_GAIN;
                    if (change == AudioManager.AUDIOFOCUS_LOSS) {
                        abandonAudioFocus();
                    }
                    publishPauseState();
                }, ui).build();
        int status = audioManager.requestAudioFocus(audioFocusRequest);
        pauseState.audioFocused = status == AudioManager.AUDIOFOCUS_REQUEST_GRANTED;
        if (status == AudioManager.AUDIOFOCUS_REQUEST_FAILED) {
            abandonAudioFocus();
        }
        publishPauseState();
    }

    private void abandonAudioFocus() {
        ++audioFocusGeneration;
        pauseState.audioFocused = false;
        if (audioManager != null && audioFocusRequest != null) {
            audioManager.abandonAudioFocusRequest(audioFocusRequest);
        }
        audioFocusRequest = null;
    }

    @Override
    protected void onResume() {
        super.onResume();
        hideSystemBars();
        pauseState.resumed = true;
        publishPauseState();
        requestAudioFocus();
    }

    @Override
    protected void onPause() {
        pauseState.resumed = false;
        abandonAudioFocus();
        publishPauseState();
        super.onPause();
    }

    private void stopSession() {
        running = false;
        Choreographer.getInstance().removeFrameCallback(this);
        if (handle != 0) {
            NativeEngine.nativeDestroy(handle);
            handle = 0;
            EngineQueue.owners.remove(sessionUser, this);
            sessionUser = null;
        }
        sessionEnded = true;
    }

    @Override
    protected void onDestroy() {
        destroyed = true;
        abandonAudioFocus();
        engine.post(this::stopSession);
        super.onDestroy();
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        pauseState.windowFocused = hasFocus;
        if (hasFocus) {
            hideSystemBars();
            requestAudioFocus();
        } else {
            leftDown = false;
            twoFinger = false;
        }
        publishPauseState();
    }

    @SuppressWarnings("deprecation")
    private void hideSystemBars() {
        if (Build.VERSION.SDK_INT >= 30) {
            WindowInsetsController controller = getWindow().getInsetsController();
            if (controller != null) {
                controller.hide(WindowInsets.Type.systemBars());
                controller.setSystemBarsBehavior(
                        WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            }
        } else {
            getWindow().getDecorView().setSystemUiVisibility(
                    View.SYSTEM_UI_FLAG_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                            | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_LAYOUT_STABLE);
        }
    }

    /**
     * One finger is the left button; a two-finger tap is a right click (the
     * game menu); a two-finger vertical drag turns the wheel (the backlog).
     */
    private boolean onTouch(MotionEvent event) {
        float x = event.getX(0);
        float y = event.getY(0);
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                requestAudioFocus();
                twoFinger = false;
                leftDown = true;
                input(NativeEngine.INPUT_MOVE, x, y, 0, 0);
                input(NativeEngine.INPUT_BUTTON_DOWN, x, y, NativeEngine.BUTTON_LEFT, 0);
                return true;
            case MotionEvent.ACTION_POINTER_DOWN:
                if (event.getPointerCount() == 2 && !twoFinger) {
                    // Not a left press after all.
                    twoFinger = true;
                    twoFingerMoved = false;
                    twoFingerY = averageY(event);
                    wheelTravel = 0;
                    leftDown = false;
                    input(NativeEngine.INPUT_CANCEL, x, y, 0, 0);
                }
                return true;
            case MotionEvent.ACTION_MOVE:
                if (twoFinger) {
                    float averageY = averageY(event);
                    wheelTravel += averageY - twoFingerY;
                    twoFingerY = averageY;
                    float notch = 48 * getResources().getDisplayMetrics().density;
                    while (Math.abs(wheelTravel) >= notch) {
                        twoFingerMoved = true;
                        // Fingers moving down scroll up, like a wheel turned up.
                        float delta = Math.signum(wheelTravel);
                        wheelTravel -= delta * notch;
                        input(NativeEngine.INPUT_WHEEL, x, y, 0, delta);
                    }
                } else if (leftDown) {
                    input(NativeEngine.INPUT_MOVE, x, y, 0, 0);
                }
                return true;
            case MotionEvent.ACTION_POINTER_UP:
                if (twoFinger && !twoFingerMoved && event.getPointerCount() == 2) {
                    twoFingerMoved = true;
                    rightClick(x, y);
                }
                return true;
            case MotionEvent.ACTION_UP:
                if (leftDown) {
                    input(NativeEngine.INPUT_MOVE, x, y, 0, 0);
                    input(NativeEngine.INPUT_BUTTON_UP, x, y, NativeEngine.BUTTON_LEFT, 0);
                }
                leftDown = false;
                twoFinger = false;
                return true;
            case MotionEvent.ACTION_CANCEL:
                leftDown = false;
                twoFinger = false;
                input(NativeEngine.INPUT_CANCEL, x, y, 0, 0);
                return true;
            default:
                return false;
        }
    }

    private static float averageY(MotionEvent event) {
        float sum = 0;
        int count = Math.min(event.getPointerCount(), 2);
        for (int i = 0; i < count; i++) {
            sum += event.getY(i);
        }
        return sum / count;
    }

    private void rightClick(float x, float y) {
        input(NativeEngine.INPUT_BUTTON_DOWN, x, y, NativeEngine.BUTTON_RIGHT, 0);
        input(NativeEngine.INPUT_BUTTON_UP, x, y, NativeEngine.BUTTON_RIGHT, 0);
    }

    private void rightClickCenter() {
        rightClick(view.getWidth() / 2f, view.getHeight() / 2f);
    }

    @SuppressWarnings("deprecation")
    @Override
    public void onBackPressed() {
        // Back opens or closes the game's menu, like a right click.
        rightClickCenter();
    }

    /** Windows virtual-key codes, which the scripts bind input classes to. */
    private static int virtualKey(int keyCode) {
        switch (keyCode) {
            case KeyEvent.KEYCODE_ENTER:
            case KeyEvent.KEYCODE_NUMPAD_ENTER:
            case KeyEvent.KEYCODE_DPAD_CENTER:
            case KeyEvent.KEYCODE_BUTTON_A:
                return 0x0D;
            case KeyEvent.KEYCODE_ESCAPE:
            case KeyEvent.KEYCODE_BUTTON_B:
                return 0x1B;
            case KeyEvent.KEYCODE_SPACE:
                return 0x20;
            case KeyEvent.KEYCODE_TAB:
                return 0x09;
            case KeyEvent.KEYCODE_DEL:
                return 0x08;
            case KeyEvent.KEYCODE_SHIFT_LEFT:
            case KeyEvent.KEYCODE_SHIFT_RIGHT:
                return 0x10;
            case KeyEvent.KEYCODE_CTRL_LEFT:
            case KeyEvent.KEYCODE_CTRL_RIGHT:
            case KeyEvent.KEYCODE_BUTTON_R1:
                return 0x11;
            case KeyEvent.KEYCODE_PAGE_UP:
                return 0x21;
            case KeyEvent.KEYCODE_PAGE_DOWN:
                return 0x22;
            case KeyEvent.KEYCODE_DPAD_LEFT:
                return 0x25;
            case KeyEvent.KEYCODE_DPAD_UP:
                return 0x26;
            case KeyEvent.KEYCODE_DPAD_RIGHT:
                return 0x27;
            case KeyEvent.KEYCODE_DPAD_DOWN:
                return 0x28;
            default:
                if (keyCode >= KeyEvent.KEYCODE_F1 && keyCode <= KeyEvent.KEYCODE_F12) {
                    return 0x70 + keyCode - KeyEvent.KEYCODE_F1;
                }
                if (keyCode >= KeyEvent.KEYCODE_A && keyCode <= KeyEvent.KEYCODE_Z) {
                    return 'A' + keyCode - KeyEvent.KEYCODE_A;
                }
                if (keyCode >= KeyEvent.KEYCODE_0 && keyCode <= KeyEvent.KEYCODE_9) {
                    return '0' + keyCode - KeyEvent.KEYCODE_0;
                }
                return 0;
        }
    }

    @Override
    public boolean onKeyDown(int keyCode, KeyEvent event) {
        int vk = virtualKey(keyCode);
        if (vk == 0) {
            return super.onKeyDown(keyCode, event);
        }
        if (event.getRepeatCount() == 0) {
            input(NativeEngine.INPUT_KEY_DOWN, 0, 0, vk, 0);
        }
        return true;
    }

    @Override
    public boolean onKeyUp(int keyCode, KeyEvent event) {
        int vk = virtualKey(keyCode);
        if (vk == 0) {
            return super.onKeyUp(keyCode, event);
        }
        input(NativeEngine.INPUT_KEY_UP, 0, 0, vk, 0);
        return true;
    }
}
