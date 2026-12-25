#!/usr/bin/env bash
# Build the kernel and a system disk into build/.
#
#   tools/build.sh          the bundled apps
#   tools/build.sh test     also the boot tests, which then run instead
#
# Without rustup's AArch64 target, build the core library from source:
#   BARE_CARGO="cargo -Z build-std=core,alloc,compiler_builtins -Z ..."
set -euo pipefail
cd "$(dirname "$0")/.."
target=aarch64-unknown-none-softfloat
bare() { # directory
    # shellcheck disable=SC2086 # BARE_CARGO is a command with arguments
    (cd "$1" && ${BARE_CARGO:-cargo} build --release --locked ${BARE_FLAGS:-})
}
mode=${1:-release}
out=build/$mode
mkdir -p "$out"

bare user
bin=user/target/$target/release
files=("bin/system=$bin/system" "bin/apphost=$bin/apphost")
for apk in tests/fixtures/apps/*.apk; do
    files+=("apps/$(basename "$apk")=$apk")
done
if [ "$mode" = test ]; then
    files+=("bin/selftest=$bin/selftest" "etc/tests=tests/boot/plan"
        "bin/btprobe=$bin/btprobe" "coretest.dex=tests/fixtures/apps/coretest.dex")
fi
hash=$(cargo run -q --release --locked -p mkimage -- "$out/system.img" "${files[@]}")
ROSP_IMAGE_SHA256=$hash bare kernel
cp "kernel/target/$target/release/rosp-kernel" "$out/kernel.elf"
[ -e "$out/data.img" ] || truncate -s 4M "$out/data.img"
echo "built $out: system image $hash"
