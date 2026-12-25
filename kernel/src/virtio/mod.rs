//! virtio 1.x over MMIO: transport and split virtqueues.
//!
//! Devices are treated as untrusted where it matters: indices and lengths read
//! from shared memory are checked before use.

pub mod block;
pub mod gpu;
pub mod input;
pub mod net;
pub mod rng;

use crate::arch::{Mmio, barrier};
use crate::mm::{phys, virt};
use alloc::vec::Vec;
use rosp_kcore::frames::Frames;

const QUEUE: usize = 64;
const NEXT: u16 = 1;
const WRITE: u16 = 2;

/// virtio device types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Kind {
    Net = 1,
    Block = 2,
    Rng = 4,
    Gpu = 16,
    Input = 18,
}

pub struct Transport {
    regs: Mmio,
    pub kind: Kind,
}

impl Transport {
    /// Identify the device behind a virtio-mmio window, if there is one.
    pub fn probe(regs: Mmio) -> Option<Self> {
        if regs.read(0) != 0x7472_6976 || regs.read(4) != 2 {
            return None;
        }
        let kind = match regs.read(8) {
            1 => Kind::Net,
            2 => Kind::Block,
            4 => Kind::Rng,
            16 => Kind::Gpu,
            18 => Kind::Input,
            _ => return None,
        };
        Some(Transport { regs, kind })
    }

    /// Reset the device and agree on `wanted` features, a mask over bits 0-31.
    /// VERSION_1 is always required.
    pub fn negotiate(&self, wanted: u32) -> Option<u32> {
        let r = self.regs;
        r.write(0x70, 0);
        while r.read(0x70) != 0 {}
        r.write(0x70, 1 | 2); // acknowledge, driver
        r.write(0x14, 1);
        if r.read(0x10) & 1 == 0 {
            return None;
        }
        r.write(0x14, 0);
        let features = r.read(0x10) & wanted;
        r.write(0x24, 0);
        r.write(0x20, features);
        r.write(0x24, 1);
        r.write(0x20, 1);
        r.write(0x70, 1 | 2 | 8);
        (r.read(0x70) & 8 != 0).then_some(features)
    }

    pub fn queue(&self, index: u32, frames: &mut Frames) -> Option<Queue> {
        let r = self.regs;
        r.write(0x30, index);
        if r.read(0x34) < QUEUE as u32 || r.read(0x44) != 0 {
            return None;
        }
        let page = crate::mm::zeroed(frames).ok()?;
        let (avail, used) = (page + 1024, page + 2048);
        r.write(0x38, QUEUE as u32);
        for (offset, address) in [(0x80, page), (0x90, avail), (0xA0, used)] {
            r.write(offset, address as u32);
            r.write(offset + 4, (address >> 32) as u32);
        }
        r.write(0x44, 1);
        Some(Queue {
            regs: r,
            index,
            page,
            free: (0..QUEUE as u16).collect(),
            chains: [const { Vec::new() }; QUEUE],
            seen: 0,
            next: 0,
        })
    }

    /// Tell the device the driver is ready.
    pub fn start(&self) {
        self.regs.write(0x70, 1 | 2 | 8 | 4);
    }

    /// Acknowledge the device's interrupt.
    pub fn acknowledge(&self) {
        self.regs.write(0x64, self.regs.read(0x60));
    }

    pub fn config32(&self, offset: usize) -> u32 {
        self.regs.read(0x100 + offset)
    }

    pub fn config8(&self, offset: usize) -> u8 {
        self.regs.read8(0x100 + offset)
    }

    pub fn set_config8(&self, offset: usize, value: u8) {
        self.regs.write8(0x100 + offset, value);
    }
}

/// One buffer of a request: physical address, length, written by the device.
pub type Part = (u64, u32, bool);

/// Describe a buffer the device reads.
pub fn input_part(data: &[u8]) -> Part {
    (phys(data.as_ptr()), data.len() as u32, false)
}

/// Describe a buffer the device writes.
pub fn output_part(data: &mut [u8]) -> Part {
    (phys(data.as_ptr()), data.len() as u32, true)
}

pub struct Queue {
    regs: Mmio,
    index: u32,
    page: u64,
    free: Vec<u16>,
    /// Descriptors of the chain that starts at each head.
    chains: [Vec<u16>; QUEUE],
    seen: u16,
    next: u16,
}

impl Queue {
    fn at<T>(&self, offset: usize) -> *mut T {
        // SAFETY: every caller stays inside the queue's single page.
        unsafe { virt(self.page).add(offset) as *mut T }
    }

    /// Queue a request and return its head descriptor.
    ///
    /// # Safety
    /// The buffers must stay valid, and untouched if the device writes them,
    /// until `complete` returns this head.
    pub unsafe fn submit(&mut self, parts: &[Part]) -> Option<u16> {
        if parts.is_empty() || self.free.len() < parts.len() {
            return None;
        }
        let ids: Vec<u16> = self.free.drain(self.free.len() - parts.len()..).collect();
        for (i, (address, len, write)) in parts.iter().enumerate() {
            let next = ids.get(i + 1).copied();
            let flags = if *write { WRITE } else { 0 } | if next.is_some() { NEXT } else { 0 };
            let word = *len as u64 | (flags as u64) << 32 | (next.unwrap_or(0) as u64) << 48;
            let slot = self.at::<u64>(ids[i] as usize * 16);
            // SAFETY: descriptor `ids[i] < QUEUE` lies in the first KiB.
            unsafe {
                slot.write_volatile(*address);
                slot.add(1).write_volatile(word);
            }
        }
        let head = ids[0];
        self.chains[head as usize] = ids;
        let entry = self.at::<u16>(1024 + 4 + (self.next as usize % QUEUE) * 2);
        self.next = self.next.wrapping_add(1);
        // SAFETY: the available ring lies in the second KiB.
        unsafe {
            entry.write_volatile(head);
            barrier();
            self.at::<u16>(1024 + 2).write_volatile(self.next);
        }
        barrier();
        self.regs.write(0x50, self.index);
        Some(head)
    }

    /// Take one finished request: its head and the bytes the device wrote.
    pub fn complete(&mut self) -> Option<(u16, u32)> {
        // SAFETY: the used ring lies in the second half of the page.
        let done = unsafe { self.at::<u16>(2048 + 2).read_volatile() };
        if done == self.seen {
            return None;
        }
        barrier();
        let entry = self.at::<u32>(2048 + 4 + (self.seen as usize % QUEUE) * 8);
        // SAFETY: as above.
        let (id, len) = unsafe { (entry.read_volatile(), entry.add(1).read_volatile()) };
        self.seen = self.seen.wrapping_add(1);
        let chain = self.chains.get_mut(id as usize)?;
        if chain.is_empty() {
            return None; // not a request we made
        }
        self.free.append(chain);
        Some((id as u16, len))
    }

    /// Submit and wait. Only for devices whose queue has one user.
    pub fn transact(&mut self, parts: &[Part]) -> Option<u32> {
        // SAFETY: the buffers are borrowed by our caller until we return.
        let head = unsafe { self.submit(parts)? };
        loop {
            match self.complete() {
                Some((id, len)) if id == head => return Some(len),
                _ => core::hint::spin_loop(),
            }
        }
    }
}
