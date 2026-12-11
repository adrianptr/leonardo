//! `Math`, `Number`, `Boolean` and the global number functions.

use super::*;
use crate::math;

pub(super) fn install(vm: &mut Vm) {
    let global = vm.realm.global;

    let math_obj = vm.heap.alloc_object(Some(vm.realm.object_prototype));
    vm.define_value(global, "Math", Value::object(math_obj));
    for (name, value) in [
        ("PI", core::f64::consts::PI),
        ("E", core::f64::consts::E),
        ("LN2", core::f64::consts::LN_2),
        ("LN10", core::f64::consts::LN_10),
        ("LOG2E", core::f64::consts::LOG2_E),
        ("LOG10E", core::f64::consts::LOG10_E),
        ("SQRT2", core::f64::consts::SQRT_2),
        ("SQRT1_2", core::f64::consts::FRAC_1_SQRT_2),
    ] {
        vm.define_value(math_obj, name, Value::number(value));
    }
    let functions: [(&'static str, NativeFn); 31] = [
        ("abs", |vm, _, a| unary(vm, a, f64::abs)),
        ("floor", |vm, _, a| unary(vm, a, math::floor)),
        ("ceil", |vm, _, a| unary(vm, a, math::ceil)),
        ("round", |vm, _, a| unary(vm, a, math::round)),
        ("trunc", |vm, _, a| unary(vm, a, number::trunc)),
        ("sign", |vm, _, a| {
            unary(vm, a, |x| {
                if x.is_nan() || x == 0.0 {
                    x
                } else if x > 0.0 {
                    1.0
                } else {
                    -1.0
                }
            })
        }),
        ("sqrt", |vm, _, a| unary(vm, a, math::sqrt)),
        ("cbrt", |vm, _, a| unary(vm, a, math::cbrt)),
        ("exp", |vm, _, a| unary(vm, a, math::exp)),
        ("log", |vm, _, a| unary(vm, a, math::ln)),
        ("log2", |vm, _, a| unary(vm, a, math::log2)),
        ("log10", |vm, _, a| unary(vm, a, math::log10)),
        ("sin", |vm, _, a| unary(vm, a, math::sin)),
        ("cos", |vm, _, a| unary(vm, a, math::cos)),
        ("tan", |vm, _, a| unary(vm, a, math::tan)),
        ("asin", |vm, _, a| unary(vm, a, math::asin)),
        ("acos", |vm, _, a| unary(vm, a, math::acos)),
        ("atan", |vm, _, a| unary(vm, a, math::atan)),
        ("sinh", |vm, _, a| unary(vm, a, math::sinh)),
        ("cosh", |vm, _, a| unary(vm, a, math::cosh)),
        ("tanh", |vm, _, a| unary(vm, a, math::tanh)),
        ("fround", |vm, _, a| unary(vm, a, |x| f64::from(x as f32))),
        ("atan2", |vm, _, a| {
            let (y, x) = (vm.to_number(arg(a, 0))?, vm.to_number(arg(a, 1))?);
            Ok(Value::number(math::atan2(y, x)))
        }),
        ("pow", |vm, _, a| {
            let (x, y) = (vm.to_number(arg(a, 0))?, vm.to_number(arg(a, 1))?);
            Ok(Value::number(math::pow(x, y)))
        }),
        ("min", |vm, _, a| extreme(vm, a, true)),
        ("max", |vm, _, a| extreme(vm, a, false)),
        ("hypot", math_hypot),
        ("random", math_random),
        ("imul", |vm, _, a| {
            let x = number::to_int32(vm.to_number(arg(a, 0))?);
            let y = number::to_int32(vm.to_number(arg(a, 1))?);
            Ok(Value::int(x.wrapping_mul(y)))
        }),
        ("clz32", |vm, _, a| {
            let x = number::to_uint32(vm.to_number(arg(a, 0))?);
            Ok(Value::int(x.leading_zeros() as i32))
        }),
        ("expm1", |vm, _, a| unary(vm, a, |x| math::exp(x) - 1.0)),
    ];
    for (name, func) in functions {
        vm.define_native(math_obj, name, func);
    }

    let number_ctor = vm.define_native(global, "Number", number_function);
    let np = vm.realm.number_prototype;
    vm.define_value(number_ctor, "prototype", Value::object(np));
    vm.define_value(np, "constructor", Value::object(number_ctor));
    for (name, value) in [
        ("MAX_SAFE_INTEGER", 9007199254740991.0),
        ("MIN_SAFE_INTEGER", -9007199254740991.0),
        ("EPSILON", f64::EPSILON),
        ("MAX_VALUE", f64::MAX),
        ("MIN_VALUE", 5e-324),
        ("POSITIVE_INFINITY", f64::INFINITY),
        ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ("NaN", f64::NAN),
    ] {
        vm.define_value(number_ctor, name, Value::number(value));
    }
    vm.define_native(number_ctor, "isInteger", |_, _, a| {
        Ok(Value::bool(is_integer(arg(a, 0))))
    });
    vm.define_native(number_ctor, "isSafeInteger", |_, _, a| {
        let v = arg(a, 0);
        Ok(Value::bool(
            is_integer(v) && v.as_number().is_some_and(|n| n.abs() <= 9007199254740991.0),
        ))
    });
    vm.define_native(number_ctor, "isFinite", |_, _, a| {
        Ok(Value::bool(
            arg(a, 0).as_number().is_some_and(f64::is_finite),
        ))
    });
    vm.define_native(number_ctor, "isNaN", |_, _, a| {
        Ok(Value::bool(arg(a, 0).as_number().is_some_and(f64::is_nan)))
    });
    let parse_float = vm.define_native(global, "parseFloat", parse_float);
    let parse_int = vm.define_native(global, "parseInt", parse_int);
    vm.define_value(number_ctor, "parseFloat", Value::object(parse_float));
    vm.define_value(number_ctor, "parseInt", Value::object(parse_int));
    vm.define_native(global, "isNaN", |vm, _, a| {
        Ok(Value::bool(vm.to_number(arg(a, 0))?.is_nan()))
    });
    vm.define_native(global, "isFinite", |vm, _, a| {
        Ok(Value::bool(vm.to_number(arg(a, 0))?.is_finite()))
    });
    vm.define_value(global, "NaN", Value::number(f64::NAN));
    vm.define_value(global, "Infinity", Value::number(f64::INFINITY));
    vm.define_value(global, "undefined", Value::UNDEFINED);

    vm.define_native(np, "toString", number_to_string);
    vm.define_native(np, "toFixed", number_to_fixed);
    vm.define_native(np, "toPrecision", number_to_precision);
    vm.define_native(np, "toExponential", number_to_exponential);
    vm.define_native(np, "valueOf", |vm, this, _| {
        this_number(vm, this).map(Value::number)
    });
    vm.define_native(np, "toLocaleString", number_to_string);

    let boolean_ctor = vm.define_native(global, "Boolean", |vm, this, a| {
        let b = Value::bool(vm.to_boolean(arg(a, 0)));
        let proto = vm.realm.boolean_prototype;
        Ok(vm.wrap_new(this, b, proto).unwrap_or(b))
    });
    let bp = vm.realm.boolean_prototype;
    vm.define_value(boolean_ctor, "prototype", Value::object(bp));
    vm.define_value(bp, "constructor", Value::object(boolean_ctor));
    vm.define_native(bp, "toString", |vm, this, _| {
        let b = vm
            .unwrap_primitive(this)
            .as_bool()
            .ok_or(RuntimeError::Type("receiver is not a boolean"))?;
        Ok(vm.heap.alloc_string(if b { "true" } else { "false" }))
    });
    vm.define_native(bp, "valueOf", |vm, this, _| {
        vm.unwrap_primitive(this)
            .as_bool()
            .map(Value::bool)
            .ok_or(RuntimeError::Type("receiver is not a boolean"))
    });
}

fn is_integer(v: Value) -> bool {
    v.as_number()
        .is_some_and(|n| n.is_finite() && number::trunc(n) == n)
}

fn unary(vm: &mut Vm, args: &[Value], f: fn(f64) -> f64) -> RResult<Value> {
    let x = vm.to_number(arg(args, 0))?;
    Ok(Value::number(f(x)))
}

fn extreme(vm: &mut Vm, args: &[Value], min: bool) -> RResult<Value> {
    let mut best = if min {
        f64::INFINITY
    } else {
        f64::NEG_INFINITY
    };
    let mut nan = false;
    for a in args {
        let x = vm.to_number(*a)?;
        if x.is_nan() {
            nan = true;
        } else if (min && (x < best || (x == 0.0 && best == 0.0 && x.is_sign_negative())))
            || (!min && (x > best || (x == 0.0 && best == 0.0 && best.is_sign_negative())))
        {
            best = x;
        }
    }
    Ok(Value::number(if nan { f64::NAN } else { best }))
}

fn math_hypot(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let mut sum = 0.0;
    for a in args {
        let x = vm.to_number(*a)?;
        if x.is_infinite() {
            return Ok(Value::number(f64::INFINITY));
        }
        sum += x * x;
    }
    Ok(Value::number(math::sqrt(sum)))
}

fn math_random(vm: &mut Vm, _this: Value, _args: &[Value]) -> RResult<Value> {
    // xorshift64*, good enough for scripts and not for cryptography.
    let mut x = vm.rng;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    vm.rng = x;
    let bits = x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11;
    Ok(Value::number(bits as f64 / 9007199254740992.0))
}

fn number_function(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let n = match args.first() {
        None => Value::int(0),
        Some(v) => {
            let p = vm.primitive_with(*v, Hint::Number)?;
            match p.as_bigint() {
                Some(h) => Value::number(vm.heap.bigint(h).to_f64()),
                None => Value::number(vm.to_number(p)?),
            }
        }
    };
    let proto = vm.realm.number_prototype;
    Ok(vm.wrap_new(this, n, proto).unwrap_or(n))
}

fn this_number(vm: &mut Vm, this: Value) -> RResult<f64> {
    vm.unwrap_primitive(this)
        .as_number()
        .ok_or(RuntimeError::Type("receiver is not a number"))
}

fn text_arg(vm: &mut Vm, v: Value) -> RResult<String> {
    let units = vm.string_of(v)?;
    Ok(String::from_utf16_lossy(&units))
}

fn parse_float(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let text = text_arg(vm, arg(args, 0))?;
    let t = text.trim_start();
    let bytes = t.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    if t[i..].starts_with("Infinity") {
        let negative = bytes.first() == Some(&b'-');
        return Ok(Value::number(if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        }));
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i == digits_start || (i == digits_start + 1 && bytes[digits_start] == b'.') {
        return Ok(Value::number(f64::NAN));
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        }
    }
    Ok(Value::number(number::parse(&t[..i])))
}

