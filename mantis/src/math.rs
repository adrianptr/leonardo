//! Floating point math for the `Math` object.
//!
//! The `core` library has no math functions, so they are written here from the
//! basic operations. Results are accurate to a few units in the last place, which
//! is enough for scripts but not guaranteed to match other engines bit for bit.

use crate::number::trunc;

pub const PI: f64 = core::f64::consts::PI;
pub const LN2: f64 = core::f64::consts::LN_2;
const LN2_HI: f64 = 6.931_471_803_691_238e-1;
const LN2_LO: f64 = 1.908_214_929_270_587_7e-10;
const TWO_52: f64 = 4503599627370496.0;

pub fn floor(x: f64) -> f64 {
    if !x.is_finite() || x.abs() >= TWO_52 {
        return x;
    }
    if x == 0.0 {
        return x;
    }
    let t = trunc(x);
    if t > x {
        t - 1.0
    } else {
        t
    }
}

pub fn ceil(x: f64) -> f64 {
    if !x.is_finite() || x.abs() >= TWO_52 {
        return x;
    }
    if x == 0.0 {
        return x;
    }
    let t = trunc(x);
    if t < x {
        t + 1.0
    } else if t == 0.0 && x.is_sign_negative() {
        -0.0
    } else {
        t
    }
}

/// Rounds half up, as `Math.round` does.
pub fn round(x: f64) -> f64 {
    if !x.is_finite() || x.abs() >= TWO_52 {
        return x;
    }
    let f = floor(x);
    let r = if x - f >= 0.5 { f + 1.0 } else { f };
    if r == 0.0 && x.is_sign_negative() {
        -0.0
    } else {
        r
    }
}

pub fn sqrt(x: f64) -> f64 {
    if x.is_nan() || x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 || x.is_infinite() {
        return x;
    }
    // Scale subnormals into the normal range so the first guess works.
    let (x, unscale) = if x < 1e-290 {
        (
            x * 4503599627370496.0 * 4503599627370496.0,
            1.0 / 4503599627370496.0,
        )
    } else {
        (x, 1.0)
    };
    let mut y = f64::from_bits((x.to_bits() >> 1) + 0x1FF8_0000_0000_0000);
    for _ in 0..6 {
        y = 0.5 * (y + x / y);
    }
    // One correction step toward the exactly rounded root.
    let lower = f64::from_bits(y.to_bits() - 1);
    let upper = f64::from_bits(y.to_bits() + 1);
    let mut best = y;
    let mut err = square_error(y, x).abs();
    for c in [lower, upper] {
        let e = square_error(c, x).abs();
        if e < err {
            err = e;
            best = c;
        }
    }
    best * unscale
}

/// `c * c - x` computed without the rounding of the product (Dekker's product).
fn square_error(c: f64, x: f64) -> f64 {
    const SPLIT: f64 = 134217729.0; // 2^27 + 1
    let t = SPLIT * c;
    let hi = t - (t - c);
    let lo = c - hi;
    let p = c * c;
    let e = ((hi * hi - p) + 2.0 * hi * lo) + lo * lo;
    (p - x) + e
}

pub fn exp(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if x > 709.782_712_893_384 {
        return f64::INFINITY;
    }
    if x < -745.133_219_101_941_1 {
        return 0.0;
    }
    // x = k ln2 + r with |r| <= ln2 / 2
    let k = round(x / LN2);
    let r = (x - k * LN2_HI) - k * LN2_LO;
    let mut term = 1.0;
    let mut sum = 1.0;
    for i in 1..=18 {
        term *= r / i as f64;
        sum += term;
    }
    scale_by_pow2(sum, k as i32)
}

/// `x * 2^k` without overflowing the intermediate power.
fn scale_by_pow2(x: f64, k: i32) -> f64 {
    let half = k / 2;
    x * pow2(half) * pow2(k - half)
}

fn pow2(k: i32) -> f64 {
    let k = k.clamp(-1022, 1023);
    f64::from_bits(((k + 1023) as u64) << 52)
}

pub fn ln(x: f64) -> f64 {
    if x.is_nan() || x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 {
        return f64::NEG_INFINITY;
    }
    if x.is_infinite() {
        return x;
    }
    // x = m * 2^e with m in [sqrt(1/2), sqrt(2))
    let (mut m, mut e) = (x, 0i32);
    if m < 1e-290 {
        m *= 4503599627370496.0;
        e -= 52;
    }
    let bits = m.to_bits();
    e += ((bits >> 52) & 0x7ff) as i32 - 1023;
    m = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    let s = (m - 1.0) / (m + 1.0);
    let s2 = s * s;
    let mut term = s;
    let mut sum = 0.0;
    let mut k = 1.0;
    for _ in 0..16 {
        sum += term / k;
        term *= s2;
        k += 2.0;
    }
    let e = e as f64;
    (e * LN2_HI) + (2.0 * sum + e * LN2_LO)
}

