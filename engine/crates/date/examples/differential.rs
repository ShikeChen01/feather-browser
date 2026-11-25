//! Differential test runner comparing `feather-date` against V8 (Node.js)
//! across multiple fixed time zones (`UTC`, `America/New_York`, `Asia/Kolkata`,
//! `Australia/Lord_Howe`).
//!
//! Reads tab-separated commands from stdin (produced by `tools/differential.mjs --emit`):
//!   `ZONE\t<tz_id>\t<init_off_ms>\t<init_name_hex>\t<t:off:name_hex|...>`
//!   `CASE\t<tz_id>\t<group>\t<op>\t<args_payload>\t<expected>`

use std::collections::BTreeMap;
use std::io::{self, BufRead};

use feather_date::{
    TimeZone, date_local, date_utc, get_date, get_day, get_full_year, get_hours, get_milliseconds,
    get_minutes, get_month, get_seconds, get_timezone_offset, get_utc_date, get_utc_day,
    get_utc_full_year, get_utc_hours, get_utc_milliseconds, get_utc_minutes, get_utc_month,
    get_utc_seconds, get_year, parse_date, set_date, set_full_year, set_hours, set_milliseconds,
    set_minutes, set_month, set_seconds, set_time, set_utc_date, set_utc_full_year,
    set_utc_hours, set_utc_milliseconds, set_utc_minutes, set_utc_month, set_utc_seconds,
    set_year, to_date_string, to_gmt_string, to_iso_string, to_json, to_string, to_time_string,
    to_utc_string,
};

struct Transition {
    utc_ms: f64,
    offset_ms: f64,
    name: String,
}

/// Time zone backed by exact transition points harvested from Node.js for the
/// current `TZ` process environment. Uses `feather_date::TimeZone`'s default
/// `offset_for_local` implementation so our DST disambiguation is genuinely tested!
struct TableTimeZone {
    init_offset_ms: f64,
    init_name: String,
    transitions: Vec<Transition>,
}

impl TableTimeZone {
    fn entry_at(&self, utc_ms: f64) -> (f64, &str) {
        let idx = self.transitions.partition_point(|tr| tr.utc_ms <= utc_ms);
        if idx == 0 {
            (self.init_offset_ms, self.init_name.as_str())
        } else {
            let tr = &self.transitions[idx - 1];
            (tr.offset_ms, tr.name.as_str())
        }
    }
}

impl TimeZone for TableTimeZone {
    fn offset_for_utc(&self, utc_ms: f64) -> f64 {
        self.entry_at(utc_ms).0
    }

    fn name_for_utc(&self, utc_ms: f64) -> Option<String> {
        let name = self.entry_at(utc_ms).1;
        if name.is_empty() {
            None
        } else {
            Some(name.to_string())
        }
    }
}

fn decode_hex_utf8(hex: &str) -> String {
    let bytes = hex.as_bytes();
    let mut raw = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 2 <= bytes.len() {
        let hi = hex_nibble(bytes[i]);
        let lo = hex_nibble(bytes[i + 1]);
        raw.push((hi << 4) | lo);
        i += 2;
    }
    String::from_utf8_lossy(&raw).into_owned()
}

fn hex_nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => 0,
    }
}

fn parse_f64_arg(s: &str) -> f64 {
    match s {
        "NaN" => f64::NAN,
        "Inf" => f64::INFINITY,
        "-Inf" => f64::NEG_INFINITY,
        "-0" => -0.0,
        other => other.parse::<f64>().unwrap_or(f64::NAN),
    }
}

fn parse_opt_f64(s: &str) -> Option<f64> {
    if s == "_" {
        None
    } else {
        Some(parse_f64_arg(s))
    }
}

fn format_num(v: f64) -> String {
    if v.is_nan() {
        "NaN".to_string()
    } else if v == 0.0 {
        if v.is_sign_negative() {
            "-0".to_string()
        } else {
            "0".to_string()
        }
    } else if v.fract() == 0.0 && v.abs() < 1e18 {
        format!("{v:.0}")
    } else {
        format!("{v}")
    }
}

#[derive(Default)]
struct DisagreementBucket {
    count: usize,
    samples: Vec<String>,
}