fn parse_int(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let text = text_arg(vm, arg(args, 0))?;
    let mut radix = number::to_int32(vm.to_number(arg(args, 1))?);
    let t = text.trim_start();
    let (negative, mut t) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    if radix == 0 {
        radix = 10;
        if t.starts_with("0x") || t.starts_with("0X") {
            radix = 16;
            t = &t[2..];
        }
    } else if radix == 16 {
        if let Some(rest) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            t = rest;
        }
    }
    if !(2..=36).contains(&radix) {
        return Ok(Value::number(f64::NAN));
    }
    let mut value = 0.0f64;
    let mut any = false;
    for c in t.chars() {
        match c.to_digit(radix as u32) {
            Some(d) => {
                value = value * f64::from(radix) + f64::from(d);
                any = true;
            }
            None => break,
        }
    }
    if !any {
        return Ok(Value::number(f64::NAN));
    }
    Ok(Value::number(if negative { -value } else { value }))
}

fn number_to_string(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let n = this_number(vm, this)?;
    let radix = match args.first().copied().filter(|r| !r.is_undefined()) {
        None => 10,
        Some(r) => {
            let r = vm.to_number(r)?;
            if !(2.0..=36.0).contains(&r) {
                return Err(RuntimeError::Range("radix must be between 2 and 36"));
            }
            r as u32
        }
    };
    let text = if radix == 10 {
        number::to_string(n)
    } else {
        radix_string(n, radix)
    };
    Ok(vm.heap.alloc_string(&text))
}

