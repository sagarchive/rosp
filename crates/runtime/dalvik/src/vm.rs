//! Classes, linking, calls and exceptions.

use crate::corelib;
use crate::heap::{Array, Heap, Kind, Object, Payload, Ref};
use crate::{text, verify};
use alloc::{
    borrow::ToOwned, boxed::Box, collections::BTreeMap, format, rc::Rc, string::String, vec::Vec,
};
use core::any::Any;
use rosp_contracts::{Result as FormatResult, RospError};
use rosp_dex_format::{Code, DexFile, EncodedValue, NO_INDEX};

pub type ClassId = u32;
/// Interned `name(params)return`.
type Selector = u32;

pub const ACC_STATIC: u32 = 0x8;
const ACC_INTERFACE: u32 = 0x200;
const ACC_ABSTRACT: u32 = 0x400;

/// Why execution stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trap {
    /// A Java exception is propagating.
    Throw(Ref),
    /// `System.exit`.
    Exit(i32),
}

pub type VmResult<T> = Result<T, Trap>;

/// Implementation of a method in Rust. Arguments are 32-bit words: `this`
/// first for instance methods, and two words (low first) per long or double.
///
/// Collection can only happen while bytecode runs. A native method that calls
/// back into bytecode must [`Vm::pin`] any reference it still needs that is not
/// one of its arguments or reachable from them.
pub type NativeFn = fn(&mut Vm, &[u32]) -> VmResult<u64>;

/// Constant for a static field of a native class.
#[derive(Debug, Clone, Copy)]
pub enum Static {
    Int(i32),
    Wide(u64),
    /// An instance of the named class, created on registration.
    New(&'static str),
    /// A cached boxed primitive.
    Boxed(u8, u64),
    /// The `Class` object of a descriptor.
    Class(&'static str),
}

/// A class implemented in Rust.
pub struct ClassDecl {
    pub name: &'static str,
    pub superclass: &'static str,
    pub interfaces: &'static [&'static str],
    pub kind: Kind,
    pub fields: &'static [(&'static str, &'static str)],
    pub statics: &'static [(&'static str, &'static str, Static)],
    /// `(selector, access flags, implementation)`.
    pub methods: &'static [(&'static str, u32, NativeFn)],
}

/// Services the embedding process provides.
pub trait Host {
    fn write(&mut self, bytes: &[u8]);
    fn millis(&mut self) -> u64;
}

#[derive(Debug, Clone, Copy)]
pub struct VmConfig {
    /// Live heap limit in bytes; exceeding it raises `OutOfMemoryError`.
    pub heap_limit: usize,
    /// Nested calls allowed before `StackOverflowError`. Each uses native stack.
    pub max_depth: usize,
    /// Stop with exit code 124 after this many steps; see [`Vm::steps`].
    pub max_steps: u64,
}

impl Default for VmConfig {
    fn default() -> Self {
        VmConfig {
            heap_limit: 16 << 20,
            max_depth: 1000,
            max_steps: u64::MAX,
        }
    }
}

pub enum Body {
    Dex(usize, Code),
    Native(NativeFn),
    Abstract,
}

pub struct Method {
    pub class: ClassId,
    selector: Selector,
    pub flags: u32,
    /// Argument words including `this`.
    pub args: usize,
    pub body: Body,
    verified: core::cell::Cell<bool>,
}

#[derive(Clone, Copy, PartialEq)]
enum Init {
    Pending,
    Started,
    Failed,
}

pub struct Class {
    pub name: Rc<str>,
    pub superclass: Option<ClassId>,
    pub interfaces: Vec<ClassId>,
    pub flags: u32,
    pub kind: Kind,
    /// Element class for arrays.
    pub element: Option<ClassId>,
    init: Init,
    methods: BTreeMap<Selector, Rc<Method>>,
    /// Instance slots declared here: name and descriptor to slot.
    fields: BTreeMap<(Rc<str>, Rc<str>), usize>,
    ref_slots: Rc<[bool]>,
    statics: BTreeMap<(Rc<str>, Rc<str>), usize>,
    static_values: Vec<u64>,
    static_refs: Vec<bool>,
    object: Ref,
}

#[derive(Clone, Copy)]
pub struct FieldAt {
    pub class: ClassId,
    pub slot: usize,
}

#[derive(Clone, Copy)]
struct MethodRef {
    selector: Selector,
    args: usize,
}

/// A loaded DEX file with its resolution caches, one entry per pool index.
struct Dex {
    file: Rc<DexFile>,
    types: Vec<Option<ClassId>>,
    strings: Vec<Ref>,
    methods: Vec<MethodRef>,
    direct: Vec<Option<Rc<Method>>>,
    fields: Vec<Option<FieldAt>>,
}

