//! DEX (Dalvik Executable) format parser.
//!
//! Zero-panic, bounds-checked parser for DEX files supporting magic versions
//! `035`, `037`, `038`, `039`, `040`, and `041`. Version `041` uses the DEX
//! container format (0x78-byte header with `container_size` and
//! `header_offset`) and may contain several logical DEX files whose offsets
//! are all relative to the start of the container.
//!
//! Layout reference: <https://source.android.com/docs/core/runtime/dex-format>

#![no_std]

extern crate alloc;

use alloc::{string::String, vec::Vec};
use rosp_contracts::{Result, RospError};
use sha1::Digest;

const DEX_MAGIC_035: &[u8; 8] = b"dex\n035\0";
const DEX_MAGIC_037: &[u8; 8] = b"dex\n037\0";
const DEX_MAGIC_038: &[u8; 8] = b"dex\n038\0";
const DEX_MAGIC_039: &[u8; 8] = b"dex\n039\0";
const DEX_MAGIC_040: &[u8; 8] = b"dex\n040\0";
const DEX_MAGIC_041: &[u8; 8] = b"dex\n041\0";

const HEADER_SIZE_V3X: usize = 0x70;
const HEADER_SIZE_V041: usize = 0x78;
/// `NO_INDEX`: the item (superclass, source file) is absent.
pub const NO_INDEX: u32 = 0xFFFF_FFFF;

// DEX header field offsets (0x70-byte header, all little-endian u32 unless noted).
const OFF_CHECKSUM: usize = 0x08;
const OFF_SIGNATURE: usize = 0x0C;
const OFF_FILE_SIZE: usize = 0x20;
const OFF_HEADER_SIZE: usize = 0x24;
const OFF_ENDIAN_TAG: usize = 0x28;
const OFF_LINK_SIZE: usize = 0x2C;
const OFF_LINK_OFF: usize = 0x30;
const OFF_MAP_OFF: usize = 0x34;
const OFF_STRING_IDS_SIZE: usize = 0x38;
const OFF_STRING_IDS_OFF: usize = 0x3C;
const OFF_TYPE_IDS_SIZE: usize = 0x40;
const OFF_TYPE_IDS_OFF: usize = 0x44;
const OFF_PROTO_IDS_SIZE: usize = 0x48;
const OFF_PROTO_IDS_OFF: usize = 0x4C;
const OFF_FIELD_IDS_SIZE: usize = 0x50;
const OFF_FIELD_IDS_OFF: usize = 0x54;
const OFF_METHOD_IDS_SIZE: usize = 0x58;
const OFF_METHOD_IDS_OFF: usize = 0x5C;
const OFF_CLASS_DEFS_SIZE: usize = 0x60;
const OFF_CLASS_DEFS_OFF: usize = 0x64;
const OFF_DATA_SIZE: usize = 0x68;
const OFF_DATA_OFF: usize = 0x6C;

// DEX 041 container header field offsets (0x78-byte header).
const OFF_CONTAINER_SIZE: usize = 0x70;
const OFF_HEADER_OFFSET: usize = 0x74;

/// DEX file header (0x70 bytes, or 0x78 for version 041; little-endian).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub magic: [u8; 8],
    pub checksum: u32,
    pub signature: [u8; 20],
    pub file_size: u32,
    pub header_size: u32,
    pub endian_tag: u32,
    pub link_size: u32,
    pub link_off: u32,
    pub map_off: u32,
    pub string_ids_size: u32,
    pub string_ids_off: u32,
    pub type_ids_size: u32,
    pub type_ids_off: u32,
    pub proto_ids_size: u32,
    pub proto_ids_off: u32,
    pub field_ids_size: u32,
    pub field_ids_off: u32,
    pub method_ids_size: u32,
    pub method_ids_off: u32,
    pub class_defs_size: u32,
    pub class_defs_off: u32,
    pub data_size: u32,
    pub data_off: u32,
    /// Size of the whole container (equals `file_size` before 041).
    pub container_size: u32,
    /// Offset of this header inside the container (0 before 041).
    pub header_offset: u32,
}

/// Method prototype: shorty, return type and parameter types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtoId {
    pub shorty_idx: u32,
    pub return_type_idx: u32,
    pub parameters: Vec<u16>,
}

