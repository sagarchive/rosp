//! virtio-input absolute pointer (a tablet or touchscreen).

use super::{Queue, Transport, output_part};
use alloc::vec::Vec;
use rosp_kcore::frames::Frames;

const EVENTS: usize = 32;

pub struct Input {
    pub transport: Transport,
    queue: Queue,
    /// Never resized, so the addresses given to the device stay valid.
    buffers: Vec<[u8; 8]>,
    /// Buffer index of each in-flight descriptor.
    owner: [usize; 64],
    range: [u32; 2],
    raw: [u32; 2],
    down: bool,
}

/// Pointer state after a completed report, scaled to 0..=65535.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pointer {
    pub x: u32,
    pub y: u32,
    pub down: bool,
}

impl Input {
    /// `None` for devices without absolute axes, such as keyboards.
    pub fn new(transport: Transport, frames: &mut Frames) -> Option<Self> {
        transport.negotiate(0)?;
        let queue = transport.queue(0, frames)?;
        let axis = |code: u8| {
            transport.set_config8(0, 0x12); // EV_ABS information
            transport.set_config8(1, code);
            (transport.config8(2) >= 8).then(|| transport.config32(8 + 4))
        };
        let range = [axis(0)?.max(1), axis(1)?.max(1)];
        transport.start();
        let mut input = Input {
            transport,
            queue,
            buffers: alloc::vec![[0; 8]; EVENTS],
            owner: [0; 64],
            range,
            raw: [0; 2],
            down: false,
        };
        for i in 0..EVENTS {
            input.offer(i);
        }
        Some(input)
    }

    fn offer(&mut self, buffer: usize) {
        let part = output_part(&mut self.buffers[buffer][..]);
        // SAFETY: buffers live as long as the device and are only read after
        // it returns them.
        if let Some(head) = unsafe { self.queue.submit(&[part]) } {
            self.owner[head as usize] = buffer;
        }
    }

    /// Drain events and return each completed report.
    pub fn poll(&mut self) -> Vec<Pointer> {
        let mut out = Vec::new();
        while let Some((head, _)) = self.queue.complete() {
            let buffer = self.owner[head as usize];
            let e = self.buffers[buffer];
            self.offer(buffer);
            let (kind, code) = (
                u16::from_le_bytes([e[0], e[1]]),
                u16::from_le_bytes([e[2], e[3]]),
            );
            let value = u32::from_le_bytes([e[4], e[5], e[6], e[7]]);
            match (kind, code) {
                (3, 0 | 1) => self.raw[code as usize] = value.min(self.range[code as usize]),
                (1, 0x110 | 0x14a) => self.down = value != 0, // left button, touch
                (0, 0) => {
                    let scale =
                        |i: usize| (self.raw[i] as u64 * 65535 / self.range[i] as u64) as u32;
                    out.push(Pointer {
                        x: scale(0),
                        y: scale(1),
                        down: self.down,
                    });
                }
                _ => {}
            }
        }
        out
    }
}
