use std::cmp::Ordering;

use feather_bigint::{BigInt, BigIntError, MAX_BITS};

#[test]
fn construction_and_basic_invariants() {
    assert!(BigInt::zero().is_zero());
    assert!(!BigInt::zero().is_negative());
    assert!(!BigInt::zero().is_positive());
    assert_eq!(BigInt::zero().bit_len(), 0);
    assert_eq!(BigInt::zero().neg(), BigInt::zero());

    assert_eq!(BigInt::from(0i64), BigInt::zero());
    assert_eq!(BigInt::from(0u64), BigInt::zero());
    assert_eq!(BigInt::from(i64::MIN).to_decimal_string(), "-9223372036854775808");
    assert_eq!(BigInt::from(i64::MAX).to_decimal_string(), "9223372036854775807");
    assert_eq!(BigInt::from(u64::MAX).to_decimal_string(), "18446744073709551615");
    assert_eq!(BigInt::from(i128::MIN).to_decimal_string(), "-170141183460469231731687303715884105728");
    assert_eq!(BigInt::from(u128::MAX).to_decimal_string(), "340282366920938463463374607431768211455");
}

#[test]
fn string_to_bigint_spec_rules() {
    assert_eq!(BigInt::parse_str("").unwrap(), BigInt::zero());
    assert_eq!(BigInt::parse_str("   \t\n\r\u{00A0}\u{FEFF}\u{2028}\u{2029}\u{3000} ").unwrap(), BigInt::zero());
    assert_eq!(BigInt::parse_str("+0").unwrap(), BigInt::zero());
    assert_eq!(BigInt::parse_str("-0").unwrap(), BigInt::zero());
    assert_eq!(BigInt::parse_str("010").unwrap(), BigInt::from(10));
    assert_eq!(BigInt::parse_str(" 0x1aF ").unwrap(), BigInt::from(0x1af));
    assert_eq!(BigInt::parse_str("0X10").unwrap(), BigInt::from(16));
    assert_eq!(BigInt::parse_str("0o77").unwrap(), BigInt::from(63));
    assert_eq!(BigInt::parse_str("0O10").unwrap(), BigInt::from(8));
    assert_eq!(BigInt::parse_str("0b10110").unwrap(), BigInt::from(22));
    assert_eq!(BigInt::parse_str("0B11").unwrap(), BigInt::from(3));

    // Rejections per ECMA-262 7.1.13
    for bad in [
        "+", "-", "+0x10", "-0x10", "+0o7", "-0o7", "+0b1", "-0b1",
        "0x", "0o", "0b", "1_0", "1.0", "1e5", "1n", "0x1g", "0o8", "0b2",
        "1 2", "\u{180E}1", "NaN", "Infinity",
    ] {
        assert_eq!(
            BigInt::parse_str(bad),
            Err(BigIntError::InvalidSyntax),
            "expected InvalidSyntax for {bad:?}"
        );
    }

    // UTF-16 with lone surrogate fails
    let lone_surrogate: [u16; 2] = [0xD800, b'1' as u16];
    assert_eq!(BigInt::parse_utf16(&lone_surrogate), Err(BigIntError::InvalidSyntax));
    let valid_u16: Vec<u16> = "\u{FEFF}-42\u{2028}".encode_utf16().collect();
    assert_eq!(BigInt::parse_utf16(&valid_u16).unwrap(), BigInt::from(-42));
}

#[test]
fn from_radix_digits_rules() {
    assert_eq!(BigInt::from_radix_digits("0", 2).unwrap(), BigInt::zero());
    assert_eq!(BigInt::from_radix_digits("zz", 36).unwrap(), BigInt::from(35 * 36 + 35));
    assert_eq!(BigInt::from_radix_digits("FF", 16).unwrap(), BigInt::from(255));
    assert_eq!(BigInt::from_radix_digits("", 10), Err(BigIntError::InvalidSyntax));
    assert_eq!(BigInt::from_radix_digits("-5", 10), Err(BigIntError::InvalidSyntax));
    assert_eq!(BigInt::from_radix_digits(" 5", 10), Err(BigIntError::InvalidSyntax));
    assert_eq!(BigInt::from_radix_digits("10", 1), Err(BigIntError::InvalidRadix));
    assert_eq!(BigInt::from_radix_digits("10", 37), Err(BigIntError::InvalidRadix));
}

