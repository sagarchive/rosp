#!/usr/bin/env python3
"""Everything a person does with ROSP on a Moto G3, on a virtual one: start the
real lk2nd, send ROSP over USB, then use the touch screen, the buttons, restart
and power off. Fails if ROSP does anything the real chip would not allow.

    tests/moto/run.py [directory for screenshots]
"""

import pathlib
import subprocess
import sys
import time

from moto import Moto

ROOT = pathlib.Path(__file__).resolve().parents[2]
SHOTS = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "build/moto"
QEMU, LK2ND = subprocess.run(
    [ROOT / "tests/moto/emulator.sh"], check=True, capture_output=True, text=True
).stdout.split()

# Middles of things on the screen
DEVELOPER, HOME = (630, 180), (360, 1255)
RESTART, POWER_OFF = (183, 1191), (536, 1191)
POWER, DOWN, UP = 1, 2, 4


def ok(text):
    print(f"ok: {text}", flush=True)


def until(what, check, seconds=30):
    end = time.time() + seconds
    while not (result := check()):
        if time.time() > end:
            raise SystemExit(f"FAILED: {what}")
        time.sleep(0.2)
    return result


SHOTS.mkdir(parents=True, exist_ok=True)


class Phone(Moto):
    def __init__(self, image, **options):
        super().__init__(QEMU, LK2ND, **options)
        self.launcher = None
        if not self.wait_log("the computer sees the phone", 60):
            raise SystemExit(f"FAILED: lk2nd did not start\n{self.serial()}{self.log()}")
        self.before = self.fastboot("getvar:all")
        image = (ROOT / "build/release" / image).read_bytes()
        assert self.fastboot("boot", image) == ["OKAY"]
        if not self.wait_log("TrustZone starts a 64-bit kernel", 30):
            raise SystemExit(f"FAILED: lk2nd did not start ROSP\n{self.serial()}")

    def serial(self):
        return pathlib.Path(self.dir.name, "serial").read_text(errors="replace")

    def look(self, name="last"):
        """The screen, without the bar at the top, which has the time."""
        pixels = self.photo(SHOTS / f"moto-{name}.png")
        return pixels[40 * 720 * 3 :]

    def settled(self, name="last"):
        """The screen once it stopped changing."""
        last = None
        for _ in range(60):
            now = self.look(name)
            if now == last:
                return now
            last = now
            time.sleep(0.4)
        raise SystemExit("FAILED: the screen keeps changing")

    def ready(self):
        # The bar at the bottom, which the launcher draws.
        bar = lambda: self.look()[(1240 - 40) * 720 * 3 :][:3] == bytes([27, 33, 45])
        until("the launcher appears", lambda: bar(), 60)
        self.launcher = self.settled("launcher")

    def firmware_is_out_of_reach(self):
        """No mapping of memory that belongs to TrustZone, modem or others."""
        reach = lambda at: "Unmapped" not in self.qmp(
            "human-monitor-command", **{"command-line": f"gva2gpa {0xFFFF << 48 | at:#x}"}
        )["return"]
        assert reach(0x80200000 + (64 << 20)), "the check itself does not work"
        for at in range(0x84A00000, 0x93000000, 0x10000):
            shared = 0x86300000 <= at < 0x86400000
            assert shared == reach(at), f"{at:#x} is mapped wrongly"


def touch():
    with Phone("rosp-phone.img", watchdog=True, log=SHOTS / "touch.log") as phone:
        info = "\n".join(phone.before)
        assert "Moto G 2015 (osprey)" in info and "boe_500_720p" in info, info
        ok("the real lk2nd starts, knows the phone and its screen, and starts ROSP over USB")
        phone.ready()
        ok("ROSP shows the launcher")
        phone.firmware_is_out_of_reach()
        ok("firmware memory is not mapped")
        phone.tap(*DEVELOPER)
        until("Developer opens by touch", lambda: phone.look() != phone.launcher)
        developer = phone.settled("developer")
        phone.tap(*HOME)
        until("Home works by touch", lambda: phone.look() == phone.launcher)
        assert developer != phone.launcher
        ok("the touch screen works, with power from the power processor")
        time.sleep(max(0, 12 - time.time() + phone.started))
        assert phone.qemu.poll() is None
        ok("a watchdog the bootloader left running does not bite")
        phone.tap(*DEVELOPER)
        assert phone.settled() == developer
        phone.tap(*POWER_OFF)
        assert phone.wait_log("phone switched off", 10), "FAILED: power off"
        ok("Power off switches the phone off")
        return phone.mistakes()


def buttons():
    with Phone("rosp-phone.img", log=SHOTS / "buttons.log") as phone:
        phone.ready()
        phone.press(DOWN)
        until("volume down selects something", lambda: phone.look() != phone.launcher)
        phone.settled("selected")
        phone.press(UP)  # from the first icon to the last, Developer
        phone.press(POWER)
        developer = phone.settled("developer-by-buttons")
        assert developer != phone.launcher
        phone.press(POWER)  # its first button
        assert phone.wait_log(r"phone restarted \(hard reset\)", 10), "FAILED: restart"
        ok("volume and power buttons work, and Restart restarts the phone")
        return phone.mistakes()


def safe():
    with Phone("rosp-phone-safe.img", log=SHOTS / "safe.log") as phone:
        time.sleep(5)
        phone.settled("safe")
        assert "touch chip power on" not in phone.log()
        ok("safe start leaves the touch chip alone")
        return phone.mistakes()


mistakes = [m for test in (touch, buttons, safe) for m in test()]
if mistakes:
    raise SystemExit("FAILED:\n" + "\n".join(mistakes))
ok("ROSP did nothing the chip does not allow")
