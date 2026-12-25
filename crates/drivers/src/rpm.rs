//! The power processor ("RPM") of Snapdragon chips up to about 2017. It owns
//! the regulators of the power chip, and the main processor has to ask for
//! them. Both share memory, with a queue in each direction.

use crate::{Clock, Fault, Registers, Result, poll};
use alloc::{vec, vec::Vec};

/// Numbers of items in the shared memory.
const CHANNELS: usize = 13;
const CHANNEL_STATE: usize = 14;
const CHANNEL_QUEUES: usize = 338;

/// Words that describe one direction of a channel. Ours come first in memory.
const STATE: usize = 0;
const READY: [usize; 3] = [4, 8, 12];
const HEAD_MOVED: usize = 20;
const TAIL_MOVED: usize = 24;
const STATE_CHANGED: usize = 28;
const QUIET_READS: usize = 32;
const TAIL: usize = 36;
const HEAD: usize = 40;
const THEIRS: usize = 44;

const CLOSED: u32 = 0;
const OPENING: u32 = 1;
const OPENED: u32 = 2;

/// A packet starts with its length and four words nobody uses.
const PACKET_HEADER: usize = 20;

const REQUEST: u32 = u32::from_le_bytes(*b"req\0");
const REGULATOR: u32 = u32::from_le_bytes(*b"ldoa");
const ENABLE: u32 = u32::from_le_bytes(*b"swen");
const MICROVOLTS: u32 = u32::from_le_bytes(*b"uv\0\0");
const ERROR: u32 = u32::from_le_bytes(*b"err\0");

pub struct PowerProcessor<R, C> {
    memory: R,
    doorbell: R,
    clock: C,
    state: usize,
    queues: usize,
    /// Size of each queue.
    size: usize,
    requests: u32,
}

/// Where a shared item is, and its size.
fn item(memory: &impl Registers, number: usize) -> Result<(usize, usize)> {
    let entry = 0xD0 + number * 16;
    if memory.read(entry) == 0 {
        return Err(Fault::Unsupported);
    }
    let (at, size) = (memory.read(entry + 4), memory.read(entry + 8));
    if !at.is_multiple_of(4) || at as usize + size as usize > 1 << 20 {
        return Err(Fault::Unsupported);
    }
    Ok((at as usize, size as usize))
}

impl<R: Registers, C: Clock> PowerProcessor<R, C> {
    /// `memory` is the 1 MiB that the processors of the chip share, `doorbell`
    /// the register that interrupts the power processor.
    pub fn open(memory: R, doorbell: R, clock: C) -> Result<Self> {
        let (channels, size) = item(&memory, CHANNELS)?;
        let channel = (channels..channels + size.min(64 * 32))
            .step_by(32)
            .find(|at| {
                let name = b"rpm_requests\0"
                    .chunks(4)
                    .enumerate()
                    .all(|(i, part)| memory.read(at + 4 * i).to_le_bytes()[..part.len()] == *part);
                let (peer, users) = (memory.read(at + 24) & 0xFF, memory.read(at + 28));
                name && peer == 15 && users != 0
            })
            .map(|at| memory.read(at + 20) as usize)
            .filter(|channel| *channel < 64)
            .ok_or(Fault::Unsupported)?;
        let (state, state_size) = item(&memory, CHANNEL_STATE + channel)?;
        let (queues, queues_size) = item(&memory, CHANNEL_QUEUES + channel)?;
        let size = queues_size / 2;
        if state_size != 2 * THEIRS || !size.is_power_of_two() || size < 256 {
            return Err(Fault::Unsupported);
        }
        let this = PowerProcessor {
            memory,
            doorbell,
            clock,
            state,
            queues,
            size,
            requests: 0,
        };
        // Whoever had the channel before us: start over.
        this.set(QUIET_READS, 1);
        this.enter(CLOSED);
        this.set(HEAD, 0);
        this.set(THEIRS + TAIL, 0);
        this.enter(OPENING);
        this.wait(|theirs| matches!(theirs, OPENING | OPENED))?;
        this.enter(OPENED);
        this.wait(|theirs| theirs == OPENED)?;
        Ok(this)
    }

    fn get(&self, word: usize) -> u32 {
        self.memory.read(self.state + word)
    }

    fn set(&self, word: usize, value: u32) {
        self.memory.write(self.state + word, value);
    }

    fn ring(&self) {
        self.memory.fence();
        self.doorbell.write(8, 1);
    }

    fn enter(&self, state: u32) {
        for flag in READY {
            self.set(flag, (state == OPENED) as u32);
        }
        self.set(STATE, state);
        self.set(STATE_CHANGED, 1);
        self.ring();
    }

    fn wait(&self, expected: impl Fn(u32) -> bool) -> Result<()> {
        poll(&self.clock, 100_000, || {
            let state = self.get(THEIRS + STATE);
            Ok(expected(state).then_some(()))
        })?;
        self.set(THEIRS + STATE_CHANGED, 0);
        Ok(())
    }

