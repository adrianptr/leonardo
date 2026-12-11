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
