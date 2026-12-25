//! Crash-safe key-value log for the data disk.
//!
//! The disk is a sequence of records, each a whole number of sectors: magic,
//! sequence number, key and value lengths, CRC-32, key, value. Opening replays
//! records until the first one that is invalid or out of sequence, so a write
//! cut short by power loss is ignored and the previous value survives. When the
//! log is full it is compacted into the other half of the disk.

use alloc::{collections::BTreeMap, vec::Vec};

pub const SECTOR: usize = 512;
const MAGIC: u32 = 0x5653_4f52; // "ROSV"
const HEADER: usize = 28;
/// Largest key plus value.
pub const MAX_RECORD: usize = 64 << 10;

/// Block device, addressed in sectors.
pub trait Disk {
    fn sectors(&self) -> u64;
    fn read(&mut self, sector: u64, buf: &mut [u8]) -> bool;
    fn write(&mut self, sector: u64, buf: &[u8]) -> bool;
}

/// A disk that lasts until the machine is turned off, for machines without one
/// the kernel may write to.
pub struct RamDisk(pub Vec<u8>);

impl Disk for RamDisk {
    fn sectors(&self) -> u64 {
        (self.0.len() / SECTOR) as u64
    }

    fn read(&mut self, sector: u64, buf: &mut [u8]) -> bool {
        let at = sector as usize * SECTOR;
        let Some(data) = self.0.get(at..at + buf.len()) else {
            return false;
        };
        buf.copy_from_slice(data);
        true
    }

    fn write(&mut self, sector: u64, buf: &[u8]) -> bool {
        let at = sector as usize * SECTOR;
        let Some(data) = self.0.get_mut(at..at + buf.len()) else {
            return false;
        };
        data.copy_from_slice(buf);
        true
    }
}

pub struct Store {
    values: BTreeMap<Vec<u8>, Vec<u8>>,
    /// Which half is live, and the next free sector within it.
    half: u64,
    next: u64,
    sequence: u64,
}

fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for b in parts.iter().flat_map(|p| p.iter()) {
        crc ^= *b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn encode(sequence: u64, key: &[u8], value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + key.len() + value.len());
    out.extend(MAGIC.to_le_bytes());
    out.extend(sequence.to_le_bytes());
    out.extend((key.len() as u32).to_le_bytes());
    out.extend((value.len() as u32).to_le_bytes());
    out.extend(0u32.to_le_bytes()); // reserved
    let crc = crc32(&[&out, key, value]);
    out.extend(crc.to_le_bytes());
    out.extend(key);
    out.extend(value);
    out.resize(out.len().next_multiple_of(SECTOR), 0);
    out
}

type Record = (u64, Vec<u8>, Vec<u8>, u64);

/// Read the record at `sector`: sequence, key, value and sectors used.
fn decode(disk: &mut (impl Disk + ?Sized), sector: u64, end: u64) -> Option<Record> {
    let mut data = alloc::vec![0; SECTOR];
    if sector >= end || !disk.read(sector, &mut data) {
        return None;
    }
    let word = |d: &[u8], at: usize| u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]]);
    let (klen, vlen) = (word(&data, 12) as usize, word(&data, 16) as usize);
    if word(&data, 0) != MAGIC || klen.saturating_add(vlen) > MAX_RECORD {
        return None;
    }
    let size = (HEADER + klen + vlen).next_multiple_of(SECTOR);
    let sectors = (size / SECTOR) as u64;
    if sector + sectors > end {
        return None;
    }
    data.resize(size, 0);
    if size > SECTOR && !disk.read(sector + 1, &mut data[SECTOR..]) {
        return None;
    }
    let body = &data[HEADER..HEADER + klen + vlen];
    if crc32(&[&data[..24], body]) != word(&data, 24) {
        return None;
    }
    let sequence = word(&data, 4) as u64 | (word(&data, 8) as u64) << 32;
    Some((
        sequence,
        body[..klen].to_vec(),
        body[klen..].to_vec(),
        sectors,
    ))
}

impl Store {
    pub fn open(disk: &mut (impl Disk + ?Sized)) -> Self {
        let half_size = disk.sectors() / 2;
        let replay = |disk: &mut _, half: u64| {
            let start = half * half_size;
            let mut store = Store {
                values: BTreeMap::new(),
                half,
                next: 0,
                sequence: 0,
            };
            while let Some((sequence, key, value, n)) =
                decode(disk, start + store.next, start + half_size)
            {
                if store.next > 0 && sequence != store.sequence + 1 {
                    break; // left over from an older use of this half
                }
                store.sequence = sequence;
                store.next += n;
                if value.is_empty() {
                    store.values.remove(&key);
                } else {
                    store.values.insert(key, value);
                }
            }
            store
        };
        let (a, b) = (replay(disk, 0), replay(disk, 1));
        if b.sequence > a.sequence { b } else { a }
    }

    pub fn get(&self, key: &[u8]) -> Option<&[u8]> {
        self.values.get(key).map(Vec::as_slice)
    }

    /// Bytes of keys and values whose key starts with `prefix`.
    pub fn usage(&self, prefix: &[u8]) -> usize {
        self.values
            .range(prefix.to_vec()..)
            .take_while(|(k, _)| k.starts_with(prefix))
            .map(|(k, v)| k.len() + v.len())
            .sum()
    }

