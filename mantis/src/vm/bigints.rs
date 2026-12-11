//! The BigInt type: operators on BigInt values and the `BigInt` function.

use super::*;
use crate::bigint::BigInt;
use core::cmp::Ordering;

pub(super) fn install(vm: &mut Vm) {
    let global = vm.realm.global;
    let proto = vm.realm.bigint_prototype;
    let ctor = vm.define_native(global, "BigInt", bigint_function);
    vm.define_value(ctor, "prototype", Value::object(proto));
    vm.define_value(proto, "constructor", Value::object(ctor));
    vm.define_native(ctor, "asIntN", |vm, _, a| as_n(vm, a, true));
    vm.define_native(ctor, "asUintN", |vm, _, a| as_n(vm, a, false));
    vm.define_native(proto, "toString", |vm, this, a| {
        let n = this_bigint(vm, this)?;
        let radix = match arg(a, 0) {
            v if v.is_undefined() => 10.0,
            v => vm.to_number(v)?,
        };
        if !(2.0..=36.0).contains(&radix) || number::trunc(radix) != radix {
            return Err(RuntimeError::Range("radix must be between 2 and 36"));
        }
        let text = n.to_string_radix(radix as u32);
        Ok(vm.heap.alloc_string(&text))
    });
    vm.define_native(proto, "toLocaleString", |vm, this, _| {
        let n = this_bigint(vm, this)?;
        let text = n.to_decimal();
        Ok(vm.heap.alloc_string(&text))
    });
    vm.define_native(proto, "valueOf", |vm, this, _| {
        this_bigint(vm, this)?;
        Ok(this)
    });
    let tag = vm.realm.well_known[1].heap_handle().expect("symbol");
    let name = vm.heap.alloc_string("BigInt");
    vm.heap.define(
        proto,
        PropertyKey::Symbol(tag),
        Property::Data {
            value: name,
            flags: CONFIGURABLE,
        },
    );
}

fn this_bigint(vm: &Vm, this: Value) -> RResult<BigInt> {
    this.as_bigint()
        .map(|h| vm.heap.bigint(h).clone())
        .ok_or(RuntimeError::Type("receiver is not a BigInt"))
}

fn bigint_function(vm: &mut Vm, _this: Value, args: &[Value]) -> RResult<Value> {
    let v = vm.primitive_with(arg(args, 0), Hint::Number)?;
    let n = vm.coerce_bigint(v)?;
    vm.maybe_collect();
    Ok(vm.heap.alloc_bigint(n))
}

fn as_n(vm: &mut Vm, args: &[Value], signed: bool) -> RResult<Value> {
    let bits = vm.to_number(arg(args, 0))?;
    if !(0.0..=9007199254740991.0).contains(&bits) {
        return Err(RuntimeError::Range("invalid number of bits"));
    }
    let n = vm.coerce_bigint(arg(args, 1))?;
    let bits = (bits as usize).min(crate::bigint::MAX_LIMBS * 32);
    let result = if signed {
        n.as_int_n(bits)
    } else {
        n.as_uint_n(bits)
    };
    vm.maybe_collect();
    Ok(vm.heap.alloc_bigint(result))
}

/// Makes a BigInt of a number, string or boolean the way `BigInt(x)` does.
impl Vm {
    pub(super) fn coerce_bigint(&mut self, v: Value) -> RResult<BigInt> {
        if let Some(h) = v.as_bigint() {
            return Ok(self.heap.bigint(h).clone());
        }
        match v.kind() {
            Some(Kind::Bool) => Ok(BigInt::from_i64(i64::from(v.as_bool() == Some(true)))),
            Some(Kind::String) => {
                let text = self.heap.string_lossy(v.as_string().unwrap());
                BigInt::parse_text(&text)
                    .ok_or(RuntimeError::Type("cannot convert the string to a BigInt"))
            }
            Some(Kind::Undefined | Kind::Null | Kind::Symbol) => {
                Err(RuntimeError::Type("cannot convert the value to a BigInt"))
            }
            Some(Kind::Object) => {
                let p = self.primitive_with(v, Hint::Number)?;
                self.coerce_bigint(p)
            }
            _ => {
                let n = v.as_number().unwrap_or(f64::NAN);
                BigInt::from_f64(n).ok_or(RuntimeError::Range(
                    "the number cannot be converted to a BigInt",
                ))
            }
        }
    }

    fn new_bigint(&mut self, n: BigInt) -> RResult<Value> {
        if n.limbs() > crate::bigint::MAX_LIMBS {
            return Err(RuntimeError::Range("BigInt is too large"));
        }
        self.maybe_collect();
        Ok(self.heap.alloc_bigint(n))
    }

