//! Differential test runner comparing `feather-bigint` against V8 (Node.js).
//!
//! Reads tab-separated cases from stdin produced by `tools/differential.mjs --emit`:
//!   `CASE\t<group>\t<op>\t<arg1>\t<arg2>\t<expected>`
//!
//! Supported ops:
//!   - `parse_str`     : arg1 = hex-encoded UTF-16 string
//!   - `from_radix`    : arg1 = raw ASCII digits, arg2 = radix (i32)
//!   - `from_f64`      : arg1 = f64 bit pattern (16 hex digits)
//!   - `to_f64`        : arg1 = hex signed BigInt -> expected = f64 bits (16 hex digits)
//!   - `to_str`        : arg1 = hex signed BigInt, arg2 = radix (i32)
//!   - `to_i64`        : arg1 = hex signed BigInt
//!   - `to_u64`        : arg1 = hex signed BigInt
//!   - `as_int_n`      : arg1 = hex signed BigInt, arg2 = bits (u64)
//!   - `as_uint_n`     : arg1 = hex signed BigInt, arg2 = bits (u64)
//!   - `neg`, `bitnot` : arg1 = hex signed BigInt
//!   - `add`, `sub`, `mul`, `div`, `rem`, `pow`, `shl`, `shr`, `bitand`, `bitor`, `bitxor`, `cmp`:
//!     arg1 = hex signed BigInt, arg2 = hex signed BigInt
//!   - `cmp_f64`       : arg1 = hex signed BigInt, arg2 = f64 bits (16 hex digits),
//!     expected = `<`|`=`|`>`|`NaN` (plus equality check)

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::{self, BufRead};

use feather_bigint::{BigInt, BigIntError};

fn parse_signed_hex(s: &str) -> BigInt {
    if let Some(rest) = s.strip_prefix('-') {
        BigInt::from_radix_digits(rest, 16)
            .expect("valid hex operand")
            .neg()
    } else {
        BigInt::from_radix_digits(s, 16).expect("valid hex operand")
    }
}

fn format_signed_hex(v: &BigInt) -> String {
    v.to_string_radix(16).expect("radix 16")
}

fn decode_hex_u16(hex: &str) -> Vec<u16> {
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 4);
    let mut i = 0;
    while i + 4 <= bytes.len() {
        let mut v = 0u16;
        for &b in &bytes[i..i + 4] {
            let d = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                b'A'..=b'F' => b - b'A' + 10,
                _ => 0,
            };
            v = (v << 4) | u16::from(d);
        }
        out.push(v);
        i += 4;
    }
    out
}

fn parse_f64_bits(hex: &str) -> f64 {
    let bits = u64::from_str_radix(hex, 16).expect("valid f64 hex bits");
    f64::from_bits(bits)
}

fn format_f64_bits(v: f64) -> String {
    if v.is_nan() {
        "NAN".to_string()
    } else {
        format!("{:016x}", v.to_bits())
    }
}

fn format_err(e: BigIntError) -> &'static str {
    match e {
        BigIntError::DivisionByZero => "ERR:RangeError",
        BigIntError::NegativeExponent => "ERR:RangeError",
        BigIntError::MaximumSizeExceeded => "ERR:RangeError",
        BigIntError::NotAnInteger => "ERR:RangeError",
        BigIntError::InvalidRadix => "ERR:RangeError",
        BigIntError::InvalidSyntax => "ERR:SyntaxError",
    }
}

fn format_bi_res(r: Result<BigInt, BigIntError>) -> String {
    match r {
        Ok(v) => format!("OK:{}", format_signed_hex(&v)),
        Err(e) => format_err(e).to_string(),
    }
}

#[derive(Default)]
struct DisagreementBucket {
    count: usize,
    samples: Vec<String>,
}

fn main() {
    let stdin = io::stdin();
    let mut total = 0usize;
    let mut agreeing = 0usize;
    let mut by_group: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut disagreements: BTreeMap<String, DisagreementBucket> = BTreeMap::new();

    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(e) => {
                eprintln!("stdin read error: {e}");
                std::process::exit(2);
            }
        };
        if !line.starts_with("CASE\t") {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 6 {
            continue;
        }
        let group = cols[1];
        let op = cols[2];
        let arg1 = cols[3];
        let arg2 = cols[4];
        let expected = cols[5];

        total += 1;
        let entry = by_group.entry(group.to_string()).or_insert((0, 0));
        entry.0 += 1;

        let actual = eval_case(op, arg1, arg2);
        if actual == expected {
            agreeing += 1;
            entry.1 += 1;
        } else {
            let cause = format!("{op} [{group}]");
            let bucket = disagreements.entry(cause).or_default();
            bucket.count += 1;
            if bucket.samples.len() < 5 {
                let a1_prev = preview(arg1);
                let a2_prev = preview(arg2);
                bucket.samples.push(format!(
                    "{op}({a1_prev}, {a2_prev}): v8={} feather={}",
                    preview(expected),
                    preview(&actual)
                ));
            }
        }
    }

    let pct = if total > 0 {
        100.0 * (agreeing as f64) / (total as f64)
    } else {
        100.0
    };

    println!("=== feather-bigint vs V8 Differential Test Report ===");
    println!("Cases: {agreeing} / {total} agreeing ({pct:.4}%)");
    println!();
    println!("By group:");
    for (grp, (tot, ok)) in &by_group {
        let p = if *tot > 0 {
            100.0 * (*ok as f64) / (*tot as f64)
        } else {
            100.0
        };
        println!("  {grp:24} {ok:>7} / {tot:<7} ({p:.2}%)");
    }

    if disagreements.is_empty() {
        println!("\nDisagreements: 0 (100% agreement with V8)");
    } else {
        let dis_total: usize = disagreements.values().map(|b| b.count).sum();
        println!(
            "\nDisagreements ({dis_total} cases across {} causes):",
            disagreements.len()
        );
        for (cause, bucket) in &disagreements {
            println!("  [{}] {}", bucket.count, cause);
            for s in &bucket.samples {
                println!("      {s}");
            }
        }
        std::process::exit(1);
    }
}

