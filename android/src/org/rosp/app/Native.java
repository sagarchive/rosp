package org.rosp.app;

/** Implemented in android/native. Call from one thread only. */
final class Native {
    static { System.loadLibrary("rosp"); }

    private Native() {}

    static native void start(int width, int height, float density);
    static native void bundle(byte[] label, byte[] apk);
    static native void open(byte[] apk);
    /** False if the launcher was already showing. */
    static native boolean close();
    /** True if the user asked to pick an APK. */
    static native boolean tap(int x, int y);
    /** Advance the clock and draw. False if nothing changed. */
    static native boolean frame(long now, int[] pixels);
    static native byte[] log();
}