    /// Operators when at least one side is a BigInt. `None` when neither is.
    pub(super) fn bigint_binary(
        &mut self,
        op: BinOp,
        x: Value,
        y: Value,
    ) -> RResult<Option<Value>> {
        use BinOp::*;
        let (a, b) = (x.as_bigint(), y.as_bigint());
        if a.is_none() && b.is_none() {
            return Ok(None);
        }
        match op {
            StrictEq | StrictNe | In | InstanceOf => return Ok(None),
            Eq | Ne => {
                let equal = self.bigint_loose_equals(x, y)?;
                return Ok(Some(Value::bool(equal == (op == Eq))));
            }
            Lt | Le | Gt | Ge => return self.bigint_compare(op, x, y).map(Some),
            _ => {}
        }
        let (Some(a), Some(b)) = (a, b) else {
            // A string next to a BigInt only works for `+`, where it is text.
            if op == Add && (x.as_string().is_some() || y.as_string().is_some()) {
                return Ok(None);
            }
            return Err(RuntimeError::Type("cannot mix BigInt and other types"));
        };
        let (p, q) = (self.heap.bigint(a).clone(), self.heap.bigint(b).clone());
        let result = match op {
            Add => p.add(&q),
            Sub => p.sub(&q),
            Mul => p.mul(&q),
            Div | Mod => {
                let (quotient, rest) = p
                    .divrem(&q)
                    .ok_or(RuntimeError::Range("division by zero"))?;
                if op == Div {
                    quotient
                } else {
                    rest
                }
            }
            Exp => {
                if q.is_negative() {
                    return Err(RuntimeError::Range("exponent must not be negative"));
                }
                let e = q.to_i64().and_then(|e| u32::try_from(e).ok());
                match e {
                    Some(e) => p.pow(e).ok_or(RuntimeError::Range("BigInt is too large"))?,
                    None if p.is_zero() || p == BigInt::from_i64(1) => p,
                    None => return Err(RuntimeError::Range("BigInt is too large")),
                }
            }
            BitAnd => p.bitwise(&q, |x, y| x & y),
            BitOr => p.bitwise(&q, |x, y| x | y),
            BitXor => p.bitwise(&q, |x, y| x ^ y),
            Shl | Shr => {
                let count = q.to_i64().unwrap_or(if q.is_negative() {
                    i64::MIN + 1
                } else {
                    i64::MAX
                });
                let count = if op == Shl { count } else { -count };
                p.shift(count)
                    .ok_or(RuntimeError::Range("BigInt is too large"))?
            }
            UShr => return Err(RuntimeError::Type("BigInts have no unsigned right shift")),
            _ => return Ok(None),
        };
        self.new_bigint(result).map(Some)
    }

    /// `==` when one side is a BigInt.
    fn bigint_loose_equals(&mut self, x: Value, y: Value) -> RResult<bool> {
        let (x, y) = (self.primitive_of(x)?, self.primitive_of(y)?);
        Ok(matches!(self.bigint_order(x, y)?, Some(Ordering::Equal)))
    }

    /// Orders a BigInt against a BigInt, a number or a string. `None` when unordered.
    fn bigint_order(&mut self, x: Value, y: Value) -> RResult<Option<Ordering>> {
        if let (Some(a), Some(b)) = (x.as_bigint(), y.as_bigint()) {
            return Ok(Some(self.heap.bigint(a).compare(self.heap.bigint(b))));
        }
        let (flip, big, other) = match (x.as_bigint(), y.as_bigint()) {
            (Some(a), None) => (false, a, y),
            (None, Some(b)) => (true, b, x),
            _ => return Ok(None),
        };
        let big = self.heap.bigint(big).clone();
        let order = if let Some(s) = other.as_string() {
            let text = self.heap.string_lossy(s);
            BigInt::parse_text(&text).map(|n| big.compare(&n))
        } else if other.kind() == Some(Kind::Undefined) {
            None
        } else {
            let n = self.to_number(other)?;
            big.compare_f64(n)
        };
        Ok(order.map(|o| if flip { o.reverse() } else { o }))
    }

    fn bigint_compare(&mut self, op: BinOp, x: Value, y: Value) -> RResult<Value> {
        let (a, b) = (self.primitive_of(x)?, self.primitive_of(y)?);
        let order = self.bigint_order(a, b)?;
        Ok(Value::bool(match (order, op) {
            (None, _) => false,
            (Some(o), BinOp::Lt) => o.is_lt(),
            (Some(o), BinOp::Le) => o.is_le(),
            (Some(o), BinOp::Gt) => o.is_gt(),
            (Some(o), _) => o.is_ge(),
        }))
    }

    /// Unary minus and bitwise not for a BigInt.
    pub(super) fn bigint_unary(&mut self, op: UnOp, v: Value) -> RResult<Option<Value>> {
        let Some(h) = v.as_bigint() else {
            return Ok(None);
        };
        let n = self.heap.bigint(h).clone();
        let result = match op {
            UnOp::Neg => n.neg(),
            UnOp::BitNot => n.not(),
            _ => return Ok(None),
        };
        self.new_bigint(result).map(Some)
    }

    /// `x + n` for the increment and decrement operators on a BigInt.
    pub(super) fn bigint_step(&mut self, v: Value, n: i16) -> RResult<Option<Value>> {
        let Some(h) = v.as_bigint() else {
            return Ok(None);
        };
        let result = self.heap.bigint(h).add(&BigInt::from_i64(i64::from(n)));
        self.new_bigint(result).map(Some)
    }
}
