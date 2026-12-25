//! `Object`, `Class`, `System`, `Throwable`, `Enum` and `Math`.

use super::{Methods, OBJECT, class};
use crate::heap::{Array, Kind, Payload, Ref};
use crate::text;
use crate::vm::{ACC_STATIC as S, ClassDecl, ClassId, Static, Trap, Vm, VmResult, wide};
use alloc::{format, string::String, vec::Vec};

pub const OBJECT_CLASS: ClassDecl = class(
    OBJECT,
    "",
    &[],
    Kind::Plain,
    &[
        ("<init>()V", 0, |_, _| Ok(0)),
        ("hashCode()I", 0, |_, a| Ok(a[0] as u64)),
        ("equals(Ljava/lang/Object;)Z", 0, |_, a| {
            Ok((a[0] == a[1]) as u64)
        }),
        ("toString()Ljava/lang/String;", 0, |vm, a| {
            let class = vm.object(a[0])?.class;
            let hash = vm.hash_code(a[0])?;
            let s = format!("{}@{hash:x}", vm.java_name(class));
            Ok(vm.string(&s)? as u64)
        }),
        ("getClass()Ljava/lang/Class;", 0, |vm, a| {
            let class = vm.object(a[0])?.class;
            Ok(vm.class_object(class)? as u64)
        }),
        ("clone()Ljava/lang/Object;", 0, |vm, a| {
            let object = vm.object(a[0])?;
            let (class, payload) = (object.class, object.payload.clone());
            if !matches!(payload, Payload::Array(_)) {
                return Err(vm.throw(
                    "Ljava/lang/UnsupportedOperationException;",
                    "clone of a non-array",
                ));
            }
            Ok(vm.alloc(class, 0, payload)? as u64)
        }),
    ],
);

fn class_arg(vm: &mut Vm, at: Ref) -> VmResult<ClassId> {
    match vm.object(at)?.payload {
        Payload::Class(id) => Ok(id),
        _ => Err(vm.null("class")),
    }
}

pub const CLASS: ClassDecl = class(
    "Ljava/lang/Class;",
    OBJECT,
    &[],
    Kind::Plain,
    &[
        ("getName()Ljava/lang/String;", 0, |vm, a| {
            let name = class_arg(vm, a[0])?;
            let name = vm.java_name(name);
            Ok(vm.string(&name)? as u64)
        }),
        ("getSimpleName()Ljava/lang/String;", 0, |vm, a| {
            let name = class_arg(vm, a[0])?;
            let name = vm.java_name(name);
            Ok(vm.string(name.rsplit(['.', '$']).next().unwrap_or(""))? as u64)
        }),
        ("toString()Ljava/lang/String;", 0, |vm, a| {
            let name = class_arg(vm, a[0])?;
            let name = format!("class {}", vm.java_name(name));
            Ok(vm.string(&name)? as u64)
        }),
        ("isInstance(Ljava/lang/Object;)Z", 0, |vm, a| {
            let class = class_arg(vm, a[0])?;
            let object = vm.heap.get(a[1]).map(|o| o.class);
            Ok(object.is_some_and(|c| vm.is_subclass(c, class)) as u64)
        }),
        ("desiredAssertionStatus()Z", 0, |_, _| Ok(0)),
    ],
);

