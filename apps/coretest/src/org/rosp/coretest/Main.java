package org.rosp.coretest;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.Iterator;
import java.util.List;
import java.util.Map;

/**
 * Prints the result of core language and library behaviour. The expected output
 * is recorded by running this same class on a stock JVM, so the ROSP runtime is
 * tested against an independent implementation.
 */
public class Main {
    static int initCount;
    static final long BIG = 0x123456789ABCDEFL;
    static final double RATIO = 2.5;
    static final String NAME = "static";
    static final char LETTER = 'q';
    static final byte SMALL = -7;

    interface Shape { double area(); }

    static abstract class Base implements Shape {
        final String name;
        Base(String name) { this.name = name; }
        public String toString() { return name + "[" + area() + "]"; }
    }

    static class Circle extends Base {
        final double r;
        Circle(double r) { super("circle"); this.r = r; }
        public double area() { return r * r * 3; }
    }

    static class Square extends Base {
        final int side;
        Square(int side) { super("square"); this.side = side; }
        public double area() { return side * side; }
        public String toString() { return "a " + super.toString(); }
    }

    static class Lazy {
        static { initCount++; }
        static int value = 41;
        static int next() { return ++value; }
    }

    static class Key {
        final int id;
        Key(int id) { this.id = id; }
        public int hashCode() { return id % 3; }
        public boolean equals(Object o) { return o instanceof Key && ((Key) o).id == id; }
    }

    static class MyError extends RuntimeException {
        MyError(String m, Throwable cause) { super(m, cause); }
    }

    enum Color { RED, GREEN, BLUE; Color next() { return values()[(ordinal() + 1) % values().length]; } }

    static void p(Object o) { System.out.println(o); }

    static void ints() {
        int a = 1000003, b = -7;
        p(a + b); p(a - b); p(a * a); p(a / b); p(a % b); p(-a); p(~a);
        p(a << 5); p(b >> 1); p(b >>> 28); p(a & b); p(a | b); p(a ^ b);
        p(1 << 33); p(Integer.MIN_VALUE / -1); p(Integer.MIN_VALUE % -1);
        p((byte) 200); p((short) 70000); p((int) (char) -1); p((char) 65);
        p(a + 100000); p(5 - a); p(a * -3); p(a / 9); p(a % 9);
    }

    static void longs() {
        long a = BIG, b = -3;
        p(a + b); p(a * b); p(a / b); p(a % b); p(-a); p(a << 7); p(a >> 9); p(b >>> 3);
        p(a > b); p(a == b); p((int) a); p((long) -5); p(Long.MIN_VALUE / -1);
        p(a & 0xFFFF); p(a ^ b); p(Long.MAX_VALUE + 1);
    }

    static void floats() {
        double d = RATIO; float f = 1.1f; double nan = 0.0 / 0.0;
        p(d * 3); p(d / 0); p(-d / 0); p(nan); p(f); p(f * f); p((double) f); p(d % 1);
        p((int) 3.99); p((int) -3.99); p((int) nan); p((int) 1e20); p((long) -1e30);
        p((float) 1e40); p(nan < 1); p(nan > 1); p(nan == nan); p(1.0 / 3); p(100.0);
        p(1e7); p(1.0E-5); p(123456789.125); p(0.001); p(3.0f); p(1.0f / 3); p(-0.0);
        p(Math.max(3, 9)); p(Math.min(-1.5, 2)); p(Math.abs(-8)); p(Math.sqrt(2));
        p(Math.floor(-1.5)); p(Math.ceil(1.2)); p(Math.round(2.5)); p(Math.round(-2.5));
        p(Float.floatToIntBits(1.5f)); p(Double.doubleToLongBits(-2.0));
    }

