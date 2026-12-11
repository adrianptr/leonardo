//! Arbitrary precision integers for the BigInt type.
//!
//! A number is a sign and a magnitude of 32 bit limbs, least significant
//! first, without leading zero limbs. Zero is never negative.

use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BigInt {
    neg: bool,
    mag: Vec<u32>,
}

/// The most limbs a result may have, 4 MiB of digits.
pub const MAX_LIMBS: usize = 1 << 20;

fn trim(mag: &mut Vec<u32>) {
    while mag.last() == Some(&0) {
        mag.pop();
    }
}

fn cmp_mag(a: &[u32], b: &[u32]) -> Ordering {
    if a.len() != b.len() {
        return a.len().cmp(&b.len());
    }
    for (x, y) in a.iter().rev().zip(b.iter().rev()) {
        if x != y {
            return x.cmp(y);
        }
    }
    Ordering::Equal
}

fn add_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let mut out = Vec::with_capacity(long.len() + 1);
    let mut carry = 0u64;
    for (i, x) in long.iter().enumerate() {
        let sum = u64::from(*x) + u64::from(short.get(i).copied().unwrap_or(0)) + carry;
        out.push(sum as u32);
        carry = sum >> 32;
    }
    if carry != 0 {
        out.push(carry as u32);
    }
    out
}

/// `a - b` for `a >= b`.
fn sub_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0i64;
    for (i, x) in a.iter().enumerate() {
        let mut diff = i64::from(*x) - i64::from(b.get(i).copied().unwrap_or(0)) - borrow;
        if diff < 0 {
            diff += 1 << 32;
            borrow = 1;
        } else {
            borrow = 0;
        }
        out.push(diff as u32);
    }
    trim(&mut out);
    out
}

fn mul_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let mut out = alloc::vec![0u32; a.len() + b.len()];
    for (i, x) in a.iter().enumerate() {
        let mut carry = 0u64;
        for (j, y) in b.iter().enumerate() {
            let cur = u64::from(out[i + j]) + u64::from(*x) * u64::from(*y) + carry;
            out[i + j] = cur as u32;
            carry = cur >> 32;
        }
        out[i + b.len()] = carry as u32;
    }
    trim(&mut out);
    out
}

/// Divides by a single limb, returns the quotient and the remainder.
fn divrem_small(a: &[u32], d: u32) -> (Vec<u32>, u32) {
    let mut out = alloc::vec![0u32; a.len()];
    let mut rem = 0u64;
    for i in (0..a.len()).rev() {
        let cur = (rem << 32) | u64::from(a[i]);
        out[i] = (cur / u64::from(d)) as u32;
        rem = cur % u64::from(d);
    }
    trim(&mut out);
    (out, rem as u32)
}

fn shl_mag(a: &[u32], bits: usize) -> Vec<u32> {
    if a.is_empty() {
        return Vec::new();
    }
    let (words, rest) = (bits / 32, bits % 32);
    let mut out = alloc::vec![0u32; words];
    if rest == 0 {
        out.extend_from_slice(a);
    } else {
        let mut carry = 0u32;
        for x in a {
            out.push((x << rest) | carry);
            carry = x >> (32 - rest);
        }
        if carry != 0 {
            out.push(carry);
        }
    }
    out
}

fn shr_mag(a: &[u32], bits: usize) -> Vec<u32> {
    let (words, rest) = (bits / 32, bits % 32);
    if words >= a.len() {
        return Vec::new();
    }
    let src = &a[words..];
    let mut out = Vec::with_capacity(src.len());
    for (i, x) in src.iter().enumerate() {
        let high = src.get(i + 1).copied().unwrap_or(0);
        out.push(if rest == 0 {
            *x
        } else {
            (x >> rest) | (high << (32 - rest))
        });
    }
    trim(&mut out);
    out
}

