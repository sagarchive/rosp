//! The bytecode interpreter.

use crate::heap::{Array, Payload, Ref};
use crate::verify::target;
use crate::vm::{ClassId, Trap, Vm, VmResult, wide};
use alloc::{format, vec::Vec};
use rosp_dex_format::Code;

const AIOOBE: &str = "Ljava/lang/ArrayIndexOutOfBoundsException;";

/// One activation. Registers live at `base..` on the shared stack.
struct Frame<'a> {
    class: ClassId,
    dex: usize,
    insns: &'a [u16],
    base: usize,
    pc: usize,
    result: u64,
    exception: Ref,
}

impl Frame<'_> {
    fn unit(&self, i: usize) -> u16 {
        self.insns[self.pc + i]
    }

    fn long(&self, i: usize) -> u32 {
        self.unit(i) as u32 | (self.unit(i + 1) as u32) << 16
    }
}

fn long(insns: &[u16], at: usize) -> u32 {
    insns[at] as u32 | (insns[at + 1] as u32) << 16
}

/// Integer operations that cannot fail, numbered as in `Vm::int_op`.
#[inline(always)]
fn simple(op: u8, a: u32, b: u32) -> u32 {
    match op {
        0 => a.wrapping_add(b),
        1 => a.wrapping_sub(b),
        2 => a.wrapping_mul(b),
        5 => a & b,
        _ => a ^ b,
    }
}

fn f32_of(v: u32) -> f32 {
    f32::from_bits(v)
}

fn f64_of(v: u64) -> f64 {
    f64::from_bits(v)
}

/// `cmpl`/`cmpg`: they differ only in the answer when an operand is NaN.
fn compare<T: PartialOrd>(a: T, b: T, unordered: i32) -> u32 {
    match a.partial_cmp(&b) {
        Some(order) => order as i32 as u32,
        None => unordered as u32,
    }
}

impl Vm {
    #[inline(always)]
    fn r(&self, f: &Frame, reg: usize) -> u32 {
        self.stack[f.base + reg]
    }

    fn rw(&self, f: &Frame, reg: usize) -> u64 {
        wide(self.r(f, reg), self.r(f, reg + 1))
    }

    #[inline(always)]
    fn set(&mut self, f: &Frame, reg: usize, v: u32) {
        self.stack[f.base + reg] = v;
    }

    fn set_wide(&mut self, f: &Frame, reg: usize, v: u64) {
        self.set(f, reg, v as u32);
        self.set(f, reg + 1, (v >> 32) as u32);
    }

    pub(crate) fn execute(
        &mut self,
        class: ClassId,
        dex: usize,
        code: &Code,
        base: usize,
    ) -> VmResult<u64> {
        let mut f = Frame {
            class,
            dex,
            insns: &code.insns,
            base,
            pc: 0,
            result: 0,
            exception: 0,
        };
        loop {
            let trap = match self.run(&mut f) {
                Ok(value) => return Ok(value),
                Err(trap) => trap,
            };
            let Trap::Throw(exception) = trap else {
                return Err(trap);
            };
            // Resolving catch types can load classes; keep the exception alive.
            self.pin(exception);
            match self.handler(&f, code, exception)? {
                Some(pc) => {
                    f.pc = pc;
                    f.exception = exception;
                }
                None => return Err(trap),
            }
        }
    }

    /// First handler covering `pc` that accepts the exception.
    fn handler(&mut self, f: &Frame, code: &Code, exception: Ref) -> VmResult<Option<usize>> {
        let Some(thrown) = self.heap.get(exception).map(|o| o.class) else {
            return Ok(None);
        };
        let pc = f.pc as u32;
        for t in &code.tries {
            if pc < t.start_addr || pc >= t.start_addr + t.insn_count as u32 {
                continue;
            }
            for c in &t.catches {
                // A catch type this runtime lacks cannot match.
                if let Ok(class) = self.dex_type(f.dex, c.type_idx as usize)
                    && self.is_subclass(thrown, class)
                {
                    return Ok(Some(c.address as usize));
                }
            }
            return Ok(t.catch_all.map(|a| a as usize));
        }
        Ok(None)
    }

    fn array(&mut self, at: Ref) -> VmResult<&mut Array> {
        if !matches!(self.heap.get(at), Some(o) if matches!(o.payload, Payload::Array(_))) {
            return Err(self.null("array"));
        }
        match &mut self.object(at)?.payload {
            Payload::Array(a) => Ok(a),
            _ => Err(Trap::Exit(134)),
        }
    }

