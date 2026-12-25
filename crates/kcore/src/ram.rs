//! Which RAM the kernel may use.

use crate::frames::PAGE;
use alloc::vec::Vec;

/// The parts of `memory` outside `reserved`, as sorted `(address, size)`
/// ranges of whole pages. A page that is partly reserved is left out.
pub fn usable(memory: &[(u64, u64)], reserved: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut free: Vec<(u64, u64)> = memory
        .iter()
        .map(|(at, size)| {
            (
                at.next_multiple_of(PAGE),
                at.saturating_add(*size) & !(PAGE - 1),
            )
        })
        .collect();
    for (at, size) in reserved.iter().filter(|r| r.1 > 0) {
        let from = at & !(PAGE - 1);
        let to = at.saturating_add(*size).saturating_add(PAGE - 1) & !(PAGE - 1);
        free = free
            .into_iter()
            .flat_map(|(start, end)| [(start, end.min(from)), (start.max(to), end)])
            .filter(|(start, end)| start < end)
            .collect();
    }
    free.retain(|(start, end)| start < end);
    free.sort();
    // Banks may touch or, in a broken tree, overlap.
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (start, end) in free {
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => out.push((start, end)),
        }
    }
    out.into_iter()
        .map(|(start, end)| (start, end - start))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_reserved_pages_alone() {
        let memory = [(0xC000_0000, 0x1000_0000), (0x8000_0000, 0x4000_0000)];
        assert_eq!(usable(&memory, &[]), [(0x8000_0000, 0x5000_0000)]);
        let reserved = [
            (0x8000_0000, 0x1000),      // the start
            (0x8600_0800, 0x1000),      // two half pages
            (0x9000_0000, 0x1000_0000), // two that overlap
            (0x9800_0000, 0x1000_0000),
            (0xCFFF_F000, u64::MAX), // past the end
            (0x1000, 0x1000),        // not RAM
            (0x8700_0000, 0),
        ];
        assert_eq!(
            usable(&memory, &reserved),
            [
                (0x8000_1000, 0x05FF_F000),
                (0x8600_2000, 0x09FF_E000),
                (0xA800_0000, 0x27FF_F000),
            ]
        );
        assert_eq!(usable(&[(0x1800, 0x1000)], &[]), []);
        // Recent phones reserve dozens of regions.
        let many: Vec<_> = (0..100)
            .map(|i| (0x8000_0000 + i * 0x2000, 0x1000))
            .collect();
        assert_eq!(usable(&memory, &many).len(), 100);
    }
}
