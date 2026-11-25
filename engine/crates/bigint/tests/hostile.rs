//! Hostile-input tests for `feather-bigint`:
//! verifies that size-limit violations and pathological tiny inputs return errors
//! (or O(1) results) immediately without unbounded memory allocation, panics, or hangs.

use std::time::{Duration, Instant};

use feather_bigint::{BigInt, BigIntError, MAX_BITS};

#[test]
fn hostile_size_limit_and_time_bounds() {
    let start = Instant::now();

    // 1. 2n ** (2n ** 40n): explicitly named in the specification brief.
    let exp_2_40 = BigInt::from(2).pow(&BigInt::from(40)).unwrap();
    assert_eq!(
        BigInt::from(2).pow(&exp_2_40),
        Err(BigIntError::MaximumSizeExceeded)
    );

    // 2. Other astronomical exponents on bases >= 2.
    let huge_exp = BigInt::one().shl(&BigInt::from(1000)).unwrap();
    assert_eq!(
        BigInt::from(2).pow(&huge_exp),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        BigInt::from(-3).pow(&huge_exp),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        BigInt::from(3).pow(&BigInt::from(700_000_000u64)),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        BigInt::from(10).pow(&BigInt::from(400_000_000u64)),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        BigInt::from(2).pow(&BigInt::from(MAX_BITS as u64)),
        Err(BigIntError::MaximumSizeExceeded)
    );

    // 3. Astronomical exponents on 0, 1, -1 MUST succeed in O(1)!
    assert_eq!(BigInt::zero().pow(&huge_exp).unwrap(), BigInt::zero());
    assert_eq!(BigInt::one().pow(&huge_exp).unwrap(), BigInt::one());
    assert_eq!(BigInt::from(-1).pow(&huge_exp).unwrap(), BigInt::one());
    assert_eq!(
        BigInt::from(-1)
            .pow(&huge_exp.add(&BigInt::one()).unwrap())
            .unwrap(),
        BigInt::from(-1)
    );

    // 4. Negative exponent is always an error (even for 0, 1, -1, and huge negative exp).
    let neg_huge = huge_exp.neg();
    assert_eq!(BigInt::zero().pow(&neg_huge), Err(BigIntError::NegativeExponent));
    assert_eq!(BigInt::one().pow(&neg_huge), Err(BigIntError::NegativeExponent));
    assert_eq!(BigInt::from(-1).pow(&neg_huge), Err(BigIntError::NegativeExponent));
    assert_eq!(BigInt::from(2).pow(&BigInt::from(-1)), Err(BigIntError::NegativeExponent));

    // 5. Huge left shifts and negative right shifts reject immediately without allocating.
    assert_eq!(
        BigInt::one().shl(&BigInt::from(MAX_BITS as u64)),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        BigInt::one().shl(&huge_exp),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        BigInt::from(-1).shl(&huge_exp),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        BigInt::one().shr(&neg_huge),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        BigInt::from(-5).shr(&BigInt::from(-(MAX_BITS as i64))),
        Err(BigIntError::MaximumSizeExceeded)
    );

    // 6. Collapsing shifts (0 << huge, pos >> huge, neg >> huge) succeed in O(1).
    assert_eq!(BigInt::zero().shl(&huge_exp).unwrap(), BigInt::zero());
    assert_eq!(BigInt::zero().shl(&neg_huge).unwrap(), BigInt::zero());
    assert_eq!(BigInt::from(12345).shr(&huge_exp).unwrap(), BigInt::zero());
    assert_eq!(BigInt::from(-12345).shr(&huge_exp).unwrap(), BigInt::from(-1));
    assert_eq!(BigInt::from(12345).shl(&neg_huge).unwrap(), BigInt::zero());
    assert_eq!(BigInt::from(-12345).shl(&neg_huge).unwrap(), BigInt::from(-1));

    // 7. BigInt.asUintN / BigInt.asIntN with huge bit width.
    assert_eq!(
        BigInt::from(-1).as_uint_n(u64::MAX),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        BigInt::from(-1).as_uint_n((MAX_BITS as u64) + 1),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(BigInt::from(42).as_uint_n(u64::MAX).unwrap(), BigInt::from(42));
    assert_eq!(BigInt::from(-42).as_int_n(u64::MAX).unwrap(), BigInt::from(-42));
    assert_eq!(BigInt::zero().as_uint_n(u64::MAX).unwrap(), BigInt::zero());

    // 8. Tight custom max_bits boundary across every operation.
    let limit = 128usize;
    let max_128 = BigInt::one()
        .shl_with_max_bits(&BigInt::from(127), limit)
        .unwrap(); // 2^127 (128 bits)
    let all_ones_128 = max_128
        .sub_with_max_bits(&BigInt::one(), limit)
        .unwrap()
        .add_with_max_bits(&max_128, limit)
        .unwrap(); // 2^128 - 1 (128 bits)

    assert_eq!(all_ones_128.bit_len(), 128);
    assert_eq!(
        all_ones_128.add_with_max_bits(&BigInt::one(), limit),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        all_ones_128.neg().sub_with_max_bits(&BigInt::one(), limit),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        all_ones_128.bitnot_with_max_bits(limit),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        all_ones_128.neg().bitand_with_max_bits(&BigInt::from(-2), limit),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        max_128.mul_with_max_bits(&BigInt::from(2), limit),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        BigInt::from(2).pow_with_max_bits(&BigInt::from(128), limit),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert_eq!(
        BigInt::from(2).pow_with_max_bits(&BigInt::from(127), limit).unwrap(),
        max_128
    );
    assert_eq!(
        BigInt::from(3).pow_with_max_bits(&BigInt::from(81), limit), // 3^81 has 129 bits
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert!(BigInt::from(3).pow_with_max_bits(&BigInt::from(80), limit).is_ok()); // 3^80 has 127 bits
    assert_eq!(
        BigInt::from_f64_with_max_bits(2.0f64.powi(128), limit),
        Err(BigIntError::MaximumSizeExceeded)
    );
    assert!(BigInt::from_f64_with_max_bits(2.0f64.powi(127), limit).is_ok());

    // 9. Huge strings: 500,000 leading zeros parse cleanly; huge non-zero rejected fast by limit.
    let many_zeros = "0".repeat(500_000);
    assert_eq!(
        BigInt::parse_str_with_max_bits(&many_zeros, 1024).unwrap(),
        BigInt::zero()
    );
    let huge_dec = format!("1{}", "0".repeat(500_000));
    assert_eq!(
        BigInt::parse_str_with_max_bits(&huge_dec, 1024),
        Err(BigIntError::MaximumSizeExceeded)
    );
    let huge_hex = format!("0x1{}", "0".repeat(500_000));
    assert_eq!(
        BigInt::parse_str_with_max_bits(&huge_hex, 1024),
        Err(BigIntError::MaximumSizeExceeded)
    );
    let huge_bad = format!("1{}x", "0".repeat(500_000));
    assert_eq!(
        BigInt::parse_str_with_max_bits(&huge_bad, 1024),
        Err(BigIntError::InvalidSyntax)
    );

    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(1),
        "hostile-input suite took too long: {elapsed:?}"
    );
}
