//! `java.lang` and `java.util`, implemented in Rust.

mod collections;
mod lang;
mod numbers;
mod string;

use crate::heap::{Kind, Payload, Ref};
use crate::text;
use crate::vm::{ClassDecl, NativeFn, Vm, VmResult};
use alloc::{format, vec::Vec};

/// Method table entry list.
pub(crate) type Methods = &'static [(&'static str, u32, NativeFn)];

pub(crate) const OBJECT: &str = "Ljava/lang/Object;";

/// A class with no fields or static fields.
pub(crate) const fn class(
    name: &'static str,
    superclass: &'static str,
    interfaces: &'static [&'static str],
    kind: Kind,
    methods: Methods,
) -> ClassDecl {
    ClassDecl {
        name,
        superclass,
        interfaces,
        kind,
        fields: &[],
        statics: &[],
        methods,
    }
}

const fn exception(name: &'static str, superclass: &'static str) -> ClassDecl {
    class(name, superclass, &[], Kind::Plain, &[])
}

const RUNTIME: &str = "Ljava/lang/RuntimeException;";
const LINKAGE: &str = "Ljava/lang/LinkageError;";
const ERROR: &str = "Ljava/lang/Error;";
const IOOBE: &str = "Ljava/lang/IndexOutOfBoundsException;";
const VM_ERROR: &str = "Ljava/lang/VirtualMachineError;";
const INCOMPATIBLE: &str = "Ljava/lang/IncompatibleClassChangeError;";
const EXCEPTION: &str = "Ljava/lang/Exception;";
const COLLECTION: &str = "Ljava/util/Collection;";

pub static CLASSES: &[ClassDecl] = &[
    lang::OBJECT_CLASS,
    lang::CLASS,
    lang::SYSTEM,
    lang::PRINT_STREAM,
    lang::THROWABLE,
    lang::ENUM,
    lang::MATH,
    lang::REFLECT_ARRAY,
    exception(EXCEPTION, "Ljava/lang/Throwable;"),
    exception(ERROR, "Ljava/lang/Throwable;"),
    exception(RUNTIME, EXCEPTION),
    exception(LINKAGE, ERROR),
    exception(VM_ERROR, ERROR),
    exception(INCOMPATIBLE, LINKAGE),
    exception("Ljava/lang/AssertionError;", ERROR),
    exception("Ljava/lang/NoClassDefFoundError;", LINKAGE),
    exception("Ljava/lang/ClassFormatError;", LINKAGE),
    exception("Ljava/lang/ClassCircularityError;", LINKAGE),
    exception("Ljava/lang/VerifyError;", LINKAGE),
    exception("Ljava/lang/NoSuchFieldError;", INCOMPATIBLE),
    exception("Ljava/lang/NoSuchMethodError;", INCOMPATIBLE),
    exception("Ljava/lang/AbstractMethodError;", INCOMPATIBLE),
    exception("Ljava/lang/OutOfMemoryError;", VM_ERROR),
    exception("Ljava/lang/StackOverflowError;", VM_ERROR),
    exception("Ljava/lang/ArithmeticException;", RUNTIME),
    exception("Ljava/lang/ArrayStoreException;", RUNTIME),
    exception("Ljava/lang/ClassCastException;", RUNTIME),
    exception("Ljava/lang/IllegalArgumentException;", RUNTIME),
    exception("Ljava/lang/IllegalStateException;", RUNTIME),
    exception("Ljava/lang/NegativeArraySizeException;", RUNTIME),
    exception("Ljava/lang/NullPointerException;", RUNTIME),
    exception("Ljava/lang/SecurityException;", RUNTIME),
    exception("Ljava/lang/UnsupportedOperationException;", RUNTIME),
    exception("Ljava/util/NoSuchElementException;", RUNTIME),
    exception(IOOBE, RUNTIME),
    exception("Ljava/lang/ArrayIndexOutOfBoundsException;", IOOBE),
    exception("Ljava/lang/StringIndexOutOfBoundsException;", IOOBE),
    exception(
        "Ljava/lang/NumberFormatException;",
        "Ljava/lang/IllegalArgumentException;",
    ),
    interface("Ljava/lang/CharSequence;"),
    interface("Ljava/lang/Comparable;"),
    interface("Ljava/lang/Cloneable;"),
    interface("Ljava/lang/Iterable;"),
    interface("Ljava/lang/Runnable;"),
    interface("Ljava/io/Serializable;"),
    interface("Ljava/util/Comparator;"),
    interface("Ljava/util/Iterator;"),
    interface("Ljava/util/Map;"),
    interface("Ljava/util/Map$Entry;"),
    class(
        COLLECTION,
        OBJECT,
        &["Ljava/lang/Iterable;"],
        Kind::Plain,
        &[],
    ),
    class("Ljava/util/List;", OBJECT, &[COLLECTION], Kind::Plain, &[]),
    class("Ljava/util/Set;", OBJECT, &[COLLECTION], Kind::Plain, &[]),
    string::STRING,
    string::BUILDER,
    string::BUFFER,
    numbers::NUMBER,
    numbers::INTEGER,
    numbers::LONG,
    numbers::SHORT,
    numbers::BYTE,
    numbers::FLOAT,
    numbers::DOUBLE,
    numbers::BOOLEAN,
    numbers::CHARACTER,
    collections::ARRAY_LIST,
    collections::SNAPSHOT_SET,
    collections::ITERATOR,
    collections::ENTRY,
    collections::HASH_MAP,
    collections::HASH_SET,
    collections::COLLECTIONS,
    collections::ARRAYS,
];

