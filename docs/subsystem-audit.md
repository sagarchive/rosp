# Subsystem audit

Every subsystem in the project scope, checked against the code on 25 December 2026. "Works" means an automated test exercises it. The evidence is listed in the [compatibility matrix](compatibility-matrix.md).

| Subsystem | Status | What there is |
|-----------|--------|---------------|
| Init and boot services | Partial | `bin/system` starts first. No service restart |
| Process manager | Works | Isolation, preemption, exit events, limits |
| Memory management | Works | Paging, W^X, demand allocation, shared memory. No swap or ASLR |
| IPC and service manager | Works | Named services with verified caller identity |
| Binder-compatible IPC | Missing | |
| Bluetooth: HCI, L2CAP, GAP discovery, ATT/GATT | Works | LE central, against a virtual controller |
| Bluetooth: SMP, SDP, RFCOMM, A2DP, LE Audio, AVRCP, HFP, HID, OBEX | Missing | |
| Bluetooth manager, bonding, reconnection | Missing | |
| Wi-Fi management | Partial | WPA2 station library, not wired to the OS |
| Network stack, DNS, DHCP | Works | IPv4 TCP. UDP is used only by DNS and DHCP. No IPv6 |
| Audio server | Missing | |
| Camera service | Missing | |
| Media pipeline | Missing | |
| Graphics compositor | Partial | One app window at a time, software only |
| Window manager | Partial | Open, close, switch home |
| Input | Partial | Single touch, or volume and power buttons. No gestures or keyboard. Drivers for real chips are tested against simulations, not hardware |
| Storage | Partial | Crash-safe key-value store. No file system |
| Permission manager | Partial | Network only |
| Keystore | Missing | |
| Power and thermal management | Missing | |
| Sensors, location, telephony | Missing | |
| Package manager | Partial | Verifies and pins signers. Bundled apps only |
| Application runtime | Partial | No threads, JIT or reflection |
| System UI | Partial | Launcher, status bar, network panel, developer screen |
| Kernel | Partial | Finds its hardware in the device tree. One core. Tested only in QEMU |

## Running on phones

| Route | Status |
|-------|--------|
| As an app on 64-bit ARM Android 7 or newer | Works in tests; see `android/`. Uses ROSP's runtime, framework and launcher. Android provides the kernel, display and touch |
| [As the operating system](phone.md) on some Snapdragon phones | The real lk2nd bootloader starts it on a [virtual Moto G3](phone.md#the-virtual-moto-g3), where touch, buttons, restart and power off work. Not tried on a real phone |
| Replacing Android on "any phone" | Not possible with ROSP's kernel: touch, radios and power differ between models. See the [other routes](phone.md#routes-to-any-phone) |