    /// Persist a value; an empty one deletes the key. False if it does not fit
    /// or the disk failed, in which case the old value is still current.
    pub fn put(&mut self, disk: &mut (impl Disk + ?Sized), key: &[u8], value: &[u8]) -> bool {
        if key.is_empty() || key.len() + value.len() > MAX_RECORD {
            return false;
        }
        let half_size = disk.sectors() / 2;
        let record = encode(self.sequence + 1, key, value);
        let sectors = (record.len() / SECTOR) as u64;
        if self.next + sectors > half_size && !self.compact(disk) {
            return false;
        }
        let record = encode(self.sequence + 1, key, value);
        if self.next + sectors > half_size
            || !disk.write(self.half * half_size + self.next, &record)
        {
            return false;
        }
        self.sequence += 1;
        self.next += sectors;
        if value.is_empty() {
            self.values.remove(key);
        } else {
            self.values.insert(key.into(), value.into());
        }
        true
    }

    /// Rewrite live values into the other half. Its first record is written
    /// last: until then replay finds nothing there and keeps using this half.
    fn compact(&mut self, disk: &mut (impl Disk + ?Sized)) -> bool {
        let half_size = disk.sectors() / 2;
        let (half, mut next, mut sequence) = (1 - self.half, 0, self.sequence);
        let mut first = None;
        let start = half * half_size;
        if !disk.write(start, &[0; SECTOR]) {
            return false;
        }
        for (key, value) in &self.values {
            sequence += 1;
            let record = encode(sequence, key, value);
            let sectors = (record.len() / SECTOR) as u64;
            if next + sectors > half_size {
                return false;
            }
            if next == 0 {
                first = Some(record);
            } else if !disk.write(start + next, &record) {
                return false;
            }
            next += sectors;
        }
        if let Some(record) = first {
            // Everything after the first sector, then the sector with the magic.
            if record.len() > SECTOR && !disk.write(start + 1, &record[SECTOR..]) {
                return false;
            }
            if !disk.write(start, &record[..SECTOR]) {
                return false;
            }
        }
        (self.half, self.next, self.sequence) = (half, next, sequence);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RAM disk that stops accepting writes after `budget` sectors.
    struct Ram(Vec<u8>, usize);

    impl Disk for Ram {
        fn sectors(&self) -> u64 {
            (self.0.len() / SECTOR) as u64
        }
        fn read(&mut self, sector: u64, buf: &mut [u8]) -> bool {
            let at = sector as usize * SECTOR;
            buf.copy_from_slice(&self.0[at..at + buf.len()]);
            true
        }
        fn write(&mut self, sector: u64, buf: &[u8]) -> bool {
            for (i, part) in buf.chunks(SECTOR).enumerate() {
                if self.1 == 0 {
                    return false;
                }
                self.1 -= 1;
                let at = (sector as usize + i) * SECTOR;
                self.0[at..at + part.len()].copy_from_slice(part);
            }
            true
        }
    }

    #[test]
    fn works_in_memory() {
        let mut disk = RamDisk(alloc::vec![0; 64 * SECTOR]);
        let mut store = Store::open(&mut disk);
        assert!(store.put(&mut disk, b"key", b"value"));
        assert_eq!(Store::open(&mut disk).get(b"key"), Some(&b"value"[..]));
        assert!(!disk.read(64, &mut [0; SECTOR]) && !disk.write(64, &[0; SECTOR]));
    }

    fn disk(sectors: usize) -> Ram {
        Ram(alloc::vec![0; sectors * SECTOR], usize::MAX)
    }

    #[test]
    fn survives_reopen_overwrite_and_delete() {
        let mut d = disk(64);
        let mut s = Store::open(&mut d);
        assert!(s.put(&mut d, b"a", b"one"));
        assert!(s.put(&mut d, b"b", &[7; 2000]));
        assert!(s.put(&mut d, b"a", b"two"));
        assert!(s.put(&mut d, b"c", b"x"));
        assert!(s.put(&mut d, b"c", b""));
        let s = Store::open(&mut d);
        assert_eq!(s.get(b"a"), Some(&b"two"[..]));
        assert_eq!(s.get(b"b"), Some(&[7; 2000][..]));
        assert_eq!(s.get(b"c"), None);
        assert_eq!((s.usage(b"b"), s.usage(b"")), (2001, 2005));
    }

    #[test]
    fn compacts_when_full() {
        let mut d = disk(32);
        let mut s = Store::open(&mut d);
        for i in 0..500u32 {
            let key = [b'k', (i % 5) as u8];
            assert!(s.put(&mut d, &key, &i.to_le_bytes()), "{i}");
        }
        let s = Store::open(&mut d);
        for i in 495..500u32 {
            let key = [b'k', (i % 5) as u8];
            assert_eq!(s.get(&key), Some(&i.to_le_bytes()[..]));
        }
        assert!(!Store::open(&mut d).put(&mut d, b"big", &[1; 9000]));
    }

    /// Cut power after every possible sector write. Each acknowledged value
    /// must survive, and an unacknowledged one must be old or new, never torn.
    #[test]
    fn power_loss_at_any_point() {
        for budget in 0..260 {
            let mut d = disk(24);
            d.1 = budget;
            let mut s = Store::open(&mut d);
            let (mut acked, mut tried) = (None, None);
            for i in 0..80u32 {
                let value = [i as u8; 700];
                tried = Some(value);
                if !s.put(&mut d, b"k", &value) {
                    break;
                }
                acked = Some(value);
                if !s.put(&mut d, b"other", b"y") {
                    break;
                }
            }
            d.1 = usize::MAX;
            let s = Store::open(&mut d);
            let got = s.get(b"k").map(<[u8]>::to_vec);
            let ok = got == acked.map(|v| v.to_vec()) || got == tried.map(|v| v.to_vec());
            assert!(ok, "budget {budget}");
        }
    }
}
