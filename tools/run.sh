#!/usr/bin/env bash
# Boot build/release in a window: tools/run.sh [extra QEMU arguments]
set -euo pipefail
cd "$(dirname "$0")/../build/release"
exec qemu-system-aarch64 -M virt -cpu cortex-a72 -m 1G -kernel kernel.elf \
    -global virtio-mmio.force-legacy=false -serial mon:stdio \
    -drive if=none,format=raw,readonly=on,id=system,file=system.img \
    -device virtio-blk-device,drive=system,serial=rosp-system \
    -drive if=none,format=raw,id=data,file=data.img \
    -device virtio-blk-device,drive=data,serial=rosp-data \
    -netdev user,id=net -device virtio-net-device,netdev=net \
    -device virtio-gpu-device,xres=480,yres=854 \
    -device virtio-tablet-device -device virtio-rng-device "$@"
