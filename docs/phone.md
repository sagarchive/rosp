# ROSP on a phone

**It has not been started on a real phone yet.** It has been started on a [virtual Moto G3](#the-virtual-moto-g3), by the real lk2nd bootloader. For the other phones, `tests/boot/phone.py` unpacks the images as a bootloader does and starts them in QEMU with a phone's CPU, RAM layout and screen.

| Phone | How | Screen | Buttons | Touch |
|-------|-----|--------|---------|-------|
| Snapdragon 410 to 632, such as the Moto G 2015 | `rosp-phone.img`, one image for all | Yes | Yes | For [twelve models](#touch-screens) |
| MediaTek Helio G80 and G85, such as the Redmi Note 9 | [Inside the phone's stock image](#mediatek-the-redmi-note-9) | Yes | Yes | No |

Wi-Fi, calls, sound, camera, storage and charging control do not work anywhere. Nothing is written to the phone, because ROSP has no driver for its storage, so settings last until power off.

## Using it

- **Volume buttons** move the yellow frame, **power** presses what is in it. This works inside apps too.
- **Developer**, the last icon, shows the system log and what hardware was found, with buttons to restart and power off.
- If ROSP stops, the reason stays on the screen. Hold the power button for about 10 seconds to restart into Android.

## Snapdragon phones

`tools/build.sh` makes two images in `build/release`:

- `rosp-phone.img`: everything.
- `rosp-phone-safe.img`: **recovery**. It starts without the drivers for buttons and touch, and opens the developer screen. Use it when the first one hangs or restarts the phone.

With an unlocked bootloader, a charged battery and a Mac or Linux computer, one command does the rest, including downloads:

```sh
tools/phone/start.sh         # or: tools/phone/start.sh safe
```

It recognizes the phone, stops if ROSP has no image for it, and never writes to it. `tools/phone/bundle.sh OUTPUT` makes one file of it, with ROSP inside, for a computer without this repository.

By hand, you also need `fastboot`. Do not use `fastboot flash`: every command here only loads into memory.

1. Download the [lk2nd](https://github.com/msm8916-mainline/lk2nd/releases) bootloader for the phone's chip: `lk2nd-msm8916.img` for a Snapdragon 410 to 415, 615 or 616, `lk2nd-msm8952.img` for a 425 or 430, `lk2nd-msm8953.img` for a 450, 625, 626 or 632.
2. Start the phone in fastboot mode and connect it.
3. Run the line below, then hold Volume Down until lk2nd's menu appears.

   ```sh
   fastboot boot lk2nd-msm8916.img
   ```

4. Start ROSP from there:

   ```sh
   fastboot boot rosp-phone.img
   ```

If a phone's own bootloader refuses `fastboot boot`, stop: the alternative is flashing, which replaces the phone's boot image.

### The virtual Moto G3

[`tests/moto`](../tests/moto) adds the Moto G 2015 to QEMU: the parts of its Snapdragon 410, power chip, touch chip, USB port and storage that a bootloader and a kernel use, at their real addresses. What the real chip forbids is an error there, such as reading TrustZone's memory or using a block whose clock is off.

| Command | What it shows |
|---|---|
| `tests/moto/run.py` | The unchanged lk2nd release recognizes the phone and starts ROSP over USB. Touch, buttons, safe start, Restart and Power off work, and ROSP does nothing forbidden |
| `tests/moto/linux/run.sh` | The model is right as far as others can tell: mainline Linux, with its own drivers for this phone, gets power for the touch chip, finds it, and reports the same touch at the same place |

It found four faults that the other tests could not see:

- Regulators belong to the chip's power processor ("RPM"). ROSP wrote to them directly, which the chip refuses, so touch would not have worked. It now asks the power processor.
- ROSP did not tell the power chip whether to restart or stay off when it lets go of the power.
- The clock was wrong when the firmware left an offset in it.
- What the bootloader left in the caches was not written back before ROSP used the same memory. This one came from reading the code: QEMU has no caches.

What it cannot show: timing, caches, electrical behavior, and any way in which a real Moto differs from what lk2nd and Linux expect. Linux's own I2C driver runs without its copy engine there, and power and volume down are not checked with Linux.

### Touch screens

There is one driver for each touch chip maker (Synaptics, FocalTech, Goodix), not for each phone. How a phone wires its chip is a few lines in [`phone/qcom-2015-2018.dts`](../phone/qcom-2015-2018.dts), which has: Moto E 2015, Moto G 2015, Moto G4 Play, Moto G5 Plus, Moto G6, Redmi 3S, Redmi 4A, Redmi 5A, Redmi Note 4 (Snapdragon), Redmi 5 Plus, Mi A1 and Mi A2 Lite. Adding a phone with one of these chips takes no code.

## MediaTek: the Redmi Note 9

lk2nd does not support MediaTek, and `fastboot boot` is [reported broken](https://github.com/MiCode/Xiaomi_Kernel_OpenSource/issues/2356) on Xiaomi's MediaTek phones. So ROSP has to be flashed, inside an image the phone already accepts:

```sh
mkbootimg repack stock-recovery.img kernel.img system.img rosp-recovery.img
```

This keeps everything in the phone's own recovery image except its kernel and ramdisk. Flashed to the **recovery** partition, it leaves Android alone: the phone starts Android as usual, and ROSP when started into recovery. Flashing the stock recovery image again undoes it.

**Do not do this yet unless you accept the risk.** It has not been tried on a real phone, and you need the stock recovery image of exactly the installed version before you begin.

The touch screen will need more: some units have a Novatek chip that starts empty and needs the maker's own firmware loaded every time.

## Which phones

These Snapdragon phones have a chip the image covers and are on lk2nd's [device list](https://github.com/msm8916-mainline/lk2nd/blob/main/Documentation/devices.md).

| Maker | Models |
|-------|--------|
| Motorola | Moto E 2015, Moto G 2015, Moto G4 Play, Moto G5 Plus, Moto G5s Plus, Moto G6, Motorola One |
| Xiaomi | Redmi 2, Redmi 3, Mi 4i, Mi 5X, Mi A1, Mi A2 Lite, Mi Max 2, Redmi 4 Prime, Redmi 5, Redmi 5 Plus, Redmi 6 Pro, Redmi Note 4 (Snapdragon), Redmi S2/Y2 |

The Snapdragon matters, not the name: some models were also sold with a MediaTek chip.

## Why one image is enough

Everything the kernel needs to start is either part of the ARM architecture or told to it by the bootloader:

| Needed | Where it comes from |
|--------|---------------------|
| CPU, memory protection, timer | The ARM architecture: the same on every 64-bit phone |
| Interrupt controller | One of two ARM designs, GICv2 or GICv3. ROSP has both |
| RAM size, reserved RAM, device addresses | The device tree the bootloader passes |
| Screen | The bootloader has already turned it on. The kernel draws into the same memory. lk2nd describes it; on MediaTek, the kernel reads the display controller to see what it is showing |
| Buttons | On the power chip and one or two pins, the same for all phones with a chip family |

This stops at everything that has to be switched on first. Storage, radios, GPUs and cameras differ in wiring, start-up order and firmware, so each needs a driver, and some need files from the phone's maker.

## Routes to any phone

| Route | Phones | Keeps ROSP's kernel | Touch, Wi-Fi, calls |
|-------|--------|---------------------|---------------------|
| ROSP's own kernel, as described here | 64-bit, unlocked, with a bootloader that passes on its screen | Yes | One driver at a time |
| Generic system image: ROSP's user space on the phone's own Linux kernel and vendor drivers | [Unlocked phones that launched with Android 9 or newer](https://developer.android.com/topic/generic-system-image) | No | From the phone's own drivers |
| [The Android app](../README.md#on-an-android-phone) | 64-bit ARM, Android 7 or newer | No | Android provides them |

The second route is not started. It is the only one where a single image could make most of a recent phone's hardware work. A Moto G 2015 is too old for it.
