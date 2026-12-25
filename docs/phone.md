# ROSP on a phone

`tools/build.sh` makes `build/release/rosp-phone.img`: ROSP's own kernel and system for phones with a Snapdragon 410, 412, 415, 425, 430, 450, 615, 616, 625, 626 or 632. It is one image for all of them.

**It has not been started on a real phone yet.** It passes `tests/boot/phone.py`, which unpacks the image as the bootloader does and starts it in QEMU with a phone's CPU, RAM layout and screen. QEMU cannot show whether a real chip behaves the same.

## What to expect

- A few lines of text, then ROSP's launcher. If something fails, the reason stays on the screen.
- **No touch, buttons, Wi-Fi, sound or charging control.** You can look at it, not use it.
- Nothing is written to the phone: ROSP has no driver for its storage. Settings last until power off.

## Try it

You need an unlocked bootloader, a computer with `fastboot`, and a charged battery. Do not use `fastboot flash`: every command here only loads into memory.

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

To return to Android, hold the power button for about 10 seconds.

If a phone's own bootloader refuses `fastboot boot`, stop: the alternative is flashing, which replaces the phone's boot image.

## Which phones

These have a chip the image covers and are on lk2nd's [device list](https://github.com/msm8916-mainline/lk2nd/blob/main/Documentation/devices.md).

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
| Screen | The bootloader has already turned it on. The kernel draws into the same memory |

This stops at everything that has to be switched on first. Touch controllers, power chips, storage, radios and GPUs differ in wiring, start-up order and firmware, so each needs a driver, and some need files from the phone's maker.

## Routes to any phone

| Route | Phones | Keeps ROSP's kernel | Touch, Wi-Fi, calls |
|-------|--------|---------------------|---------------------|
| This image | 64-bit, unlocked, with a bootloader that passes on its screen | Yes | One driver at a time |
| Generic system image: ROSP's user space on the phone's own Linux kernel and vendor drivers | [Unlocked phones that launched with Android 9 or newer](https://developer.android.com/topic/generic-system-image) | No | From the phone's own drivers |
| [The Android app](../README.md#on-an-android-phone) | 64-bit ARM, Android 7 or newer | No | Android provides them |

The second route is not started. It is the only one where a single image could make most of a recent phone's hardware work. A Moto G 2015 is too old for it.
