//! Parts of MediaTek chips, such as the Helio G85.

use crate::{Clock, Registers, Result, poll};

/// Stop the watchdog the bootloader started. It would reset the phone.
pub fn stop_watchdog(registers: &impl Registers) {
    let mode = registers.read(0);
    registers.write(0, mode & 0xFF_FFFF & !1 | 0x2200_0000);
}

/// The key in the corner of the button matrix, which is volume down.
pub fn volume_down(keypad: &impl Registers) -> bool {
    keypad.read(4) & 1 == 0
}

/// Read a register of the power chip, through the "PMIC wrapper" of chips that
/// have its channel for the processor at 0xC20.
pub fn read_power_chip(wrapper: &impl Registers, clock: &impl Clock, address: u32) -> Result<u32> {
    let state = |wanted: u32| {
        poll(clock, 1000, || {
            let value = wrapper.read(0xC24);
            Ok((value >> 16 & 7 == wanted).then_some(value & 0xFFFF))
        })
    };
    if state(0).is_err() {
        // A read that someone started and never finished.
        wrapper.write(0xC28, 1);
        state(0)?;
    }
    wrapper.write(0xC20, address >> 1 << 16);
    let value = state(6)?;
    wrapper.write(0xC28, 1);
    Ok(value)
}

/// Whether the power button and the "home" key are down, on an MT6358 power
/// chip. Phones without a home button use that key for volume up.
pub fn power_chip_buttons(wrapper: &impl Registers, clock: &impl Clock) -> Result<(bool, bool)> {
    let state = read_power_chip(wrapper, clock, 0x28)?;
    Ok((state & 1 << 1 == 0, state & 1 << 3 == 0))
}

/// What a display controller is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layer {
    pub address: u32,
    pub width: u32,
    pub height: u32,
    /// Bytes from one row to the next.
    pub stride: u32,
    /// Bytes for each pixel.
    pub pixel: u32,
}

/// Read the overlay engine's topmost layer that covers the whole screen: that
/// is the picture the bootloader left.
pub fn shown_layer(overlay: &impl Registers) -> Option<Layer> {
    if overlay.read(0xC) & 1 == 0 {
        return None;
    }
    let screen = overlay.read(0x20);
    let on = overlay.read(0x2C);
    (0..4).rev().filter(|n| on >> n & 1 != 0).find_map(|n| {
        let at = 0x20 * n;
        let size = overlay.read(0x38 + at);
        let layer = Layer {
            address: overlay.read(0xF40 + at),
            width: size & 0x1FFF,
            height: size >> 16 & 0x1FFF,
            stride: overlay.read(0x44 + at) & 0xFFFF,
            pixel: match overlay.read(0x30 + at) >> 12 & 0xF {
                0 => 2,
                1 => 3,
                2 | 3 => 4,
                _ => return None, // video
            },
        };
        let whole = size == screen && layer.address != 0;
        (whole && layer.stride >= layer.width * layer.pixel).then_some(layer)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Fault;
    use crate::testing::{Memory, Ticks};
    use core::cell::Cell;

    #[test]
    fn stops_the_watchdog() {
        let registers = Memory::new(8);
        registers.write(0, 0x5D);
        stop_watchdog(&registers);
        assert_eq!(registers.read(0), 0x2200_005C);
    }

    /// The wrapper's states: 0 idle, 6 done and waiting to be cleared.
    struct Wrapper {
        state: Cell<u32>,
        delay: Cell<u32>,
        asked: Cell<u32>,
    }

    impl Registers for Wrapper {
        fn read(&self, offset: usize) -> u32 {
            assert_eq!(offset, 0xC24);
            if self.delay.get() > 0 {
                self.delay.set(self.delay.get() - 1);
                return 2 << 16;
            }
            // Volume up is down: bit 3 is low.
            self.state.get() << 16 | 0xFFF7
        }
        fn write(&self, offset: usize, value: u32) {
            match offset {
                0xC20 => {
                    assert_eq!(self.state.get(), 0, "asked while busy");
                    self.asked.set(value);
                    self.state.set(6);
                    self.delay.set(3);
                }
                0xC28 => self.state.set(0),
                _ => panic!("register {offset:#x}"),
            }
        }
    }

    #[test]
    fn reads_buttons_from_the_power_chip() {
        for stale in [0, 6] {
            let wrapper = Wrapper {
                state: Cell::new(stale),
                delay: Cell::new(0),
                asked: Cell::new(0),
            };
            let clock = Ticks::default();
            assert_eq!(power_chip_buttons(&wrapper, &clock), Ok((false, true)));
            assert_eq!(wrapper.asked.get(), 0x14 << 16);
            assert_eq!(wrapper.state.get(), 0);
        }
        // Nothing there.
        let result = read_power_chip(&Memory::new(0x400), &Ticks::default(), 0);
        assert_eq!(result, Err(Fault::TimedOut));
    }

    #[test]
    fn finds_the_boot_picture() {
        let overlay = Memory::new(0x400);
        assert_eq!(shown_layer(&overlay), None);
        let screen = 2340 << 16 | 1080;
        overlay.write(0xC, 1);
        overlay.write(0x20, screen);
        overlay.write(0x2C, 0b0101);
        // Layer 0: the picture, with rows padded to 1088 pixels.
        overlay.write(0x30, 0x2 << 12);
        overlay.write(0x38, screen);
        overlay.write(0x44, 1088 * 4);
        overlay.write(0xF40, 0x7E60_5000);
        // Layer 2: something small on top.
        overlay.write(0x70, 0x2 << 12);
        overlay.write(0x78, 100 << 16 | 100);
        overlay.write(0x84, 400);
        overlay.write(0xF80, 0x7F00_0000);
        let layer = shown_layer(&overlay).unwrap();
        assert_eq!(
            layer,
            Layer {
                address: 0x7E60_5000,
                width: 1080,
                height: 2340,
                stride: 4352,
                pixel: 4
            }
        );
    }
}
