//! Object heap: handle-indexed slots with mark-and-sweep collection.

use crate::vm::ClassId;
use alloc::{boxed::Box, rc::Rc, vec::Vec};

/// Object handle. 0 is `null`.
pub type Ref = u32;

/// What native state a class's instances start with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Plain,
    Str,
    Builder,
    List,
    Map,
    Boxed,
    Iter,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Array {
    Boolean(Box<[u8]>),
    Byte(Box<[i8]>),
    Char(Box<[u16]>),
    Short(Box<[i16]>),
    /// `int` and `float` share 32-bit storage; `aget`/`aput` do not tell them apart.
    Word(Box<[u32]>),
    /// `long` and `double`.
    Wide(Box<[u64]>),
    Ref(Box<[Ref]>),
}

impl Array {
    /// Zeroed array for a primitive descriptor character, or references.
    pub fn new(element: u8, len: usize) -> Self {
        match element {
            b'Z' => Array::Boolean(alloc::vec![0; len].into()),
            b'B' => Array::Byte(alloc::vec![0; len].into()),
            b'C' => Array::Char(alloc::vec![0; len].into()),
            b'S' => Array::Short(alloc::vec![0; len].into()),
            b'I' | b'F' => Array::Word(alloc::vec![0; len].into()),
            b'J' | b'D' => Array::Wide(alloc::vec![0; len].into()),
            _ => Array::Ref(alloc::vec![0; len].into()),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Array::Boolean(a) => a.len(),
            Array::Byte(a) => a.len(),
            Array::Char(a) => a.len(),
            Array::Short(a) => a.len(),
            Array::Word(a) => a.len(),
            Array::Wide(a) => a.len(),
            Array::Ref(a) => a.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Bytes per element for a descriptor character.
    pub fn width(element: u8) -> usize {
        match element {
            b'Z' | b'B' => 1,
            b'C' | b'S' => 2,
            b'J' | b'D' => 8,
            _ => 4,
        }
    }

    pub fn get(&self, i: usize) -> Option<u64> {
        Some(match self {
            Array::Boolean(a) => *a.get(i)? as u64,
            Array::Byte(a) => *a.get(i)? as i32 as u32 as u64,
            Array::Char(a) => *a.get(i)? as u64,
            Array::Short(a) => *a.get(i)? as i32 as u32 as u64,
            Array::Word(a) | Array::Ref(a) => *a.get(i)? as u64,
            Array::Wide(a) => *a.get(i)?,
        })
    }

    pub fn set(&mut self, i: usize, v: u64) -> Option<()> {
        match self {
            Array::Boolean(a) => *a.get_mut(i)? = v as u8 & 1,
            Array::Byte(a) => *a.get_mut(i)? = v as i8,
            Array::Char(a) => *a.get_mut(i)? = v as u16,
            Array::Short(a) => *a.get_mut(i)? = v as i16,
            Array::Word(a) | Array::Ref(a) => *a.get_mut(i)? = v as u32,
            Array::Wide(a) => *a.get_mut(i)? = v,
        }
        Some(())
    }
}

/// One `HashMap` entry.
#[derive(Debug, Clone, Copy)]
pub struct Node {
    pub hash: i32,
    pub key: Ref,
    pub value: Ref,
}

/// Native state attached to an object.
#[derive(Debug, Clone)]
pub enum Payload {
    None,
    Str(Rc<[u16]>),
    Builder(Vec<u16>),
    Array(Array),
    List(Vec<Ref>),
    /// Buckets laid out as `java.util.HashMap` does, so iteration order matches.
    Map(Vec<Vec<Node>>, usize),
    /// Raw bits of a boxed primitive; the class gives the type.
    Boxed(u64),
    Iter {
        list: Ref,
        next: usize,
    },
    Class(ClassId),
}

impl Payload {
    pub fn new(kind: Kind) -> Self {
        match kind {
            Kind::Plain => Payload::None,
            Kind::Str => Payload::Str(Rc::from([])),
            Kind::Builder => Payload::Builder(Vec::new()),
            Kind::List => Payload::List(Vec::new()),
            Kind::Map => Payload::Map(Vec::new(), 0),
            Kind::Boxed => Payload::Boxed(0),
            Kind::Iter => Payload::Iter { list: 0, next: 0 },
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Payload::Str(s) => s.len() * 2,
            Payload::Builder(s) => s.capacity() * 2,
            Payload::Array(a) => {
                a.len()
                    * match a {
                        Array::Boolean(_) | Array::Byte(_) => 1,
                        Array::Char(_) | Array::Short(_) => 2,
                        Array::Word(_) | Array::Ref(_) => 4,
                        Array::Wide(_) => 8,
                    }
            }
            Payload::List(l) => l.capacity() * 4,
            Payload::Map(b, n) => b.len() * 24 + n * 12,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Object {
    pub class: ClassId,
    /// Instance fields, one 64-bit slot each.
    pub fields: Box<[u64]>,
    pub payload: Payload,
    marked: bool,
}

impl Object {
    fn bytes(&self) -> usize {
        size_of::<Option<Object>>() + self.fields.len() * 8 + self.payload.bytes()
    }
}

#[derive(Default)]
pub struct Heap {
    slots: Vec<Option<Object>>,
    free: Vec<Ref>,
    used: usize,
    pub collections: usize,
}

impl Heap {
    pub fn new() -> Self {
        Heap {
            slots: Vec::from([None]), // handle 0 is null
            ..Heap::default()
        }
    }

    pub fn used(&self) -> usize {
        self.used
    }

    pub fn alloc(&mut self, class: ClassId, fields: usize, payload: Payload) -> Ref {
        let object = Object {
            class,
            fields: alloc::vec![0; fields].into(),
            payload,
            marked: false,
        };
        self.used += object.bytes();
        match self.free.pop() {
            Some(at) => {
                self.slots[at as usize] = Some(object);
                at
            }
            None => {
                self.slots.push(Some(object));
                (self.slots.len() - 1) as Ref
            }
        }
    }

    pub fn get(&self, at: Ref) -> Option<&Object> {
        self.slots.get(at as usize)?.as_ref()
    }

    pub fn get_mut(&mut self, at: Ref) -> Option<&mut Object> {
        self.slots.get_mut(at as usize)?.as_mut()
    }

    /// Account for growth of a payload that was changed in place.
    pub fn grew(&mut self, bytes: usize) {
        self.used += bytes;
    }

    /// Free everything unreachable from `roots`. `ref_fields` says which field
    /// slots of a class hold references. Root words may be stale or not
    /// references at all; they are ignored when they name no live object.
    pub fn collect(
        &mut self,
        roots: impl Iterator<Item = Ref>,
        ref_fields: impl Fn(ClassId) -> Rc<[bool]>,
    ) {
        let mut work: Vec<Ref> = roots.collect();
        while let Some(at) = work.pop() {
            let Some(Some(object)) = self.slots.get_mut(at as usize) else {
                continue;
            };
            if core::mem::replace(&mut object.marked, true) {
                continue;
            }
            let refs = ref_fields(object.class);
            work.extend(
                object
                    .fields
                    .iter()
                    .zip(refs.iter())
                    .filter(|(v, is_ref)| **is_ref && **v != 0)
                    .map(|(v, _)| *v as Ref),
            );
            match &object.payload {
                Payload::Array(Array::Ref(items)) => work.extend(items.iter().filter(|r| **r != 0)),
                Payload::List(items) => work.extend(items.iter().filter(|r| **r != 0)),
                Payload::Map(buckets, _) => {
                    work.extend(buckets.iter().flatten().flat_map(|n| [n.key, n.value]))
                }
                Payload::Iter { list, .. } => work.push(*list),
                _ => {}
            }
        }
        self.used = 0;
        self.collections += 1;
        for (at, slot) in self.slots.iter_mut().enumerate().skip(1) {
            match slot {
                Some(object) if object.marked => {
                    object.marked = false;
                    self.used += object.bytes();
                }
                Some(_) => {
                    *slot = None;
                    self.free.push(at as Ref);
                }
                None => {}
            }
        }
    }
}
