//! Microbenchmark for `feather-bigint`:
//!   - Multiply two 10,000-bit numbers
//!   - Divide two 10,000-bit-scale numbers (20,000-bit / 10,000-bit and 10,000-bit / 5,000-bit)
//!   - `to_string(10)` of a 100,000-bit number
//!
//! Run from `engine/`:
//!   cargo run --release -p feather-bigint --target-dir target/bigint -j 4 --example bench

use std::hint::black_box;
use std::time::Instant;

use feather_bigint::BigInt;

fn bench<F, R>(name: &str, iters: usize, mut f: F)
where
    F: FnMut() -> R,
{
    for _ in 0..5 {
        black_box(f());
    }
    let start = Instant::now();
    for _ in 0..iters {
        black_box(f());
    }
    let elapsed = start.elapsed();
    let total_ms = elapsed.as_secs_f64() * 1e3;
    let per_op_us = elapsed.as_secs_f64() * 1e6 / (iters as f64);
    println!("{name:<30} {per_op_us:>10.2} us/op  ({iters} iters, {total_ms:.1} ms total)");
}

fn main() {
    let a10k = BigInt::one()
        .shl(&BigInt::from(10_000))
        .unwrap()
        .div(&BigInt::from(3))
        .unwrap();
    let b10k = BigInt::one()
        .shl(&BigInt::from(10_000))
        .unwrap()
        .div(&BigInt::from(7))
        .unwrap();
    let a20k = a10k
        .mul(&b10k)
        .unwrap()
        .add(&BigInt::from(123_456_789))
        .unwrap();
    let b5k = b10k.shr(&BigInt::from(5_000)).unwrap();
    let x100k = BigInt::one()
        .shl(&BigInt::from(100_000))
        .unwrap()
        .div(&BigInt::from(3))
        .unwrap();

    println!(
        "Operand bit lengths: a10k={}, b10k={}, a20k={}, b5k={}, x100k={}",
        a10k.bit_len(),
        b10k.bit_len(),
        a20k.bit_len(),
        b5k.bit_len(),
        x100k.bit_len()
    );
    println!("{}", "-".repeat(72));

    bench("mul 10,000-bit x 10,000-bit", 2000, || {
        black_box(&a10k).mul(black_box(&b10k)).unwrap()
    });
    bench("div 20,000-bit / 10,000-bit", 2000, || {
        black_box(&a20k).div(black_box(&b10k)).unwrap()
    });
    bench("div 10,000-bit / 5,000-bit", 2000, || {
        black_box(&a10k).div(black_box(&b5k)).unwrap()
    });
    bench("to_string(10) 100,000-bit", 50, || {
        black_box(&x100k).to_string_radix(10).unwrap()
    });
}