const CACHE: usize = 1024;
type CacheLine = Option<(ClassId, Selector, Rc<Method>)>;

pub struct Vm {
    pub heap: Heap,
    pub host: Box<dyn Host>,
    /// State owned by a framework layered on the runtime.
    pub ext: Box<dyn Any>,
    pub(crate) config: VmConfig,
    pub(crate) classes: Vec<Class>,
    by_name: BTreeMap<Rc<str>, ClassId>,
    native: BTreeMap<&'static str, &'static ClassDecl>,
    dexes: Vec<Dex>,
    defs: BTreeMap<String, (usize, usize)>,
    selectors: BTreeMap<Rc<str>, Selector>,
    selector_names: Vec<Rc<str>>,
    interned: BTreeMap<Rc<[u16]>, Ref>,
    pub(crate) boxes: BTreeMap<(u8, i32), Ref>,
    cache: Vec<CacheLine>,
    pub(crate) stack: Vec<u32>,
    pins: Vec<Ref>,
    /// References kept alive until the VM is dropped.
    pub globals: Vec<Ref>,
    pub(crate) frames: Vec<(ClassId, Selector)>,
    next_gc: usize,
    /// Calls and backward branches so far, which bounds running time.
    pub steps: u64,
    trace: String,
}

/// Combine two argument words into a long or the bits of a double.
pub fn wide(lo: u32, hi: u32) -> u64 {
    lo as u64 | (hi as u64) << 32
}

/// Argument words of a descriptor such as `(IJ)V`, and its return type.
fn signature(descriptor: &str) -> (usize, u8) {
    let bytes = descriptor.as_bytes();
    let (mut words, mut at) = (0, 1);
    while at < bytes.len() && bytes[at] != b')' {
        words += if matches!(bytes[at], b'J' | b'D') {
            2
        } else {
            1
        };
        while at < bytes.len() && bytes[at] == b'[' {
            at += 1;
        }
        if bytes.get(at) == Some(&b'L') {
            at += bytes[at..].iter().position(|b| *b == b';').unwrap_or(0);
        }
        at += 1;
    }
    (words, bytes.get(at + 1).copied().unwrap_or(b'V'))
}

impl Vm {
    pub fn new(host: Box<dyn Host>, config: VmConfig) -> Self {
        let mut vm = Vm {
            heap: Heap::new(),
            host,
            ext: Box::new(()),
            config,
            classes: Vec::new(),
            by_name: BTreeMap::new(),
            native: BTreeMap::new(),
            dexes: Vec::new(),
            defs: BTreeMap::new(),
            selectors: BTreeMap::new(),
            selector_names: Vec::new(),
            interned: BTreeMap::new(),
            boxes: BTreeMap::new(),
            cache: (0..CACHE).map(|_| None).collect(),
            stack: Vec::new(),
            pins: Vec::new(),
            globals: Vec::new(),
            frames: Vec::new(),
            next_gc: config.heap_limit / 4,
            steps: 0,
            trace: String::new(),
        };
        vm.register(corelib::CLASSES);
        vm
    }

    /// Add classes implemented in Rust. They take precedence over DEX classes
    /// of the same name, so an app cannot replace the platform.
    pub fn register(&mut self, classes: &'static [ClassDecl]) {
        self.native.extend(classes.iter().map(|c| (c.name, c)));
    }

    /// Load a DEX file. Earlier files win when a class is defined twice.
    pub fn load(&mut self, file: DexFile) -> FormatResult<()> {
        let index = self.dexes.len();
        let mut methods = Vec::with_capacity(file.methods.len());
        for (i, id) in file.methods.iter().enumerate() {
            let proto = &file.protos[id.proto_idx as usize];
            let mut sig = format!("{}(", file.method_name(i)?);
            for p in &proto.parameters {
                sig.push_str(file.type_at(*p as usize)?);
            }
            sig.push(')');
            sig.push_str(file.type_at(proto.return_type_idx as usize)?);
            methods.push(MethodRef {
                args: signature(&sig[sig.find('(').unwrap_or(0)..]).0,
                selector: self.selector(&sig),
            });
        }
        for (i, class) in file.classes.iter().enumerate() {
            let name = file.type_at(class.class_idx as usize)?;
            if !name.starts_with('L') || !name.ends_with(';') {
                return Err(RospError::Invalid {
                    field: "class_def",
                    reason: "not a class descriptor",
                });
            }
            self.defs.entry(name.into()).or_insert((index, i));
        }
        self.dexes.push(Dex {
            types: alloc::vec![None; file.types.len()],
            strings: alloc::vec![0; file.strings.len()],
            direct: alloc::vec![None; methods.len()],
            fields: alloc::vec![None; file.fields.len()],
            methods,
            file: Rc::new(file),
        });
        Ok(())
    }

