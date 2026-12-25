#!/usr/bin/env bash
# Build the kernel, a system disk and a phone image into build/.
#
#   tools/build.sh          build/release: the bundled apps
#   tools/build.sh test     build/test: also the boot tests, which run instead
#   tools/build.sh all      both
#   tools/build.sh quick    build/release, optimized less: rebuilds about 3x faster
#
# Without rustup's AArch64 target, build the core library from source; see
# docs/architecture.md.
set -euo pipefail
cd "$(dirname "$0")/.."
target=aarch64-unknown-none-softfloat
bare() { # directory
    # shellcheck disable=SC2086 # BARE_CARGO is a command with arguments
    (cd "$1" && ${BARE_CARGO:-cargo} build --release --locked ${BARE_FLAGS:-})
}
case ${1:-release} in
release | test) modes=("${1:-release}") ;;
all) modes=(release test) ;;
quick)
    modes=(release)
    export CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
    ;;
*) sed -n '2,8s/^# \?//p' "$0" >&2; exit 2 ;;
esac

# Independent of each other, so build them side by side.
bare user & user=$!
bare kernel & kernel=$!
cargo build -q --release --locked -p mkimage & mkimage=$!
wait $user; wait $kernel; wait $mkimage

bin=user/target/$target/release
fixtures=tests/fixtures/apps
for mode in "${modes[@]}"; do
    out=build/$mode
    mkdir -p "$out"
    files=("bin/system=$bin/system" "bin/apphost=$bin/apphost")
    for apk in "$fixtures"/*.apk; do
        files+=("apps/$(basename "$apk")=$apk")
    done
    if [ "$mode" = test ]; then
        files+=("bin/selftest=$bin/selftest" "bin/btprobe=$bin/btprobe"
            "coretest.dex=$fixtures/coretest.dex" "bench.dex=$fixtures/bench.dex"
            "etc/tests=tests/boot/plan")
    fi
    hash=$(target/release/mkimage "kernel/target/$target/release/rosp-kernel" \
        "$out/kernel.img" "$out/system.img" "${files[@]}")
    # What Android bootloaders expect: compressed kernel, then device tree.
    dtc -q -I dts -O dtb -o "$out/phone.dtb" phone/qcom-2015-2018.dts
    gzip -9nc "$out/kernel.img" | cat - "$out/phone.dtb" > "$out/phone.kernel"
    arguments=lk2nd.pass-simplefb=autorefresh
    target/release/mkbootimg "$out/phone.kernel" "$out/system.img" \
        "$arguments" "$out/rosp-phone.img"
    target/release/mkbootimg "$out/phone.kernel" "$out/system.img" \
        "$arguments rosp.safe" "$out/rosp-phone-safe.img"
    rm "$out/phone.dtb" "$out/phone.kernel"
    [ -e "$out/data.img" ] || truncate -s 4M "$out/data.img"
    echo "built $out: system image $hash"
done