/// Long division of magnitudes, Knuth's algorithm D.
fn divrem_mag(a: &[u32], b: &[u32]) -> (Vec<u32>, Vec<u32>) {
    if cmp_mag(a, b) == Ordering::Less {
        return (Vec::new(), a.to_vec());
    }
    if b.len() == 1 {
        let (q, r) = divrem_small(a, b[0]);
        let mut rem = alloc::vec![r];
        trim(&mut rem);
        return (q, rem);
    }
    let shift = b[b.len() - 1].leading_zeros() as usize;
    let v = shl_mag(b, shift);
    let mut u = shl_mag(a, shift);
    if u.len() == a.len() {
        u.push(0);
    }
    let (n, m) = (v.len(), u.len() - v.len());
    let mut q = alloc::vec![0u32; m];
    let base = 1u64 << 32;
    for j in (0..m).rev() {
        let top = (u64::from(u[j + n]) << 32) | u64::from(u[j + n - 1]);
        let mut qhat = top / u64::from(v[n - 1]);
        let mut rhat = top % u64::from(v[n - 1]);
        while qhat >= base || qhat * u64::from(v[n - 2]) > ((rhat << 32) | u64::from(u[j + n - 2]))
        {
            qhat -= 1;
            rhat += u64::from(v[n - 1]);
            if rhat >= base {
                break;
            }
        }
        let mut borrow = 0i64;
        let mut carry = 0u64;
        for i in 0..n {
            let p = qhat * u64::from(v[i]) + carry;
            carry = p >> 32;
            let t = i64::from(u[i + j]) - borrow - (p & 0xFFFF_FFFF) as i64;
            u[i + j] = t as u32;
            borrow = i64::from(t < 0);
        }
        let t = i64::from(u[j + n]) - borrow - carry as i64;
        u[j + n] = t as u32;
        if t < 0 {
            qhat -= 1;
            let mut c = 0u64;
            for i in 0..n {
                let s = u64::from(u[i + j]) + u64::from(v[i]) + c;
                u[i + j] = s as u32;
                c = s >> 32;
            }
            u[j + n] = u[j + n].wrapping_add(c as u32);
        }
        q[j] = qhat as u32;
    }
    trim(&mut q);
    u.truncate(n);
    trim(&mut u);
    let rem = shr_mag(&u, shift);
    (q, rem)
}

impl BigInt {
    pub fn zero() -> BigInt {
        BigInt::default()
    }

    fn from_parts(neg: bool, mut mag: Vec<u32>) -> BigInt {
        trim(&mut mag);
        BigInt {
            neg: neg && !mag.is_empty(),
            mag,
        }
    }

    pub fn from_i64(n: i64) -> BigInt {
        let m = n.unsigned_abs();
        BigInt::from_parts(n < 0, alloc::vec![m as u32, (m >> 32) as u32])
    }

    pub fn from_u64(n: u64) -> BigInt {
        BigInt::from_parts(false, alloc::vec![n as u32, (n >> 32) as u32])
    }

    /// The exact integer of a number, or `None` when it has a fraction or is not finite.
    pub fn from_f64(n: f64) -> Option<BigInt> {
        if !n.is_finite() || crate::number::trunc(n) != n {
            return None;
        }
        let bits = n.abs().to_bits();
        let exponent = ((bits >> 52) & 0x7FF) as i32;
        if exponent == 0 {
            return Some(BigInt::zero());
        }
        let mantissa = (bits & ((1 << 52) - 1)) | (1 << 52);
        let shift = exponent - 1075;
        let base = BigInt::from_u64(mantissa);
        let mag = if shift >= 0 {
            shl_mag(&base.mag, shift as usize)
        } else {
            shr_mag(&base.mag, (-shift) as usize)
        };
        Some(BigInt::from_parts(n < 0.0, mag))
    }

    pub fn is_zero(&self) -> bool {
        self.mag.is_empty()
    }

    pub fn is_negative(&self) -> bool {
        self.neg
    }

    pub fn limbs(&self) -> usize {
        self.mag.len()
    }

    /// The nearest number, rounding to even.
    pub fn to_f64(&self) -> f64 {
        let bits = self.bit_length();
        if bits == 0 {
            return 0.0;
        }
        if bits > 1024 {
            return if self.neg {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            };
        }
        let value = if bits <= 64 {
            let low =
                u64::from(self.mag[0]) | u64::from(self.mag.get(1).copied().unwrap_or(0)) << 32;
            low as f64
        } else {
            // Keep 64 significant bits plus a sticky bit for the rest.
            let drop = bits - 64;
            let top = shr_mag(&self.mag, drop);
            let mut word = u64::from(top[0]) | u64::from(top.get(1).copied().unwrap_or(0)) << 32;
            let rest_nonzero = self.mag.iter().take(drop / 32).any(|l| *l != 0)
                || (drop % 32 != 0 && self.mag[drop / 32] & ((1u32 << (drop % 32)) - 1) != 0);
            if rest_nonzero {
                word |= 1;
            }
            // `u64 as f64` rounds to nearest even and the sticky bit breaks ties.
            let scaled = word as f64;
            scaled * pow2(drop as i32)
        };
        if self.neg {
            -value
        } else {
            value
        }
    }