/// Field identity: declaring class, type and name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldId {
    pub class_idx: u16,
    pub type_idx: u16,
    pub name_idx: u32,
}

/// Method identity: declaring class, proto and name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodId {
    pub class_idx: u16,
    pub proto_idx: u16,
    pub name_idx: u32,
}

/// Initial value of a static field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EncodedValue {
    Byte(i8),
    Short(i16),
    Char(u16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Boolean(bool),
    String(u32),
    Type(u32),
    Null,
    /// A kind this parser validates but does not represent (enum, array, ...).
    Other(u8),
}

/// Class definition.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassDef {
    pub class_idx: u32,
    pub access_flags: u32,
    pub superclass_idx: u32,
    pub interfaces: Vec<u16>,
    pub source_file_idx: u32,
    pub static_values: Vec<EncodedValue>,
}

/// One encoded field from class data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedField {
    pub field_idx: u32,
    pub access_flags: u32,
}

/// One typed catch clause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatchHandler {
    pub type_idx: u32,
    pub address: u32,
}

/// One try range with its resolved handlers, in test order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TryItem {
    pub start_addr: u32,
    pub insn_count: u16,
    pub catches: Vec<CatchHandler>,
    pub catch_all: Option<u32>,
}

/// One parsed code item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    pub registers_size: u16,
    pub ins_size: u16,
    pub outs_size: u16,
    pub debug_info_off: u32,
    pub insns: Vec<u16>,
    pub tries: Vec<TryItem>,
}

/// One encoded method, with its code item unless abstract or native.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedMethod {
    pub method_idx: u32,
    pub access_flags: u32,
    pub code: Option<Code>,
}

/// Field and method data for one class.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClassData {
    pub static_fields: Vec<EncodedField>,
    pub instance_fields: Vec<EncodedField>,
    pub direct_methods: Vec<EncodedMethod>,
    pub virtual_methods: Vec<EncodedMethod>,
}

impl ClassData {
    /// All methods, direct first.
    pub fn methods(&self) -> impl Iterator<Item = &EncodedMethod> {
        self.direct_methods.iter().chain(&self.virtual_methods)
    }

    /// All fields, static first.
    pub fn fields(&self) -> impl Iterator<Item = &EncodedField> {
        self.static_fields.iter().chain(&self.instance_fields)
    }
}

/// Fully parsed logical DEX file. Owns its data.
#[derive(Debug, Clone)]
pub struct DexFile {
    pub header: Header,
    pub strings: Vec<String>,
    pub types: Vec<String>,
    pub protos: Vec<ProtoId>,
    pub fields: Vec<FieldId>,
    pub methods: Vec<MethodId>,
    pub classes: Vec<ClassDef>,
    pub class_data: Vec<ClassData>,
}

/// A DEX file on disk: one logical file, or several in a 041 container.
#[derive(Debug, Clone)]
pub struct DexArchive {
    pub files: Vec<DexFile>,
}

const OVERFLOW: RospError = RospError::Invalid {
    field: "offset",
    reason: "arithmetic overflow",
};

fn invalid(field: &'static str, reason: &'static str) -> RospError {
    RospError::Invalid { field, reason }
}

fn check(idx: usize, len: usize) -> Result<()> {
    if idx < len {
        Ok(())
    } else {
        Err(RospError::OutOfBounds { offset: idx, len })
    }
}

// Bounds-checked reader over a DEX buffer. All reads use absolute offsets
// and checked arithmetic; malformed input returns an error, never a panic.
struct Rdr<'a> {
    buf: &'a [u8],
}

