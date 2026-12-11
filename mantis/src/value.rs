//! NaN boxed JavaScript values.
//!
//! A value is 64 bits. Every pattern that is not a quiet NaN with the tag
//! prefix is a plain `f64`. Tagged values keep a 3 bit kind and a 32 bit payload.
//! Heap references are handles (indices) rather than raw pointers, so the
//! value layer needs no `unsafe` code.

use core::fmt;

const TAG_PREFIX: u64 = 0xFFF8_0000_0000_0000;
const KIND_SHIFT: u64 = 32;
const KIND_MASK: u64 = 0x7;
const PAYLOAD_MASK: u64 = 0xFFFF_FFFF;
/// The canonical NaN used for numbers, never mistaken for a tagged value.
const CANONICAL_NAN: u64 = 0x7FF8_0000_0000_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Undefined = 0,
    Null = 1,
    Bool = 2,
    Int = 3,
    String = 4,
    Object = 5,
    Symbol = 6,
    BigInt = 7,
}

/// A handle to a heap cell, managed by the garbage collector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Handle(pub u32);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Value(u64);

impl Value {
    pub const UNDEFINED: Value = Value::tagged(Kind::Undefined, 0);
    pub const NULL: Value = Value::tagged(Kind::Null, 0);
    pub const TRUE: Value = Value::tagged(Kind::Bool, 1);
    pub const FALSE: Value = Value::tagged(Kind::Bool, 0);

    const fn tagged(kind: Kind, payload: u32) -> Value {
        Value(TAG_PREFIX | ((kind as u64) << KIND_SHIFT) | payload as u64)
    }

    /// The raw representation, identical for identical values.
    pub fn bits(self) -> u64 {
        self.0
    }

    pub fn number(n: f64) -> Value {
        if n.is_nan() {
            Value(CANONICAL_NAN)
        } else {
            Value(n.to_bits())
        }
    }

    pub fn int(n: i32) -> Value {
        Value::tagged(Kind::Int, n as u32)
    }

    pub fn bool(b: bool) -> Value {
        if b {
            Value::TRUE
        } else {
            Value::FALSE
        }
    }

    pub fn string(handle: Handle) -> Value {
        Value::tagged(Kind::String, handle.0)
    }

    pub fn object(handle: Handle) -> Value {
        Value::tagged(Kind::Object, handle.0)
    }

    pub fn symbol(handle: Handle) -> Value {
        Value::tagged(Kind::Symbol, handle.0)
    }

    pub fn bigint(handle: Handle) -> Value {
        Value::tagged(Kind::BigInt, handle.0)
    }

    pub fn as_bigint(self) -> Option<Handle> {
        (self.kind() == Some(Kind::BigInt)).then(|| Handle(self.payload()))
    }

    fn is_tagged(self) -> bool {
        self.0 & TAG_PREFIX == TAG_PREFIX
    }

    /// Returns the kind of a tagged value, or `None` for a plain number.
    pub fn kind(self) -> Option<Kind> {
        if !self.is_tagged() {
            return None;
        }
        Some(match (self.0 >> KIND_SHIFT) & KIND_MASK {
            0 => Kind::Undefined,
            1 => Kind::Null,
            2 => Kind::Bool,
            3 => Kind::Int,
            4 => Kind::String,
            5 => Kind::Object,
            6 => Kind::Symbol,
            _ => Kind::BigInt,
        })
    }

    fn payload(self) -> u32 {
        (self.0 & PAYLOAD_MASK) as u32
    }

    pub fn is_undefined(self) -> bool {
        self == Value::UNDEFINED
    }

    pub fn is_null(self) -> bool {
        self == Value::NULL
    }

    pub fn is_number(self) -> bool {
        !self.is_tagged() || self.kind() == Some(Kind::Int)
    }

    pub fn as_number(self) -> Option<f64> {
        match self.kind() {
            None => Some(f64::from_bits(self.0)),
            Some(Kind::Int) => Some(self.payload() as i32 as f64),
            _ => None,
        }
    }

    pub fn as_bool(self) -> Option<bool> {
        match self.kind() {
            Some(Kind::Bool) => Some(self.payload() != 0),
            _ => None,
        }
    }

    pub fn as_string(self) -> Option<Handle> {
        (self.kind() == Some(Kind::String)).then(|| Handle(self.payload()))
    }

    pub fn as_object(self) -> Option<Handle> {
        (self.kind() == Some(Kind::Object)).then(|| Handle(self.payload()))
    }

    /// Returns the heap handle of any value that lives on the heap.
    pub fn heap_handle(self) -> Option<Handle> {
        match self.kind() {
            Some(Kind::String | Kind::Object | Kind::Symbol | Kind::BigInt) => {
                Some(Handle(self.payload()))
            }
            _ => None,
        }
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind() {
            None => write!(f, "Number({})", f64::from_bits(self.0)),
            Some(Kind::Undefined) => write!(f, "Undefined"),
            Some(Kind::Null) => write!(f, "Null"),
            Some(Kind::Bool) => write!(f, "Bool({})", self.payload() != 0),
            Some(Kind::Int) => write!(f, "Int({})", self.payload() as i32),
            Some(Kind::String) => write!(f, "String(#{})", self.payload()),
            Some(Kind::Object) => write!(f, "Object(#{})", self.payload()),
            Some(Kind::Symbol) => write!(f, "Symbol(#{})", self.payload()),
            Some(Kind::BigInt) => write!(f, "BigInt(#{})", self.payload()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_is_eight_bytes() {
        assert_eq!(core::mem::size_of::<Value>(), 8);
    }

    #[test]
    fn numbers_round_trip() {
        for n in [
            0.0,
            -0.0,
            1.5,
            -2.25,
            1e308,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MIN_POSITIVE,
        ] {
            let v = Value::number(n);
            assert_eq!(v.kind(), None);
            assert_eq!(v.as_number().unwrap().to_bits(), n.to_bits());
        }
    }

    #[test]
    fn nan_is_never_tagged() {
        for bits in [
            0x7FF8_0000_0000_0000u64,
            0xFFF8_0000_0000_0001,
            0xFFFF_FFFF_FFFF_FFFF,
        ] {
            let v = Value::number(f64::from_bits(bits));
            assert_eq!(v.kind(), None);
            assert!(v.as_number().unwrap().is_nan());
        }
    }

    #[test]
    fn tagged_values() {
        assert!(Value::UNDEFINED.is_undefined());
        assert!(Value::NULL.is_null());
        assert_eq!(Value::bool(true).as_bool(), Some(true));
        assert_eq!(Value::bool(false).as_bool(), Some(false));
        assert_eq!(Value::int(-7).as_number(), Some(-7.0));
        assert_eq!(Value::int(i32::MIN).as_number(), Some(i32::MIN as f64));
        assert_eq!(Value::string(Handle(9)).as_string(), Some(Handle(9)));
        assert_eq!(
            Value::object(Handle(u32::MAX)).as_object(),
            Some(Handle(u32::MAX))
        );
        assert_eq!(Value::object(Handle(1)).as_string(), None);
        assert_eq!(Value::symbol(Handle(3)).heap_handle(), Some(Handle(3)));
        assert_eq!(Value::int(1).heap_handle(), None);
        assert!(!Value::NULL.is_number());
    }
}
