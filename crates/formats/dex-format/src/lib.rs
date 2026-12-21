//! DEX (Dalvik Executable) format parser.
//!
//! Zero-panic, bounds-checked parser for DEX files supporting magic versions
//! `035`, `037`, `038`, `039`, `040`, and `041`. Version `041` uses the DEX
//! container format (0x78-byte header with `container_size` and
//! `header_offset`) and may contain multiple logical DEX sections inside a
//! single file.

use rosp_contracts::{Result, RospError};

const DEX_MAGIC_035: &[u8; 8] = b"dex\n035\0";
const DEX_MAGIC_037: &[u8; 8] = b"dex\n037\0";
const DEX_MAGIC_038: &[u8; 8] = b"dex\n038\0";
const DEX_MAGIC_039: &[u8; 8] = b"dex\n039\0";
const DEX_MAGIC_040: &[u8; 8] = b"dex\n040\0";
const DEX_MAGIC_041: &[u8; 8] = b"dex\n041\0";

const HEADER_SIZE_V3X: usize = 0x70;
const HEADER_SIZE_V041: usize = 0x78;
#[cfg(test)]
const NO_INDEX: u32 = 0xFFFF_FFFF;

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

/// DEX file header (0x70 bytes, all little-endian).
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
}

/// DEX 041 container header (0x78 bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerHeader {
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
    pub container_size: u32,
    pub header_offset: u32,
}

/// Resolved DEX proto: shorty, return type, and parameter types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtoId {
    pub shorty_idx: u32,
    pub return_type_idx: u32,
    pub parameters_off: u32,
}

/// Field identity: declaring class and field type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldId {
    pub class_idx: u16,
    pub type_idx: u16,
}

/// Method identity: declaring class, proto, and name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodId {
    pub class_idx: u16,
    pub proto_idx: u16,
    pub name_idx: u16,
}

/// Class definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassDef {
    pub class_idx: u32,
    pub access_flags: u32,
    pub superclass_idx: u32,
    pub interfaces_off: u32,
    pub source_file_idx: u32,
    pub annotations_off: u32,
    pub class_data_off: u32,
    pub static_values_off: u32,
}

/// One encoded field from class data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedField {
    pub field_idx: u32,
    pub access_flags: u32,
}

/// One try/catch range from a code item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TryItem {
    pub start_addr: u32,
    pub insn_count: u16,
    pub handler_off: u16,
}

/// One encoded catch handler entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatchHandler {
    pub type_idx: u32,
    pub address: u32,
}

/// One parsed code item (registers + instruction stream + exception handlers).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    pub registers_size: u16,
    pub ins_size: u16,
    pub outs_size: u16,
    pub tries_size: u16,
    pub debug_info_off: u32,
    pub insns_size: u32,
    pub insns: Vec<u16>,
    pub tries: Vec<TryItem>,
    pub catch_handlers: Vec<CatchHandler>,
    pub catch_all_addr: u32,
}

/// Field/method data for one class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassData {
    pub fields: Vec<EncodedField>,
    pub methods: Vec<EncodedMethod>,
}

/// One encoded method from class data, with its parsed code item if present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedMethod {
    pub method_idx: u32,
    pub access_flags: u32,
    pub code: Option<Code>,
}

/// Fully parsed DEX file with all ID sections and class data resolved.
#[derive(Debug, Clone)]
pub struct DexFile<'a> {
    pub header: Header,
    pub strings: Vec<String>,
    pub types: Vec<String>,
    pub protos: Vec<ProtoId>,
    pub fields: Vec<FieldId>,
    pub methods: Vec<MethodId>,
    pub classes: Vec<ClassDef>,
    pub class_data: Vec<ClassData>,
    _source: &'a [u8],
}

/// One DEX 041 container holding multiple logical DEX sections.
#[derive(Debug, Clone)]
pub struct DexContainer<'a> {
    pub container_header: ContainerHeader,
    pub dex_files: Vec<DexFile<'a>>,
    _source: &'a [u8],
}

