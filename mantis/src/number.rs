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

/// Exponentiation for integral exponents. Returns `None` for other exponents,
/// which need a math library that does not exist yet.
pub fn pow(base: f64, exp: f64) -> Option<f64> {
    if exp.is_nan() {
        return Some(f64::NAN);
    }
    if exp == 0.0 {
        return Some(1.0);
    }
    if base.is_nan() {
        return Some(f64::NAN);
    }
    if exp.is_infinite() {
        let b = base.abs();
        return Some(if b == 1.0 {
            f64::NAN
        } else if (b > 1.0) == (exp > 0.0) {
            f64::INFINITY
        } else {
            0.0
        });
    }
    if trunc(exp) != exp {
        return None;
    }
    let negative = exp < 0.0;
    let mut n = exp.abs();
    let mut result = 1f64;
    let mut b = base;
    while n >= 1.0 {
        if n % 2.0 == 1.0 {
            result *= b;
        }
        b *= b;
        n = trunc(n / 2.0);
    }
    Some(if negative { 1.0 / result } else { result })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting() {
        assert_eq!(to_string(100.0), "100");
        assert_eq!(to_string(-0.0), "0");
        assert_eq!(to_string(1.0 / 3.0), "0.3333333333333333");
        assert_eq!(to_string(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(to_string(1e21), "1e+21");
        assert_eq!(to_string(123456789012345680000.0), "123456789012345680000");
        assert_eq!(to_string(1.5e-7), "1.5e-7");
        assert_eq!(to_string(0.000001), "0.000001");
        assert_eq!(to_string(-12.5), "-12.5");
        assert_eq!(to_string(f64::NAN), "NaN");
        assert_eq!(to_string(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn parsing() {
        assert_eq!(parse("  42 "), 42.0);
        assert_eq!(parse(""), 0.0);
        assert_eq!(parse("-1.5e2"), -150.0);
        assert_eq!(parse("0x10"), 16.0);
        assert_eq!(parse("Infinity"), f64::INFINITY);
        assert!(parse("abc").is_nan());
        assert!(parse("1 2").is_nan());
        assert!(parse("--1").is_nan());
        assert!(parse(".").is_nan());
    }

    #[test]
    fn integer_conversion() {
        assert_eq!(to_int32(4294967296.0 + 5.0), 5);
        assert_eq!(to_int32(-1.0), -1);
        assert_eq!(to_int32(2147483648.0), -2147483648);
        assert_eq!(to_uint32(-1.0), 4294967295);
        assert_eq!(to_int32(f64::NAN), 0);
    }

    #[test]
    fn powers() {
        assert_eq!(pow(2.0, 10.0), Some(1024.0));
        assert_eq!(pow(2.0, -1.0), Some(0.5));
        assert_eq!(pow(2.0, 0.5), None);
        assert!(pow(1.0, f64::INFINITY).unwrap().is_nan());
    }
}