    fn array_get(&mut self, at: Ref, index: u32) -> VmResult<u64> {
        let array = self.array(at)?;
        let len = array.len();
        match array.get(index as usize) {
            Some(v) => Ok(v),
            None => Err(self.bounds(AIOOBE, index as i32 as i64, len)),
        }
    }

    fn array_set(&mut self, at: Ref, index: u32, v: u64) -> VmResult<()> {
        let array = self.array(at)?;
        let len = array.len();
        match array.set(index as usize, v) {
            Some(()) => Ok(()),
            None => Err(self.bounds(AIOOBE, index as i32 as i64, len)),
        }
    }

    fn store_check(&mut self, array: Ref, value: Ref) -> VmResult<()> {
        let (Some(a), Some(v)) = (self.class_of(array), self.heap.get(value)) else {
            return Ok(());
        };
        match a.element {
            Some(element) if !self.is_subclass(v.class, element) => {
                let name = self.java_name(v.class);
                Err(self.throw("Ljava/lang/ArrayStoreException;", &name))
            }
            _ => Ok(()),
        }
    }

    fn div_int(&mut self, a: u32, b: u32, rem: bool) -> VmResult<u32> {
        let (a, b) = (a as i32, b as i32);
        if b == 0 {
            return Err(self.throw("Ljava/lang/ArithmeticException;", "/ by zero"));
        }
        Ok(if rem {
            a.wrapping_rem(b)
        } else {
            a.wrapping_div(b)
        } as u32)
    }

    fn int_op(&mut self, op: u8, a: u32, b: u32) -> VmResult<u32> {
        Ok(match op {
            0 => a.wrapping_add(b),
            1 => a.wrapping_sub(b),
            2 => a.wrapping_mul(b),
            3 | 4 => self.div_int(a, b, op == 4)?,
            5 => a & b,
            6 => a | b,
            7 => a ^ b,
            8 => a.wrapping_shl(b),
            9 => (a as i32).wrapping_shr(b) as u32,
            _ => a.wrapping_shr(b),
        })
    }

    fn long_op(&mut self, op: u8, a: u64, b: u64) -> VmResult<u64> {
        Ok(match op {
            0 => a.wrapping_add(b),
            1 => a.wrapping_sub(b),
            2 => a.wrapping_mul(b),
            3 | 4 if b == 0 => {
                return Err(self.throw("Ljava/lang/ArithmeticException;", "/ by zero"));
            }
            3 => (a as i64).wrapping_div(b as i64) as u64,
            4 => (a as i64).wrapping_rem(b as i64) as u64,
            5 => a & b,
            6 => a | b,
            7 => a ^ b,
            8 => a.wrapping_shl(b as u32),
            9 => (a as i64).wrapping_shr(b as u32) as u64,
            _ => a.wrapping_shr(b as u32),
        })
    }

    fn unary(&mut self, f: &Frame, op: u8, a: usize, b: usize) {
        let (x, w) = (self.r(f, b), |vm: &Vm| vm.rw(f, b));
        let narrow = match op {
            0x7b => (x as i32).wrapping_neg() as u32,
            0x7c => !x,
            0x7f => (-f32_of(x)).to_bits(),
            0x82 => (x as i32 as f32).to_bits(),
            0x84 => w(self) as u32,
            0x85 => (w(self) as i64 as f32).to_bits(),
            // `as` saturates and maps NaN to zero, exactly as Java requires.
            0x87 => f32_of(x) as i32 as u32,
            0x8a => f64_of(w(self)) as i32 as u32,
            0x8c => (f64_of(w(self)) as f32).to_bits(),
            0x8d => x as i8 as i32 as u32,
            0x8e => x as u16 as u32,
            0x8f => x as i16 as i32 as u32,
            _ => {
                let v = match op {
                    0x7d => (w(self) as i64).wrapping_neg() as u64,
                    0x7e => !w(self),
                    0x80 => (-f64_of(w(self))).to_bits(),
                    0x81 => x as i32 as i64 as u64,
                    0x83 => (x as i32 as f64).to_bits(),
                    0x86 => (w(self) as i64 as f64).to_bits(),
                    0x88 => f32_of(x) as i64 as u64,
                    0x89 => (f32_of(x) as f64).to_bits(),
                    _ => f64_of(w(self)) as i64 as u64,
                };
                return self.set_wide(f, a, v);
            }
        };
        self.set(f, a, narrow);
    }

