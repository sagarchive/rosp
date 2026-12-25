//! Android binary resources: compiled XML and `resources.arsc`.

use crate::bytes::{invalid, u8_at, u16_at, u32_at, window};
use alloc::{collections::BTreeMap, string::String, vec::Vec};
use rosp_contracts::Result;

const NONE: u32 = u32::MAX;

/// A typed resource value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Reference(u32),
    String(String),
    Float(f32),
    /// Raw complex dimension; see [`Value::dimension_px`].
    Dimension(u32),
    Int(i32),
    Bool(bool),
    Color(u32),
    Other {
        kind: u8,
        data: u32,
    },
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i32> {
        match *self {
            Value::Int(v) => Some(v),
            Value::Color(v) => Some(v as i32),
            Value::Bool(v) => Some(v as i32),
            _ => None,
        }
    }

    /// Size in pixels at `density` pixels per dp (px, dp and sp units).
    pub fn dimension_px(&self, density: f32) -> Option<f32> {
        let Value::Dimension(data) = *self else {
            return None;
        };
        const RADIX: [f32; 4] = [1.0, 1.0 / 128.0, 1.0 / 32768.0, 1.0 / 8388608.0];
        let value = (data as i32 >> 8) as f32 * RADIX[(data >> 4 & 3) as usize];
        Some(match data & 0xF {
            1 | 2 => value * density,
            _ => value,
        })
    }

    fn decode(data: &[u8], at: usize, strings: &[String]) -> Result<Self> {
        let kind = u8_at(data, at + 3)?;
        let raw = u32_at(data, at + 4)?;
        Ok(match kind {
            0x00 => Value::Null,
            0x01 => Value::Reference(raw),
            0x03 => Value::String(
                strings
                    .get(raw as usize)
                    .cloned()
                    .ok_or(invalid("resource_value", "string index out of range"))?,
            ),
            0x04 => Value::Float(f32::from_bits(raw)),
            0x05 => Value::Dimension(raw),
            0x10 | 0x11 => Value::Int(raw as i32),
            0x12 => Value::Bool(raw != 0),
            0x1c..=0x1f => Value::Color(raw),
            _ => Value::Other { kind, data: raw },
        })
    }
}

/// One attribute. `res_id` is the framework ID when the name has one; build
/// tools may strip the name itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Attribute {
    pub name: String,
    pub res_id: u32,
    pub value: Value,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Element {
    pub name: String,
    pub attributes: Vec<Attribute>,
    pub children: Vec<Element>,
}

impl Element {
    /// Attribute value by framework resource ID.
    pub fn attr(&self, res_id: u32) -> Option<&Value> {
        self.attributes
            .iter()
            .find(|a| a.res_id == res_id)
            .map(|a| &a.value)
    }

    /// Attribute value by name, for attributes without a resource ID.
    pub fn named(&self, name: &str) -> Option<&Value> {
        self.attributes
            .iter()
            .find(|a| a.name == name)
            .map(|a| &a.value)
    }

    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children.iter().filter(move |c| c.name == name)
    }
}

/// `(type, header size, whole chunk)` for the chunk at `at`.
fn chunk(data: &[u8], at: usize) -> Result<(u16, usize, &[u8])> {
    let kind = u16_at(data, at)?;
    let header = u16_at(data, at + 2)? as usize;
    let size = u32_at(data, at + 4)? as usize;
    if header < 8 || size < header {
        return Err(invalid("resource_chunk", "bad size"));
    }
    Ok((kind, header, window(data, at, size)?))
}

fn string_pool(pool: &[u8]) -> Result<Vec<String>> {
    let (kind, header, pool) = chunk(pool, 0)?;
    if kind != 0x0001 {
        return Err(invalid("string_pool", "wrong chunk type"));
    }
    let count = u32_at(pool, 8)? as usize;
    let utf8 = u32_at(pool, 16)? & 0x100 != 0;
    let start = u32_at(pool, 20)? as usize;
    window(pool, header, count.saturating_mul(4))?;
    // Lengths take one unit, or two when the high bit is set.
    let len8 = |at: usize| -> Result<(usize, usize)> {
        let a = u8_at(pool, at)? as usize;
        Ok(if a & 0x80 != 0 {
            ((a & 0x7F) << 8 | u8_at(pool, at + 1)? as usize, at + 2)
        } else {
            (a, at + 1)
        })
    };
    (0..count)
        .map(|i| {
            let at = start + u32_at(pool, header + 4 * i)? as usize;
            if utf8 {
                let (_, at) = len8(at)?; // length in UTF-16 units
                let (len, at) = len8(at)?;
                Ok(String::from_utf8_lossy(window(pool, at, len)?).into_owned())
            } else {
                let a = u16_at(pool, at)? as usize;
                let (len, at) = if a & 0x8000 != 0 {
                    ((a & 0x7FFF) << 16 | u16_at(pool, at + 2)? as usize, at + 4)
                } else {
                    (a, at + 2)
                };
                let units = window(pool, at, len.saturating_mul(2))?
                    .as_chunks()
                    .0
                    .iter()
                    .map(|&c| u16::from_le_bytes(c));
                Ok(char::decode_utf16(units)
                    .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .collect())
            }
        })
        .collect()
}

