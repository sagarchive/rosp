#!/usr/bin/env python3
"""Boot ROSP in QEMU and check what it does.

    tests/boot/boot.py test      run the in-OS tests of build/test
    tests/boot/boot.py ui DIR    tap through build/release, saving screenshots

Needs QEMU, and for `test` also `pip install bumble`.
"""

import http.server
import json
import os
import re
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import zlib

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")
WIDTH, HEIGHT = 480, 854
SLOW = 20  # generous factor for loaded CI machines


class Machine:
    def __init__(self, build, cpu):
        self.cpu = cpu
        self.build = os.path.join(ROOT, "build", build)
        self.tmp = tempfile.mkdtemp(prefix="rosp-boot-")
        self.data = os.path.join(self.tmp, "data.img")
        with open(self.data, "wb") as f:
            f.truncate(4 << 20)

    def start(self, system=None, control=True):
        self.log = os.path.join(self.tmp, "serial.log")
        open(self.log, "w").close()
        qmp = os.path.join(self.tmp, "qmp.sock")
        disk = "if=none,format=raw,id={},file={}{}"
        system = system or os.path.join(self.build, "system.img")
        self.qemu = subprocess.Popen(
            ["qemu-system-aarch64", "-M", "virt", "-cpu", self.cpu, "-m", "1G",
             "-kernel", os.path.join(self.build, "kernel.elf"),
             "-global", "virtio-mmio.force-legacy=false",
             "-display", "none", "-monitor", "none", "-serial", "file:" + self.log,
             "-qmp", f"unix:{qmp},server,nowait",
             "-drive", disk.format("system", system, ",readonly=on"),
             "-device", "virtio-blk-device,drive=system,serial=rosp-system",
             "-drive", disk.format("data", self.data, ""),
             "-device", "virtio-blk-device,drive=data,serial=rosp-data",
             "-netdev", "user,id=net", "-device", "virtio-net-device,netdev=net",
             "-device", f"virtio-gpu-device,xres={WIDTH},yres={HEIGHT}",
             "-device", "virtio-tablet-device", "-device", "virtio-rng-device"])
        if not control:
            return
        for _ in range(100):
            try:
                self.qmp = socket.socket(socket.AF_UNIX)
                self.qmp.connect(qmp)
                break
            except OSError:
                time.sleep(0.1)
        self.qmp_file = self.qmp.makefile("r")
        self.qmp_file.readline()
        self.command("qmp_capabilities")

    def command(self, name, **arguments):
        self.qmp.sendall(json.dumps({"execute": name, "arguments": arguments}).encode() + b"\n")
        while True:
            reply = json.loads(self.qmp_file.readline())
            if "return" in reply:
                return reply["return"]
            if "error" in reply:
                raise RuntimeError(reply["error"])

    def text(self):
        with open(self.log, errors="replace") as f:
            return f.read()

    def wait_for(self, pattern, seconds=5 * SLOW, after=0):
        """Wait for a log line, and return where the match ended."""
        end = time.time() + seconds
        while time.time() < end:
            match = re.compile(pattern, re.M).search(self.text(), after)
            if match:
                return match.end()
            if self.qemu.poll() is not None:
                break
            time.sleep(0.05)
        raise AssertionError(f"never logged {pattern!r}:\n{self.text()[-3000:]}")

    def tap(self, x, y):
        axis = lambda name, v, size: {
            "type": "abs", "data": {"axis": name, "value": round(v * 32767 / (size - 1))}}
        press = lambda down: {"type": "btn", "data": {"down": down, "button": "left"}}
        self.command("input-send-event",
                     events=[axis("x", x, WIDTH), axis("y", y, HEIGHT), press(True)])
        self.command("input-send-event", events=[press(False)])

    def screen(self):
        """The screen as rows of RGB bytes."""
        path = os.path.join(self.tmp, "screen.ppm")
        self.command("screendump", filename=path)
        with open(path, "rb") as f:
            data = f.read()
        head = b"P6\n%d %d\n255\n" % (WIDTH, HEIGHT)
        assert data.startswith(head), data[:20]
        return data[len(head):]

    def settled(self, different_from=None, seconds=5 * SLOW):
        """Wait until the screen stops changing, and differs from an old one."""
        end, last = time.time() + seconds, None
        while time.time() < end:
            now = self.screen()
            if now == last and now != different_from:
                return now
            last = now
            time.sleep(0.25)
        raise AssertionError("the screen never settled on something new")

    def stop(self):
        self.qemu.kill()
        self.qemu.wait()


