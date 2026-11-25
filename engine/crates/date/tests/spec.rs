use feather_date::{
    DateError, FixedOffsetTimeZone, MAX_TIME_VALUE, MS_PER_DAY, MS_PER_HOUR, MS_PER_MINUTE,
    UtcOnlyTimeZone, UtcTimeZone, date_from_time, date_local, date_utc, day,
    day_from_year, day_within_year, days_in_year, get_date, get_day, get_full_year, get_hours,
    get_milliseconds, get_minutes, get_month, get_seconds, get_timezone_offset, get_utc_date,
    get_utc_day, get_utc_full_year, get_utc_hours, get_utc_milliseconds, get_utc_minutes,
    get_utc_month, get_utc_seconds, get_year, hour_from_time, in_leap_year, local_time, make_date,
    make_day, make_full_year, make_time, min_from_time, month_from_time, ms_from_time, parse_date,
    sec_from_time, set_date, set_full_year, set_hours, set_milliseconds, set_minutes, set_month,
    set_seconds, set_time, set_utc_date, set_utc_full_year, set_utc_hours, set_utc_milliseconds,
    set_utc_minutes, set_utc_month, set_utc_seconds, set_year, time_clip, time_from_year,
    time_within_day, to_date_string, to_gmt_string, to_integer_or_infinity, to_iso_string, to_json,
    to_string, to_string_with_name, to_time_string, to_time_string_with_name, to_utc_string, utc,
    week_day, year_from_time,
};

#[test]
fn abstract_operations_and_extremes() {
    assert_eq!(to_integer_or_infinity(f64::NAN), 0.0);
    assert!(to_integer_or_infinity(-0.0).is_sign_positive());
    assert!(to_integer_or_infinity(-0.9).is_sign_positive());
    assert_eq!(to_integer_or_infinity(-0.9), 0.0);
    assert_eq!(to_integer_or_infinity(3.9), 3.0);
    assert_eq!(to_integer_or_infinity(-3.9), -3.0);
    assert_eq!(to_integer_or_infinity(f64::INFINITY), f64::INFINITY);
    assert_eq!(to_integer_or_infinity(f64::NEG_INFINITY), f64::NEG_INFINITY);

    assert_eq!(day(0.0), 0.0);
    assert_eq!(day(-1.0), -1.0);
    assert_eq!(time_within_day(-1.0), MS_PER_DAY - 1.0);
    assert_eq!(time_within_day(-MS_PER_DAY), 0.0);
    assert!(time_within_day(-0.0).is_sign_positive());
    // Sub-ULP negative values must stay strictly in [0, m), never rounding up to m.
    assert!(ms_from_time(-1.23e-15) < 1000.0);
    assert!(time_within_day(-1.23e-15) < MS_PER_DAY);

    assert_eq!(days_in_year(1970.0), 365.0);
    assert_eq!(days_in_year(2000.0), 366.0);
    assert_eq!(days_in_year(1900.0), 365.0);
    assert_eq!(days_in_year(2024.0), 366.0);
    assert_eq!(days_in_year(0.0), 366.0);
    assert_eq!(days_in_year(-100.0), 365.0);
    assert_eq!(days_in_year(-400.0), 366.0);

    assert_eq!(day_from_year(1970.0), 0.0);
    assert_eq!(time_from_year(1970.0), 0.0);
    assert_eq!(year_from_time(0.0), 1970.0);
    assert_eq!(in_leap_year(0.0), 0.0);
    assert_eq!(day_within_year(0.0), 0.0);
    assert_eq!(month_from_time(0.0), 0.0);
    assert_eq!(date_from_time(0.0), 1.0);
    assert_eq!(week_day(0.0), 4.0); // Thursday

    // Exact maximum and minimum ECMA-262 time values
    let max_t = MAX_TIME_VALUE;
    assert_eq!(time_clip(max_t), max_t);
    assert!(time_clip(max_t + 1.0).is_nan());
    assert_eq!(time_clip(-max_t), -max_t);
    assert!(time_clip(-max_t - 1.0).is_nan());
    assert!(time_clip(-0.0).is_sign_positive());

    assert_eq!(year_from_time(max_t), 275760.0);
    assert_eq!(month_from_time(max_t), 8.0); // September
    assert_eq!(date_from_time(max_t), 13.0);
    assert_eq!(hour_from_time(max_t), 0.0);
    assert_eq!(min_from_time(max_t), 0.0);
    assert_eq!(sec_from_time(max_t), 0.0);
    assert_eq!(ms_from_time(max_t), 0.0);

    assert_eq!(year_from_time(-max_t), -271821.0);
    assert_eq!(month_from_time(-max_t), 3.0); // April
    assert_eq!(date_from_time(-max_t), 20.0);

    // MakeFullYear
    assert_eq!(make_full_year(0.0), 1900.0);
    assert_eq!(make_full_year(-0.5), 1900.0);
    assert_eq!(make_full_year(99.9), 1999.0);
    assert_eq!(make_full_year(100.0), 100.0);
    assert_eq!(make_full_year(-1.0), -1.0);
    assert!(make_full_year(f64::NAN).is_nan());

    // MakeDay / MakeTime / MakeDate exact double behavior
    assert_eq!(
        date_utc(1970.0, Some(0.0), Some(1.0), Some(1e20), Some(-6e21), None, None),
        0.0
    );
    assert_eq!(
        date_utc(275760.0, Some(8.0), Some(13.0), Some(0.0), Some(0.0), Some(0.0), Some(0.0)),
        MAX_TIME_VALUE
    );
    assert!(
        date_utc(275760.0, Some(8.0), Some(13.0), Some(0.0), Some(0.0), Some(0.0), Some(1.0))
            .is_nan()
    );
    assert_eq!(
        make_date(make_day(1970.0, 0.0, 1.0), make_time(0.0, 0.0, 0.0, 0.0)),
        0.0
    );
}