#[test]
fn number_to_bigint_and_to_f64_rounding() {
    // NumberToBigInt
    assert_eq!(BigInt::from_f64(0.0).unwrap(), BigInt::zero());
    assert_eq!(BigInt::from_f64(-0.0).unwrap(), BigInt::zero());
    assert_eq!(BigInt::from_f64(42.0).unwrap(), BigInt::from(42));
    assert_eq!(BigInt::from_f64(-9007199254740991.0).unwrap(), BigInt::from(-9007199254740991i64));
    assert_eq!(BigInt::from_f64(f64::NAN), Err(BigIntError::NotAnInteger));
    assert_eq!(BigInt::from_f64(f64::INFINITY), Err(BigIntError::NotAnInteger));
    assert_eq!(BigInt::from_f64(f64::NEG_INFINITY), Err(BigIntError::NotAnInteger));
    assert_eq!(BigInt::from_f64(0.5), Err(BigIntError::NotAnInteger));
    assert_eq!(BigInt::from_f64(-1.25), Err(BigIntError::NotAnInteger));
    assert_eq!(BigInt::from_f64(f64::MIN_POSITIVE), Err(BigIntError::NotAnInteger));

    // f64::MAX round-trip
    let max_bi = BigInt::from_f64(f64::MAX).unwrap();
    assert_eq!(max_bi.to_f64(), f64::MAX);
    assert_eq!(max_bi.neg().to_f64(), -f64::MAX);

    // Ties-to-even at 2^53:
    // 2^53 = 9007199254740992 (even LSB)
    // 2^53 + 1 -> halfway between 2^53 and 2^53 + 2 -> ties to even -> 2^53
    // 2^53 + 2 -> exact (odd LSB of significand!)
    // 2^53 + 3 -> halfway between 2^53 + 2 and 2^53 + 4 -> ties to even -> 2^53 + 4
    let two53 = BigInt::from(1u64 << 53);
    assert_eq!(two53.to_f64(), 9007199254740992.0);
    assert_eq!(two53.add(&BigInt::from(1)).unwrap().to_f64(), 9007199254740992.0);
    assert_eq!(two53.add(&BigInt::from(2)).unwrap().to_f64(), 9007199254740994.0);
    assert_eq!(two53.add(&BigInt::from(3)).unwrap().to_f64(), 9007199254740996.0);
    assert_eq!(two53.add(&BigInt::from(1)).unwrap().neg().to_f64(), -9007199254740992.0);
    assert_eq!(two53.add(&BigInt::from(3)).unwrap().neg().to_f64(), -9007199254740996.0);

    // Exact overflow boundary at 2^1024 - 2^970:
    // max finite f64 = 2^1024 - 2^971 (odd significand LSB).
    // Halfway to 2^1024 is 2^1024 - 2^970 -> ties to even -> Infinity!
    // One less (2^1024 - 2^970 - 1) -> f64::MAX!
    let two1024 = BigInt::one().shl(&BigInt::from(1024)).unwrap();
    let two970 = BigInt::one().shl(&BigInt::from(970)).unwrap();
    let thresh = two1024.sub(&two970).unwrap();
    assert_eq!(thresh.sub(&BigInt::one()).unwrap().to_f64(), f64::MAX);
    assert_eq!(thresh.to_f64(), f64::INFINITY);
    assert_eq!(thresh.sub(&BigInt::one()).unwrap().neg().to_f64(), -f64::MAX);
    assert_eq!(thresh.neg().to_f64(), f64::NEG_INFINITY);

    // Zero produces +0.0 (positive sign bit)
    assert!(BigInt::zero().to_f64().is_sign_positive());
}

