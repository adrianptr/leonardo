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