#[test]
fn dst_disambiguation_spring_and_fall() {
    // Synthetic America/New_York 2024 rules:
    // Spring forward: 2024-03-10 07:00Z (-5h -> -4h)
    // Fall back:      2024-11-03 06:00Z (-4h -> -5h)
    let spring_utc = date_utc(2024.0, Some(2.0), Some(10.0), Some(7.0), None, None, None);
    let fall_utc = date_utc(2024.0, Some(10.0), Some(3.0), Some(6.0), None, None, None);
    let ny = UtcOnlyTimeZone::new(move |u| {
        if u >= spring_utc && u < fall_utc {
            -4.0 * MS_PER_HOUR
        } else {
            -5.0 * MS_PER_HOUR
        }
    });

    // Skipped local time 2024-03-10 02:30 -> resolves via pre-transition (-5h) = 07:30Z = 03:30 EDT
    let gap = date_local(&ny, 2024.0, 2.0, Some(10.0), Some(2.0), Some(30.0), None, None);
    assert_eq!(to_iso_string(gap).unwrap(), "2024-03-10T07:30:00.000Z");
    assert_eq!(get_hours(gap, &ny), 3.0);
    assert_eq!(get_minutes(gap, &ny), 30.0);

    // Repeated local time 2024-11-03 01:30 -> picks earlier instant (EDT, -4h) = 05:30Z
    let rep = date_local(&ny, 2024.0, 10.0, Some(3.0), Some(1.0), Some(30.0), None, None);
    assert_eq!(to_iso_string(rep).unwrap(), "2024-11-03T05:30:00.000Z");
    assert_eq!(get_hours(rep, &ny), 1.0);

    // Half-hour DST (Australia/Lord_Howe 2024):
    // Fall back: 2024-04-06 15:00Z (+11h -> +10.5h)
    // Spring forward: 2024-10-05 15:30Z (+10.5h -> +11h)
    let lh_fall = date_utc(2024.0, Some(3.0), Some(6.0), Some(15.0), None, None, None);
    let lh_spring = date_utc(2024.0, Some(9.0), Some(5.0), Some(15.0), Some(30.0), None, None);
    let lh = UtcOnlyTimeZone::new(move |u| {
        if u >= lh_fall && u < lh_spring {
            10.5 * MS_PER_HOUR
        } else {
            11.0 * MS_PER_HOUR
        }
    });
    // Skipped 2024-10-06 02:15 -> pre-transition (+10.5h) = 15:45Z = 02:45 +11:00
    let lh_gap = date_local(&lh, 2024.0, 9.0, Some(6.0), Some(2.0), Some(15.0), None, None);
    assert_eq!(to_iso_string(lh_gap).unwrap(), "2024-10-05T15:45:00.000Z");
    assert_eq!(get_hours(lh_gap, &lh), 2.0);
    assert_eq!(get_minutes(lh_gap, &lh), 45.0);

    // Repeated 2024-04-07 01:45 -> earlier (+11h) = 14:45Z
    let lh_rep = date_local(&lh, 2024.0, 3.0, Some(7.0), Some(1.0), Some(45.0), None, None);
    assert_eq!(to_iso_string(lh_rep).unwrap(), "2024-04-06T14:45:00.000Z");
    assert_eq!(local_time(lh_rep, &lh) - lh_rep, 11.0 * MS_PER_HOUR);
    assert_eq!(utc(local_time(lh_rep, &lh), &lh), lh_rep);
}

