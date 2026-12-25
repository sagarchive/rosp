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
# Registers of a phone's parts, as plain RAM that keeps what is written to it.
PINS, CLOCKS, ARBITER, CHANNELS, OBSERVER, SERIAL_ENGINE = (
    0x51000000, 0x52000000, 0x53000000, 0x54000000, 0x55000000, 0x56000000)
FIRMWARE = (0x84A00000, 0x0E600000)
VOLUME_DOWN, VOLUME_UP, POWER = range(3)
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


def stock_mediatek(tree):
    """An image like the one a Redmi Note 9 comes with (header version 2)."""
    old = zlib.compressobj(wbits=31)
    old = old.compress(b"another kernel" * 1000) + old.flush()
    parts = {8: old, 16: b"another ramdisk", 24: b"", 1632: b"overlays" * 100, 1648: tree}
    head = bytearray(2048)
    # The addresses are those LineageOS uses for this phone.
    struct.pack_into("<8s10I", head, 0, b"ANDROID!", 0, 0x40080000, 0, 0x47C80000, 0, 0,
                     0x4BC80000, 2048, 2, 0)
    head[64:88] = b"bootopt=64S3,32N2,64N2\0\0"
    body = b""
    for size, part in parts.items():
        struct.pack_into("<I", head, size, len(part))
        if size == 1632:
            struct.pack_into("<Q", head, 1636, 2048 + len(body))
        body += part + bytes(-len(part) % 2048)
    return bytes(head) + body


