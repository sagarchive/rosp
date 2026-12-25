# Compatibility matrix

What an app can use. Anything not listed here is missing, and using it raises an exception that names it.

Evidence is an automated test that runs in CI.

## Tiers

| Tier | Capability | Status | Evidence |
|------|------------|--------|----------|
| C0 | APK inspection | Works | `crates/formats/apk-format` tests on `aapt` and `apksigner` output |
| C1 | DEX verification and execution | Works | `crates/runtime/dalvik/tests` |
| C2 | Java/Kotlin execution | Partial | 186 lines of output identical to a JVM. No threads. Kotlin untested |
| C3 | Android framework | Partial | Two APKs run in `tests/boot/boot.py ui` |
| C4 | JNI and NDK | Not started | |
| C5 | Graphics and input | Partial | Software drawing, single touch |
| C6 | Hardware and multimedia | Not started | |
| C7 | Broad app compatibility | Not started | |
| C8 | CDD/CTS | Not started | |

## APK

| Feature | Status |
|---------|--------|
| Stored and deflated entries, several DEX files | Works |
| Signature schemes v2 and v3 with RSA-2048 or ECDSA P-256 | Works |
| v1-only (JAR) signatures | Rejected |
| RSA-PSS, DSA, key rotation | No |
| Resources: strings, colors, dimensions, layouts | Default configuration only |
| Styles, themes, drawables, density and language variants | No |
| Installing an APK at run time | No: apps are bundled in the system image |

## Bytecode

All instructions up to DEX 039, except `invoke-polymorphic`, `invoke-custom`, `const-method-handle` and `const-method-type`. Lambdas work only if the build desugared them, which is the default for `minSdkVersion` below 26.

## `java.*`

| Package | Classes |
|---------|---------|
| `java.lang` | `Object`, `Class` (names only), `String`, `StringBuilder`, `StringBuffer`, boxed types, `Math`, `System`, `Enum`, `Throwable` and common exceptions |
| `java.util` | `ArrayList`, `HashMap`, `HashSet`, `Arrays`, `Collections` (`sort`, `reverse`) |
| `java.io` | `PrintStream` (for `System.out`) |
| `java.lang.reflect` | `Array.newInstance` |

Known differences: `keySet`, `values` and `entrySet` are snapshots. Iterators do not detect concurrent modification. `Arrays.asList` returns an ordinary list. `String.split` handles literal separators, not regular expressions.

## `android.*`

| Package | Classes |
|---------|---------|
| `android.app` | `Activity`: lifecycle, `setContentView`, `findViewById`, `finish` |
| `android.view` | `View`, `ViewGroup`, `OnClickListener`, layout parameters |
| `android.widget` | `LinearLayout`, `TextView`, `Button` |
| `android.os` | `Handler` (`post`, `postDelayed`, `removeCallbacks`), `Bundle` (always null) |
| `android.graphics` | `Color` |
| `android.util` | `Log` |

One activity per app. No intents, services, notifications or saved state.

## Radios

| Feature | Status |
|---------|--------|
| Bluetooth LE: scan, connect, GATT discovery, read, write, notifications | Works on ROSP against Bumble's virtual controller, over TCP |
| Bluetooth pairing, Classic audio, HID, LE Audio, peripheral role | No |
| Wi-Fi WPA2-Personal: scan, join, four-way handshake, CCMP | Library only. Checked with aircrack-ng |
| Wi-Fi WPA3, enterprise, group key renewal | No |
| Drivers for real Wi-Fi or Bluetooth chips | No |