    /// Binary operation numbered as in `0x90..=0xaf`, on registers.
    fn binary(&mut self, f: &Frame, op: u8, a: usize, b: usize, c: usize) -> VmResult<()> {
        match op {
            0x90..=0x9a => {
                let v = self.int_op(op - 0x90, self.r(f, b), self.r(f, c))?;
                self.set(f, a, v);
            }
            0x9b..=0xa5 => {
                // Shift distances are ints.
                let rhs = if op >= 0xa3 {
                    self.r(f, c) as u64
                } else {
                    self.rw(f, c)
                };
                let v = self.long_op(op - 0x9b, self.rw(f, b), rhs)?;
                self.set_wide(f, a, v);
            }
            0xa6..=0xaa => {
                let (x, y) = (f32_of(self.r(f, b)), f32_of(self.r(f, c)));
                let v = match op - 0xa6 {
                    0 => x + y,
                    1 => x - y,
                    2 => x * y,
                    3 => x / y,
                    _ => x % y,
                };
                self.set(f, a, v.to_bits());
            }
            _ => {
                let (x, y) = (f64_of(self.rw(f, b)), f64_of(self.rw(f, c)));
                let v = match op - 0xab {
                    0 => x + y,
                    1 => x - y,
                    2 => x * y,
                    3 => x / y,
                    _ => x % y,
                };
                self.set_wide(f, a, v.to_bits());
            }
        }
        Ok(())
    }

    fn invoke_op(&mut self, f: &mut Frame, op: u8) -> VmResult<()> {
        let idx = f.unit(1) as usize;
        let (count, mut words) = ((f.unit(0) >> 8) as usize, [0u32; 5]);
        let first = f.unit(2) as usize;
        let ranged;
        let args: &[u32] = if op >= 0x74 {
            ranged = self.stack[f.base + first..f.base + first + count].to_vec();
            &ranged
        } else {
            let regs = [
                first & 0xF,
                first >> 4 & 0xF,
                first >> 8 & 0xF,
                first >> 12,
                count & 0xF,
            ];
            let count = count >> 4;
            for (word, reg) in words.iter_mut().zip(&regs[..count]) {
                *word = self.r(f, *reg);
            }
            &words[..count]
        };
        let kind = if op >= 0x74 { op - 0x74 } else { op - 0x6e };
        if args.len() != self.arg_count(f.dex, idx, kind == 3) {
            return Err(self.throw("Ljava/lang/VerifyError;", "argument count"));
        }
        let method = match kind {
            0 | 4 => self.resolve_virtual(f.dex, idx, args[0])?,
            1 => {
                let superclass = self.classes[f.class as usize].superclass;
                self.resolve_direct(f.dex, idx, superclass)?
            }
            _ => self.resolve_direct(f.dex, idx, None)?,
        };
        if kind != 3 && self.heap.get(args[0]).is_none() {
            return Err(self.null("receiver"));
        }
        f.result = self.invoke(&method, args)?;
        Ok(())
    }

    fn filled_array(&mut self, f: &mut Frame, op: u8) -> VmResult<()> {
        let class = self.dex_type(f.dex, f.unit(1) as usize)?;
        let (count, first) = ((f.unit(0) >> 8) as usize, f.unit(2) as usize);
        let values: Vec<u32> = if op == 0x25 {
            (first..first + count).map(|r| self.r(f, r)).collect()
        } else {
            let regs = [
                first & 0xF,
                first >> 4 & 0xF,
                first >> 8 & 0xF,
                first >> 12,
                count & 0xF,
            ];
            regs[..count >> 4].iter().map(|r| self.r(f, *r)).collect()
        };
        if self.classes[class as usize].element.is_none() {
            return Err(self.throw("Ljava/lang/VerifyError;", "not an array type"));
        }
        self.safepoint();
        let at = self.new_array(class, values.len() as i32)?;
        for (i, v) in values.into_iter().enumerate() {
            self.array_set(at, i as u32, v as u64)?;
        }
        f.result = at as u64;
        Ok(())
    }

    fn fill_array(&mut self, f: &Frame, at: Ref) -> VmResult<()> {
        let data = target(f.pc, f.long(1) as i32, f.insns.len()).unwrap_or(0);
        let width = f.insns[data + 1] as usize;
        let count = f.insns[data + 2] as usize | (f.insns[data + 3] as usize) << 16;
        let byte = |i: usize| (f.insns[data + 4 + i / 2] >> (8 * (i % 2))) as u8 as u64;
        for i in 0..count {
            let v = (0..width.min(8)).fold(0, |v, b| v | byte(i * width + b) << (8 * b));
            self.array_set(at, i as u32, v)?;
        }
        Ok(())
    }

