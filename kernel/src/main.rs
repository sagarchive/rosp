//! ROSP kernel for AArch64, developed against the QEMU `virt` machine.

#![no_std]
#![no_main]

extern crate alloc;

mod arch;
mod mm;
mod net;
mod process;
mod virtio;

use arch::{Frame, Gic, Mmio, TIMER_IRQ};
use core::cell::UnsafeCell;
use mm::virt;
use net::Network;
use process::Kernel;
use rosp_abi::SYSTEM_UID;
use rosp_apk_format::zip::Zip;
use rosp_kcore::fdt::Tree;
use rosp_kcore::frames::{Frames, PAGE};
use rosp_kcore::log::{Disk, SECTOR, Store};
use virtio::{Kind, Transport, block::Block, gpu::Gpu, input::Input, net::Net, rng::Rng};

/// SHA-256 of the only system image this kernel will run, after a marker.
/// `mkimage` fills it in, so a new image does not need a new kernel build.
/// All zero means the kernel was never sealed.
#[used]
static IMAGE_SHA256: [u8; 48] = {
    let (mut seal, marker) = ([0; 48], b"ROSP-SEAL-SHA256");
    let mut i = 0;
    while i < marker.len() {
        seal[i] = marker[i];
        i += 1;
    }
    seal
};
/// QEMU places the device tree at the start of RAM for ELF kernels.
const DEVICE_TREE: u64 = 0x4000_0000;
const HEAP_SIZE: u64 = 48 << 20;

struct Global(UnsafeCell<Option<Kernel>>);

// SAFETY: one core, and the kernel runs with interrupts masked.
unsafe impl Sync for Global {}

static KERNEL: Global = Global(UnsafeCell::new(None));

fn kernel() -> &'static mut Kernel {
    // SAFETY: called once per entry into the kernel, which is not reentrant.
    match unsafe { &mut *KERNEL.0.get() } {
        Some(kernel) => kernel,
        None => panic!("kernel is not initialised"),
    }
}

unsafe extern "C" {
    static __image_end: u8;
}

#[unsafe(no_mangle)]
extern "C" fn kernel_main() {
    // Until the tree is read, assume the console every `virt` machine has.
    arch::set_console(0x0900_0000);
    log!("ROSP kernel {} starting", env!("CARGO_PKG_VERSION"));

    let heap = mm::phys(&raw const __image_end).next_multiple_of(PAGE);
    // SAFETY: RAM right after the kernel image, which nothing uses yet.
    unsafe { mm::init_heap(heap, HEAP_SIZE as usize) };

    // SAFETY: the boot map covers RAM; the parser checks every offset.
    let tree = unsafe { core::slice::from_raw_parts(virt(DEVICE_TREE), 2 << 20) };
    let tree = Tree::parse(tree).expect("device tree");
    let ram = *tree.memory.first().expect("memory in device tree");
    let mut frames = Frames::new(ram.0, ram.1);
    for page in (heap + HEAP_SIZE..ram.0 + ram.1).step_by(PAGE as usize) {
        assert!(frames.release(page));
    }
    mm::map_kernel(&mut frames, ram).expect("kernel map");

    let registers = |compatible: &str, index: usize| {
        let device = tree.find(compatible).next()?;
        // SAFETY: a register range the firmware described.
        Some(unsafe { Mmio::new(device.reg.get(index)?.0) })
    };
    if let Some(uart) = tree.find("arm,pl011").next() {
        arch::set_console(uart.reg[0].0);
    }
    let gic = Gic::new(
        registers("arm,cortex-a15-gic", 0).expect("GIC distributor"),
        registers("arm,cortex-a15-gic", 1).expect("GIC CPU interface"),
    );
    gic.enable(TIMER_IRQ);

    let (mut rng, mut gpu, mut input, mut nic) = (None, None, None, None);
    let (mut system, mut data) = (None, None);
    for device in tree.find("virtio,mmio") {
        // SAFETY: as above.
        let regs = unsafe { Mmio::new(device.reg[0].0) };
        let Some(transport) = Transport::probe(regs) else {
            continue;
        };
        let kind = transport.kind;
        let mut listen = false;
        match kind {
            Kind::Rng => rng = Rng::new(transport, &mut frames),
            Kind::Gpu => gpu = Gpu::new(transport, &mut frames),
            Kind::Input => {
                if let Some(device) = Input::new(transport, &mut frames) {
                    input = Some(device);
                    listen = true;
                }
            }
            Kind::Net => {
                nic = Net::new(transport, &mut frames);
                listen = nic.is_some();
            }
            Kind::Block => {
                if let Some(block) = Block::new(transport, &mut frames) {
                    match block.serial.as_str() {
                        "rosp-system" => system = Some(block),
                        "rosp-data" => data = Some(block),
                        other => log!("ignoring disk {other:?}"),
                    }
                }
            }
        }
        if let (true, Some(irq)) = (listen, device.interrupt) {
            gic.enable(irq);
        }
        log!("device {kind:?} at {:#x}", device.reg[0].0);
    }

    let mut system = system.expect("system disk");
    let image = load_image(&mut system);
    let mut kernel = Kernel::new(frames, gic, image);
    let mut seed = [0; 8];
    if !rng.as_mut().is_some_and(|r| r.fill(&mut seed)) {
        log!("no entropy source: TCP ports and sequence numbers are predictable");
    }
    kernel.net = nic.map(|nic| Network::new(nic, u64::from_le_bytes(seed)));
    kernel.data = data.map(|mut disk| {
        let store = Store::open(&mut disk);
        (disk, store)
    });
    (kernel.rng, kernel.gpu, kernel.input) = (rng, gpu, input);
    kernel
        .spawn("bin/system", SYSTEM_UID, b"")
        .expect("system server");
    // SAFETY: still single-threaded, before the first process runs.
    unsafe { *KERNEL.0.get() = Some(kernel) };
}

