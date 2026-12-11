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