fn arraycopy(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    let (src, dst) = (a[0], a[2]);
    let array = |vm: &mut Vm, at: Ref| match &vm.object(at)?.payload {
        Payload::Array(array) => Ok(array.clone()),
        _ => Err(vm.throw("Ljava/lang/ArrayStoreException;", "not an array")),
    };
    let (from, to) = (array(vm, src)?, array(vm, dst)?);
    if core::mem::discriminant(&from) != core::mem::discriminant(&to) {
        return Err(vm.throw("Ljava/lang/ArrayStoreException;", "type mismatch"));
    }
    let range = |at: u32, len: usize| {
        let (at, n) = (at as i32, a[4] as i32);
        (at >= 0 && n >= 0 && at as usize + n as usize <= len)
            .then(|| at as usize..(at + n) as usize)
    };
    let (Some(f), Some(t)) = (range(a[1], from.len()), range(a[3], to.len())) else {
        return Err(vm.throw(
            "Ljava/lang/ArrayIndexOutOfBoundsException;",
            "arraycopy out of range",
        ));
    };
    if let Payload::Array(out) = &mut vm.object(dst)?.payload {
        match (&from, out) {
            (Array::Boolean(x), Array::Boolean(y)) => y[t].copy_from_slice(&x[f]),
            (Array::Byte(x), Array::Byte(y)) => y[t].copy_from_slice(&x[f]),
            (Array::Char(x), Array::Char(y)) => y[t].copy_from_slice(&x[f]),
            (Array::Short(x), Array::Short(y)) => y[t].copy_from_slice(&x[f]),
            (Array::Word(x), Array::Word(y)) | (Array::Ref(x), Array::Ref(y)) => {
                y[t].copy_from_slice(&x[f])
            }
            (Array::Wide(x), Array::Wide(y)) => y[t].copy_from_slice(&x[f]),
            _ => {}
        }
    }
    Ok(0)
}

pub const SYSTEM: ClassDecl = ClassDecl {
    name: "Ljava/lang/System;",
    superclass: OBJECT,
    interfaces: &[],
    kind: Kind::Plain,
    fields: &[],
    statics: &[
        (
            "out",
            "Ljava/io/PrintStream;",
            Static::New("Ljava/io/PrintStream;"),
        ),
        (
            "err",
            "Ljava/io/PrintStream;",
            Static::New("Ljava/io/PrintStream;"),
        ),
    ],
    methods: &[
        ("currentTimeMillis()J", S, |vm, _| Ok(vm.host.millis())),
        ("nanoTime()J", S, |vm, _| Ok(vm.host.millis() * 1_000_000)),
        ("exit(I)V", S, |_, a| Err(Trap::Exit(a[0] as i32))),
        ("gc()V", S, |_, _| Ok(0)),
        ("identityHashCode(Ljava/lang/Object;)I", S, |_, a| {
            Ok(a[0] as u64)
        }),
        (
            "arraycopy(Ljava/lang/Object;ILjava/lang/Object;II)V",
            S,
            arraycopy,
        ),
    ],
};

/// Append a value of the given descriptor character, as `StringBuilder` and
/// `PrintStream` do.
pub fn show(vm: &mut Vm, desc: u8, a: &[u32]) -> VmResult<Vec<u16>> {
    let long = || wide(a[0], a.get(1).copied().unwrap_or(0));
    let s: String = match desc {
        b'Z' => String::from(if a[0] != 0 { "true" } else { "false" }),
        b'C' => return Ok(Vec::from([a[0] as u16])),
        b'I' | b'S' | b'B' => format!("{}", a[0] as i32),
        b'J' => format!("{}", long() as i64),
        b'F' => text::float(f32::from_bits(a[0])),
        b'D' => text::double(f64::from_bits(long())),
        b'[' => match vm.object(a[0])?.payload {
            Payload::Array(Array::Char(ref c)) => return Ok(c.to_vec()),
            _ => return Err(vm.null("char[]")),
        },
        _ => return vm.to_java_string(a[0]),
    };
    Ok(text::utf16(&s))
}

fn print(vm: &mut Vm, desc: u8, a: &[u32], end: &str) -> VmResult<u64> {
    let mut line = text::utf8(&show(vm, desc, a)?);
    line.push_str(end);
    vm.host.write(line.as_bytes());
    Ok(0)
}

macro_rules! printers {
    ($($desc:literal $kind:literal),*) => {
        &[
            ("println()V", 0, |vm, _| { vm.host.write(b"\n"); Ok(0) }),
            ("flush()V", 0, |_, _| Ok(0)),
            $((concat!("println(", $desc, ")V"), 0, |vm, a| print(vm, $kind, &a[1..], "\n")),
              (concat!("print(", $desc, ")V"), 0, |vm, a| print(vm, $kind, &a[1..], "")),)*
        ]
    };
}