pub fn log2(x: f64) -> f64 {
    let r = ln(x) / LN2;
    // Exact powers of two give exact results.
    let rounded = round(r);
    if (r - rounded).abs() < 1e-13 && pow2_exact(rounded) == x {
        rounded
    } else {
        r
    }
}

fn pow2_exact(k: f64) -> f64 {
    if k.abs() > 1000.0 {
        f64::NAN
    } else {
        pow2(k as i32)
    }
}

pub fn log10(x: f64) -> f64 {
    let r = ln(x) / core::f64::consts::LN_10;
    let rounded = round(r);
    if (r - rounded).abs() < 1e-13 && rounded.abs() <= 22.0 {
        let mut p = 1.0;
        for _ in 0..(rounded.abs() as i32) {
            p *= 10.0;
        }
        let p = if rounded < 0.0 { 1.0 / p } else { p };
        if p == x {
            return rounded;
        }
    }
    r
}

/// Reduces `x` to `r` in about `[-pi/4, pi/4]` and the quadrant, for `sin` and `cos`.
fn reduce(x: f64) -> (f64, i64) {
    const HALF_PI_HI: f64 = core::f64::consts::FRAC_PI_2;
    const HALF_PI_MID: f64 = 6.123_233_995_736_766e-17;
    let k = round(x / HALF_PI_HI);
    let r = (x - k * HALF_PI_HI) - k * HALF_PI_MID;
    (r, (k % 4.0) as i64)
}

fn sin_kernel(r: f64) -> f64 {
    let r2 = r * r;
    let mut term = r;
    let mut sum = r;
    for i in 1..=10 {
        term *= -r2 / ((2 * i) as f64 * (2 * i + 1) as f64);
        sum += term;
    }
    sum
}

fn cos_kernel(r: f64) -> f64 {
    let r2 = r * r;
    let mut term = 1.0;
    let mut sum = 1.0;
    for i in 1..=10 {
        term *= -r2 / ((2 * i - 1) as f64 * (2 * i) as f64);
        sum += term;
    }
    sum
}

pub fn sin(x: f64) -> f64 {
    if !x.is_finite() {
        return f64::NAN;
    }
    if x == 0.0 {
        return x;
    }
    let (r, q) = reduce(x);
    match q.rem_euclid(4) {
        0 => sin_kernel(r),
        1 => cos_kernel(r),
        2 => -sin_kernel(r),
        _ => -cos_kernel(r),
    }
}

pub fn cos(x: f64) -> f64 {
    if !x.is_finite() {
        return f64::NAN;
    }
    let (r, q) = reduce(x);
    match q.rem_euclid(4) {
        0 => cos_kernel(r),
        1 => -sin_kernel(r),
        2 => -cos_kernel(r),
        _ => sin_kernel(r),
    }
}

pub fn tan(x: f64) -> f64 {
    sin(x) / cos(x)
}

pub fn atan(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if x.is_infinite() {
        return if x > 0.0 { PI / 2.0 } else { -PI / 2.0 };
    }
    let a = x.abs();
    let r = if a > 1.0 {
        PI / 2.0 - atan_small(1.0 / a)
    } else {
        atan_small(a)
    };
    if x < 0.0 {
        -r
    } else {
        r
    }
}

/// `atan` for `0 <= x <= 1`.
fn atan_small(x: f64) -> f64 {
    // atan(x) = pi/4 + atan((x - 1) / (x + 1)) keeps the series argument small.
    let (offset, t) = if x > 0.414_213_562_373_095 {
        (PI / 4.0, (x - 1.0) / (x + 1.0))
    } else {
        (0.0, x)
    };
    let t2 = t * t;
    let mut term = t;
    let mut sum = 0.0;
    let mut k = 1.0;
    let mut sign = 1.0;
    for _ in 0..28 {
        sum += sign * term / k;
        term *= t2;
        k += 2.0;
        sign = -sign;
    }
    offset + sum
}

pub fn atan2(y: f64, x: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    if x > 0.0 {
        atan(y / x)
    } else if x < 0.0 {
        if y >= 0.0 && !y.is_sign_negative() {
            atan(y / x) + PI
        } else {
            atan(y / x) - PI
        }
    } else if y > 0.0 {
        PI / 2.0
    } else if y < 0.0 {
        -PI / 2.0
    } else if x.is_sign_negative() {
        if y.is_sign_negative() {
            -PI
        } else {
            PI
        }
    } else {
        y
    }
}

pub fn asin(x: f64) -> f64 {
    if x.is_nan() || x.abs() > 1.0 {
        return f64::NAN;
    }
    atan2(x, sqrt((1.0 - x) * (1.0 + x)))
}

pub fn acos(x: f64) -> f64 {
    if x.is_nan() || x.abs() > 1.0 {
        return f64::NAN;
    }
    atan2(sqrt((1.0 - x) * (1.0 + x)), x)
}

pub fn sinh(x: f64) -> f64 {
    (exp(x) - exp(-x)) / 2.0
}

pub fn cosh(x: f64) -> f64 {
    (exp(x) + exp(-x)) / 2.0
}