#[test]
fn cmp_and_eq_f64_exact() {
    assert_eq!(BigInt::zero().cmp_f64(f64::NAN), None);
    assert!(!BigInt::zero().eq_f64(f64::NAN));
    assert_eq!(BigInt::zero().cmp_f64(-0.0), Some(Ordering::Equal));
    assert!(BigInt::zero().eq_f64(-0.0));
    assert_eq!(BigInt::from(1).cmp_f64(f64::INFINITY), Some(Ordering::Less));
    assert_eq!(BigInt::from(-1).cmp_f64(f64::NEG_INFINITY), Some(Ordering::Greater));
    assert_eq!(BigInt::from(1).cmp_f64(0.5), Some(Ordering::Greater));
    assert_eq!(BigInt::from(-1).cmp_f64(-0.5), Some(Ordering::Less));
    assert_eq!(BigInt::from(1).cmp_f64(1.5), Some(Ordering::Less));
    assert_eq!(BigInt::from(-1).cmp_f64(-1.5), Some(Ordering::Greater));

    // Beyond 2^53
    let two53 = BigInt::from(1u64 << 53);
    let two53_p1 = two53.add(&BigInt::one()).unwrap();
    assert!(two53.eq_f64(9007199254740992.0));
    assert!(!two53_p1.eq_f64(9007199254740992.0));
    assert_eq!(two53_p1.cmp_f64(9007199254740992.0), Some(Ordering::Greater));

    // Beyond 2^64 (2^100)
    let two100 = BigInt::one().shl(&BigInt::from(100)).unwrap();
    let f100 = 2.0f64.powi(100);
    assert!(two100.eq_f64(f100));
    assert_eq!(two100.add(&BigInt::one()).unwrap().cmp_f64(f100), Some(Ordering::Greater));
    assert_eq!(two100.sub(&BigInt::one()).unwrap().cmp_f64(f100), Some(Ordering::Less));
    assert_eq!(two100.neg().sub(&BigInt::one()).unwrap().cmp_f64(-f100), Some(Ordering::Less));
}

#[test]
fn knuth_d_add_back_trigger() {
    // Classic Knuth Algorithm D Step D6 add-back trigger (base B = 2^64):
    // v = (B/2) * B^2 + 0 * B + (B - 1)   (already normalized, vn1 = B/2, vn2 = 0)
    // (B - 1) * v = (B/2 - 1)*B^3 + (B/2 + 1)*B^2 - 2*B + 1
    // Pick u = (B/2 - 1)*B^3 + (B/2)*B^2 + (B - 2)*B = (B - 1)*v - 1.
    // D3 computes qhat = B - 1, rhat = 0; qhat * vn2 = 0 <= u_lo, so qhat stays B - 1.
    // D4 computes u - qhat * v = -1 < 0 => UNDERFLOW => D6 add-back decrements qhat to B - 2!
    let b = BigInt::one().shl(&BigInt::from(64)).unwrap();
    let half_b = BigInt::one().shl(&BigInt::from(63)).unwrap();
    let b_m1 = b.sub(&BigInt::one()).unwrap();
    let b_m2 = b.sub(&BigInt::from(2)).unwrap();

    // v = half_b * B^2 + (B - 1)
    let v = half_b
        .shl(&BigInt::from(128))
        .unwrap()
        .add(&b_m1)
        .unwrap();
    // u = (half_b - 1) * B^3 + half_b * B^2 + (B - 2) * B = (B - 1) * v - 1
    let u = half_b
        .sub(&BigInt::one())
        .unwrap()
        .shl(&BigInt::from(192))
        .unwrap()
        .add(&half_b.shl(&BigInt::from(128)).unwrap())
        .unwrap()
        .add(&b_m2.shl(&BigInt::from(64)).unwrap())
        .unwrap();

    let (q, r) = u.div_rem(&v).unwrap();
    // Verify u == q * v + r and 0 <= r < v
    assert_eq!(q.mul(&v).unwrap().add(&r).unwrap(), u);
    assert!(!r.is_negative());
    assert!(r < v);
    assert_eq!(q, b_m2);
    assert_eq!(r, v.sub(&BigInt::one()).unwrap());
}