    /// Number of bits in the magnitude.
    pub fn bit_length(&self) -> usize {
        match self.mag.last() {
            None => 0,
            Some(top) => self.mag.len() * 32 - top.leading_zeros() as usize,
        }
    }

    pub fn neg(&self) -> BigInt {
        BigInt::from_parts(!self.neg, self.mag.clone())
    }

    pub fn add(&self, other: &BigInt) -> BigInt {
        if self.neg == other.neg {
            return BigInt::from_parts(self.neg, add_mag(&self.mag, &other.mag));
        }
        match cmp_mag(&self.mag, &other.mag) {
            Ordering::Equal => BigInt::zero(),
            Ordering::Greater => BigInt::from_parts(self.neg, sub_mag(&self.mag, &other.mag)),
            Ordering::Less => BigInt::from_parts(other.neg, sub_mag(&other.mag, &self.mag)),
        }
    }

    pub fn sub(&self, other: &BigInt) -> BigInt {
        self.add(&other.neg())
    }

    pub fn mul(&self, other: &BigInt) -> BigInt {
        BigInt::from_parts(self.neg != other.neg, mul_mag(&self.mag, &other.mag))
    }

    /// Truncating division and the remainder that takes the sign of the dividend.
    /// `None` for a zero divisor.
    pub fn divrem(&self, other: &BigInt) -> Option<(BigInt, BigInt)> {
        if other.is_zero() {
            return None;
        }
        let (q, r) = divrem_mag(&self.mag, &other.mag);
        Some((
            BigInt::from_parts(self.neg != other.neg, q),
            BigInt::from_parts(self.neg, r),
        ))
    }

    /// Raises to a power. `None` when the result would be too large.
    pub fn pow(&self, exponent: u32) -> Option<BigInt> {
        if exponent == 0 {
            return Some(BigInt::from_i64(1));
        }
        if self.is_zero() {
            return Some(BigInt::zero());
        }
        if self.mag.len() == 1 && self.mag[0] == 1 {
            return Some(if self.neg && exponent % 2 == 1 {
                self.clone()
            } else {
                BigInt::from_i64(1)
            });
        }
        if (self.bit_length() as u64) * u64::from(exponent) > (MAX_LIMBS as u64) * 32 {
            return None;
        }
        let mut result = BigInt::from_i64(1);
        let mut base = self.clone();
        let mut e = exponent;
        while e > 0 {
            if e & 1 == 1 {
                result = result.mul(&base);
            }
            e >>= 1;
            if e > 0 {
                base = base.mul(&base);
            }
        }
        Some(result)
    }

    /// Shifts left, or right for a negative count, rounding toward minus infinity.
    pub fn shift(&self, count: i64) -> Option<BigInt> {
        if count >= 0 {
            if count as u64 > (MAX_LIMBS as u64) * 32 && !self.is_zero() {
                return None;
            }
            return Some(BigInt::from_parts(
                self.neg,
                shl_mag(&self.mag, count as usize),
            ));
        }
        let bits = count.unsigned_abs().min(usize::MAX as u64) as usize;
        let shifted = shr_mag(&self.mag, bits);
        if self.neg {
            // Floor: add one when any bit that fell off was set.
            let lost = bits >= self.mag.len() * 32
                || self.mag.iter().take(bits / 32).any(|l| *l != 0)
                || (bits % 32 != 0 && self.mag[bits / 32] & ((1u32 << (bits % 32)) - 1) != 0);
            let mut r = BigInt::from_parts(true, shifted);
            if lost {
                r = r.sub(&BigInt::from_i64(1));
            }
            return Some(r);
        }
        Some(BigInt::from_parts(false, shifted))
    }