const PRINTERS: Methods = printers!(
    "Z" b'Z', "C" b'C', "I" b'I', "J" b'J', "F" b'F', "D" b'D', "[C" b'[',
    "Ljava/lang/String;" b'L', "Ljava/lang/Object;" b'L'
);

pub const PRINT_STREAM: ClassDecl =
    class("Ljava/io/PrintStream;", OBJECT, &[], Kind::Plain, PRINTERS);

fn message(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    vm.field(a[0], "message")
}

pub const THROWABLE: ClassDecl = ClassDecl {
    name: "Ljava/lang/Throwable;",
    superclass: OBJECT,
    interfaces: &["Ljava/io/Serializable;"],
    kind: Kind::Plain,
    fields: &[
        ("message", "Ljava/lang/String;"),
        ("cause", "Ljava/lang/Throwable;"),
    ],
    statics: &[],
    methods: &[
        ("<init>()V", 0, |_, _| Ok(0)),
        ("<init>(Ljava/lang/String;)V", 0, |vm, a| {
            vm.set_field(a[0], "message", a[1] as u64)?;
            Ok(0)
        }),
        (
            "<init>(Ljava/lang/String;Ljava/lang/Throwable;)V",
            0,
            |vm, a| {
                vm.set_field(a[0], "message", a[1] as u64)?;
                vm.set_field(a[0], "cause", a[2] as u64)?;
                Ok(0)
            },
        ),
        ("<init>(Ljava/lang/Throwable;)V", 0, |vm, a| {
            vm.set_field(a[0], "cause", a[1] as u64)?;
            if a[1] != 0 {
                let text = vm.to_java_string(a[1])?;
                let text = vm.string16(&text)?;
                vm.set_field(a[0], "message", text as u64)?;
            }
            Ok(0)
        }),
        // AssertionError(Object).
        ("<init>(Ljava/lang/Object;)V", 0, |vm, a| {
            let text = vm.to_java_string(a[1])?;
            let text = vm.string16(&text)?;
            vm.set_field(a[0], "message", text as u64)?;
            Ok(0)
        }),
        ("getMessage()Ljava/lang/String;", 0, message),
        ("getLocalizedMessage()Ljava/lang/String;", 0, message),
        ("getCause()Ljava/lang/Throwable;", 0, |vm, a| {
            vm.field(a[0], "cause")
        }),
        (
            "initCause(Ljava/lang/Throwable;)Ljava/lang/Throwable;",
            0,
            |vm, a| {
                vm.set_field(a[0], "cause", a[1] as u64)?;
                Ok(a[0] as u64)
            },
        ),
        ("toString()Ljava/lang/String;", 0, |vm, a| {
            let class = vm.object(a[0])?.class;
            let mut text = vm.java_name(class);
            let message = vm.call("getMessage()Ljava/lang/String;", &[a[0]])? as Ref;
            if message != 0 {
                text = format!("{text}: {}", vm.str(message)?);
            }
            Ok(vm.string(&text)? as u64)
        }),
        ("printStackTrace()V", 0, |vm, a| {
            let text = vm.describe(&Trap::Throw(a[0]));
            vm.host.write(text.as_bytes());
            Ok(0)
        }),
    ],
};

fn ordinal(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    vm.field(a[0], "ordinal")
}

fn enum_name(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    vm.field(a[0], "name")
}

fn enum_compare(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    let (x, y) = (vm.field(a[0], "ordinal")?, vm.field(a[1], "ordinal")?);
    Ok((x as i32).wrapping_sub(y as i32) as u32 as u64)
}

