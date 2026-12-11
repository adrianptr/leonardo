//! Conversions between numbers and strings following the ECMAScript rules.

use crate::lexer::parse_decimal;
use alloc::format;
use alloc::string::String;

/// Number to string, as `String(n)` does.
pub fn to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n == 0.0 {
        return "0".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    let sign = if n < 0.0 { "-" } else { "" };
    // The shortest round trip digits come from the scientific formatter.
    let sci = format!("{:e}", n.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    let point = exp + 1;
    let body = if k <= point && point <= 21 {
        let mut s = digits.clone();
        for _ in 0..(point - k) {
            s.push('0');
        }
        s
    } else if 0 < point && point <= 21 {
        format!(
            "{}.{}",
            &digits[..point as usize],
            &digits[point as usize..]
        )
    } else if -6 < point && point <= 0 {
        let mut s = String::from("0.");
        for _ in 0..(-point) {
            s.push('0');
        }
        s.push_str(&digits);
        s
    } else {
        let e = point - 1;
        let e_sign = if e < 0 { '-' } else { '+' };
        if k == 1 {
            format!("{}e{}{}", digits, e_sign, e.abs())
        } else {
            format!("{}.{}e{}{}", &digits[..1], &digits[1..], e_sign, e.abs())
        }
    };
    format!("{sign}{body}")
}

/// String to number, as `Number(s)` does. Returns NaN when it is not a number.
pub fn parse(text: &str) -> f64 {
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if text.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0b", 2),
        ("0B", 2),
        ("0o", 8),
        ("0O", 8),
    ] {
        if let Some(rest) = text.strip_prefix(prefix) {
            if rest.is_empty() {
                return f64::NAN;
            }
            let mut value = 0f64;
            for c in rest.chars() {
                match c.to_digit(radix) {
                    Some(d) => value = value * radix as f64 + d as f64,
                    None => return f64::NAN,
                }
            }
            return value;
        }
    }
    let (negative, unsigned) = match text.as_bytes()[0] {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    let magnitude = if unsigned == "Infinity" {
        f64::INFINITY
    } else if unsigned
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
    {
        match parse_decimal(unsigned) {
            Some(v) => v,
            None => return f64::NAN,
        }
    } else {
        return f64::NAN;
    };
    if negative {
        -magnitude
    } else {
        magnitude
    }
}

/// Rounds toward zero. `f64::trunc` needs a math library, so this is done by hand.
pub fn trunc(n: f64) -> f64 {
    // Above 2^52 every finite double is already an integer.
    if !n.is_finite() || n.abs() >= 4503599627370496.0 {
        n
    } else {
        (n as i64) as f64
    }
}

/// Converts to a 32 bit integer with wrap around, as the bitwise operators do.
pub fn to_int32(n: f64) -> i32 {
    if !n.is_finite() {
        return 0;
    }
    ((trunc(n) % 4294967296.0) as i64) as i32
}

pub fn to_uint32(n: f64) -> u32 {
    to_int32(n) as u32
}

/// Exponentiation, as the `**` operator computes it.
pub fn pow(base: f64, exp: f64) -> Option<f64> {
    Some(crate::math::pow(base, exp))
}

#[cfg(test)]
#[path = "../tests/number/tests.rs"]
mod tests;
