"""Started by run.sh: packs Linux for the bootloader and uses the phone."""

import pathlib
import subprocess
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
from moto import Moto

out, mkbootimg = pathlib.Path(sys.argv[1]), sys.argv[2]


def archive(files):
    result = b""
    for number, (name, mode, data) in enumerate([*files, ("TRAILER!!!", 0, b"")], 1):
        name = name.encode() + b"\0"
        fields = [number, mode, 0, 0, 1, 0, len(data), 0, 0, 0, 0, len(name), 0]
        head = b"070701" + b"".join(b"%08X" % field for field in fields) + name
        result += head.ljust((len(head) + 3) // 4 * 4, b"\0")
        result += data.ljust((len(data) + 3) // 4 * 4, b"\0")
    return result


(out / "linux-files").write_bytes(
    archive([("dev", 0o40755, b""), ("init", 0o100755, (out / "init").read_bytes())])
)
subprocess.run(
    [mkbootimg, out / "linux-kernel", out / "linux-files", "none", out / "linux.img"], check=True
)
with Moto(sys.argv[3], sys.argv[4], log=out / "linux-phone.log") as phone:
    serial = lambda: pathlib.Path(phone.dir.name, "serial").read_text(errors="replace")

    def wait(text, seconds):
        end = time.time() + seconds
        while text not in serial():
            if time.time() > end:
                raise SystemExit(f"{serial()}\nFAILED: Linux did not say {text!r}")
            time.sleep(0.5)

    assert phone.wait_log("the computer sees the phone", 60), "lk2nd did not start"
    assert phone.fastboot("boot", (out / "linux.img").read_bytes()) == ["OKAY"]
    wait("READY", 180)
    wait("manufacturer: Synaptics, product: S3202", 1)
    assert phone.wait_log("regulator 16 to 3100000 uV", 1)
    print("ok: Linux gets power from the power processor and finds the touch chip")
    phone.finger((630, 180))
    wait("EVENT 3 53 630", 10)
    wait("EVENT 3 54 180", 10)
    phone.finger()
    print("ok: Linux sees the touch where it was")
    time.sleep(6)  # Linux limits how much a program may log
    phone.press(4)
    wait("EVENT 1 115 1", 10)
    print("ok: Linux sees the volume button")
    if mistakes := phone.mistakes():
        raise SystemExit("FAILED:\n" + "\n".join(mistakes))
