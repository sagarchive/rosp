//! Java-compatible conversions between numbers and text.

use alloc::{format, string::String, vec::Vec};

pub fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

pub fn utf8(s: &[u16]) -> String {
    String::from_utf16_lossy(s)
}

/// `String.hashCode`.
pub fn hash(s: &[u16]) -> i32 {
    s.iter()
        .fold(0i32, |h, &c| h.wrapping_mul(31).wrapping_add(c as i32))
}

/// `Double.toString`: shortest digits that round-trip, in Java's layout.
pub fn double(v: f64) -> String {
    layout(
        v.is_nan(),
        v.is_infinite(),
        v.is_sign_negative(),
        v == 0.0,
        format!("{:e}", v.abs()),
    )
}

/// `Float.toString`.
pub fn float(v: f32) -> String {
    layout(
        v.is_nan(),
        v.is_infinite(),
        v.is_sign_negative(),
        v == 0.0,
        format!("{:e}", v.abs()),
    )
}

fn layout(nan: bool, infinite: bool, negative: bool, zero: bool, sci: String) -> String {
    if nan {
        return "NaN".into();
    }
    let sign = if negative { "-" } else { "" };
    if infinite {
        return format!("{sign}Infinity");
    }
    if zero {
        return format!("{sign}0.0");
    }
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let or_zero = |s: &str| {
        if s.is_empty() {
            String::from("0")
        } else {
            s.into()
        }
    };
    match exp {
        0..=6 => {
            let whole = exp as usize + 1;
            let padded = format!("{digits:0<whole$}");
            let (int, frac) = padded.split_at(whole);
            format!("{sign}{int}.{}", or_zero(frac))
        }
        -3..=-1 => format!("{sign}0.{}{digits}", "0".repeat((-exp - 1) as usize)),
        _ => {
            let (int, frac) = digits.split_at(1);
            format!("{sign}{int}.{}E{exp}", or_zero(frac))
        }
    }
}

/// `Integer.parseInt` and `Long.parseLong` grammar: optional sign, then digits.
pub fn parse_int(s: &[u16], radix: u32) -> Option<i64> {
    let s = String::from_utf16(s).ok()?;
    i64::from_str_radix(&s, radix).ok()
}

pub fn radix(v: i64, radix: u32) -> String {
    let mut n = v.unsigned_abs();
    let mut out = Vec::new();
    loop {
        out.push(char::from_digit((n % radix as u64) as u32, radix).unwrap_or('?'));
        n /= radix as u64;
        if n == 0 {
            break;
        }
    }
    if v < 0 {
        out.push('-');
    }
    out.iter().rev().collect()
}