#[test]
fn getters_setters_and_formatting() {
    let ist = FixedOffsetTimeZone::from_offset_minutes(330, Some("India Standard Time".into()));
    let t = 0.0; // 1970-01-01T00:00:00.000Z = 05:30:00 IST
    assert_eq!(get_utc_full_year(t), 1970.0);
    assert_eq!(get_utc_month(t), 0.0);
    assert_eq!(get_utc_date(t), 1.0);
    assert_eq!(get_utc_day(t), 4.0);
    assert_eq!(get_utc_hours(t), 0.0);
    assert_eq!(get_utc_minutes(t), 0.0);
    assert_eq!(get_utc_seconds(t), 0.0);
    assert_eq!(get_utc_milliseconds(t), 0.0);

    assert_eq!(get_full_year(t, &ist), 1970.0);
    assert_eq!(get_year(t, &ist), 70.0);
    assert_eq!(get_month(t, &ist), 0.0);
    assert_eq!(get_date(t, &ist), 1.0);
    assert_eq!(get_day(t, &ist), 4.0);
    assert_eq!(get_hours(t, &ist), 5.0);
    assert_eq!(get_minutes(t, &ist), 30.0);
    assert_eq!(get_seconds(t, &ist), 0.0);
    assert_eq!(get_milliseconds(t, &ist), 0.0);
    assert_eq!(get_timezone_offset(t, &ist), -330.0);

    assert_eq!(to_iso_string(t).unwrap(), "1970-01-01T00:00:00.000Z");
    assert_eq!(to_json(t), Some("1970-01-01T00:00:00.000Z".into()));
    assert_eq!(to_json(f64::NAN), None);
    assert_eq!(to_iso_string(f64::NAN), Err(DateError::InvalidTimeValue));
    assert_eq!(to_utc_string(t), "Thu, 01 Jan 1970 00:00:00 GMT");
    assert_eq!(to_gmt_string(t), "Thu, 01 Jan 1970 00:00:00 GMT");
    assert_eq!(to_date_string(t, &ist), "Thu Jan 01 1970");
    assert_eq!(to_time_string(t, &ist), "05:30:00 GMT+0530 (India Standard Time)");
    assert_eq!(to_time_string_with_name(t, &ist, None), "05:30:00 GMT+0530");
    assert_eq!(
        to_string(t, &ist),
        "Thu Jan 01 1970 05:30:00 GMT+0530 (India Standard Time)"
    );
    assert_eq!(
        to_string_with_name(t, &ist, Some("IST")),
        "Thu Jan 01 1970 05:30:00 GMT+0530 (IST)"
    );
    assert_eq!(to_utc_string(f64::NAN), "Invalid Date");
    assert_eq!(to_date_string(f64::NAN, &ist), "Invalid Date");
    assert_eq!(to_time_string(f64::NAN, &ist), "Invalid Date");
    assert_eq!(to_string(f64::NAN, &ist), "Invalid Date");

    // Extended years formatting
    let neg5 = set_utc_full_year(0.0, -5.0, Some(0.0), Some(1.0));
    assert_eq!(to_iso_string(neg5).unwrap(), "-000005-01-01T00:00:00.000Z");
    assert_eq!(to_utc_string(neg5), "Sun, 01 Jan -0005 00:00:00 GMT");
    assert_eq!(to_date_string(neg5, &UtcTimeZone), "Sun Jan 01 -0005");

    let y10000 = set_utc_full_year(0.0, 10000.0, Some(0.0), Some(1.0));
    assert_eq!(to_iso_string(y10000).unwrap(), "+010000-01-01T00:00:00.000Z");
    assert_eq!(to_utc_string(y10000), "Sat, 01 Jan 10000 00:00:00 GMT");

    // Setters: setMonth rollover (Jan 31 -> Feb => Mar 3 in non-leap 2023)
    let jan31 = date_utc(2023.0, Some(0.0), Some(31.0), None, None, None, None);
    let rolled = set_utc_month(jan31, 1.0, None);
    assert_eq!(to_iso_string(rolled).unwrap(), "2023-03-03T00:00:00.000Z");
    let rolled_local = set_month(jan31, 1.0, None, &UtcTimeZone);
    assert_eq!(rolled_local, rolled);

    // setFullYear / setUTCFullYear / setYear on NaN
    let from_nan_utc = set_utc_full_year(f64::NAN, 2024.0, None, None);
    assert_eq!(to_iso_string(from_nan_utc).unwrap(), "2024-01-01T00:00:00.000Z");
    let from_nan_local = set_full_year(f64::NAN, 2024.0, None, None, &ist);
    // 2024-01-01 00:00:00 IST = 2023-12-31T18:30:00.000Z
    assert_eq!(to_iso_string(from_nan_local).unwrap(), "2023-12-31T18:30:00.000Z");
    let from_nan_year = set_year(f64::NAN, 50.0, &UtcTimeZone);
    assert_eq!(to_iso_string(from_nan_year).unwrap(), "1950-01-01T00:00:00.000Z");

    // Other setters on valid and NaN
    assert!(set_utc_month(f64::NAN, 3.0, None).is_nan());
    assert_eq!(set_time(1234.9), 1234.0);
    assert_eq!(set_utc_milliseconds(0.0, 500.0), 500.0);
    assert_eq!(set_milliseconds(0.0, 500.0, &ist), 500.0);
    assert_eq!(set_utc_seconds(0.0, 10.0, Some(250.0)), 10_250.0);
    assert_eq!(set_seconds(0.0, 10.0, Some(250.0), &ist), 10_250.0);
    assert_eq!(set_utc_minutes(0.0, 5.0, Some(1.0), Some(2.0)), 301_002.0);
    assert_eq!(set_minutes(0.0, 35.0, Some(1.0), Some(2.0), &ist), 301_002.0);
    assert_eq!(set_utc_hours(0.0, 2.0, None, None, None), 2.0 * MS_PER_HOUR);
    assert_eq!(set_hours(0.0, 7.0, None, None, None, &ist), 2.0 * MS_PER_HOUR);
    assert_eq!(set_utc_date(0.0, 2.0), MS_PER_DAY);
    assert_eq!(set_date(0.0, 2.0, &ist), MS_PER_DAY);
    assert_eq!(ist.offset_ms(), 330.0 * MS_PER_MINUTE);
}

