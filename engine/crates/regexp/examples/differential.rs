//! Differential test runner comparing `feather-regexp` against V8 (Node.js).
//!
//! Reads tab-separated cases from stdin (produced by `tools/differential.mjs --emit`):
//!   `CASE\t<group>\t<flags>\t<pattern_hex_u16>\t<input_hex_u16>\tERR\t<v8_err>`
//!   `CASE\t<group>\t<flags>\t<pattern_hex_u16>\t<input_hex_u16>\tOK\t<groups>\t<r0>|<r1>|...`
//!
//! For each case, compiles the pattern with `feather_regexp`, compares compile
//! acceptance/rejection and group count, and runs `match_at` at every start
//! index reported by V8, comparing group 0 and every capture span (in UTF-16
//! code-unit offsets).

use std::collections::BTreeMap;
use std::io::{self, BufRead};

use feather_regexp::{Captures, Flags, compile};

const STEP_BUDGET: u64 = 2_000_000;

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

fn format_u16_preview(units: &[u16]) -> String {
    let mut s = String::new();
    for &u in units.iter().take(80) {
        if (0x20..0x7F).contains(&u) {
            s.push(u as u8 as char);
        } else {
            s.push_str(&format!("\\u{u:04X}"));
        }
    }
    if units.len() > 80 {
        s.push_str("...");
    }
    s
}

fn format_captures(caps: &Option<Captures>) -> String {
    match caps {
        None => "-".to_string(),
        Some(c) => {
            let mut parts = Vec::with_capacity(c.len());
            for span in c.spans() {
                match span {
                    Some((s, e)) => parts.push(format!("{s}:{e}")),
                    None => parts.push("_".to_string()),
                }
            }
            parts.join(",")
        }
    }
}

#[derive(Default)]
struct DisagreementBucket {
    count: usize,
    samples: Vec<String>,
}

