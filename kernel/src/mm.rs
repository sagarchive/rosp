//! Page tables, the kernel heap and access to user memory.

use crate::arch::barrier;
use crate::sysreg;
use alloc::vec::Vec;
use core::arch::asm;
use linked_list_allocator::Heap;
use rosp_abi::{Error, layout};
use rosp_kcore::frames::{Frames, PAGE};

/// Physical memory is mapped at this offset.
const OFFSET: u64 = 0xFFFF_0000_0000_0000;
/// Addresses below this belong to user space.
const USER_END: u64 = 1 << 47;

const VALID: u64 = 1;
const TABLE: u64 = 0b11;
const NORMAL: u64 = 1 << 2 | 3 << 8 | 1 << 10; // write-back, shareable, accessed
const DEVICE: u64 = 1 << 10;
const USER: u64 = 1 << 6;
const READ_ONLY: u64 = 1 << 7;
const NOT_GLOBAL: u64 = 1 << 11;
const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;
/// Software bit: the page belongs to someone else and is not freed with the
/// address space.
const SHARED: u64 = 1 << 55;
const ADDRESS: u64 = 0x0000_FFFF_FFFF_F000;

pub fn virt(physical: u64) -> *mut u8 {
    (physical + OFFSET) as *mut u8
}

/// Physical address of kernel memory.
pub fn phys<T: ?Sized>(at: *const T) -> u64 {
    at as *const u8 as u64 - OFFSET
}

// ---- kernel heap ----

struct Allocator(core::cell::UnsafeCell<Heap>);

// SAFETY: the kernel runs on one core with interrupts masked, so the heap is
// never entered twice.
unsafe impl Sync for Allocator {}

// SAFETY: forwards to `linked_list_allocator`, which upholds the contract.
unsafe impl core::alloc::GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        // SAFETY: exclusive, see `Sync` above.
        let heap = unsafe { &mut *self.0.get() };
        heap.allocate_first_fit(layout)
            .map_or(core::ptr::null_mut(), |p| p.as_ptr())
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: core::alloc::Layout) {
        if let Some(at) = core::ptr::NonNull::new(at) {
            // SAFETY: exclusive, and the caller passes what `alloc` returned.
            unsafe { (*self.0.get()).deallocate(at, layout) }
        }
    }
}

#[global_allocator]
static HEAP: Allocator = Allocator(core::cell::UnsafeCell::new(Heap::empty()));

/// # Safety
/// Call once, before any allocation, with RAM nothing else uses.
pub unsafe fn init_heap(physical: u64, size: usize) {
    // SAFETY: guaranteed by the caller.
    unsafe { (*HEAP.0.get()).init(virt(physical), size) }
}

// ---- page tables ----

fn table(physical: u64) -> &'static mut [u64; 512] {
    // SAFETY: only called on table pages this module allocated. Callers hold
    // one reference at a time, on one core, with interrupts masked.
    unsafe { &mut *(virt(physical) as *mut [u64; 512]) }
}

/// Allocate a zeroed page.
pub fn zeroed(frames: &mut Frames) -> Result<u64, Error> {
    let page = frames.allocate().ok_or(Error::NoMemory)?;
    // SAFETY: the allocator just gave us this page exclusively.
    unsafe { virt(page).write_bytes(0, PAGE as usize) };
    Ok(page)
}

/// Return a page. Failure means the kernel's own bookkeeping is wrong.
pub fn free(frames: &mut Frames, page: u64) {
    assert!(frames.release(page), "bad page release {page:#x}");
}

/// Descriptor slot for `address` at `level` (3 is pages, 2 is 2 MiB blocks),
/// creating tables on the way down.
fn slot(
    root: u64,
    address: u64,
    level: u32,
    frames: &mut Frames,
) -> Result<&'static mut u64, Error> {
    let mut at = root;
    for l in 0..level {
        let entry = &mut table(at)[(address >> (39 - 9 * l)) as usize & 511];
        if *entry & VALID == 0 {
            *entry = zeroed(frames)? | TABLE;
        } else if *entry & TABLE != TABLE {
            return Err(Error::Invalid);
        }
        at = *entry & ADDRESS;
    }
    Ok(&mut table(at)[(address >> (39 - 9 * level)) as usize & 511])
}

