//! `String`, `StringBuilder` and `StringBuffer`.

use super::{Methods, OBJECT, class, lang::show};
use crate::heap::{Array, Kind, Payload, Ref};
use crate::text;
use crate::vm::{ACC_STATIC as S, ClassDecl, Trap, Vm, VmResult};
use alloc::{format, rc::Rc, string::String, vec::Vec};

const SIOOBE: &str = "Ljava/lang/StringIndexOutOfBoundsException;";

pub fn compare(a: &[u16], b: &[u16]) -> i32 {
    match a.iter().zip(b).find(|(x, y)| x != y) {
        Some((x, y)) => *x as i32 - *y as i32,
        None => a.len() as i32 - b.len() as i32,
    }
}

fn find(s: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    let last = s.len().checked_sub(needle.len())?;
    (from..=last).find(|&i| s[i..].starts_with(needle))
}

fn rfind(s: &[u16], needle: &[u16]) -> Option<usize> {
    let last = s.len().checked_sub(needle.len())?;
    (0..=last).rev().find(|&i| s[i..].starts_with(needle))
}

fn index(found: Option<usize>) -> VmResult<u64> {
    Ok(found.map_or(-1, |i| i as i32) as u32 as u64)
}

/// Code units of a `char` argument, which may be a supplementary code point.
fn units(code: u32) -> Vec<u16> {
    match char::from_u32(code) {
        Some(c) => c.encode_utf16(&mut [0; 2]).to_vec(),
        None => Vec::from([code as u16]),
    }
}

/// Text of a `String` or string builder argument.
fn chars(vm: &mut Vm, at: Ref) -> VmResult<Vec<u16>> {
    match vm.heap.get(at).map(|o| &o.payload) {
        Some(Payload::Str(s)) => Ok(s.to_vec()),
        Some(Payload::Builder(s)) => Ok(s.clone()),
        None => Err(vm.null("string")),
        _ => vm.to_java_string(at),
    }
}

fn new16(vm: &mut Vm, s: &[u16]) -> VmResult<u64> {
    Ok(vm.string16(s)? as u64)
}

fn slice(vm: &mut Vm, s: &[u16], from: u32, to: u32) -> VmResult<u64> {
    match s.get(from as usize..to as usize) {
        Some(part) => new16(vm, part),
        None => {
            let text = format!(
                "begin {}, end {}, length {}",
                from as i32,
                to as i32,
                s.len()
            );
            Err(vm.throw(SIOOBE, &text))
        }
    }
}

fn char_array(vm: &mut Vm, at: Ref) -> VmResult<Vec<u16>> {
    match &vm.object(at)?.payload {
        Payload::Array(Array::Char(c)) => Ok(c.to_vec()),
        _ => Err(vm.null("char[]")),
    }
}

fn map_text(vm: &mut Vm, a: &[u32], f: fn(&str) -> String) -> VmResult<u64> {
    let s = vm.str(a[0])?;
    Ok(vm.string(&f(&s))? as u64)
}

fn length(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    match &vm.object(a[0])?.payload {
        Payload::Str(s) => Ok(s.len() as u64),
        Payload::Builder(s) => Ok(s.len() as u64),
        _ => Err(vm.null("string")),
    }
}

fn char_at(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    let s = match &vm.object(a[0])?.payload {
        Payload::Str(s) => &s[..],
        Payload::Builder(s) => &s[..],
        _ => &[],
    };
    let len = s.len();
    match s.get(a[1] as usize) {
        Some(c) => Ok(*c as u64),
        None => Err(vm.bounds(SIOOBE, a[1] as i32 as i64, len)),
    }
}