    /// The two's complement limbs, `len` of them.
    fn twos(&self, len: usize) -> Vec<u32> {
        let mut out = self.mag.clone();
        out.resize(len, 0);
        if self.neg {
            let mut carry = true;
            for limb in out.iter_mut() {
                *limb = !*limb;
                if carry {
                    let (v, c) = limb.overflowing_add(1);
                    *limb = v;
                    carry = c;
                }
            }
        }
        out
    }

    fn from_twos(mut limbs: Vec<u32>) -> BigInt {
        let negative = limbs.last().is_some_and(|l| l & 0x8000_0000 != 0);
        if negative {
            let mut carry = true;
            for limb in limbs.iter_mut() {
                *limb = !*limb;
                if carry {
                    let (v, c) = limb.overflowing_add(1);
                    *limb = v;
                    carry = c;
                }
            }
        }
        BigInt::from_parts(negative, limbs)
    }

    /// Bitwise operation with the semantics of two's complement of unlimited width.
    pub fn bitwise(&self, other: &BigInt, op: fn(u32, u32) -> u32) -> BigInt {
        let len = self.mag.len().max(other.mag.len()) + 1;
        let (a, b) = (self.twos(len), other.twos(len));
        BigInt::from_twos(a.iter().zip(&b).map(|(x, y)| op(*x, *y)).collect())
    }

    pub fn not(&self) -> BigInt {
        // ~x == -x - 1
        self.neg().sub(&BigInt::from_i64(1))
    }

    /// Wraps into the range of a signed integer of `bits` bits.
    pub fn as_int_n(&self, bits: usize) -> BigInt {
        if bits == 0 {
            return BigInt::zero();
        }
        let unsigned = self.as_uint_n(bits);
        if unsigned.bit_length() == bits {
            // The top bit is set, so the value is negative.
            unsigned.sub(&BigInt::from_i64(1).shift(bits as i64).unwrap_or_default())
        } else {
            unsigned
        }
    }

    /// Wraps into the range 0 to 2 to the power of `bits`, minus one.
    pub fn as_uint_n(&self, bits: usize) -> BigInt {
        if bits == 0 {
            return BigInt::zero();
        }
        let len = bits.div_ceil(32) + 1;
        let len = len.max(self.mag.len() + 1);
        let mut limbs = self.twos(len);
        limbs.truncate(bits.div_ceil(32));
        if bits % 32 != 0 {
            if let Some(last) = limbs.last_mut() {
                *last &= (1u32 << (bits % 32)) - 1;
            }
        }
        BigInt::from_parts(false, limbs)
    }