impl<'a> Rdr<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Rdr { buf }
    }

    fn window(&self, offset: usize, n: usize) -> Result<&'a [u8]> {
        let end = offset.checked_add(n).ok_or(RospError::Invalid {
            field: "offset+length",
            reason: "arithmetic overflow",
        })?;
        if end > self.buf.len() {
            return Err(RospError::Truncated {
                expected: end,
                found: self.buf.len(),
            });
        }
        Ok(&self.buf[offset..end])
    }

    fn array<const N: usize>(&self, offset: usize) -> Result<[u8; N]> {
        let mut out = [0; N];
        out.copy_from_slice(self.window(offset, N)?);
        Ok(out)
    }

    fn u8_at(&self, offset: usize) -> Result<u8> {
        Ok(self.window(offset, 1)?[0])
    }

    fn u16_at(&self, offset: usize) -> Result<u16> {
        let b = self.window(offset, 2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32_at(&self, offset: usize) -> Result<u32> {
        let b = self.window(offset, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Unsigned LEB128 at `offset`; returns `(value, bytes consumed)`.
    fn uleb128_at(&self, offset: usize) -> Result<(u32, usize)> {
        let mut result: u32 = 0;
        let mut shift: u32 = 0;
        for i in 0..5 {
            let byte = self.u8_at(offset + i)?;
            result |= (byte as u32 & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Ok((result, i + 1));
            }
            shift += 7;
        }
        Err(RospError::Invalid {
            field: "uleb128",
            reason: "too long",
        })
    }

    /// Signed LEB128 at `offset`; returns `(value, bytes consumed)`.
    fn sleb128_at(&self, offset: usize) -> Result<(i32, usize)> {
        let mut result: i32 = 0;
        let mut shift: i32 = 0;
        for i in 0..5 {
            let byte = self.u8_at(offset + i)?;
            result |= ((byte & 0x7F) as i32) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if (byte & 0x40) != 0 && shift < 32 {
                    result |= -(1i32 << shift);
                }
                return Ok((result, i + 1));
            }
        }
        Err(RospError::Invalid {
            field: "sleb128",
            reason: "too long",
        })
    }
}

/// Sequential cursor reader built on top of [`Rdr`].
struct Seq<'a> {
    rdr: &'a Rdr<'a>,
    pos: usize,
}

impl<'a> Seq<'a> {
    fn new(rdr: &'a Rdr<'a>, pos: usize) -> Self {
        Seq { rdr, pos }
    }

    fn u16(&mut self) -> Result<u16> {
        let v = self.rdr.u16_at(self.pos)?;
        self.pos += 2;
        Ok(v)
    }

    fn u32(&mut self) -> Result<u32> {
        let v = self.rdr.u32_at(self.pos)?;
        self.pos += 4;
        Ok(v)
    }

    fn uleb128(&mut self) -> Result<u32> {
        let (v, n) = self.rdr.uleb128_at(self.pos)?;
        self.pos += n;
        Ok(v)
    }

    /// A uleb128 element count. Every element takes at least one byte, so a
    /// count larger than the buffer is rejected before it can allocate.
    fn count(&mut self) -> Result<usize> {
        let n = self.uleb128()? as usize;
        if n > self.rdr.buf.len() {
            return Err(invalid("count", "larger than the file"));
        }
        Ok(n)
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or(RospError::Invalid {
            field: "offset+length",
            reason: "arithmetic overflow",
        })?;
        if end > self.rdr.buf.len() {
            return Err(RospError::Truncated {
                expected: end,
                found: self.rdr.buf.len(),
            });
        }
        let slice = &self.rdr.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }
}
// Decode a DEX string_data_item payload as Modified UTF-8 (MUTF-8 / CESU-8).
//
// The leading ULEB128 is utf16_size (number of 16-bit code units), not bytes.
// MUTF-8 encoding rules:
//   U+0000            -> 0xC0 0x80          (2 bytes, 1 utf16 unit)
//   U+0001..U+007F    -> 1 byte             (1 utf16 unit)
//   U+0080..U+07FF    -> 2 bytes            (1 utf16 unit)
//   U+0800..U+FFFF    -> 3 bytes            (1 utf16 unit)
//   U+10000..U+10FFFF -> CESU-8 surrogate pair, 6 bytes total (2 utf16 units)
//
// Reads at most `expected_units` utf16 units, then stops.
fn decode_mutf8(bytes: &[u8], expected_units: usize) -> Result<String> {
    let mut s = String::with_capacity(expected_units);
    let mut units: usize = 0;
    let mut i: usize = 0;

    while i < bytes.len() && units < expected_units {
        let b = bytes[i];

        if b <= 0x7F {
            if b == 0x00 {
                return Err(RospError::Invalid {
                    field: "mutf8",
                    reason: "bare NUL byte",
                });
            }
            s.push(b as char);
            i += 1;
            units += 1;
            continue;
        }

        if (0xC0..=0xDF).contains(&b) {
            if i + 1 >= bytes.len() {
                return Err(RospError::Truncated {
                    expected: i + 2,
                    found: bytes.len(),
                });
            }
            let b2 = bytes[i + 1];
            if (0x80..=0xBF).contains(&b2) {
                if b == 0xC0 && b2 == 0x80 {
                    s.push('\0');
                } else {
                    let cp = ((b as u32 & 0x1F) << 6) | (b2 as u32 & 0x3F);
                    s.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                }
                i += 2;
                units += 1;
                continue;
            }
            return Err(RospError::Invalid {
                field: "mutf8",
                reason: "invalid continuation byte",
            });
        }

        if (0xE0..=0xEF).contains(&b) {
            if i + 2 >= bytes.len() {
                return Err(RospError::Truncated {
                    expected: i + 3,
                    found: bytes.len(),
                });
            }
            let b2 = bytes[i + 1];
            let b3 = bytes[i + 2];
            if (0x80..=0xBF).contains(&b2) && (0x80..=0xBF).contains(&b3) {
                let cp = ((b as u32 & 0x0F) << 12) | ((b2 as u32 & 0x3F) << 6) | (b3 as u32 & 0x3F);
                // Handle CESU-8 surrogate pairs for supplementary code points.
                if (0xD800..=0xDBFF).contains(&cp) && units + 1 < expected_units {
                    // Peek at the next 3-byte sequence for the low surrogate.
                    if i + 5 < bytes.len() {
                        let b4 = bytes[i + 3];
                        let b5 = bytes[i + 4];
                        let b6 = bytes[i + 5];
                        if (0xE0..=0xEF).contains(&b4)
                            && (0x80..=0xBF).contains(&b5)
                            && (0x80..=0xBF).contains(&b6)
                        {
                            let cp2 = ((b4 as u32 & 0x0F) << 12)
                                | ((b5 as u32 & 0x3F) << 6)
                                | (b6 as u32 & 0x3F);
                            if (0xDC00..=0xDFFF).contains(&cp2) {
                                let supplementary =
                                    0x10000u32 + ((cp - 0xD800) << 10) + (cp2 - 0xDC00);
                                s.push(char::from_u32(supplementary).unwrap_or('\u{FFFD}'));
                                i += 6;
                                units += 2;
                                continue;
                            }
                        }
                    }
                }
                s.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                i += 3;
                units += 1;
                continue;
            }
            return Err(RospError::Invalid {
                field: "mutf8",
                reason: "invalid continuation byte",
            });
        }

        return Err(RospError::Invalid {
            field: "mutf8",
            reason: "unsupported MUTF-8 lead byte",
        });
    }

    if units < expected_units {
        return Err(RospError::Truncated {
            expected: expected_units,
            found: units,
        });
    }

    Ok(s)
}
// Adler-32 checksum, as used by the DEX header.
// Computed over data[0x0C..file_size].
fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + byte as u32) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