def save_png(path, rgb):
    chunk = lambda kind, data: (struct.pack(">I", len(data)) + kind + data
                                + struct.pack(">I", zlib.crc32(kind + data)))
    rows = b"".join(b"\0" + rgb[y * WIDTH * 3:(y + 1) * WIDTH * 3] for y in range(HEIGHT))
    header = struct.pack(">IIBBBBB", WIDTH, HEIGHT, 8, 2, 0, 0, 0)
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
                + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


class Page(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(bytes(i % 251 for i in range(200_000)))

    def log_message(self, *_):
        pass


def test():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 18099), Page)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    sensor = subprocess.Popen([sys.executable, os.path.join(ROOT, "tests/radio/bluetooth.py")],
                              stdout=subprocess.PIPE, text=True)
    assert sensor.stdout.readline() == "sensor ready\n", "needs: pip install bumble"
    machine = Machine("test", "cortex-a72")
    machine.start()
    try:
        machine.wait_for(r"^\[test\] \d+ passed, \d+ failed", 600)
        machine.qemu.wait(30)  # the kernel powers the machine off
    finally:
        machine.stop()
        sensor.terminate()
        log = machine.text()
        print(log)
    assert re.search(r"^\[test\] \d+ passed, 0 failed", log, re.M), "in-OS tests failed"

    # The runtime must behave on ROSP exactly as it does on a JVM.
    with open(os.path.join(ROOT, "tests/fixtures/apps/coretest.expected")) as f:
        expected = f.read()
    start = log.index(expected[:20])
    assert log[start:].startswith(expected), "coretest output differs from the JVM"
    print("coretest matches the JVM, line for line")

    with open(os.path.join(ROOT, "tests/fixtures/apps/bench.expected")) as f:
        answers = re.findall(r"^bench .*\n", log, re.M)
        assert "".join(answers) == f.read(), "benchmark answers differ from the JVM"

    # What an independent Bluetooth stack saw and what ROSP read from it.
    assert "peer wrote b'hello from ROSP'" in sensor.stdout.read()
    for line in ("battery [87]%", "long value 400 bytes, intact: true", "disconnected"):
        assert "bluetooth: " + line in log, line
    print("bluetooth works against Bumble")


def ui(out):
    os.makedirs(out, exist_ok=True)
    shot = lambda name, rgb: save_png(os.path.join(out, name + ".png"), rgb)
    machine = Machine("release", "max")
    machine.start()
    try:
        machine.wait_for(r"ready after (\d+) ms")
        home = machine.settled()
        shot("1-home", home)

        machine.tap(60, 180)  # first icon: Counter
        machine.wait_for(r"counter.apk: first frame")
        machine.settled(home)
        for _ in range(3):
            machine.tap(240, 165)  # "Add one"
            time.sleep(0.4)
        shot("2-counter", machine.screen())

        machine.tap(120, 830)  # Home; the app keeps running
        time.sleep(1)
        machine.tap(180, 180)  # second icon: Hello
        end = machine.wait_for(r"hello.apk: first frame")
        before = machine.settled(home)
        machine.tap(240, 180)  # "Tap me"
        shot("3-hello", machine.settled(before))
        machine.tap(360, 830)  # Close
        machine.wait_for(r"ended: bin/apphost code 0", after=end)

        machine.tap(240, 10)  # status bar opens the network panel
        time.sleep(1)
        machine.tap(400, 120)  # Counter: block
        machine.wait_for(r"network for org.rosp.counter: false")
        time.sleep(1)
        shot("4-network", machine.screen())
        machine.stop()

        # Settings and app identities survive a power cut.
        machine.start()
        machine.wait_for(r"boot number 2")
        machine.wait_for(r"installed org.rosp.counter 1.0 as uid 10000")
        machine.wait_for(r"ready after")
        machine.tap(240, 10)
        time.sleep(1)
        machine.tap(400, 120)  # it was blocked, so this allows it
        machine.wait_for(r"network for org.rosp.counter: true")
        machine.stop()

        # One changed byte in the system image must stop the boot.
        with open(os.path.join(machine.build, "system.img"), "rb") as f:
            image = bytearray(f.read())
        image[len(image) // 2] ^= 1
        tampered = os.path.join(machine.tmp, "tampered.img")
        with open(tampered, "wb") as f:
            f.write(image)
        machine.start(tampered, control=False)
        assert machine.qemu.wait(5 * SLOW) == 0, "did not power off"
        assert "system image was modified" in machine.text()
        assert "pid 1 started" not in machine.text()
    finally:
        machine.stop()
        print(machine.text())
    print("ui test passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["test"]:
        test()
    elif sys.argv[1:2] == ["ui"] and len(sys.argv) == 3:
        ui(sys.argv[2])
    else:
        sys.exit(__doc__)