    /// Take a branch. Loops only turn on backward branches, so those are where
    /// the step limit is checked.
    #[inline(always)]
    fn jump(&mut self, f: &Frame, offset: i32) -> VmResult<usize> {
        if offset <= 0 {
            self.step()?;
        }
        // The verifier proved every target valid; the fallback is unreachable.
        Ok(target(f.pc, offset, f.insns.len()).unwrap_or(f.pc))
    }

    fn switch(&mut self, f: &Frame, op: u8, key: i32) -> VmResult<usize> {
        let data = target(f.pc, f.long(1) as i32, f.insns.len()).unwrap_or(0);
        let count = f.insns[data + 1] as usize;
        let word = |at: usize| (f.insns[at] as u32 | (f.insns[at + 1] as u32) << 16) as i32;
        let hit = if op == 0x2b {
            let i = key.wrapping_sub(word(data + 2)) as u32 as usize;
            (i < count).then(|| word(data + 4 + i * 2))
        } else {
            (0..count)
                .find(|i| word(data + 2 + i * 2) == key)
                .map(|i| word(data + 2 + (count + i) * 2))
        };
        match hit {
            Some(offset) => self.jump(f, offset),
            None => Ok(f.pc + 3),
        }
    }

    fn run(&mut self, f: &mut Frame) -> VmResult<u64> {
        let insns = f.insns;
        // The program counter lives in a local; `f.pc` is the copy that helpers
        // and exception handling see.
        let mut pc = f.pc;
        loop {
            f.pc = pc;
            let unit = insns[pc];
            let op = unit as u8;
            let aa = (unit >> 8) as usize;
            let (a, b) = (aa & 0xF, aa >> 4);
            // Each arm yields the instruction's width, or jumps and continues.
            let width = match op {
                0x00 => 1,
                0x01 | 0x07 => {
                    self.set(f, a, self.r(f, b));
                    1
                }
                0x02 | 0x08 => {
                    self.set(f, aa, self.r(f, insns[pc + 1] as usize));
                    2
                }
                0x03 | 0x09 => {
                    self.set(f, insns[pc + 1] as usize, self.r(f, insns[pc + 2] as usize));
                    3
                }
                0x04 => {
                    self.set_wide(f, a, self.rw(f, b));
                    1
                }
                0x05 => {
                    self.set_wide(f, aa, self.rw(f, insns[pc + 1] as usize));
                    2
                }
                0x06 => {
                    self.set_wide(
                        f,
                        insns[pc + 1] as usize,
                        self.rw(f, insns[pc + 2] as usize),
                    );
                    3
                }
                0x0a | 0x0c => {
                    self.set(f, aa, f.result as u32);
                    1
                }
                0x0b => {
                    self.set_wide(f, aa, f.result);
                    1
                }
                0x0d => {
                    self.set(f, aa, f.exception);
                    1
                }
                0x0e => return Ok(0),
                0x0f | 0x11 => return Ok(self.r(f, aa) as u64),
                0x10 => return Ok(self.rw(f, aa)),
                0x12 => {
                    self.set(f, a, ((unit as i16) >> 12) as i32 as u32);
                    1
                }
                0x13 => {
                    self.set(f, aa, insns[pc + 1] as i16 as i32 as u32);
                    2
                }
                0x14 => {
                    self.set(f, aa, long(insns, pc + 1));
                    3
                }
                0x15 => {
                    self.set(f, aa, (insns[pc + 1] as u32) << 16);
                    2
                }
                0x16 => {
                    self.set_wide(f, aa, insns[pc + 1] as i16 as i64 as u64);
                    2
                }
                0x17 => {
                    self.set_wide(f, aa, long(insns, pc + 1) as i32 as i64 as u64);
                    3
                }
                0x18 => {
                    self.set_wide(f, aa, wide(long(insns, pc + 1), long(insns, pc + 3)));
                    5
                }
                0x19 => {
                    self.set_wide(f, aa, (insns[pc + 1] as u64) << 48);
                    2
                }
                0x1a | 0x1b => {
                    let idx = if op == 0x1a {
                        insns[pc + 1] as u32
                    } else {
                        long(insns, pc + 1)
                    };
                    let s = self.dex_string(f.dex, idx as usize)?;
                    self.set(f, aa, s);
                    if op == 0x1a { 2 } else { 3 }
                }
                0x1c => {
                    let class = self.dex_type(f.dex, insns[pc + 1] as usize)?;
                    let object = self.class_object(class)?;
                    self.set(f, aa, object);
                    2
                }
                // One thread per VM: a monitor can never be contended.
                0x1d | 0x1e => {
                    if self.r(f, aa) == 0 {
                        return Err(self.null("monitor"));
                    }
                    1
                }
                0x1f => {
                    let target = self.dex_type(f.dex, insns[pc + 1] as usize)?;
                    if let Some(class) = self.heap.get(self.r(f, aa)).map(|o| o.class)
                        && !self.is_subclass(class, target)
                    {
                        let message = format!(
                            "{} cannot be cast to {}",
                            self.java_name(class),
                            self.java_name(target)
                        );
                        return Err(self.throw("Ljava/lang/ClassCastException;", &message));
                    }
                    2
                }
                0x20 => {
                    let target = self.dex_type(f.dex, insns[pc + 1] as usize)?;
                    let object = self.heap.get(self.r(f, b));
                    let is = object.is_some_and(|o| self.is_subclass(o.class, target));
                    self.set(f, a, is as u32);
                    2
                }
                0x21 => {
                    let len = self.array(self.r(f, b))?.len();
                    self.set(f, a, len as u32);
                    1
                }
                0x22 => {
                    let class = self.dex_type(f.dex, insns[pc + 1] as usize)?;
                    self.ensure_init(class)?;
                    self.safepoint();
                    let at = self.instance(class)?;
                    self.set(f, aa, at);
                    2
                }
                0x23 => {
                    let class = self.dex_type(f.dex, insns[pc + 1] as usize)?;
                    self.safepoint();
                    let at = self.new_array(class, self.r(f, b) as i32)?;
                    self.set(f, a, at);
                    2
                }
                0x24 | 0x25 => {
                    self.filled_array(f, op)?;
                    3
                }
                0x26 => {
                    self.fill_array(f, self.r(f, aa))?;
                    3
                }
                0x27 => {
                    let at = self.r(f, aa);
                    if self.heap.get(at).is_none() {
                        return Err(self.null("throw"));
                    }
                    self.record_trace();
                    return Err(Trap::Throw(at));
                }
                0x28 => {
                    pc = self.jump(f, aa as i8 as i32)?;
                    continue;
                }
                0x29 => {
                    pc = self.jump(f, insns[pc + 1] as i16 as i32)?;
                    continue;
                }
                0x2a => {
                    pc = self.jump(f, long(insns, pc + 1) as i32)?;
                    continue;
                }
                0x2b | 0x2c => {
                    let key = self.r(f, aa) as i32;
                    pc = self.switch(f, op, key)?;
                    continue;
                }
                0x2d..=0x31 => {
                    let (b, c) = (
                        (insns[pc + 1] & 0xFF) as usize,
                        (insns[pc + 1] >> 8) as usize,
                    );
                    let nan = if op & 1 == 1 { -1 } else { 1 };
                    let v = match op {
                        0x2d | 0x2e => compare(f32_of(self.r(f, b)), f32_of(self.r(f, c)), nan),
                        0x2f | 0x30 => compare(f64_of(self.rw(f, b)), f64_of(self.rw(f, c)), nan),
                        _ => compare(self.rw(f, b) as i64, self.rw(f, c) as i64, 0),
                    };
                    self.set(f, aa, v);
                    2
                }
                0x32..=0x3d => {
                    let (x, y, test) = if op < 0x38 {
                        (self.r(f, a) as i32, self.r(f, b) as i32, op - 0x32)
                    } else {
                        (self.r(f, aa) as i32, 0, op - 0x38)
                    };
                    let taken = match test {
                        0 => x == y,
                        1 => x != y,
                        2 => x < y,
                        3 => x >= y,
                        4 => x > y,
                        _ => x <= y,
                    };
                    if taken {
                        pc = self.jump(f, insns[pc + 1] as i16 as i32)?;
                        continue;
                    }
                    2
                }
                0x44..=0x4a => {
                    let (b, c) = (
                        (insns[pc + 1] & 0xFF) as usize,
                        (insns[pc + 1] >> 8) as usize,
                    );
                    let v = self.array_get(self.r(f, b), self.r(f, c))?;
                    match op {
                        0x45 => self.set_wide(f, aa, v),
                        _ => self.set(f, aa, v as u32),
                    }
                    2
                }
                0x4b..=0x51 => {
                    let (b, c) = (
                        (insns[pc + 1] & 0xFF) as usize,
                        (insns[pc + 1] >> 8) as usize,
                    );
                    let array = self.r(f, b);
                    let v = match op {
                        0x4c => self.rw(f, aa),
                        _ => self.r(f, aa) as u64,
                    };
                    if op == 0x4d {
                        self.store_check(array, v as Ref)?;
                    }
                    self.array_set(array, self.r(f, c), v)?;
                    2
                }
                0x52..=0x5f => {
                    let at = self.dex_field(f.dex, insns[pc + 1] as usize, false)?;
                    let this = self.r(f, b);
                    let store = op >= 0x59;
                    let v = match op {
                        0x5a => self.rw(f, a),
                        _ => self.r(f, a) as u64,
                    };
                    let object = self.object(this)?;
                    let Some(slot) = object.fields.get_mut(at.slot) else {
                        return Err(self.throw("Ljava/lang/VerifyError;", "field of another class"));
                    };
                    if store {
                        *slot = v;
                    } else {
                        let v = *slot;
                        match op {
                            0x53 => self.set_wide(f, a, v),
                            _ => self.set(f, a, v as u32),
                        }
                    }
                    2
                }
                0x60..=0x6d => {
                    let at = self.dex_field(f.dex, insns[pc + 1] as usize, true)?;
                    let v = match op {
                        0x68 => self.rw(f, aa),
                        _ => self.r(f, aa) as u64,
                    };
                    let Some(slot) = self.static_slot(at) else {
                        return Err(self.throw("Ljava/lang/VerifyError;", "static slot"));
                    };
                    if op >= 0x67 {
                        *slot = v;
                    } else {
                        let v = *slot;
                        match op {
                            0x61 => self.set_wide(f, aa, v),
                            _ => self.set(f, aa, v as u32),
                        }
                    }
                    2
                }
                0x6e..=0x72 | 0x74..=0x78 => {
                    self.invoke_op(f, op)?;
                    3
                }
                0x7b..=0x8f => {
                    self.unary(f, op, a, b);
                    1
                }
                // The commonest arithmetic, without the generic dispatch.
                0x90 | 0x91 | 0x92 | 0x95 | 0x97 => {
                    let operands = insns[pc + 1] as usize;
                    let (x, y) = (self.r(f, operands & 0xFF), self.r(f, operands >> 8));
                    self.set(f, aa, simple(op - 0x90, x, y));
                    2
                }
                0xb0 | 0xb1 | 0xb2 | 0xb5 | 0xb7 => {
                    let (x, y) = (self.r(f, a), self.r(f, b));
                    self.set(f, a, simple(op - 0xb0, x, y));
                    1
                }
                0xd8 => {
                    let operands = insns[pc + 1];
                    let x = self.r(f, (operands & 0xFF) as usize);
                    self.set(f, aa, x.wrapping_add((operands >> 8) as i8 as i32 as u32));
                    2
                }
                0x90..=0xaf => {
                    let (b, c) = (
                        (insns[pc + 1] & 0xFF) as usize,
                        (insns[pc + 1] >> 8) as usize,
                    );
                    self.binary(f, op, aa, b, c)?;
                    2
                }
                0xb0..=0xcf => {
                    self.binary(f, op - 0x20, a, a, b)?;
                    1
                }
                0xd0..=0xe2 => {
                    let (dst, src, lit, op) = if op < 0xd8 {
                        (a, b, insns[pc + 1] as i16 as i32 as u32, op - 0xd0)
                    } else {
                        let src = (insns[pc + 1] & 0xFF) as usize;
                        (aa, src, (insns[pc + 1] >> 8) as i8 as i32 as u32, op - 0xd8)
                    };
                    let x = self.r(f, src);
                    // Operation 1 is reverse subtraction.
                    let v = if op == 1 {
                        lit.wrapping_sub(x)
                    } else {
                        self.int_op(op, x, lit)?
                    };
                    self.set(f, dst, v);
                    2
                }
                _ => {
                    let message = format!("opcode {op:#04x}");
                    return Err(self.throw("Ljava/lang/VerifyError;", &message));
                }
            };
            pc += width;
        }
    }
}
