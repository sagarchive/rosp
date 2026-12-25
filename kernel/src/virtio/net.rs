//! virtio-net, exposed as a smoltcp device.

use super::{Queue, Transport, input_part, output_part};
use alloc::vec::Vec;
use rosp_kcore::frames::Frames;
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::time::Instant;

/// Header before each frame.
const HEADER: usize = 12;
const BUFFER: usize = 2048;
const RECEIVE: usize = 32;

pub struct Net {
    pub transport: Transport,
    pub mac: [u8; 6],
    receive: Queue,
    transmit: Queue,
    /// Buffers lent to the device, by head descriptor.
    incoming: [Option<Vec<u8>>; 64],
    outgoing: [Option<Vec<u8>>; 64],
}

impl Net {
    pub fn new(transport: Transport, frames: &mut Frames) -> Option<Self> {
        const MAC: u32 = 1 << 5;
        if transport.negotiate(MAC)? & MAC == 0 {
            return None;
        }
        let (receive, transmit) = (transport.queue(0, frames)?, transport.queue(1, frames)?);
        transport.start();
        let mut net = Net {
            mac: core::array::from_fn(|i| transport.config8(i)),
            transport,
            receive,
            transmit,
            incoming: [const { None }; 64],
            outgoing: [const { None }; 64],
        };
        for _ in 0..RECEIVE {
            net.offer(alloc::vec![0; BUFFER]);
        }
        Some(net)
    }

    fn offer(&mut self, mut buffer: Vec<u8>) {
        // SAFETY: the buffer is kept in `incoming` until the device returns it.
        if let Some(head) = unsafe { self.receive.submit(&[output_part(&mut buffer)]) } {
            self.incoming[head as usize] = Some(buffer);
        }
    }

    fn reap(&mut self) {
        while let Some((head, _)) = self.transmit.complete() {
            self.outgoing[head as usize] = None;
        }
    }
}

pub struct Received(Vec<u8>);

impl RxToken for Received {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

pub struct Transmit<'a>(&'a mut Net);

impl TxToken for Transmit<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut frame = alloc::vec![0; HEADER + len];
        let result = f(&mut frame[HEADER..]);
        // SAFETY: the frame is kept in `outgoing` until the device returns it.
        // With no room it is dropped, and the protocols above retransmit.
        if let Some(head) = unsafe { self.0.transmit.submit(&[input_part(&frame)]) } {
            self.0.outgoing[head as usize] = Some(frame);
        }
        result
    }
}

impl Device for Net {
    type RxToken<'a> = Received;
    type TxToken<'a> = Transmit<'a>;

    fn receive(&mut self, _: Instant) -> Option<(Received, Transmit<'_>)> {
        self.reap();
        let (head, len) = self.receive.complete()?;
        let buffer = self.incoming[head as usize].take()?;
        let frame = buffer.get(HEADER..len as usize).unwrap_or(&[]).to_vec();
        self.offer(buffer);
        Some((Received(frame), Transmit(self)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Transmit<'_>> {
        self.reap();
        Some(Transmit(self))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = 1514;
        caps
    }
}