    static void arrays() {
        int[] a = {5, 3, 9, 1};
        int[][] grid = new int[3][4];
        grid[1][2] = 7;
        long[] l = {1L, -2L}; byte[] b = {1, -2, 3}; char[] c = {'x', 'y'};
        boolean[] z = new boolean[2]; double[] d = {0.5, 1.5}; short[] s = {(short) 40000};
        String[] names = {"b", null, "a"};
        z[1] = true; b[0] += 127;
        Arrays.sort(a);
        p(Arrays.toString(a)); p(grid.length + "x" + grid[0].length + ":" + grid[1][2]);
        p(l[0] + l[1]); p(b[0]); p(c[1]); p(z[0] + "," + z[1]); p(d[0] + d[1]); p(s[0]);
        p(names[1]); p(a.clone()[3]); p(new String(c));
        int[] copy = new int[6];
        System.arraycopy(a, 1, copy, 2, 3);
        System.arraycopy(copy, 0, copy, 1, 5);
        p(Arrays.toString(copy));
        int sum = 0; for (int v : a) sum += v; p(sum);
    }

    static String sw(int i) {
        switch (i) { case 0: return "zero"; case 1: return "one"; case 2: return "two"; default: return "many"; }
    }

    static String sparse(int i) {
        switch (i) { case -500: return "low"; case 7: return "seven"; case 90000: return "high"; default: return "none"; }
    }

    static void control() {
        p(sw(0) + sw(1) + sw(2) + sw(3) + sw(-1));
        p(sparse(-500) + sparse(7) + sparse(90000) + sparse(8));
        int n = 0; for (int i = 0; i < 100; i++) { if (i % 2 == 0) continue; if (i > 50) break; n += i; } p(n);
        p(fib(20));
        Color c = Color.GREEN;
        switch (c) { case RED: p("r"); break; case GREEN: p("g " + c.next().next()); break; default: p("?"); }
        p(Color.valueOf("BLUE").ordinal()); p(c.compareTo(Color.BLUE)); p(c == Color.GREEN);
    }

    static int fib(int n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }

    static void strings() {
        String s = "Hello, W\u00f6rld";
        p(s.length()); p(s.charAt(8)); p(s.substring(7)); p(s.substring(0, 5)); p(s.indexOf("W"));
        p(s.indexOf('l')); p(s.lastIndexOf('l')); p(s.hashCode()); p(s.toUpperCase()); p(s.replace('l', 'L'));
        p(s.equals("Hello, " + "W\u00f6rld")); p("a".compareTo("c")); p("  trim ".trim() + "|");
        p(s.startsWith("Hell")); p(s.endsWith("x")); p(s.contains("lo,")); p("".isEmpty());
        p(String.valueOf(3.5) + 'c' + 1L + true + null + 2.0f);
        p(Arrays.toString("a,b,,c".split(","))); p(Integer.parseInt("-42") + 1); p(Integer.toHexString(-1));
        p(Integer.toString(255, 16)); p(Long.parseLong("99999999999")); p("x".equals(null)); p("Ab".equalsIgnoreCase("aB"));
        StringBuilder sb = new StringBuilder("abc");
        sb.append(1).append('x').append(2.5).insert(0, "<").reverse().setCharAt(0, '!');
        p(sb); p(sb.length()); sb.setLength(2); p(sb.toString()); sb.deleteCharAt(0); p(sb);
        p("crab \uD83E\uDD80".length()); p(new String("dup") == "dup"); p("lit" == "lit");
        p(String.format("%d-%s-%05d-%x-%.2f-%c%%", 5, "s", 42, 255, 3.14159, 'z'));
    }

    static int guarded(int mode) {
        try {
            if (mode == 0) return 1;
            if (mode == 1) throw new IllegalStateException("one");
            if (mode == 2) { Object o = "s"; return ((Integer) o).intValue(); }
            int[] a = new int[1]; return a[mode];
        } catch (IllegalStateException e) {
            return 10;
        } catch (ClassCastException e) {
            return 20;
        } finally {
            initCount += 100;
        }
    }

