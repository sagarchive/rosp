//! Parts of Qualcomm chips from the Snapdragon 410 on.

use crate::touch::I2c;
use crate::{Clock, Fault, Registers, Result, poll};

/// Pins (the "top-level mode multiplexer").
pub struct Pins<R>(pub R);

const PULL_UP: u32 = 3;
const OUTPUT: u32 = 1 << 9;

impl<R: Registers> Pins<R> {
    fn configure(&self, pin: u32, function: u32, flags: u32) {
        // Drive strength 2 mA, the weakest.
        self.0.write(pin as usize * 0x1000, function << 2 | flags);
    }

    /// Read a pin that a button connects to ground.
    pub fn input(&self, pin: u32) {
        self.configure(pin, 0, PULL_UP);
    }

    /// Give a pin to another part of the chip.
    pub fn assign(&self, pin: u32, function: u32) {
        self.configure(pin, function, 0);
    }

    pub fn output(&self, pin: u32, high: bool) {
        // Level first, so that the pin never shows the wrong one.
        self.0.write(pin as usize * 0x1000 + 4, (high as u32) << 1);
        self.configure(pin, 0, OUTPUT);
    }

    pub fn is_high(&self, pin: u32) -> bool {
        self.0.read(pin as usize * 0x1000 + 4) & 1 != 0
    }
}

/// The bus to the power chip (SPMI, through "PMIC arbiter" version 2 or 3).
/// Each peripheral on it has a channel.
pub struct PowerBus<R, C> {
    channels: R,
    /// Read-only view of the channels, which needs no ownership.
    observer: R,
    clock: C,
    /// Peripheral of each channel: slave ID and address, 0 if unused.
    table: [u16; 256],
}

impl<R: Registers, C: Clock> PowerBus<R, C> {
    pub fn new(core: &impl Registers, channels: R, observer: R, clock: C) -> Self {
        PowerBus {
            channels,
            observer,
            clock,
            table: core::array::from_fn(|i| (core.read(0x800 + 4 * i) >> 8 & 0xFFF) as u16),
        }
    }

    fn channel(&self, address: u32) -> Result<usize> {
        let peripheral = (address >> 8) as u16;
        let channel = self.table.iter().position(|p| *p == peripheral);
        Ok(channel.ok_or(Fault::Unsupported)? * 0x8000)
    }

    fn run(&self, bank: &R, channel: usize, command: u32) -> Result<()> {
        bank.write(channel, command);
        let status = poll(&self.clock, 1000, || {
            Ok(Some(bank.read(channel + 8)).filter(|s| *s != 0))
        })?;
        match status {
            1 => Ok(()),
            status => Err(Fault::Status(status)),
        }
    }

    /// Read a register: slave ID, peripheral and offset, as in `0x1_4F46`.
    pub fn read(&self, address: u32) -> Result<u8> {
        let channel = self.channel(address)?;
        self.observer.write(channel + 4, 0); // no interrupt when done
        self.run(&self.observer, channel, 1 << 27 | (address & 0xFF) << 4)?;
        Ok(self.observer.read(channel + 0x18) as u8)
    }

    pub fn write(&self, address: u32, value: u8) -> Result<()> {
        let channel = self.channel(address)?;
        self.channels.write(channel + 4, 0);
        self.channels.write(channel + 0x10, value as u32);
        self.run(&self.channels, channel, (address & 0xFF) << 4)
    }

    /// Whether the power button is down, and the one wired to reset, which is
    /// volume down on most phones.
    pub fn buttons(&self) -> Result<(bool, bool)> {
        let state = self.read(0x810)?;
        Ok((state & 1 != 0, state & 2 != 0))
    }

    /// Choose what happens when the line that holds the phone's power is let
    /// go: start again, or stay off.
    pub fn on_release(&self, restart: bool) -> Result<()> {
        self.write(0x85B, 0)?;
        self.clock.sleep(300); // until the power chip stops watching the line
        self.write(0x85A, if restart { 7 } else { 4 })?;
        self.write(0x85B, 0x80)
    }
}