/// `split` for patterns that are a literal string. Trailing empty parts are
/// dropped, as Java does.
fn split(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    let (s, pattern) = (vm.str(a[0])?, vm.str(a[1])?);
    let literal = match pattern.strip_prefix('\\') {
        Some(rest) if rest.chars().count() == 1 && !rest.starts_with(char::is_alphanumeric) => rest,
        _ if pattern.contains(|c| "\\[](){}.*+?^$|".contains(c)) => {
            return Err(vm.throw(
                "Ljava/lang/UnsupportedOperationException;",
                &format!("regular expression: {pattern}"),
            ));
        }
        _ => &pattern,
    };
    let mut parts: Vec<&str> = if literal.is_empty() {
        s.split("").skip(1).collect()
    } else {
        s.split(literal).collect()
    };
    while parts.len() > 1 && parts.last() == Some(&"") {
        parts.pop();
    }
    let parts = parts
        .into_iter()
        .map(|p| vm.string(p))
        .collect::<VmResult<_>>()?;
    Ok(vm.ref_array("[Ljava/lang/String;", parts)? as u64)
}

fn bad_format(vm: &mut Vm, what: &str) -> Trap {
    vm.throw(
        "Ljava/lang/IllegalArgumentException;",
        &format!("Format specifier '{what}'"),
    )
}

/// `String.format` for `d s x X c b f n %` with flags `-0,+`, width and
/// precision.
fn format_text(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    let pattern: Vec<char> = vm.str(a[0])?.chars().collect();
    let args = match &vm.object(a[1])?.payload {
        Payload::Array(Array::Ref(items)) => items.to_vec(),
        _ => Vec::new(),
    };
    let (mut out, mut at, mut next) = (String::new(), 0, 0);
    while at < pattern.len() {
        if pattern[at] != '%' {
            out.push(pattern[at]);
            at += 1;
            continue;
        }
        let start = at;
        at += 1;
        let run = |at: &mut usize, accept: &str| -> String {
            let from = *at;
            while pattern.get(*at).is_some_and(|c| accept.contains(*c)) {
                *at += 1;
            }
            pattern[from..*at].iter().collect()
        };
        let flags = run(&mut at, "-0,+");
        let width: usize = run(&mut at, "0123456789").parse().unwrap_or(0);
        let mut precision = None;
        if pattern.get(at) == Some(&'.') {
            at += 1;
            precision = run(&mut at, "0123456789").parse::<usize>().ok();
        }
        let conversion = pattern.get(at).copied().unwrap_or(' ');
        at += 1;
        let spec: String = pattern[start..at.min(pattern.len())].iter().collect();
        if width > 10_000 || precision.is_some_and(|p| p > 10_000) {
            return Err(bad_format(vm, &spec));
        }
        if conversion == '%' || conversion == 'n' {
            out.push(if conversion == 'n' { '\n' } else { '%' });
            continue;
        }
        let Some(&arg) = args.get(next) else {
            return Err(bad_format(vm, &spec));
        };
        next += 1;
        let mut body = if arg == 0 {
            String::from("null")
        } else {
            match conversion {
                's' | 'b' => text::utf8(&vm.to_java_string(arg)?),
                'c' | 'd' | 'x' | 'X' | 'f' => {
                    let (desc, bits) = vm.unbox(arg)?;
                    let float = matches!(desc, b'F' | b'D');
                    match conversion {
                        'c' if desc == b'C' => text::utf8(&[bits as u16]),
                        'd' if !float => match desc {
                            b'J' => format!("{}", bits as i64),
                            _ => format!("{}", bits as i32),
                        },
                        'x' | 'X' if !float => match desc {
                            b'J' => format!("{bits:x}"),
                            _ => format!("{:x}", bits as u32),
                        },
                        'f' if float => {
                            let v = match desc {
                                b'F' => f32::from_bits(bits as u32) as f64,
                                _ => f64::from_bits(bits),
                            };
                            format!("{v:.*}", precision.unwrap_or(6))
                        }
                        _ => return Err(bad_format(vm, &spec)),
                    }
                }
                _ => return Err(bad_format(vm, &spec)),
            }
        };
        if conversion == 's'
            && let Some(p) = precision
        {
            body = body.chars().take(p).collect();
        }
        if conversion == 'X' {
            body = body.to_uppercase();
        }
        if flags.contains(',') && conversion == 'd' {
            let digits = body.trim_start_matches('-');
            let mut grouped = String::new();
            for (i, c) in digits.chars().enumerate() {
                if i > 0 && (digits.len() - i) % 3 == 0 {
                    grouped.push(',');
                }
                grouped.push(c);
            }
            body = if body.starts_with('-') {
                format!("-{grouped}")
            } else {
                grouped
            };
        }
        if flags.contains('+') && "df".contains(conversion) && !body.starts_with('-') {
            body.insert(0, '+');
        }
        let pad = width.saturating_sub(body.chars().count());
        if flags.contains('-') {
            out.push_str(&body);
            out.push_str(&" ".repeat(pad));
        } else if flags.contains('0') {
            let sign = body.starts_with(['-', '+']) as usize;
            out.push_str(&body[..sign]);
            out.push_str(&"0".repeat(pad));
            out.push_str(&body[sign..]);
        } else {
            out.push_str(&" ".repeat(pad));
            out.push_str(&body);
        }
    }
    Ok(vm.string(&out)? as u64)
}

