# `feather-bigint`

Implements arbitrary-precision signed integer arithmetic, infinite two's-complement bitwise operations, and string/IEEE 754 conversions matching JavaScript `BigInt` semantics. In the engine architecture ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), it is one of the three zero-dependency helper crates underneath `crates/js`, providing the math behind `BigInt` values and `BigInt` built-in methods.

Immutable arbitrary-precision signed integer library implementing JavaScript
`BigInt` semantics for the Feather browser engine, written from scratch in safe
Rust (`#![forbid(unsafe_code)]`) with zero third-party dependencies, following
ECMA-262 clauses 6.1.6.2, 7.1.13–7.1.16, 7.2.13–7.2.14, and 21.2.

## What it does

- **Representation:** sign + little-endian normalized `u64` magnitude limbs
  (canonical zero is non-negative with an empty limb vector).
- **Construction:**
  - `BigInt::zero`, `BigInt::one`, `from_i64`, `from_u64`, and `From` for
    `i32`/`u32`/`i64`/`u64`/`i128`/`u128`.
  - `from_f64` (`NumberToBigInt`, ECMA-262 7.1.14): exact IEEE 754 integer
    conversion (including `-0.0` → `0n` and large integers up to `±f64::MAX`),
    returning `BigIntError::NotAnInteger` on NaN, infinities, and fractional values.
  - `parse_str` / `parse_utf16` (`StringToBigInt`, ECMA-262 7.1.13): trims all
    25 ECMA-262 `StrWhiteSpace` code points, treats empty/whitespace-only as
    `0n`, accepts `0x`/`0X`, `0o`/`0O`, `0b`/`0B` (rejecting signs with prefixes),
    and signed/unsigned decimal integers.
  - `from_radix_digits(digits, radix)`: constructs a non-negative `BigInt` from
    raw literal digits in radix `2..=36`.
