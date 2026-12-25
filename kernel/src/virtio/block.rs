//! virtio-blk.

use super::{Queue, Transport, input_part, output_part};
use alloc::{string::String, vec::Vec};
use rosp_kcore::{frames::Frames, log::Disk};

const SECTOR: usize = 512;
/// Largest single request.
const CHUNK: usize = 128 << 10;

pub struct Block {
    queue: Queue,
    sectors: u64,
    pub serial: String,
}

impl Block {
    pub fn new(transport: Transport, frames: &mut Frames) -> Option<Self> {
        transport.negotiate(0)?;
        let queue = transport.queue(0, frames)?;
        transport.start();
        let sectors = transport.config32(0) as u64 | (transport.config32(4) as u64) << 32;
        let mut block = Block {
            queue,
            sectors,
            serial: String::new(),
        };
        let mut id = alloc::vec![0; 20];
        if block.request(8, 0, &mut id) {
            let len = id.iter().position(|b| *b == 0).unwrap_or(id.len());
            block.serial = String::from_utf8_lossy(&id[..len]).into_owned();
        }
        Some(block)
    }

    /// Kinds 0 (read) and 8 (identify) fill `data`; kind 1 writes it out.
    fn request(&mut self, kind: u32, sector: u64, data: &mut [u8]) -> bool {
        let mut head: Vec<u8> = Vec::with_capacity(16);
        head.extend(kind.to_le_bytes());
        head.extend([0; 4]);
        head.extend(sector.to_le_bytes());
        let mut status = alloc::vec![0xFF_u8];
        let body = if kind == 1 {
            input_part(data)
        } else {
            output_part(data)
        };
        let parts = [input_part(&head), body, output_part(&mut status)];
        self.queue.transact(&parts).is_some()
            // SAFETY: a live one-byte buffer, read after the device wrote it.
            && unsafe { status.as_ptr().read_volatile() } == 0
    }
}

impl Disk for Block {
    fn sectors(&self) -> u64 {
        self.sectors
    }

    fn read(&mut self, sector: u64, buf: &mut [u8]) -> bool {
        buf.chunks_mut(CHUNK)
            .enumerate()
            .all(|(i, part)| self.request(0, sector + (i * CHUNK / SECTOR) as u64, part))
    }

    fn write(&mut self, sector: u64, buf: &[u8]) -> bool {
        buf.chunks(CHUNK).enumerate().all(|(i, part)| {
            self.request(1, sector + (i * CHUNK / SECTOR) as u64, &mut part.to_vec())
        })
    }
}
