//! Touch screens. Three makers cover most phones, and each has kept its
//! protocol for years.

use crate::{Clock, Fault, Result};
use alloc::vec::Vec;

pub trait I2c {
    /// Write, then read in the same transaction. Either part may be empty.
    fn transfer(&self, address: u8, write: &[u8], read: &mut [u8]) -> Result<()>;
}

/// Where the first finger is, as a share of the screen from 0 to 65535.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    pub x: u32,
    pub y: u32,
}

fn scale(value: u32, size: u32) -> u32 {
    (value as u64 * 65535 / size.max(1) as u64).min(65535) as u32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Synaptics,
    FocalTech,
    Goodix,
}

pub enum Touch {
    /// RMI4: the chip describes its own registers.
    Synaptics {
        address: u8,
        page: u8,
        /// Register of the interrupt status, which reading clears.
        status: u8,
        /// Register of the finger states, and how many fingers.
        fingers: u8,
        count: u8,
        size: (u32, u32),
    },
    FocalTech {
        address: u8,
        size: (u32, u32),
    },
    Goodix {
        address: u8,
        size: (u32, u32),
    },
}

impl Touch {
    /// Look for a chip. `size` is the screen, for chips that report pixels.
    pub fn find(bus: &impl I2c, kind: Kind, address: u8, size: (u32, u32)) -> Result<Self> {
        match kind {
            Kind::Synaptics => Self::synaptics(bus, address),
            Kind::FocalTech => {
                // The maker's ID. Chips of other makers have something else here.
                let mut maker = [0];
                bus.transfer(address, &[0xA8], &mut maker)?;
                if matches!(maker[0], 0 | 0xFF) {
                    return Err(Fault::Unsupported);
                }
                bus.transfer(address, &[0x00, 0], &mut [])?; // normal operation
                Ok(Touch::FocalTech { address, size })
            }
            Kind::Goodix => {
                let mut name = [0; 4];
                bus.transfer(address, &[0x81, 0x40], &mut name)?;
                if !name[0].is_ascii_digit() {
                    return Err(Fault::Unsupported);
                }
                let mut set = [0; 4];
                bus.transfer(address, &[0x80, 0x48], &mut set)?;
                let word = |i: usize| u16::from_le_bytes([set[i], set[i + 1]]) as u32;
                let size = match (word(0), word(2)) {
                    (0, _) | (_, 0) => size,
                    set => set,
                };
                Ok(Touch::Goodix { address, size })
            }
        }
    }

    fn synaptics(bus: &impl I2c, address: u8) -> Result<Self> {
        let (mut general, mut sensor) = (None, None);
        for page in 0..4 {
            bus.transfer(address, &[0xFF, page], &mut [])?;
            let mut empty = true;
            // One entry for each function, from the top down.
            for at in (0x05..=0xE9).rev().step_by(6) {
                let mut entry = [0; 6];
                bus.transfer(address, &[at], &mut entry)?;
                let [query, _, control, data, _, function] = entry;
                match function {
                    0x00 | 0xFF => break,
                    0x01 => general = Some((page, control, data)),
                    0x11 => sensor = Some((page, query, control, data)),
                    _ => {}
                }
                empty = false;
            }
            if empty {
                break;
            }
        }
        let (Some((0, control, status)), Some((page, query, limits, fingers))) = (general, sensor)
        else {
            return Err(Fault::Unsupported);
        };
        bus.transfer(address, &[0xFF, page], &mut [])?;
        let mut about = [0];
        bus.transfer(address, &[query + 1], &mut about)?;
        let count = match about[0] & 7 {
            5 => 10,
            n @ 0..5 => n + 1,
            _ => return Err(Fault::Unsupported),
        };
        let mut max = [0; 4];
        bus.transfer(address, &[limits + 6], &mut max)?;
        let max = |i: usize| (max[i] as u32) | (max[i + 1] as u32 & 0xF) << 8;
        let size = (max(0), max(2));
        if size.0 == 0 || size.1 == 0 {
            return Err(Fault::Unsupported);
        }
        // Stay awake, and tell the chip it is configured.
        bus.transfer(address, &[0xFF, 0], &mut [])?;
        let mut mode = [0];
        bus.transfer(address, &[control], &mut mode)?;
        let mode = mode[0] & !3 | 0x84;
        bus.transfer(address, &[control, mode], &mut [])?;
        Ok(Touch::Synaptics {
            address,
            page,
            status: status + 1,
            fingers,
            count,
            size,
        })
    }

