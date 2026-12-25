//! Bounds-checked little-endian reader shared by the parsers in this crate.

use rosp_contracts::{Result, RospError};

pub fn invalid(field: &'static str, reason: &'static str) -> RospError {
    RospError::Invalid { field, reason }
}

pub fn window(data: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    let end = at
        .checked_add(len)
        .ok_or(invalid("offset", "arithmetic overflow"))?;
    data.get(at..end).ok_or(RospError::Truncated {
        expected: end,
        found: data.len(),
    })
}

pub fn u8_at(data: &[u8], at: usize) -> Result<u8> {
    Ok(window(data, at, 1)?[0])
}

pub fn u16_at(data: &[u8], at: usize) -> Result<u16> {
    let b = window(data, at, 2)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

pub fn u32_at(data: &[u8], at: usize) -> Result<u32> {
    let b = window(data, at, 4)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub fn u64_at(data: &[u8], at: usize) -> Result<u64> {
    let (lo, hi) = (u32_at(data, at)?, u32_at(data, at + 4)?);
    Ok(lo as u64 | (hi as u64) << 32)
}

/// Split a `u32` length-prefixed value off the front of `data`.
pub fn take_prefixed<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let len = u32_at(data, 0)? as usize;
    let value = window(data, 4, len)?;
    *data = &data[4 + len..];
    Ok(value)
}