    fn send(&self, words: &[u32]) -> Result<()> {
        let start = self.get(HEAD) as usize;
        let len = PACKET_HEADER + words.len() * 4;
        poll(&self.clock, 100_000, || {
            let used = start.wrapping_sub(self.get(TAIL) as usize) & (self.size - 1);
            Ok((used + len < self.size).then_some(()))
        })?;
        self.set(TAIL_MOVED, 0);
        let header = [words.len() as u32 * 4, 0, 0, 0, 0];
        for (i, word) in header.iter().chain(words).enumerate() {
            let at = (start + i * 4) & (self.size - 1);
            self.memory.write(self.queues + at, *word);
        }
        self.memory.fence();
        self.set(HEAD, ((start + len) & (self.size - 1)) as u32);
        self.set(HEAD_MOVED, 1);
        self.ring();
        Ok(())
    }

    fn receive(&self) -> Result<Vec<u32>> {
        let tail = self.get(THEIRS + TAIL) as usize;
        let ready = |len: usize| {
            poll(&self.clock, 100_000, || {
                let head = self.get(THEIRS + HEAD) as usize;
                Ok((head.wrapping_sub(tail) & (self.size - 1) >= len).then_some(()))
            })
        };
        let word = |at: usize| {
            let at = (tail + at) & (self.size - 1);
            self.memory.read(self.queues + self.size + at)
        };
        ready(PACKET_HEADER)?;
        self.memory.fence();
        let len = word(0) as usize;
        if !len.is_multiple_of(4) || PACKET_HEADER + len >= self.size {
            return Err(Fault::Status(len as u32));
        }
        ready(PACKET_HEADER + len)?;
        self.memory.fence();
        let words = (0..len / 4).map(|i| word(PACKET_HEADER + i * 4)).collect();
        self.set(THEIRS + HEAD_MOVED, 0);
        let tail = (tail + PACKET_HEADER + len) & (self.size - 1);
        self.set(THEIRS + TAIL, tail as u32);
        self.set(THEIRS + TAIL_MOVED, 1);
        if self.get(THEIRS + QUIET_READS) == 0 {
            self.ring();
        }
        Ok(words)
    }

    /// Turn on a linear regulator of the power chip at this voltage.
    pub fn enable_regulator(&mut self, number: u32, microvolts: u32) -> Result<()> {
        self.requests += 1;
        let id = self.requests;
        let values = [ENABLE, 4, 1, MICROVOLTS, 4, microvolts];
        let len = values.len() as u32 * 4;
        // Set 0: what this processor needs while it is awake.
        let mut words = vec![REQUEST, 20 + len, id, 0, REGULATOR, number, len];
        words.extend(values);
        self.send(&words)?;
        // An answer to someone else's request may still be on its way.
        for _ in 0..8 {
            let answer = self.receive()?;
            let [REQUEST, _, _, _, answered, ..] = answer[..] else {
                continue;
            };
            if answered == id {
                return match answer.get(5) {
                    Some(&ERROR) => Err(Fault::Status(ERROR)),
                    _ => Ok(()),
                };
            }
        }
        Err(Fault::TimedOut)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Memory, Ticks};
    use alloc::rc::Rc;
    use core::cell::Cell;

    /// The other processor: acts whenever the doorbell rings.
    #[derive(Clone)]
    struct Other {
        memory: Memory,
        /// Regulator, on and voltage of the last request.
        last: Rc<Cell<(u32, u32, u32)>>,
        alive: Rc<Cell<bool>>,
        /// Answers of older requests that arrive first.
        stale: Rc<Cell<bool>>,
    }

    const SIZE: usize = 256;
    const INFO: usize = 0x3000;
    const QUEUES: usize = 0x3400;

    impl Registers for Other {
        fn read(&self, _: usize) -> u32 {
            panic!("the doorbell can only be written")
        }
        fn write(&self, offset: usize, value: u32) {
            assert_eq!((offset, value), (8, 1));
            if self.alive.get() {
                self.act();
            }
        }
    }

    impl Other {
        fn new() -> Self {
            let memory = Memory::new(0x4000 / 4);
            let items = [
                (13, 0x2000, 64 * 32),
                (14 + 5, INFO, 88),
                (338 + 5, QUEUES, 2 * SIZE),
            ];
            for (number, at, size) in items {
                let entry = 0xD0 + number * 16;
                for (i, value) in [1, at, size].into_iter().enumerate() {
                    memory.write(entry + 4 * i, value as u32);
                }
            }
            // Another channel to the same processor, then ours.
            for (i, name) in [b"rpm_requestsX\0\0\0", b"rpm_requests\0\0\0\0"]
                .iter()
                .enumerate()
            {
                let at = 0x2000 + 32 * (i + 2);
                for (j, part) in name.as_chunks::<4>().0.iter().enumerate() {
                    memory.write(at + 4 * j, u32::from_le_bytes(*part));
                }
                memory.write(at + 20, 4 + i as u32);
                memory.write(at + 24, 0x200 | 15);
                memory.write(at + 28, 1);
            }
            Other {
                memory,
                last: Rc::default(),
                alive: Rc::new(Cell::new(true)),
                stale: Rc::default(),
            }
        }