fn main() {
    let stdin = io::stdin();
    let mut total_cases = 0usize;
    let mut agreeing_cases = 0usize;
    let mut total_index_checks = 0usize;
    let mut agreeing_index_checks = 0usize;
    let mut out_of_budget = 0usize;
    let mut by_source: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut disagreements: BTreeMap<String, DisagreementBucket> = BTreeMap::new();

    for line_res in stdin.lock().lines() {
        let line = match line_res {
            Ok(l) => l,
            Err(e) => {
                eprintln!("stdin read error: {e}");
                std::process::exit(2);
            }
        };
        if line.is_empty() || !line.starts_with("CASE\t") {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 7 {
            continue;
        }
        let source = cols[1];
        let flags_str = cols[2];
        let pat_u16 = decode_hex_u16(cols[3]);
        let inp_u16 = decode_hex_u16(cols[4]);
        let v8_status = cols[5];

        total_cases += 1;
        let entry = by_source.entry(source.to_string()).or_insert((0, 0));
        entry.0 += 1;

        let compiled = Flags::parse(flags_str).and_then(|f| compile(&pat_u16, f));

        match (v8_status, compiled) {
            ("ERR", Err(_)) => {
                agreeing_cases += 1;
                entry.1 += 1;
            }
            ("ERR", Ok(_)) => {
                let v8_msg = cols[6];
                let cause = format!("compile: V8 rejected, feather accepted ({v8_msg})");
                let bucket = disagreements.entry(cause).or_default();
                bucket.count += 1;
                if bucket.samples.len() < 5 {
                    bucket.samples.push(format!(
                        "[{source}] /{}/{flags_str}",
                        format_u16_preview(&pat_u16)
                    ));
                }
            }
            ("OK", Err(err)) => {
                let cause = format!("compile: V8 accepted, feather rejected ({})", err.message);
                let bucket = disagreements.entry(cause).or_default();
                bucket.count += 1;
                if bucket.samples.len() < 5 {
                    bucket.samples.push(format!(
                        "[{source}] /{}/{flags_str} (at {})",
                        format_u16_preview(&pat_u16),
                        err.offset
                    ));
                }
            }
            ("OK", Ok(regex)) => {
                let v8_groups: usize = cols[6].parse().unwrap_or(0);
                if regex.group_count() != v8_groups {
                    let cause = "group_count mismatch".to_string();
                    let bucket = disagreements.entry(cause).or_default();
                    bucket.count += 1;
                    if bucket.samples.len() < 5 {
                        bucket.samples.push(format!(
                            "[{source}] /{}/{flags_str}: v8={v8_groups} feather={}",
                            format_u16_preview(&pat_u16),
                            regex.group_count()
                        ));
                    }
                    continue;
                }

                let v8_names_col = cols.get(7).copied().unwrap_or("");
                let v8_names: Vec<String> = if v8_names_col.is_empty() {
                    Vec::new()
                } else {
                    v8_names_col
                        .split(',')
                        .map(|h| String::from_utf16_lossy(&decode_hex_u16(h)))
                        .collect()
                };
                let our_names: Vec<&str> = regex
                    .group_names()
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect();
                if our_names.len() != v8_names.len()
                    || our_names
                        .iter()
                        .zip(v8_names.iter())
                        .any(|(a, b)| *a != b.as_str())
                {
                    let cause = "group_names mismatch".to_string();
                    let bucket = disagreements.entry(cause).or_default();
                    bucket.count += 1;
                    if bucket.samples.len() < 5 {
                        bucket.samples.push(format!(
                            "[{source}] /{}/{flags_str}: v8={v8_names:?} feather={our_names:?}",
                            format_u16_preview(&pat_u16),
                        ));
                    }
                    continue;
                }

                let results_col = cols.get(8).copied().unwrap_or("");
                let mut case_ok = true;
                let mut first_diff: Option<(String, String)> = None;

                if !results_col.is_empty() {
                    for item in results_col.split('|') {
                        let Some((idx_str, v8_res)) = item.split_once('=') else {
                            continue;
                        };
                        let idx: usize = idx_str.parse().unwrap_or(0);
                        total_index_checks += 1;
                        let mut budget = STEP_BUDGET;
                        match regex.match_at(&inp_u16, idx, &mut budget) {
                            Err(_) => {
                                out_of_budget += 1;
                                case_ok = false;
                                if first_diff.is_none() {
                                    first_diff = Some((
                                        "exec: OutOfBudget".to_string(),
                                        format!(
                                            "[{source}] /{}/{flags_str} on {:?} @{idx}: v8={v8_res}",
                                            format_u16_preview(&pat_u16),
                                            format_u16_preview(&inp_u16)
                                        ),
                                    ));
                                }
                            }
                            Ok(caps) => {
                                let our_res = format_captures(&caps);
                                if our_res == v8_res {
                                    agreeing_index_checks += 1;
                                } else {
                                    case_ok = false;
                                    if first_diff.is_none() {
                                        let kind = if v8_res == "-" {
                                            "exec: V8 no-match, feather matched"
                                        } else if our_res == "-" {
                                            "exec: V8 matched, feather no-match"
                                        } else {
                                            "exec: match/capture span differs"
                                        };
                                        first_diff = Some((
                                            format!("{kind} [{source}]"),
                                            format!(
                                                "/{}/{flags_str} on {:?} @{idx}: v8={v8_res} feather={our_res}",
                                                format_u16_preview(&pat_u16),
                                                format_u16_preview(&inp_u16)
                                            ),
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }

                if case_ok {
                    agreeing_cases += 1;
                    entry.1 += 1;
                } else if let Some((cause, sample)) = first_diff {
                    let bucket = disagreements.entry(cause).or_default();
                    bucket.count += 1;
                    if bucket.samples.len() < 5 {
                        bucket.samples.push(sample);
                    }
                }
            }
            _ => {}
        }
    }

    let pct_cases = if total_cases > 0 {
        100.0 * (agreeing_cases as f64) / (total_cases as f64)
    } else {
        100.0
    };
    let pct_idx = if total_index_checks > 0 {
        100.0 * (agreeing_index_checks as f64) / (total_index_checks as f64)
    } else {
        100.0
    };

    println!("=== V8 Differential Test Report ===");
    println!("Cases:        {agreeing_cases} / {total_cases} agreeing ({pct_cases:.3}%)");
    println!(
        "Index checks: {agreeing_index_checks} / {total_index_checks} agreeing ({pct_idx:.3}%)"
    );
    if out_of_budget > 0 {
        println!("OutOfBudget:  {out_of_budget}");
    }
    println!();
    println!("By corpus source:");
    for (src, (tot, ok)) in &by_source {
        let p = if *tot > 0 {
            100.0 * (*ok as f64) / (*tot as f64)
        } else {
            100.0
        };
        println!("  {src:32} {ok:>6} / {tot:<6} ({p:.2}%)");
    }

    if disagreements.is_empty() {
        println!("\nDisagreements: 0 (100% agreement with V8)");
    } else {
        let total_dis: usize = disagreements.values().map(|b| b.count).sum();
        println!("\nDisagreements ({total_dis} cases across {} causes):", disagreements.len());
        for (cause, bucket) in &disagreements {
            println!("  [{}] {}", bucket.count, cause);
            for sample in &bucket.samples {
                println!("      {sample}");
            }
        }
        std::process::exit(1);
    }
}
