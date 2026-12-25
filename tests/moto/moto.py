"""A virtual Moto G3 that runs the real lk2nd bootloader, and a computer
plugged into it that speaks fastboot. See docs/phone.md."""

import json
import os
import pathlib
import re
import socket
import struct
import subprocess
import tempfile
import time

PANEL = "mdss_mdp.panel=1:dsi:0:qcom,mdss_dsi_mot_boe_500_720p_video_v0"
CMDLINE = f"androidboot.bootloader=0x80D6 androidboot.hardware=qcom {PANEL}"


def pages(size, page):
    return (size + page - 1) // page * page


def parts_of(image):
    """Kernel and device tree table of an Android boot image, version 0."""
    kernel, _, ramdisk, _, second, _, _, page, table = struct.unpack_from("<9I", image, 8)
    at = page + sum(pages(n, page) for n in (kernel, ramdisk, second))
    return image[page : page + kernel], image[at : at + table]


def choose_tree(table, chip=206, board=(0x4A, 0x82B0)):
    """What the phone's own bootloader does with the table."""
    magic, version, count = struct.unpack_from("<4sII", table)
    assert magic == b"QCDT" and version == 2, "unknown device tree table"
    for i in range(count):
        entry = struct.unpack_from("<6I", table, 12 + i * 24)
        if (entry[0], entry[1], entry[2]) == (chip, *board):
            return table[entry[4] : entry[4] + entry[5]]
    raise SystemExit("lk2nd has no device tree for this phone")