        fn info(&self, word: usize) -> usize {
            self.memory.read(INFO + word) as usize
        }

        fn answer(&self, id: u32, error: bool) {
            let mut words = vec![REQUEST, 12, u32::from_le_bytes(*b"msg#"), 4, id];
            if error {
                words.extend([ERROR, 4, 0]);
                words[1] = 24;
            }
            let mut head = self.info(THEIRS + HEAD);
            for word in [words.len() as u32 * 4, 0, 0, 0, 0].iter().chain(&words) {
                self.memory.write(QUEUES + SIZE + head, *word);
                head = (head + 4) % SIZE;
            }
            self.memory.write(INFO + THEIRS + HEAD, head as u32);
        }

        fn act(&self) {
            let theirs = match self.info(STATE) {
                0 => {
                    self.memory.write(INFO + THEIRS + HEAD, 0);
                    self.memory.write(INFO + TAIL, 0);
                    OPENING
                }
                _ => OPENED,
            };
            self.memory.write(INFO + THEIRS + STATE, theirs);
            let tail = self.info(TAIL);
            if self.info(STATE) != 2 || self.info(HEAD) == tail {
                return;
            }
            let word = |i: usize| self.memory.read(QUEUES + (tail + i * 4) % SIZE);
            let len = word(0) as usize;
            self.memory
                .write(INFO + TAIL, ((tail + 20 + len) % SIZE) as u32);
            let w: Vec<u32> = (0..len / 4).map(|i| word(5 + i)).collect();
            assert_eq!(w[0], REQUEST);
            assert_eq!(w[1] as usize, len - 8);
            assert_eq!((w[3], w[4]), (0, REGULATOR));
            assert_eq!(w[6] as usize, len - 28);
            assert_eq!((w[7], w[8]), (ENABLE, 4));
            assert_eq!((w[10], w[11]), (MICROVOLTS, 4));
            self.last.set((w[5], w[9], w[12]));
            if self.stale.get() {
                self.answer(w[2] - 1, true);
            }
            self.answer(w[2], w[5] > 18);
        }
    }

    fn open(other: &Other) -> Result<PowerProcessor<Seen, Ticks>> {
        let memory = Seen::Memory(other.memory.clone());
        PowerProcessor::open(memory, Seen::Doorbell(other.clone()), Ticks::default())
    }

    /// The two things the driver touches.
    enum Seen {
        Memory(Memory),
        Doorbell(Other),
    }

    impl Registers for Seen {
        fn read(&self, offset: usize) -> u32 {
            match self {
                Seen::Memory(m) => m.read(offset),
                Seen::Doorbell(d) => d.read(offset),
            }
        }
        fn write(&self, offset: usize, value: u32) {
            match self {
                Seen::Memory(m) => m.write(offset, value),
                Seen::Doorbell(d) => d.write(offset, value),
            }
        }
    }

    #[test]
    fn asks_for_regulators() {
        let other = Other::new();
        // What a bootloader that used the channel leaves behind.
        other.memory.write(INFO + STATE, OPENED);
        other.memory.write(INFO + HEAD, 72);
        other.memory.write(INFO + THEIRS + TAIL, 40);
        let mut power = open(&other).unwrap_or_else(|f| panic!("{f:?}"));
        // Enough requests for both queues to wrap around, at every offset.
        for i in 0..100 {
            let number = i % 18 + 1;
            other.stale.set(i % 3 == 0);
            assert_eq!(power.enable_regulator(number, 1_800_000 + i), Ok(()));
            assert_eq!(other.last.get(), (number, 1, 1_800_000 + i));
        }
        assert_eq!(power.enable_regulator(19, 0), Err(Fault::Status(ERROR)));
        assert_eq!(power.enable_regulator(6, 1_800_000), Ok(()));
        other.alive.set(false);
        assert_eq!(power.enable_regulator(6, 1_800_000), Err(Fault::TimedOut));
    }

    #[test]
    fn missing_processor_is_an_error() {
        let other = Other::new();
        other.alive.set(false);
        assert_eq!(open(&other).err(), Some(Fault::TimedOut));
        // Memory with nothing in it, and with an impossible item.
        for item in [0, u32::MAX] {
            other.memory.write(0xD0 + 13 * 16, item);
            other.memory.write(0xD0 + 13 * 16 + 4, 0x10_0000);
            assert_eq!(open(&other).err(), Some(Fault::Unsupported));
        }
    }
}