/// SHA-1 digest over `data[0x20..file_size]`, as used by the DEX header
/// signature.
fn sha1_signature(data: &[u8], file_size: usize) -> Result<[u8; 20]> {
    if file_size < 0x20 {
        return Err(RospError::Truncated {
            expected: 0x20,
            found: file_size,
        });
    }
    let mut hasher = sha1::Sha1::new();
    hasher.update(&data[0x20..file_size]);
    let digest = hasher.finalize();
    let mut out = [0u8; 20];
    out.copy_from_slice(&digest);
    Ok(out)
}

impl Header {
    fn parse(rdr: &Rdr, at: usize) -> Result<Self> {
        let magic: [u8; 8] = rdr.array(at)?;
        let v041 = magic == *DEX_MAGIC_041;
        let known = [
            DEX_MAGIC_035,
            DEX_MAGIC_037,
            DEX_MAGIC_038,
            DEX_MAGIC_039,
            DEX_MAGIC_040,
            DEX_MAGIC_041,
        ];
        if !known.contains(&&magic) {
            return Err(RospError::BadMagic {
                expected: "dex\\n035\\0 | 037\\0 | 038\\0 | 039\\0 | 040\\0 | 041\\0",
                found: magic.to_vec(),
            });
        }
        let u = |off: usize| rdr.u32_at(at.checked_add(off).ok_or(OVERFLOW)?);
        let file_size = u(OFF_FILE_SIZE)?;
        let header = Header {
            magic,
            checksum: u(OFF_CHECKSUM)?,
            signature: rdr.array(at + OFF_SIGNATURE)?,
            file_size,
            header_size: u(OFF_HEADER_SIZE)?,
            endian_tag: u(OFF_ENDIAN_TAG)?,
            link_size: u(OFF_LINK_SIZE)?,
            link_off: u(OFF_LINK_OFF)?,
            map_off: u(OFF_MAP_OFF)?,
            string_ids_size: u(OFF_STRING_IDS_SIZE)?,
            string_ids_off: u(OFF_STRING_IDS_OFF)?,
            type_ids_size: u(OFF_TYPE_IDS_SIZE)?,
            type_ids_off: u(OFF_TYPE_IDS_OFF)?,
            proto_ids_size: u(OFF_PROTO_IDS_SIZE)?,
            proto_ids_off: u(OFF_PROTO_IDS_OFF)?,
            field_ids_size: u(OFF_FIELD_IDS_SIZE)?,
            field_ids_off: u(OFF_FIELD_IDS_OFF)?,
            method_ids_size: u(OFF_METHOD_IDS_SIZE)?,
            method_ids_off: u(OFF_METHOD_IDS_OFF)?,
            class_defs_size: u(OFF_CLASS_DEFS_SIZE)?,
            class_defs_off: u(OFF_CLASS_DEFS_OFF)?,
            data_size: u(OFF_DATA_SIZE)?,
            data_off: u(OFF_DATA_OFF)?,
            container_size: if v041 {
                u(OFF_CONTAINER_SIZE)?
            } else {
                file_size
            },
            header_offset: if v041 { u(OFF_HEADER_OFFSET)? } else { 0 },
        };
        let want = if v041 {
            HEADER_SIZE_V041
        } else {
            HEADER_SIZE_V3X
        };
        if header.header_size as usize != want {
            return Err(invalid("header_size", "unsupported header size"));
        }
        if header.endian_tag != 0x12345678 {
            return Err(invalid("endian_tag", "not little-endian"));
        }
        if header.header_offset as usize != at {
            return Err(invalid("header_offset", "does not match position"));
        }
        if (file_size as usize) < want {
            return Err(invalid("file_size", "smaller than the header"));
        }
        Ok(header)
    }
}

