#!/usr/bin/env bash
# Build QEMU with the virtual Moto G3 in moto_g3.c, and fetch the bootloader
# that goes into it. Prints the two paths. Takes about 10 minutes the first
# time; everything is kept in build/moto.
#
# Needs: git, ninja, gcc, python3 with venv, pkg-config, flex, bison, and the
# development files of glib 2, pixman and libfdt.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${MOTO_BUILD:-$here/../../build/moto}
mkdir -p "$out"
out=$(cd "$out" && pwd)
log=$out/build.log

clone() { # directory, address, commit
    [ -d "$out/$1/.git" ] || git init -q "$out/$1"
    if [ "$(git -C "$out/$1" rev-parse -q --verify HEAD || true)" != "$3" ]; then
        git -C "$out/$1" fetch -q --depth 1 "$2" "$3"
        git -C "$out/$1" checkout -qf "$3"
    fi
}

lk2nd=$out/lk2nd-msm8916.img
sum=8f5f788b45b96447517ff121f20841e6bfc95a5d7c4b48fdedb855d90f593144
if ! echo "$sum  $lk2nd" | sha256sum -c --status 2>/dev/null; then
    curl -fsSL -o "$lk2nd" \
        https://github.com/msm8916-mainline/lk2nd/releases/download/23.1/lk2nd-msm8916.img
    echo "$sum  $lk2nd" | sha256sum -c --status ||
        { echo "lk2nd-msm8916.img is not the expected file" >&2; exit 1; }
fi

# Everything the emulator is made from, so that a finished one can be reused.
key=$(cat "$here"/{emulator.sh,qemu.patch,moto_g3.c,moto_g3_clocks.h.inc} | sha256sum | cut -c 1-16)
emulator=$out/emulator-$key
if [ -x "$emulator" ]; then
    echo "$emulator $lk2nd"
    exit 0
fi

{
    # Version 8.2.2, and the one part of it that lives elsewhere.
    clone qemu https://github.com/qemu/qemu 11aa0b1ff115b86160c4d37e7c37e6a6b13b77ea
    parts=qemu/subprojects/keycodemapdb
    clone $parts https://github.com/qemu/keycodemapdb f5772a62ec52591ff6870b7e8ef32482371f22c6
    cd "$out/qemu"
    if ! cmp -s "$here/qemu.patch" rosp.patch; then
        git checkout -q -- hw target tests
        git apply "$here/qemu.patch"
        cp "$here/qemu.patch" rosp.patch
    fi
    for file in moto_g3.c moto_g3_clocks.h.inc; do
        cmp -s "$here/$file" "hw/arm/$file" || cp "$here/$file" "hw/arm/$file"
    done
    mkdir -p build
    cd build
    [ -e build.ninja ] || ../configure --target-list=aarch64-softmmu \
        --without-default-features --enable-tcg --enable-pixman --enable-fdt=system \
        --disable-docs --disable-werror --disable-download
    ninja qemu-system-aarch64
    rm -f "$out"/emulator-*
    cp qemu-system-aarch64 "$emulator"
} >"$log" 2>&1 || { tail -30 "$log" >&2; exit 1; }
echo "$emulator $lk2nd"
