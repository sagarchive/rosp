//! Structural bytecode verifier, run once per method before it executes.
//!
//! Checks that every instruction is complete and defined, that registers and
//! pool indices are in range, and that control flow only reaches the start of
//! an instruction. It does not track register types.

use alloc::{vec, vec::Vec};
use rosp_dex_format::{Code, DexFile};

#[derive(Clone, Copy, PartialEq)]
enum Pool {
    None,
    Str,
    Type,
    Field,
    Method,
}

/// Registers named by an instruction, as `(first, count)` runs.
type Regs = [(u32, u32); 3];

struct Insn {
    width: usize,
    regs: Regs,
    list: Vec<u32>,
    pool: (Pool, u32),
    branch: Option<i32>,
    /// Execution can continue at the next instruction.
    falls_through: bool,
}

fn decode(code: &[u16], pc: usize) -> Option<Insn> {
    use Pool::*;
    let unit = |i: usize| code.get(pc + i).copied();
    let u32_at = |i: usize| Some(unit(i)? as u32 | (unit(i + 1)? as u32) << 16);
    let op = code[pc] as u8;
    let aa = (code[pc] >> 8) as u32;
    let (a, b) = (aa & 0xF, aa >> 4);
    let mut insn = Insn {
        width: 1,
        regs: [(0, 0); 3],
        list: Vec::new(),
        pool: (None, 0),
        branch: Option::None,
        falls_through: true,
    };
    // Register count of an operand: two for long and double.
    let w = |wide: bool| if wide { 2 } else { 1 };
    match op {
        0x00 | 0x0e => insn.falls_through = op == 0,
        0x01 | 0x04 | 0x07 => insn.regs = [(a, w(op == 4)), (b, w(op == 4)), (0, 0)],
        0x02 | 0x05 | 0x08 => {
            insn.width = 2;
            insn.regs = [(aa, w(op == 5)), (unit(1)? as u32, w(op == 5)), (0, 0)];
        }
        0x03 | 0x06 | 0x09 => {
            insn.width = 3;
            insn.regs = [
                (unit(1)? as u32, w(op == 6)),
                (unit(2)? as u32, w(op == 6)),
                (0, 0),
            ];
        }
        0x0a..=0x0d | 0x0f..=0x11 | 0x1d | 0x1e | 0x27 => {
            insn.regs[0] = (aa, w(op == 0x0b || op == 0x10));
            insn.falls_through = !matches!(op, 0x0f..=0x11 | 0x27);
        }
        0x12 => insn.regs[0] = (a, 1),
        0x13 | 0x15 | 0x16 | 0x19 => {
            insn.width = 2;
            insn.regs[0] = (aa, w(op == 0x16 || op == 0x19));
        }
        0x14 | 0x17 => {
            insn.width = 3;
            insn.regs[0] = (aa, w(op == 0x17));
        }
        0x18 => {
            insn.width = 5;
            insn.regs[0] = (aa, 2);
        }
        0x1a | 0x1c | 0x1f | 0x22 => {
            insn.width = 2;
            insn.regs[0] = (aa, 1);
            insn.pool = (if op == 0x1a { Str } else { Type }, unit(1)? as u32);
        }
        0x1b => {
            insn.width = 3;
            insn.regs[0] = (aa, 1);
            insn.pool = (Str, u32_at(1)?);
        }
        0x20 | 0x23 => {
            insn.width = 2;
            insn.regs = [(a, 1), (b, 1), (0, 0)];
            insn.pool = (Type, unit(1)? as u32);
        }
        0x21 => insn.regs = [(a, 1), (b, 1), (0, 0)],
        0x24 | 0x6e..=0x72 => {
            insn.width = 3;
            insn.pool = (if op == 0x24 { Type } else { Method }, unit(1)? as u32);
            if b > 5 {
                return Option::None;
            }
            let c = unit(2)? as u32;
            insn.list = [c & 0xF, c >> 4 & 0xF, c >> 8 & 0xF, c >> 12, a][..b as usize].to_vec();
        }
        0x25 | 0x74..=0x78 => {
            insn.width = 3;
            insn.pool = (if op == 0x25 { Type } else { Method }, unit(1)? as u32);
            insn.regs[0] = (unit(2)? as u32, aa);
        }
        0x26 | 0x2b | 0x2c => {
            insn.width = 3;
            insn.regs[0] = (aa, 1);
        }
        0x28 => {
            insn.branch = Some(aa as i8 as i32);
            insn.falls_through = false;
        }
        0x29 => {
            insn.width = 2;
            insn.branch = Some(unit(1)? as i16 as i32);
            insn.falls_through = false;
        }
        0x2a => {
            insn.width = 3;
            insn.branch = Some(u32_at(1)? as i32);
            insn.falls_through = false;
        }
        0x2d..=0x31 => {
            insn.width = 2;
            let (c, n) = (unit(1)? as u32, w(op >= 0x2f));
            insn.regs = [(aa, 1), (c & 0xFF, n), (c >> 8, n)];
        }
        0x32..=0x37 => {
            insn.width = 2;
            insn.regs = [(a, 1), (b, 1), (0, 0)];
            insn.branch = Some(unit(1)? as i16 as i32);
        }
        0x38..=0x3d => {
            insn.width = 2;
            insn.regs[0] = (aa, 1);
            insn.branch = Some(unit(1)? as i16 as i32);
        }
        0x44..=0x51 => {
            insn.width = 2;
            let c = unit(1)? as u32;
            insn.regs = [
                (aa, w(op == 0x45 || op == 0x4c)),
                (c & 0xFF, 1),
                (c >> 8, 1),
            ];
        }
        0x52..=0x5f => {
            insn.width = 2;
            insn.regs = [(a, w(op == 0x53 || op == 0x5a)), (b, 1), (0, 0)];
            insn.pool = (Field, unit(1)? as u32);
        }
        0x60..=0x6d => {
            insn.width = 2;
            insn.regs[0] = (aa, w(op == 0x61 || op == 0x68));
            insn.pool = (Field, unit(1)? as u32);
        }
        0x7b..=0x8f => {
            let from = matches!(op, 0x7d | 0x7e | 0x80 | 0x84..=0x86 | 0x8a..=0x8c);
            let to = matches!(
                op,
                0x7d | 0x7e | 0x80 | 0x81 | 0x83 | 0x86 | 0x88 | 0x89 | 0x8b
            );
            insn.regs = [(a, w(to)), (b, w(from)), (0, 0)];
        }
        0x90..=0xaf => {
            insn.width = 2;
            let c = unit(1)? as u32;
            let wide = matches!(op, 0x9b..=0xa5 | 0xab..=0xaf);
            let shift = matches!(op, 0xa3..=0xa5);
            insn.regs = [
                (aa, w(wide)),
                (c & 0xFF, w(wide)),
                (c >> 8, w(wide && !shift)),
            ];
        }
        0xb0..=0xcf => {
            let wide = matches!(op, 0xbb..=0xc5 | 0xcb..=0xcf);
            let shift = matches!(op, 0xc3..=0xc5);
            insn.regs = [(a, w(wide)), (b, w(wide && !shift)), (0, 0)];
        }
        0xd0..=0xd7 => {
            insn.width = 2;
            insn.regs = [(a, 1), (b, 1), (0, 0)];
        }
        0xd8..=0xe2 => {
            insn.width = 2;
            insn.regs = [(aa, 1), (unit(1)? as u32 & 0xFF, 1), (0, 0)];
        }
        _ => return Option::None,
    }
    unit(insn.width - 1)?;
    Some(insn)
}