    /// The first finger, or `None` if nothing touches the screen. The outer
    /// `None` means the chip has nothing new to say.
    pub fn read(&self, bus: &impl I2c) -> Result<Option<Option<Point>>> {
        match *self {
            Touch::Synaptics {
                address,
                page,
                status,
                fingers,
                count,
                size,
            } => {
                if page != 0 {
                    bus.transfer(address, &[0xFF, 0], &mut [])?;
                }
                bus.transfer(address, &[status], &mut [0])?;
                if page != 0 {
                    bus.transfer(address, &[0xFF, page], &mut [])?;
                }
                // Two bits for each finger, then five bytes for each.
                let states = count.div_ceil(4);
                let mut state = [0; 3];
                bus.transfer(address, &[fingers], &mut state[..states as usize])?;
                let down = |i: &u8| matches!(state[*i as usize / 4] >> (i % 4 * 2) & 3, 1 | 2);
                let Some(finger) = (0..count).find(down) else {
                    return Ok(Some(None));
                };
                let mut at = [0; 3];
                bus.transfer(address, &[fingers + states + finger * 5], &mut at)?;
                let x = (at[0] as u32) << 4 | at[2] as u32 & 0xF;
                let y = (at[1] as u32) << 4 | at[2] as u32 >> 4;
                Ok(Some(Some(Point {
                    x: scale(x, size.0),
                    y: scale(y, size.1),
                })))
            }
            Touch::FocalTech { address, size } => {
                let mut data = [0; 5];
                bus.transfer(address, &[0x02], &mut data)?;
                let [count, xh, xl, yh, yl] = data;
                // More than ten fingers is what a chip says while starting.
                if !(1..=10).contains(&(count & 0xF)) || xh >> 6 == 1 {
                    return Ok(Some(None));
                }
                let join = |high: u8, low: u8| (high as u32 & 0xF) << 8 | low as u32;
                Ok(Some(Some(Point {
                    x: scale(join(xh, xl), size.0),
                    y: scale(join(yh, yl), size.1),
                })))
            }
            Touch::Goodix { address, size } => {
                let mut data = [0; 6];
                bus.transfer(address, &[0x81, 0x4E], &mut data)?;
                if data[0] & 0x80 == 0 {
                    return Ok(None);
                }
                bus.transfer(address, &[0x81, 0x4E, 0], &mut [])?; // seen
                if data[0] & 0xF == 0 {
                    return Ok(Some(None));
                }
                let word = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]) as u32;
                Ok(Some(Some(Point {
                    x: scale(word(2), size.0),
                    y: scale(word(4), size.1),
                })))
            }
        }
    }
}

