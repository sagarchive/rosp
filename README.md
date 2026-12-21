# ROSP (Rust Open Source Project)

A Rust-native, privacy-first, Android-compatible operating system, at a very early stage. The goal is to run unmodified Android APKs on Rust implementations of the platform.

Today the repository holds file-format parsers and two inspection tools. There is no runtime or bootable OS yet.

## What works

- **DEX parsing** for versions 035 to 041, including MUTF-8 strings. Files with a bad Adler-32 checksum or SHA-1 signature are rejected.
- **APK inspection**: lists ZIP entries, detects `AndroidManifest.xml` and finds native libraries.

## Not yet supported

- Parsing the DEX files inside an APK (`apk-inspect` reports an empty list)
- Decompressing APK entries
- APK signature verification
- Executing any code

## Layout

| Path | Contents |
|------|----------|
| `crates/contracts` | Shared types and errors |
| `crates/formats/dex-format` | DEX parser |
| `crates/formats/apk-format` | APK (ZIP) parser |
| `tools/dex-inspect` | Prints the structure of a DEX file |
| `tools/apk-inspect` | Prints APK contents as JSON |
| `tests/fixtures` | Sample Java class, DEX and APK |

## Build and run

Requires Rust 1.100.1, pinned in `rust-toolchain.toml`.

```sh
cargo build --workspace
cargo test --workspace
cargo run -p dex-inspect -- tests/fixtures/classes.dex
cargo run -p apk-inspect -- tests/fixtures/test.apk
```
