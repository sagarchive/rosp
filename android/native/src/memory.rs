//! Heap: one large reservation, committed by the kernel as it is touched.

use core::alloc::{GlobalAlloc, Layout};
use core::arch::asm;
use core::ptr::{NonNull, null_mut};
use core::sync::atomic::{AtomicBool, Ordering};
use linked_list_allocator::Heap;

/// Address space only; unused pages cost nothing.
const SIZE: usize = 512 << 20;

#[cfg(target_arch = "aarch64")]
fn map(size: usize) -> isize {
    let result: isize;
    // SAFETY: mmap of new private anonymous memory (flags 0x4022 with
    // MAP_NORESERVE) affects nothing that exists.
    unsafe {
        asm!("svc #0", in("x8") 222, inlateout("x0") 0usize => result, in("x1") size,
            in("x2") 3, in("x3") 0x4022, in("x4") -1isize, in("x5") 0, options(nostack));
    }
    result
}

#[cfg(target_arch = "x86_64")]
fn map(size: usize) -> isize {
    let result: isize;
    // SAFETY: as above.
    unsafe {
        asm!("syscall", inlateout("rax") 9isize => result, in("rdi") 0, in("rsi") size,
            in("rdx") 3, in("r10") 0x4022, in("r8") -1isize, in("r9") 0,
            out("rcx") _, out("r11") _, options(nostack));
    }
    result
}

/// End the process with an illegal instruction.
pub fn abort() -> ! {
    // SAFETY: does not return.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        asm!("brk #1", options(noreturn));
        #[cfg(target_arch = "x86_64")]
        asm!("ud2", options(noreturn));
    }
}

struct Allocator {
    busy: AtomicBool,
    heap: core::cell::UnsafeCell<Heap>,
}

// SAFETY: `lock` admits one thread at a time.
unsafe impl Sync for Allocator {}

impl Allocator {
    fn lock<R>(&self, f: impl FnOnce(&mut Heap) -> R) -> R {
        while self.busy.swap(true, Ordering::Acquire) {
            core::hint::spin_loop();
        }
        // SAFETY: `busy` was clear, so nobody else holds a reference.
        let result = f(unsafe { &mut *self.heap.get() });
        self.busy.store(false, Ordering::Release);
        result
    }
}

// SAFETY: forwards to `linked_list_allocator`, which upholds the contract.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.lock(|heap| {
            if heap.size() == 0 {
                let start = map(SIZE);
                // Errors are small negative numbers.
                if (-4095..=0).contains(&start) {
                    return null_mut();
                }
                // SAFETY: fresh memory that only this heap knows about.
                unsafe { heap.init(start as *mut u8, SIZE) };
            }
            heap.allocate_first_fit(layout)
                .map_or(null_mut(), NonNull::as_ptr)
        })
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        if let Some(at) = NonNull::new(at) {
            // SAFETY: the caller passes what `alloc` returned.
            self.lock(|heap| unsafe { heap.deallocate(at, layout) });
        }
    }
}

#[global_allocator]
static HEAP: Allocator = Allocator {
    busy: AtomicBool::new(false),
    heap: core::cell::UnsafeCell::new(Heap::empty()),
};