pub fn tanh(x: f64) -> f64 {
    if x > 20.0 {
        return 1.0;
    }
    if x < -20.0 {
        return -1.0;
    }
    let (a, b) = (exp(x), exp(-x));
    (a - b) / (a + b)
}

pub fn cbrt(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let a = x.abs();
    let mut y = exp(ln(a) / 3.0);
    for _ in 0..3 {
        y = y - (y * y * y - a) / (3.0 * y * y);
    }
    if x < 0.0 {
        -y
    } else {
        y
    }
}

/// General power for the `**` operator and `Math.pow`.
pub fn pow(base: f64, exp_: f64) -> f64 {
    if exp_ == 0.0 {
        return 1.0;
    }
    if base.is_nan() || exp_.is_nan() {
        return f64::NAN;
    }
    if exp_.is_infinite() {
        let b = base.abs();
        return if b == 1.0 {
            f64::NAN
        } else if (b > 1.0) == (exp_ > 0.0) {
            f64::INFINITY
        } else {
            0.0
        };
    }
    if trunc(exp_) == exp_ {
        // Repeated squaring is exact where the result is exact.
        let negative = exp_ < 0.0;
        let mut n = exp_.abs();
        let mut result = 1f64;
        let mut b = base;
        while n >= 1.0 {
            if n % 2.0 == 1.0 {
                result *= b;
            }
            b *= b;
            n = trunc(n / 2.0);
        }
        return if negative { 1.0 / result } else { result };
    }
    if exp_ == 0.5 && base >= 0.0 {
        return sqrt(base);
    }
    if base < 0.0 {
        return f64::NAN;
    }
    if base == 0.0 {
        return if exp_ > 0.0 { 0.0 } else { f64::INFINITY };
    }
    if base.is_infinite() {
        return if exp_ > 0.0 { f64::INFINITY } else { 0.0 };
    }
    exp(exp_ * ln(base))
}

pub fn hypot2(a: f64, b: f64) -> f64 {
    sqrt(a * a + b * b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64) -> bool {
        if a == b {
            return true;
        }
        let scale = a.abs().max(b.abs()).max(1e-300);
        (a - b).abs() / scale < 1e-14
    }

    #[test]
    fn rounding() {
        assert_eq!(floor(2.7), 2.0);
        assert_eq!(floor(-2.1), -3.0);
        assert_eq!(ceil(2.1), 3.0);
        assert_eq!(ceil(-2.7), -2.0);
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(-2.5), -2.0);
        assert_eq!(round(2.4), 2.0);
        assert_eq!(floor(1e300), 1e300);
        assert!(round(-0.2).is_sign_negative());
    }

    #[test]
    fn roots_and_powers() {
        assert_eq!(sqrt(16.0), 4.0);
        assert_eq!(sqrt(2.0), core::f64::consts::SQRT_2);
        // A subnormal input is itself only accurate to a few digits.
        assert!((sqrt(1e-320) / 1e-160 - 1.0).abs() < 1e-4);
        assert!(sqrt(-1.0).is_nan());
        assert!(near(cbrt(27.0), 3.0));
        assert!(near(cbrt(-8.0), -2.0));
        assert_eq!(pow(2.0, 10.0), 1024.0);
        assert!(near(pow(2.0, 0.5), core::f64::consts::SQRT_2));
        assert!(near(pow(10.0, -2.0), 0.01));
        assert!(pow(-8.0, 0.5).is_nan());
    }

    #[test]
    fn exp_and_logs() {
        assert!(near(exp(1.0), core::f64::consts::E));
        assert!(near(exp(-10.0), 4.539992976248485e-5));
        assert_eq!(exp(0.0), 1.0);
        assert_eq!(exp(1000.0), f64::INFINITY);
        assert_eq!(exp(-1000.0), 0.0);
        assert!(near(ln(core::f64::consts::E), 1.0));
        assert!(near(ln(10.0), core::f64::consts::LN_10));
        assert!(near(ln(1e-300), -690.7755278982137));
        assert_eq!(ln(0.0), f64::NEG_INFINITY);
        assert_eq!(log2(8.0), 3.0);
        assert_eq!(log10(1000.0), 3.0);
        assert!(near(log2(10.0), core::f64::consts::LOG2_10));
    }

    #[test]
    fn trigonometry() {
        assert!(near(sin(1.0), 0.8414709848078965));
        assert!(near(cos(1.0), 0.5403023058681398));
        assert!(near(sin(100.0), -0.5063656411097588));
        assert!(near(tan(0.5), 0.5463024898437905));
        assert!(near(atan(1.0), PI / 4.0));
        assert!(near(atan(10.0), 1.4711276743037347));
        assert!(near(atan2(1.0, -1.0), 3.0 * PI / 4.0));
        assert!(near(asin(0.5), core::f64::consts::FRAC_PI_6));
        assert!(near(acos(0.5), core::f64::consts::FRAC_PI_3));
        assert!(sin(f64::INFINITY).is_nan());
        assert_eq!(sin(0.0), 0.0);
        assert!(near(sin(PI), 0.0) || sin(PI).abs() < 1e-15);
    }
}