    fn selector(&mut self, name: &str) -> Selector {
        if let Some(id) = self.selectors.get(name) {
            return *id;
        }
        let name: Rc<str> = name.into();
        let id = self.selector_names.len() as Selector;
        self.selector_names.push(name.clone());
        self.selectors.insert(name, id);
        id
    }

    // ---- classes ----

    /// Find or link a class by descriptor (`Ljava/lang/String;`, `[I`, `I`).
    pub fn class(&mut self, name: &str) -> VmResult<ClassId> {
        if let Some(id) = self.by_name.get(name) {
            return Ok(*id);
        }
        let id = if let Some(element) = name.strip_prefix('[') {
            let element = self.class(element)?;
            let object = self.class("Ljava/lang/Object;")?;
            self.add(
                name,
                Some(object),
                Vec::new(),
                0,
                Kind::Plain,
                Some(element),
            )
        } else if name.len() == 1 {
            self.add(name, None, Vec::new(), 0, Kind::Plain, None)
        } else if let Some(decl) = self.native.get(name).copied() {
            self.link_native(decl)?
        } else if let Some((dex, def)) = self.defs.get(name).copied() {
            self.link_dex(name, dex, def)?
        } else {
            let shown = name
                .trim_start_matches('L')
                .trim_end_matches(';')
                .to_owned();
            return Err(self.throw("Ljava/lang/NoClassDefFoundError;", &shown));
        };
        Ok(id)
    }

    fn add(
        &mut self,
        name: &str,
        superclass: Option<ClassId>,
        interfaces: Vec<ClassId>,
        flags: u32,
        kind: Kind,
        element: Option<ClassId>,
    ) -> ClassId {
        let id = self.classes.len() as ClassId;
        let name: Rc<str> = name.into();
        let ref_slots = match superclass {
            Some(s) => self.classes[s as usize].ref_slots.clone(),
            None => Rc::from([]),
        };
        self.classes.push(Class {
            name: name.clone(),
            superclass,
            interfaces,
            flags,
            kind,
            element,
            init: Init::Pending,
            methods: BTreeMap::new(),
            fields: BTreeMap::new(),
            ref_slots,
            statics: BTreeMap::new(),
            static_values: Vec::new(),
            static_refs: Vec::new(),
            object: 0,
        });
        self.by_name.insert(name, id);
        id
    }

    fn link_native(&mut self, decl: &'static ClassDecl) -> VmResult<ClassId> {
        let superclass = match decl.superclass {
            "" => None,
            name => Some(self.class(name)?),
        };
        let interfaces = decl
            .interfaces
            .iter()
            .map(|i| self.class(i))
            .collect::<VmResult<_>>()?;
        let inherited = superclass.map_or(Kind::Plain, |s| self.classes[s as usize].kind);
        let kind = if decl.kind == Kind::Plain {
            inherited
        } else {
            decl.kind
        };
        let id = self.add(decl.name, superclass, interfaces, 0, kind, None);
        for (name, desc) in decl.fields {
            self.add_field(id, name, desc);
        }
        for &(signature_text, flags, body) in decl.methods {
            let selector = self.selector(signature_text);
            let paren = signature_text.find('(').unwrap_or(0);
            let args = signature(&signature_text[paren..]).0 + (flags & ACC_STATIC == 0) as usize;
            self.add_method(id, selector, flags, args, Body::Native(body));
        }
        for (name, desc, value) in decl.statics {
            let bits = match *value {
                Static::Int(v) => v as u32 as u64,
                Static::Wide(v) => v,
                Static::New(class) => {
                    let class = self.class(class)?;
                    self.instance(class)? as u64
                }
                Static::Class(name) => {
                    let class = self.class(name)?;
                    self.class_object(class)? as u64
                }
                Static::Boxed(desc, bits) => self.boxed(desc, bits)? as u64,
            };
            self.add_static(id, name, desc, bits);
        }
        Ok(id)
    }