- **Exact JavaScript semantics:**
  - `add`, `sub`, `mul`, `div`, `rem`, `div_rem` (truncating division,
    remainder takes dividend's sign, `DivisionByZero` error on zero divisor),
    `pow` (`NegativeExponent` error on negative exponent; `0n ** 0n == 1n`;
    O(1) on `0`, `1`, `-1` even for huge exponents), `neg`.
  - Infinite two's-complement bitwise operations: `bitnot` (`~x = -x - 1`),
    `bitand`, `bitor`, `bitxor` (single-pass streaming two's-complement).
  - Signed shifts: `shl` (`<<`) and `shr` (`>>`); shifting by a negative amount
    shifts in the opposite direction, and right shift rounds toward `−∞`.
  - Ordering and comparison: `Ord`/`Eq` with another `BigInt`, plus exact
    `cmp_f64` and `eq_f64` against any `f64` (including values beyond `2^53`,
    subnormals, `-0.0`, `±Infinity`, and `NaN`).
- **Conversions and truncation:**
  - `to_string_radix(radix)` (`2..=36`) and `to_decimal_string`.
  - `to_f64`: exact IEEE 754 round-to-nearest, ties-to-even (overflowing to
    `±Infinity` at `|x| >= 2^1024 - 2^970`).
  - `as_int_n(bits)` and `as_uint_n(bits)` (`BigInt.asIntN` / `BigInt.asUintN`),
    plus `to_i64` / `to_u64` wrapping (`ToBigInt64` / `ToBigUint64`).
- **Algorithms & bounded resources:**
  - Multiplication: schoolbook below 32 limbs (`2048` bits), Karatsuba above
    (with iterative chunking for unbalanced operands so recursion depth is
    strictly `O(log n)` ≤ 26 frames).
  - Division: single-limb `u128` fast path and Knuth's Algorithm D in base
    `2^64` for multi-limb divisors.
  - Radix conversion: direct bit extraction for power-of-two radices; chunked
    single-limb division (e.g., `10^19` = 19 decimal digits per division) below
    32 limbs and iterative explicit-stack divide-and-conquer splitting above;
    bottom-up pairwise merging for parsing large non-power-of-two strings.
  - Size limit: `MAX_BITS = 1 << 30` (matching V8); operations whose result
    would exceed the limit (e.g. `2n ** (2n ** 40n)`, `1n << (1n << 30n)`,
    `asUintN(2**53 - 1, -1n)`) fail fast with `BigIntError::MaximumSizeExceeded`
    before allocating. Every fallible operation also provides a `*_with_max_bits`
    variant for custom limits.

## Public interface

```rust
use feather_bigint::{BigInt, BigIntError, MAX_BITS};

pub const MAX_BITS: usize = 1 << 30;

pub enum BigIntError {
    DivisionByZero,
    NegativeExponent,
    MaximumSizeExceeded,
    NotAnInteger,
    InvalidRadix,
    InvalidSyntax,
}

impl BigInt {
    pub const fn zero() -> Self;
    pub fn one() -> Self;
    pub fn from_i64(value: i64) -> Self;
    pub fn from_u64(value: u64) -> Self;
    pub fn from_f64(value: f64) -> Result<Self, BigIntError>;
    pub fn parse_str(s: &str) -> Result<Self, BigIntError>;
    pub fn parse_utf16(units: &[u16]) -> Result<Self, BigIntError>;
    pub fn from_radix_digits(digits: &str, radix: u32) -> Result<Self, BigIntError>;

    pub fn is_zero(&self) -> bool;
    pub fn is_negative(&self) -> bool;
    pub fn is_positive(&self) -> bool;
    pub fn bit_len(&self) -> usize;
    pub fn abs(&self) -> Self;

    pub fn neg(&self) -> Self;
    pub fn bitnot(&self) -> Result<Self, BigIntError>;
    pub fn add(&self, other: &Self) -> Result<Self, BigIntError>;
    pub fn sub(&self, other: &Self) -> Result<Self, BigIntError>;
    pub fn mul(&self, other: &Self) -> Result<Self, BigIntError>;
    pub fn div_rem(&self, other: &Self) -> Result<(Self, Self), BigIntError>;
    pub fn div(&self, other: &Self) -> Result<Self, BigIntError>;
    pub fn rem(&self, other: &Self) -> Result<Self, BigIntError>;
    pub fn pow(&self, exp: &Self) -> Result<Self, BigIntError>;
    pub fn shl(&self, shift: &Self) -> Result<Self, BigIntError>;
    pub fn shr(&self, shift: &Self) -> Result<Self, BigIntError>;
    pub fn bitand(&self, other: &Self) -> Result<Self, BigIntError>;
    pub fn bitor(&self, other: &Self) -> Result<Self, BigIntError>;
    pub fn bitxor(&self, other: &Self) -> Result<Self, BigIntError>;

    pub fn cmp_f64(&self, other: f64) -> Option<std::cmp::Ordering>;
    pub fn eq_f64(&self, other: f64) -> bool;

    pub fn to_string_radix(&self, radix: u32) -> Result<String, BigIntError>;
    pub fn to_decimal_string(&self) -> String;
    pub fn to_f64(&self) -> f64;
    pub fn as_int_n(&self, bits: u64) -> Result<Self, BigIntError>;
    pub fn as_uint_n(&self, bits: u64) -> Result<Self, BigIntError>;
    pub fn to_i64(&self) -> i64;
    pub fn to_u64(&self) -> u64;
    // Plus `*_with_max_bits` variants on every size-bounded operation.
}
```

## Agreement with V8

Run from `engine/` against Node v24.15.0 (V8 13.6.233.17-node.48):

```sh
node crates/bigint/tools/differential.mjs
```

Result: **61,338 / 61,338 agreeing (100.0000%)**, 0 disagreements across all 21
groups:

| Group | Agreeing | Coverage |
| --- | ---: | --- |
| `arith_rand` | 22,000 / 22,000 | Random `+ - * / %` from 0 to 4,500 bits (schoolbook + Karatsuba + Knuth D) |
| `arith_special` | 2,880 / 2,880 | Exhaustive pairs of limb-boundary & sign specials across `+ - * / %` |
| `div_adversarial` | 1,000 / 1,000 | Exact multiples, near-`2^64` trial quotients, Knuth D edge cases |
| `pow` / `pow_rand` / `pow_limits` | 1,864 / 1,864 | Positive, zero, negative, and huge exponents (`0`, `±1`, overflow errors) |
| `unary` | 1,124 / 1,124 | Unary `-` and `~` |
| `bitwise` | 9,000 / 9,000 | `&`, `|`, `^` across all sign combinations & limb boundaries |
| `shift_special` / `shift_rand` | 5,220 / 5,220 | `<<` and `>>` with positive, negative, zero, and huge shifts |
| `cmp` | 1,500 / 1,500 | `BigInt` ordering |
| `cmp_f64` / `cmp_f64_rand` | 4,720 / 4,720 | Exact `BigInt` vs `f64` ordering and `==` (including `> 2^53`, `±Inf`, `NaN`) |
| `from_f64` | 843 / 843 | `NumberToBigInt` integers, fractions, subnormals, `±0`, `±Inf`, `NaN` |
| `to_f64` / `to_f64_ties` | 1,744 / 1,744 | Round-to-nearest ties-to-even across 53..1,025 bits and `2^1024 - 2^970` |
| `as_n` | 3,190 / 3,190 | `BigInt.asIntN` / `BigInt.asUintN` (0 to `2^53 - 1` bits, overflow path) |
| `wrap64` | 2,070 / 2,070 | `ToBigInt64` / `ToBigUint64` wrapping |
| `parse_str` | 811 / 811 | `StringToBigInt` across all 25 whitespace chars, prefixes, invalid syntax |
| `from_radix` | 887 / 887 | Raw literal digits in radices `2..=36` plus invalid inputs |
| `to_str` | 2,485 / 2,485 | `toString(radix)` across radices `2..=36` up to 4,500 bits + invalid radices |
| **Total** | **61,338 / 61,338 (100.0000%)** | **0 disagreements** |

## Speed

Measured on the same machine comparing `feather-bigint` (release build) against
Node.js v24.15.0 (V8 13.6.233.17-node.48) on identical operands. Reproduce from
`engine/`:

```sh
node crates/bigint/tools/bench.mjs
```

(Or Rust-only: `cargo run --release -p feather-bigint --target-dir target/bigint -j 4 --example bench`.)

| Benchmark | `feather-bigint` (release) | Node v24.15.0 (V8) | Ratio |
| --- | ---: | ---: | ---: |
| `mul 10,000-bit x 10,000-bit` | 11.42 µs | 7.39 µs | 1.55× |
| `div 20,000-bit / 10,000-bit` | 26.22 µs | 21.54 µs | 1.22× |
| `div 10,000-bit / 5,000-bit` | 6.66 µs | 8.06 µs | 0.83× |
| `to_string(10) 100,000-bit` | 1,785.11 µs | 1,344.31 µs | 1.33× |

## Checks

Run from `engine/`:

```sh
cargo test -p feather-bigint --target-dir target/bigint -j 4
cargo clippy -p feather-bigint --all-targets --target-dir target/bigint -j 4 -- -D warnings
node crates/bigint/tools/differential.mjs
node crates/bigint/tools/bench.mjs
```

## Not done

- **No Toom-Cook / FFT multiplication:** multiplication switches from schoolbook
  to Karatsuba (`O(n^1.585)`), which is plenty fast for JS sizes up to tens of
  thousands of bits, but very large multi-million-bit operands would benefit
  from Toom-3 or NTT/FFT.
- **No Burnikel-Ziegler sub-quadratic division:** multi-limb division uses
  Knuth's Algorithm D (`O(n^2)`), and divide-and-conquer `to_string` relies on
  it. For 100,000-bit decimal conversion this takes ~1.8 ms (within 1.33× of V8),
  while million-bit conversions would benefit from Burnikel-Ziegler.
- **No scratch-arena reuse inside Karatsuba:** each recursive Karatsuba level
  allocates small temporary `Vec<u64>` buffers (`s_a`, `s_b`, `z1`), accounting
  for most of the gap vs V8 on 10,000-bit multiplication.
- **No JS `BigInt` host object / prototype / `ToBigInt` coercions:** object
  boxing, `BigInt.prototype.toLocaleString`, and `ToPrimitive` coercions belong
  to `crates/js` on top of this crate.
