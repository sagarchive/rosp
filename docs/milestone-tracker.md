# Milestone tracker

"Done" means the completion evidence exists as an automated test. Everything has been tested in QEMU only, including the phone image.

| Milestone | Status | What exists | What is missing |
|-----------|--------|-------------|-----------------|
| M0 Research and architecture | Partial | Architecture, matrix, risk register | Pinned Android reference sources, RFCs |
| M1 Development infrastructure | Done | Workspace, cross-compilation, QEMU boot tests in CI | |
| M2 OS foundation | Partial | Rust user space boots; process management; crash-safe store | Writable file system, service restart |
| M3 IPC and Binder | Partial | Request/reply between processes, service names | Parcel, AIDL, Binder compatibility |
| M4 APK infrastructure | Partial | Parsing, v2/v3 signatures, manifest, signer pinning | Installing at run time |
| M5 DEX runtime | Partial | Parser, structural verifier, interpreter, class loading | Type-checking verifier, JIT |
| M6 Java runtime | Partial | Object model, garbage collector, core classes | Threads, reflection, most of the library |
| M7 Android framework | Partial | An unmodified Hello World APK runs | Services, intents, most APIs |
| M8 Native compatibility | Not started | | JNI, linker, Bionic ABI |
| M9 Graphics | Partial | G0 software rendering, G1 VirtIO-GPU scanout | GPU acceleration, EGL, Vulkan |
| M10 Connectivity | Partial | TCP/IP, BLE central, WPA2 station | Every physical radio, Bluetooth Classic |
| M11 Multimedia | Not started | | |
| M12 Security | Partial | Sandboxing, W^X, image hash, network policy | Keystore, verified kernel, ASLR, SELinux equivalent |
| M13 System UI | Partial | Launcher, status bar, network panel | Settings, notifications, lock screen, keyboard |
| M14 Android compatibility | Not started | | |
| M15 Performance | Not started | | |
| M16 Physical device | Partial | [Images](phone.md) for eleven Snapdragon chips and the Helio G85, drivers for buttons and three makes of touch screen, developer screen, safe start | A start on a real phone; storage, radios, sound |
| M17 Rust kernel | Partial | User space runs without Linux, on one core | Multiple cores, power management, real drivers, Linux system calls |

## Suggested next steps

1. **Threads** in the runtime. Nearly every real app needs them, and Android forbids network access on the main thread.
2. **Intents, `SharedPreferences`, `ImageView`, `ScrollView`, `EditText`** and an on-screen keyboard.
3. **Run open-source APKs** (F-Droid) and let their missing-class errors set the order of work.
4. **Start the phone image on a Moto G 2015** and fix what differs from the tests.
5. **Decide on the generic system image route** in [phone.md](phone.md#routes-to-any-phone), which trades ROSP's kernel for working hardware.
