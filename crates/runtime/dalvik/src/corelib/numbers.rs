//! Boxed primitives.

use super::{Methods, OBJECT, class, lang::show};
use crate::heap::{Kind, Payload, Ref};
use crate::text;
use crate::vm::{ACC_STATIC as S, ClassDecl, Static, Vm, VmResult, wide};
use alloc::format;

const NFE: &str = "Ljava/lang/NumberFormatException;";
const COMPARABLE: &[&str] = &["Ljava/lang/Comparable;"];

/// Class descriptor for a primitive descriptor character.
fn box_class(desc: u8) -> &'static str {
    match desc {
        b'Z' => "Ljava/lang/Boolean;",
        b'B' => "Ljava/lang/Byte;",
        b'C' => "Ljava/lang/Character;",
        b'S' => "Ljava/lang/Short;",
        b'I' => "Ljava/lang/Integer;",
        b'J' => "Ljava/lang/Long;",
        b'F' => "Ljava/lang/Float;",
        _ => "Ljava/lang/Double;",
    }
}

impl Vm {
    /// Box a primitive. Values Java requires to be cached are shared, so `==`
    /// on small boxed integers behaves as it does on Android.
    pub fn boxed(&mut self, desc: u8, bits: u64) -> VmResult<Ref> {
        let value = bits as i64;
        let small = match desc {
            b'Z' | b'B' => true,
            b'S' | b'I' => (-128..128).contains(&(value as i32)),
            b'J' => (-128..128).contains(&value),
            b'C' => value < 128,
            _ => false,
        };
        let class = self.class(box_class(desc))?;
        if small {
            let key = (desc, value as i32);
            if let Some(at) = self.boxes.get(&key) {
                return Ok(*at);
            }
            let at = self.alloc(class, 0, Payload::Boxed(bits))?;
            self.globals.push(at);
            self.boxes.insert(key, at);
            return Ok(at);
        }
        self.alloc(class, 0, Payload::Boxed(bits))
    }

    /// Descriptor character and raw bits of a boxed primitive.
    pub fn unbox(&mut self, at: Ref) -> VmResult<(u8, u64)> {
        let Payload::Boxed(bits) = self.object(at)?.payload else {
            return Err(self.throw("Ljava/lang/ClassCastException;", "not a boxed primitive"));
        };
        let name = self.class_of(at).map(|c| c.name.clone());
        let desc = b"ZBCSIJFD"
            .iter()
            .copied()
            .find(|d| Some(box_class(*d)) == name.as_deref())
            .unwrap_or(b'I');
        Ok((desc, bits))
    }

    fn as_f64(&mut self, at: Ref) -> VmResult<f64> {
        Ok(match self.unbox(at)? {
            (b'F', v) => f32::from_bits(v as u32) as f64,
            (b'D', v) => f64::from_bits(v),
            (b'J', v) => v as i64 as f64,
            (_, v) => v as i32 as f64,
        })
    }

    fn as_i64(&mut self, at: Ref) -> VmResult<i64> {
        Ok(match self.unbox(at)? {
            (b'F' | b'D', _) => self.as_f64(at)? as i64,
            (b'J', v) => v as i64,
            (_, v) => v as i32 as i64,
        })
    }
}

fn int_value(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    Ok(match vm.unbox(a[0])? {
        (b'F' | b'D', _) => vm.as_f64(a[0])? as i32 as u32 as u64,
        (_, v) => v as u32 as u64,
    })
}

fn raw(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    Ok(vm.unbox(a[0])?.1)
}

/// Methods every boxed type shares through `Number`.
pub const NUMBER: ClassDecl = class(
    "Ljava/lang/Number;",
    OBJECT,
    &[],
    Kind::Boxed,
    &[
        ("intValue()I", 0, int_value),
        ("shortValue()S", 0, |vm, a| {
            Ok(int_value(vm, a)? as i16 as i32 as u32 as u64)
        }),
        ("byteValue()B", 0, |vm, a| {
            Ok(int_value(vm, a)? as i8 as i32 as u32 as u64)
        }),
        ("longValue()J", 0, |vm, a| Ok(vm.as_i64(a[0])? as u64)),
        ("floatValue()F", 0, |vm, a| {
            Ok((vm.as_f64(a[0])? as f32).to_bits() as u64)
        }),
        ("doubleValue()D", 0, |vm, a| Ok(vm.as_f64(a[0])?.to_bits())),
        ("equals(Ljava/lang/Object;)Z", 0, equals),
        ("hashCode()I", 0, hash_code),
        ("toString()Ljava/lang/String;", 0, to_string),
        ("compareTo(Ljava/lang/Object;)I", 0, compare_to),
        ("compareTo(Ljava/lang/Integer;)I", 0, compare_to),
        ("compareTo(Ljava/lang/Long;)I", 0, compare_to),
        ("compareTo(Ljava/lang/Double;)I", 0, compare_to),
        ("compareTo(Ljava/lang/Float;)I", 0, compare_to),
    ],
);

fn equals(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    Ok(vm.equals(a[0], a[1])? as u64)
}

