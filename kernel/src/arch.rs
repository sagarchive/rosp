//! AArch64 registers, the GICv2, the timer and the console.

use crate::mm::virt;
use core::arch::{asm, global_asm};
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU64, Ordering};

global_asm!(include_str!("boot.s"));

/// Registers saved on entry from user space. Layout is shared with `boot.s`.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
pub struct Frame {
    pub x: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    pub pstate: u64,
    pub tls: u64,
    _pad: u64,
}

const _: () = assert!(size_of::<Frame>() == 288);

impl Frame {
    /// State for a new user process. PSTATE 0 is EL0 with interrupts enabled.
    pub fn new(pc: u64, sp: u64, arg: u64) -> Self {
        let mut x = [0; 31];
        x[0] = arg;
        Frame {
            x,
            sp,
            pc,
            pstate: 0,
            tls: 0,
            _pad: 0,
        }
    }
}

#[macro_export]
macro_rules! sysreg {
    ($name:literal) => {{
        let value: u64;
        // SAFETY: reading a system register has no memory effects.
        unsafe { core::arch::asm!(concat!("mrs {}, ", $name), out(reg) value, options(nomem, nostack)) };
        value
    }};
    ($name:literal = $value:expr) => {{
        let value: u64 = $value;
        // SAFETY: the caller names the register; writes are ordered by `isb`.
        unsafe { core::arch::asm!(concat!("msr ", $name, ", {}"), "isb", in(reg) value, options(nostack)) }
    }};
}

/// A block of device registers.
#[derive(Clone, Copy)]
pub struct Mmio(usize);

impl Mmio {
    /// # Safety
    /// `physical` must be the base of a device's registers, and offsets used
    /// with this value must stay inside them.
    pub unsafe fn new(physical: u64) -> Self {
        Mmio(virt(physical) as usize)
    }

    pub fn read(self, offset: usize) -> u32 {
        // SAFETY: `new` guarantees this is a device register.
        unsafe { ((self.0 + offset) as *const u32).read_volatile() }
    }

    pub fn write(self, offset: usize, value: u32) {
        // SAFETY: as for `read`.
        unsafe { ((self.0 + offset) as *mut u32).write_volatile(value) }
    }

    pub fn read8(self, offset: usize) -> u8 {
        // SAFETY: as for `read`; configuration fields allow byte access.
        unsafe { ((self.0 + offset) as *const u8).read_volatile() }
    }

    pub fn write8(self, offset: usize, value: u8) {
        // SAFETY: as for `read8`.
        unsafe { ((self.0 + offset) as *mut u8).write_volatile(value) }
    }
}

/// Order normal memory accesses before and after a device access.
pub fn barrier() {
    // SAFETY: a barrier only constrains ordering.
    unsafe { asm!("dsb sy", options(nostack)) }
}

/// Physical address of the console, 0 until known.
static UART: AtomicU64 = AtomicU64::new(0);

pub fn set_console(physical: u64) {
    UART.store(physical, Ordering::Relaxed);
}

pub struct Console;

impl Console {
    pub fn bytes(&mut self, bytes: &[u8]) {
        let base = UART.load(Ordering::Relaxed);
        if base == 0 {
            return;
        }
        // SAFETY: `set_console` was given the PL011 from the device tree.
        let uart = unsafe { Mmio::new(base) };
        for b in bytes {
            while uart.read(0x18) & 1 << 5 != 0 {} // transmit FIFO full
            uart.write(0, *b as u32);
        }
    }
}

impl Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.bytes(s.as_bytes());
        Ok(())
    }
}

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let _ = writeln!($crate::arch::Console, "[kernel] {}", format_args!($($arg)*));
    }};
}

/// GICv2 distributor and CPU interface.
pub struct Gic {
    distributor: Mmio,
    cpu: Mmio,
}

impl Gic {
    pub fn new(distributor: Mmio, cpu: Mmio) -> Self {
        distributor.write(0, 1);
        cpu.write(0x4, 0xFF); // accept every priority
        cpu.write(0, 1);
        Gic { distributor, cpu }
    }

    pub fn enable(&self, interrupt: u32) {
        let i = interrupt as usize;
        let d = self.distributor;
        let shift = 8 * (i % 4);
        let priority = d.read(0x400 + i / 4 * 4) & !(0xFF << shift);
        d.write(0x400 + i / 4 * 4, priority | 0x80 << shift);
        if i >= 32 {
            let target = d.read(0x800 + i / 4 * 4) & !(0xFF << shift);
            d.write(0x800 + i / 4 * 4, target | 1 << shift);
        }
        d.write(0x100 + i / 32 * 4, 1 << (i % 32));
    }

    /// Take the highest-priority pending interrupt.
    pub fn claim(&self) -> Option<u32> {
        let id = self.cpu.read(0xC) & 0x3FF;
        (id < 1020).then_some(id)
    }

    pub fn complete(&self, interrupt: u32) {
        self.cpu.write(0x10, interrupt);
    }
}

/// Virtual timer interrupt, a private peripheral interrupt on every GIC.
pub const TIMER_IRQ: u32 = 27;

pub fn millis() -> u64 {
    let frequency = sysreg!("cntfrq_el0").max(1);
    (sysreg!("cntvct_el0") as u128 * 1000 / frequency as u128) as u64
}

/// Interrupt again in `ms` milliseconds.
pub fn arm_timer(ms: u64) {
    sysreg!("cntv_tval_el0" = sysreg!("cntfrq_el0") * ms / 1000);
    sysreg!("cntv_ctl_el0" = 1u64);
}

/// Sleep until an interrupt is pending. They stay masked: the caller claims
/// them from the GIC.
pub fn wait() {
    // SAFETY: `wfi` only pauses the core.
    unsafe { asm!("dsb sy", "wfi", options(nostack)) }
}

/// Power the machine off through PSCI.
pub fn power_off() -> ! {
    // SAFETY: SYSTEM_OFF takes no arguments and does not return.
    unsafe { asm!("hvc #0", in("x0") 0x8400_0008u64, options(nostack)) };
    loop {
        wait();
    }
}