    fn link_dex(&mut self, name: &str, dex: usize, def: usize) -> VmResult<ClassId> {
        let file = self.dexes[dex].file.clone();
        let class = &file.classes[def];
        if class.superclass_idx == NO_INDEX {
            return Err(self.throw("Ljava/lang/ClassFormatError;", name));
        }
        // Reserve the name while linking supers, so a cycle cannot recurse forever.
        if self.frames.len() > self.config.max_depth {
            return Err(self.throw("Ljava/lang/ClassCircularityError;", name));
        }
        self.frames.push((0, 0));
        let supers = (|| {
            let superclass = self.class(&file.types[class.superclass_idx as usize])?;
            let interfaces = class
                .interfaces
                .iter()
                .map(|t| self.class(&file.types[*t as usize]))
                .collect::<VmResult<Vec<_>>>()?;
            Ok((superclass, interfaces))
        })();
        self.frames.pop();
        let (superclass, interfaces) = supers?;
        let kind = self.classes[superclass as usize].kind;
        let id = self.add(
            name,
            Some(superclass),
            interfaces,
            class.access_flags,
            kind,
            None,
        );

        let data = &file.class_data[def];
        let field = |idx: u32| {
            let f = &file.fields[idx as usize];
            (
                &file.strings[f.name_idx as usize],
                &file.types[f.type_idx as usize],
            )
        };
        for f in &data.instance_fields {
            let (name, desc) = field(f.field_idx);
            self.add_field(id, name, desc);
        }
        for (i, f) in data.static_fields.iter().enumerate() {
            let (name, desc) = field(f.field_idx);
            let bits = match class.static_values.get(i).copied() {
                Some(EncodedValue::Byte(v)) => v as i32 as u32 as u64,
                Some(EncodedValue::Short(v)) => v as i32 as u32 as u64,
                Some(EncodedValue::Char(v)) => v as u64,
                Some(EncodedValue::Int(v)) => v as u32 as u64,
                Some(EncodedValue::Long(v)) => v as u64,
                Some(EncodedValue::Float(v)) => v.to_bits() as u64,
                Some(EncodedValue::Double(v)) => v.to_bits(),
                Some(EncodedValue::Boolean(v)) => v as u64,
                Some(EncodedValue::String(i)) => self.dex_string(dex, i as usize)? as u64,
                _ => 0,
            };
            self.add_static(id, name, desc, bits);
        }
        for m in data.methods() {
            let MethodRef { selector, args } = self.dexes[dex].methods[m.method_idx as usize];
            let args = args + (m.access_flags & ACC_STATIC == 0) as usize;
            let body = match &m.code {
                Some(code) => Body::Dex(dex, code.clone()),
                None => Body::Abstract,
            };
            self.add_method(id, selector, m.access_flags, args, body);
        }
        Ok(id)
    }

    fn add_field(&mut self, class: ClassId, name: &str, desc: &str) {
        let class = &mut self.classes[class as usize];
        let slot = class.ref_slots.len();
        let mut slots = class.ref_slots.to_vec();
        slots.push(desc.starts_with(['L', '[']));
        class.ref_slots = slots.into();
        class.fields.insert((name.into(), desc.into()), slot);
    }

    fn add_static(&mut self, class: ClassId, name: &str, desc: &str, bits: u64) {
        let class = &mut self.classes[class as usize];
        let slot = class.static_values.len();
        class.static_values.push(bits);
        class.static_refs.push(desc.starts_with(['L', '[']));
        class.statics.insert((name.into(), desc.into()), slot);
    }

    fn add_method(
        &mut self,
        class: ClassId,
        selector: Selector,
        flags: u32,
        args: usize,
        body: Body,
    ) {
        let method = Rc::new(Method {
            class,
            selector,
            flags,
            args,
            body,
            verified: core::cell::Cell::new(false),
        });
        self.classes[class as usize]
            .methods
            .insert(selector, method);
    }

    pub fn class_of(&self, at: Ref) -> Option<&Class> {
        self.classes.get(self.heap.get(at)?.class as usize)
    }

    /// Whether `class` is `target`, extends it or implements it.
    pub fn is_subclass(&self, class: ClassId, target: ClassId) -> bool {
        if class == target {
            return true;
        }
        let (c, t) = (
            &self.classes[class as usize],
            &self.classes[target as usize],
        );
        if let (Some(ce), Some(te)) = (c.element, t.element) {
            let primitive = |e: ClassId| self.classes[e as usize].name.len() == 1;
            return !primitive(ce) && !primitive(te) && self.is_subclass(ce, te);
        }
        c.superclass.is_some_and(|s| self.is_subclass(s, target))
            || c.interfaces.iter().any(|i| self.is_subclass(*i, target))
    }

    /// Whether `at` is a non-null instance of the named class.
    pub fn is_instance(&mut self, at: Ref, name: &str) -> VmResult<bool> {
        let target = self.class(name)?;
        Ok(self
            .heap
            .get(at)
            .is_some_and(|o| self.is_subclass(o.class, target)))
    }

