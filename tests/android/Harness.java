package org.rosp.app;

import java.awt.image.BufferedImage;
import java.io.File;
import java.nio.file.Files;
import javax.imageio.ImageIO;

/** Drives the native library through real JNI, as MainActivity does. */
public class Harness {
    static final int W = 1080, H = 2340;
    static final int[] pixels = new int[W * H];
    static long now = 1000;

    static void check(boolean ok, String what) {
        if (!ok) throw new AssertionError(what);
        System.out.println("ok: " + what);
    }

    static void shot(String path) throws Exception {
        BufferedImage image = new BufferedImage(W, H, BufferedImage.TYPE_INT_RGB);
        image.setRGB(0, 0, W, H, pixels, 0, W);
        ImageIO.write(image, "png", new File(path));
    }

    static String log() throws Exception { return new String(Native.log(), "UTF-8"); }

    static void run(String apps, String out) throws Exception {
        check(Native.log().length == 0 && !Native.frame(now, pixels), "calls before start are harmless");
        Native.start(W, H, 2.625f);
        for (String name : new String[] {"counter", "hello"}) {
            Native.bundle(name.getBytes("UTF-8"), Files.readAllBytes(new File(apps, name + ".apk").toPath()));
        }
        check(Native.frame(now, pixels), "launcher draws");
        check(!Native.frame(now, pixels), "nothing is redrawn without a change");
        shot(out + "/android-launcher.png");
        check(!Native.tap(135, 300), "tap opens the first app");
        check(Native.frame(now, pixels), "app draws");
        for (int i = 0; i < 3; i++) Native.tap(540, 290);
        now += 1000;
        check(Native.frame(now, pixels), "app redraws after taps");
        shot(out + "/android-counter.png");
        check(Native.close() && !Native.close(), "back closes the app, then reports the launcher");
        Native.tap(405, 300);
        check(log().contains("I/Hello: onCreate org.rosp.hello"), "app log reaches the host");
        Native.close();
        check(Native.tap(675, 300), "the plus icon asks for an APK");
        Native.open("junk".getBytes("UTF-8"));
        check(Native.frame(now, pixels), "a bad APK leaves the launcher running");
        Native.open(null);
        check(!Native.frame(now, new int[7]), "a wrong-sized buffer is refused");

        long start = System.nanoTime();
        for (int i = 0; i < 20; i++) { Native.tap(135, 300); Native.frame(now, pixels); Native.close(); }
        System.out.println("launch and first frame: " + (System.nanoTime() - start) / 20_000_000 + " ms");
    }

    public static void main(final String[] args) throws Exception {
        final Throwable[] failure = new Throwable[1];
        Thread t = new Thread(null, new Runnable() {
            public void run() {
                try { Harness.run(args[0], args[1]); } catch (Throwable e) { failure[0] = e; }
            }
        }, "rosp", 64L << 20);
        t.start();
        t.join();
        if (failure[0] != null) { failure[0].printStackTrace(); System.exit(1); }
    }
}