/// Size in code units of the payload pseudo-instruction at `pc`, if there is one.
fn payload_width(code: &[u16], pc: usize) -> Option<usize> {
    let count = *code.get(pc + 1)? as usize;
    match code[pc] {
        0x0100 => Some(count * 2 + 4),
        0x0200 => Some(count * 4 + 2),
        0x0300 => {
            let len = *code.get(pc + 2)? as usize | (*code.get(pc + 3)? as usize) << 16;
            Some(count.checked_mul(len)?.div_ceil(2) + 4)
        }
        _ => None,
    }
}

/// Target of `base + offset`, if it lies inside the method.
pub fn target(base: usize, offset: i32, len: usize) -> Option<usize> {
    let at = base as i64 + offset as i64;
    (0..len as i64).contains(&at).then_some(at as usize)
}

pub fn verify(dex: &DexFile, code: &Code) -> Result<(), &'static str> {
    let insns = &code.insns[..];
    let len = insns.len();
    if len == 0 {
        return Err("method has no code");
    }
    let mut starts = vec![false; len];
    // `(from, to)`, in order of `from`.
    let mut edges: Vec<(usize, usize)> = Vec::new();
    let mut pc = 0;
    while pc < len {
        if insns[pc] & 0xFF == 0 && insns[pc] != 0 {
            pc += payload_width(insns, pc).ok_or("malformed payload")?;
            if pc > len {
                return Err("payload runs past the end");
            }
            continue;
        }
        let insn = decode(insns, pc).ok_or("undefined or truncated instruction")?;
        starts[pc] = true;
        let limit = code.registers_size as u32;
        let in_range = |(first, n): (u32, u32)| n == 0 || first + n <= limit;
        if !insn.regs.iter().all(|r| in_range(*r)) || !insn.list.iter().all(|r| in_range((*r, 1))) {
            return Err("register out of range");
        }
        let (pool, index) = insn.pool;
        let pool_len = match pool {
            Pool::None => u32::MAX as usize,
            Pool::Str => dex.strings.len(),
            Pool::Type => dex.types.len(),
            Pool::Field => dex.fields.len(),
            Pool::Method => dex.methods.len(),
        };
        if index as usize >= pool_len {
            return Err("pool index out of range");
        }
        if let Some(offset) = insn.branch {
            edges.push((pc, target(pc, offset, len).ok_or("branch out of range")?));
        }
        if matches!(insns[pc] as u8, 0x26 | 0x2b | 0x2c) {
            let offset = insns[pc + 1] as u32 | (insns[pc + 2] as u32) << 16;
            let data = target(pc, offset as i32, len).ok_or("payload out of range")?;
            let ident = match insns[pc] as u8 {
                0x26 => 0x0300,
                0x2b => 0x0100,
                _ => 0x0200,
            };
            let width = payload_width(insns, data).ok_or("malformed payload")?;
            if insns[data] != ident || data + width > len {
                return Err("wrong or truncated payload");
            }
            if ident != 0x0300 {
                let count = insns[data + 1] as usize;
                let first = data + if ident == 0x0100 { 4 } else { 2 + count * 2 };
                for i in 0..count {
                    let at = first + i * 2;
                    let offset = insns[at] as u32 | (insns[at + 1] as u32) << 16;
                    let to = target(pc, offset as i32, len).ok_or("switch out of range")?;
                    edges.push((pc, to));
                }
            }
        }
        if insn.falls_through {
            edges.push((pc, pc + insn.width));
        }
        pc += insn.width;
    }
    // Only reachable code matters: compilers pad with an unreachable `nop` that
    // would otherwise appear to fall into a payload.
    let mut work = vec![0];
    for t in &code.tries {
        work.extend(t.catches.iter().map(|c| c.address as usize));
        work.extend(t.catch_all.map(|a| a as usize));
    }
    let mut seen = vec![false; len];
    while let Some(at) = work.pop() {
        if starts.get(at) != Some(&true) {
            return Err("control flow leaves the instruction stream");
        }
        if core::mem::replace(&mut seen[at], true) {
            continue;
        }
        let first = edges.partition_point(|(from, _)| *from < at);
        let next = edges[first..].iter().take_while(|(from, _)| *from == at);
        work.extend(next.map(|(_, to)| *to));
    }
    Ok(())
}
