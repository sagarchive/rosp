//! ROSP kernel for AArch64.
//!
//! It knows no particular machine: everything it uses is found in the device
//! tree the bootloader passes, on QEMU as on a phone.

#![no_std]
#![no_main]

extern crate alloc;

mod arch;
mod logbook;
mod mm;
mod net;
mod phone;
mod process;
mod random;
mod screen;
mod virtio;

use alloc::{boxed::Box, string::String};
use arch::{Frame, Gic, Mmio, Power};
use core::cell::UnsafeCell;
use mm::virt;
use net::Network;
use phone::Phone;
use process::Kernel;
use random::Random;
use rosp_abi::SYSTEM_UID;
use rosp_apk_format::zip::Zip;
use rosp_drivers::mediatek;
use rosp_kcore::fdt::{Framebuffer, Tree};
use rosp_kcore::frames::{Frames, PAGE};
use rosp_kcore::log::{Disk, RamDisk, SECTOR, Store};
use rosp_kcore::ram;
use screen::{Canvas, Display, Screen};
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

/// Copy the device tree to the heap. The boot map has it as device memory,
/// which only takes aligned accesses.
fn device_tree(at: u64) -> alloc::vec::Vec<u8> {
    let word = |i: usize| {
        // SAFETY: the boot map covers it, and the boot protocol says x0 is the
        // address of a tree. The first word is checked before any other.
        unsafe { virt(at).cast::<u32>().add(i).read_volatile() }
    };
    assert!(at != 0 && at.is_multiple_of(4), "no device tree");
    mm::flush(at, 8); // the bootloader may have left it in the cache only
    assert!(u32::from_be(word(0)) == 0xd00d_feed, "no device tree");
    let size = (u32::from_be(word(1)) as usize).min(2 << 20);
    // Bootloaders do not round the size to whole words.
    mm::flush(at, size as u64);
    let mut tree: alloc::vec::Vec<u8> = (0..size.div_ceil(4))
        .flat_map(|i| word(i).to_ne_bytes())
        .collect();
    tree.truncate(size);
    tree
}

fn interrupt_controller(tree: &Tree) -> Option<Gic> {
    for v2 in ["arm,cortex-a15-gic", "arm,gic-400", "qcom,msm-qgic2"] {
        if let Some([distributor, cpu, ..]) = tree.find(v2).next().map(|d| &d.reg[..]) {
            // SAFETY: registers the device tree described.
            return Some(unsafe { Gic::v2(Mmio::new(distributor.0), Mmio::new(cpu.0)) });
        }
    }
    let v3 = tree.find("arm,gic-v3").next()?;
    let [distributor, cores, ..] = v3.reg[..] else {
        return None;
    };
    // SAFETY: as above.
    unsafe { Gic::v3(Mmio::new(distributor.0), Mmio::new(cores.0), cores.1) }
}

/// MediaTek bootloaders give the address of their picture, and nothing else.
/// The rest is in the registers of the part that is showing it.
fn mediatek_screen(tree: &Tree) -> Option<Framebuffer> {
    let promised = tree.mediatek_screen?;
    let overlay = tree.find("mediatek,disp_ovl0").next()?.reg.first()?;
    // SAFETY: registers the device tree described, in a part of the chip that
    // is powered, because the bootloader's picture is on the screen.
    let layer = mediatek::shown_layer(&unsafe { Mmio::new(overlay.0) })?;
    // The bootloader may use any part of its memory, which starts there.
    let near = (promised..promised + (64 << 20)).contains(&(layer.address as u64));
    near.then(|| Framebuffer {
        address: layer.address as u64,
        width: layer.width,
        height: layer.height,
        stride: layer.stride,
        format: String::from(match layer.pixel {
            2 => "r5g6b5",
            3 => "r8g8b8",
            _ => "x8r8g8b8",
        }),
    })
}