/// Check Adler-32 (over `0x0C..file_size`) and SHA-1 (over `0x20..file_size`).
/// For 041 these are applied to each logical file, which the format reference
/// does not spell out.
fn validate_integrity(file: &[u8], header: &Header) -> Result<()> {
    if adler32(&file[0x0C..]) != header.checksum {
        return Err(invalid("checksum", "Adler-32 mismatch"));
    }
    if sha1_signature(file, file.len())? != header.signature {
        return Err(invalid("signature", "SHA-1 mismatch"));
    }
    Ok(())
}

impl DexFile {
    /// Parse the logical DEX file whose header is at `at`. Offsets are relative
    /// to the start of `data`.
    fn parse_at(data: &[u8], at: usize) -> Result<Self> {
        let rdr = Rdr::new(data);
        let header = Header::parse(&rdr, at)?;
        validate_integrity(rdr.window(at, header.file_size as usize)?, &header)?;
        // Everything a file references lies inside its container.
        let rdr = Rdr::new(rdr.window(0, header.container_size as usize)?);

        let strings = read_table(
            &rdr,
            header.string_ids_off,
            header.string_ids_size,
            4,
            |o| read_string_data(&rdr, rdr.u32_at(o)? as usize),
        )?;
        let types = read_table(&rdr, header.type_ids_off, header.type_ids_size, 4, |o| {
            let idx = rdr.u32_at(o)? as usize;
            check(idx, strings.len())?;
            Ok(strings[idx].clone())
        })?;
        let protos = read_table(&rdr, header.proto_ids_off, header.proto_ids_size, 12, |o| {
            let proto = ProtoId {
                shorty_idx: rdr.u32_at(o)?,
                return_type_idx: rdr.u32_at(o + 4)?,
                parameters: read_type_list(&rdr, rdr.u32_at(o + 8)?, types.len())?,
            };
            check(proto.shorty_idx as usize, strings.len())?;
            check(proto.return_type_idx as usize, types.len())?;
            Ok(proto)
        })?;
        let fields = read_table(&rdr, header.field_ids_off, header.field_ids_size, 8, |o| {
            let id = FieldId {
                class_idx: rdr.u16_at(o)?,
                type_idx: rdr.u16_at(o + 2)?,
                name_idx: rdr.u32_at(o + 4)?,
            };
            check(id.class_idx as usize, types.len())?;
            check(id.type_idx as usize, types.len())?;
            check(id.name_idx as usize, strings.len())?;
            Ok(id)
        })?;
        let methods = read_table(
            &rdr,
            header.method_ids_off,
            header.method_ids_size,
            8,
            |o| {
                let id = MethodId {
                    class_idx: rdr.u16_at(o)?,
                    proto_idx: rdr.u16_at(o + 2)?,
                    name_idx: rdr.u32_at(o + 4)?,
                };
                check(id.class_idx as usize, types.len())?;
                check(id.proto_idx as usize, protos.len())?;
                check(id.name_idx as usize, strings.len())?;
                Ok(id)
            },
        )?;

        let mut class_data = Vec::new();
        let classes = read_table(
            &rdr,
            header.class_defs_off,
            header.class_defs_size,
            32,
            |o| {
                let def = ClassDef {
                    class_idx: rdr.u32_at(o)?,
                    access_flags: rdr.u32_at(o + 4)?,
                    superclass_idx: rdr.u32_at(o + 8)?,
                    interfaces: read_type_list(&rdr, rdr.u32_at(o + 12)?, types.len())?,
                    source_file_idx: rdr.u32_at(o + 16)?,
                    static_values: read_static_values(&rdr, rdr.u32_at(o + 28)?)?,
                };
                check(def.class_idx as usize, types.len())?;
                if def.superclass_idx != NO_INDEX {
                    check(def.superclass_idx as usize, types.len())?;
                }
                class_data.push(match rdr.u32_at(o + 24)? {
                    0 => ClassData::default(),
                    off => read_class_data(
                        &rdr,
                        off as usize,
                        fields.len(),
                        methods.len(),
                        types.len(),
                    )?,
                });
                Ok(def)
            },
        )?;

        Ok(DexFile {
            header,
            strings,
            types,
            protos,
            fields,
            methods,
            classes,
            class_data,
        })
    }

