# Architecture

```text
 app process (uid 10000+)     app process        system server (uid 1000)
 ┌────────────────────────┐  ┌───────────┐      ┌──────────────────────────┐
 │ APK bytecode           │  │           │      │ package manager          │
 │ framework  (android.*) │  │    ...    │ IPC  │ window service, launcher │
 │ dalvik     (java.*)    │  │           ├─────►│ network policy           │
 └──────────┬─────────────┘  └─────┬─────┘      └────────────┬─────────────┘
 ═══════════╪══ system calls ══════╪═════════════════════════╪══════════════
 kernel     processes · memory · IPC · TCP/IP + flow log · store · virtio
```

## Boot

1. The bootloader loads the kernel anywhere in RAM and passes the address of a device tree, as it would for Linux. QEMU and phone bootloaders both do this.
2. The kernel reads the tree and maps only what it names. Code is read-only, data is never executable, and the page below the kernel stack is unmapped. RAM reserved for firmware is not mapped at all, because on a phone even a speculative access to it can reset the chip.
3. It starts the devices it finds. If the bootloader left a screen on, the log appears there until the launcher takes over.
4. It takes the system image from the bootloader or from disk, and compares its SHA-256 with the hash sealed into the kernel file by `tools/mkimage`. Any difference stops the boot.
5. It starts `bin/system`, which verifies the bundled APKs, gives each a UID, and draws the launcher.

Nothing verifies the kernel itself; that needs firmware support.

## Kernel

One core, one kernel stack, and never preempted while in the kernel. A system call that has to wait stores what it is waiting for in its process and returns to the scheduler. There are no locks, so there is no lock ordering to get wrong. The cost is that multi-core support will need a redesign.

User memory is only touched through a page-table walk that checks permissions, so a bad pointer is an error and never a kernel fault. Heap and stack pages are allocated on first use.

**IPC.** The system server registers named services. Any process can send a service a request of up to 4 KiB and waits for the reply. The kernel attaches the caller's PID and UID. If the service dies, the caller gets an error. This does the job of Binder but is not compatible with it.

**Windows.** An app draws into shared memory and grants it to the window service, which can only map it read-only.

**Storage.** A log-structured key-value store on the data disk. Each write is atomic: tests cut the power at every sector and check that the old or the new value survives. Keys are private to a UID, with a quota.

**Network.** smoltcp provides TCP/IP. Policy is checked before any packet is sent, and name lookups count as traffic because they can carry data out.

## Runtime

Bytecode is verified once per method: every instruction is complete, registers and indices are in range, and control flow reaches only instruction starts. Register types are not tracked. The runtime contains no `unsafe` code, so confused types can damage the app's own objects but not memory.

The process is the security boundary, not the runtime.

Garbage collection is mark-and-sweep. Registers are untyped, so every stack word that names a live object keeps it alive.

Classes and methods that do not exist raise `NoClassDefFoundError` and `NoSuchMethodError` with the missing name. Nothing is silently stubbed.

## Differences from the original plan

- The plan runs on Linux first and replaces the kernel in M17. The Rust kernel exists now instead. The cost is that native `.so` libraries, which expect Linux system calls, will take longer.
- Apps start as new processes from the system image. There is no Zygote yet.

## Building without rustup's target

`tools/build.sh` can build the core library from source when the prebuilt one is unavailable:

```sh
export BARE_CARGO="env RUSTC_BOOTSTRAP=1 cargo"
export BARE_FLAGS="-Z build-std=core,alloc,compiler_builtins -Z build-std-features=compiler-builtins-mem"
```