unsafe extern "C" {
    static __image_start: u8;
    static __text_end: u8;
    static __rodata_end: u8;
    static __guard: u8;
    static __image_end: u8;
}

/// Replace the boot map: code is read-only, everything else is never
/// executable, and the page below the kernel stack is unmapped.
pub fn map_kernel(frames: &mut Frames, ram: (u64, u64)) -> Result<(), Error> {
    const BLOCK: u64 = 2 << 20;
    let root = zeroed(frames)?;
    // First GiB: devices.
    *slot(root, 0, 1, frames)? = DEVICE | PXN | UXN | VALID;
    let bounds = [
        &raw const __image_start,
        &raw const __text_end,
        &raw const __rodata_end,
        &raw const __guard,
        &raw const __image_end,
    ];
    let [start, text, rodata, guard, end] = bounds.map(phys);
    for block in (ram.0..ram.0 + ram.1).step_by(BLOCK as usize) {
        if block + BLOCK <= start || block >= end {
            *slot(root, block, 2, frames)? = block | NORMAL | PXN | UXN | VALID;
            continue;
        }
        for page in (block..block + BLOCK).step_by(PAGE as usize) {
            let flags = match page {
                p if p == guard => continue,
                p if (start..text).contains(&p) => READ_ONLY | UXN,
                p if (text..rodata).contains(&p) => READ_ONLY | PXN | UXN,
                _ => PXN | UXN,
            };
            *slot(root, page, 3, frames)? = page | NORMAL | flags | TABLE;
        }
    }
    let empty = zeroed(frames)?;
    barrier();
    sysreg!("ttbr0_el1" = empty);
    sysreg!("ttbr1_el1" = root);
    // SAFETY: the new map covers the running code, stack and heap at the same
    // addresses.
    unsafe { asm!("tlbi vmalle1", "dsb sy", "isb", options(nostack)) };
    // Refuse to execute anything writable, whatever the tables say.
    sysreg!("sctlr_el1" = sysreg!("sctlr_el1") | 1 << 19);
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
    Execute,
}

/// A process's address space.
pub struct Space {
    root: u64,
    asid: u16,
    /// End of the demand-zero heap.
    pub heap_end: u64,
}

impl Space {
    pub fn new(frames: &mut Frames, asid: u16) -> Result<Self, Error> {
        Ok(Space {
            root: zeroed(frames)?,
            asid,
            heap_end: layout::HEAP,
        })
    }

    pub fn activate(&self) {
        sysreg!("ttbr0_el1" = self.root | (self.asid as u64) << 48);
    }

    /// Map one page. The space owns it unless `shared`.
    pub fn map(
        &mut self,
        frames: &mut Frames,
        address: u64,
        page: u64,
        access: Access,
        shared: bool,
    ) -> Result<(), Error> {
        if address >= USER_END || !address.is_multiple_of(PAGE) {
            return Err(Error::BadAddress);
        }
        let entry = slot(self.root, address, 3, frames)?;
        if *entry & VALID != 0 {
            return Err(Error::Invalid);
        }
        let flags = match access {
            Access::Read => READ_ONLY | UXN,
            Access::Write => UXN,
            Access::Execute => READ_ONLY,
        };
        let shared = if shared { SHARED } else { 0 };
        *entry = page | NORMAL | USER | NOT_GLOBAL | PXN | flags | shared | TABLE;
        barrier();
        Ok(())
    }

    /// Remove a shared page.
    pub fn unmap(&mut self, frames: &mut Frames, address: u64) {
        if let Ok(entry) = slot(self.root, address, 3, frames) {
            *entry = 0;
            self.flush();
        }
    }

    /// Physical address behind a user address, if user code may access it so.
    fn translate(&self, address: u64, write: bool) -> Option<u64> {
        if address >= USER_END {
            return None;
        }
        let mut at = self.root;
        for l in 0..4 {
            let entry = table(at)[(address >> (39 - 9 * l)) as usize & 511];
            if entry & TABLE != TABLE {
                return None;
            }
            if l == 3 {
                let allowed = entry & USER != 0 && !(write && entry & READ_ONLY != 0);
                return allowed.then_some((entry & ADDRESS) + address % PAGE);
            }
            at = entry & ADDRESS;
        }
        None
    }