/// Clock for serial engine `number` of the first group, at 19.2 MHz straight
/// from the crystal. `clocks` is the global clock controller.
pub fn enable_i2c_clock(clocks: &impl Registers, clock: &impl Clock, number: usize) -> Result<()> {
    let base = 0x1000 * (number + 1);
    let branch = base + if number == 2 { 0x10 } else { 0x20 };
    clocks.change(0x45004, 0, 1 << 10); // registers of the serial engines
    clocks.write(base + 4, 1); // from the crystal, undivided
    clocks.write(base, 1); // apply
    poll(clock, 1000, || {
        Ok((clocks.read(base) & 1 == 0).then_some(()))
    })?;
    clocks.change(branch, 0, 1);
    poll(clock, 1000, || {
        Ok((clocks.read(branch) >> 31 == 0).then_some(()))
    })
}

/// I2C controller ("QUP" version 2), with tags that version 1 introduced.
pub struct Qup<R, C> {
    registers: R,
    clock: C,
}

const CONFIG: usize = 0x0;
const STATE: usize = 0x4;
const IO_MODE: usize = 0x8;
const SW_RESET: usize = 0xC;
const OPERATIONAL: usize = 0x18;
const ERRORS: usize = 0x1C;
const ERRORS_ENABLE: usize = 0x20;
const OUTPUT_FIFO: usize = 0x110;
const READ_COUNT: usize = 0x208;
const INPUT_FIFO: usize = 0x218;
const CLOCK_CONTROL: usize = 0x400;
const STATUS: usize = 0x404;

const RUN: u32 = 1;
const PAUSE: u32 = 3;

const START: u32 = 1 << 8;
const DATA: u32 = 2 << 8;
const STOP: u32 = 3 << 8;
const RECEIVE: u32 = 4 << 8;

impl<R: Registers, C: Clock> Qup<R, C> {
    /// Its clock must run at 19.2 MHz: see [`enable_i2c_clock`].
    pub fn new(registers: R, clock: C) -> Self {
        Qup { registers, clock }
    }

    fn wait_state(&self, wanted: u32) -> Result<()> {
        poll(&self.clock, 1000, || {
            let state = self.registers.read(STATE);
            Ok((state & 4 != 0 && state & 3 == wanted).then_some(()))
        })
    }

    fn enter(&self, state: u32) -> Result<()> {
        poll(&self.clock, 1000, || {
            Ok((self.registers.read(STATE) & 4 != 0).then_some(()))
        })?;
        self.registers.write(STATE, state);
        self.wait_state(state)
    }

    fn check(&self) -> Result<()> {
        let status = self.registers.read(STATUS);
        if status & 0x8 != 0 {
            return Err(Fault::NoReply);
        }
        if status & 0x380_00FC != 0 {
            return Err(Fault::Status(status));
        }
        match self.registers.read(ERRORS) & 0x7C {
            0 => Ok(()),
            errors => Err(Fault::Status(errors)),
        }
    }