#[test]
fn karatsuba_and_large_radix_roundtrip() {
    // Test around and well past KARATSUBA_THRESHOLD (32 limbs = 2048 bits)
    for bits in [64, 128, 1024, 2048, 2112, 4096, 8192, 10_000] {
        let a = BigInt::one()
            .shl(&BigInt::from(bits))
            .unwrap()
            .div(&BigInt::from(3))
            .unwrap();
        let b = BigInt::one()
            .shl(&BigInt::from(bits - 17))
            .unwrap()
            .div(&BigInt::from(7))
            .unwrap();
        let prod = a.mul(&b).unwrap();
        let (q, r) = prod.div_rem(&b).unwrap();
        assert_eq!(q, a, "mul/div roundtrip failed at {bits} bits");
        assert!(r.is_zero(), "non-zero remainder at {bits} bits");

        // Squaring consistency: a * a == sqr
        let a_copy = a.clone();
        assert_eq!(a.mul(&a).unwrap(), a.mul(&a_copy).unwrap());
    }

    // Large decimal & arbitrary-radix roundtrip (past TO_STR_DNC_THRESHOLD & FROM_STR_DNC_THRESHOLD)
    let huge = BigInt::one()
        .shl(&BigInt::from(20_000))
        .unwrap()
        .div(&BigInt::from(17))
        .unwrap();
    for radix in [2, 3, 7, 8, 10, 16, 17, 32, 36] {
        let s = huge.to_string_radix(radix).unwrap();
        let parsed = BigInt::from_radix_digits(&s, radix).unwrap();
        assert_eq!(parsed, huge, "roundtrip failed for radix {radix}");
    }
    let dec = huge.to_decimal_string();
    assert_eq!(BigInt::parse_str(&dec).unwrap(), huge);
    assert_eq!(BigInt::parse_str(&format!("-{dec}")).unwrap(), huge.neg());
}

#[test]
fn as_int_n_as_uint_n_and_wrapping() {
    assert_eq!(BigInt::from(-1).as_uint_n(0).unwrap(), BigInt::zero());
    assert_eq!(BigInt::from(-1).as_int_n(0).unwrap(), BigInt::zero());
    assert_eq!(BigInt::from(-1).as_uint_n(8).unwrap(), BigInt::from(255));
    assert_eq!(BigInt::from(-1).as_int_n(8).unwrap(), BigInt::from(-1));
    assert_eq!(BigInt::from(128).as_int_n(8).unwrap(), BigInt::from(-128));
    assert_eq!(BigInt::from(-128).as_int_n(8).unwrap(), BigInt::from(-128));
    assert_eq!(BigInt::from(-129).as_int_n(8).unwrap(), BigInt::from(127));
    assert_eq!(BigInt::from(-256).as_uint_n(8).unwrap(), BigInt::zero());

    assert_eq!(BigInt::from(-1).to_u64(), u64::MAX);
    assert_eq!(BigInt::from(-1).to_i64(), -1);
    assert_eq!(BigInt::from(u64::MAX).to_i64(), -1);
    let two64 = BigInt::one().shl(&BigInt::from(64)).unwrap();
    assert_eq!(two64.to_u64(), 0);
    assert_eq!(two64.neg().to_u64(), 0);
    assert_eq!(two64.add(&BigInt::from(5)).unwrap().to_u64(), 5);
    assert_eq!(two64.add(&BigInt::from(5)).unwrap().neg().to_i64(), -5);

    // Huge bits argument does not allocate when unchanged
    let huge_bits = (1u64 << 53) - 1;
    assert_eq!(BigInt::from(5).as_uint_n(huge_bits).unwrap(), BigInt::from(5));
    assert_eq!(BigInt::from(-5).as_int_n(huge_bits).unwrap(), BigInt::from(-5));
    assert_eq!(BigInt::from(-1).as_uint_n(huge_bits), Err(BigIntError::MaximumSizeExceeded));

    // Exact MAX_BITS constant matches V8 (2^30)
    assert_eq!(MAX_BITS, 1 << 30);
}