fn hash_code(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    let (desc, v) = vm.unbox(a[0])?;
    Ok(match desc {
        b'J' | b'D' => (v ^ v >> 32) as u32 as u64,
        b'Z' => [1237, 1231][(v != 0) as usize],
        _ => v as u32 as u64,
    })
}

fn to_string(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    let (desc, v) = vm.unbox(a[0])?;
    let s = show(vm, desc, &[v as u32, (v >> 32) as u32])?;
    Ok(vm.string16(&s)? as u64)
}

fn compare_to(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    let ((x, _), (y, _)) = (vm.unbox(a[0])?, vm.unbox(a[1])?);
    if x != y {
        return Err(vm.throw("Ljava/lang/ClassCastException;", "different number types"));
    }
    let order = match x {
        b'F' | b'D' => vm.as_f64(a[0])?.total_cmp(&vm.as_f64(a[1])?),
        _ => vm.as_i64(a[0])?.cmp(&vm.as_i64(a[1])?),
    };
    Ok(order as i32 as u32 as u64)
}

fn parse(vm: &mut Vm, at: Ref, radix: u32, min: i64, max: i64) -> VmResult<i64> {
    let s = if at == 0 { None } else { Some(vm.str16(at)?) };
    match s.as_ref().and_then(|s| text::parse_int(s, radix)) {
        Some(v) if (min..=max).contains(&v) => Ok(v),
        _ => {
            let shown = s.map_or("null".into(), |s| format!("\"{}\"", text::utf8(&s)));
            Err(vm.throw(NFE, &format!("For input string: {shown}")))
        }
    }
}

fn parse_i32(vm: &mut Vm, at: Ref, radix: u32) -> VmResult<u64> {
    Ok(parse(vm, at, radix, i32::MIN as i64, i32::MAX as i64)? as i32 as u32 as u64)
}

fn parse_f64(vm: &mut Vm, at: Ref) -> VmResult<f64> {
    let s = vm.str(at)?;
    match s.trim().parse::<f64>() {
        Ok(v) => Ok(v),
        Err(_) => Err(vm.throw(NFE, &format!("For input string: \"{s}\""))),
    }
}

fn string_of(vm: &mut Vm, s: &str) -> VmResult<u64> {
    Ok(vm.string(s)? as u64)
}

macro_rules! boxed_class {
    ($id:ident, $name:literal, $desc:literal, $kind:literal, $value:literal, [$($extra:tt)*]) => {
        pub const $id: ClassDecl = ClassDecl {
            statics: &[("TYPE", "Ljava/lang/Class;", Static::Class($desc))],
            ..class(
            concat!("Ljava/lang/", $name, ";"),
            "Ljava/lang/Number;",
            COMPARABLE,
            Kind::Boxed,
            {
                const M: Methods = &[
                    (concat!("valueOf(", $desc, ")Ljava/lang/", $name, ";"), S, |vm, a| {
                        let hi = a.get(1).copied().unwrap_or(0);
                        Ok(vm.boxed($kind, wide(a[0], hi))? as u64)
                    }),
                    (concat!("<init>(", $desc, ")V"), 0, |vm, a| {
                        let hi = a.get(2).copied().unwrap_or(0);
                        vm.object(a[0])?.payload = Payload::Boxed(wide(a[1], hi));
                        Ok(0)
                    }),
                    (concat!("toString(", $desc, ")Ljava/lang/String;"), S, |vm, a| {
                        let s = show(vm, $kind, a)?;
                        Ok(vm.string16(&s)? as u64)
                    }),
                    (concat!($value, "()", $desc), 0, raw),
                    $($extra)*
                ];
                M
            },
            )
        };
    };
}

boxed_class!(
    INTEGER,
    "Integer",
    "I",
    b'I',
    "intValue",
    [
        ("parseInt(Ljava/lang/String;)I", S, |vm, a| parse_i32(
            vm, a[0], 10
        )),
        ("parseInt(Ljava/lang/String;I)I", S, |vm, a| {
            if !(2..=36).contains(&a[1]) {
                return Err(vm.throw(NFE, "radix out of range"));
            }
            parse_i32(vm, a[0], a[1])
        }),
        (
            "valueOf(Ljava/lang/String;)Ljava/lang/Integer;",
            S,
            |vm, a| {
                let v = parse_i32(vm, a[0], 10)?;
                Ok(vm.boxed(b'I', v)? as u64)
            }
        ),
        ("toString(II)Ljava/lang/String;", S, |vm, a| {
            let radix = if (2..=36).contains(&a[1]) { a[1] } else { 10 };
            string_of(vm, &text::radix(a[0] as i32 as i64, radix))
        }),
        ("toHexString(I)Ljava/lang/String;", S, |vm, a| string_of(
            vm,
            &format!("{:x}", a[0])
        )),
        ("toBinaryString(I)Ljava/lang/String;", S, |vm, a| string_of(
            vm,
            &format!("{:b}", a[0])
        )),
        ("compare(II)I", S, |_, a| Ok(
            (a[0] as i32).cmp(&(a[1] as i32)) as i32 as u32 as u64
        )),
        ("bitCount(I)I", S, |_, a| Ok(a[0].count_ones() as u64)),
    ]
);