    fn run(&self, address: u8, write: &[u8], read: &mut [u8]) -> Result<()> {
        let r = &self.registers;
        r.write(SW_RESET, 1);
        self.wait_state(0)?;
        r.write(CONFIG, 0);
        r.write(OPERATIONAL, 0xFF0);
        r.write(ERRORS_ENABLE, 0x7C);
        r.write(CONFIG, 2 << 8 | 15); // I2C, 16 bits per entry
        r.write(CLOCK_CONTROL, 0);
        r.write(STATUS, 0xFF_FFFC);
        r.write(IO_MODE, 3 << 14); // two entries to a word, both ways
        if !read.is_empty() {
            r.write(READ_COUNT, read.len() as u32);
        }
        self.enter(RUN)?;
        // 19.2 MHz / 400 kHz / 2 - 3
        r.write(CLOCK_CONTROL, 3 << 8 | 21);
        self.enter(PAUSE)?;

        let last = if read.is_empty() { STOP } else { DATA };
        let address = (address as u32) << 1;
        let sent = write.iter().enumerate().map(|(i, byte)| {
            let tag = if i + 1 == write.len() { last } else { DATA };
            tag | *byte as u32
        });
        let start = (!write.is_empty()).then_some(START | address);
        let receive = [START | address | 1, RECEIVE | read.len() as u32];
        let receive = if read.is_empty() { &[][..] } else { &receive };
        let mut entries = start.into_iter().chain(sent).chain(receive.iter().copied());
        while let Some(low) = entries.next() {
            r.write(OUTPUT_FIFO, low | entries.next().unwrap_or(0) << 16);
        }
        self.enter(RUN)?;

        // 25 us a byte at 400 kHz. Devices may hold the clock for longer.
        let limit = 2000 + 50 * (write.len() + read.len()) as u64;
        let mut received = 0;
        while received < read.len() {
            let word = poll(&self.clock, limit, || {
                self.check()?;
                let ready = r.read(OPERATIONAL) & 1 << 5 != 0;
                Ok(ready.then(|| r.read(INPUT_FIFO)))
            })?;
            for byte in [word, word >> 16] {
                if let Some(slot) = read.get_mut(received) {
                    *slot = byte as u8;
                    received += 1;
                }
            }
        }
        poll(&self.clock, limit, || {
            self.check()?;
            let sending = r.read(OPERATIONAL) & 1 << 4 != 0;
            let busy = r.read(STATUS) & 1 << 8 != 0;
            Ok((!sending && !busy).then_some(()))
        })
    }
}