/// Parse compiled XML and return its root element.
pub fn parse_xml(data: &[u8]) -> Result<Element> {
    let (kind, header, data) = chunk(data, 0)?;
    if kind != 0x0003 {
        return Err(invalid("binary_xml", "not a compiled XML file"));
    }
    let mut strings = Vec::new();
    let mut ids: Vec<u32> = Vec::new();
    let mut stack: Vec<Element> = Vec::new();
    let mut at = header;
    while at < data.len() {
        let (kind, header, body) = chunk(data, at)?;
        let text = |i: u32| -> Result<String> {
            strings
                .get(i as usize)
                .cloned()
                .ok_or(invalid("binary_xml", "string index out of range"))
        };
        match kind {
            0x0001 => strings = string_pool(body)?,
            0x0180 => {
                ids = body[header..]
                    .as_chunks()
                    .0
                    .iter()
                    .map(|&c| u32::from_le_bytes(c))
                    .collect();
            }
            0x0102 => {
                if stack.len() >= 128 {
                    return Err(invalid("binary_xml", "nested too deeply"));
                }
                let mut element = Element {
                    name: text(u32_at(body, header + 4)?)?,
                    ..Element::default()
                };
                let first = header + u16_at(body, header + 8)? as usize;
                let stride = u16_at(body, header + 10)? as usize;
                for i in 0..u16_at(body, header + 12)? as usize {
                    let a = first + i * stride;
                    let name = u32_at(body, a + 4)?;
                    let value = match u32_at(body, a + 8)? {
                        NONE => Value::decode(body, a + 12, &strings)?,
                        raw => match Value::decode(body, a + 12, &strings)? {
                            Value::String(_) => Value::String(text(raw)?),
                            typed => typed,
                        },
                    };
                    element.attributes.push(Attribute {
                        name: text(name)?,
                        res_id: ids.get(name as usize).copied().unwrap_or(0),
                        value,
                    });
                }
                stack.push(element);
            }
            0x0103 => {
                let done = stack
                    .pop()
                    .ok_or(invalid("binary_xml", "unbalanced end tag"))?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(done),
                    None => return Ok(done),
                }
            }
            _ => {}
        }
        at += body.len();
    }
    Err(invalid("binary_xml", "no complete root element"))
}

/// Resource table, reduced to the default configuration of each entry.
///
/// Densities, locales and other qualifiers are ignored, and so are styles and
/// other bag values.
#[derive(Debug, Clone, Default)]
pub struct ResourceTable {
    values: BTreeMap<u32, Value>,
    names: BTreeMap<u32, String>,
}

impl ResourceTable {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let (kind, header, data) = chunk(data, 0)?;
        if kind != 0x0002 {
            return Err(invalid("resources.arsc", "not a resource table"));
        }
        let mut table = ResourceTable::default();
        let mut strings = Vec::new();
        let mut at = header;
        while at < data.len() {
            let (kind, _, body) = chunk(data, at)?;
            match kind {
                0x0001 => strings = string_pool(body)?,
                0x0200 => table.package(body, &strings)?,
                _ => {}
            }
            at += body.len();
        }
        Ok(table)
    }

    fn package(&mut self, pkg: &[u8], strings: &[String]) -> Result<()> {
        let (_, header, _) = chunk(pkg, 0)?;
        let id = u32_at(pkg, 8)? << 24;
        let pool_at = |at: usize| -> Result<Vec<String>> {
            let off = u32_at(pkg, at)? as usize;
            string_pool(window(pkg, off, pkg.len().saturating_sub(off))?)
        };
        let types = pool_at(268)?;
        let keys = pool_at(276)?;
        let mut at = header;
        while at < pkg.len() {
            let (kind, header, body) = chunk(pkg, at)?;
            if kind == 0x0201 {
                let type_id = u8_at(body, 8)? as u32;
                let count = u32_at(body, 12)? as usize;
                let start = u32_at(body, 16)? as usize;
                // An all-zero configuration (after its size) is the default.
                let config = window(body, 20, u32_at(body, 20)? as usize)?;
                let default = config.iter().skip(4).all(|&b| b == 0);
                if u8_at(body, 9)? != 0 {
                    return Err(invalid("resources.arsc", "sparse types not supported"));
                }
                let type_name = types.get((type_id as usize).wrapping_sub(1));
                for i in 0..count {
                    let off = u32_at(body, header + 4 * i)?;
                    if off == NONE {
                        continue;
                    }
                    let res = id | type_id << 16 | i as u32;
                    let entry = start + off as usize;
                    let key = u32_at(body, entry + 4)? as usize;
                    if let (Some(t), Some(k)) = (type_name, keys.get(key)) {
                        self.names.insert(res, alloc::format!("{t}/{k}"));
                    }
                    let complex = u16_at(body, entry + 2)? & 1 != 0;
                    if !complex && (default || !self.values.contains_key(&res)) {
                        let at = entry + u16_at(body, entry)? as usize;
                        self.values.insert(res, Value::decode(body, at, strings)?);
                    }
                }
            }
            at += body.len();
        }
        Ok(())
    }

    /// Follow references from `id` to a concrete value.
    pub fn resolve(&self, id: u32) -> Option<&Value> {
        let mut value = self.values.get(&id)?;
        for _ in 0..16 {
            match value {
                Value::Reference(next) => value = self.values.get(next)?,
                _ => return Some(value),
            }
        }
        None
    }

    /// Replace a reference with the value it points at, when known.
    pub fn deref<'a>(&'a self, value: &'a Value) -> &'a Value {
        match value {
            Value::Reference(id) => self.resolve(*id).unwrap_or(value),
            _ => value,
        }
    }

    /// `type/name` of a resource, for diagnostics.
    pub fn name(&self, id: u32) -> Option<&str> {
        self.names.get(&id).map(String::as_str)
    }
}