macro_rules! value_of {
    ($($desc:literal $kind:literal),*) => {
        [$((concat!("valueOf(", $desc, ")Ljava/lang/String;"), S, |vm, a| {
            let s = show(vm, $kind, a)?;
            new16(vm, &s)
        }),)*]
    };
}

const VALUE_OF: [(&str, u32, crate::vm::NativeFn); 8] = value_of!(
    "Z" b'Z', "C" b'C', "I" b'I', "J" b'J', "F" b'F', "D" b'D', "[C" b'[',
    "Ljava/lang/Object;" b'L'
);

const STRING_METHODS: Methods = &[
    VALUE_OF[0],
    VALUE_OF[1],
    VALUE_OF[2],
    VALUE_OF[3],
    VALUE_OF[4],
    VALUE_OF[5],
    VALUE_OF[6],
    VALUE_OF[7],
    ("<init>()V", 0, |_, _| Ok(0)),
    ("<init>(Ljava/lang/String;)V", 0, |vm, a| {
        let s = vm.str16(a[1])?;
        vm.object(a[0])?.payload = Payload::Str(s);
        Ok(0)
    }),
    ("<init>([C)V", 0, |vm, a| {
        let s = char_array(vm, a[1])?;
        vm.object(a[0])?.payload = Payload::Str(s.into());
        Ok(0)
    }),
    ("<init>([CII)V", 0, |vm, a| {
        let s = char_array(vm, a[1])?;
        let end = (a[2] as usize).saturating_add(a[3] as usize);
        let Some(part) = s.get(a[2] as usize..end) else {
            return Err(vm.bounds(SIOOBE, a[2] as i32 as i64, s.len()));
        };
        vm.object(a[0])?.payload = Payload::Str(part.into());
        Ok(0)
    }),
    ("length()I", 0, length),
    ("charAt(I)C", 0, char_at),
    ("isEmpty()Z", 0, |vm, a| {
        Ok((vm.str16(a[0])?.is_empty()) as u64)
    }),
    ("hashCode()I", 0, |vm, a| {
        Ok(text::hash(&vm.str16(a[0])?) as u32 as u64)
    }),
    ("equals(Ljava/lang/Object;)Z", 0, |vm, a| {
        Ok(vm.equals(a[0], a[1])? as u64)
    }),
    ("equalsIgnoreCase(Ljava/lang/String;)Z", 0, |vm, a| {
        Ok((a[1] != 0 && vm.str(a[0])?.to_lowercase() == vm.str(a[1])?.to_lowercase()) as u64)
    }),
    ("compareTo(Ljava/lang/String;)I", 0, |vm, a| {
        Ok(compare(&vm.str16(a[0])?, &vm.str16(a[1])?) as u32 as u64)
    }),
    ("compareTo(Ljava/lang/Object;)I", 0, |vm, a| {
        Ok(compare(&vm.str16(a[0])?, &vm.str16(a[1])?) as u32 as u64)
    }),
    ("toString()Ljava/lang/String;", 0, |_, a| Ok(a[0] as u64)),
    ("intern()Ljava/lang/String;", 0, |vm, a| {
        let s = vm.str16(a[0])?;
        Ok(vm.intern(&s)? as u64)
    }),
    (
        "concat(Ljava/lang/String;)Ljava/lang/String;",
        0,
        |vm, a| {
            let s = [&*vm.str16(a[0])?, &*vm.str16(a[1])?].concat();
            new16(vm, &s)
        },
    ),
    ("substring(I)Ljava/lang/String;", 0, |vm, a| {
        let s = vm.str16(a[0])?;
        slice(vm, &s, a[1], s.len() as u32)
    }),
    ("substring(II)Ljava/lang/String;", 0, |vm, a| {
        let s = vm.str16(a[0])?;
        slice(vm, &s, a[1], a[2])
    }),
    ("indexOf(I)I", 0, |vm, a| {
        index(find(&vm.str16(a[0])?, &units(a[1]), 0))
    }),
    ("indexOf(II)I", 0, |vm, a| {
        index(find(
            &vm.str16(a[0])?,
            &units(a[1]),
            (a[2] as i32).max(0) as usize,
        ))
    }),
    ("indexOf(Ljava/lang/String;)I", 0, |vm, a| {
        let needle = vm.str16(a[1])?;
        index(find(&vm.str16(a[0])?, &needle, 0))
    }),
    ("lastIndexOf(I)I", 0, |vm, a| {
        index(rfind(&vm.str16(a[0])?, &units(a[1])))
    }),
    ("lastIndexOf(Ljava/lang/String;)I", 0, |vm, a| {
        let needle = vm.str16(a[1])?;
        index(rfind(&vm.str16(a[0])?, &needle))
    }),
    ("contains(Ljava/lang/CharSequence;)Z", 0, |vm, a| {
        let needle = chars(vm, a[1])?;
        Ok(find(&vm.str16(a[0])?, &needle, 0).is_some() as u64)
    }),
    ("startsWith(Ljava/lang/String;)Z", 0, |vm, a| {
        let prefix = vm.str16(a[1])?;
        Ok(vm.str16(a[0])?.starts_with(&prefix) as u64)
    }),
    ("endsWith(Ljava/lang/String;)Z", 0, |vm, a| {
        let suffix = vm.str16(a[1])?;
        Ok(vm.str16(a[0])?.ends_with(&suffix) as u64)
    }),
    ("trim()Ljava/lang/String;", 0, |vm, a| {
        map_text(vm, a, |s| s.trim_matches(|c| c <= ' ').into())
    }),
    ("toUpperCase()Ljava/lang/String;", 0, |vm, a| {
        map_text(vm, a, str::to_uppercase)
    }),
    ("toLowerCase()Ljava/lang/String;", 0, |vm, a| {
        map_text(vm, a, str::to_lowercase)
    }),
    ("replace(CC)Ljava/lang/String;", 0, |vm, a| {
        let (from, to) = (a[1] as u16, a[2] as u16);
        let s = vm.str16(a[0])?;
        let s: Vec<u16> = s.iter().map(|c| if *c == from { to } else { *c }).collect();
        new16(vm, &s)
    }),
    (
        "replace(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Ljava/lang/String;",
        0,
        |vm, a| {
            let (from, to) = (chars(vm, a[1])?, chars(vm, a[2])?);
            let s = vm.str(a[0])?.replace(&text::utf8(&from), &text::utf8(&to));
            Ok(vm.string(&s)? as u64)
        },
    ),
    ("split(Ljava/lang/String;)[Ljava/lang/String;", 0, split),
    ("toCharArray()[C", 0, |vm, a| {
        let s = vm.str16(a[0])?;
        let class = vm.class("[C")?;
        Ok(vm.alloc(class, 0, Payload::Array(Array::Char((*s).into())))? as u64)
    }),
    (
        "format(Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
        S,
        format_text,
    ),
];

