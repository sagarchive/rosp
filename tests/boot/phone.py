#!/usr/bin/env python3
"""Start build/release/rosp-phone.img the way the lk2nd bootloader does.

    tests/boot/phone.py DIR    saves screenshots to DIR

QEMU has no phone, but it has a phone's CPU, and RAM where phones have it. This
unpacks the boot image as lk2nd does, makes the changes lk2nd makes to the
device tree, and jumps to the kernel. Only addresses of devices that QEMU has
elsewhere are changed. Needs QEMU and dtc.
"""

import json
import os
import re
import socket
import struct
import subprocess
import sys
import tempfile
import time
import zlib

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
WIDTH, HEIGHT = 720, 1280
SCREEN = 0x83200000
# RAM the kernel's device tree does not mention, mapped like device registers.
STUB, WATCHDOG, RESTART = 0x50002000, 0x50000000, 0x50001000
FIRMWARE = (0x84A00000, 0x0E600000)
FORMATS = {
    "r5g6b5": (2, lambda v: ((v >> 11) * 255 // 31, (v >> 5 & 63) * 255 // 63, (v & 31) * 255 // 31)),
    "r8g8b8": (3, lambda v: (v >> 16, v >> 8 & 255, v & 255)),
    "x8r8g8b8": (4, lambda v: (v >> 16 & 255, v >> 8 & 255, v & 255)),
}


def unpack(path):
    """Kernel, device tree, ramdisk and command line, as lk2nd reads them."""
    with open(path, "rb") as f:
        image = f.read()
    magic, kernel_size, _, ramdisk_size, _, second, _, _, page, version = \
        struct.unpack_from("<8s9I", image)
    assert (magic, second, version) == (b"ANDROID!", 0, 0)
    pages = lambda n: -(-n // page) * page
    kernel = image[page:page + kernel_size]
    ramdisk = image[page + pages(kernel_size):][:ramdisk_size]
    gzip = zlib.decompressobj(31)
    kernel, tree = gzip.decompress(kernel), gzip.unused_data
    assert kernel[56:60] == b"ARM\x64" and tree[:4] == b"\xd0\x0d\xfe\xed"
    return kernel, tree, ramdisk, image[64:576].rstrip(b"\0").decode()


class Phone:
    def __init__(self, *, pixels="r8g8b8", base=0x80000000, gic=2, el2=False, cpu="cortex-a53",
                 serial=True, padding=0, ramdisk=None,
                 build="release"):
        self.tmp = tempfile.mkdtemp(prefix="rosp-phone-")
        path = lambda name: os.path.join(self.tmp, name)
        kernel, tree, image, command = unpack(os.path.join(ROOT, "build", build, "rosp-phone.img"))
        assert "lk2nd.pass-simplefb" in command
        image = ramdisk(image) if ramdisk else image
        self.pixels, self.stride = pixels, WIDTH * FORMATS[pixels][0] + padding
        at_tree, at_image = base + 0x1E00000, base + 0x2000000

        with open(path("tree"), "wb") as f:
            f.write(tree)
        put = lambda node, name, *cells, kind="x": subprocess.run(
            ["fdtput", "-p", "-t", kind, path("tree"), node, name,
             *(c if kind == "s" else f"{c:x}" for c in cells)], check=True)
        # What lk2nd does.
        size = self.stride * HEIGHT
        put("/memory@80000000", "reg", 0, base, 0, 0xC0000000 - base)
        put("/chosen", "bootargs", command, kind="s")
        put("/chosen", "linux,initrd-start", at_image)
        put("/chosen", "linux,initrd-end", at_image + len(image))
        put("/chosen", "rng-seed", *range(1, 17))
        for cells in ("#address-cells", "#size-cells"):
            put("/chosen", cells, 2)
        put("/chosen", "ranges")
        put(f"/reserved-memory/cont-splash@{SCREEN:x}", "reg", 0, SCREEN, 0, size)
        screen = f"/chosen/framebuffer@{SCREEN:x}"
        put(screen, "reg", 0, SCREEN, 0, size)
        put(screen, "compatible", "simple-framebuffer", kind="s")
        put(screen, "format", pixels, kind="s")
        for name, value in (("width", WIDTH), ("height", HEIGHT), ("stride", self.stride)):
            put(screen, name, value)
        # What QEMU has elsewhere. The two registers are plain RAM, to see
        # what the kernel writes.
        put("/timer", "interrupts", 1, 13, 4, 1, 14, 4, 1, 11, 4, 1, 10, 4)
        put("/soc@0/watchdog@b017000", "reg", WATCHDOG, 0x1000)
        put("/soc@0/restart@4ab000", "reg", RESTART, 4)
        controller = "/soc@0/interrupt-controller@b000000"
        if gic == 3:
            put(controller, "compatible", "arm,gic-v3", kind="s")
            put(controller, "reg", 0x8000000, 0x10000, 0x80A0000, 0xF60000)
        else:
            put(controller, "reg", 0x8000000, 0x1000, 0x8010000, 0x1000)
        if serial:
            put("/soc@0/serial@9000000", "compatible", "arm,pl011", kind="s")
            put("/soc@0/serial@9000000", "reg", 0x9000000, 0x1000)

        # A phone's RAM is not empty: put garbage in the kernel's variables.
        size = struct.unpack_from("<Q", kernel, 16)[0]
        load = {base: kernel + b"\xA5" * (size - len(kernel)), at_image: image,
                WATCHDOG: b"\xFF" * 4096, RESTART: b"\xFF" * 4,
                # ldr x0, tree; ldr x1, kernel; br x1
                STUB: struct.pack("<4I2Q", 0x58000080, 0x580000A1, 0xD61F0020, 0, at_tree, base)}
        self.image = (at_image, image)
        with open(path("tree"), "rb") as f:
            load[at_tree] = f.read()
        devices = []
        for at, data in load.items():
            with open(path(f"{at:x}.bin"), "wb") as f:
                f.write(data)
            devices += ["-device", f"loader,file={path(f'{at:x}.bin')},addr={at:#x},force-raw=on"]
        self.log = path("serial.log")
        open(self.log, "w").close()
        self.qemu = subprocess.Popen(
            ["qemu-system-aarch64", "-M", f"virt,gic-version={gic}" + (",virtualization=on" * el2),
             "-cpu", cpu, "-m", "3G", "-display", "none", "-monitor", "none",
             "-serial", "file:" + self.log, "-qmp", f"unix:{path('qmp')},server,nowait",
             *devices, "-device", f"loader,addr={STUB:#x},cpu-num=0"])
        for _ in range(100):
            try:
                self.qmp = socket.socket(socket.AF_UNIX)
                self.qmp.connect(path("qmp"))
                break
            except OSError:
                time.sleep(0.1)
        self.replies = self.qmp.makefile("r")
        self.replies.readline()
        self.command("qmp_capabilities")

    def command(self, name, **arguments):
        self.qmp.sendall(json.dumps({"execute": name, "arguments": arguments}).encode() + b"\n")
        while True:
            reply = json.loads(self.replies.readline())
            if "return" in reply:
                return reply["return"]
            if "error" in reply:
                raise RuntimeError(reply["error"])

    def memory(self, at, size):
        path = os.path.join(self.tmp, "memory")
        self.command("pmemsave", val=at, size=size, filename=path)
        with open(path, "rb") as f:
            return f.read()

    def mapped(self, physical):
        """Whether the kernel's page tables reach a physical address."""
        address = 0xFFFF000000000000 + physical
        reply = self.command("human-monitor-command", **{"command-line": f"gva2gpa {address:#x}"})
        return "Unmapped" not in reply

    def screen(self):
        """The screen as RGB bytes."""
        size, decode = FORMATS[self.pixels]
        raw = self.memory(SCREEN, self.stride * HEIGHT)
        seen, out = {}, bytearray()
        for y in range(HEIGHT):
            row = raw[y * self.stride:][:WIDTH * size]
            for x in range(0, len(row), size):
                pixel = row[x:x + size]
                if pixel not in seen:
                    seen[pixel] = bytes(decode(int.from_bytes(pixel, "little")))
                out += seen[pixel]
        return bytes(out)

    def settled(self, seconds=100):
        """Wait until something is shown and it stops changing."""
        end, last = time.time() + seconds, None
        while time.time() < end:
            now = self.memory(SCREEN, self.stride * HEIGHT)
            if now == last and any(now):
                return self.screen()
            last = now
            time.sleep(2)
        raise AssertionError("the screen never settled:\n" + self.text())

    def text(self):
        with open(self.log, errors="replace") as f:
            return f.read()

    def wait_for(self, pattern, seconds=100):
        end = time.time() + seconds
        while time.time() < end:
            if re.search(pattern, self.text()):
                return
            time.sleep(0.1)
        raise AssertionError(f"never logged {pattern!r}:\n{self.text()}")

    def stop(self):
        self.qemu.kill()
        self.qemu.wait()


def save_png(path, rgb):
    chunk = lambda kind, data: (struct.pack(">I", len(data)) + kind + data
                                + struct.pack(">I", zlib.crc32(kind + data)))
    rows = b"".join(b"\0" + rgb[y * WIDTH * 3:(y + 1) * WIDTH * 3] for y in range(HEIGHT))
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n"
                + chunk(b"IHDR", struct.pack(">IIBBBBB", WIDTH, HEIGHT, 8, 2, 0, 0, 0))
                + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def main(out):
    os.makedirs(out, exist_ok=True)
    launcher = None
    # Every way a phone may differ that the kernel claims to handle.
    for name, options in {
        "as on a Moto G 2015": {},
        "no serial port, only the screen": {"serial": False},
        "RAM elsewhere": {"base": 0x60000000},
        "GICv3, as in phones since 2016": {"gic": 3, "cpu": "cortex-a76"},
        "GICv3, started by a hypervisor": {"gic": 3, "el2": True, "cpu": "max"},
        "32-bit pixels, padded rows": {"pixels": "x8r8g8b8", "padding": 64, "el2": True},
        "16-bit pixels": {"pixels": "r5g6b5"},
    }.items():
        phone = Phone(**options)
        try:
            if options.get("serial", True):
                phone.wait_for(r"ready after")
                assert "installed org.rosp.counter" in phone.text()
            shown = phone.settled()
            if launcher is None:
                launcher = shown
                save_png(os.path.join(out, "phone.png"), shown)
            elif options.get("pixels") != "r5g6b5":
                assert shown == launcher, "the picture differs"
            else:
                assert max(abs(a - b) for a, b in zip(shown, launcher)) <= 8, "colors are off"
            assert phone.memory(WATCHDOG + 8, 4) == bytes(4), "the watchdog is still running"
            # Memory of the phone's firmware: never written, and unreachable.
            assert not any(phone.memory(*FIRMWARE)), "wrote to firmware memory"
            inside = range(FIRMWARE[0], sum(FIRMWARE), 0x100000)
            assert not any(map(phone.mapped, [*inside, 0x81800000, 0xB0000000]))
            assert phone.mapped(0x93000000) and phone.mapped(SCREEN)
            at, image = phone.image
            assert phone.memory(at, len(image)) == image, "the system image changed"
        except BaseException:
            save_png(os.path.join(out, "failed.png"), phone.screen())
            print(name, phone.text(), sep="\n")
            raise
        finally:
            phone.stop()
        print("ok:", name)

    # A damaged image must stop the boot and leave the reason on the screen.
    damaged = lambda image: image[:9999] + bytes([image[9999] ^ 1]) + image[10000:]
    phone = Phone(ramdisk=damaged)
    try:
        phone.wait_for("system image was modified")
        save_png(os.path.join(out, "phone-refused.png"), phone.settled())
        assert "pid 1 started" not in phone.text()
    finally:
        phone.stop()
    print("ok: damaged system image refused")

    # With build/test, the system runs its tests and turns the phone off.
    phone = Phone(build="test")
    try:
        phone.wait_for("powering off", 600)
        time.sleep(1)
        assert phone.memory(RESTART, 4) == bytes(4), "still powered"
        # There is no network card or radio here, and nothing else may fail.
        failed = set(re.findall(r"^\[test\] (.*): FAILED", phone.text(), re.M))
        failed = {" ".join(name.split()[-1:]) for name in failed}
        assert failed == {"isolation", "network", "revoked", "radio", "attributed"}, failed
        assert "connect: got Err(Unreachable)" in phone.text(), "isolation failed elsewhere"
    finally:
        phone.stop()
    print("ok: in-OS tests that need no network, and power off")
    print("phone test passed")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) == 2 else sys.exit(__doc__))