fn preview(s: &str) -> String {
    if s.len() <= 60 {
        s.to_string()
    } else {
        format!("{}...({} chars)", &s[..50], s.len())
    }
}

fn eval_case(op: &str, arg1: &str, arg2: &str) -> String {
    match op {
        "parse_str" => {
            let units = decode_hex_u16(arg1);
            let res_u16 = BigInt::parse_utf16(&units);
            // Also verify `parse_str` agrees whenever the input is valid UTF-8.
            if let Ok(s) = String::from_utf16(&units) {
                let res_str = BigInt::parse_str(&s);
                if res_str != res_u16 {
                    return format!(
                        "INTERNAL_MISMATCH:u16={},str={}",
                        format_bi_res(res_u16),
                        format_bi_res(res_str)
                    );
                }
            }
            format_bi_res(res_u16)
        }
        "from_radix" => {
            let radix: i32 = arg2.parse().unwrap_or(-1);
            let res = if radix < 0 {
                Err(BigIntError::InvalidRadix)
            } else {
                BigInt::from_radix_digits(arg1, radix as u32)
            };
            format_bi_res(res)
        }
        "from_f64" => {
            let v = parse_f64_bits(arg1);
            format_bi_res(BigInt::from_f64(v))
        }
        "to_f64" => {
            let a = parse_signed_hex(arg1);
            format!("OK:{}", format_f64_bits(a.to_f64()))
        }
        "to_str" => {
            let a = parse_signed_hex(arg1);
            let radix: i32 = arg2.parse().unwrap_or(-1);
            let res = if radix < 0 {
                Err(BigIntError::InvalidRadix)
            } else {
                a.to_string_radix(radix as u32)
            };
            match res {
                Ok(s) => format!("OK:{s}"),
                Err(e) => format_err(e).to_string(),
            }
        }
        "to_i64" => {
            let a = parse_signed_hex(arg1);
            format!("OK:{}", a.to_i64())
        }
        "to_u64" => {
            let a = parse_signed_hex(arg1);
            format!("OK:{}", a.to_u64())
        }
        "as_int_n" => {
            let a = parse_signed_hex(arg1);
            let bits: u64 = arg2.parse().expect("u64 bits");
            format_bi_res(a.as_int_n(bits))
        }
        "as_uint_n" => {
            let a = parse_signed_hex(arg1);
            let bits: u64 = arg2.parse().expect("u64 bits");
            format_bi_res(a.as_uint_n(bits))
        }
        "neg" => {
            let a = parse_signed_hex(arg1);
            format!("OK:{}", format_signed_hex(&a.neg()))
        }
        "bitnot" => {
            let a = parse_signed_hex(arg1);
            format_bi_res(a.bitnot())
        }
        "add" => {
            let a = parse_signed_hex(arg1);
            let b = parse_signed_hex(arg2);
            format_bi_res(a.add(&b))
        }
        "sub" => {
            let a = parse_signed_hex(arg1);
            let b = parse_signed_hex(arg2);
            format_bi_res(a.sub(&b))
        }
        "mul" => {
            let a = parse_signed_hex(arg1);
            let b = parse_signed_hex(arg2);
            format_bi_res(a.mul(&b))
        }
        "div" => {
            let a = parse_signed_hex(arg1);
            let b = parse_signed_hex(arg2);
            format_bi_res(a.div(&b))
        }
        "rem" => {
            let a = parse_signed_hex(arg1);
            let b = parse_signed_hex(arg2);
            format_bi_res(a.rem(&b))
        }
        "pow" => {
            let a = parse_signed_hex(arg1);
            let b = parse_signed_hex(arg2);
            format_bi_res(a.pow(&b))
        }
        "shl" => {
            let a = parse_signed_hex(arg1);
            let b = parse_signed_hex(arg2);
            format_bi_res(a.shl(&b))
        }
        "shr" => {
            let a = parse_signed_hex(arg1);
            let b = parse_signed_hex(arg2);
            format_bi_res(a.shr(&b))
        }
        "bitand" => {
            let a = parse_signed_hex(arg1);
            let b = parse_signed_hex(arg2);
            format_bi_res(a.bitand(&b))
        }
        "bitor" => {
            let a = parse_signed_hex(arg1);
            let b = parse_signed_hex(arg2);
            format_bi_res(a.bitor(&b))
        }
        "bitxor" => {
            let a = parse_signed_hex(arg1);
            let b = parse_signed_hex(arg2);
            format_bi_res(a.bitxor(&b))
        }
        "cmp" => {
            let a = parse_signed_hex(arg1);
            let b = parse_signed_hex(arg2);
            let s = match a.cmp(&b) {
                Ordering::Less => "<",
                Ordering::Equal => "=",
                Ordering::Greater => ">",
            };
            format!("OK:{s}")
        }
        "cmp_f64" => {
            let a = parse_signed_hex(arg1);
            let f = parse_f64_bits(arg2);
            let ord_s = match a.cmp_f64(f) {
                None => "NaN",
                Some(Ordering::Less) => "<",
                Some(Ordering::Equal) => "=",
                Some(Ordering::Greater) => ">",
            };
            let eq_b = a.eq_f64(f);
            format!("OK:{ord_s},eq={eq_b}")
        }
        other => format!("UNKNOWN_OP:{other}"),
    }
}
