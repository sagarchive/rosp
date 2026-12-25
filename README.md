# ROSP (Rust Open Source Project)

An operating system written in Rust that runs unmodified Android APKs, with its own kernel, runtime and framework. No Linux and no ART.

As an operating system it boots in QEMU. There are [images for some Snapdragon and MediaTek phones](docs/phone.md) that have not been tried on a real one yet. On other phones, its runtime and launcher can run [as an ordinary app](#on-an-android-phone). Either way, it runs only apps that stay within the small part of Android listed in the [compatibility matrix](docs/compatibility-matrix.md).

![Launcher, two apps and the network panel](docs/images/screens.png)

## What works

- **Kernel** for AArch64: memory protection, preemptive processes, IPC, shared memory, and virtio drivers for disk, network, display, pointer and entropy. It finds its hardware in the device tree, supports GICv2 and GICv3, and can draw on a screen the bootloader turned on. Volume and power buttons are enough to use it.
- **Apps**: each APK's signature is verified (v2 or v3), then it runs in its own process under its own UID.
- **DEX runtime**: verifier, interpreter, garbage collector and a core library. Its output is compared line by line with a stock JVM.
- **Framework**: activities, XML layouts, text, buttons, click handlers and timers.
- **Network control**: every connection is recorded against the app that made it. Apps without the `INTERNET` permission send nothing, and blocking an app cuts its open connections.
- **Bluetooth LE** central and **WPA2** station, as protocol stacks. They are tested against independent implementations, but there are no drivers for real radios.

## Build and run

Needs Rust (the version is pinned in `rust-toolchain.toml`), QEMU and `dtc` (the device tree compiler).

```sh
rustup target add aarch64-unknown-none-softfloat
tools/build.sh
tools/run.sh
```

Click an icon to open an app. Click the status bar for the network panel.

`tools/run.sh` uses hardware virtualization on Apple Silicon and on ARM Linux with KVM. That path is new and has not been tested; if it fails, run `ROSP_ACCEL=tcg tools/run.sh`.

## On an Android phone

`android/build.sh` makes `build/ROSP.apk`, for 64-bit ARM phones with Android 7 or newer. CI also attaches it to every run. It needs no root and asks for no permissions. **Open APK** in its launcher tries any APK on ROSP's runtime; most will stop and say which class is missing.

Android still runs the phone. The app contains ROSP's runtime, framework and launcher, not its kernel.

## Test

```sh
cargo test --workspace             # host tests
tools/build.sh test
tests/boot/boot.py test            # boots and tests from inside; needs `pip install bumble`
tests/boot/boot.py ui screenshots  # boots and taps through the interface
tests/boot/phone.py screenshots    # starts the phone image the way a phone does
tests/phone/start.sh               # checks the script that starts ROSP on a phone
tests/radio/wifi.sh                # checks WPA2 with aircrack-ng
tests/android/test.sh              # checks the Android app without a phone
```

CI runs all of these on every push.

## Layout

| Path | Contents |
|------|----------|
| `kernel` | Kernel: boot, memory, scheduling, system calls, drivers |
| `phone` | Hardware description for the phone image |
| `user` | Programs that run on it: system server, app host, tests |
| `crates/abi` | System-call interface shared by both |
| `crates/kcore` | Kernel logic that is testable on the host |
| `crates/formats` | DEX, APK, signature, manifest and resource parsers |
| `crates/runtime/dalvik` | DEX runtime and `java.*` classes |
| `crates/framework` | `android.*` classes |
| `crates/ui` | Drawing and text |
| `crates/drivers` | Drivers for chips found in phones: buttons, touch screens, power, I2C |
| `crates/embed`, `android` | ROSP as an Android app |
| `crates/bluetooth`, `crates/wifi` | Radio protocol stacks |
| `apps` | Sources of the test apps |
| `tools` | Build scripts and inspection tools |

## Documentation

- [ROSP on a phone](docs/phone.md)
- [Architecture](docs/architecture.md)
- [Compatibility matrix](docs/compatibility-matrix.md)
- [Milestone tracker](docs/milestone-tracker.md)
- [Subsystem audit](docs/subsystem-audit.md)
- [Performance](docs/performance.md)
- [Risk register](docs/risk-register.md)

The bundled font is a subset of Inter, under the SIL Open Font License (`crates/ui/assets/OFL.txt`).
