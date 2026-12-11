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
    assert_eq!(pow(2.0, 0.5), Some(core::f64::consts::SQRT_2));
    assert!(pow(1.0, f64::INFINITY).unwrap().is_nan());
}