fn power(tree: &Tree) -> Option<Power> {
    if let Some(line) = tree.find("qcom,pshold").next().and_then(|d| d.reg.first()) {
        // SAFETY: a register the device tree described.
        return Some(Power::Hold(
            unsafe { Mmio::new(line.0) },
            phone::power_chip(tree),
        ));
    }
    let psci = ["arm,psci-1.0", "arm,psci-0.2"]
        .into_iter()
        .find_map(|c| tree.find(c).next())?;
    Some(match psci.method.as_deref() {
        Some("smc") => Power::Smc,
        _ => Power::Hvc,
    })
}

/// `tree` and `loaded` are the physical addresses of the device tree and of
/// this kernel.
#[unsafe(no_mangle)]
extern "C" fn kernel_main(tree: u64, loaded: u64) {
    // SAFETY: first thing the kernel does.
    unsafe { mm::start(loaded) };
    arch::start_clock();
    let blob = device_tree(tree);
    let tree = Tree::parse(&blob).expect("device tree");
    if let Some(uart) = tree.find("arm,pl011").next() {
        arch::set_console(uart.reg[0].0);
    }
    let description = tree.framebuffer.clone().or_else(|| mediatek_screen(&tree));
    let description = description.as_ref();
    // SAFETY: the bootloader says it is showing this memory.
    let screen = description.and_then(|d| unsafe { Screen::new(d) });
    if let Some(screen) = screen {
        // Nothing of the bootloader's picture may land on ours later.
        let (at, size) = screen.memory();
        mm::flush(at, size);
        screen::start(screen);
    }
    log!("ROSP kernel {} starting", env!("CARGO_PKG_VERSION"));
    log!("{}, kernel at {loaded:#x}", tree.model);
    if let (Some(d), None) = (description, screen) {
        log!("cannot use the screen: {d:?}");
    }
    if let Some(power) = power(&tree) {
        arch::set_power(power);
    }
    for dog in tree.find("mediatek,toprgu").filter_map(|d| d.reg.first()) {
        // SAFETY: as below.
        mediatek::stop_watchdog(&unsafe { Mmio::new(dog.0) });
    }
    for dog in tree.find("qcom,kpss-wdt").filter_map(|d| d.reg.first()) {
        // SAFETY: registers the device tree described. The bootloader may have
        // left the watchdog counting down to a reset.
        unsafe { Mmio::new(dog.0).write(8, 0) };
    }

    let mut kept = tree.reserved.clone();
    kept.push(mm::image());
    kept.extend(tree.initrd);
    kept.extend(screen.map(|s| s.memory()));
    let mut ram = ram::usable(&tree.memory, &kept);
    // The kernel's own heap: the end of the largest piece.
    let largest = ram.iter_mut().max_by_key(|r| r.1).expect("RAM");
    assert!(largest.1 >= 2 * HEAP_SIZE, "too little RAM");
    largest.1 -= HEAP_SIZE;
    let heap = largest.0 + largest.1;

    let start = ram[0].0;
    let end = ram.iter().map(|r| r.0 + r.1).max().unwrap_or(start);
    let mut frames = Frames::new(start, end - start);
    for (at, size) in &ram {
        for page in (*at..at + size).step_by(PAGE as usize) {
            assert!(frames.release(page));
        }
    }
    log!("{} MiB of RAM free", frames.free_pages() >> 8);
    ram.push((heap, HEAP_SIZE));
    let layout = mm::Layout {
        ram: &ram,
        devices: tree.memory.iter().map(|m| m.0).min().unwrap_or(0),
        initrd: tree.initrd,
        screen: screen.map(|s| s.memory()),
        shared: phone::shared_memory(&tree),
    };
    mm::map_kernel(&mut frames, &layout).expect("kernel map");
    // SAFETY: mapped just now, and kept out of `frames`.
    unsafe { mm::init_heap(heap, HEAP_SIZE) };

    let gic = interrupt_controller(&tree).expect("interrupt controller");
    let timer = tree.find("arm,armv8-timer").next().expect("timer");
    // Secure, physical, virtual and hypervisor timer, in this order.
    let interrupt = tree.interrupt(timer, 2).expect("virtual timer");
    arch::set_timer(interrupt, timer.clock_frequency);
    gic.enable(interrupt);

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
            Kind::Rng => {
                rng = Rng::new(transport, &mut frames).map(|r| Random::Device(Box::new(r)))
            }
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
        if let (true, Some(irq)) = (listen, tree.interrupt(device, 0)) {
            gic.enable(irq);
        }
        log!("device {kind:?} at {:#x}", device.reg[0].0);
    }

    let image = match (tree.initrd, system) {
        // SAFETY: mapped read-only above, and never unmapped.
        (Some((at, size)), _) => unsafe {
            core::slice::from_raw_parts(virt(at).cast_const(), size as usize)
        },
        (None, Some(mut disk)) => read_image(&mut disk).leak(),
        (None, None) => panic!("no system image"),
    };
    let mut kernel = Kernel::new(frames, gic, open_image(image));
    let mut rng = rng.or_else(|| Random::seeded(&tree.seed));
    let mut seed = [0; 8];
    if !rng.as_mut().is_some_and(|r| r.fill(&mut seed)) {
        log!("no entropy source: TCP ports and sequence numbers are predictable");
    }
    kernel.net = nic.map(|nic| Network::new(nic, u64::from_le_bytes(seed)));
    let mut disk: Box<dyn Disk> = match data {
        Some(disk) => Box::new(disk),
        None => {
            log!("no disk to write to: settings last until power off");
            Box::new(RamDisk(alloc::vec![0; 1 << 20]))
        }
    };
    let store = Store::open(&mut *disk);
    kernel.data = Some((disk, store));
    kernel.display = gpu.map(|g| Display::Gpu(Box::new(g))).or_else(|| {
        let canvas = Canvas::new(screen?, &mut kernel.frames)?;
        Some(Display::Canvas(canvas))
    });
    (kernel.rng, kernel.input) = (rng, input);
    // For when a driver crashes a phone: start with only what is needed to
    // show a picture.
    let safe = tree.arguments.split(' ').any(|word| word == "rosp.safe");
    if safe {
        log!("safe start: buttons and touch screen are off");
    } else {
        kernel.phone = Phone::find(&tree, screen.map(|s| (s.width, s.height)));
    }
    let argument: &[u8] = if safe { b"safe" } else { b"" };
    kernel
        .spawn("bin/system", SYSTEM_UID, argument)
        .expect("system server");
    // SAFETY: still single-threaded, before the first process runs.
    unsafe { *KERNEL.0.get() = Some(kernel) };
}

