//! Loader view of a static AArch64 ELF executable.

use alloc::vec::Vec;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment<'a> {
    pub address: u64,
    pub data: &'a [u8],
    /// Size in memory; the tail past `data` is zero.
    pub size: u64,
    pub write: bool,
    pub execute: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Elf<'a> {
    pub entry: u64,
    pub segments: Vec<Segment<'a>>,
}

impl<'a> Elf<'a> {
    /// Parse and validate. Rejects segments that are writable and executable,
    /// overlap a page with another segment, or leave `0x1000..limit`.
    pub fn parse(file: &'a [u8], limit: u64) -> Option<Self> {
        let u16_at = |at: usize| Some(u16::from_le_bytes(file.get(at..at + 2)?.try_into().ok()?));
        let u64_at = |at: usize| Some(u64::from_le_bytes(file.get(at..at + 8)?.try_into().ok()?));
        // 64-bit, little-endian, version 1; ET_EXEC; EM_AARCH64.
        if file.get(..7)? != b"\x7fELF\x02\x01\x01" || u16_at(16)? != 2 || u16_at(18)? != 183 {
            return None;
        }
        let entry = u64_at(24)?;
        let table = usize::try_from(u64_at(32)?).ok()?;
        let (stride, count) = (u16_at(54)? as usize, u16_at(56)? as usize);
        let mut segments: Vec<Segment> = Vec::new();
        for i in 0..count {
            let at = table.checked_add(i * stride)?;
            let kind = u16_at(at)?;
            let flags = u16_at(at.checked_add(4)?)?;
            if kind != 1 {
                continue;
            }
            let offset = usize::try_from(u64_at(at + 8)?).ok()?;
            let address = u64_at(at + 16)?;
            let filled = usize::try_from(u64_at(at + 32)?).ok()?;
            let size = u64_at(at + 40)?;
            if size == 0 {
                continue;
            }
            let data = file.get(offset..offset.checked_add(filled)?)?;
            let end = address.checked_add(size)?;
            let (write, execute) = (flags & 2 != 0, flags & 1 != 0);
            if filled as u64 > size || address < 0x1000 || end > limit || write && execute {
                return None;
            }
            let pages = |s: &Segment| (s.address >> 12, (s.address + s.size - 1) >> 12);
            let segment = Segment {
                address,
                data,
                size,
                write,
                execute,
            };
            let (first, last) = pages(&segment);
            if segments
                .iter()
                .map(pages)
                .any(|(f, l)| first <= l && f <= last)
            {
                return None;
            }
            segments.push(segment);
        }
        segments
            .iter()
            .any(|s| s.execute && (s.address..s.address + s.size).contains(&entry))
            .then_some(Elf { entry, segments })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elf(segments: &[(u32, u64, u64)]) -> Vec<u8> {
        let mut f = alloc::vec![0u8; 64 + 56 * segments.len()];
        f[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        f[16] = 2;
        f[18] = 183;
        f[24..32].copy_from_slice(&0x40_0000u64.to_le_bytes());
        f[32] = 64;
        f[54] = 56;
        f[56] = segments.len() as u8;
        for (i, (flags, address, size)) in segments.iter().enumerate() {
            let p = &mut f[64 + 56 * i..][..56];
            p[0] = 1;
            p[4..8].copy_from_slice(&flags.to_le_bytes());
            p[16..24].copy_from_slice(&address.to_le_bytes());
            p[32] = 16;
            p[40..48].copy_from_slice(&size.to_le_bytes());
        }
        f
    }

    const LIMIT: u64 = 1 << 32;

    #[test]
    fn accepts_text_and_data() {
        let file = elf(&[(5, 0x40_0000, 0x100), (6, 0x40_1000, 0x5000)]);
        let elf = Elf::parse(&file, LIMIT).unwrap();
        assert_eq!(elf.segments.len(), 2);
        assert_eq!(
            (elf.segments[1].size, elf.segments[1].data.len()),
            (0x5000, 16)
        );
    }

    #[test]
    fn rejects_unsafe_layouts() {
        for bad in [
            &[(7, 0x40_0000, 0x100)][..], // writable and executable
            &[(5, 0x40_0000, 0x100), (6, 0x40_0800, 0x100)], // shares a page
            &[(5, 0x40_0000, 0x100), (6, u64::MAX - 8, 0x100)], // wraps
            &[(5, 0x40_0000, 0x100), (6, LIMIT, 0x100)], // outside user space
            &[(6, 0x40_0000, 0x100)],     // entry not executable
            &[(5, 0x40_0000, 8)],         // more data than memory
        ] {
            assert_eq!(Elf::parse(&elf(bad), LIMIT), None, "{bad:x?}");
        }
    }

    #[test]
    fn truncation_never_panics() {
        let file = elf(&[(5, 0x40_0000, 0x100)]);
        for n in 0..file.len() {
            let _ = Elf::parse(&file[..n], LIMIT);
        }
    }
}
