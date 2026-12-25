//! ZIP container: central directory, stored and deflated entries, CRC-32.

use crate::bytes::{invalid, u16_at, u32_at, window};
use alloc::{string::String, vec::Vec};
use rosp_contracts::{Result, RospError};

const LOCAL_SIG: u32 = 0x0403_4b50;
const CENTRAL_SIG: u32 = 0x0201_4b50;
const EOCD_SIG: u32 = 0x0605_4b50;
const EOCD_SIZE: usize = 22;
const CENTRAL_SIZE: usize = 46;
const LOCAL_SIZE: usize = 30;

/// Largest entry this parser will inflate.
pub const MAX_ENTRY: usize = 64 << 20;

/// One entry of the central directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub method: u16,
    pub crc32: u32,
    pub compressed_size: u32,
    pub uncompressed_size: u32,
    pub local_header_offset: u32,
}

/// A ZIP file borrowed from memory.
#[derive(Debug, Clone)]
pub struct Zip<'a> {
    data: &'a [u8],
    pub entries: Vec<Entry>,
    pub(crate) central_dir: usize,
    pub(crate) eocd: usize,
}

impl<'a> Zip<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        let eocd = find_eocd(data)?;
        let total = u16_at(data, eocd + 10)?;
        let size = u32_at(data, eocd + 12)? as usize;
        let central_dir = u32_at(data, eocd + 16)? as usize;
        // Anything between the directory and its end record would be data that
        // neither the entry list nor a signature check accounts for.
        if central_dir.checked_add(size) != Some(eocd) {
            return Err(invalid(
                "eocd",
                "central directory does not end at the EOCD",
            ));
        }

        let dir = &data[..eocd];
        let mut entries: Vec<Entry> = Vec::new();
        let mut at = central_dir;
        for _ in 0..total {
            let head = window(dir, at, CENTRAL_SIZE)?;
            if u32_at(head, 0)? != CENTRAL_SIG {
                return Err(invalid("central_directory", "bad entry signature"));
            }
            let name_len = u16_at(head, 28)? as usize;
            let name = core::str::from_utf8(window(dir, at + CENTRAL_SIZE, name_len)?)
                .map_err(|_| invalid("entry_name", "not UTF-8"))?;
            // Two entries with one name let different parsers see different files.
            if entries.iter().any(|e| e.name == name) {
                return Err(invalid("entry_name", "duplicate entry"));
            }
            if name.starts_with('/') || name.split('/').any(|part| part == "..") {
                return Err(invalid("entry_name", "path escapes the archive"));
            }
            entries.push(Entry {
                name: name.into(),
                method: u16_at(head, 10)?,
                crc32: u32_at(head, 16)?,
                compressed_size: u32_at(head, 20)?,
                uncompressed_size: u32_at(head, 24)?,
                local_header_offset: u32_at(head, 42)?,
            });
            at += CENTRAL_SIZE + name_len + u16_at(head, 30)? as usize + u16_at(head, 32)? as usize;
        }
        if at != eocd {
            return Err(invalid("central_directory", "size does not match entries"));
        }
        Ok(Zip {
            data,
            entries,
            central_dir,
            eocd,
        })
    }

    pub fn entry(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// Read and verify one entry by name. `None` if there is no such entry.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        self.entry(name).map(|e| self.read_entry(e)).transpose()
    }

    fn raw(&self, entry: &Entry) -> Result<&'a [u8]> {
        let at = entry.local_header_offset as usize;
        let files = &self.data[..self.central_dir];
        let head = window(files, at, LOCAL_SIZE)?;
        if u32_at(head, 0)? != LOCAL_SIG {
            return Err(invalid("local_header", "bad signature"));
        }
        let name_len = u16_at(head, 26)? as usize;
        if window(files, at + LOCAL_SIZE, name_len)? != entry.name.as_bytes() {
            return Err(invalid("local_header", "name differs from the directory"));
        }
        let start = at + LOCAL_SIZE + name_len + u16_at(head, 28)? as usize;
        window(files, start, entry.compressed_size as usize)
    }

    /// Borrow the bytes of an entry that is stored uncompressed, without
    /// checking its CRC.
    pub fn stored(&self, entry: &Entry) -> Result<&'a [u8]> {
        if entry.method != 0 || entry.compressed_size != entry.uncompressed_size {
            return Err(invalid("entry", "is compressed"));
        }
        self.raw(entry)
    }

    pub fn read_entry(&self, entry: &Entry) -> Result<Vec<u8>> {
        let raw = self.raw(entry)?;
        let size = entry.uncompressed_size as usize;
        if size > MAX_ENTRY {
            return Err(invalid("uncompressed_size", "entry is too large"));
        }
        let out = match entry.method {
            0 => raw.to_vec(),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(raw, size)
                .map_err(|_| invalid("deflate", "corrupt or longer than declared"))?,
            _ => {
                return Err(RospError::Unsupported {
                    subsystem: "zip",
                    detail: "compression method",
                });
            }
        };
        if out.len() != size {
            return Err(invalid("uncompressed_size", "does not match the data"));
        }
        if crc32(&out) != entry.crc32 {
            return Err(invalid("crc32", "mismatch"));
        }
        Ok(out)
    }
}

fn find_eocd(data: &[u8]) -> Result<usize> {
    let last = data
        .len()
        .checked_sub(EOCD_SIZE)
        .ok_or(RospError::Truncated {
            expected: EOCD_SIZE,
            found: data.len(),
        })?;
    // The record is followed only by its comment, whose length must fit exactly.
    (last.saturating_sub(u16::MAX as usize)..=last)
        .rev()
        .find(|&at| {
            u32_at(data, at) == Ok(EOCD_SIG) && u16_at(data, at + 20) == Ok((last - at) as u16)
        })
        .ok_or(invalid("eocd", "end of central directory not found"))
}

/// CRC-32 (IEEE 802.3), as used by ZIP.
pub fn crc32(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut bit = 0;
            while bit < 8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                bit += 1;
            }
            table[i] = c;
            i += 1;
        }
        table
    };
    !data.iter().fold(!0, |crc, &b| {
        TABLE[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8)
    })
}