    /// Run the class's static initializer if it has not started.
    pub(crate) fn ensure_init(&mut self, class: ClassId) -> VmResult<()> {
        match self.classes[class as usize].init {
            Init::Started => return Ok(()),
            Init::Failed => {
                let name = self.java_name(class);
                return Err(self.throw("Ljava/lang/NoClassDefFoundError;", &name));
            }
            Init::Pending => {}
        }
        self.classes[class as usize].init = Init::Started;
        if let Some(s) = self.classes[class as usize].superclass {
            self.ensure_init(s)?;
        }
        let clinit = self.selector("<clinit>()V");
        if let Some(method) = self.classes[class as usize].methods.get(&clinit).cloned()
            && let Err(trap) = self.invoke(&method, &[])
        {
            self.classes[class as usize].init = Init::Failed;
            return Err(trap);
        }
        Ok(())
    }

    /// `java.lang.Class.getName` form of a class name.
    pub fn java_name(&self, class: ClassId) -> String {
        let name = &self.classes[class as usize].name;
        match name.strip_prefix('L') {
            Some(n) => n.trim_end_matches(';').replace('/', "."),
            None => name.replace('/', "."),
        }
    }

    pub fn class_object(&mut self, class: ClassId) -> VmResult<Ref> {
        if self.classes[class as usize].object == 0 {
            let meta = self.class("Ljava/lang/Class;")?;
            self.classes[class as usize].object = self.heap.alloc(meta, 0, Payload::Class(class));
        }
        Ok(self.classes[class as usize].object)
    }

    // ---- objects ----

    /// Allocate an instance without running a constructor.
    pub fn instance(&mut self, class: ClassId) -> VmResult<Ref> {
        let c = &self.classes[class as usize];
        let (fields, payload) = (c.ref_slots.len(), Payload::new(c.kind));
        self.alloc(class, fields, payload)
    }

    pub fn alloc(&mut self, class: ClassId, fields: usize, payload: Payload) -> VmResult<Ref> {
        if self.heap.used() > self.config.heap_limit {
            return Err(self.out_of_memory());
        }
        Ok(self.heap.alloc(class, fields, payload))
    }

    fn out_of_memory(&mut self) -> Trap {
        // The error object itself must still fit.
        let limit = core::mem::replace(&mut self.config.heap_limit, usize::MAX);
        let trap = self.throw("Ljava/lang/OutOfMemoryError;", "heap limit reached");
        self.config.heap_limit = limit;
        trap
    }

    /// Allocate an array of `class`, which must be an array class.
    pub fn new_array(&mut self, class: ClassId, len: i32) -> VmResult<Ref> {
        let Ok(count) = usize::try_from(len) else {
            return Err(self.throw("Ljava/lang/NegativeArraySizeException;", &format!("{len}")));
        };
        let element = self.classes[class as usize].name.as_bytes().get(1).copied();
        let element = element.unwrap_or(b'L');
        let bytes = count.saturating_mul(Array::width(element));
        if self.heap.used().saturating_add(bytes) > self.config.heap_limit {
            self.gc();
            if self.heap.used().saturating_add(bytes) > self.config.heap_limit {
                return Err(self.out_of_memory());
            }
        }
        self.alloc(class, 0, Payload::Array(Array::new(element, count)))
    }

    pub fn ref_array(&mut self, class: &str, items: Vec<Ref>) -> VmResult<Ref> {
        let class = self.class(class)?;
        self.alloc(class, 0, Payload::Array(Array::Ref(items.into())))
    }

    pub fn string(&mut self, s: &str) -> VmResult<Ref> {
        self.string16(&text::utf16(s))
    }

    pub fn string16(&mut self, s: &[u16]) -> VmResult<Ref> {
        let class = self.class("Ljava/lang/String;")?;
        self.alloc(class, 0, Payload::Str(s.into()))
    }

    pub fn intern(&mut self, s: &[u16]) -> VmResult<Ref> {
        if let Some(at) = self.interned.get(s) {
            return Ok(*at);
        }
        let at = self.string16(s)?;
        self.interned.insert(s.into(), at);
        Ok(at)
    }

    /// Contents of a `String`. Throws `NullPointerException` for null.
    pub fn str16(&mut self, at: Ref) -> VmResult<Rc<[u16]>> {
        match self.heap.get(at) {
            Some(Object {
                payload: Payload::Str(s),
                ..
            }) => Ok(s.clone()),
            _ => Err(self.null("string")),
        }
    }

    pub fn str(&mut self, at: Ref) -> VmResult<String> {
        Ok(text::utf8(&self.str16(at)?))
    }

    pub fn object(&mut self, at: Ref) -> VmResult<&mut Object> {
        if self.heap.get(at).is_none() {
            return Err(self.null("object"));
        }
        match self.heap.get_mut(at) {
            Some(object) => Ok(object),
            None => Err(Trap::Exit(134)),
        }
    }

