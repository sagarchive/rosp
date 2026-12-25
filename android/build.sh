#!/usr/bin/env bash
# Build build/ROSP.apk, which runs ROSP's runtime as an app on 64-bit ARM
# Android 7 or newer. No SDK or NDK needed. On Ubuntu:
#   apt install default-jdk-headless aapt dalvik-exchange apksigner zipalign \
#       libandroid-23-java clang lld zip
#   rustup target add aarch64-linux-android
#
# Signs with the keystore in ROSP_KEYSTORE (password in ROSP_KEYSTORE_PASS), or
# with a throwaway key. Android refuses to update an app signed with another
# key, so builds signed with throwaway keys need the old one uninstalled first.
set -euo pipefail
cd "$(dirname "$0")/.."
unset JAVA_TOOL_OPTIONS _JAVA_OPTIONS
android=/usr/lib/android-sdk/platforms/android-23/android.jar
target=aarch64-linux-android
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# A stub to link against; the phone supplies the real libc.
clang --target=$target -shared -nostdlib -fno-builtin -fuse-ld=lld -Wl,-soname,libc.so \
    -o "$work/libc.so" android/native/libc.c
# 16 KiB alignment is required by newer phones.
flags="-Clinker=clang -Cpanic=abort"
for arg in --target=$target -fuse-ld=lld -nostdlib -Wl,--no-undefined \
    -Wl,-z,max-page-size=16384 -Wl,-soname,librosp.so "$work/libc.so"; do
    flags+=" -Clink-arg=$arg"
done
# shellcheck disable=SC2086 # BARE_CARGO is a command with arguments
(cd android/native && CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS=$flags \
    ${BARE_CARGO:-cargo} build --release --locked --target $target ${ANDROID_FLAGS:-})

mkdir -p "$work/apk/lib/arm64-v8a" "$work/apk/assets/apps" "$work/classes" build
cp android/native/target/$target/release/librosp.so "$work/apk/lib/arm64-v8a/"
cp tests/fixtures/apps/{hello,counter}.apk "$work/apk/assets/apps/"
javac -nowarn -Xlint:-options -source 8 -target 8 -bootclasspath "$android" \
    -d "$work/classes" android/src/org/rosp/app/*.java
dalvik-exchange --dex --output="$work/apk/classes.dex" "$work/classes"
aapt package -f -M android/AndroidManifest.xml -S android/res -I "$android" -F "$work/raw.apk"
(cd "$work/apk" && zip -qr ../raw.apk .)
zipalign -f -p 4 "$work/raw.apk" "$work/aligned.apk"

keystore=${ROSP_KEYSTORE:-$work/key.p12}
export ROSP_KEYSTORE_PASS=${ROSP_KEYSTORE_PASS:-throwaway}
[ -e "$keystore" ] || keytool -genkeypair -keystore "$keystore" -storetype PKCS12 \
    -storepass:env ROSP_KEYSTORE_PASS -alias rosp -keyalg RSA -keysize 2048 \
    -dname "CN=ROSP" -validity 10000 2>/dev/null
apksigner sign --ks "$keystore" --ks-pass env:ROSP_KEYSTORE_PASS --v4-signing-enabled false \
    --out build/ROSP.apk "$work/aligned.apk"
apksigner verify --min-sdk-version 24 build/ROSP.apk
ls -l build/ROSP.apk
