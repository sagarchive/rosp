#!/usr/bin/env bash
# Is the virtual Moto G3 right? Start mainline Linux on it, whose drivers for
# this phone other people wrote and use on real ones, and see that they find
# the touch chip and report the same touch. Takes about 20 minutes the first
# time and 3 GB in build/moto.
#
# Needs what ../emulator.sh needs, gcc-aarch64-linux-gnu, bc, flex, bison,
# device-tree-compiler and tools/build.sh.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
out=$root/build/moto
read -r emulator lk2nd < <("$here/../emulator.sh")
export ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- KCONFIG_ALLCONFIG=$here/config
commit=a79543c10b2022bbe6bc557a4c2f945f3b959e9e
tree=qcom/msm8916-motorola-osprey.dtb

[ -d "$out/linux/.git" ] || git init -q "$out/linux"
cd "$out/linux"
if [ "$(git rev-parse -q --verify HEAD || true)" != $commit ]; then
    git fetch -q --depth 1 https://github.com/torvalds/linux $commit
    git checkout -qf $commit
fi
cmp -s "$here/config" rosp.config || { make -s allnoconfig && cp "$here/config" rosp.config; }
make -s -j"$(nproc)" Image $tree >"$out/linux.log" 2>&1 || { tail -30 "$out/linux.log"; exit 1; }

cp arch/arm64/boot/dts/$tree "$out/linux.dtb"
# The virtual phone has no engine that copies memory for the I2C controller.
fdtput -d "$out/linux.dtb" /soc@0/i2c@78b6000 dmas dma-names
gzip -c arch/arm64/boot/Image | cat - "$out/linux.dtb" >"$out/linux-kernel"
"${CROSS_COMPILE}gcc" -static -O2 -o "$out/init" "$here/init.c"
python3 "$here/check.py" "$out" "$root/target/release/mkbootimg" "$emulator" "$lk2nd"
