#!/usr/bin/env bash
# Rebuild tests/fixtures/apps from the sources in apps/.
#
# The APKs come from the stock Android toolchain (javac, dx, aapt, zipalign,
# apksigner), so they are what a real build produces, not something written to
# suit ROSP. On Ubuntu:
#   apt install default-jdk-headless aapt dalvik-exchange apksigner zipalign libandroid-23-java
#
# The signing keys are generated here, used once and deleted.
set -euo pipefail
cd "$(dirname "$0")/../.."
unset JAVA_TOOL_OPTIONS _JAVA_OPTIONS
android=/usr/lib/android-sdk/platforms/android-23/android.jar
out=tests/fixtures/apps
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"

compile() { # app classpath
    mkdir -p "$work/$1/classes" "$work/$1/gen"
    # Java 8 class files are the newest that dx accepts.
    find "apps/$1/src" "$work/$1/gen" -name '*.java' 2>/dev/null |
        xargs javac -nowarn -Xlint:-options -source 8 -target 8 ${2:+-bootclasspath "$2"} -d "$work/$1/classes"
    dalvik-exchange --dex --output="$work/$1/classes.dex" "$work/$1/classes"
}

key() { # name alg args...
    local name=$1 alg=$2; shift 2
    keytool -genkeypair -keystore "$work/$name.p12" -storetype PKCS12 -storepass throwaway \
        -alias k -keyalg "$alg" "$@" -dname "CN=ROSP test fixture" -validity 10000 2>/dev/null
}
key ec EC -groupname secp256r1
key rsa RSA -keysize 2048

build() { # app key signer-args...
    local app=$1 key=$2; shift 2
    mkdir -p "$work/$app/gen"
    local res=(); [ -d "apps/$app/res" ] && res=(-S "apps/$app/res" -J "$work/$app/gen")
    aapt package -f -M "apps/$app/AndroidManifest.xml" -I "$android" "${res[@]}" -F "$work/$app/raw.apk"
    compile "$app" "$android"
    (cd "$work/$app" && zip -q raw.apk classes.dex)
    zipalign -f 4 "$work/$app/raw.apk" "$work/$app/aligned.apk"
    apksigner sign --ks "$work/$key.p12" --ks-pass pass:throwaway --min-sdk-version 24 \
        --v1-signing-enabled false --v4-signing-enabled false "$@" \
        --out "$out/$app.apk" "$work/$app/aligned.apk"
    apksigner verify --min-sdk-version 24 "$out/$app.apk"
}
build hello ec --v3-signing-enabled false
build counter rsa --v3-signing-enabled true

compile coretest ""
cp "$work/coretest/classes.dex" "$out/coretest.dex"
# Reference output from the JVM.
java -Dfile.encoding=UTF-8 -Dstdout.encoding=UTF-8 -Xss512k -cp "$work/coretest/classes" org.rosp.coretest.Main > "$out/coretest.expected"

compile bench ""
cp "$work/bench/classes.dex" "$out/bench.dex"
# Times differ from run to run; answers must not.
java -cp "$work/bench/classes" org.rosp.bench.Main | grep '^bench' > "$out/bench.expected"
ls -l "$out"