/// Read a whole system image from a disk, which may be larger than it.
fn read_image(disk: &mut Block) -> alloc::vec::Vec<u8> {
    let mut head = alloc::vec![0; SECTOR];
    assert!(disk.read(0, &mut head), "cannot read the system disk");
    let size = u64::from_le_bytes(head[8..16].try_into().unwrap_or_default());
    assert!(size <= (disk.sectors() - 1) * SECTOR as u64, "image size");
    let mut image = alloc::vec![0; SECTOR + (size as usize).next_multiple_of(SECTOR)];
    assert!(disk.read(0, &mut image), "cannot read the system image");
    image
}

/// Check a system image against the hash built into the kernel.
fn open_image(image: &'static [u8]) -> Zip<'static> {
    assert!(image.starts_with(b"ROSPIMG1"), "not a ROSP system image");
    let size = u64::from_le_bytes(image[8..16].try_into().unwrap_or_default());
    let image = image[SECTOR..].get(..size as usize).expect("image size");
    // SAFETY: a plain read; volatile because the linker's output was edited.
    let seal = unsafe { (&raw const IMAGE_SHA256).read_volatile() };
    if seal[16..] == [0; 32] {
        log!("system image NOT verified: this kernel is not sealed");
    } else {
        let hash = rosp_apk_format::sign::sha256(image);
        assert!(hash == seal[16..], "system image was modified");
        log!("system image verified, {size} bytes");
    }
    Zip::parse(image).expect("system image contents")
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
    let visible = screen::panicking();
    log!("PANIC: {info}");
    if visible {
        // Leave the message up instead of turning the screen off.
        log!("Hold the power button for 10 seconds to restart the phone.");
        loop {
            arch::wait();
        }
    }
    arch::power_off()
}