    /// Compares two numbers.
    pub fn compare(&self, other: &BigInt) -> Ordering {
        match (self.neg, other.neg) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => cmp_mag(&self.mag, &other.mag),
            (true, true) => cmp_mag(&other.mag, &self.mag),
        }
    }

    /// Compares with a number, `None` when the number is NaN.
    pub fn compare_f64(&self, n: f64) -> Option<Ordering> {
        if n.is_nan() {
            return None;
        }
        if n == f64::INFINITY {
            return Some(Ordering::Less);
        }
        if n == f64::NEG_INFINITY {
            return Some(Ordering::Greater);
        }
        let floor = crate::number::trunc(n)
            - if n < 0.0 && crate::number::trunc(n) != n {
                1.0
            } else {
                0.0
            };
        let whole = BigInt::from_f64(floor)?;
        Some(match self.compare(&whole) {
            Ordering::Equal if floor != n => Ordering::Less,
            other => other,
        })
    }

    /// Reads digits in a radix from 2 to 36. No sign and no prefix.
    pub fn parse_radix(text: &str, radix: u32) -> Option<BigInt> {
        if text.is_empty() {
            return None;
        }
        let mut mag: Vec<u32> = Vec::new();
        for ch in text.chars() {
            let digit = ch.to_digit(radix)?;
            let mut carry = u64::from(digit);
            for limb in mag.iter_mut() {
                let cur = u64::from(*limb) * u64::from(radix) + carry;
                *limb = cur as u32;
                carry = cur >> 32;
            }
            if carry != 0 {
                mag.push(carry as u32);
            }
            if mag.len() > MAX_LIMBS {
                return None;
            }
        }
        Some(BigInt::from_parts(false, mag))
    }

    pub fn to_string_radix(&self, radix: u32) -> String {
        if self.is_zero() {
            return String::from("0");
        }
        let mut digits: Vec<u8> = Vec::new();
        let mut mag = self.mag.clone();
        // Peel off as many digits as fit in one limb at a time.
        let mut chunk_digits = 0;
        let mut chunk = 1u64;
        while chunk * u64::from(radix) <= u64::from(u32::MAX) {
            chunk *= u64::from(radix);
            chunk_digits += 1;
        }
        while !mag.is_empty() {
            let (q, mut r) = divrem_small(&mag, chunk as u32);
            mag = q;
            for _ in 0..chunk_digits {
                digits.push(char::from_digit(r % radix, radix).unwrap_or('0') as u8);
                r /= radix;
                if mag.is_empty() && r == 0 {
                    break;
                }
            }
        }
        while digits.len() > 1 && digits.last() == Some(&b'0') {
            digits.pop();
        }
        if self.neg {
            digits.push(b'-');
        }
        digits.reverse();
        String::from_utf8(digits).unwrap_or_default()
    }

    pub fn to_decimal(&self) -> String {
        self.to_string_radix(10)
    }

    /// Reads a literal as JavaScript writes it: decimal, or 0x, 0o and 0b, with an optional sign
    /// and surrounding spaces, as `BigInt("...")` accepts. Empty text is zero.
    pub fn parse_text(text: &str) -> Option<BigInt> {
        let t = text.trim();
        if t.is_empty() {
            return Some(BigInt::zero());
        }
        let (neg, body) = match t.as_bytes()[0] {
            b'-' => (true, &t[1..]),
            b'+' => (false, &t[1..]),
            _ => (false, t),
        };
        let lower = body.as_bytes();
        let (radix, digits) = match lower {
            [b'0', b'x' | b'X', ..] if !t.starts_with(['-', '+']) => (16, &body[2..]),
            [b'0', b'o' | b'O', ..] if !t.starts_with(['-', '+']) => (8, &body[2..]),
            [b'0', b'b' | b'B', ..] if !t.starts_with(['-', '+']) => (2, &body[2..]),
            _ => (10, body),
        };
        let value = BigInt::parse_radix(digits, radix)?;
        Some(if neg { value.neg() } else { value })
    }

    /// The value as a 64 bit integer when it fits.
    pub fn to_i64(&self) -> Option<i64> {
        if self.mag.len() > 2 {
            return None;
        }
        let m = u64::from(self.mag.first().copied().unwrap_or(0))
            | u64::from(self.mag.get(1).copied().unwrap_or(0)) << 32;
        if self.neg {
            if m <= 1 << 63 {
                Some((m as i64).wrapping_neg())
            } else {
                None
            }
        } else {
            i64::try_from(m).ok()
        }
    }
}