    /// Resolve a string ID by index, bounds-checked.
    pub fn string_at(&self, idx: usize) -> Result<&str> {
        check(idx, self.strings.len())?;
        Ok(&self.strings[idx])
    }

    /// Resolve a type ID (descriptor string) by index, bounds-checked.
    pub fn type_at(&self, idx: usize) -> Result<&str> {
        check(idx, self.types.len())?;
        Ok(&self.types[idx])
    }

    /// Resolve a method ID's name, bounds-checked.
    pub fn method_name(&self, idx: usize) -> Result<&str> {
        check(idx, self.methods.len())?;
        self.string_at(self.methods[idx].name_idx as usize)
    }

    /// Resolve a field ID's name, bounds-checked.
    pub fn field_name(&self, idx: usize) -> Result<&str> {
        check(idx, self.fields.len())?;
        self.string_at(self.fields[idx].name_idx as usize)
    }
}

impl DexArchive {
    /// Parse a DEX file or 041 container from `data`. Zero panics on any input.
    pub fn parse(data: &[u8]) -> Result<Self> {
        let first = DexFile::parse_at(data, 0)?;
        // Before 041, `container_size` equals `file_size` and the loop ends here.
        let end = first.header.container_size;
        // `file_size` is at least the header size, so this always advances.
        let mut next = first.header.file_size;
        let mut files = Vec::from([first]);
        while next < end {
            let file = DexFile::parse_at(data, next as usize)?;
            next = next.checked_add(file.header.file_size).ok_or(OVERFLOW)?;
            files.push(file);
        }
        Ok(DexArchive { files })
    }
}