/// Read the system image and check it against the hash built into the kernel.
fn load_image(disk: &mut Block) -> Zip<'static> {
    let mut head = alloc::vec![0; SECTOR];
    assert!(disk.read(0, &mut head), "cannot read the system disk");
    assert!(&head[..8] == b"ROSPIMG1", "not a ROSP system image");
    let size = u64::from_le_bytes(head[8..16].try_into().unwrap_or_default());
    assert!(size <= (disk.sectors() - 1) * SECTOR as u64, "image size");
    let mut image = alloc::vec![0; (size as usize).next_multiple_of(SECTOR)];
    assert!(disk.read(1, &mut image), "cannot read the system image");
    image.truncate(size as usize);
    // SAFETY: a plain read; volatile because the linker's output was edited.
    let seal = unsafe { (&raw const IMAGE_SHA256).read_volatile() };
    if seal[16..] == [0; 32] {
        log!("system image NOT verified: this kernel is not sealed");
    } else {
        let hash = rosp_apk_format::sign::sha256(&image);
        assert!(hash == seal[16..], "system image was modified");
        log!("system image verified, {size} bytes");
    }
    Zip::parse(image.leak()).expect("system image contents")
}

#[unsafe(no_mangle)]
extern "C" fn kernel_start(frame: &mut Frame) {
    kernel().start(frame);
}

/// Every exception. `kind` is the vector: 8 and 9 are from user space.
#[unsafe(no_mangle)]
extern "C" fn trap(frame: &mut Frame, kind: u64) {
    let syndrome = sysreg!("esr_el1");
    let (class, address) = (syndrome >> 26 & 0x3F, sysreg!("far_el1"));
    match (kind, class) {
        (9, _) => kernel().interrupt(frame),
        (8, 0x15) => kernel().system_call(frame),
        (8, _) => kernel().fault(frame, class, address, syndrome & 0x1FF_FFFF),
        _ => panic!(
            "kernel exception {kind}: syndrome {syndrome:#x} address {address:#x} pc {:#x}",
            frame.pc
        ),
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    log!("PANIC: {info}");
    arch::power_off()
}