#[test]
fn parse_iso_and_legacy_formats() {
    let ny = FixedOffsetTimeZone::from_offset_minutes(-300, Some("EST".into()));

    // ISO date-only is UTC; ISO date-time without offset is local
    assert_eq!(
        to_iso_string(parse_date("2022-03-01", &ny)).unwrap(),
        "2022-03-01T00:00:00.000Z"
    );
    assert_eq!(
        to_iso_string(parse_date("2022-03-01T10:00:00", &ny)).unwrap(),
        "2022-03-01T15:00:00.000Z"
    );
    assert_eq!(
        to_iso_string(parse_date("+275760-09-13T00:00:00.000Z", &ny)).unwrap(),
        "+275760-09-13T00:00:00.000Z"
    );
    assert_eq!(
        to_iso_string(parse_date("-271821-04-20T00:00:00.000Z", &ny)).unwrap(),
        "-271821-04-20T00:00:00.000Z"
    );
    assert!(parse_date("-000000-01-01T00:00Z", &ny).is_nan());
    assert!(parse_date("-000000-01-01", &ny).is_nan());

    // Legacy formats named in brief
    assert_eq!(
        to_iso_string(parse_date("Tue Mar 01 2022 10:00:00 GMT+0100 (CET)", &ny)).unwrap(),
        "2022-03-01T09:00:00.000Z"
    );
    assert_eq!(
        to_iso_string(parse_date("Tue, 01 Mar 2022 10:00:00 GMT", &ny)).unwrap(),
        "2022-03-01T10:00:00.000Z"
    );
    assert_eq!(
        to_iso_string(parse_date("Mar 1, 2022", &ny)).unwrap(),
        "2022-03-01T05:00:00.000Z"
    );
    assert_eq!(
        to_iso_string(parse_date("1 March 2022 10:00 UTC", &ny)).unwrap(),
        "2022-03-01T10:00:00.000Z"
    );
    assert_eq!(
        to_iso_string(parse_date("2022/03/01 10:00", &ny)).unwrap(),
        "2022-03-01T15:00:00.000Z"
    );
    assert_eq!(
        to_iso_string(parse_date("03/01/2022", &ny)).unwrap(),
        "2022-03-01T05:00:00.000Z"
    );
    assert_eq!(
        to_iso_string(parse_date("03/01/49", &UtcTimeZone)).unwrap(),
        "2049-03-01T00:00:00.000Z"
    );
    assert_eq!(
        to_iso_string(parse_date("03/01/50", &UtcTimeZone)).unwrap(),
        "1950-03-01T00:00:00.000Z"
    );
    assert_eq!(
        to_iso_string(parse_date("3/1/2022 2:30 PM", &UtcTimeZone)).unwrap(),
        "2022-03-01T14:30:00.000Z"
    );
    assert_eq!(
        to_iso_string(parse_date("Mar 1 2022 10:00:00 EDT", &UtcTimeZone)).unwrap(),
        "2022-03-01T14:00:00.000Z"
    );

    // Hostile / deeply nested / long strings never panic or stack-overflow
    let deep_parens = format!("{}Mar 1, 2022{}", "(".repeat(20_000), ")".repeat(20_000));
    assert!(parse_date(&deep_parens, &UtcTimeZone).is_nan());
    let valid_with_nested = format!("Mar 1, 2022 {}comment{}", "(".repeat(10_000), ")".repeat(10_000));
    assert_eq!(
        to_iso_string(parse_date(&valid_with_nested, &UtcTimeZone)).unwrap(),
        "2022-03-01T00:00:00.000Z"
    );
}
