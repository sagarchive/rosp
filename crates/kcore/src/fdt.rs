//! Flattened device tree, reduced to memory and memory-mapped devices.

use alloc::{string::String, vec::Vec};

/// A device: its `compatible` list, first register range and first interrupt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Device {
    pub compatible: Vec<String>,
    /// `(address, size)` pairs.
    pub reg: Vec<(u64, u64)>,
    /// GIC interrupt ID.
    pub interrupt: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tree {
    /// `(address, size)` of each RAM bank.
    pub memory: Vec<(u64, u64)>,
    pub devices: Vec<Device>,
}

impl Tree {
    /// Parse a tree whose root uses two address and two size cells, as every
    /// 64-bit platform this kernel targets does.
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
        let mut tree = Tree::default();
        // Name and properties of each open node.
        let mut open: Vec<(&str, Device)> = Vec::new();
        loop {
            let token = word(at)?;
            at += 4;
            match token {
                1 => {
                    let name = text(at)?;
                    at = (at + name.len() + 4) & !3;
                    open.push((name, Device::default()));
                }
                2 => {
                    let (name, node) = open.pop()?;
                    if name.starts_with("memory@") {
                        tree.memory.extend(&node.reg);
                    } else if !node.compatible.is_empty() {
                        tree.devices.push(node);
                    }
                }
                3 => {
                    let (len, name) = (word(at)? as usize, word(at + 4)? as usize);
                    let value = data.get(at + 8..at.checked_add(8 + len)?)?;
                    at = (at + 8 + len + 3) & !3;
                    let cell = |i: usize| -> Option<u64> {
                        let cell = value.get(i * 4..i * 4 + 4)?;
                        Some(u32::from_be_bytes(cell.try_into().ok()?) as u64)
                    };
                    let node = &mut open.last_mut()?.1;
                    match text(strings.checked_add(name)?)? {
                        "compatible" => {
                            node.compatible = value
                                .split(|b| *b == 0)
                                .filter(|s| !s.is_empty())
                                .map(|s| String::from_utf8_lossy(s).into_owned())
                                .collect();
                        }
                        "reg" => {
                            node.reg = (0..len / 16)
                                .filter_map(|i| {
                                    let i = i * 4;
                                    let address = cell(i)? << 32 | cell(i + 1)?;
                                    Some((address, cell(i + 2)? << 32 | cell(i + 3)?))
                                })
                                .collect();
                        }
                        // Type (0 shared, 1 private), number, flags.
                        "interrupts" if len >= 12 => {
                            let base = if cell(0)? == 0 { 32 } else { 16 };
                            node.interrupt = Some(base + cell(1)? as u32);
                        }
                        _ => {}
                    }
                }
                4 => {}
                9 => return Some(tree),
                _ => return None,
            }
        }
    }

    pub fn find<'a>(&'a self, compatible: &'a str) -> impl Iterator<Item = &'a Device> {
        self.devices
            .iter()
            .filter(move |d| d.compatible.iter().any(|c| c == compatible))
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
            (uart.reg[0], uart.interrupt),
            ((0x900_0000, 0x1000), Some(33))
        );
        let gic = tree.find("arm,cortex-a15-gic").next().unwrap();
        assert_eq!(gic.reg.len(), 2);
        let virtio: Vec<_> = tree.find("virtio,mmio").collect();
        assert_eq!(virtio.len(), 32);
        assert!(
            virtio
                .iter()
                .any(|d| d.reg[0].0 == 0xa00_0000 && d.interrupt == Some(48))
        );
    }

    #[test]
    fn truncation_never_panics() {
        for n in 0..VIRT.len() {
            let _ = Tree::parse(&VIRT[..n]);
        }
    }
}
