//! Drivers for parts found in phones: one for each kind of chip or circuit,
//! not one for each phone. What differs between phones, such as which pin a
//! button is on, comes from the device tree.
//!
//! Drivers touch hardware only through [`Registers`] and measure time only
//! through [`Clock`], so tests run them against simulated chips. Every wait has
//! a limit: missing hardware is an error, never a hang.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod mediatek;
pub mod qcom;
pub mod rpm;
pub mod touch;

/// A block of 32-bit device registers, addressed by byte offset.
pub trait Registers {
    fn read(&self, offset: usize) -> u32;
    fn write(&self, offset: usize, value: u32);

    fn change(&self, offset: usize, clear: u32, set: u32) {
        self.write(offset, self.read(offset) & !clear | set);
    }

    /// Finish every access before any later one, also to other devices.
    fn fence(&self) {}
}

pub trait Clock {
    /// Microseconds since some fixed moment.
    fn micros(&self) -> u64;

    fn sleep(&self, micros: u64) {
        let start = self.micros();
        while self.micros() - start < micros {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    TimedOut,
    /// No device answered at this I2C address.
    NoReply,
    /// The hardware reported an error, with these flags.
    Status(u32),
    /// Not the chip this driver is for, or used in a way it does not support.
    Unsupported,
}

pub type Result<T> = core::result::Result<T, Fault>;

/// Try `check` until it gives a value, for at most `limit` microseconds.
fn poll<T>(
    clock: &impl Clock,
    limit: u64,
    mut check: impl FnMut() -> Result<Option<T>>,
) -> Result<T> {
    let start = clock.micros();
    loop {
        // Look at the clock first: if this core was held up, the check after
        // the limit still counts.
        let late = clock.micros() - start > limit;
        if let Some(value) = check()? {
            return Ok(value);
        }
        if late {
            return Err(Fault::TimedOut);
        }
    }
}

/// The buttons every phone has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    VolumeDown,
    VolumeUp,
    Power,
}

/// Turns samples of the buttons into presses. A button has to look the same
/// twice in a row, because contacts bounce.
#[derive(Default)]
pub struct Buttons {
    last: [bool; 3],
    held: [bool; 3],
    /// Buttons that were down from the start are ignored until released: the
    /// user is still holding what started the phone.
    armed: [bool; 3],
}

impl Buttons {
    /// `down` holds volume down, volume up and power. Returns new presses.
    pub fn sample(&mut self, down: [bool; 3]) -> impl Iterator<Item = Button> + use<> {
        let all = [Button::VolumeDown, Button::VolumeUp, Button::Power];
        let mut pressed = [false; 3];
        for i in 0..3 {
            if down[i] == self.last[i] && down[i] != self.held[i] {
                self.held[i] = down[i];
                pressed[i] = down[i] && self.armed[i];
            }
            self.armed[i] |= !down[i] && !self.last[i];
            self.last[i] = down[i];
        }
        all.into_iter()
            .zip(pressed)
            .filter_map(|(button, pressed)| pressed.then_some(button))
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::{Clock, Registers};
    use alloc::rc::Rc;
    use core::cell::Cell;

    /// Every look at the clock takes a microsecond.
    #[derive(Default, Clone)]
    pub struct Ticks(pub Rc<Cell<u64>>);

    impl Clock for Ticks {
        fn micros(&self) -> u64 {
            self.0.set(self.0.get() + 1);
            self.0.get()
        }
    }

    /// Registers that remember what was written.
    #[derive(Clone)]
    pub struct Memory(pub Rc<[Cell<u32>]>);

    impl Memory {
        pub fn new(words: usize) -> Self {
            Memory((0..words).map(|_| Cell::new(0)).collect())
        }
    }

    impl Registers for Memory {
        fn read(&self, offset: usize) -> u32 {
            self.0[offset / 4].get()
        }
        fn write(&self, offset: usize, value: u32) {
            self.0[offset / 4].set(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn buttons_are_debounced() {
        let mut buttons = Buttons::default();
        let mut sample = |down: [bool; 3]| buttons.sample(down).collect::<Vec<_>>();
        // Power is held while the phone starts, and does not count.
        assert_eq!(sample([false, false, true]), []);
        assert_eq!(sample([false, false, true]), []);
        assert_eq!(sample([false, false, false]), []);
        assert_eq!(sample([true, false, false]), []); // a spike
        assert_eq!(sample([false, false, false]), []);
        assert_eq!(sample([true, false, true]), []);
        assert_eq!(
            sample([true, false, true]),
            [Button::VolumeDown, Button::Power]
        );
        assert_eq!(sample([true, true, true]), []); // still held
        assert_eq!(sample([false, true, true]), [Button::VolumeUp]);
    }

    #[test]
    fn waits_end() {
        let clock = testing::Ticks::default();
        assert_eq!(poll::<()>(&clock, 100, || Ok(None)), Err(Fault::TimedOut));
        assert_eq!(poll(&clock, 0, || Ok(Some(1))), Ok(1));
        assert_eq!(
            poll::<()>(&clock, 100, || Err(Fault::NoReply)),
            Err(Fault::NoReply)
        );
    }
}