/// Read `count` fixed-size records. The whole table is bounds-checked before
/// anything is allocated, so a forged count cannot exhaust memory.
fn read_table<T>(
    rdr: &Rdr,
    off: u32,
    count: u32,
    stride: usize,
    mut read: impl FnMut(usize) -> Result<T>,
) -> Result<Vec<T>> {
    let bytes = (count as usize).checked_mul(stride).ok_or(OVERFLOW)?;
    rdr.window(off as usize, bytes)?;
    (0..count as usize)
        .map(|i| read(off as usize + i * stride))
        .collect()
}

/// string_data_item: uleb128 UTF-16 length, MUTF-8 bytes, NUL.
fn read_string_data(rdr: &Rdr, off: usize) -> Result<String> {
    let (units, n) = rdr.uleb128_at(off)?;
    let start = off + n;
    let rest = rdr.window(start, rdr.buf.len().saturating_sub(start))?;
    let end = rest
        .iter()
        .position(|&b| b == 0)
        .ok_or(invalid("string_data", "missing terminator"))?;
    decode_mutf8(&rest[..end], units as usize)
}

/// type_list: `u32` size followed by `u16` type indices. Offset 0 is empty.
fn read_type_list(rdr: &Rdr, off: u32, types: usize) -> Result<Vec<u16>> {
    if off == 0 {
        return Ok(Vec::new());
    }
    let count = rdr.u32_at(off as usize)?;
    read_table(rdr, off.checked_add(4).ok_or(OVERFLOW)?, count, 2, |o| {
        let idx = rdr.u16_at(o)?;
        check(idx as usize, types)?;
        Ok(idx)
    })
}

fn read_static_values(rdr: &Rdr, off: u32) -> Result<Vec<EncodedValue>> {
    if off == 0 {
        return Ok(Vec::new());
    }
    let mut seq = Seq::new(rdr, off as usize);
    let count = seq.count()?;
    (0..count).map(|_| read_value(&mut seq, 0)).collect()
}

fn read_value(seq: &mut Seq, depth: u8) -> Result<EncodedValue> {
    if depth > 16 {
        return Err(invalid("encoded_value", "nested too deeply"));
    }
    let tag = seq.bytes(1)?[0];
    let (kind, arg) = (tag & 0x1F, (tag >> 5) as usize);
    // Integers are stored in the fewest bytes, little-endian.
    let mut raw = |signed: bool| -> Result<u64> {
        let b = seq.bytes(arg + 1)?;
        let fill = if signed && b[arg] & 0x80 != 0 {
            0xFF
        } else {
            0
        };
        let mut full = [fill; 8];
        full[..=arg].copy_from_slice(b);
        Ok(u64::from_le_bytes(full))
    };
    // Floats are zero-extended to the right instead.
    let right = |v: u64, width: usize| v << (8 * width.saturating_sub(arg + 1));
    Ok(match kind {
        0x00 => EncodedValue::Byte(raw(true)? as i8),
        0x02 => EncodedValue::Short(raw(true)? as i16),
        0x03 => EncodedValue::Char(raw(false)? as u16),
        0x04 => EncodedValue::Int(raw(true)? as i32),
        0x06 => EncodedValue::Long(raw(true)? as i64),
        0x10 => EncodedValue::Float(f32::from_bits(right(raw(false)?, 4) as u32)),
        0x11 => EncodedValue::Double(f64::from_bits(right(raw(false)?, 8))),
        0x17 => EncodedValue::String(raw(false)? as u32),
        0x18 => EncodedValue::Type(raw(false)? as u32),
        0x15 | 0x16 | 0x19 | 0x1A | 0x1B => {
            raw(false)?;
            EncodedValue::Other(kind)
        }
        0x1C => {
            for _ in 0..seq.count()? {
                read_value(seq, depth + 1)?;
            }
            EncodedValue::Other(kind)
        }
        0x1D => {
            seq.uleb128()?;
            for _ in 0..seq.count()? {
                seq.uleb128()?;
                read_value(seq, depth + 1)?;
            }
            EncodedValue::Other(kind)
        }
        0x1E => EncodedValue::Null,
        0x1F => EncodedValue::Boolean(arg != 0),
        _ => return Err(invalid("encoded_value", "unknown kind")),
    })
}