fn radix_string(n: f64, radix: u32) -> String {
    if !n.is_finite() {
        return number::to_string(n);
    }
    let digit = |d: u32| char::from_digit(d, radix).unwrap_or('0');
    let negative = n < 0.0;
    let n = n.abs();
    let mut int = number::trunc(n);
    let mut frac = n - int;
    let mut digits = Vec::new();
    if int == 0.0 {
        digits.push('0');
    }
    while int >= 1.0 {
        let d = (int % f64::from(radix)) as u32;
        digits.push(digit(d));
        int = number::trunc(int / f64::from(radix));
    }
    digits.reverse();
    let mut out: String = digits.into_iter().collect();
    if frac > 0.0 {
        out.push('.');
        // Enough digits to tell neighbouring doubles apart.
        for _ in 0..52 {
            frac *= f64::from(radix);
            let d = number::trunc(frac);
            out.push(digit(d as u32));
            frac -= d;
            if frac == 0.0 {
                break;
            }
        }
    }
    if negative {
        out.insert(0, '-');
    }
    out
}

/// The exact decimal expansion of a finite double, as digits and a point position.
fn exact_decimal(x: f64) -> String {
    alloc::format!("{:.1100}", x.abs())
}

fn number_to_fixed(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let x = this_number(vm, this)?;
    let d = vm.to_number(arg(args, 0))?;
    let d = if d.is_nan() { 0.0 } else { number::trunc(d) };
    if !(0.0..=100.0).contains(&d) {
        return Err(RuntimeError::Range("digits must be between 0 and 100"));
    }
    let d = d as usize;
    if !x.is_finite() || x.abs() >= 1e21 {
        let s = number::to_string(x);
        return Ok(vm.heap.alloc_string(&s));
    }
    let exact = exact_decimal(x);
    let (int_part, frac_part) = exact.split_once('.').unwrap_or((&exact, ""));
    let mut digits: Vec<u8> = int_part.bytes().chain(frac_part.bytes().take(d)).collect();
    // Round half up on the exact expansion.
    let next = frac_part.as_bytes().get(d).copied().unwrap_or(b'0');
    if next >= b'5' {
        let mut i = digits.len();
        loop {
            if i == 0 {
                digits.insert(0, b'1');
                break;
            }
            i -= 1;
            if digits[i] == b'9' {
                digits[i] = b'0';
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    let split = digits.len() - d;
    let mut out = String::new();
    let zero = digits.iter().all(|c| *c == b'0');
    if x < 0.0 && !zero {
        out.push('-');
    }
    out.push_str(core::str::from_utf8(&digits[..split]).unwrap_or("0"));
    if d > 0 {
        out.push('.');
        out.push_str(core::str::from_utf8(&digits[split..]).unwrap_or(""));
    }
    Ok(vm.heap.alloc_string(&out))
}

fn number_to_exponential(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let x = this_number(vm, this)?;
    if !x.is_finite() {
        let s = number::to_string(x);
        return Ok(vm.heap.alloc_string(&s));
    }
    let text = match args.first().copied().filter(|d| !d.is_undefined()) {
        Some(d) => {
            let d = vm.to_number(d)?;
            if !(0.0..=100.0).contains(&d) {
                return Err(RuntimeError::Range("digits must be between 0 and 100"));
            }
            alloc::format!("{:.*e}", d as usize, x)
        }
        None => alloc::format!("{x:e}"),
    };
    Ok(vm.heap.alloc_string(&js_exponent(&text)))
}

fn number_to_precision(vm: &mut Vm, this: Value, args: &[Value]) -> RResult<Value> {
    let x = this_number(vm, this)?;
    let Some(p) = args.first().copied().filter(|p| !p.is_undefined()) else {
        let s = number::to_string(x);
        return Ok(vm.heap.alloc_string(&s));
    };
    let p = vm.to_number(p)?;
    if !x.is_finite() {
        let s = number::to_string(x);
        return Ok(vm.heap.alloc_string(&s));
    }
    if !(1.0..=100.0).contains(&p) {
        return Err(RuntimeError::Range("precision must be between 1 and 100"));
    }
    let p = p as usize;
    let sci = alloc::format!("{:.*e}", p - 1, x);
    let exp: i32 = sci
        .split_once('e')
        .and_then(|(_, e)| e.parse().ok())
        .unwrap_or(0);
    let text = if exp < -6 || exp >= p as i32 {
        js_exponent(&sci)
    } else {
        let decimals = (p as i32 - 1 - exp).max(0) as usize;
        alloc::format!("{:.*}", decimals, x)
    };
    Ok(vm.heap.alloc_string(&text))
}

/// Turns Rust's `1.5e2` into the `1.5e+2` that scripts expect.
fn js_exponent(text: &str) -> String {
    match text.split_once('e') {
        Some((m, e)) if !e.starts_with('-') => alloc::format!("{m}e+{e}"),
        _ => text.into(),
    }
}