    fn slot(&self, at: Ref, name: &str) -> Option<usize> {
        let mut class = Some(self.heap.get(at)?.class);
        while let Some(id) = class {
            let c = &self.classes[id as usize];
            if let Some((_, slot)) = c.fields.iter().find(|((n, _), _)| &**n == name) {
                return Some(*slot);
            }
            class = c.superclass;
        }
        None
    }

    /// Read an instance field of a native class by name.
    pub fn field(&mut self, at: Ref, name: &str) -> VmResult<u64> {
        match self.slot(at, name) {
            Some(slot) => Ok(self.object(at)?.fields[slot]),
            None => Err(self.null(name)),
        }
    }

    pub fn set_field(&mut self, at: Ref, name: &str, value: u64) -> VmResult<()> {
        match self.slot(at, name) {
            Some(slot) => self.object(at)?.fields[slot] = value,
            None => return Err(self.null(name)),
        }
        Ok(())
    }

    /// Keep `at` alive until the current native method returns.
    pub fn pin(&mut self, at: Ref) {
        self.pins.push(at);
    }

    pub fn gc(&mut self) {
        let Vm {
            heap,
            stack,
            pins,
            globals,
            interned,
            classes,
            ..
        } = self;
        let statics = classes.iter().flat_map(|c| {
            c.static_values
                .iter()
                .zip(&c.static_refs)
                .filter(|(_, r)| **r)
                .map(|(v, _)| *v as Ref)
                .chain([c.object])
        });
        // Registers are untyped, so every stack word is a potential reference.
        let roots = stack
            .iter()
            .chain(pins.iter())
            .chain(globals.iter())
            .chain(interned.values())
            .copied()
            .chain(statics)
            .filter(|r| *r != 0);
        heap.collect(roots, |c| classes[c as usize].ref_slots.clone());
        self.next_gc = (heap.used() * 2).max(self.config.heap_limit / 4);
    }

    /// Collect if enough was allocated since last time. Only the interpreter
    /// calls this, at points where every live reference is in a register.
    pub(crate) fn safepoint(&mut self) {
        if self.gc_due() {
            self.gc();
        }
    }

    #[inline]
    fn gc_due(&self) -> bool {
        self.heap.used() > self.next_gc.min(self.config.heap_limit)
    }

    // ---- exceptions ----

    /// Create an exception of the named native class.
    pub fn throw(&mut self, class: &str, message: &str) -> Trap {
        let made = (|| {
            let id = self.class(class)?;
            let at = self.instance(id)?;
            self.pin(at);
            let text = self.string(message)?;
            self.set_field(at, "message", text as u64)?;
            Ok(at)
        })();
        self.record_trace();
        match made {
            Ok(at) => Trap::Throw(at),
            Err(trap) => trap,
        }
    }

    pub(crate) fn null(&mut self, what: &str) -> Trap {
        self.throw("Ljava/lang/NullPointerException;", what)
    }

    pub(crate) fn bounds(&mut self, class: &str, index: i64, len: usize) -> Trap {
        self.throw(class, &format!("index {index}, length {len}"))
    }

    pub(crate) fn record_trace(&mut self) {
        self.trace = self
            .frames
            .iter()
            .rev()
            .take(12)
            .map(|(class, selector)| {
                let method = self.selector_names.get(*selector as usize);
                let method = method.and_then(|m| m.split('(').next()).unwrap_or("?");
                format!("    at {}.{method}\n", self.java_name(*class))
            })
            .collect();
    }

    /// Text of an uncaught exception, with the most recently recorded trace.
    pub fn describe(&mut self, trap: &Trap) -> String {
        match trap {
            Trap::Exit(code) => format!("exit {code}"),
            Trap::Throw(at) => {
                self.globals.push(*at);
                let trace = core::mem::take(&mut self.trace);
                // Describing an OutOfMemoryError allocates too.
                let limit = core::mem::replace(&mut self.config.heap_limit, usize::MAX);
                let shown = self.to_java_string(*at);
                self.config.heap_limit = limit;
                self.globals.pop();
                let shown = match shown {
                    Ok(s) => text::utf8(&s),
                    Err(_) => String::from("exception (toString failed)"),
                };
                format!("{shown}\n{trace}")
            }
        }
    }

    // ---- calls ----

    /// Look up a method on `class` and its ancestors.
    fn find(&self, class: ClassId, selector: Selector) -> Option<Rc<Method>> {
        let mut at = Some(class);
        while let Some(id) = at {
            let c = &self.classes[id as usize];
            if let Some(m) = c.methods.get(&selector) {
                return Some(m.clone());
            }
            at = c.superclass;
        }
        // Default methods of interfaces.
        let mut at = Some(class);
        while let Some(id) = at {
            let c = &self.classes[id as usize];
            for i in &c.interfaces {
                if let Some(m) = self.find(*i, selector)
                    && !matches!(m.body, Body::Abstract)
                {
                    return Some(m);
                }
            }
            at = c.superclass;
        }
        None
    }

