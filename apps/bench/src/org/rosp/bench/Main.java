package org.rosp.bench;

import java.util.ArrayList;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/** Fixed workloads. Each prints its answer, which must match a JVM, and its time. */
public class Main {
    interface Op { int apply(int x); }

    static class Add implements Op { public int apply(int x) { return x + 3; } }
    static class Mix implements Op { int seed = 7; public int apply(int x) { seed = seed * 31 + x; return seed; } }

    static int calls() { return fib(24); }

    static int fib(int n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }

    static int loops() {
        int x = 1;
        for (int i = 0; i < 1000000; i++) x = x * 1103515245 + 12345 ^ (x >>> 7);
        return x;
    }

    static int arrays() {
        boolean[] composite = new boolean[200000];
        int count = 0;
        for (int i = 2; i < composite.length; i++) {
            if (composite[i]) continue;
            count++;
            for (int j = i * 2; j < composite.length; j += i) composite[j] = true;
        }
        return count;
    }

    static int virtual() {
        Op[] ops = {new Add(), new Mix(), new Add()};
        int x = 0;
        for (int i = 0; i < 200000; i++) x = ops[i % 3].apply(x);
        return x;
    }

    static int strings() {
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < 20000; i++) sb.append(i).append(',');
        return sb.toString().hashCode();
    }

    static int collections() {
        Map<String, Integer> counts = new HashMap<String, Integer>();
        for (int i = 0; i < 20000; i++) {
            String key = "k" + i % 997;
            Integer n = counts.get(key);
            counts.put(key, n == null ? 1 : n + 1);
        }
        List<Integer> values = new ArrayList<Integer>(counts.values());
        Collections.sort(values);
        return values.size() * 1000 + values.get(values.size() - 1);
    }

    static int objects() {
        int sum = 0;
        for (int i = 0; i < 100000; i++) { int[] a = new int[8]; a[i & 7] = i; sum += a[3]; }
        return sum;
    }

    public static void main(String[] args) {
        String[] names = {"calls", "loops", "arrays", "virtual", "strings", "collections", "objects"};
        for (int i = 0; i < names.length; i++) {
            long start = System.currentTimeMillis();
            int answer = 0;
            switch (i) {
                case 0: answer = calls(); break;
                case 1: answer = loops(); break;
                case 2: answer = arrays(); break;
                case 3: answer = virtual(); break;
                case 4: answer = strings(); break;
                case 5: answer = collections(); break;
                case 6: answer = objects(); break;
            }
            System.out.println("bench " + names[i] + " " + answer);
            System.out.println("time " + names[i] + " " + (System.currentTimeMillis() - start));
        }
    }
}
