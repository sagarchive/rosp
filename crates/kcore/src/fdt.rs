//! Flattened device tree: what the bootloader says about the machine.
//!
//! Only what the kernel needs is kept: memory, memory-mapped devices, and what
//! the bootloader left in `/chosen`. Addresses are translated through every
//! bus above a device, so trees written for Linux work unchanged.

use alloc::{collections::BTreeMap, string::String, vec::Vec};

/// A device: its `compatible` list, registers and interrupts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Device {
    pub compatible: Vec<String>,
    /// `(address, size)` pairs, as the CPU sees them.
    pub reg: Vec<(u64, u64)>,
    /// Interrupt specifiers for the GIC; read them with [`Tree::interrupt`].
    interrupts: Vec<u32>,
    pub clock_frequency: Option<u32>,
    /// How to call firmware, for PSCI: `smc` or `hvc`.
    pub method: Option<String>,
    /// Properties of ROSP's own, without their `rosp,` prefix.
    pub own: BTreeMap<String, Vec<u32>>,
}

/// A screen the bootloader already turned on (`simple-framebuffer`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Framebuffer {
    pub address: u64,
    pub width: u32,
    pub height: u32,
    /// Bytes from one row to the next.
    pub stride: u32,
    pub format: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tree {
    pub model: String,
    /// `(address, size)` of each RAM bank.
    pub memory: Vec<(u64, u64)>,
    /// RAM that belongs to firmware or other processors.
    pub reserved: Vec<(u64, u64)>,
    pub devices: Vec<Device>,
    pub framebuffer: Option<Framebuffer>,
    /// `(address, size)` of the file loaded along with the kernel.
    pub initrd: Option<(u64, u64)>,
    /// Random bytes from the bootloader.
    pub seed: Vec<u8>,
    /// Kernel command line.
    pub arguments: String,
    /// Name of the lk2nd build that started the kernel, which tells the chip
    /// family.
    pub loader: String,
    /// Where a MediaTek bootloader says it drew its picture.
    pub mediatek_screen: Option<u64>,
    interrupt_cells: usize,
}

/// A node being read. Property order is free, so nothing that depends on
/// another property is decoded before the node ends.
struct Node<'a> {
    name: &'a str,
    /// Address and size cells of its children. These are the defaults.
    cells: (usize, usize),
    reg: &'a [u8],
    /// `None` if children are not in the CPU's address space.
    ranges: Option<&'a [u8]>,
    disabled: bool,
    device: Device,
    framebuffer: Framebuffer,
}

fn words(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    let (words, _) = bytes.as_chunks::<4>();
    words.iter().map(|w| u32::from_be_bytes(*w))
}

/// Split `bytes` into records of numbers that are `widths` cells wide.
fn records<const N: usize>(bytes: &[u8], widths: [usize; N]) -> Vec<[u64; N]> {
    let size = widths.iter().sum::<usize>();
    // Three cells is PCI, which this kernel does not use.
    if size == 0 || widths.iter().any(|w| *w > 2) {
        return Vec::new();
    }
    let all: Vec<u32> = words(bytes).collect();
    let record = |cells: &[u32]| {
        let mut at = 0;
        widths.map(|w| {
            at += w;
            cells[at - w..at]
                .iter()
                .fold(0, |n, cell| n << 32 | *cell as u64)
        })
    };
    all.chunks_exact(size).map(record).collect()
}

fn string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Registers of a child of the last node in `parents`, seen from the CPU.
fn registers(parents: &[Node], reg: &[u8]) -> Vec<(u64, u64)> {
    let Some(parent) = parents.last() else {
        return Vec::new();
    };
    let mut out = records(reg, [parent.cells.0, parent.cells.1]);
    for (i, bus) in parents.iter().enumerate().skip(1).rev() {
        let Some(ranges) = bus.ranges else {
            return Vec::new();
        };
        if ranges.is_empty() {
            continue; // same addresses on both sides
        }
        let ranges = records(ranges, [bus.cells.0, parents[i - 1].cells.0, bus.cells.1]);
        out.retain_mut(|[address, _]| {
            let hit = ranges
                .iter()
                .find(|[child, _, size]| address.checked_sub(*child).is_some_and(|o| o < *size));
            if let Some([child, parent, _]) = hit {
                *address = parent.wrapping_add(*address - child);
            }
            hit.is_some()
        });
    }
    out.into_iter().map(|[a, s]| (a, s)).collect()
}