/// Start a touch chip: wait for it to come up, then look for it.
pub fn start(
    bus: &impl I2c,
    clock: &impl Clock,
    kind: Kind,
    address: u8,
    size: (u32, u32),
) -> Result<Touch> {
    let mut faults = Vec::new();
    // Up to 400 ms: the slowest take 300 after a reset.
    for _ in 0..8 {
        match Touch::find(bus, kind, address, size) {
            Ok(touch) => return Ok(touch),
            Err(fault) => faults.push(fault),
        }
        clock.sleep(50_000);
    }
    Err(faults.pop().unwrap_or(Fault::TimedOut))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Ticks;
    use core::cell::{Cell, RefCell};

    /// A chip at 0x20 with paged 8-bit registers, or 16-bit ones.
    struct Chip {
        registers: RefCell<Vec<u8>>,
        at: Cell<usize>,
        page: Cell<usize>,
        wide: bool,
    }

    impl Chip {
        fn new(wide: bool, set: &[(usize, &[u8])]) -> Self {
            let mut registers = alloc::vec![0; 0x1_0000];
            for (at, data) in set {
                registers[*at..at + data.len()].copy_from_slice(data);
            }
            Chip {
                registers: RefCell::new(registers),
                at: Cell::new(0),
                page: Cell::new(0),
                wide,
            }
        }
        fn set(&self, at: usize, data: &[u8]) {
            self.registers.borrow_mut()[at..at + data.len()].copy_from_slice(data);
        }
    }

    impl I2c for Chip {
        fn transfer(&self, address: u8, write: &[u8], read: &mut [u8]) -> Result<()> {
            if address != 0x20 {
                return Err(Fault::NoReply);
            }
            let data = match write {
                [high, low, data @ ..] if self.wide => {
                    self.at.set((*high as usize) << 8 | *low as usize);
                    data
                }
                [0xFF, page] => {
                    self.page.set((*page as usize) << 8);
                    &[]
                }
                [at, data @ ..] => {
                    self.at.set(self.page.get() | *at as usize);
                    data
                }
                [] => &[],
            };
            self.set(self.at.get(), data);
            let from = self.at.get();
            read.copy_from_slice(&self.registers.borrow()[from..from + read.len()]);
            Ok(())
        }
    }

    const FULL: (u32, u32) = (720, 1280);

    #[test]
    fn synaptics() {
        for page in [0, 0x100] {
            let sensor: &[u8] = &[0x40, 0, 0x50, 0x60, 1, 0x11];
            let first = if page == 0 { 0xE3 } else { 0x1E9 };
            let chip = Chip::new(
                false,
                &[
                    (0xE9, &[0x10, 0, 0x20, 0x30, 1, 0x01]),
                    (first, sensor),
                    (page + 0x41, &[0x05]),                   // ten fingers
                    (page + 0x56, &[0xCF, 0x02, 0xFF, 0x04]), // 719 by 1279
                    (0x20, &[0x01]),                          // asleep
                ],
            );
            let touch = Touch::find(&chip, Kind::Synaptics, 0x20, (0, 0)).unwrap();
            assert_eq!(chip.registers.borrow()[0x20], 0x84, "awake and configured");
            assert_eq!(touch.read(&chip), Ok(Some(None)));
            // The third finger, at 719 (0x2CF), 640 (0x280).
            let base = page + 0x60;
            chip.set(base, &[1 << 4]);
            chip.set(base + 3 + 10, &[0x2C, 0x28, 0x0F, 0, 0]);
            let point = Point {
                x: 65535,
                y: 640 * 65535 / 1279,
            };
            assert_eq!(touch.read(&chip), Ok(Some(Some(point))));
        }
    }

    #[test]
    fn focaltech() {
        let chip = Chip::new(false, &[(0xA8, &[0x51]), (0, &[0x40])]);
        let touch = Touch::find(&chip, Kind::FocalTech, 0x20, FULL).unwrap();
        assert_eq!(chip.registers.borrow()[0], 0);
        assert_eq!(touch.read(&chip), Ok(Some(None)));
        chip.set(2, &[1, 0x81, 0x68, 0x02, 0x80]); // contact at 360, 640
        let middle = Point { x: 32767, y: 32767 };
        assert_eq!(touch.read(&chip), Ok(Some(Some(middle))));
        chip.set(2, &[1, 0x41]); // lifted
        assert_eq!(touch.read(&chip), Ok(Some(None)));
        chip.set(2, &[0xFF; 5]); // still starting
        assert_eq!(touch.read(&chip), Ok(Some(None)));
    }

    #[test]
    fn goodix() {
        let chip = Chip::new(
            true,
            &[(0x8140, b"911\0"), (0x8048, &[0x38, 0x04, 0x80, 0x07])],
        );
        let touch = Touch::find(&chip, Kind::Goodix, 0x20, FULL).unwrap();
        assert_eq!(touch.read(&chip), Ok(None));
        chip.set(0x814E, &[0x81, 0, 0x1C, 0x02, 0xC0, 0x03]); // 540, 960
        let middle = Point { x: 32767, y: 32767 };
        assert_eq!(touch.read(&chip), Ok(Some(Some(middle))));
        assert_eq!(chip.registers.borrow()[0x814E], 0, "acknowledged");
        chip.set(0x814E, &[0x80]);
        assert_eq!(touch.read(&chip), Ok(Some(None)));
    }

    #[test]
    fn wrong_or_missing_chips_are_errors() {
        let clock = Ticks::default();
        let blank = Chip::new(false, &[]);
        for kind in [Kind::Synaptics, Kind::FocalTech, Kind::Goodix] {
            let found = start(&blank, &clock, kind, 0x20, FULL);
            assert_eq!(found.err(), Some(Fault::Unsupported));
            let missing = start(&blank, &clock, kind, 0x21, FULL);
            assert_eq!(missing.err(), Some(Fault::NoReply));
        }
    }

    #[test]
    fn works_through_the_controller() {
        use crate::qcom::{
            Qup,
            tests::{Bus, Device},
        };
        struct On(Chip);
        impl Device for On {
            fn write(&mut self, address: u8, data: &[u8]) -> Option<()> {
                self.0.transfer(address, data, &mut []).ok()
            }
            fn read(&mut self, address: u8, len: usize) -> Option<Vec<u8>> {
                let mut out = alloc::vec![0; len];
                self.0.transfer(address, &[], &mut out).ok()?;
                Some(out)
            }
        }
        let chip = Chip::new(false, &[(0xA8, &[0x51]), (2, &[1, 0x81, 0x68, 0x02, 0x80])]);
        let bus = Bus::new(On(chip));
        let qup = Qup::new(&bus, Ticks::default());
        let touch = Touch::find(&qup, Kind::FocalTech, 0x20, FULL).unwrap();
        let point = touch.read(&qup).unwrap().unwrap().unwrap();
        assert_eq!((point.x, point.y), (32767, 32767));
    }
}