    fn no_such_method(&mut self, class: ClassId, selector: Selector) -> Trap {
        let name = format!(
            "{}.{}",
            self.java_name(class),
            self.selector_names[selector as usize]
        );
        self.throw("Ljava/lang/NoSuchMethodError;", &name)
    }

    fn virtual_method(&mut self, class: ClassId, selector: Selector) -> VmResult<Rc<Method>> {
        let line = (class as usize)
            .wrapping_mul(31)
            .wrapping_add(selector as usize)
            % CACHE;
        if let Some((c, s, m)) = &self.cache[line]
            && (*c, *s) == (class, selector)
        {
            return Ok(m.clone());
        }
        let method = match self.find(class, selector) {
            Some(m) => m,
            None => return Err(self.no_such_method(class, selector)),
        };
        self.cache[line] = Some((class, selector, method.clone()));
        Ok(method)
    }

    /// Call a virtual method by `name(params)return` selector. `args[0]` is the
    /// receiver.
    pub fn call(&mut self, selector: &str, args: &[u32]) -> VmResult<u64> {
        let selector = self.selector(selector);
        let receiver = args.first().copied().unwrap_or(0);
        let Some(class) = self.heap.get(receiver).map(|o| o.class) else {
            return Err(self.null("receiver"));
        };
        let method = self.virtual_method(class, selector)?;
        self.invoke(&method, args)
    }

    /// Whether an object responds to a selector.
    pub fn responds(&mut self, at: Ref, selector: &str) -> bool {
        let selector = self.selector(selector);
        self.heap
            .get(at)
            .is_some_and(|o| self.find(o.class, selector).is_some())
    }

    /// Call a static method or constructor of a named class.
    pub fn call_static(&mut self, class: &str, selector: &str, args: &[u32]) -> VmResult<u64> {
        let class = self.class(class)?;
        self.ensure_init(class)?;
        let selector = self.selector(selector);
        match self.find(class, selector) {
            Some(m) => self.invoke(&m, args),
            None => Err(self.no_such_method(class, selector)),
        }
    }

    /// Create an object and run a constructor.
    pub fn construct(&mut self, class: &str, selector: &str, args: &[u32]) -> VmResult<Ref> {
        let id = self.class(class)?;
        self.ensure_init(id)?;
        let at = self.instance(id)?;
        self.pin(at);
        let mut full = Vec::from([at]);
        full.extend(args);
        self.call_static(class, selector, &full)?;
        Ok(at)
    }

    #[inline(always)]
    pub(crate) fn step(&mut self) -> VmResult<()> {
        self.steps += 1;
        if self.steps > self.config.max_steps {
            return Err(Trap::Exit(124));
        }
        Ok(())
    }

    pub fn invoke(&mut self, method: &Rc<Method>, args: &[u32]) -> VmResult<u64> {
        self.step()?;
        if args.len() != method.args {
            return Err(self.throw("Ljava/lang/VerifyError;", "wrong number of arguments"));
        }
        if self.frames.len() >= self.config.max_depth {
            return Err(self.throw("Ljava/lang/StackOverflowError;", "call depth"));
        }
        self.frames.push((method.class, method.selector));
        let pins = self.pins.len();
        let result = match &method.body {
            Body::Native(body) => {
                // Keep the arguments reachable if the native calls back.
                self.pins.extend(args.iter().filter(|a| **a != 0));
                body(self, args)
            }
            Body::Dex(dex, code) => self.enter(method, *dex, code, args),
            Body::Abstract => Err(self.throw(
                "Ljava/lang/AbstractMethodError;",
                &self.selector_names[method.selector as usize].clone(),
            )),
        };
        self.pins.truncate(pins);
        self.frames.pop();
        result
    }

    fn enter(
        &mut self,
        method: &Rc<Method>,
        dex: usize,
        code: &Code,
        args: &[u32],
    ) -> VmResult<u64> {
        if !method.verified.get() {
            let file = self.dexes[dex].file.clone();
            if code.ins_size as usize != method.args {
                return Err(self.throw("Ljava/lang/VerifyError;", "ins_size"));
            }
            if let Err(reason) = verify::verify(&file, code) {
                return Err(self.throw("Ljava/lang/VerifyError;", reason));
            }
            method.verified.set(true);
        }
        self.safepoint_with(args);
        let base = self.stack.len();
        let registers = code.registers_size as usize;
        self.stack.resize(base + registers - args.len(), 0);
        self.stack.extend_from_slice(args);
        let result = self.execute(method.class, dex, code, base);
        self.stack.truncate(base);
        result
    }

