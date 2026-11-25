//! Microbenchmark for `feather-date` core operations:
//! calendar decomposition, `parse_date` (ISO & legacy), and formatting.
//!
//! Run from `engine/`:
//!   cargo run --release -p feather-date --target-dir target/date -j 4 --example bench

use std::hint::black_box;
use std::time::Instant;

use feather_date::{
    FixedOffsetTimeZone, date_utc, parse_date, set_month, to_iso_string, to_string, to_utc_string,
    year_from_time,
};

fn bench<F, R>(name: &str, iters: usize, mut f: F)
where
    F: FnMut() -> R,
{
    for _ in 0..100 {
        black_box(f());
    }
    let start = Instant::now();
    for _ in 0..iters {
        black_box(f());
    }
    let elapsed = start.elapsed();
    let ns_per_op = elapsed.as_secs_f64() * 1e9 / (iters as f64);
    println!("{name:<36} {ns_per_op:>9.1} ns/op  ({iters} iters)");
}

fn main() {
    let tz = FixedOffsetTimeZone::from_offset_minutes(-300, Some("Eastern Standard Time".into()));
    let tv = date_utc(2024.0, Some(2.0), Some(15.0), Some(14.0), Some(30.0), Some(45.0), Some(123.0));

    bench("date_utc(2024, 2, 15, ...)", 1_000_000, || {
        date_utc(
            black_box(2024.0),
            Some(2.0),
            Some(15.0),
            Some(14.0),
            Some(30.0),
            Some(45.0),
            Some(123.0),
        )
    });
    bench("year_from_time(tv)", 1_000_000, || year_from_time(black_box(tv)));
    bench("set_month(tv, 1, None, &tz)", 500_000, || {
        set_month(black_box(tv), black_box(1.0), None, &tz)
    });
    bench("parse_date (ISO UTC)", 500_000, || {
        parse_date(black_box("2024-03-15T14:30:45.123Z"), &tz)
    });
    bench("parse_date (legacy RFC 2822)", 200_000, || {
        parse_date(black_box("Tue Mar 01 2022 10:00:00 GMT+0100 (CET)"), &tz)
    });
    bench("to_iso_string(tv)", 500_000, || {
        to_iso_string(black_box(tv)).unwrap()
    });
    bench("to_utc_string(tv)", 500_000, || to_utc_string(black_box(tv)));
    bench("to_string(tv, &tz)", 500_000, || to_string(black_box(tv), &tz));
}