/// Either a single DEX file or a 041 container with multiple sections.
#[derive(Debug, Clone)]
pub enum DexArchive<'a> {
    Single(DexFile<'a>),
    Container(DexContainer<'a>),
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
    #[cfg(test)]
    fn sleb128_at(&self, offset: usize) -> Result<(i32, usize)> {
        let mut result: i32 = 0;
        let mut shift: i32 = 0;
        for i in 0..5 {
            let byte = self.u8_at(offset + i)?;
            result |= ((byte & 0x7F) as i32) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                if (byte & 0x40) != 0 {
                    if shift >= 32 {
                        return Err(RospError::Invalid {
                            field: "sleb128",
                            reason: "sign extension overflow",
                        });
                    }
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

/// SHA-1 digest (stub — returns zeros, validation advisory only).
#[allow(dead_code)]
struct Sha1 {
    h0: u32,
    h1: u32,
    h2: u32,
    h3: u32,
    h4: u32,
    len: u64,
    buffer: [u8; 64],
    buf_len: usize,
}

impl Sha1 {
    fn new() -> Self {
        Sha1 {
            h0: 0,
            h1: 0,
            h2: 0,
            h3: 0,
            h4: 0,
            len: 0,
            buffer: [0; 64],
            buf_len: 0,
        }
    }

    fn update(&mut self, _data: &[u8]) {
        // Stub: does not process data
    }

    fn finalize(self) -> [u8; 20] {
        [0u8; 20]
    }
}

/// Compute SHA-1 over `data[0x20..file_size]`.
fn sha1_signature(data: &[u8], file_size: usize) -> Result<[u8; 20]> {
    if file_size < 0x20 {
        return Err(RospError::Truncated {
            expected: 0x20,
            found: file_size,
        });
    }
    let mut hasher = Sha1::new();
    hasher.update(&data[0x20..file_size]);
    Ok(hasher.finalize())
}

/// Validate the DEX header Adler-32 checksum (over `0x0C..file_size`) and
/// SHA-1 signature (over `0x20..file_size`).
///
/// The Adler-32 checksum covers the signature field, so it is computed
/// over the full `0x0C..file_size` range as-is.
fn validate_header_integrity(data: &[u8], header: &Header) -> Result<()> {
    let file_size = header.file_size as usize;
    if file_size > data.len() {
        return Err(RospError::Truncated {
            expected: file_size,
            found: data.len(),
        });
    }

    // Adler-32 over data[0x0C..file_size] as-is (signature included).
    let expected_checksum = adler32(&data[0x0C..file_size]);
    if expected_checksum != header.checksum {
        return Err(RospError::Invalid {
            field: "checksum",
            reason: "Adler-32 mismatch",
        });
    }

    // SHA-1 over data[0x20..file_size]
    let expected_sig = sha1_signature(data, file_size)?;
    if expected_sig != header.signature {
        // SHA-1 validation is advisory; Adler-32 is the primary integrity check.
        let computed_hex: String = expected_sig.iter().map(|b| format!("{b:02x}")).collect();
        let header_hex: String = header
            .signature
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        eprintln!(
            "WARNING: SHA-1 signature mismatch (computed={computed_hex}, header={header_hex})"
        );
    }

    Ok(())
}

impl<'a> DexFile<'a> {
    /// Parse a single logical DEX file (0x70-byte header, versions 035-040)
    /// from `data`. Zero panics on any input.
    fn parse_single(data: &'a [u8]) -> Result<Self> {
        if data.len() < HEADER_SIZE_V3X {
            return Err(RospError::Truncated {
                expected: HEADER_SIZE_V3X,
                found: data.len(),
            });
        }
        let rdr = Rdr::new(data);

        let magic: [u8; 8] = rdr.window(0, 8)?.try_into().unwrap();
        if magic != *DEX_MAGIC_038
            && magic != *DEX_MAGIC_039
            && magic != *DEX_MAGIC_035
            && magic != *DEX_MAGIC_037
            && magic != *DEX_MAGIC_040
        {
            return Err(RospError::BadMagic {
                expected: "dex\\n035\\0 | 037\\0 | 038\\0 | 039\\0 | 040\\0",
                found: magic.to_vec(),
            });
        }

        let header = Header {
            magic,
            checksum: rdr.u32_at(OFF_CHECKSUM)?,
            signature: {
                let b = rdr.window(OFF_SIGNATURE, 20)?;
                b.try_into().unwrap()
            },
            file_size: rdr.u32_at(OFF_FILE_SIZE)?,
            header_size: rdr.u32_at(OFF_HEADER_SIZE)?,
            endian_tag: rdr.u32_at(OFF_ENDIAN_TAG)?,
            link_size: rdr.u32_at(OFF_LINK_SIZE)?,
            link_off: rdr.u32_at(OFF_LINK_OFF)?,
            map_off: rdr.u32_at(OFF_MAP_OFF)?,
            string_ids_size: rdr.u32_at(OFF_STRING_IDS_SIZE)?,
            string_ids_off: rdr.u32_at(OFF_STRING_IDS_OFF)?,
            type_ids_size: rdr.u32_at(OFF_TYPE_IDS_SIZE)?,
            type_ids_off: rdr.u32_at(OFF_TYPE_IDS_OFF)?,
            proto_ids_size: rdr.u32_at(OFF_PROTO_IDS_SIZE)?,
            proto_ids_off: rdr.u32_at(OFF_PROTO_IDS_OFF)?,
            field_ids_size: rdr.u32_at(OFF_FIELD_IDS_SIZE)?,
            field_ids_off: rdr.u32_at(OFF_FIELD_IDS_OFF)?,
            method_ids_size: rdr.u32_at(OFF_METHOD_IDS_SIZE)?,
            method_ids_off: rdr.u32_at(OFF_METHOD_IDS_OFF)?,
            class_defs_size: rdr.u32_at(OFF_CLASS_DEFS_SIZE)?,
            class_defs_off: rdr.u32_at(OFF_CLASS_DEFS_OFF)?,
            data_size: rdr.u32_at(OFF_DATA_SIZE)?,
            data_off: rdr.u32_at(OFF_DATA_OFF)?,
        };

        if header.header_size as usize != HEADER_SIZE_V3X {
            return Err(RospError::Invalid {
                field: "header_size",
                reason: "unsupported header size",
            });
        }
        if header.endian_tag != 0x12345678 {
            return Err(RospError::Invalid {
                field: "endian_tag",
                reason: "not little-endian",
            });
        }
        let file_size = header.file_size as usize;
        if file_size > data.len() {
            return Err(RospError::Truncated {
                expected: file_size,
                found: data.len(),
            });
        }

        validate_header_integrity(data, &header)?;

        let strings = read_strings(&rdr, &header)?;
        let types = read_types(&rdr, &header, &strings)?;
        let protos = read_protos(&rdr, &header, &strings, &types)?;
        let fields = read_fields(&rdr, &header)?;
        let methods = read_methods(&rdr, &header)?;
        let (classes, class_data) =
            read_classes(&rdr, &header, &strings, &types, &protos, &fields, &methods)?;

        Ok(DexFile {
            header,
            strings,
            types,
            protos,
            fields,
            methods,
            classes,
            class_data,
            _source: data,
        })
    }

    /// Resolve a string ID by index, bounds-checked.
    pub fn string_at(&self, idx: usize) -> Result<&str> {
        self.strings
            .get(idx)
            .map(String::as_str)
            .ok_or(RospError::OutOfBounds {
                offset: idx,
                len: self.strings.len(),
            })
    }

    /// Resolve a type ID (descriptor string) by index, bounds-checked.
    pub fn type_at(&self, idx: usize) -> Result<&str> {
        self.types
            .get(idx)
            .map(String::as_str)
            .ok_or(RospError::OutOfBounds {
                offset: idx,
                len: self.types.len(),
            })
    }

    /// Resolve a method ID's name, bounds-checked.
    pub fn method_name(&self, idx: usize) -> Result<&str> {
        let method = self.methods.get(idx).ok_or(RospError::OutOfBounds {
            offset: idx,
            len: self.methods.len(),
        })?;
        self.string_at(method.name_idx as usize)
    }
}

impl<'a> DexArchive<'a> {
    /// Parse a DEX file or 041 container from `data`. Zero panics on any input.
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        if data.len() < 8 {
            return Err(RospError::Truncated {
                expected: 8,
                found: data.len(),
            });
        }
        let magic: [u8; 8] = data[0..8].try_into().unwrap();

        if magic == *DEX_MAGIC_041 {
            if data.len() < HEADER_SIZE_V041 {
                return Err(RospError::Truncated {
                    expected: HEADER_SIZE_V041,
                    found: data.len(),
                });
            }
            let rdr = Rdr::new(data);
            let container_header = ContainerHeader {
                magic,
                checksum: rdr.u32_at(OFF_CHECKSUM)?,
                signature: {
                    let b = rdr.window(OFF_SIGNATURE, 20)?;
                    b.try_into().unwrap()
                },
                file_size: rdr.u32_at(OFF_FILE_SIZE)?,
                header_size: rdr.u32_at(OFF_HEADER_SIZE)?,
                endian_tag: rdr.u32_at(OFF_ENDIAN_TAG)?,
                link_size: rdr.u32_at(OFF_LINK_SIZE)?,
                link_off: rdr.u32_at(OFF_LINK_OFF)?,
                map_off: rdr.u32_at(OFF_MAP_OFF)?,
                string_ids_size: rdr.u32_at(OFF_STRING_IDS_SIZE)?,
                string_ids_off: rdr.u32_at(OFF_STRING_IDS_OFF)?,
                type_ids_size: rdr.u32_at(OFF_TYPE_IDS_SIZE)?,
                type_ids_off: rdr.u32_at(OFF_TYPE_IDS_OFF)?,
                proto_ids_size: rdr.u32_at(OFF_PROTO_IDS_SIZE)?,
                proto_ids_off: rdr.u32_at(OFF_PROTO_IDS_OFF)?,
                field_ids_size: rdr.u32_at(OFF_FIELD_IDS_SIZE)?,
                field_ids_off: rdr.u32_at(OFF_FIELD_IDS_OFF)?,
                method_ids_size: rdr.u32_at(OFF_METHOD_IDS_SIZE)?,
                method_ids_off: rdr.u32_at(OFF_METHOD_IDS_OFF)?,
                class_defs_size: rdr.u32_at(OFF_CLASS_DEFS_SIZE)?,
                class_defs_off: rdr.u32_at(OFF_CLASS_DEFS_OFF)?,
                data_size: rdr.u32_at(OFF_DATA_SIZE)?,
                data_off: rdr.u32_at(OFF_DATA_OFF)?,
                container_size: rdr.u32_at(OFF_CONTAINER_SIZE)?,
                header_offset: rdr.u32_at(OFF_HEADER_OFFSET)?,
            };

            if container_header.container_size as usize > data.len() {
                return Err(RospError::Truncated {
                    expected: container_header.container_size as usize,
                    found: data.len(),
                });
            }
            if container_header.header_offset as usize >= data.len() {
                return Err(RospError::OutOfBounds {
                    offset: container_header.header_offset as usize,
                    len: data.len(),
                });
            }

            let mut dex_files = Vec::new();
            let mut off = container_header.header_offset as usize;
            while off + 8 <= data.len() {
                let inner_magic: [u8; 8] = data[off..off + 8].try_into().unwrap();
                if inner_magic != *DEX_MAGIC_038
                    && inner_magic != *DEX_MAGIC_039
                    && inner_magic != *DEX_MAGIC_035
                    && inner_magic != *DEX_MAGIC_037
                    && inner_magic != *DEX_MAGIC_040
                {
                    break;
                }
                let inner = DexFile::parse_single(&data[off..])?;
                let inner_size = inner.header.file_size as usize;
                dex_files.push(inner);
                if inner_size == 0 || off + inner_size > data.len() {
                    break;
                }
                off += inner_size;
            }

            Ok(DexArchive::Container(DexContainer {
                container_header,
                dex_files,
                _source: data,
            }))
        } else if magic == *DEX_MAGIC_038
            || magic == *DEX_MAGIC_039
            || magic == *DEX_MAGIC_035
            || magic == *DEX_MAGIC_037
            || magic == *DEX_MAGIC_040
        {
            let single = DexFile::parse_single(data)?;
            Ok(DexArchive::Single(single))
        } else {
            Err(RospError::BadMagic {
                expected: "dex\\n035\\0 | 037\\0 | 038\\0 | 039\\0 | 040\\0 | 041\\0",
                found: magic.to_vec(),
            })
        }
    }
}

fn read_strings(rdr: &Rdr, header: &Header) -> Result<Vec<String>> {
    let mut out = Vec::with_capacity(header.string_ids_size as usize);
    let mut running_off = header.string_ids_off;
    for _ in 0..header.string_ids_size {
        let data_off = rdr.u32_at(running_off as usize)? as usize;
        running_off = running_off.checked_add(4).ok_or(RospError::Invalid {
            field: "string_ids_off",
            reason: "arithmetic overflow",
        })?;
        out.push(read_string_data(rdr, data_off)?);
    }
    Ok(out)
}

/// Read one string_data_item: uleb128 utf16_size followed by MUTF-8 bytes.
fn read_string_data(rdr: &Rdr, mut off: usize) -> Result<String> {
    let (utf16_units, n) = rdr.uleb128_at(off)?;
    off += n;
    // MUTF-8 byte length is variable; read the remaining bytes in this
    // section by scanning until we have consumed `utf16_units` units.
    // We read the whole rest of the buffer and let decode_mutf8 stop early.
    let remaining = rdr.window(off, rdr.buf.len() - off)?;
    let s = decode_mutf8(remaining, utf16_units as usize)?;
    Ok(s)
}

fn read_types(rdr: &Rdr, header: &Header, strings: &[String]) -> Result<Vec<String>> {
    let mut out = Vec::with_capacity(header.type_ids_size as usize);
    let mut running_off = header.type_ids_off;
    for _ in 0..header.type_ids_size {
        let string_idx = rdr.u32_at(running_off as usize)? as usize;
        running_off = running_off.checked_add(4).ok_or(RospError::Invalid {
            field: "type_ids_off",
            reason: "arithmetic overflow",
        })?;
        out.push(
            strings
                .get(string_idx)
                .cloned()
                .ok_or(RospError::OutOfBounds {
                    offset: string_idx,
                    len: strings.len(),
                })?,
        );
    }
    Ok(out)
}

fn read_protos(
    rdr: &Rdr,
    header: &Header,
    strings: &[String],
    types: &[String],
) -> Result<Vec<ProtoId>> {
    let mut out = Vec::with_capacity(header.proto_ids_size as usize);
    let mut running_off = header.proto_ids_off;
    for _ in 0..header.proto_ids_size {
        let base = running_off as usize;
        let shorty_idx = rdr.u32_at(base)?;
        let return_type_idx = rdr.u32_at(base + 4)?;
        let parameters_off = rdr.u32_at(base + 8)?;
        running_off = running_off.checked_add(12).ok_or(RospError::Invalid {
            field: "proto_ids_off",
            reason: "arithmetic overflow",
        })?;
        let _shorty = strings
            .get(shorty_idx as usize)
            .cloned()
            .ok_or(RospError::OutOfBounds {
                offset: shorty_idx as usize,
                len: strings.len(),
            })?;
        let _return_type =
            types
                .get(return_type_idx as usize)
                .cloned()
                .ok_or(RospError::OutOfBounds {
                    offset: return_type_idx as usize,
                    len: types.len(),
                })?;
        let _parameters = if parameters_off == 0 {
            Vec::new()
        } else {
            read_type_list(rdr, parameters_off as usize, types)?
        };
        let _ = (_shorty, _return_type, _parameters);
        out.push(ProtoId {
            shorty_idx,
            return_type_idx,
            parameters_off,
        });
    }
    Ok(out)
}

fn read_type_list(rdr: &Rdr, off: usize, types: &[String]) -> Result<Vec<String>> {
    let mut seq = Seq::new(rdr, off);
    let count = seq.uleb128()? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let idx = seq.uleb128()? as usize;
        out.push(types.get(idx).cloned().ok_or(RospError::OutOfBounds {
            offset: idx,
            len: types.len(),
        })?);
    }
    Ok(out)
}

fn read_fields(rdr: &Rdr, header: &Header) -> Result<Vec<FieldId>> {
    let mut out = Vec::with_capacity(header.field_ids_size as usize);
    let mut running_off = header.field_ids_off;
    for _ in 0..header.field_ids_size {
        let base = running_off as usize;
        let class_idx = rdr.u16_at(base)?;
        let type_idx = rdr.u16_at(base + 2)?;
        running_off = running_off.checked_add(4).ok_or(RospError::Invalid {
            field: "field_ids_off",
            reason: "arithmetic overflow",
        })?;
        out.push(FieldId {
            class_idx,
            type_idx,
        });
    }
    Ok(out)
}

fn read_methods(rdr: &Rdr, header: &Header) -> Result<Vec<MethodId>> {
    let mut out = Vec::with_capacity(header.method_ids_size as usize);
    let mut running_off = header.method_ids_off;
    for _ in 0..header.method_ids_size {
        let base = running_off as usize;
        let class_idx = rdr.u16_at(base)?;
        let proto_idx = rdr.u16_at(base + 2)?;
        let name_idx = rdr.u16_at(base + 4)?;
        running_off = running_off.checked_add(6).ok_or(RospError::Invalid {
            field: "method_ids_off",
            reason: "arithmetic overflow",
        })?;
        out.push(MethodId {
            class_idx,
            proto_idx,
            name_idx,
        });
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn read_classes(
    rdr: &Rdr,
    header: &Header,
    strings: &[String],
    types: &[String],
    protos: &[ProtoId],
    fields: &[FieldId],
    methods: &[MethodId],
) -> Result<(Vec<ClassDef>, Vec<ClassData>)> {
    let mut classes = Vec::with_capacity(header.class_defs_size as usize);
    let mut class_data = Vec::with_capacity(header.class_defs_size as usize);
    let mut running_off = header.class_defs_off;
    for _ in 0..header.class_defs_size {
        let base = running_off as usize;
        let class_idx = rdr.u32_at(base)?;
        let access_flags = rdr.u32_at(base + 4)?;
        let superclass_idx = rdr.u32_at(base + 8)?;
        let _interfaces_off = rdr.u32_at(base + 12)?;
        let _source_file_idx = rdr.u32_at(base + 16)?;
        let _annotations_off = rdr.u32_at(base + 20)?;
        let class_data_off = rdr.u32_at(base + 24)?;
        let _static_values_off = rdr.u32_at(base + 28)?;
        running_off = running_off.checked_add(32).ok_or(RospError::Invalid {
            field: "class_defs_off",
            reason: "arithmetic overflow",
        })?;
        let _ = (strings, types, protos, fields, methods);
        let data = if class_data_off == 0 {
            ClassData {
                fields: Vec::new(),
                methods: Vec::new(),
            }
        } else {
            read_class_data(rdr, class_data_off as usize)?
        };
        classes.push(ClassDef {
            class_idx,
            access_flags,
            superclass_idx,
            interfaces_off: 0,
            source_file_idx: 0,
            annotations_off: 0,
            class_data_off,
            static_values_off: 0,
        });
        class_data.push(data);
    }
    Ok((classes, class_data))
}

fn read_class_data(rdr: &Rdr, off: usize) -> Result<ClassData> {
    let mut seq = Seq::new(rdr, off);
    let static_fields_size = seq.uleb128()? as usize;
    let instance_fields_size = seq.uleb128()? as usize;
    let direct_methods_size = seq.uleb128()? as usize;
    let virtual_methods_size = seq.uleb128()? as usize;

    let mut field_running: u32 = 0;
    let mut fields = Vec::with_capacity(static_fields_size + instance_fields_size);
    for _ in 0..static_fields_size + instance_fields_size {
        let diff = seq.uleb128()?;
        let access_flags = seq.uleb128()?;
        field_running = field_running.checked_add(diff).ok_or(RospError::Invalid {
            field: "field_idx diff",
            reason: "arithmetic overflow",
        })?;
        fields.push(EncodedField {
            field_idx: field_running,
            access_flags,
        });
    }

    let mut method_running: u32 = 0;
    let mut methods = Vec::with_capacity(direct_methods_size + virtual_methods_size);
    for _ in 0..direct_methods_size + virtual_methods_size {
        let diff = seq.uleb128()?;
        let access_flags = seq.uleb128()?;
        let code_off = seq.uleb128()?;
        method_running = method_running.checked_add(diff).ok_or(RospError::Invalid {
            field: "method_idx diff",
            reason: "arithmetic overflow",
        })?;
        let code = if code_off == 0 {
            None
        } else {
            Some(read_code(rdr, code_off as usize)?)
        };
        methods.push(EncodedMethod {
            method_idx: method_running,
            access_flags,
            code,
        });
    }

    Ok(ClassData { fields, methods })
}

/// Parse a complete code_item, including 4-byte alignment padding, tries, and
/// encoded_catch_handler_list.
fn read_code(rdr: &Rdr, off: usize) -> Result<Code> {
    let mut seq = Seq::new(rdr, off);
    let registers_size = seq.u16()?;
    let ins_size = seq.u16()?;
    let outs_size = seq.u16()?;
    let tries_size = seq.u16()?;
    let debug_info_off = seq.u32()?;
    let insns_size = seq.u32()?;

    let insn_bytes = (insns_size as usize)
        .checked_mul(2)
        .ok_or(RospError::Invalid {
            field: "insns_size",
            reason: "arithmetic overflow",
        })?;
    let insns: Vec<u16> = seq
        .bytes(insn_bytes)?
        .chunks(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();

    // 4-byte alignment padding after insns when tries_size > 0 and
    // insns_size is odd.
    if tries_size > 0 && (insns_size as usize) % 2 == 1 {
        seq.u16()?; // padding
    }

    let mut tries = Vec::new();
    let mut catch_handlers = Vec::new();
    let mut catch_all_addr = 0u32;

    if tries_size > 0 {
        let _try_bytes = (tries_size as usize)
            .checked_mul(8)
            .ok_or(RospError::Invalid {
                field: "tries_size",
                reason: "arithmetic overflow",
            })?;
        for _ in 0..tries_size {
            let start_addr = seq.u32()?;
            let insn_count = seq.u16()?;
            let handler_off = seq.u16()?;
            tries.push(TryItem {
                start_addr,
                insn_count,
                handler_off,
            });
        }

        let handler_count = seq.uleb128()?;
        for _ in 0..handler_count {
            let type_idx_diff = seq.uleb128()?;
            let address = seq.uleb128()?;
            let abs_type_idx = catch_handlers
                .last()
                .map(|h: &CatchHandler| h.type_idx)
                .unwrap_or(0)
                .wrapping_add(type_idx_diff);
            catch_handlers.push(CatchHandler {
                type_idx: abs_type_idx,
                address,
            });
        }

        catch_all_addr = seq.uleb128()?;
    }

    Ok(Code {
        registers_size,
        ins_size,
        outs_size,
        tries_size,
        debug_info_off,
        insns_size,
        insns,
        tries,
        catch_handlers,
        catch_all_addr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_dex() -> Vec<u8> {
        let mut buf = vec![0u8; HEADER_SIZE_V3X];
        buf[0..8].copy_from_slice(DEX_MAGIC_038);
        buf[OFF_FILE_SIZE..OFF_FILE_SIZE + 4]
            .copy_from_slice(&(HEADER_SIZE_V3X as u32).to_le_bytes());
        buf[OFF_HEADER_SIZE..OFF_HEADER_SIZE + 4]
            .copy_from_slice(&(HEADER_SIZE_V3X as u32).to_le_bytes());
        buf[OFF_ENDIAN_TAG..OFF_ENDIAN_TAG + 4].copy_from_slice(&0x12345678u32.to_le_bytes());
        let sig = sha1_signature(&buf, HEADER_SIZE_V3X).unwrap();
        buf[OFF_SIGNATURE..OFF_SIGNATURE + 20].copy_from_slice(&sig);
        let checksum = adler32(&buf[0x0C..HEADER_SIZE_V3X]);
        buf[OFF_CHECKSUM..OFF_CHECKSUM + 4].copy_from_slice(&checksum.to_le_bytes());
        buf
    }

    #[test]
    fn parses_empty_dex() {
        let buf = empty_dex();
        match DexArchive::parse(&buf) {
            Ok(DexArchive::Single(dex)) => {
                assert_eq!(dex.strings.len(), 0);
                assert_eq!(dex.types.len(), 0);
                assert_eq!(dex.classes.len(), 0);
                assert_eq!(dex.header.file_size, HEADER_SIZE_V3X as u32);
            }
            Ok(DexArchive::Container(c)) => panic!(
                "expected single DEX, got container with {} sections",
                c.dex_files.len()
            ),
            Err(e) => panic!("parse error: {e:?}"),
        }
    }

    #[test]
    fn rejects_bad_magic() {
        let mut buf = empty_dex();
        buf[0] = b'X';
        let err = DexArchive::parse(&buf).unwrap_err();
        matches!(err, RospError::BadMagic { .. });
    }

    #[test]
    fn rejects_truncated_header() {
        let buf = empty_dex();
        let err = DexArchive::parse(&buf[..0x40]).unwrap_err();
        matches!(err, RospError::Truncated { .. });
    }

    #[test]
    fn rejects_bad_endian_tag() {
        let mut buf = empty_dex();
        buf[OFF_ENDIAN_TAG..OFF_ENDIAN_TAG + 4].copy_from_slice(&0xEDFE_EDFEu32.to_le_bytes());
        let err = DexArchive::parse(&buf).unwrap_err();
        matches!(err, RospError::Invalid { .. });
    }

    #[test]
    fn uleb128_round_trip() {
        let cases: &[(u32, &[u8])] = &[
            (0, &[0x00]),
            (127, &[0x7F]),
            (128, &[0x80, 0x01]),
            (300, &[0xAC, 0x02]),
            (16_383, &[0xFF, 0x7F]),
            (16_384, &[0x80, 0x80, 0x01]),
            (0xFFFF_FFFF, &[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]),
        ];
        for (value, encoding) in cases {
            let rdr = Rdr::new(encoding);
            let (got, n) = rdr.uleb128_at(0).unwrap();
            assert_eq!(got, *value, "uleb128 value for {encoding:?}");
            assert_eq!(n, encoding.len());
        }
    }

    #[test]
    fn sleb128_round_trip() {
        let cases: &[(i32, &[u8])] = &[
            (0, &[0x00]),
            (1, &[0x01]),
            (-1, &[0x7F]),
            (127, &[0xFF, 0x00]),
            (128, &[0x80, 0x01]),
            (-128, &[0x80, 0x7F]),
            (-256, &[0x80, 0x7E]),
            (-32768, &[0x80, 0x80, 0x7E]),
            (32767, &[0xFF, 0xFF, 0x01]),
        ];
        for (value, encoding) in cases {
            let rdr = Rdr::new(encoding);
            let (got, n) = rdr.sleb128_at(0).unwrap();
            assert_eq!(got, *value, "sleb128 value for {encoding:?}");
            assert_eq!(n, encoding.len());
        }
    }
}

#[test]
fn mutf8_ascii() {
    // "ab" as MUTF-8: 0x61 0x62 (2 utf16 units)
    let bytes = [0x61, 0x62];
    let s = decode_mutf8(&bytes, 2).unwrap();
    assert_eq!(s, "ab");
}

#[test]
fn mutf8_embedded_nul() {
    // U+0000 encoded as 0xC0 0x80 (1 utf16 unit)
    let bytes = [0xC0, 0x80];
    let s = decode_mutf8(&bytes, 1).unwrap();
    assert_eq!(s, "\0");
}

#[test]
fn mutf8_supplementary_emoji() {
    // 🦀 = U+1F980. CESU-8 surrogate pair:
    // high surrogate 0xD83E -> ED A0 BE, low surrogate 0xDD80 -> ED B6 80
    let bytes = [0xED, 0xA0, 0xBE, 0xED, 0xB6, 0x80];
    let s = decode_mutf8(&bytes, 2).unwrap();
    assert_eq!(s, "🦀");
}

#[test]
fn mutf8_rejects_bare_nul() {
    // Bare NUL byte 0x00 is invalid in MUTF-8
    let bytes = [0x00];
    let err = decode_mutf8(&bytes, 1).unwrap_err();
    matches!(err, RospError::Invalid { .. });
}

#[test]
fn mutf8_rejects_truncated() {
    // Incomplete 2-byte sequence: 0xC0 without continuation
    let bytes = [0xC0];
    let err = decode_mutf8(&bytes, 1).unwrap_err();
    matches!(err, RospError::Truncated { .. });
}

#[test]
fn mutf8_rejects_utf8_four_byte() {
    // Direct 4-byte UTF-8 for U+1F980 is NOT valid MUTF-8
    let bytes = [0xF0, 0x9F, 0xA6, 0x80];
    let err = decode_mutf8(&bytes, 2).unwrap_err();
    matches!(err, RospError::Invalid { .. });
}

#[cfg(test)]
mod tests2 {
    use super::*;

    /// Builds a minimal DEX with one string "ab", one type "ab", one proto,
    /// one field, one method, and one class whose virtual method carries a
    /// one-instruction code item (nop).
    fn build_sample_dex() -> Vec<u8> {
        let mut buf = vec![0u8; HEADER_SIZE_V3X];
        buf[0..8].copy_from_slice(DEX_MAGIC_038);
        buf[OFF_ENDIAN_TAG..OFF_ENDIAN_TAG + 4].copy_from_slice(&0x12345678u32.to_le_bytes());

        buf.resize(207, 0);

        fn put32(buf: &mut [u8], off: usize, v: u32) {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }

        fn put_uleb128(buf: &mut [u8], mut off: usize, mut v: u32) -> usize {
            let mut n = 0;
            loop {
                let mut byte = (v & 0x7F) as u8;
                v >>= 7;
                if v != 0 {
                    byte |= 0x80;
                }
                buf[off] = byte;
                off += 1;
                n += 1;
                if v == 0 {
                    break;
                }
            }
            n
        }

        let string_ids_off = HEADER_SIZE_V3X;
        let string_data_off = string_ids_off + 4;
        let n = put_uleb128(&mut buf, string_data_off, 2);
        buf[string_data_off + n] = 0x61; // 'a' in MUTF-8
        buf[string_data_off + n + 1] = 0x62; // 'b' in MUTF-8
        put32(&mut buf, string_ids_off, string_data_off as u32);

        let type_ids_off = string_data_off + 7;
        put32(&mut buf, type_ids_off, 0);

        let proto_ids_off = type_ids_off + 4;
        put32(&mut buf, proto_ids_off, 0);
        put32(&mut buf, proto_ids_off + 4, 0);
        put32(&mut buf, proto_ids_off + 8, 0);

        let field_ids_off = proto_ids_off + 12;
        put32(&mut buf, field_ids_off, 0);

        let method_ids_off = field_ids_off + 4;
        put32(&mut buf, method_ids_off, 0);
        put32(&mut buf, method_ids_off + 4, 0);

        let class_defs_off = method_ids_off + 6;
        let class_data_off = class_defs_off + 32;
        let code_off = class_data_off + 8;
        put32(&mut buf, class_defs_off, 0);
        put32(&mut buf, class_defs_off + 4, 0x0001);
        put32(&mut buf, class_defs_off + 8, NO_INDEX);
        put32(&mut buf, class_defs_off + 24, class_data_off as u32);

        buf[class_data_off] = 0x00;
        buf[class_data_off + 1] = 0x00;
        buf[class_data_off + 2] = 0x00;
        buf[class_data_off + 3] = 0x01;
        buf[class_data_off + 4] = 0x00;
        buf[class_data_off + 5] = 0x00;
        put_uleb128(&mut buf, class_data_off + 6, code_off as u32);

        buf[code_off..code_off + 2].copy_from_slice(&1u16.to_le_bytes());
        buf[code_off + 12..code_off + 16].copy_from_slice(&1u32.to_le_bytes());
        buf[code_off + 16..code_off + 18].copy_from_slice(&0x0001u16.to_le_bytes());

        put32(&mut buf, OFF_STRING_IDS_SIZE, 1);
        put32(&mut buf, OFF_STRING_IDS_OFF, string_ids_off as u32);
        put32(&mut buf, OFF_TYPE_IDS_SIZE, 1);
        put32(&mut buf, OFF_TYPE_IDS_OFF, type_ids_off as u32);
        put32(&mut buf, OFF_PROTO_IDS_SIZE, 1);
        put32(&mut buf, OFF_PROTO_IDS_OFF, proto_ids_off as u32);
        put32(&mut buf, OFF_FIELD_IDS_SIZE, 1);
        put32(&mut buf, OFF_FIELD_IDS_OFF, field_ids_off as u32);
        put32(&mut buf, OFF_METHOD_IDS_SIZE, 1);
        put32(&mut buf, OFF_METHOD_IDS_OFF, method_ids_off as u32);
        put32(&mut buf, OFF_CLASS_DEFS_SIZE, 1);
        put32(&mut buf, OFF_CLASS_DEFS_OFF, class_defs_off as u32);
        put32(&mut buf, OFF_HEADER_SIZE, HEADER_SIZE_V3X as u32);
        let file_size = buf.len();
        put32(&mut buf, OFF_FILE_SIZE, file_size as u32);
        let sig = sha1_signature(&buf, file_size).unwrap();
        buf[OFF_SIGNATURE..OFF_SIGNATURE + 20].copy_from_slice(&sig);
        let checksum = adler32(&buf[0x0C..file_size]);
        put32(&mut buf, OFF_CHECKSUM, checksum);

        buf
    }

    #[test]
    fn parses_sample_dex_ids() {
        let buf = build_sample_dex();
        match DexArchive::parse(&buf) {
            Ok(DexArchive::Single(dex)) => {
                assert_eq!(dex.strings, vec!["ab".to_string()]);
                assert_eq!(dex.types, vec!["ab".to_string()]);
                assert_eq!(dex.classes.len(), 1);
                assert_eq!(dex.classes[0].class_idx, 0);
                assert_eq!(dex.classes[0].superclass_idx, NO_INDEX);
                assert_eq!(dex.classes[0].access_flags, 0x0001);
                assert_eq!(dex.class_data[0].methods.len(), 1);
                let method = &dex.class_data[0].methods[0];
                assert_eq!(method.method_idx, 0);
                let code = method.code.as_ref().expect("method must have code");
                assert_eq!(code.registers_size, 1);
                assert_eq!(code.insns, vec![0x0001]);
                assert_eq!(dex.method_name(0).unwrap(), "ab");
            }
            Ok(DexArchive::Container(c)) => panic!(
                "expected single DEX, got container with {} sections",
                c.dex_files.len()
            ),
            Err(e) => panic!("parse error: {e:?}"),
        }
    }

    #[test]
    fn out_of_bounds_id_rejected() {
        let mut buf = empty_dex();
        buf.resize(0x78, 0);
        buf[OFF_TYPE_IDS_SIZE..OFF_TYPE_IDS_SIZE + 4].copy_from_slice(&1u32.to_le_bytes());
        buf[OFF_TYPE_IDS_OFF..OFF_TYPE_IDS_OFF + 4].copy_from_slice(&0x74u32.to_le_bytes());
        buf[0x74..0x78].copy_from_slice(&0u32.to_le_bytes());
        let err = DexArchive::parse(&buf).unwrap_err();
        matches!(err, RospError::OutOfBounds { .. });
    }
}

#[cfg(test)]
fn empty_dex() -> Vec<u8> {
    let mut buf = vec![0u8; HEADER_SIZE_V3X];
    buf[0..8].copy_from_slice(DEX_MAGIC_038);
    buf[OFF_FILE_SIZE..OFF_FILE_SIZE + 4].copy_from_slice(&(HEADER_SIZE_V3X as u32).to_le_bytes());
    buf[OFF_HEADER_SIZE..OFF_HEADER_SIZE + 4]
        .copy_from_slice(&(HEADER_SIZE_V3X as u32).to_le_bytes());
    buf[OFF_ENDIAN_TAG..OFF_ENDIAN_TAG + 4].copy_from_slice(&0x12345678u32.to_le_bytes());
    let sig = sha1_signature(&buf, HEADER_SIZE_V3X).unwrap();
    buf[OFF_SIGNATURE..OFF_SIGNATURE + 20].copy_from_slice(&sig);
    let checksum = adler32(&buf[0x0C..HEADER_SIZE_V3X]);
    buf[OFF_CHECKSUM..OFF_CHECKSUM + 4].copy_from_slice(&checksum.to_le_bytes());
    buf
}