fn pow2(exponent: i32) -> f64 {
    let mut result = 1.0;
    let mut base = 2.0f64;
    let mut e = exponent.unsigned_abs();
    while e > 0 {
        if e & 1 == 1 {
            result *= base;
        }
        base *= base;
        e >>= 1;
    }
    if exponent < 0 {
        1.0 / result
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(text: &str) -> BigInt {
        BigInt::parse_text(text).unwrap()
    }

    #[test]
    fn text_round_trips_in_any_radix() {
        assert_eq!(
            n("123456789012345678901234567890").to_decimal(),
            "123456789012345678901234567890"
        );
        assert_eq!(n("-42").to_decimal(), "-42");
        assert_eq!(n("0xff").to_decimal(), "255");
        assert_eq!(n("255").to_string_radix(16), "ff");
        assert_eq!(n("-255").to_string_radix(2), "-11111111");
        assert_eq!(n("0").to_decimal(), "0");
        assert!(BigInt::parse_text("12x").is_none());
        assert_eq!(n("").to_decimal(), "0");
    }

    #[test]
    fn the_four_operations_agree_with_each_other() {
        let a = n("340282366920938463463374607431768211456");
        let b = n("-18446744073709551617");
        assert_eq!(
            a.add(&b).to_decimal(),
            "340282366920938463444927863358058659839"
        );
        assert_eq!(
            a.sub(&b).to_decimal(),
            "340282366920938463481821351505477763073"
        );
        let product = a.mul(&b);
        assert_eq!(
            product.to_decimal(),
            "-6277101735386680764176071790128604879565730051895802724352"
        );
        let (q, r) = product.divrem(&b).unwrap();
        assert_eq!(q, a);
        assert!(r.is_zero());
        let (q, r) = n("-7").divrem(&n("2")).unwrap();
        assert_eq!((q.to_decimal(), r.to_decimal()), ("-3".into(), "-1".into()));
        let (q, r) = a.divrem(&n("1000000007")).unwrap();
        assert_eq!(q.mul(&n("1000000007")).add(&r), a);
        assert!(a.divrem(&BigInt::zero()).is_none());
    }

    #[test]
    fn long_division_handles_awkward_limbs() {
        let a = n("0xffffffffffffffffffffffffffffffff0000000000000000");
        let b = n("0xffffffff00000001ffffffff");
        let (q, r) = a.divrem(&b).unwrap();
        assert_eq!(q.mul(&b).add(&r), a);
        assert!(r.compare(&b) == Ordering::Less);
        let a = n("0x80000000000000000000000000000000");
        let b = n("0x80000000000000000000000000000001");
        let (q, r) = a.divrem(&b).unwrap();
        assert!(q.is_zero() && r == a);
    }

    #[test]
    fn powers_shifts_and_bits() {
        assert_eq!(
            n("2").pow(100).unwrap().to_decimal(),
            "1267650600228229401496703205376"
        );
        assert_eq!(n("-3").pow(3).unwrap().to_decimal(), "-27");
        assert_eq!(
            n("1").shift(70).unwrap().to_decimal(),
            "1180591620717411303424"
        );
        assert_eq!(n("-5").shift(-1).unwrap().to_decimal(), "-3");
        assert_eq!(n("5").shift(-1).unwrap().to_decimal(), "2");
        assert_eq!(n("-1").shift(-100).unwrap().to_decimal(), "-1");
        assert_eq!(n("12").bitwise(&n("10"), |a, b| a & b).to_decimal(), "8");
        assert_eq!(n("-12").bitwise(&n("10"), |a, b| a & b).to_decimal(), "0");
        assert_eq!(n("-12").bitwise(&n("10"), |a, b| a | b).to_decimal(), "-2");
        assert_eq!(n("-12").bitwise(&n("-10"), |a, b| a ^ b).to_decimal(), "2");
        assert_eq!(n("5").not().to_decimal(), "-6");
    }

    #[test]
    fn wrapping_to_a_width() {
        assert_eq!(n("255").as_int_n(8).to_decimal(), "-1");
        assert_eq!(n("128").as_int_n(8).to_decimal(), "-128");
        assert_eq!(n("127").as_int_n(8).to_decimal(), "127");
        assert_eq!(n("-1").as_uint_n(8).to_decimal(), "255");
        assert_eq!(n("-1").as_uint_n(64).to_decimal(), "18446744073709551615");
        assert_eq!(n("256").as_uint_n(8).to_decimal(), "0");
        assert_eq!(n("5").as_int_n(0).to_decimal(), "0");
    }

    #[test]
    fn conversions_to_and_from_numbers() {
        assert_eq!(
            BigInt::from_f64(1e21).unwrap().to_decimal(),
            "1000000000000000000000"
        );
        assert_eq!(BigInt::from_f64(-0.0).unwrap().to_decimal(), "0");
        assert!(BigInt::from_f64(1.5).is_none());
        assert!(BigInt::from_f64(f64::NAN).is_none());
        assert_eq!(n("9007199254740993").to_f64(), 9007199254740992.0);
        assert_eq!(n("-123456789").to_f64(), -123456789.0);
        assert_eq!(n("1000000000000000000000000000000").to_f64(), 1e30);
        assert_eq!(n("1").shift(2000).unwrap().to_f64(), f64::INFINITY);
        assert_eq!(n("5").compare_f64(5.5), Some(Ordering::Less));
        assert_eq!(n("-5").compare_f64(-5.5), Some(Ordering::Greater));
        assert_eq!(n("5").compare_f64(5.0), Some(Ordering::Equal));
        assert_eq!(n("5").compare_f64(f64::NAN), None);
        assert_eq!(n("9223372036854775807").to_i64(), Some(i64::MAX));
        assert_eq!(n("9223372036854775808").to_i64(), None);
        assert_eq!(n("-9223372036854775808").to_i64(), Some(i64::MIN));
    }
}
