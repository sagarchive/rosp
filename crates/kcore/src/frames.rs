//! Physical page allocator.

use alloc::vec::Vec;

pub const PAGE: u64 = 4096;

/// Bitmap over one RAM bank; a set bit is a page in use.
pub struct Frames {
    base: u64,
    used: Vec<u64>,
    total: usize,
    free: usize,
    hint: usize,
}

impl Frames {
    /// Manage `size` bytes at `base`. Everything starts in use; hand memory
    /// over with [`Frames::release`].
    pub fn new(base: u64, size: u64) -> Self {
        let total = (size / PAGE) as usize;
        Frames {
            base,
            used: alloc::vec![u64::MAX; total.div_ceil(64)],
            total,
            free: 0,
            hint: 0,
        }
    }

    pub fn free_pages(&self) -> usize {
        self.free
    }

    pub fn total_pages(&self) -> usize {
        self.total
    }

    /// Take one page, or `None` when memory is exhausted.
    pub fn allocate(&mut self) -> Option<u64> {
        let words = self.used.len();
        let word = (0..words)
            .map(|i| (self.hint + i) % words)
            .find(|w| self.used[*w] != u64::MAX)?;
        let bit = self.used[word].trailing_ones() as usize;
        self.used[word] |= 1 << bit;
        self.hint = word;
        self.free -= 1;
        Some(self.base + (word * 64 + bit) as u64 * PAGE)
    }

    /// Return a page. False if the address is not a page in use, which means
    /// the caller has a bug and nothing was changed.
    #[must_use]
    pub fn release(&mut self, page: u64) -> bool {
        let Some(offset) = page.checked_sub(self.base) else {
            return false;
        };
        let index = (offset / PAGE) as usize;
        if offset % PAGE != 0 || index >= self.total {
            return false;
        }
        let (word, mask) = (index / 64, 1 << (index % 64));
        if self.used[word] & mask == 0 {
            return false;
        }
        self.used[word] &= !mask;
        self.free += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hands_out_each_page_once() {
        let mut f = Frames::new(0x4000_0000, 100 * PAGE);
        assert_eq!(f.allocate(), None);
        for i in 0..100 {
            assert!(f.release(0x4000_0000 + i * PAGE));
        }
        let mut pages: Vec<_> = core::iter::from_fn(|| f.allocate()).collect();
        assert_eq!((pages.len(), f.free_pages()), (100, 0));
        pages.sort();
        pages.dedup();
        assert_eq!(pages.len(), 100);
    }

    #[test]
    fn refuses_bad_releases() {
        let mut f = Frames::new(0x4000_0000, 4 * PAGE);
        assert!(f.release(0x4000_0000));
        assert!(!f.release(0x4000_0000)); // double free
        assert!(!f.release(0x4000_1001)); // unaligned
        assert!(!f.release(0x4000_4000)); // past the end
        assert!(!f.release(0x1000)); // before the start
        assert_eq!(f.free_pages(), 1);
    }
}