    /// Back an untouched heap or stack page. False if the address is neither.
    pub fn demand(&mut self, frames: &mut Frames, address: u64) -> Result<bool, Error> {
        let stack = layout::STACK_TOP - layout::STACK_SIZE..layout::STACK_TOP;
        if !(layout::HEAP..self.heap_end).contains(&address) && !stack.contains(&address)
            || self.translate(address, false).is_some()
        {
            return Ok(false);
        }
        let page = zeroed(frames)?;
        let start = address & !(PAGE - 1);
        if let Err(e) = self.map(frames, start, page, Access::Write, false) {
            free(frames, page);
            return Err(e);
        }
        Ok(true)
    }

    /// Visit the pages behind a user range, one contiguous piece at a time.
    fn pieces(
        &mut self,
        frames: &mut Frames,
        address: u64,
        len: usize,
        write: bool,
        mut visit: impl FnMut(*mut u8, usize, usize),
    ) -> Result<(), Error> {
        let end = address.checked_add(len as u64).ok_or(Error::BadAddress)?;
        let mut at = address;
        while at < end {
            let physical = match self.translate(at, write) {
                Some(p) => p,
                None if self.demand(frames, at)? => {
                    self.translate(at, write).ok_or(Error::BadAddress)?
                }
                None => return Err(Error::BadAddress),
            };
            let n = (PAGE - at % PAGE).min(end - at);
            visit(virt(physical), (at - address) as usize, n as usize);
            at += n;
        }
        Ok(())
    }

    /// Copy from user memory.
    pub fn read(
        &mut self,
        frames: &mut Frames,
        address: u64,
        len: usize,
    ) -> Result<Vec<u8>, Error> {
        let mut out = alloc::vec![0u8; len];
        self.pieces(frames, address, len, false, |at, offset, n| {
            // SAFETY: `at..at + n` is within one mapped user page.
            out[offset..offset + n].copy_from_slice(unsafe { core::slice::from_raw_parts(at, n) });
        })?;
        Ok(out)
    }

    /// Copy to user memory.
    pub fn write(&mut self, frames: &mut Frames, address: u64, data: &[u8]) -> Result<(), Error> {
        self.pieces(frames, address, data.len(), true, |at, offset, n| {
            // SAFETY: `at..at + n` is within one user page, which never
            // overlaps kernel memory such as `data`.
            unsafe { at.copy_from_nonoverlapping(data[offset..].as_ptr(), n) };
        })
    }

    fn flush(&self) {
        // SAFETY: invalidating translations is always sound.
        unsafe {
            asm!("dsb sy", "tlbi aside1, {}", "dsb sy", "isb",
                in(reg) (self.asid as u64) << 48, options(nostack));
        }
    }

    /// Free every owned page and all tables.
    pub fn destroy(self, frames: &mut Frames) {
        fn walk(at: u64, level: u32, frames: &mut Frames) {
            for entry in *table(at) {
                if entry & VALID == 0 {
                    continue;
                }
                if level < 3 {
                    walk(entry & ADDRESS, level + 1, frames);
                } else if entry & SHARED == 0 {
                    free(frames, entry & ADDRESS);
                }
            }
            free(frames, at);
        }
        self.flush();
        walk(self.root, 0, frames);
    }
}

/// Push a freshly written code page out of the data cache, so that instruction
/// fetch can see it. Finish with [`sync_code`].
pub fn clean_page(page: u64) {
    // CTR_EL0.DminLine: log2 of the line size in words.
    let line = 4usize << (sysreg!("ctr_el0") >> 16 & 15);
    for offset in (0..PAGE as usize).step_by(line) {
        // SAFETY: cleaning a line of mapped memory does not change its contents.
        unsafe { asm!("dc cvau, {}", in(reg) virt(page).add(offset), options(nostack)) };
    }
}

/// Drop stale instructions after [`clean_page`].
pub fn sync_code() {
    // SAFETY: instruction cache maintenance has no other effect.
    unsafe { asm!("dsb ish", "ic iallu", "dsb ish", "isb", options(nostack)) };
}
