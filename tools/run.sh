#!/usr/bin/env bash
# Boot build/release in a window: tools/run.sh [extra QEMU arguments]
#
# Uses hardware virtualization on Apple Silicon and on AArch64 Linux with KVM,
# and falls back to emulation. Set ROSP_ACCEL=tcg to force emulation.
set -euo pipefail
cd "$(dirname "$0")/../build/release"
accel=(-accel tcg)
case ${ROSP_ACCEL:-$(uname -s)-$(uname -m)} in
Darwin-arm64) accel=(-accel hvf "${accel[@]}") ;;
Linux-aarch64) [ -w /dev/kvm ] && accel=(-accel kvm "${accel[@]}") ;;
esac
exec qemu-system-aarch64 -M virt "${accel[@]}" -cpu max -m 1G -kernel kernel.img \
    -global virtio-mmio.force-legacy=false -serial mon:stdio \
    -drive if=none,format=raw,readonly=on,id=system,file=system.img \
    -device virtio-blk-device,drive=system,serial=rosp-system \
    -drive if=none,format=raw,id=data,file=data.img \
    -device virtio-blk-device,drive=data,serial=rosp-data \
    -netdev user,id=net -device virtio-net-device,netdev=net \
    -device virtio-gpu-device,xres=480,yres=854 \
    -device virtio-tablet-device -device virtio-rng-device "$@"