boxed_class!(
    LONG,
    "Long",
    "J",
    b'J',
    "longValue",
    [
        ("parseLong(Ljava/lang/String;)J", S, |vm, a| {
            Ok(parse(vm, a[0], 10, i64::MIN, i64::MAX)? as u64)
        }),
        ("toHexString(J)Ljava/lang/String;", S, |vm, a| {
            string_of(vm, &format!("{:x}", wide(a[0], a[1])))
        }),
        ("compare(JJ)I", S, |_, a| {
            let (x, y) = (wide(a[0], a[1]) as i64, wide(a[2], a[3]) as i64);
            Ok(x.cmp(&y) as i32 as u32 as u64)
        }),
    ]
);

boxed_class!(SHORT, "Short", "S", b'S', "shortValue", []);
boxed_class!(BYTE, "Byte", "B", b'B', "byteValue", []);

boxed_class!(
    FLOAT,
    "Float",
    "F",
    b'F',
    "floatValue",
    [
        ("parseFloat(Ljava/lang/String;)F", S, |vm, a| {
            Ok((parse_f64(vm, a[0])? as f32).to_bits() as u64)
        }),
        ("isNaN(F)Z", S, |_, a| Ok(
            f32::from_bits(a[0]).is_nan() as u64
        )),
        ("floatToIntBits(F)I", S, |_, a| {
            Ok(if f32::from_bits(a[0]).is_nan() {
                0x7fc0_0000
            } else {
                a[0] as u64
            })
        }),
        ("intBitsToFloat(I)F", S, |_, a| Ok(a[0] as u64)),
    ]
);

boxed_class!(
    DOUBLE,
    "Double",
    "D",
    b'D',
    "doubleValue",
    [
        ("parseDouble(Ljava/lang/String;)D", S, |vm, a| Ok(
            parse_f64(vm, a[0])?.to_bits()
        )),
        ("isNaN(D)Z", S, |_, a| Ok(
            f64::from_bits(wide(a[0], a[1])).is_nan() as u64
        )),
        ("compare(DD)I", S, |_, a| {
            let (x, y) = (
                f64::from_bits(wide(a[0], a[1])),
                f64::from_bits(wide(a[2], a[3])),
            );
            Ok(x.total_cmp(&y) as i32 as u32 as u64)
        }),
        ("doubleToLongBits(D)J", S, |_, a| {
            let bits = wide(a[0], a[1]);
            Ok(if f64::from_bits(bits).is_nan() {
                0x7ff8 << 48
            } else {
                bits
            })
        }),
        ("longBitsToDouble(J)D", S, |_, a| Ok(wide(a[0], a[1]))),
    ]
);

const BOOLEAN_BASE: ClassDecl = {
    boxed_class!(
        BASE,
        "Boolean",
        "Z",
        b'Z',
        "booleanValue",
        [("parseBoolean(Ljava/lang/String;)Z", S, |vm, a| {
            Ok((a[0] != 0 && vm.str(a[0])?.eq_ignore_ascii_case("true")) as u64)
        }),]
    );
    BASE
};

pub const BOOLEAN: ClassDecl = ClassDecl {
    statics: &[
        ("TYPE", "Ljava/lang/Class;", Static::Class("Z")),
        ("TRUE", "Ljava/lang/Boolean;", Static::Boxed(b'Z', 1)),
        ("FALSE", "Ljava/lang/Boolean;", Static::Boxed(b'Z', 0)),
    ],
    ..BOOLEAN_BASE
};

fn ch(v: u32) -> char {
    char::from_u32(v).unwrap_or('\0')
}

fn upper(v: u32) -> u64 {
    ch(v).to_uppercase().next().map_or(v, |c| c as u32) as u16 as u64
}

fn lower(v: u32) -> u64 {
    ch(v).to_lowercase().next().map_or(v, |c| c as u32) as u16 as u64
}

boxed_class!(
    CHARACTER,
    "Character",
    "C",
    b'C',
    "charValue",
    [
        (
            "isDigit(C)Z",
            S,
            |_, a| Ok(ch(a[0]).is_ascii_digit() as u64)
        ),
        (
            "isLetter(C)Z",
            S,
            |_, a| Ok(ch(a[0]).is_alphabetic() as u64)
        ),
        ("isLetterOrDigit(C)Z", S, |_, a| Ok(
            ch(a[0]).is_alphanumeric() as u64
        )),
        ("isUpperCase(C)Z", S, |_, a| Ok(
            ch(a[0]).is_uppercase() as u64
        )),
        ("isLowerCase(C)Z", S, |_, a| Ok(
            ch(a[0]).is_lowercase() as u64
        )),
        ("isWhitespace(C)Z", S, |_, a| Ok(
            ch(a[0]).is_whitespace() as u64
        )),
        ("toUpperCase(C)C", S, |_, a| Ok(upper(a[0]))),
        ("toLowerCase(C)C", S, |_, a| Ok(lower(a[0]))),
        ("getNumericValue(C)I", S, |_, a| {
            Ok(ch(a[0]).to_digit(36).unwrap_or(-1i32 as u32) as u64)
        }),
    ]
);