impl<R: Registers, C: Clock> I2c for Qup<R, C> {
    fn transfer(&self, address: u8, write: &[u8], read: &mut [u8]) -> Result<()> {
        // What fits in the smallest FIFO these controllers have.
        if write.len() > 12 || read.len() > 32 || write.is_empty() && read.is_empty() {
            return Err(Fault::Unsupported);
        }
        let result = self.run(address, write, read);
        if result.is_err() {
            self.registers.write(SW_RESET, 1);
        }
        result
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testing::{Memory, Ticks};
    use alloc::{collections::VecDeque, rc::Rc, vec, vec::Vec};
    use core::cell::{Cell, RefCell};

    #[test]
    fn configures_pins() {
        let memory = Memory::new(0x3000 / 4);
        let pins = Pins(memory.clone());
        pins.input(1);
        assert_eq!(memory.read(0x1000), 3);
        assert!(!pins.is_high(1));
        memory.write(0x1004, 1);
        assert!(pins.is_high(1));
        pins.assign(2, 3);
        assert_eq!(memory.read(0x2000), 3 << 2);
        pins.output(2, true);
        assert_eq!((memory.read(0x2000), memory.read(0x2004)), (0x200, 2));
    }

    /// An arbiter with one bank of channels and the registers behind it.
    #[derive(Clone)]
    struct Arbiter {
        chip: Rc<RefCell<alloc::collections::BTreeMap<u32, u8>>>,
        last: Rc<Cell<(u32, u32)>>,
        data: Rc<Cell<u32>>,
        writable: bool,
    }

    /// Channel 5 is the power button's peripheral, channel 9 another one.
    const CHANNELS: [(usize, u32); 2] = [(5, 0x008), (9, 0x14F)];

    impl Registers for Arbiter {
        fn read(&self, offset: usize) -> u32 {
            match offset & 0x7FFF {
                0x8 => self.last.get().1,
                0x18 => self.last.get().0,
                _ => panic!("read {offset:#x}"),
            }
        }
        fn write(&self, offset: usize, value: u32) {
            let channel = offset >> 15;
            match offset & 0x7FFF {
                0x0 => {
                    let owner = CHANNELS.iter().find(|c| c.0 == channel).unwrap();
                    let address = owner.1 << 8 | value >> 4 & 0xFF;
                    let mut chip = self.chip.borrow_mut();
                    match value >> 27 {
                        1 => {
                            let value = chip.get(&address).copied();
                            let status = if value.is_some() { 1 } else { 1 | 2 };
                            self.last.set((value.unwrap_or(0) as u32, status));
                        }
                        0 => {
                            assert!(self.writable, "write through the observer");
                            chip.insert(address, self.data.get() as u8);
                            self.last.set((0, 1));
                        }
                        other => panic!("command {other}"),
                    }
                }
                0x4 => assert_eq!(value, 0),
                0x10 => self.data.set(value),
                _ => panic!("write {offset:#x}"),
            }
        }
    }

    #[test]
    fn talks_to_the_power_chip() {
        let core = Memory::new(0x1000 / 4);
        for (channel, peripheral) in CHANNELS {
            core.write(0x800 + 4 * channel, peripheral << 8 | 0xA);
        }
        let chip: Rc<RefCell<_>> = Rc::default();
        let bank = |writable| Arbiter {
            chip: chip.clone(),
            last: Rc::default(),
            data: Rc::default(),
            writable,
        };
        chip.borrow_mut().insert(0x810, 0b10);
        let bus = PowerBus::new(&core, bank(true), bank(false), Ticks::default());
        assert_eq!(bus.buttons(), Ok((false, true)));
        for (restart, how) in [(false, 4), (true, 7)] {
            assert_eq!(bus.on_release(restart), Ok(()));
            let chip = chip.borrow();
            assert_eq!((chip[&0x85A], chip[&0x85B]), (how, 0x80));
            assert_eq!(chip.len(), 3, "touched another register");
        }
        // A peripheral without a channel, and a register that does not answer.
        assert_eq!(bus.write(0x1_4046, 1), Err(Fault::Unsupported));
        assert_eq!(bus.read(0x811), Err(Fault::Status(3)));
    }

    /// The controller as its registers and FIFOs behave, with devices on it.
    pub struct Bus<D> {
        pub devices: RefCell<D>,
        state: Cell<u32>,
        status: Cell<u32>,
        control: Cell<u32>,
        output: RefCell<VecDeque<u32>>,
        input: RefCell<VecDeque<u32>>,
        expected: Cell<u32>,
    }

    /// Something on an I2C bus. `None` means nobody has this address.
    pub trait Device {
        fn write(&mut self, address: u8, data: &[u8]) -> Option<()>;
        fn read(&mut self, address: u8, len: usize) -> Option<Vec<u8>>;
    }

    impl<D> Bus<D> {
        pub fn new(devices: D) -> Self {
            Bus {
                devices: RefCell::new(devices),
                state: Cell::new(0),
                status: Cell::new(0),
                control: Cell::new(0),
                output: RefCell::default(),
                input: RefCell::default(),
                expected: Cell::new(0),
            }
        }
    }

    impl<D: Device> Bus<D> {
        /// Carry out the tags in the output FIFO.
        fn transmit(&self) {
            assert_eq!(self.control.get(), 3 << 8 | 21, "clock not set");
            let entries: Vec<u32> = self.output.borrow_mut().drain(..).collect();
            let mut devices = self.devices.borrow_mut();
            let mut entries = entries.iter().peekable();
            let nack = || self.status.set(self.status.get() | 0x8);
            while let Some(entry) = entries.next() {
                if *entry == 0 {
                    continue; // padding
                }
                assert_eq!(entry >> 8, 1, "expected a start, got {entry:#x}");
                let address = *entry as u8 >> 1;
                if entry & 1 != 0 {
                    let count = entries.next().unwrap();
                    assert_eq!(count >> 8, 4);
                    assert_eq!(count & 0xFF, self.expected.get());
                    let Some(data) = devices.read(address, *count as usize & 0xFF) else {
                        return nack();
                    };
                    let mut input = self.input.borrow_mut();
                    for pair in data.chunks(2) {
                        let entry = |i: usize| pair.get(i).map_or(0, |b| 5 << 8 | *b as u32);
                        input.push_back(entry(0) | entry(1) << 16);
                    }
                } else {
                    let mut data = Vec::new();
                    while let Some(entry) = entries.next_if(|e| matches!(**e >> 8, 2 | 3)) {
                        data.push(*entry as u8);
                    }
                    if devices.write(address, &data).is_none() {
                        return nack();
                    }
                }
            }
        }
    }

    impl<D: Device> Registers for &Bus<D> {
        fn read(&self, offset: usize) -> u32 {
            match offset {
                0x4 => self.state.get() | 4 | 1 << 4,
                0x18 => {
                    let input = !self.input.borrow().is_empty();
                    let output = !self.output.borrow().is_empty();
                    (input as u32) << 5 | (output as u32) << 4
                }
                0x1C => 0,
                0x218 => self.input.borrow_mut().pop_front().expect("empty FIFO"),
                0x404 => self.status.get(),
                _ => panic!("read {offset:#x}"),
            }
        }
        fn write(&self, offset: usize, value: u32) {
            match offset {
                0x4 => {
                    assert!(
                        value != 3 || self.state.get() == 1,
                        "pause while not running"
                    );
                    self.state.set(value);
                    if value == 1 && !self.output.borrow().is_empty() {
                        self.transmit();
                    }
                }
                0xC => {
                    self.state.set(0);
                    self.status.set(0);
                    self.output.borrow_mut().clear();
                    self.input.borrow_mut().clear();
                }
                0x110 => {
                    assert_eq!(self.state.get(), 3, "FIFO written while running");
                    let mut output = self.output.borrow_mut();
                    output.extend([value & 0xFFFF, value >> 16]);
                    assert!(output.len() <= 32, "output FIFO full");
                }
                0x208 => self.expected.set(value),
                0x400 => self.control.set(value),
                0x0 | 0x8 | 0x18 | 0x20 | 0x404 => {}
                _ => panic!("write {offset:#x}"),
            }
        }
    }

    /// A memory chip at 0x50.
    struct Eeprom(Vec<u8>, usize);

    impl Device for Eeprom {
        fn write(&mut self, address: u8, data: &[u8]) -> Option<()> {
            if address != 0x50 {
                return None;
            }
            self.1 = data[0] as usize;
            for byte in &data[1..] {
                self.0[self.1] = *byte;
                self.1 += 1;
            }
            Some(())
        }
        fn read(&mut self, address: u8, len: usize) -> Option<Vec<u8>> {
            (address == 0x50).then(|| self.0[self.1..self.1 + len].to_vec())
        }
    }

    #[test]
    fn transfers_on_i2c() {
        let bus = Bus::new(Eeprom(vec![0; 256], 0));
        let qup = Qup::new(&bus, Ticks::default());
        for len in 1..=11 {
            let mut data = vec![len as u8];
            data.extend((0..len as u8).map(|i| i ^ 0xA5));
            assert_eq!(qup.transfer(0x50, &data, &mut []), Ok(()));
            let mut back = vec![0; len];
            assert_eq!(qup.transfer(0x50, &data[..1], &mut back), Ok(()));
            assert_eq!(back, data[1..]);
        }
        let mut one = [0];
        assert_eq!(qup.transfer(0x50, &[], &mut one), Ok(()));
        assert_eq!(qup.transfer(0x51, &[0], &mut one), Err(Fault::NoReply));
        // The controller recovers after an error.
        assert_eq!(qup.transfer(0x50, &[1], &mut one), Ok(()));
        assert_eq!(
            qup.transfer(0x50, &[0; 13], &mut one),
            Err(Fault::Unsupported)
        );
    }

    #[test]
    fn missing_controller_is_an_error() {
        struct Dead;
        impl Registers for Dead {
            fn read(&self, _: usize) -> u32 {
                0
            }
            fn write(&self, _: usize, _: u32) {}
        }
        let qup = Qup::new(Dead, Ticks::default());
        assert_eq!(qup.transfer(0x50, &[0], &mut [0]), Err(Fault::TimedOut));
        let bus = PowerBus::new(&Dead, Dead, Dead, Ticks::default());
        assert_eq!(bus.buttons(), Err(Fault::Unsupported));
    }
}