/// Interfaces are linked as classes with no methods; calls resolve on the
/// receiver, so nothing is looked up here.
const fn interface(name: &'static str) -> ClassDecl {
    class(name, OBJECT, &[], Kind::Plain, &[])
}

impl Vm {
    /// `String.valueOf(object)` as UTF-16.
    pub fn to_java_string(&mut self, at: Ref) -> VmResult<Vec<u16>> {
        if at == 0 {
            return Ok(text::utf16("null"));
        }
        if let Some(Payload::Str(s)) = self.heap.get(at).map(|o| &o.payload) {
            return Ok(s.to_vec());
        }
        let s = self.call("toString()Ljava/lang/String;", &[at])? as Ref;
        if s == 0 {
            return Ok(text::utf16("null"));
        }
        Ok(self.str16(s)?.to_vec())
    }

    /// `a.equals(b)`, tolerating null.
    pub fn equals(&mut self, a: Ref, b: Ref) -> VmResult<bool> {
        if a == b {
            return Ok(true);
        }
        let (Some(x), Some(y)) = (self.heap.get(a), self.heap.get(b)) else {
            return Ok(false);
        };
        match (&x.payload, &y.payload) {
            (Payload::Str(x), Payload::Str(y)) => return Ok(x == y),
            (Payload::Boxed(p), Payload::Boxed(q)) => return Ok(x.class == y.class && p == q),
            _ => {}
        }
        Ok(self.call("equals(Ljava/lang/Object;)Z", &[a, b])? != 0)
    }

    /// `Objects.hashCode(at)`.
    pub fn hash_code(&mut self, at: Ref) -> VmResult<i32> {
        match self.heap.get(at).map(|o| &o.payload) {
            None => Ok(0),
            Some(Payload::Str(s)) => Ok(text::hash(s)),
            _ => Ok(self.call("hashCode()I", &[at])? as i32),
        }
    }

    /// Natural ordering.
    fn compare_to(&mut self, a: Ref, b: Ref) -> VmResult<i32> {
        if let (Some(x), Some(y)) = (self.heap.get(a), self.heap.get(b))
            && let (Payload::Str(x), Payload::Str(y)) = (&x.payload, &y.payload)
        {
            return Ok(string::compare(x, y));
        }
        Ok(self.call("compareTo(Ljava/lang/Object;)I", &[a, b])? as i32)
    }

    /// Stable merge sort whose comparison can throw.
    fn sort(&mut self, items: Vec<Ref>, comparator: Ref) -> VmResult<Vec<Ref>> {
        for at in &items {
            self.pin(*at);
        }
        let mut runs: Vec<Vec<Ref>> = items.into_iter().map(|i| Vec::from([i])).collect();
        while runs.len() > 1 {
            let mut next = Vec::with_capacity(runs.len().div_ceil(2));
            let mut pairs = runs.into_iter();
            while let Some(left) = pairs.next() {
                let Some(right) = pairs.next() else {
                    next.push(left);
                    break;
                };
                let mut merged = Vec::with_capacity(left.len() + right.len());
                let (mut l, mut r) = (left.into_iter().peekable(), right.into_iter().peekable());
                while let (Some(&a), Some(&b)) = (l.peek(), r.peek()) {
                    let order = if comparator == 0 {
                        self.compare_to(a, b)?
                    } else {
                        let selector = "compare(Ljava/lang/Object;Ljava/lang/Object;)I";
                        self.call(selector, &[comparator, a, b])? as i32
                    };
                    merged.extend(if order <= 0 { l.next() } else { r.next() });
                }
                merged.extend(l);
                merged.extend(r);
                next.push(merged);
            }
            runs = next;
        }
        Ok(runs.pop().unwrap_or_default())
    }

    fn index_error(&mut self, index: i32, len: usize) -> crate::vm::Trap {
        self.throw(IOOBE, &format!("Index: {index}, Size: {len}"))
    }
}
