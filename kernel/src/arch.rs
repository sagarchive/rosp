//! AArch64 registers, the interrupt controller, the timer, the console and
//! turning the machine off.

use crate::mm::virt;
use crate::phone;
use core::arch::{asm, global_asm};
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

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

    /// The registers starting `offset` bytes further.
    fn at(self, offset: usize) -> Self {
        Mmio(self.0 + offset)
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

/// Physical address of a PL011 serial port, 0 if there is none.
static UART: AtomicU64 = AtomicU64::new(0);

pub fn set_console(physical: u64) {
    UART.store(physical, Ordering::Relaxed);
}

pub struct Console;

impl Console {
    pub fn bytes(&mut self, bytes: &[u8]) {
        crate::logbook::record(bytes);
        crate::screen::print(bytes);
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

/// Interrupt controller: every AArch64 phone has a GICv2 or a GICv3.
pub struct Gic {
    distributor: Mmio,
    /// Registers of this core: the CPU interface of a GICv2, or `None` for a
    /// GICv3, which uses system registers.
    cpu: Option<Mmio>,
    /// GICv3: where this core's own interrupts are configured.
    private: Mmio,
}

// Named by number: assemblers know the names only with GICv3 enabled.
macro_rules! icc {
    (PMR) => {
        "S3_0_C4_C6_0"
    };
    (IAR1) => {
        "S3_0_C12_C12_0"
    };
    (EOIR1) => {
        "S3_0_C12_C12_1"
    };
    (CTLR) => {
        "S3_0_C12_C12_4"
    };
    (SRE) => {
        "S3_0_C12_C12_5"
    };
    (IGRPEN1) => {
        "S3_0_C12_C12_7"
    };
}

macro_rules! icc_read {
    ($name:ident) => {{
        let value: u64;
        // SAFETY: only used once a GICv3 was found. Reading IAR1 takes the
        // interrupt, which the caller asked for.
        unsafe { asm!(concat!("mrs {}, ", icc!($name)), out(reg) value, options(nostack)) };
        value
    }};
}

macro_rules! icc_write {
    ($name:ident, $value:expr) => {{
        let value: u64 = $value;
        // SAFETY: only used once a GICv3 was found.
        unsafe { asm!(concat!("msr ", icc!($name), ", {}"), "isb", in(reg) value, options(nostack)) }
    }};
}

impl Gic {
    /// GICv2, with everything the bootloader left enabled turned off.
    pub fn v2(distributor: Mmio, cpu: Mmio) -> Self {
        let gic = Gic {
            distributor,
            cpu: Some(cpu),
            private: distributor,
        };
        gic.quiet(0);
        distributor.write(0, 1);
        cpu.write(0x4, 0xFF); // accept every priority
        cpu.write(0, 1);
        gic
    }

    /// GICv3. `redistributors` is `size` bytes long, one part for each core.
    pub fn v3(distributor: Mmio, redistributors: Mmio, size: u64) -> Option<Self> {
        let id = sysreg!("mpidr_el1");
        let affinity = (id >> 32 & 0xFF) << 24 | id & 0xFF_FFFF;
        let own = (0..size as usize)
            .step_by(0x2_0000)
            .map(|at| redistributors.at(at))
            .find(|r| r.read(0xC) as u64 == affinity)?;
        own.write(0x14, own.read(0x14) & !2); // wake up
        while own.read(0x14) & 4 != 0 {}
        let private = own.at(0x1_0000);
        let gic = Gic {
            distributor,
            cpu: None,
            private,
        };
        gic.quiet(1);
        private.write(0x180, u32::MAX);
        private.write(0x280, u32::MAX);
        private.write(0x80, u32::MAX); // group 1, the one the kernel takes
        // Affinity routing, then group 1.
        distributor.write(0, 0x10);
        distributor.write(0, 0x12);
        icc_write!(SRE, icc_read!(SRE) | 1);
        icc_write!(PMR, 0xFF);
        icc_write!(CTLR, 0);
        icc_write!(IGRPEN1, 1);
        Some(gic)
    }

    /// Disable every interrupt from register `first` on, and forget pending
    /// ones.
    fn quiet(&self, first: usize) {
        self.distributor.write(0, 0);
        let count = (self.distributor.read(4) as usize & 31) + 1;
        for i in first..count {
            self.distributor.write(0x180 + i * 4, u32::MAX);
            self.distributor.write(0x280 + i * 4, u32::MAX);
        }
    }

    pub fn enable(&self, interrupt: u32) {
        let i = interrupt as usize;
        let d = if i < 32 {
            self.private
        } else {
            self.distributor
        };
        let set = |at: usize, value: u32| {
            let (at, shift) = (at + i / 4 * 4, 8 * (i % 4));
            d.write(at, d.read(at) & !(0xFF << shift) | value << shift);
        };
        set(0x400, 0x80); // priority
        if i >= 32 {
            if self.cpu.is_some() {
                set(0x800, 1); // to the first core
            } else {
                let group = 0x80 + i / 32 * 4;
                d.write(group, d.read(group) | 1 << (i % 32));
                let id = sysreg!("mpidr_el1");
                d.write(0x6000 + i * 8, id as u32 & 0xFF_FFFF);
                d.write(0x6004 + i * 8, (id >> 32) as u32 & 0xFF);
            }
        }
        d.write(0x100 + i / 32 * 4, 1 << (i % 32));
    }

    /// Take the highest-priority pending interrupt.
    pub fn claim(&self) -> Option<u32> {
        let id = match self.cpu {
            Some(cpu) => cpu.read(0xC) & 0x3FF,
            None => {
                let id = icc_read!(IAR1) as u32 & 0xFF_FFFF;
                barrier();
                id
            }
        };
        (id < 1020).then_some(id)
    }

    pub fn complete(&self, interrupt: u32) {
        match self.cpu {
            Some(cpu) => cpu.write(0x10, interrupt),
            None => icc_write!(EOIR1, interrupt as u64),
        }
    }
}

/// Virtual timer interrupt and frequency, set once from the device tree.
static TIMER_IRQ: AtomicU32 = AtomicU32::new(0);
static FREQUENCY: AtomicU64 = AtomicU64::new(1);
/// What the counter showed when the kernel started. Firmware may leave it at
/// any value, also one that is about to wrap around.
static START: AtomicU64 = AtomicU64::new(0);

/// Time counts from here.
pub fn start_clock() {
    START.store(sysreg!("cntvct_el0"), Ordering::Relaxed);
}

/// Time since the start, in units of `1 / per_second`.
fn elapsed(per_second: u128) -> u64 {
    let ticks = sysreg!("cntvct_el0").wrapping_sub(START.load(Ordering::Relaxed));
    let frequency = FREQUENCY.load(Ordering::Relaxed);
    (ticks as u128 * per_second / frequency as u128) as u64
}

/// `fallback` is the frequency for firmware that did not set the register.
pub fn set_timer(interrupt: u32, fallback: Option<u32>) {
    TIMER_IRQ.store(interrupt, Ordering::Relaxed);
    let frequency = match (sysreg!("cntfrq_el0") & 0xFFFF_FFFF, fallback) {
        (0, Some(f)) => f as u64,
        (f, _) => f,
    };
    FREQUENCY.store(frequency.max(1), Ordering::Relaxed);
}

pub fn timer_interrupt() -> u32 {
    TIMER_IRQ.load(Ordering::Relaxed)
}

/// Microseconds since some moment before the kernel started.
pub fn micros() -> u64 {
    elapsed(1_000_000)
}

pub fn millis() -> u64 {
    elapsed(1000)
}

/// Interrupt again in `ms` milliseconds.
pub fn arm_timer(ms: u64) {
    sysreg!("cntv_tval_el0" = FREQUENCY.load(Ordering::Relaxed) * ms / 1000);
    sysreg!("cntv_ctl_el0" = 1u64);
}

/// Finish every access to memory and devices before any later one.
pub fn fence() {
    // SAFETY: a barrier only waits.
    unsafe { asm!("dsb sy", options(nostack)) }
}

/// Sleep until an interrupt is pending. They stay masked: the caller claims
/// them from the GIC.
pub fn wait() {
    // SAFETY: `wfi` only pauses the core.
    unsafe { asm!("dsb sy", "wfi", options(nostack)) }
}

/// How to turn the machine off.
#[derive(Clone, Copy)]
pub enum Power {
    /// PSCI firmware, called with `hvc` or `smc`.
    Hvc,
    Smc,
    /// Qualcomm: the power chip acts when this line is let go. The registers
    /// that reach the power chip say how it acts.
    Hold(Mmio, Option<[Mmio; 3]>),
}

struct PowerCell(core::cell::UnsafeCell<Power>);

// SAFETY: one core, and written once before anything can turn it off.
unsafe impl Sync for PowerCell {}

static POWER: PowerCell = PowerCell(core::cell::UnsafeCell::new(Power::Hvc));

pub fn set_power(power: Power) {
    // SAFETY: see `Sync`; nothing holds a reference to the cell.
    unsafe { *POWER.0.get() = power };
}

const SYSTEM_OFF: u64 = 0x8400_0008;
const SYSTEM_RESET: u64 = 0x8400_0009;

pub fn power_off() -> ! {
    firmware(SYSTEM_OFF)
}

pub fn restart() -> ! {
    firmware(SYSTEM_RESET)
}

/// Ask for one of the two PSCI functions that do not return.
fn firmware(function: u64) -> ! {
    // SAFETY: no reference to the cell is ever held.
    match unsafe { *POWER.0.get() } {
        // SAFETY: these functions take no arguments. If firmware does not know
        // them, it returns an error in x0, and may change x1 to x17.
        Power::Hvc => unsafe {
            asm!("hvc #0", inout("x0") function => _, clobber_abi("C"), options(nostack));
        },
        // SAFETY: as above.
        Power::Smc => unsafe {
            asm!("smc #0", inout("x0") function => _, clobber_abi("C"), options(nostack));
        },
        Power::Hold(line, chip) => {
            phone::prepare_release(chip, function == SYSTEM_RESET);
            line.write(0, 0);
        }
    }
    loop {
        wait();
    }
}