class Moto:
    def __init__(self, qemu, lk2nd, watchdog=False, log=None):
        self.dir = tempfile.TemporaryDirectory()
        d = pathlib.Path(self.dir.name)
        kernel, table = parts_of(pathlib.Path(lk2nd).read_bytes())
        (d / "lk2nd").write_bytes(kernel)
        (d / "plain.dtb").write_bytes(choose_tree(table))
        subprocess.run(
            ["fdtput", "-t", "s", str(d / "plain.dtb"), "/chosen", "bootargs", CMDLINE], check=True
        )
        self.storage(d / "storage")
        self.started = time.time()
        self.log_path = pathlib.Path(log or d / "log")
        self.log_file = open(self.log_path, "wb")
        self.qemu = subprocess.Popen(
            [
                qemu, "-M", f"moto-g3,watchdog={'on' if watchdog else 'off'}",
                "-display", "none", "-no-reboot", "-monitor", "none",
                "-serial", f"file:{d}/serial",
                "-serial", f"unix:{d}/usb,server=on,wait=off",
                "-qmp", f"unix:{d}/qmp,server=on,wait=off",
                "-drive", f"if=sd,format=raw,file={d}/storage",
                "-device", f"loader,file={d}/lk2nd,addr=0x80008000,force-raw=on",
                "-device", f"loader,file={d}/plain.dtb,addr=0x81e00000,force-raw=on",
                *os.environ.get("MOTO_QEMU_ARGS", "").split(),
            ],
            stderr=self.log_file, stdout=self.log_file,
        )
        self.usb, self.qmp_socket = self.connect("usb"), self.connect("qmp")
        self.qmp_file = self.qmp_socket.makefile("rw")
        self.qmp_file.readline()
        self.qmp("qmp_capabilities")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.qemu.kill()
        self.qemu.wait()
        try:
            self.qmp_file.close()
        except OSError:
            pass
        self.dir.cleanup()

    @staticmethod
    def storage(path, size=4 << 30):
        """Enough of a partition table for a bootloader: an empty `boot`."""
        import uuid, zlib

        sectors = size // 512
        names = [("aboot", 2048, 2048), ("boot", 8192, 65536)]
        entries = b"".join(
            uuid.uuid4().bytes + uuid.uuid4().bytes
            + struct.pack("<QQQ", at, at + n - 1, 0) + name.encode("utf-16le").ljust(72, b"\0")
            for name, at, n in names
        ).ljust(128 * 128, b"\0")
        head = struct.pack("<8sIIIIQQQQ16sQIII", b"EFI PART", 0x10000, 92, 0, 0, 1, sectors - 1,
                           34, sectors - 34, uuid.uuid4().bytes, 2, 128, 128, zlib.crc32(entries))
        head = head[:16] + struct.pack("<I", zlib.crc32(head)) + head[20:]
        mbr = bytearray(512)
        mbr[446:462] = struct.pack("<B3sB3sII", 0, b"", 0xEE, b"", 1, sectors - 1)
        mbr[510:] = b"\x55\xaa"
        with open(path, "wb") as f:
            f.write(bytes(mbr) + head.ljust(512, b"\0") + entries)
            f.truncate(size)

    def connect(self, name):
        s = socket.socket(socket.AF_UNIX)
        for _ in range(100):
            try:
                s.connect(f"{self.dir.name}/{name}")
                return s
            except OSError:
                time.sleep(0.05)
        raise SystemExit(f"the emulator did not start: {self.log()}")

    def qmp(self, command, **arguments):
        """Ask the emulator. Answers nothing once the phone is off."""
        try:
            self.qmp_file.write(json.dumps({"execute": command, "arguments": arguments}) + "\n")
            self.qmp_file.flush()
            while line := self.qmp_file.readline():
                reply = json.loads(line)
                if "error" in reply:
                    raise SystemExit(f"the emulator refused {command}: {reply['error']}")
                if "return" in reply:
                    return reply
        except (BrokenPipeError, ConnectionResetError):
            pass
        return {}

    def log(self):
        return self.log_path.read_text(errors="replace")

    def mistakes(self):
        return re.findall(r"^moto: (WRONG: .*)$", self.log(), re.M)

    def wait_log(self, pattern, seconds=30):
        end = time.time() + seconds
        while time.time() < end:
            if found := re.search(pattern, self.log(), re.M):
                return found
            if self.qemu.poll() is not None:
                break
            time.sleep(0.1)
        return re.search(pattern, self.log(), re.M)

    # Fastboot, over the emulated USB port

    def receive(self, seconds=20):
        self.usb.settimeout(seconds)
        head = b""
        while len(head) < 4:
            head += self.usb.recv(4 - len(head)) or self.gone()
        left, data = struct.unpack("<I", head)[0], b""
        while len(data) < left:
            data += self.usb.recv(left - len(data)) or self.gone()
        return data

    def gone(self):
        raise SystemExit("the phone disconnected")

    def send(self, data):
        self.usb.sendall(struct.pack("<I", len(data)) + data)

    def fastboot(self, command, data=None):
        if data is not None:
            answer = self.fastboot(f"download:{len(data):08x}")[-1]
            assert answer == f"DATA{len(data):08x}", answer
            self.send(data)
            assert self.receive() == b"OKAY"
        self.send(command.encode())
        answers = []
        while True:
            answers.append(self.receive().decode(errors="replace"))
            if answers[-1][:4] in ("OKAY", "FAIL", "DATA"):
                return answers

    # What a person does

    def keys(self, mask):
        self.qmp("qom-set", path="/machine", property="keys", value=str(mask))

    def press(self, mask, seconds=0.3):
        self.keys(mask)
        time.sleep(seconds)
        self.keys(0)
        time.sleep(seconds)

    def finger(self, at=None):
        value = f"{at[0]},{at[1]}" if at else "none"
        self.qmp("qom-set", path="/machine", property="touch", value=value)

    def tap(self, x, y, seconds=0.3):
        self.finger((x, y))
        time.sleep(seconds)
        self.finger()
        time.sleep(seconds)

    def photo(self, path):
        """The screen as a PNG file."""
        import zlib

        ppm = f"{self.dir.name}/screen.ppm"
        self.qmp("screendump", filename=ppm)
        raw = pathlib.Path(ppm).read_bytes()
        _, size, _, pixels = raw.split(b"\n", 3)
        w, h = map(int, size.split())
        lines = b"".join(b"\0" + pixels[y * w * 3 : (y + 1) * w * 3] for y in range(h))
        chunk = lambda kind, data: (
            struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
        )
        pathlib.Path(path).write_bytes(
            b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(lines)) + chunk(b"IEND", b"")
        )
        return pixels