pub const ENUM: ClassDecl = ClassDecl {
    name: "Ljava/lang/Enum;",
    superclass: OBJECT,
    interfaces: &["Ljava/lang/Comparable;"],
    kind: Kind::Plain,
    fields: &[("name", "Ljava/lang/String;"), ("ordinal", "I")],
    statics: &[],
    methods: &[
        ("<init>(Ljava/lang/String;I)V", 0, |vm, a| {
            vm.set_field(a[0], "name", a[1] as u64)?;
            vm.set_field(a[0], "ordinal", a[2] as u64)?;
            Ok(0)
        }),
        ("name()Ljava/lang/String;", 0, enum_name),
        ("toString()Ljava/lang/String;", 0, enum_name),
        ("ordinal()I", 0, ordinal),
        ("compareTo(Ljava/lang/Enum;)I", 0, enum_compare),
        ("compareTo(Ljava/lang/Object;)I", 0, enum_compare),
        (
            "valueOf(Ljava/lang/Class;Ljava/lang/String;)Ljava/lang/Enum;",
            S,
            |vm, a| {
                let class = class_arg(vm, a[0])?;
                let class = vm.classes[class as usize].name.clone();
                let values = vm.call_static(&class, &format!("values()[{class}"), &[])? as Ref;
                let want = vm.str16(a[1])?;
                let items = match &vm.object(values)?.payload {
                    Payload::Array(Array::Ref(items)) => items.to_vec(),
                    _ => Vec::new(),
                };
                for at in items {
                    let name = vm.field(at, "name")? as Ref;
                    if vm.str16(name)? == want {
                        return Ok(at as u64);
                    }
                }
                let text = format!("No enum constant {}", text::utf8(&want));
                Err(vm.throw("Ljava/lang/IllegalArgumentException;", &text))
            },
        ),
    ],
};

fn d(a: &[u32], word: usize) -> f64 {
    f64::from_bits(wide(a[word], a[word + 1]))
}

fn f(a: &[u32], word: usize) -> f32 {
    f32::from_bits(a[word])
}

fn l(a: &[u32], word: usize) -> i64 {
    wide(a[word], a[word + 1]) as i64
}

/// Unary `double` functions.
macro_rules! unary {
    ($($name:literal $body:expr),*) => {
        [$((concat!($name, "(D)D"), S, |_, a| Ok(($body)(d(a, 0)).to_bits())),)*]
    };
}

const UNARY: [(&str, u32, crate::vm::NativeFn); 12] = unary!(
    "sqrt" libm::sqrt, "floor" libm::floor, "ceil" libm::ceil, "sin" libm::sin,
    "cos" libm::cos, "tan" libm::tan, "atan" libm::atan, "exp" libm::exp,
    "log" libm::log, "log10" libm::log10, "rint" libm::rint, "abs" f64::abs
);

/// Java's `max`/`min` order -0.0 below 0.0 and propagate NaN.
fn pick(x: f64, y: f64, max: bool) -> f64 {
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    if x.total_cmp(&y).is_gt() == max { x } else { y }
}