impl Tree {
    pub fn parse(data: &[u8]) -> Option<Self> {
        let word = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?));
        let text = |at: usize| {
            let rest = data.get(at..)?;
            let len = rest.iter().position(|b| *b == 0)?;
            core::str::from_utf8(&rest[..len]).ok()
        };
        if word(0)? != 0xd00d_feed {
            return None;
        }
        let (mut at, strings) = (word(8)? as usize, word(12)? as usize);
        let mut tree = Tree {
            interrupt_cells: 3,
            ..Tree::default()
        };
        // Reservations listed before the tree itself.
        let kept = data.get(word(16)? as usize..)?;
        for [address, size] in records(kept, [2, 2]) {
            if size == 0 {
                break;
            }
            tree.reserved.push((address, size));
        }
        let mut open: Vec<Node> = Vec::new();
        let (mut start, mut end) = (None, None);
        let mut picture = (0, 0);
        loop {
            let token = word(at)?;
            at += 4;
            match token {
                1 => {
                    let name = text(at)?;
                    at = (at + name.len() + 4) & !3;
                    open.push(Node {
                        name,
                        cells: (2, 1),
                        reg: &[],
                        ranges: None,
                        disabled: open.last().is_some_and(|n| n.disabled),
                        device: Device::default(),
                        framebuffer: Framebuffer::default(),
                    });
                }
                2 => {
                    let node = open.pop()?;
                    tree.close(&open, node);
                }
                3 => {
                    let (len, name) = (word(at)? as usize, word(at + 4)? as usize);
                    let value = data.get(at + 8..at.checked_add(8 + len)?)?;
                    at = (at + 8 + len + 3) & !3;
                    let number = || words(value).fold(0, |n: u64, w| n << 32 | w as u64);
                    let chosen = open.len() == 2 && open[1].name == "chosen";
                    let root = open.len() == 1;
                    let node = open.last_mut()?;
                    match text(strings.checked_add(name)?)? {
                        "compatible" => {
                            node.device.compatible = value
                                .split(|b| *b == 0)
                                .filter(|s| !s.is_empty())
                                .map(|s| String::from_utf8_lossy(s).into_owned())
                                .collect();
                        }
                        "#address-cells" => node.cells.0 = number() as usize,
                        "#size-cells" => node.cells.1 = number() as usize,
                        "reg" => node.reg = value,
                        "ranges" => node.ranges = Some(value),
                        "status" => {
                            node.disabled |= !matches!(string(value).as_str(), "okay" | "ok")
                        }
                        "interrupts" => node.device.interrupts = words(value).collect(),
                        "#interrupt-cells" if node.name.starts_with("interrupt-controller") => {
                            // The GIC is the only controller with this many.
                            if number() >= 3 {
                                tree.interrupt_cells = number() as usize;
                            }
                        }
                        "clock-frequency" => node.device.clock_frequency = Some(number() as u32),
                        "method" => node.device.method = Some(string(value)),
                        "width" => node.framebuffer.width = number() as u32,
                        "height" => node.framebuffer.height = number() as u32,
                        "stride" => node.framebuffer.stride = number() as u32,
                        "format" => node.framebuffer.format = string(value),
                        "model" if root => tree.model = string(value),
                        "linux,initrd-start" if chosen => start = Some(number()),
                        "linux,initrd-end" if chosen => end = Some(number()),
                        "rng-seed" if chosen => tree.seed = value.to_vec(),
                        "bootargs" if chosen => tree.arguments = string(value),
                        "lk2nd,project" if chosen => tree.loader = string(value),
                        // Two forms: a structure in the CPU's byte order that
                        // starts with the address, or a property for each half.
                        "atag,videolfb" if chosen => {
                            if let Some(address) = value.first_chunk() {
                                tree.mediatek_screen = Some(u64::from_le_bytes(*address));
                            }
                        }
                        "atag,videolfb-fb_base_h" if chosen => picture.0 = number(),
                        "atag,videolfb-fb_base_l" if chosen => picture.1 = number(),
                        name if name.starts_with("rosp,") => {
                            let name = String::from(&name[5..]);
                            node.device.own.insert(name, words(value).collect());
                        }
                        _ => {}
                    }
                }
                4 => {}
                9 => {
                    if picture != (0, 0) {
                        tree.mediatek_screen
                            .get_or_insert(picture.0 << 32 | picture.1);
                    }
                    tree.initrd = start.zip(end).and_then(|(start, end)| {
                        Some((start, end.checked_sub(start).filter(|n| *n > 0)?))
                    });
                    return Some(tree);
                }
                _ => return None,
            }
        }
    }

    fn close(&mut self, parents: &[Node], node: Node) {
        if node.disabled {
            return;
        }
        let reg = registers(parents, node.reg);
        let is = |name: &str| node.name.split('@').next() == Some(name);
        if parents.len() == 1 && is("memory") {
            self.memory.extend(reg.iter().filter(|r| r.1 > 0));
            return;
        }
        if parents.len() == 2 && parents[1].name == "reserved-memory" {
            self.reserved.extend(reg.iter().filter(|r| r.1 > 0));
            return;
        }
        let mut device = node.device;
        if device.compatible.is_empty() {
            return;
        }
        if device.compatible.iter().any(|c| c == "simple-framebuffer") {
            if let Some((address, _)) = reg.first() {
                self.framebuffer = Some(Framebuffer {
                    address: *address,
                    ..node.framebuffer
                });
            }
            return;
        }
        device.reg = reg;
        self.devices.push(device);
    }

    pub fn find<'a>(&'a self, compatible: &'a str) -> impl Iterator<Item = &'a Device> {
        self.devices
            .iter()
            .filter(move |d| d.compatible.iter().any(|c| c == compatible))
    }

    /// GIC interrupt ID of a device's `index`th interrupt.
    pub fn interrupt(&self, device: &Device, index: usize) -> Option<u32> {
        // Type (0 shared, 1 private), number, flags.
        let at = index.checked_mul(self.interrupt_cells)?;
        match device
            .interrupts
            .get(at..at.checked_add(self.interrupt_cells)?)?
        {
            [0, number, ..] => number.checked_add(32),
            [1, number, ..] => number.checked_add(16),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIRT: &[u8] = include_bytes!("../../../tests/fixtures/qemu-virt.dtb");

    #[test]
    fn reads_the_qemu_virt_tree() {
        let tree = Tree::parse(VIRT).unwrap();
        assert_eq!(tree.memory, [(0x4000_0000, 0x4000_0000)]);
        let uart = tree.find("arm,pl011").next().unwrap();
        assert_eq!(
            (uart.reg[0], tree.interrupt(uart, 0)),
            ((0x900_0000, 0x1000), Some(33))
        );
        let gic = tree.find("arm,cortex-a15-gic").next().unwrap();
        assert_eq!(gic.reg.len(), 2);
        let virtio: Vec<_> = tree.find("virtio,mmio").collect();
        assert_eq!(virtio.len(), 32);
        assert!(
            virtio
                .iter()
                .any(|d| d.reg[0].0 == 0xa00_0000 && tree.interrupt(d, 0) == Some(48))
        );
    }

    #[test]
    fn reads_what_a_phone_bootloader_adds() {
        // Built from `phone.dts` next to it.
        let tree = Tree::parse(include_bytes!("../../../tests/fixtures/phone.dtb")).unwrap();
        assert_eq!(tree.model, "Test phone");
        assert_eq!(
            tree.memory,
            [(0x8000_0000, 0x4000_0000), (0xC000_0000, 0x3000_0000)]
        );
        assert_eq!(
            tree.reserved,
            [(0x8000_1000, 0x1000), (0x8600_0000, 0x30_0000)]
        );
        assert_eq!(tree.initrd, Some((0x8200_0000, 0x10_0000)));
        assert_eq!(tree.seed, [1, 2, 3, 4]);
        assert_eq!(tree.arguments, "rosp.safe quiet");
        assert_eq!(tree.loader, "lk2nd-msm8916");
        assert_eq!(tree.mediatek_screen, Some(0x1_7e60_5000));
        let buttons = tree.find("test,buttons").next().unwrap();
        assert_eq!(buttons.own["volume-up"], [107, 2]);
        let screen = tree.framebuffer.as_ref().unwrap();
        assert_eq!(screen.address, 0x8320_0000);
        assert_eq!((screen.width, screen.height), (720, 1280));
        assert_eq!((screen.stride, screen.format.as_str()), (2160, "r8g8b8"));
        // One address cell inside the bus, moved up by 0x1000_0000.
        let restart = tree.find("qcom,pshold").next().unwrap();
        assert_eq!(restart.reg, [(0x104a_b000, 4)]);
        let timer = tree.find("arm,armv8-timer").next().unwrap();
        assert_eq!(tree.interrupt(timer, 2), Some(20));
        assert_eq!(tree.interrupt(timer, 4), None);
        assert_eq!(timer.clock_frequency, Some(19_200_000));
        // Behind an I2C controller, so it has no address of its own.
        assert_eq!(tree.find("test,touch").next().unwrap().reg, []);
        assert_eq!(tree.find("test,disabled").count(), 0);
        let psci = tree.find("arm,psci-1.0").next().unwrap();
        assert_eq!(psci.method.as_deref(), Some("smc"));
    }

    #[test]
    fn truncation_never_panics() {
        for n in 0..VIRT.len() {
            let _ = Tree::parse(&VIRT[..n]);
        }
    }
}
