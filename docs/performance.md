# Performance

Measured on 25 December 2026. Repeat with `tools/build.sh test && tests/boot/boot.py test`, which prints the `time` lines.

ROSP has only been measured under QEMU's CPU emulation, which is many times slower than hardware. Use these numbers to compare changes, not to compare ROSP with Android.

## Runtime

Milliseconds for `apps/bench`, before and after the December work:

| Workload | Emulated, before | Emulated, now | x86-64 host, before | x86-64 host, now |
|----------|-----|-----|-----|-----|
| calls | 103 | 92 | 8 | 6 |
| loops | 475 | 472 | 52 | 32 |
| arrays | 187 | 184 | 19 | 13 |
| virtual | 211 | 202 | 19 | 13 |
| strings | 46 | 32 | 4 | 3 |
| collections | 212 | 173 | 13 | 13 |
| objects | 186 | 152 | 12 | 11 |

What changed: common integer operations skip the generic dispatch, step counting moved to calls and backward branches, and small allocations use per-size free lists.

## System

| Measure | Emulated |
|---------|----------|
| Kernel start to launcher ready | about 190 ms |
| Redrawing the whole 480 x 854 screen | 3 ms |

## Bottlenecks, in order

1. **Everything is interpreted.** The largest gain left is compiling hot methods to machine code.
2. **Whole frames are redrawn.** Any change lays out and paints the entire window on the CPU. Track changed regions first, then use the GPU.
3. **Layout measures text repeatedly.** Each frame wraps every label again. Cache the result until the text or width changes.
4. **One core.** The kernel cannot use more, and the runtime has no threads.
5. **Apps start cold.** Each launch verifies the signature and parses the DEX again. Keep results for bundled apps, and add a Zygote.
6. **Garbage collection stops the app** and visits the whole heap.

## Builds

| Step | Time |
|------|------|
| Rebuild images, nothing changed | under 1 s |
| Rebuild after an app changed | under 1 s, because the kernel is sealed after linking instead of recompiled |

CI caches compiled code between runs.