    static void exceptions() {
        initCount = 0;
        p(guarded(0) + guarded(1) + guarded(2)); p(initCount);
        try { guarded(5); } catch (ArrayIndexOutOfBoundsException e) { p("aioobe"); }
        try { p(1 / (initCount - 300 + (initCount > 300 ? -(initCount - 300) : 0))); } catch (ArithmeticException e) { p(e.getMessage()); }
        try { String s = null; s.length(); } catch (NullPointerException e) { p("npe"); }
        try { p(new int[-1]); } catch (NegativeArraySizeException e) { p("negative"); }
        try { Object[] o = new String[1]; o[0] = 1; } catch (ArrayStoreException e) { p("store"); }
        try { Integer.parseInt("x1"); } catch (NumberFormatException e) { p("nfe"); }
        try { "abc".charAt(9); } catch (StringIndexOutOfBoundsException e) { p("sioobe"); }
        try { throw new MyError("outer", new RuntimeException("inner")); }
        catch (MyError e) { p(e); p(e.getCause().getMessage()); }
        try { recurse(0); } catch (StackOverflowError e) { p("so"); }
        try { new ArrayList<String>().get(0); } catch (IndexOutOfBoundsException e) { p("ioobe"); }
        try { try { throw new RuntimeException("a"); } finally { p("fin"); } } catch (RuntimeException e) { p(e.getMessage()); }
    }

    static int recurse(int n) { return recurse(n + 1) + 1; }

    static void objects() {
        Shape[] shapes = {new Circle(2), new Square(3)};
        for (Shape s : shapes) { p(s); p(s instanceof Circle); }
        initCount = 0; p(Lazy.next()); p(Lazy.next()); p(initCount);
        p(NAME + LETTER + SMALL + BIG);
        Object o = shapes; p(o instanceof Object[]); p(o instanceof Shape[]); p(o instanceof String);
        p(new Key(4).equals(new Key(4))); p(Main.class.getName()); p("s".getClass().getSimpleName());
        Integer i = 127, j = 127; p(i == j); p(i.equals(j)); p(i.hashCode()); p(Boolean.TRUE); p(Long.valueOf(5).equals(5));
    }

    static void collections() {
        List<String> list = new ArrayList<String>();
        list.add("pear"); list.add("apple"); list.add(1, "fig"); list.add("kiwi");
        p(list); p(list.size()); p(list.indexOf("fig")); p(list.contains("nope")); list.remove(0); list.remove("kiwi");
        Collections.sort(list); p(list); list.set(0, "date"); p(list.get(0)); p(list.isEmpty());
        for (Iterator<String> it = list.iterator(); it.hasNext();) if (it.next().equals("date")) it.remove();
        p(list);
        Map<Key, String> map = new HashMap<Key, String>();
        for (int i = 0; i < 10; i++) map.put(new Key(i), "v" + i);
        p(map.size()); p(map.get(new Key(7))); p(map.get(new Key(70))); p(map.put(new Key(7), "new")); p(map.get(new Key(7)));
        p(map.remove(new Key(3))); p(map.containsKey(new Key(3))); p(map.size());
        Map<String, Integer> counts = new HashMap<String, Integer>();
        for (String w : "a b a c b a".split(" ")) { Integer n = counts.get(w); counts.put(w, n == null ? 1 : n + 1); }
        p(counts.get("a") + "" + counts.get("b") + counts.get("c"));
        int sum = 0; for (Map.Entry<String, Integer> e : counts.entrySet()) sum += e.getValue() * e.getKey().length(); p(sum);
        p(Arrays.asList(3, 1, 2));
    }

    static void garbage() {
        // Allocates far more than the heap limit; only collection keeps it alive.
        Object[] keep = new Object[64]; int check = 0;
        for (int i = 0; i < 200000; i++) { byte[] b = new byte[512]; b[1] = (byte) i; keep[i & 63] = b; }
        for (Object k : keep) check += ((byte[]) k)[1];
        p(check);
    }

    public static void main(String[] args) {
        ints(); longs(); floats(); arrays(); control(); strings(); exceptions(); objects(); collections(); garbage();
        p("done");
    }
}
