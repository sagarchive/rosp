#!/usr/bin/env bash
# Test build/ROSP.apk without a phone: tests/android/test.sh [screenshot dir]
#
# The same Rust source runs under a desktop JVM through real JNI, and the ARM64
# library inside the APK runs under qemu-aarch64. Needs also:
#   apt install default-jdk-headless qemu-user gcc-aarch64-linux-gnu \
#       libc6-dev-arm64-cross llvm unzip
set -euo pipefail
cd "$(dirname "$0")/../.."
unset JAVA_TOOL_OPTIONS _JAVA_OPTIONS
shots=$(realpath "${1:-build}")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

(cd android/native && cargo build --release --locked)
javac -nowarn -d "$work" android/src/org/rosp/app/Native.java tests/android/Harness.java
java -Djava.awt.headless=true --enable-native-access=ALL-UNNAMED -cp "$work" \
    -Djava.library.path=android/native/target/release org.rosp.app.Harness \
    tests/fixtures/apps "$shots"

unzip -q build/ROSP.apk -d "$work/apk"
so=$work/apk/lib/arm64-v8a/librosp.so
llvm-readelf -lW "$so" | awk '$1 == "LOAD" && $NF != "0x4000" { print "bad alignment:", $0; exit 1 }'
# libc.so must be the only dependency, and nothing may be relocated in code.
[ "$(llvm-readelf -d "$so" | grep -c NEEDED)" = 1 ]
llvm-readelf -d "$so" | grep -q 'NEEDED.*libc.so'
! llvm-readelf -d "$so" | grep -q TEXTREL
sysroot=/usr/aarch64-linux-gnu
ln -s $sysroot/lib/libc.so.6 "$work/libc.so"
aarch64-linux-gnu-gcc -D_GNU_SOURCE -O1 -w -o "$work/harness" tests/android/harness.c -lpthread -ldl
qemu-aarch64 -L $sysroot -E LD_LIBRARY_PATH="$work" "$work/harness" "$so" tests/fixtures/apps
