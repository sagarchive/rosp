package org.rosp.app;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.net.Uri;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Log;
import android.view.MotionEvent;
import android.view.View;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.nio.charset.Charset;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;

/** A window for ROSP. Everything inside it is drawn by the Rust runtime. */
public class MainActivity extends Activity {
    private static final String TAG = "ROSP";
    private static final Charset UTF_8 = Charset.forName("UTF-8");
    private static final int PICK = 1;
    private static final int MAX_APK = 128 << 20;
    /** Deep Java recursion inside ROSP uses native stack. */
    private static final long STACK = 64L << 20;

    private final LinkedBlockingQueue<Runnable> tasks = new LinkedBlockingQueue<Runnable>();
    private Screen screen;
    private volatile boolean running;
    /** While hidden, apps are paused and nothing is drawn. */
    private volatile boolean visible;
    /** When the worker last finished a task, to notice an app that hangs. */
    private volatile long alive;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        screen = new Screen(this);
        setContentView(screen);
        running = true;
        new Thread(null, new Runnable() {
            @Override
            public void run() { work(); }
        }, "rosp", STACK).start();
    }

    @Override
    protected void onDestroy() {
        running = false;
        super.onDestroy();
    }

    @Override
    protected void onResume() {
        super.onResume();
        visible = true;
    }

    @Override
    protected void onPause() {
        visible = false;
        super.onPause();
    }

    /** The only thread that enters native code. */
    private void work() {
        while (running) {
            alive = SystemClock.uptimeMillis();
            try {
                Runnable task = tasks.poll(visible ? 16 : 1000, TimeUnit.MILLISECONDS);
                while (task != null) {
                    task.run();
                    task = tasks.poll();
                }
            } catch (InterruptedException e) {
                return;
            }
            if (visible) screen.update();
            byte[] log = Native.log();
            if (log.length > 0) Log.i(TAG, new String(log, UTF_8));
        }
    }

    @Override
    public void onBackPressed() {
        if (SystemClock.uptimeMillis() - alive > 3000) {
            // An app inside ROSP is stuck. Only ending the process stops it.
            android.os.Process.killProcess(android.os.Process.myPid());
        }
        tasks.add(new Runnable() {
            @Override
            public void run() {
                if (Native.close()) return;
                runOnUiThread(new Runnable() {
                    @Override
                    public void run() { finish(); }
                });
            }
        });
    }

    private void pick() {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("application/vnd.android.package-archive");
        startActivityForResult(intent, PICK);
    }

    @Override
    protected void onActivityResult(int request, int result, Intent data) {
        final Uri uri = data == null ? null : data.getData();
        if (request != PICK || result != RESULT_OK || uri == null) return;
        tasks.add(new Runnable() {
            @Override
            public void run() {
                try {
                    Native.open(read(getContentResolver().openInputStream(uri)));
                } catch (IOException e) {
                    Log.w(TAG, "cannot read the chosen file", e);
                }
            }
        });
    }

    private static byte[] read(InputStream in) throws IOException {
        if (in == null) throw new IOException("no data");
        try {
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buffer = new byte[64 << 10];
            for (int n; (n = in.read(buffer)) > 0;) {
                out.write(buffer, 0, n);
                if (out.size() > MAX_APK) throw new IOException("file is too large");
            }
            return out.toByteArray();
        } finally {
            in.close();
        }
    }

    private final class Screen extends View {
        private final Object lock = new Object();
        private int[] pixels;
        private Bitmap bitmap;

        Screen(Context context) { super(context); }

        @Override
        protected void onSizeChanged(final int w, final int h, int oldW, int oldH) {
            if (w == 0 || h == 0) return;
            final float density = getResources().getDisplayMetrics().density;
            tasks.add(new Runnable() {
                @Override
                public void run() { start(w, h, density); }
            });
        }

        private void start(int w, int h, float density) {
            synchronized (lock) {
                pixels = new int[w * h];
                bitmap = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888);
            }
            Native.start(w, h, density);
            try {
                for (String file : getAssets().list("apps")) {
                    String label = file.substring(0, 1).toUpperCase() + file.substring(1, file.length() - 4);
                    Native.bundle(label.getBytes(UTF_8), read(getAssets().open("apps/" + file)));
                }
            } catch (IOException e) {
                Log.e(TAG, "cannot read bundled apps", e);
            }
        }

        /** Worker thread: draw a frame if anything changed. */
        void update() {
            if (pixels == null || !Native.frame(SystemClock.uptimeMillis(), pixels)) return;
            synchronized (lock) {
                int w = bitmap.getWidth();
                bitmap.setPixels(pixels, 0, w, 0, 0, w, bitmap.getHeight());
            }
            postInvalidate();
        }

        @Override
        protected void onDraw(Canvas canvas) {
            synchronized (lock) {
                if (bitmap != null) canvas.drawBitmap(bitmap, 0, 0, null);
            }
        }

        @Override
        public boolean onTouchEvent(MotionEvent event) {
            if (event.getAction() != MotionEvent.ACTION_DOWN) return true;
            final int x = (int) event.getX(), y = (int) event.getY();
            tasks.add(new Runnable() {
                @Override
                public void run() {
                    if (!Native.tap(x, y)) return;
                    runOnUiThread(new Runnable() {
                        @Override
                        public void run() { pick(); }
                    });
                }
            });
            return true;
        }
    }
}