class Redmi:
    """What differs when a MediaTek bootloader starts a repacked stock image."""
    WIDTH, HEIGHT, STRIDE = 1080, 2340, 1088 * 4
    WATCHDOG, KEYPAD, WRAPPER, OVERLAY = 0x50003000, 0x50004000, 0x50005000, 0x50006000

    @classmethod
    def image(cls, tmp):
        path = lambda name: os.path.join(tmp, name)
        source = os.environ.get("ROSP_MEDIATEK_DTB")
        if not source:
            source = path("mediatek.dtb")
            subprocess.run(["dtc", "-q", "-I", "dts", "-O", "dtb", "-o", source,
                            os.path.join(ROOT, "tests/fixtures/mediatek.dts")], check=True)
        with open(source, "rb") as f:
            tree = f.read()
        with open(path("stock.img"), "wb") as f:
            f.write(stock_mediatek(tree))
        release = os.path.join(ROOT, "build/release")
        subprocess.run([os.path.join(ROOT, "target/release/mkbootimg"), "repack",
                        path("stock.img"), os.path.join(release, "kernel.img"),
                        os.path.join(release, "system.img"), path("rosp.img")], check=True)
        with open(path("rosp.img"), "rb") as f:
            new = f.read()
        word = lambda at: struct.unpack_from("<I", new, at)[0]
        pages = lambda n: -(-n // 2048) * 2048
        assert new[64:86] == b"bootopt=64S3,32N2,64N2" and word(12) == 0x40080000
        kernel = zlib.decompress(new[2048:2048 + word(8)], 31)
        at = 2048 + pages(word(8))
        system = new[at:at + word(16)]
        at += pages(word(16)) + pages(word(1632))
        assert new[at:at + word(1648)] == tree
        return kernel, tree, system, ""

    @classmethod
    def describe(cls, put):
        """What the bootloader adds, and where this emulator has devices."""
        put("/chosen", "atag,videolfb-fb_base_h", 0)
        put("/chosen", "atag,videolfb-fb_base_l", SCREEN)
        put("/reserved-memory/mblock-1-framebuffer", "reg", 0, SCREEN, 0, 0x017E8000)
        put("/memory", "reg", 0, 0x80000000, 0, SCREEN - 0x80000000, 0, 0x90000000, 0, 0x30000000)
        put("/toprgu@10007000", "reg", 0, cls.WATCHDOG, 0, 0x1000)
        put("/kp@10010000", "reg", 0, cls.KEYPAD, 0, 0x1000)
        put("/pwrap@1000d000", "reg", 0, cls.WRAPPER, 0, 0x1000)
        put("/disp_ovl0@1400b000", "reg", 0, cls.OVERLAY, 0, 0x1000)
        put("/interrupt-controller", "reg", 0, 0x8000000, 0, 0x10000, 0, 0x80A0000, 0, 0xF60000)
        put("/serial@9000000", "compatible", "arm,pl011", kind="s")
        put("/serial@9000000", "reg", 0, 0x9000000, 0, 0x1000)

    @classmethod
    def registers(cls):
        word = lambda v: struct.pack("<I", v)
        size = cls.HEIGHT << 16 | cls.WIDTH
        overlay = {0xC: 1, 0x20: size, 0x2C: 1, 0x30: 0x20FF, 0x38: size, 0x44: cls.STRIDE,
                   0xF40: SCREEN}
        return {cls.WATCHDOG: word(0x5D), cls.KEYPAD + 4: word(0xFFFF),
                **{cls.OVERLAY + at: word(v) for at, v in overlay.items()}}


class Phone:
    def __init__(self, *, pixels="r8g8b8", base=0x80000000, gic=2, el2=False, cpu="cortex-a53",
                 serial=True, padding=0, ramdisk=None,
                 build="release", image="rosp-phone.img", model=None,
                 redmi=False):
        self.tmp = tempfile.mkdtemp(prefix="rosp-phone-")
        path = lambda name: os.path.join(self.tmp, name)
        if redmi:
            kernel, tree, system, command = Redmi.image(self.tmp)
        else:
            kernel, tree, system, command = unpack(os.path.join(ROOT, "build", build, image))
            assert "lk2nd.pass-simplefb" in command
        system = ramdisk(system) if ramdisk else system
        self.width, self.height = (Redmi.WIDTH, Redmi.HEIGHT) if redmi else (WIDTH, HEIGHT)
        self.pixels, self.stride = pixels, WIDTH * FORMATS[pixels][0] + padding
        if redmi:
            self.stride = Redmi.STRIDE
        # MediaTek bootloaders put the kernel 512 KiB into RAM.
        at_kernel = base + 0x80000 if redmi else base
        at_tree, at_image = base + 0x1E00000, base + 0x2000000

        with open(path("tree"), "wb") as f:
            f.write(tree)
        put = lambda node, name, *cells, kind="x": subprocess.run(
            ["fdtput", "-p", "-t", kind, path("tree"), node, name,
             *(c if kind == "s" else f"{c:x}" for c in cells)], check=True)
        # What every bootloader does.
        put("/chosen", "linux,initrd-start", at_image)
        put("/chosen", "linux,initrd-end", at_image + len(system))
        parts = {}
        if redmi:
            Redmi.describe(put)
            parts.update(Redmi.registers())
        else:
            self.describe(put, base, command, gic, serial)
        if model:
            node, name = model
            both = [name + "-boe", name]
            subprocess.run(["fdtput", "-t", "s", path("tree"), node, "compatible", *both],
                           check=True)
            put("/soc@0/pinctrl@1000000", "reg", PINS, 0x300000)
            put("/soc@0/clock-controller@1800000", "reg", CLOCKS, 0x80000)
            put("/soc@0/spmi@200f000", "reg", ARBITER, 0x1000, CHANNELS, 0x800000,
                OBSERVER, 0x800000)
            put(node, "rosp,i2c", SERIAL_ENGINE, 2, 6, 7, 3)
            word = lambda v: struct.pack("<I", v)
            # Channels of the power buttons and of regulators 6 and 16.
            for channel, peripheral in {5: 0x008, 3: 0x145, 9: 0x14F}.items():
                parts[ARBITER + 0x800 + 4 * channel] = word(peripheral << 8)
                for bank in (CHANNELS, OBSERVER):
                    parts[bank + 0x8000 * channel + 8] = word(1)  # done
            parts[PINS + 107 * 0x1000 + 4] = word(1)  # volume up is not pressed

        # A phone's RAM is not empty: put garbage in the kernel's variables.
        size = struct.unpack_from("<Q", kernel, 16)[0]
        load = {at_kernel: kernel + b"\xA5" * (size - len(kernel)), at_image: system,
                WATCHDOG: b"\xFF" * 4096, RESTART: b"\xFF" * 4,
                # ldr x0, tree; ldr x1, kernel; br x1
                STUB: struct.pack("<4I2Q", 0x58000080, 0x580000A1, 0xD61F0020, 0,
                                  at_tree, at_kernel)}
        self.image = (at_image, system)
        load.update(parts)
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
             "-chardev", f"socket,id=gdb,path={path('gdb')},server=on,wait=off",
             "-gdb", "chardev:gdb", "-serial", "file:" + self.log,
             "-qmp", f"unix:{path('qmp')},server,nowait",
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

    def describe(self, put, base, command, gic, serial):
        """What lk2nd adds, and where this emulator has devices."""
        size = self.stride * self.height
        put("/memory@80000000", "reg", 0, base, 0, 0xC0000000 - base)
        put("/chosen", "bootargs", command, kind="s")
        put("/chosen", "rng-seed", *range(1, 17))
        for cells in ("#address-cells", "#size-cells"):
            put("/chosen", cells, 2)
        put("/chosen", "ranges")
        put(f"/reserved-memory/cont-splash@{SCREEN:x}", "reg", 0, SCREEN, 0, size)
        screen = f"/chosen/framebuffer@{SCREEN:x}"
        put(screen, "reg", 0, SCREEN, 0, size)
        put(screen, "compatible", "simple-framebuffer", kind="s")
        put(screen, "format", self.pixels, kind="s")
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

        put("/chosen", "lk2nd,project", "lk2nd-msm8916", kind="s")

    def command(self, name, **arguments):
        self.qmp.sendall(json.dumps({"execute": name, "arguments": arguments}).encode() + b"\n")
        while True:
            reply = json.loads(self.replies.readline())
            if "return" in reply:
                return reply["return"]
            if "error" in reply:
                raise RuntimeError(reply["error"])

    def write(self, at, value):
        """Change a word of physical memory, through QEMU's debugger port."""
        with socket.socket(socket.AF_UNIX) as port:
            port.connect(os.path.join(self.tmp, "gdb"))
            replies = port.makefile("rb")
            # Connecting pauses the machine, and detaching lets it run on.
            data = struct.pack("<I", value).hex()
            for packet in ("Qqemu.PhyMemMode:1", f"M{at:x},4:{data}", "D"):
                port.sendall(f"${packet}#{sum(packet.encode()) & 255:02x}".encode())
                reply = b""
                while not re.search(rb"\$(.*)#..$", reply):
                    reply += replies.read(1)
                assert reply.endswith(b"$OK#9a"), (packet, reply)
                port.sendall(b"+")

    def press(self, button):
        """Press and release a button, as its hardware would show it."""
        if button == VOLUME_UP:
            at, down, up = PINS + 107 * 0x1000 + 4, 0, 1
        else:
            at, down, up = OBSERVER + 0x8000 * 5 + 0x18, 1 if button == POWER else 2, 0
        for value in (down, up):
            self.write(at, value)
            time.sleep(0.3)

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
        raw = self.memory(SCREEN, self.stride * self.height)
        seen, out = {}, bytearray()
        for y in range(self.height):
            row = raw[y * self.stride:][:self.width * size]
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
            now = self.memory(SCREEN, self.stride * self.height)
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
                return True
            time.sleep(0.1)
        raise AssertionError(f"never logged {pattern!r}:\n{self.text()}")

    def stop(self):
        self.qemu.kill()
        self.qemu.wait()


def save_png(path, rgb, width=WIDTH, height=HEIGHT):
    chunk = lambda kind, data: (struct.pack(">I", len(data)) + kind + data
                                + struct.pack(">I", zlib.crc32(kind + data)))
    rows = b"".join(b"\0" + rgb[y * width * 3:(y + 1) * width * 3] for y in range(height))
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n"
                + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
                + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def buttons(out):
    """Use ROSP with nothing but the volume and power buttons."""
    shot = lambda name: save_png(os.path.join(out, name + ".png"), phone.settled())
    moto = ("/phones/moto-g-2015", "motorola,osprey-panel")
    phone = Phone(model=moto)
    try:
        phone.wait_for(r"ready after")
        log = phone.text()
        assert "phone: motorola,osprey-panel-boe, motorola,osprey-panel" in log
        # RAM is no power processor. The rest of the wiring still gets set up.
        assert "power processor: Unsupported" in log
        assert phone.memory(PINS + 114 * 0x1000, 8) == struct.pack("<2I", 0x200, 2)
        assert phone.memory(PINS + 6 * 0x1000, 4) == struct.pack("<I", 3 << 2)
        # RAM is not a clock that starts, so there is no touch screen here.
        assert "touch screen: TimedOut" in log

        phone.press(VOLUME_DOWN)  # shows the selection, on Counter
        shot("phone-selected")
        phone.press(POWER)
        phone.wait_for(r"counter.apk: first frame")
        time.sleep(1)
        for _ in range(3):
            phone.press(POWER)  # "Add one", the app's first button
        # Its clock keeps changing, so this screen never settles.
        save_png(os.path.join(out, "phone-counter.png"), phone.screen())
        phone.press(VOLUME_UP)  # wraps around to Close
        phone.press(POWER)
        phone.wait_for(r"ended: bin/apphost code 0")
        phone.press(VOLUME_UP)  # Developer, the last icon
        phone.press(POWER)
        shot("phone-developer")
        phone.press(VOLUME_DOWN)
        phone.press(POWER)
        phone.wait_for(r"powering off")
        time.sleep(0.5)
        assert phone.memory(RESTART, 4) == bytes(4), "still powered"
    except BaseException:
        save_png(os.path.join(out, "failed.png"), phone.screen())
        print(phone.text())
        raise
    finally:
        phone.stop()
    print("ok: used with volume and power buttons only")

    phone = Phone(model=moto, image="rosp-phone-safe.img")
    try:
        phone.wait_for(r"ready after")
        assert "safe start" in phone.text() and "buttons:" not in phone.text()
        assert not any(phone.memory(CHANNELS, 0x80000 - 1)[0x10::0x8000]), "drivers ran"
        shot("phone-safe")
    finally:
        phone.stop()
    print("ok: safe start leaves the drivers off")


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
            # Except the part through which processors talk to each other.
            inside = [*range(FIRMWARE[0], sum(FIRMWARE), 0x100000)]
            inside.remove(0x86300000)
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

    buttons(out)

    phone = Phone(redmi=True, gic=3, cpu="cortex-a76", pixels="x8r8g8b8")
    try:
        phone.wait_for(r"ready after")
        phone.wait_for(r"gave up on the power chip")  # plain RAM does not answer
        time.sleep(0.3)
        phone.write(Redmi.KEYPAD + 4, 0xFFFE)  # volume down
        shown = phone.settled()
        save_png(os.path.join(out, "phone-redmi.png"), shown, phone.width, phone.height)
        assert "kernel at 0x80200000" in phone.text(), "did not move to a 2 MiB boundary"
        assert phone.memory(Redmi.WATCHDOG, 4) == struct.pack("<I", 0x2200005C), "watchdog"
        assert bytes([0xFF, 0xC5, 0x3D]) in shown, "volume down selected nothing"
    except BaseException:
        print(phone.text())
        raise
    finally:
        phone.stop()
    print("ok: inside a stock MediaTek image, as on a Redmi Note 9")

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