pub const STRING: ClassDecl = class(
    "Ljava/lang/String;",
    OBJECT,
    &["Ljava/lang/CharSequence;", "Ljava/lang/Comparable;"],
    Kind::Str,
    STRING_METHODS,
);

/// Edit a builder in place and return it, for call chaining.
fn edit(vm: &mut Vm, this: Ref, f: impl FnOnce(&mut Vec<u16>)) -> VmResult<u64> {
    let grown = match &mut vm.object(this)?.payload {
        Payload::Builder(s) => {
            let before = s.capacity();
            f(s);
            s.capacity().saturating_sub(before) * 2
        }
        _ => return Err(vm.null("builder")),
    };
    vm.heap.grew(grown);
    Ok(this as u64)
}

fn builder_len(vm: &mut Vm, a: &[u32]) -> VmResult<usize> {
    Ok(length(vm, a)? as usize)
}

macro_rules! appends {
    ($class:literal; $($desc:literal $kind:literal),*) => {
        &[
            $((concat!("append(", $desc, ")", $class), 0, |vm, a| {
                let s = show(vm, $kind, &a[1..])?;
                edit(vm, a[0], |b| b.extend(s))
            }),
            (concat!("insert(I", $desc, ")", $class), 0, |vm, a| {
                let s = show(vm, $kind, &a[2..])?;
                let len = builder_len(vm, a)?;
                let at = a[1] as usize;
                if at > len {
                    return Err(vm.bounds(SIOOBE, a[1] as i32 as i64, len));
                }
                edit(vm, a[0], |b| { b.splice(at..at, s); })
            }),)*
            ("<init>()V", 0, |_, _| Ok(0)),
            ("<init>(I)V", 0, |_, _| Ok(0)),
            ("<init>(Ljava/lang/String;)V", 0, |vm, a| {
                let s = vm.str16(a[1])?;
                edit(vm, a[0], |b| b.extend(&*s))
            }),
            ("length()I", 0, length),
            ("charAt(I)C", 0, char_at),
            ("toString()Ljava/lang/String;", 0, |vm, a| {
                let s = chars(vm, a[0])?;
                new16(vm, &s)
            }),
            (concat!("reverse()", $class), 0, |vm, a| {
                // Surrogate pairs keep their order.
                let s: String = text::utf8(&chars(vm, a[0])?).chars().rev().collect();
                edit(vm, a[0], |b| *b = text::utf16(&s))
            }),
            ("setLength(I)V", 0, |vm, a| {
                if a[1] as i32 > 1 << 24 || (a[1] as i32) < 0 {
                    return Err(vm.bounds(SIOOBE, a[1] as i32 as i64, 0));
                }
                edit(vm, a[0], |b| b.resize(a[1] as usize, 0))
            }),
            ("setCharAt(IC)V", 0, |vm, a| {
                char_at(vm, a)?;
                edit(vm, a[0], |b| b[a[1] as usize] = a[2] as u16)
            }),
            (concat!("deleteCharAt(I)", $class), 0, |vm, a| {
                char_at(vm, a)?;
                edit(vm, a[0], |b| { b.remove(a[1] as usize); })
            }),
            (concat!("delete(II)", $class), 0, |vm, a| {
                let len = builder_len(vm, a)?;
                let (from, to) = (a[1] as usize, (a[2] as usize).min(len));
                if from > to {
                    return Err(vm.bounds(SIOOBE, a[1] as i32 as i64, len));
                }
                edit(vm, a[0], |b| { b.drain(from..to); })
            }),
        ]
    };
}

macro_rules! builder {
    ($id:ident, $class:literal) => {
        pub const $id: ClassDecl = {
    const M: Methods = appends!($class;
                "Z" b'Z', "C" b'C', "I" b'I', "J" b'J', "F" b'F', "D" b'D', "[C" b'[',
                "Ljava/lang/String;" b'L', "Ljava/lang/Object;" b'L',
                "Ljava/lang/CharSequence;" b'L');
            class(
                $class,
                OBJECT,
                &["Ljava/lang/CharSequence;"],
                Kind::Builder,
                M,
            )
        };
    };
}

builder!(BUILDER, "Ljava/lang/StringBuilder;");
builder!(BUFFER, "Ljava/lang/StringBuffer;");

/// Shared text of any `CharSequence`, for frameworks.
impl Vm {
    pub fn char_sequence(&mut self, at: Ref) -> VmResult<Rc<[u16]>> {
        Ok(chars(self, at)?.into())
    }
}