const BINARY: [(&str, u32, crate::vm::NativeFn); 17] = [
    ("max(II)I", S, |_, a| {
        Ok((a[0] as i32).max(a[1] as i32) as u32 as u64)
    }),
    ("min(II)I", S, |_, a| {
        Ok((a[0] as i32).min(a[1] as i32) as u32 as u64)
    }),
    ("abs(I)I", S, |_, a| {
        Ok((a[0] as i32).wrapping_abs() as u32 as u64)
    }),
    ("max(JJ)J", S, |_, a| Ok(l(a, 0).max(l(a, 2)) as u64)),
    ("min(JJ)J", S, |_, a| Ok(l(a, 0).min(l(a, 2)) as u64)),
    ("abs(J)J", S, |_, a| Ok(l(a, 0).wrapping_abs() as u64)),
    ("max(DD)D", S, |_, a| {
        Ok(pick(d(a, 0), d(a, 2), true).to_bits())
    }),
    ("min(DD)D", S, |_, a| {
        Ok(pick(d(a, 0), d(a, 2), false).to_bits())
    }),
    ("max(FF)F", S, |_, a| {
        Ok((pick(f(a, 0) as f64, f(a, 1) as f64, true) as f32).to_bits() as u64)
    }),
    ("min(FF)F", S, |_, a| {
        Ok((pick(f(a, 0) as f64, f(a, 1) as f64, false) as f32).to_bits() as u64)
    }),
    ("abs(F)F", S, |_, a| Ok(f(a, 0).abs().to_bits() as u64)),
    ("round(D)J", S, |_, a| {
        Ok(libm::floor(d(a, 0) + 0.5) as i64 as u64)
    }),
    ("round(F)I", S, |_, a| {
        Ok(libm::floor(f(a, 0) as f64 + 0.5) as i32 as u32 as u64)
    }),
    ("pow(DD)D", S, |_, a| {
        Ok(libm::pow(d(a, 0), d(a, 2)).to_bits())
    }),
    ("atan2(DD)D", S, |_, a| {
        Ok(libm::atan2(d(a, 0), d(a, 2)).to_bits())
    }),
    ("hypot(DD)D", S, |_, a| {
        Ok(libm::hypot(d(a, 0), d(a, 2)).to_bits())
    }),
    ("floorMod(II)I", S, |vm, a| match a[1] as i32 {
        0 => Err(vm.throw("Ljava/lang/ArithmeticException;", "/ by zero")),
        n => {
            let r = (a[0] as i32).wrapping_rem(n);
            let fix = r != 0 && (r < 0) != (n < 0);
            Ok((if fix { r + n } else { r }) as u32 as u64)
        }
    }),
];

const MATH_METHODS: [(&str, u32, crate::vm::NativeFn); 29] = {
    let mut all = [BINARY[0]; 29];
    let mut i = 0;
    while i < 29 {
        all[i] = if i < 17 { BINARY[i] } else { UNARY[i - 17] };
        i += 1;
    }
    all
};

pub const MATH: ClassDecl = class("Ljava/lang/Math;", OBJECT, &[], Kind::Plain, &MATH_METHODS);

/// Allocate nested arrays for `new T[a][b]...`.
fn multi_array(vm: &mut Vm, element: &str, dims: &[u32]) -> VmResult<Ref> {
    let Some((&len, rest)) = dims.split_first() else {
        return Err(vm.throw("Ljava/lang/IllegalArgumentException;", "no dimensions"));
    };
    let name = format!("{}{element}", "[".repeat(dims.len()));
    let class = vm.class(&name)?;
    let array = vm.new_array(class, len as i32)?;
    if !rest.is_empty() {
        let mut items = Vec::with_capacity(len as usize);
        for _ in 0..len {
            items.push(multi_array(vm, element, rest)?);
        }
        vm.object(array)?.payload = Payload::Array(Array::Ref(items.into()));
    }
    Ok(array)
}

fn element_name(vm: &mut Vm, at: Ref) -> VmResult<String> {
    let class = class_arg(vm, at)?;
    Ok((*vm.classes[class as usize].name).into())
}

pub const REFLECT_ARRAY: ClassDecl = class(
    "Ljava/lang/reflect/Array;",
    OBJECT,
    &[],
    Kind::Plain,
    &[
        (
            "newInstance(Ljava/lang/Class;I)Ljava/lang/Object;",
            S,
            |vm, a| {
                let element = element_name(vm, a[0])?;
                Ok(multi_array(vm, &element, &a[1..])? as u64)
            },
        ),
        (
            "newInstance(Ljava/lang/Class;[I)Ljava/lang/Object;",
            S,
            |vm, a| {
                let element = element_name(vm, a[0])?;
                let dims = match &vm.object(a[1])?.payload {
                    Payload::Array(Array::Word(dims)) if dims.len() < 256 => dims.to_vec(),
                    _ => Vec::new(),
                };
                Ok(multi_array(vm, &element, &dims)? as u64)
            },
        ),
    ],
);