fn main() {
    let stdin = io::stdin();
    let mut zones: BTreeMap<String, TableTimeZone> = BTreeMap::new();
    let mut total = 0usize;
    let mut agreeing = 0usize;
    let mut by_zone: BTreeMap<String, (usize, usize)> = BTreeMap::new();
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
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("ZONE\t") {
            let cols: Vec<&str> = rest.split('\t').collect();
            if cols.len() < 4 {
                continue;
            }
            let tz_id = cols[0].to_string();
            let init_offset_ms = parse_f64_arg(cols[1]);
            let init_name = decode_hex_utf8(cols[2]);
            let mut transitions = Vec::new();
            if !cols[3].is_empty() {
                for item in cols[3].split('|') {
                    let parts: Vec<&str> = item.split(':').collect();
                    if parts.len() == 3 {
                        transitions.push(Transition {
                            utc_ms: parse_f64_arg(parts[0]),
                            offset_ms: parse_f64_arg(parts[1]),
                            name: decode_hex_utf8(parts[2]),
                        });
                    }
                }
            }
            transitions.sort_by(|a, b| a.utc_ms.total_cmp(&b.utc_ms));
            zones.insert(
                tz_id,
                TableTimeZone {
                    init_offset_ms,
                    init_name,
                    transitions,
                },
            );
            continue;
        }

        let Some(rest) = line.strip_prefix("CASE\t") else {
            continue;
        };
        let cols: Vec<&str> = rest.split('\t').collect();
        if cols.len() < 5 {
            continue;
        }
        let tz_id = cols[0];
        let group = cols[1];
        let op = cols[2];
        let payload = cols[3];
        let expected = cols[4];

        let Some(tz) = zones.get(tz_id) else {
            eprintln!("unknown timezone {tz_id}");
            std::process::exit(2);
        };

        total += 1;
        let ze = by_zone.entry(tz_id.to_string()).or_insert((0, 0));
        ze.0 += 1;
        let ge = by_group.entry(group.to_string()).or_insert((0, 0));
        ge.0 += 1;

        let actual = eval_case(op, payload, tz);
        if actual == expected {
            agreeing += 1;
            ze.1 += 1;
            ge.1 += 1;
        } else {
            let cause = format!("{op} [{group}] ({tz_id})");
            let bucket = disagreements.entry(cause).or_default();
            bucket.count += 1;
            if bucket.samples.len() < 5 {
                let shown_payload = if op == "parse" {
                    format!("{:?}", decode_hex_utf8(payload))
                } else {
                    payload.to_string()
                };
                bucket.samples.push(format!(
                    "{op}({shown_payload}): v8={expected:?} feather={actual:?}"
                ));
            }
        }
    }

    let pct = if total > 0 {
        100.0 * (agreeing as f64) / (total as f64)
    } else {
        100.0
    };

    println!("=== feather-date vs V8 Differential Test Report ===");
    println!("Cases: {agreeing} / {total} agreeing ({pct:.4}%)");
    println!();
    println!("By time zone:");
    for (z, (tot, ok)) in &by_zone {
        let p = 100.0 * (*ok as f64) / (*tot as f64);
        println!("  {z:24} {ok:>7} / {tot:<7} ({p:.2}%)");
    }
    println!();
    println!("By category:");
    for (g, (tot, ok)) in &by_group {
        let p = 100.0 * (*ok as f64) / (*tot as f64);
        println!("  {g:24} {ok:>7} / {tot:<7} ({p:.2}%)");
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

fn eval_case(op: &str, payload: &str, tz: &TableTimeZone) -> String {
    match op {
        "date_utc" => {
            let a: Vec<&str> = payload.split(',').collect();
            let tv = date_utc(
                parse_f64_arg(a[0]),
                parse_opt_f64(a[1]),
                parse_opt_f64(a[2]),
                parse_opt_f64(a[3]),
                parse_opt_f64(a[4]),
                parse_opt_f64(a[5]),
                parse_opt_f64(a[6]),
            );
            format_num(tv)
        }
        "date_local" => {
            let a: Vec<&str> = payload.split(',').collect();
            let tv = date_local(
                tz,
                parse_f64_arg(a[0]),
                parse_f64_arg(a[1]),
                parse_opt_f64(a[2]),
                parse_opt_f64(a[3]),
                parse_opt_f64(a[4]),
                parse_opt_f64(a[5]),
                parse_opt_f64(a[6]),
            );
            format_num(tv)
        }
        "getters_utc" => {
            let t = parse_f64_arg(payload);
            format!(
                "{},{},{},{},{},{},{},{}",
                format_num(get_utc_full_year(t)),
                format_num(get_utc_month(t)),
                format_num(get_utc_date(t)),
                format_num(get_utc_day(t)),
                format_num(get_utc_hours(t)),
                format_num(get_utc_minutes(t)),
                format_num(get_utc_seconds(t)),
                format_num(get_utc_milliseconds(t)),
            )
        }
        "getters_local" => {
            let t = parse_f64_arg(payload);
            format!(
                "{},{},{},{},{},{},{},{},{}",
                format_num(get_full_year(t, tz)),
                format_num(get_month(t, tz)),
                format_num(get_date(t, tz)),
                format_num(get_day(t, tz)),
                format_num(get_hours(t, tz)),
                format_num(get_minutes(t, tz)),
                format_num(get_seconds(t, tz)),
                format_num(get_milliseconds(t, tz)),
                format_num(get_year(t, tz)),
            )
        }
        "get_tz_offset" => {
            let t = parse_f64_arg(payload);
            format_num(get_timezone_offset(t, tz))
        }
        "set_time" => format_num(set_time(parse_f64_arg(payload))),
        "set_ms" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_milliseconds(parse_f64_arg(a[0]), parse_f64_arg(a[1]), tz))
        }
        "set_utc_ms" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_utc_milliseconds(parse_f64_arg(a[0]), parse_f64_arg(a[1])))
        }
        "set_sec" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_seconds(
                parse_f64_arg(a[0]),
                parse_f64_arg(a[1]),
                parse_opt_f64(a[2]),
                tz,
            ))
        }
        "set_utc_sec" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_utc_seconds(
                parse_f64_arg(a[0]),
                parse_f64_arg(a[1]),
                parse_opt_f64(a[2]),
            ))
        }
        "set_min" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_minutes(
                parse_f64_arg(a[0]),
                parse_f64_arg(a[1]),
                parse_opt_f64(a[2]),
                parse_opt_f64(a[3]),
                tz,
            ))
        }
        "set_utc_min" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_utc_minutes(
                parse_f64_arg(a[0]),
                parse_f64_arg(a[1]),
                parse_opt_f64(a[2]),
                parse_opt_f64(a[3]),
            ))
        }
        "set_hours" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_hours(
                parse_f64_arg(a[0]),
                parse_f64_arg(a[1]),
                parse_opt_f64(a[2]),
                parse_opt_f64(a[3]),
                parse_opt_f64(a[4]),
                tz,
            ))
        }
        "set_utc_hours" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_utc_hours(
                parse_f64_arg(a[0]),
                parse_f64_arg(a[1]),
                parse_opt_f64(a[2]),
                parse_opt_f64(a[3]),
                parse_opt_f64(a[4]),
            ))
        }
        "set_date" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_date(parse_f64_arg(a[0]), parse_f64_arg(a[1]), tz))
        }
        "set_utc_date" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_utc_date(parse_f64_arg(a[0]), parse_f64_arg(a[1])))
        }
        "set_month" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_month(
                parse_f64_arg(a[0]),
                parse_f64_arg(a[1]),
                parse_opt_f64(a[2]),
                tz,
            ))
        }
        "set_utc_month" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_utc_month(
                parse_f64_arg(a[0]),
                parse_f64_arg(a[1]),
                parse_opt_f64(a[2]),
            ))
        }
        "set_full_year" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_full_year(
                parse_f64_arg(a[0]),
                parse_f64_arg(a[1]),
                parse_opt_f64(a[2]),
                parse_opt_f64(a[3]),
                tz,
            ))
        }
        "set_utc_full_year" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_utc_full_year(
                parse_f64_arg(a[0]),
                parse_f64_arg(a[1]),
                parse_opt_f64(a[2]),
                parse_opt_f64(a[3]),
            ))
        }
        "set_year" => {
            let a: Vec<&str> = payload.split(',').collect();
            format_num(set_year(parse_f64_arg(a[0]), parse_f64_arg(a[1]), tz))
        }
        "to_iso" => match to_iso_string(parse_f64_arg(payload)) {
            Ok(s) => format!("OK:{s}"),
            Err(_) => "ERR:RangeError".to_string(),
        },
        "to_json" => match to_json(parse_f64_arg(payload)) {
            Some(s) => format!("OK:{s}"),
            None => "NULL".to_string(),
        },
        "to_utc_str" => to_utc_string(parse_f64_arg(payload)),
        "to_gmt_str" => to_gmt_string(parse_f64_arg(payload)),
        "to_date_str" => to_date_string(parse_f64_arg(payload), tz),
        "to_time_str" => to_time_string(parse_f64_arg(payload), tz),
        "to_str" => to_string(parse_f64_arg(payload), tz),
        "parse" => {
            let s = decode_hex_utf8(payload);
            format_num(parse_date(&s, tz))
        }
        other => format!("UNKNOWN_OP:{other}"),
    }
}