fn read_class_data(
    rdr: &Rdr,
    off: usize,
    fields: usize,
    methods: usize,
    types: usize,
) -> Result<ClassData> {
    let mut seq = Seq::new(rdr, off);
    let sizes = [seq.count()?, seq.count()?, seq.count()?, seq.count()?];

    // Each of the four lists restarts its index deltas from zero.
    fn read_fields(seq: &mut Seq, count: usize, limit: usize) -> Result<Vec<EncodedField>> {
        let mut idx = 0u32;
        (0..count)
            .map(|_| {
                idx = idx.checked_add(seq.uleb128()?).ok_or(OVERFLOW)?;
                check(idx as usize, limit)?;
                Ok(EncodedField {
                    field_idx: idx,
                    access_flags: seq.uleb128()?,
                })
            })
            .collect()
    }
    let read_methods = |seq: &mut Seq, count: usize| -> Result<Vec<EncodedMethod>> {
        let mut idx = 0u32;
        (0..count)
            .map(|_| {
                idx = idx.checked_add(seq.uleb128()?).ok_or(OVERFLOW)?;
                check(idx as usize, methods)?;
                Ok(EncodedMethod {
                    method_idx: idx,
                    access_flags: seq.uleb128()?,
                    code: match seq.uleb128()? {
                        0 => None,
                        code => Some(read_code(rdr, code as usize, types)?),
                    },
                })
            })
            .collect()
    };

    Ok(ClassData {
        static_fields: read_fields(&mut seq, sizes[0], fields)?,
        instance_fields: read_fields(&mut seq, sizes[1], fields)?,
        direct_methods: read_methods(&mut seq, sizes[2])?,
        virtual_methods: read_methods(&mut seq, sizes[3])?,
    })
}

fn read_code(rdr: &Rdr, off: usize, types: usize) -> Result<Code> {
    let mut seq = Seq::new(rdr, off);
    let registers_size = seq.u16()?;
    let ins_size = seq.u16()?;
    let outs_size = seq.u16()?;
    let tries_size = seq.u16()?;
    let debug_info_off = seq.u32()?;
    let insns_size = seq.u32()? as usize;
    if ins_size > registers_size {
        return Err(invalid("ins_size", "exceeds registers_size"));
    }
    let insns: Vec<u16> = seq
        .bytes(insns_size.checked_mul(2).ok_or(OVERFLOW)?)?
        .as_chunks()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();

    let mut tries = Vec::new();
    if tries_size > 0 {
        if insns_size % 2 == 1 {
            seq.u16()?; // align try_items to 4 bytes
        }
        let handlers = seq.pos + tries_size as usize * 8;
        for _ in 0..tries_size {
            let start_addr = seq.u32()?;
            let insn_count = seq.u16()?;
            let handler_off = seq.u16()? as usize;
            if start_addr as usize + insn_count as usize > insns_size {
                return Err(invalid("try_item", "covers code past the end"));
            }
            let (catches, catch_all) =
                read_handler(rdr, handlers + handler_off, types, insns_size)?;
            tries.push(TryItem {
                start_addr,
                insn_count,
                catches,
                catch_all,
            });
        }
    }

    Ok(Code {
        registers_size,
        ins_size,
        outs_size,
        debug_info_off,
        insns,
        tries,
    })
}

/// encoded_catch_handler: sleb128 size, typed pairs, and a catch-all address
/// when the size is not positive.
fn read_handler(
    rdr: &Rdr,
    off: usize,
    types: usize,
    insns: usize,
) -> Result<(Vec<CatchHandler>, Option<u32>)> {
    let (size, n) = rdr.sleb128_at(off)?;
    let mut seq = Seq::new(rdr, off + n);
    let catches = (0..size.unsigned_abs())
        .map(|_| {
            let handler = CatchHandler {
                type_idx: seq.uleb128()?,
                address: seq.uleb128()?,
            };
            check(handler.type_idx as usize, types)?;
            check(handler.address as usize, insns)?;
            Ok(handler)
        })
        .collect::<Result<_>>()?;
    let catch_all = if size <= 0 {
        let address = seq.uleb128()?;
        check(address as usize, insns)?;
        Some(address)
    } else {
        None
    };
    Ok((catches, catch_all))
}

#[cfg(test)]
mod tests;