    /// Safepoint before a call, when the arguments are not on the stack yet.
    #[inline]
    fn safepoint_with(&mut self, args: &[u32]) {
        if self.gc_due() {
            let pins = self.pins.len();
            self.pins.extend(args.iter().filter(|a| **a != 0));
            self.gc();
            self.pins.truncate(pins);
        }
    }

    // ---- DEX pool resolution, cached per index ----

    pub(crate) fn dex_string(&mut self, dex: usize, idx: usize) -> VmResult<Ref> {
        if self.dexes[dex].strings.get(idx).copied().unwrap_or(0) == 0 {
            let file = self.dexes[dex].file.clone();
            let Ok(s) = file.string_at(idx) else {
                return Err(self.throw("Ljava/lang/VerifyError;", "string index"));
            };
            self.dexes[dex].strings[idx] = self.intern(&text::utf16(s))?;
        }
        Ok(self.dexes[dex].strings[idx])
    }

    pub(crate) fn dex_type(&mut self, dex: usize, idx: usize) -> VmResult<ClassId> {
        if let Some(id) = self.dexes[dex].types[idx] {
            return Ok(id);
        }
        let file = self.dexes[dex].file.clone();
        let id = self.class(&file.types[idx])?;
        self.dexes[dex].types[idx] = Some(id);
        Ok(id)
    }

    pub(crate) fn dex_field(
        &mut self,
        dex: usize,
        idx: usize,
        is_static: bool,
    ) -> VmResult<FieldAt> {
        if let Some(at) = self.dexes[dex].fields[idx] {
            return Ok(at);
        }
        let file = self.dexes[dex].file.clone();
        let id = &file.fields[idx];
        let class = self.dex_type(dex, id.class_idx as usize)?;
        let name = &file.strings[id.name_idx as usize];
        let key = (
            Rc::from(&**name),
            Rc::from(&*file.types[id.type_idx as usize]),
        );
        let mut work = Vec::from([class]);
        while let Some(at) = work.pop() {
            let c = &self.classes[at as usize];
            let table = if is_static { &c.statics } else { &c.fields };
            if let Some(slot) = table.get(&key).copied() {
                if is_static {
                    self.ensure_init(at)?;
                }
                let at = FieldAt { class: at, slot };
                self.dexes[dex].fields[idx] = Some(at);
                return Ok(at);
            }
            work.extend(&c.interfaces);
            work.extend(c.superclass);
        }
        let name = format!("{}.{name}", self.java_name(class));
        Err(self.throw("Ljava/lang/NoSuchFieldError;", &name))
    }

    pub(crate) fn static_slot(&mut self, at: FieldAt) -> Option<&mut u64> {
        self.classes[at.class as usize]
            .static_values
            .get_mut(at.slot)
    }

    /// Argument words the caller must supply for a method reference.
    pub(crate) fn arg_count(&self, dex: usize, idx: usize, is_static: bool) -> usize {
        self.dexes[dex].methods[idx].args + !is_static as usize
    }

    pub(crate) fn resolve_virtual(
        &mut self,
        dex: usize,
        idx: usize,
        this: Ref,
    ) -> VmResult<Rc<Method>> {
        let selector = self.dexes[dex].methods[idx].selector;
        let Some(class) = self.heap.get(this).map(|o| o.class) else {
            let name = self.selector_names[selector as usize].clone();
            return Err(self.null(&name));
        };
        self.virtual_method(class, selector)
    }

    /// Resolve `invoke-static`, `invoke-direct` or `invoke-super`.
    pub(crate) fn resolve_direct(
        &mut self,
        dex: usize,
        idx: usize,
        caller_super: Option<ClassId>,
    ) -> VmResult<Rc<Method>> {
        if let Some(m) = &self.dexes[dex].direct[idx]
            && caller_super.is_none()
        {
            return Ok(m.clone());
        }
        let file = self.dexes[dex].file.clone();
        let selector = self.dexes[dex].methods[idx].selector;
        let named = self.dex_type(dex, file.methods[idx].class_idx as usize)?;
        let class = match caller_super {
            // `invoke-super` on an interface names the interface itself.
            Some(s) if self.classes[named as usize].flags & ACC_INTERFACE == 0 => s,
            _ => named,
        };
        let method = match self.find(class, selector) {
            Some(m) if m.flags & ACC_ABSTRACT == 0 => m,
            _ => return Err(self.no_such_method(class, selector)),
        };
        if method.flags & ACC_STATIC != 0 {
            self.ensure_init(method.class)?;
        }
        if caller_super.is_none() {
            self.dexes[dex].direct[idx] = Some(method.clone());
        }
        Ok(method)
    }
}
