//! Integration test suite for `feather-icu` running against Windows' `System32\icu.dll`.

use std::cmp::Ordering;

use feather_icu::{
    CaseFirst, Collator, CollatorOptions, CompactDisplay, CurrencyDisplay, CurrencySign,
    DateTimeFormatter, DateTimePartKind, DateTimeStyle, DisplayNameFallback, DisplayNameKind,
    DisplayNameOptions, DisplayNames, Granularity, IcuError, LanguageDisplay, ListFormatter,
    ListPartKind, ListStyle, ListType, Notation, NumberFormatOptions, NumberFormatter,
    NumberPartKind, NumberStyle, PluralCategory, PluralRules, PluralType, RelativeTimeFormatter,
    RelativeTimeNumeric, RelativeTimeStyle, RelativeTimeUnit, Segmenter, Sensitivity, SignDisplay,
    TimeZone, UseGrouping, available_timezones, canonical_timezone_id, canonicalize_locale,
    default_locale, display_key_value_name, display_name, display_name_with_options, icu_version,
    is_available, maximize_locale, minimize_locale, try_available_timezones, try_icu_version,
    tzdata_version,
};

const MS_PER_HOUR: f64 = 3_600_000.0;
const MS_PER_MIN: f64 = 60_000.0;

/// Simple UTC calendar helper for deterministic test instants (proleptic Gregorian).
fn utc_ms(year: i64, month: i64, day: i64, hour: i64, min: i64, sec: i64) -> f64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hour * 3_600 + min * 60 + sec;
    (secs as f64) * 1_000.0
}

fn require_icu() -> bool {
    #[cfg(windows)]
    {
        assert!(
            is_available(),
            "System32\\icu.dll should be available on Windows 11"
        );
        true
    }
    #[cfg(not(windows))]
    {
        is_available()
    }
}

#[test]
fn windows_icu_version_and_availability() {
    if !require_icu() {
        assert_eq!(try_icu_version(), Err(IcuError::Unavailable));
        assert!(icu_version().is_empty());
        assert_eq!(tzdata_version(), Err(IcuError::Unavailable));
        assert_eq!(default_locale(), Err(IcuError::Unavailable));
        assert_eq!(TimeZone::local(), Err(IcuError::Unavailable));
        assert_eq!(TimeZone::from_iana("UTC"), Err(IcuError::Unavailable));
        assert_eq!(canonical_timezone_id("UTC"), None);
        assert!(available_timezones().is_empty());
        assert_eq!(canonicalize_locale("en-US"), Err(IcuError::Unavailable));
        assert!(Collator::new("en-US", &CollatorOptions::default()).is_err());
        return;
    }
    let ver = icu_version();
    let try_ver = try_icu_version().expect("try_icu_version should succeed");
    assert_eq!(ver, try_ver);
    assert!(!ver.is_empty());
    let major: u32 = ver
        .split('.')
        .next()
        .expect("version should have major component")
        .parse()
        .expect("major version should be numeric");
    assert!(major >= 66, "expected modern ICU version, got {ver}");

    let tz_ver = tzdata_version().expect("tzdata_version should succeed");
    assert!(!tz_ver.is_empty());
    let def_loc = default_locale().expect("default_locale should succeed");
    assert!(!def_loc.is_empty());
    println!("Detected ICU version: {ver}, TZDB: {tz_ver}, default locale: {def_loc}");
}

#[test]
fn timezone_local_and_iana_zones_and_historical_dst() {
    if !require_icu() {
        return;
    }
    // Local host timezone (in-process, zero child processes).
    let local = TimeZone::local().expect("TimeZone::local should succeed");
    assert!(!local.id().is_empty());
    let jan_2024 = utc_ms(2024, 1, 15, 12, 0, 0);
    let jul_2024 = utc_ms(2024, 7, 15, 12, 0, 0);
    let local_off = local.offset_for_utc_ms(jan_2024);
    assert!(local_off.is_finite());
    assert!(local_off.abs() <= 14.0 * MS_PER_HOUR);
    let local_name = local.display_name(jan_2024, "en-US");
    assert!(local_name.is_some());
    println!(
        "Detected local timezone: {} (Jan offset = {}h, name = {:?})",
        local.id(),
        local_off / MS_PER_HOUR,
        local_name
    );

    // UTC
    let utc = TimeZone::from_iana("UTC").expect("UTC should open");
    assert_eq!(utc.offset_for_utc_ms(jan_2024), 0.0);
    assert_eq!(utc.offset_for_utc_ms(jul_2024), 0.0);
    assert_eq!(utc.is_daylight_time(jul_2024), Some(false));
    let utc_name = utc
        .display_name(jan_2024, "en-US")
        .expect("UTC display name");
    assert!(
        utc_name.contains("Universal") || utc_name.contains("UTC"),
        "unexpected UTC display name: {utc_name}"
    );

    // America/New_York: winter -5h, summer -4h, display names, historical DST
    let ny = TimeZone::from_iana("America/New_York").expect("America/New_York should open");
    assert_eq!(ny.id(), "America/New_York");
    assert_eq!(ny.offset_for_utc_ms(jan_2024), -5.0 * MS_PER_HOUR);
    assert_eq!(ny.offset_for_utc_ms(jul_2024), -4.0 * MS_PER_HOUR);
    assert_eq!(ny.is_daylight_time(jan_2024), Some(false));
    assert_eq!(ny.is_daylight_time(jul_2024), Some(true));
    assert_eq!(
        ny.display_name(jan_2024, "en-US").as_deref(),
        Some("Eastern Standard Time")
    );
    assert_eq!(
        ny.display_name(jul_2024, "en-US").as_deref(),
        Some("Eastern Daylight Time")
    );
    assert_eq!(
        ny.name_for_utc(jan_2024).as_deref(),
        Some("Eastern Standard Time")
    );
    assert_eq!(
        ny.display_name_with_style(jan_2024, "en-US", true)
            .as_deref(),
        Some("EST")
    );
    assert_eq!(
        ny.display_name_with_style(jul_2024, "en-US", true)
            .as_deref(),
        Some("EDT")
    );

    // Historical DST law change in America/New_York:
    // - 2006-03-15 was standard time (-5h) before the 2007 Energy Policy Act moved DST to March
    // - 2007-03-15 was daylight time (-4h)
    // - 1974-02-01 was daylight time (-4h) during the 1974 US oil-crisis year-round DST!
    assert_eq!(
        ny.offset_for_utc_ms(utc_ms(2006, 3, 15, 12, 0, 0)),
        -5.0 * MS_PER_HOUR
    );
    assert_eq!(
        ny.offset_for_utc_ms(utc_ms(2007, 3, 15, 12, 0, 0)),
        -4.0 * MS_PER_HOUR
    );
    assert_eq!(
        ny.offset_for_utc_ms(utc_ms(1974, 2, 1, 12, 0, 0)),
        -4.0 * MS_PER_HOUR
    );

    // Local-to-UTC disambiguation around America/New_York 2024 transitions:
    // Spring forward 2024-03-10 02:00 -> 03:00 (02:30 skipped -> pre-transition -5h)
    let ny_spring_gap = utc_ms(2024, 3, 10, 2, 30, 0);
    assert_eq!(ny.offset_for_local_ms(ny_spring_gap), -5.0 * MS_PER_HOUR);
    // Fall back 2024-11-03 02:00 -> 01:00 (01:30 repeated -> earlier/pre-transition -4h)
    let ny_fall_repeat = utc_ms(2024, 11, 3, 1, 30, 0);
    assert_eq!(ny.offset_for_local_ms(ny_fall_repeat), -4.0 * MS_PER_HOUR);

    // Asia/Kolkata (+05:30, no DST) & legacy alias Asia/Calcutta resolve to the same canonical zone
    let kolkata = TimeZone::from_iana("Asia/Kolkata").expect("Asia/Kolkata should open");
    let calcutta = TimeZone::from_iana("Asia/Calcutta").expect("Asia/Calcutta link should open");
    assert_eq!(kolkata, calcutta);
    assert_eq!(
        kolkata.offset_for_utc_ms(jan_2024),
        5.0 * MS_PER_HOUR + 30.0 * MS_PER_MIN
    );
    assert_eq!(
        kolkata.offset_for_utc_ms(jul_2024),
        5.0 * MS_PER_HOUR + 30.0 * MS_PER_MIN
    );
    assert_eq!(kolkata.is_daylight_time(jul_2024), Some(false));

    // Australia/Lord_Howe (+10:30 winter / +11:00 summer — 30-minute DST!)
    let lord_howe =
        TimeZone::from_iana("Australia/Lord_Howe").expect("Australia/Lord_Howe should open");
    assert_eq!(
        lord_howe.offset_for_utc_ms(jul_2024),
        10.0 * MS_PER_HOUR + 30.0 * MS_PER_MIN
    );
    assert_eq!(lord_howe.is_daylight_time(jul_2024), Some(false));
    assert_eq!(lord_howe.offset_for_utc_ms(jan_2024), 11.0 * MS_PER_HOUR);
    assert_eq!(lord_howe.is_daylight_time(jan_2024), Some(true));

    // Europe/London (0h winter / +1h summer + 1969 British Standard Time experiment +1h in winter)
    let london = TimeZone::from_iana("Europe/London").expect("Europe/London should open");
    assert_eq!(london.offset_for_utc_ms(jan_2024), 0.0);
    assert_eq!(london.offset_for_utc_ms(jul_2024), MS_PER_HOUR);
    assert_eq!(
        london.offset_for_utc_ms(utc_ms(1969, 1, 15, 12, 0, 0)),
        MS_PER_HOUR
    );

    // Canonical ID & enumeration
    assert_eq!(
        canonical_timezone_id("US/Eastern").as_deref(),
        Some("America/New_York")
    );
    assert_eq!(
        canonical_timezone_id("Asia/Kolkata"),
        canonical_timezone_id("Asia/Calcutta")
    );
    assert!(canonical_timezone_id("Asia/Kolkata").is_some());
    assert_eq!(canonical_timezone_id("Invalid/Not_A_Zone"), None);
    assert_eq!(
        TimeZone::from_iana("Invalid/Not_A_Zone").unwrap_err(),
        IcuError::InvalidTimeZone
    );

    let zones = available_timezones();
    assert!(
        zones.len() > 300,
        "expected >300 canonical zones, got {}",
        zones.len()
    );
    assert!(zones.iter().any(|z| z == "America/New_York"));
    assert!(zones.iter().any(|z| z == "Australia/Lord_Howe"));
    assert!(zones.iter().any(|z| z == "Europe/London"));
    assert!(zones.iter().any(|z| z == "Asia/Tokyo"));

    let all_zones = try_available_timezones(false).expect("all zones should enumerate");
    assert!(all_zones.len() >= zones.len());
    assert!(all_zones.iter().any(|z| z == "Asia/Kolkata"));
    assert!(all_zones.iter().any(|z| z == "UTC"));
}

#[test]
fn locale_canonicalization_likely_subtags_and_display_names() {
    if !require_icu() {
        return;
    }
    assert_eq!(canonicalize_locale("en-us").unwrap(), "en-US");
    assert_eq!(canonicalize_locale("zh-hant-tw").unwrap(), "zh-Hant-TW");
    assert_eq!(canonicalize_locale("SR-CYRL-RS").unwrap(), "sr-Cyrl-RS");
    assert_eq!(
        canonicalize_locale("en-u-ca-gregory").unwrap(),
        "en-u-ca-gregory"
    );
    assert_eq!(canonicalize_locale("und").unwrap(), "und");

    assert_eq!(maximize_locale("en").unwrap(), "en-Latn-US");
    assert_eq!(maximize_locale("zh").unwrap(), "zh-Hans-CN");
    assert_eq!(maximize_locale("fr").unwrap(), "fr-Latn-FR");

    assert_eq!(minimize_locale("en-Latn-US").unwrap(), "en");
    assert_eq!(minimize_locale("zh-Hans-CN").unwrap(), "zh");
    assert_eq!(minimize_locale("en-Latn-GB").unwrap(), "en-GB");

    // Display names across kinds and locales
    assert_eq!(
        display_name("en-US", DisplayNameKind::Language, "fr")
            .unwrap()
            .as_deref(),
        Some("French")
    );
    assert_eq!(
        display_name("de-DE", DisplayNameKind::Language, "fr")
            .unwrap()
            .as_deref(),
        Some("Französisch")
    );
    assert_eq!(
        display_name("en-US", DisplayNameKind::Region, "JP")
            .unwrap()
            .as_deref(),
        Some("Japan")
    );
    assert_eq!(
        display_name("de-DE", DisplayNameKind::Region, "US")
            .unwrap()
            .as_deref(),
        Some("Vereinigte Staaten")
    );
    assert_eq!(
        display_name("en-US", DisplayNameKind::Script, "Cyrl")
            .unwrap()
            .as_deref(),
        Some("Cyrillic")
    );
    assert_eq!(
        display_name("en-US", DisplayNameKind::Currency, "USD")
            .unwrap()
            .as_deref(),
        Some("US Dollar")
    );
    assert_eq!(
        display_name("en-US", DisplayNameKind::Currency, "EUR")
            .unwrap()
            .as_deref(),
        Some("Euro")
    );
    assert_eq!(
        display_name("en-US", DisplayNameKind::Calendar, "gregory")
            .unwrap()
            .as_deref(),
        Some("Gregorian Calendar")
    );

    // Dialect vs Standard language display (note: Windows' System32 icudtl.dat
    // may render compound tags uniformly as standard names like "Chinese (Traditional)").
    let dialect = display_name_with_options(
        "en-US",
        DisplayNameKind::Language,
        "zh-Hant",
        &DisplayNameOptions {
            language_display: LanguageDisplay::Dialect,
            ..Default::default()
        },
    )
    .unwrap();
    let standard = display_name_with_options(
        "en-US",
        DisplayNameKind::Language,
        "zh-Hant",
        &DisplayNameOptions {
            language_display: LanguageDisplay::Standard,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        matches!(
            dialect.as_deref(),
            Some("Traditional Chinese" | "Chinese (Traditional)" | "Chinese, Traditional")
        ),
        "unexpected dialect display name: {dialect:?}"
    );
    assert!(
        matches!(
            standard.as_deref(),
            Some("Chinese (Traditional)" | "Chinese, Traditional")
        ),
        "unexpected standard display name: {standard:?}"
    );

    // Key-value display name & DisplayNames wrapper
    let kv = display_key_value_name(
        "en-US",
        "calendar",
        "japanese",
        &DisplayNameOptions::default(),
    )
    .unwrap();
    assert_eq!(kv.as_deref(), Some("Japanese Calendar"));

    let dn = DisplayNames::new(
        "en-us",
        DisplayNameKind::Region,
        DisplayNameOptions {
            fallback: DisplayNameFallback::None,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(dn.locale(), "en-US");
    assert_eq!(dn.of("CA").unwrap().as_deref(), Some("Canada"));
    // Unknown region with Fallback::None -> Ok(None)
    assert_eq!(dn.of("ZZ").unwrap().as_deref(), Some("Unknown Region"));
    assert_eq!(dn.of("QX").unwrap(), None);

    let dn_code = DisplayNames::new(
        "en-US",
        DisplayNameKind::Region,
        DisplayNameOptions {
            fallback: DisplayNameFallback::Code,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(dn_code.of("QX").unwrap().as_deref(), Some("QX"));
}

#[test]
fn collator_options_and_locales() {
    if !require_icu() {
        return;
    }
    // Sensitivity::Base — case and accents ignored
    let base = Collator::new(
        "en-US",
        &CollatorOptions {
            sensitivity: Sensitivity::Base,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(base.compare("a", "A"), Ordering::Equal);
    assert_eq!(base.compare("a", "á"), Ordering::Equal);
    assert_eq!(base.compare("a", "b"), Ordering::Less);

    // Sensitivity::Accent — accents differ, case ignored
    let accent = Collator::new(
        "en-US",
        &CollatorOptions {
            sensitivity: Sensitivity::Accent,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(accent.compare("a", "A"), Ordering::Equal);
    assert_ne!(accent.compare("a", "á"), Ordering::Equal);

    // Sensitivity::Case — case differs, accents ignored
    let case_only = Collator::new(
        "en-US",
        &CollatorOptions {
            sensitivity: Sensitivity::Case,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(case_only.compare("a", "á"), Ordering::Equal);
    assert_ne!(case_only.compare("a", "A"), Ordering::Equal);

    // Numeric collation: "file2" < "file10"
    let numeric = Collator::new(
        "en-US",
        &CollatorOptions {
            numeric: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(numeric.compare("file2", "file10"), Ordering::Less);
    assert_eq!(numeric.compare("item100", "item20"), Ordering::Greater);

    // Ignore punctuation
    let ignore_punct = Collator::new(
        "en-US",
        &CollatorOptions {
            ignore_punctuation: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(ignore_punct.compare("a-b", "ab"), Ordering::Equal);

    // CaseFirst: Upper vs Lower
    let upper_first = Collator::new(
        "en-US",
        &CollatorOptions {
            case_first: CaseFirst::Upper,
            ..Default::default()
        },
    )
    .unwrap();
    let lower_first = Collator::new(
        "en-US",
        &CollatorOptions {
            case_first: CaseFirst::Lower,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(upper_first.compare("A", "a"), Ordering::Less);
    assert_eq!(lower_first.compare("a", "A"), Ordering::Less);

    // Swedish vs German: in Swedish "ä" sorts AFTER "z"; in German "ä" sorts BEFORE "z"
    let sv = Collator::new("sv-SE", &CollatorOptions::default()).unwrap();
    let de = Collator::new("de-DE", &CollatorOptions::default()).unwrap();
    assert_eq!(sv.compare("ä", "z"), Ordering::Greater);
    assert_eq!(de.compare("ä", "z"), Ordering::Less);

    // German phonebook collation: "ä" sorts like "ae" (between "ad" and "af")
    let de_phone = Collator::new("de-DE-u-co-phonebk", &CollatorOptions::default()).unwrap();
    assert_eq!(de_phone.compare("ad", "ä"), Ordering::Less);
    assert_eq!(de_phone.compare("ä", "af"), Ordering::Less);

    // French backward secondary weights: "côte" < "coté" in fr-CA (traditional French)
    // and canonical equivalence (NFC == NFD) in fr-FR
    let fr = Collator::new("fr-FR", &CollatorOptions::default()).unwrap();
    assert_eq!(fr.compare("e\u{0301}", "\u{00e9}"), Ordering::Equal);
    let fr_ca = Collator::new("fr-CA", &CollatorOptions::default()).unwrap();
    assert_eq!(fr_ca.compare("côte", "coté"), Ordering::Less);

    // UTF-16 comparison including lone surrogates (never panics)
    let lone_a = [0x0061u16, 0xD800u16];
    let lone_b = [0x0062u16, 0xD800u16];
    assert_eq!(base.compare_utf16(&lone_a, &lone_b), Ordering::Less);
}

#[test]
fn number_formatter_styles_and_parts() {
    if !require_icu() {
        return;
    }
    // Decimal en-US vs de-DE
    let en_dec = NumberFormatter::new("en-US", &NumberFormatOptions::default()).unwrap();
    let de_dec = NumberFormatter::new("de-DE", &NumberFormatOptions::default()).unwrap();
    assert_eq!(en_dec.format_f64(1_234_567.89).unwrap(), "1,234,567.89");
    assert_eq!(de_dec.format_f64(1_234_567.89).unwrap(), "1.234.567,89");

    // Currency USD & accounting negative
    let usd = NumberFormatter::new(
        "en-US",
        &NumberFormatOptions {
            style: NumberStyle::Currency {
                code: "USD".to_string(),
                display: CurrencyDisplay::Symbol,
                sign: CurrencySign::Standard,
            },
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(usd.format_f64(1234.5).unwrap(), "$1,234.50");
    assert_eq!(usd.format_f64(-1234.5).unwrap(), "-$1,234.50");

    let usd_acct = NumberFormatter::new(
        "en-US",
        &NumberFormatOptions {
            style: NumberStyle::Currency {
                code: "USD".to_string(),
                display: CurrencyDisplay::Symbol,
                sign: CurrencySign::Accounting,
            },
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(usd_acct.format_f64(-1234.5).unwrap(), "($1,234.50)");

    // Currency de-DE EUR
    let de_eur = NumberFormatter::new(
        "de-DE",
        &NumberFormatOptions {
            style: NumberStyle::Currency {
                code: "EUR".to_string(),
                display: CurrencyDisplay::Symbol,
                sign: CurrencySign::Standard,
            },
            ..Default::default()
        },
    )
    .unwrap();
    let formatted_eur = de_eur.format_f64(1234.5).unwrap();
    assert!(formatted_eur.contains("1.234,50") && formatted_eur.contains('€'));

    // Percent (ECMA-402 scale/100: 0.256 -> "25.6%")
    let pct = NumberFormatter::new(
        "en-US",
        &NumberFormatOptions {
            style: NumberStyle::Percent,
            minimum_fraction_digits: Some(1),
            maximum_fraction_digits: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(pct.format_f64(0.256).unwrap(), "25.6%");

    // Compact notation
    let compact_short = NumberFormatter::new(
        "en-US",
        &NumberFormatOptions {
            notation: Notation::Compact(CompactDisplay::Short),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(compact_short.format_f64(1_500_000.0).unwrap(), "1.5M");

    let compact_long = NumberFormatter::new(
        "en-US",
        &NumberFormatOptions {
            notation: Notation::Compact(CompactDisplay::Long),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(compact_long.format_f64(1_500_000.0).unwrap(), "1.5 million");

    // SignDisplay & UseGrouping & fraction/integer digits
    let custom = NumberFormatter::new(
        "en-US",
        &NumberFormatOptions {
            sign_display: SignDisplay::Always,
            use_grouping: UseGrouping::False,
            minimum_integer_digits: Some(4),
            minimum_fraction_digits: Some(2),
            maximum_fraction_digits: Some(2),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(custom.format_f64(42.5).unwrap(), "+0042.50");

    // format_to_parts: verify exact ECMA-402 parts & exact concatenation
    let parts = usd.format_f64_to_parts(-1234.56).unwrap();
    assert_eq!(parts.text, "-$1,234.56");
    let joined: String = parts.parts.iter().map(|p| p.value.as_str()).collect();
    assert_eq!(joined, parts.text);
    let pairs: Vec<(NumberPartKind, &str)> = parts
        .parts
        .iter()
        .map(|p| (p.kind, p.value.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            (NumberPartKind::MinusSign, "-"),
            (NumberPartKind::Currency, "$"),
            (NumberPartKind::Integer, "1"),
            (NumberPartKind::Group, ","),
            (NumberPartKind::Integer, "234"),
            (NumberPartKind::Decimal, "."),
            (NumberPartKind::Fraction, "56"),
        ]
    );

    // Compact parts
    let compact_parts = compact_short.format_f64_to_parts(1_500_000.0).unwrap();
    assert!(
        compact_parts
            .parts
            .iter()
            .any(|p| p.kind == NumberPartKind::Compact && p.value == "M")
    );

    // NaN & Infinity
    let nan_parts = en_dec.format_f64_to_parts(f64::NAN).unwrap();
    assert!(
        nan_parts
            .parts
            .iter()
            .any(|p| p.kind == NumberPartKind::Nan)
    );
    let inf_parts = en_dec.format_f64_to_parts(f64::NEG_INFINITY).unwrap();
    assert!(
        inf_parts
            .parts
            .iter()
            .any(|p| p.kind == NumberPartKind::MinusSign)
    );
    assert!(
        inf_parts
            .parts
            .iter()
            .any(|p| p.kind == NumberPartKind::Infinity)
    );

    // format_i64 & exact format_decimal (BigInt-scale precision!)
    assert_eq!(en_dec.format_i64(9_876_543_210).unwrap(), "9,876,543,210");
    assert_eq!(
        en_dec.format_decimal("1234567890123456789012345").unwrap(),
        "1,234,567,890,123,456,789,012,345"
    );
}

#[test]
fn plural_rules_cardinal_and_ordinal_across_locales() {
    if !require_icu() {
        return;
    }
    // English cardinal
    let en_card = PluralRules::new("en", PluralType::Cardinal).unwrap();
    assert_eq!(en_card.select(0.0), PluralCategory::Other);
    assert_eq!(en_card.select(1.0), PluralCategory::One);
    assert_eq!(en_card.select(2.0), PluralCategory::Other);
    assert_eq!(en_card.select(1.5), PluralCategory::Other);
    assert_eq!(en_card.select(f64::NAN), PluralCategory::Other);
    assert_eq!(en_card.select(1.0).as_str(), "one");

    // English ordinal: 1st, 2nd, 3rd, 4th, 11th, 21st, 22nd, 23rd
    let en_ord = PluralRules::new("en", PluralType::Ordinal).unwrap();
    assert_eq!(en_ord.select(1.0), PluralCategory::One);
    assert_eq!(en_ord.select(2.0), PluralCategory::Two);
    assert_eq!(en_ord.select(3.0), PluralCategory::Few);
    assert_eq!(en_ord.select(4.0), PluralCategory::Other);
    assert_eq!(en_ord.select(11.0), PluralCategory::Other);
    assert_eq!(en_ord.select(21.0), PluralCategory::One);
    assert_eq!(en_ord.select(22.0), PluralCategory::Two);
    assert_eq!(en_ord.select(23.0), PluralCategory::Few);

    // Russian cardinal: one (1, 21), few (2..4, 22..24), many (0, 5..20, 25..30), other (1.5)
    let ru_card = PluralRules::new("ru", PluralType::Cardinal).unwrap();
    assert_eq!(ru_card.select(1.0), PluralCategory::One);
    assert_eq!(ru_card.select(2.0), PluralCategory::Few);
    assert_eq!(ru_card.select(5.0), PluralCategory::Many);
    assert_eq!(ru_card.select(11.0), PluralCategory::Many);
    assert_eq!(ru_card.select(21.0), PluralCategory::One);
    assert_eq!(ru_card.select(22.0), PluralCategory::Few);
    assert_eq!(ru_card.select(1.5), PluralCategory::Other);

    // Arabic cardinal: all 6 CLDR categories!
    let ar_card = PluralRules::new("ar", PluralType::Cardinal).unwrap();
    assert_eq!(ar_card.select(0.0), PluralCategory::Zero);
    assert_eq!(ar_card.select(1.0), PluralCategory::One);
    assert_eq!(ar_card.select(2.0), PluralCategory::Two);
    assert_eq!(ar_card.select(3.0), PluralCategory::Few);
    assert_eq!(ar_card.select(11.0), PluralCategory::Many);
    assert_eq!(ar_card.select(100.0), PluralCategory::Other);
}

#[test]
fn list_formatter_locales_styles_and_parts() {
    if !require_icu() {
        return;
    }
    let en_and = ListFormatter::new("en-US", ListType::Conjunction, ListStyle::Long).unwrap();
    assert_eq!(en_and.format(&["A", "B", "C"]).unwrap(), "A, B, and C");
    assert_eq!(en_and.format(&["A", "B"]).unwrap(), "A and B");
    assert_eq!(en_and.format(&["A"]).unwrap(), "A");
    let empty: [&str; 0] = [];
    assert_eq!(en_and.format(&empty).unwrap(), "");

    let de_and = ListFormatter::new("de-DE", ListType::Conjunction, ListStyle::Long).unwrap();
    assert_eq!(de_and.format(&["A", "B", "C"]).unwrap(), "A, B und C");

    let en_or = ListFormatter::new("en-US", ListType::Disjunction, ListStyle::Long).unwrap();
    assert_eq!(en_or.format(&["A", "B", "C"]).unwrap(), "A, B, or C");

    let en_unit = ListFormatter::new("en-US", ListType::Unit, ListStyle::Short).unwrap();
    assert_eq!(en_unit.format(&["3 ft", "4 in"]).unwrap(), "3 ft, 4 in");

    let parts = en_and.format_to_parts(&["A", "B", "C"]).unwrap();
    assert_eq!(parts.text, "A, B, and C");
    let pairs: Vec<(ListPartKind, &str)> = parts
        .parts
        .iter()
        .map(|p| (p.kind, p.value.as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            (ListPartKind::Element, "A"),
            (ListPartKind::Literal, ", "),
            (ListPartKind::Element, "B"),
            (ListPartKind::Literal, ", and "),
            (ListPartKind::Element, "C"),
        ]
    );
}

#[test]
fn datetime_formatter_timezones_skeletons_styles_and_parts() {
    if !require_icu() {
        return;
    }
    // Fixed instant: 2024-07-04T18:30:00Z
    // - UTC:              2024-07-04 18:30
    // - America/New_York: 2024-07-04 14:30 (EDT = UTC-4)
    // - Asia/Tokyo:       2024-07-05 03:30 (JST = UTC+9)
    let instant = utc_ms(2024, 7, 4, 18, 30, 0);

    let fmt_utc = DateTimeFormatter::from_pattern("en-US", "UTC", "yyyy-MM-dd HH:mm").unwrap();
    let fmt_ny =
        DateTimeFormatter::from_pattern("en-US", "America/New_York", "yyyy-MM-dd HH:mm").unwrap();
    let fmt_tokyo =
        DateTimeFormatter::from_pattern("en-US", "Asia/Tokyo", "yyyy-MM-dd HH:mm").unwrap();

    assert_eq!(fmt_utc.format(instant).unwrap(), "2024-07-04 18:30");
    assert_eq!(fmt_ny.format(instant).unwrap(), "2024-07-04 14:30");
    assert_eq!(fmt_tokyo.format(instant).unwrap(), "2024-07-05 03:30");

    // Skeleton-based locale pattern resolution (udatpg_getBestPattern + udat_open)
    let skel_en = DateTimeFormatter::from_skeleton("en-US", "America/New_York", "yMMMd").unwrap();
    let skel_de = DateTimeFormatter::from_skeleton("de-DE", "America/New_York", "yMMMd").unwrap();
    assert_eq!(skel_en.format(instant).unwrap(), "Jul 4, 2024");
    assert_eq!(skel_de.format(instant).unwrap(), "4. Juli 2024");

    // Styles + format_to_parts
    let styled = DateTimeFormatter::from_styles(
        "en-US",
        "America/New_York",
        DateTimeStyle::Long,
        DateTimeStyle::Long,
    )
    .unwrap();
    let parts = styled.format_to_parts(instant).unwrap();
    let joined: String = parts.parts.iter().map(|p| p.value.as_str()).collect();
    assert_eq!(joined, parts.text);
    assert!(
        parts
            .parts
            .iter()
            .any(|p| p.kind == DateTimePartKind::Year && p.value == "2024")
    );
    assert!(
        parts
            .parts
            .iter()
            .any(|p| p.kind == DateTimePartKind::Month && p.value == "July")
    );
    assert!(
        parts
            .parts
            .iter()
            .any(|p| p.kind == DateTimePartKind::Day && p.value == "4")
    );
    assert!(
        parts
            .parts
            .iter()
            .any(|p| p.kind == DateTimePartKind::TimeZoneName && p.value == "EDT")
    );
}

#[test]
fn relative_time_formatter_and_parts() {
    if !require_icu() {
        return;
    }
    let en_auto =
        RelativeTimeFormatter::new("en-US", RelativeTimeStyle::Long, RelativeTimeNumeric::Auto)
            .unwrap();
    assert_eq!(
        en_auto.format(-1.0, RelativeTimeUnit::Day).unwrap(),
        "yesterday"
    );
    assert_eq!(
        en_auto.format(1.0, RelativeTimeUnit::Day).unwrap(),
        "tomorrow"
    );
    assert_eq!(
        en_auto.format(2.0, RelativeTimeUnit::Day).unwrap(),
        "in 2 days"
    );

    let en_always = RelativeTimeFormatter::new(
        "en-US",
        RelativeTimeStyle::Long,
        RelativeTimeNumeric::Always,
    )
    .unwrap();
    assert_eq!(
        en_always.format(-1.0, RelativeTimeUnit::Day).unwrap(),
        "1 day ago"
    );

    let de_auto =
        RelativeTimeFormatter::new("de-DE", RelativeTimeStyle::Long, RelativeTimeNumeric::Auto)
            .unwrap();
    assert_eq!(
        de_auto.format(-1.0, RelativeTimeUnit::Day).unwrap(),
        "gestern"
    );

    let parts = en_always
        .format_to_parts(5.0, RelativeTimeUnit::Minute)
        .unwrap();
    assert_eq!(parts.text, "in 5 minutes");
    let joined: String = parts.parts.iter().map(|p| p.value.as_str()).collect();
    assert_eq!(joined, parts.text);
    assert!(parts.parts.iter().any(|p| {
        p.kind == NumberPartKind::Integer
            && p.value == "5"
            && p.unit == Some(RelativeTimeUnit::Minute)
    }));
    assert!(
        parts
            .parts
            .iter()
            .any(|p| { p.kind == NumberPartKind::Literal && p.unit.is_none() })
    );
}

#[test]
fn segmenter_grapheme_word_and_sentence() {
    if !require_icu() {
        return;
    }
    // Grapheme: ZWJ emoji family is 1 grapheme cluster!
    let grapheme = Segmenter::new("en-US", Granularity::Grapheme).unwrap();
    let family = "👨‍👩‍👧‍👦";
    let family_segs = grapheme.segment(family).unwrap();
    assert_eq!(
        family_segs.len(),
        1,
        "ZWJ emoji should be 1 grapheme: {family_segs:?}"
    );
    assert_eq!(family_segs[0].text, family);
    assert_eq!(family_segs[0].byte_start, 0);
    assert_eq!(family_segs[0].byte_end, family.len());
    assert_eq!(family_segs[0].utf16_start, 0);
    assert_eq!(family_segs[0].utf16_end, family.encode_utf16().count());
    assert_eq!(family_segs[0].is_word_like, None);

    // Mixed ASCII + ZWJ emoji + combining accent
    let mixed = "a👨‍👩‍👧‍👦e\u{0301}🇺🇸";
    let mixed_segs = grapheme.segment(mixed).unwrap();
    let texts: Vec<&str> = mixed_segs.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(texts, vec!["a", "👨‍👩‍👧‍👦", "e\u{0301}", "🇺🇸"]);
    // Verify contiguous byte and UTF-16 offsets covering the entire string
    let mut b = 0;
    let mut u = 0;
    for seg in &mixed_segs {
        assert_eq!(seg.byte_start, b);
        assert_eq!(seg.utf16_start, u);
        assert_eq!(&mixed[seg.byte_start..seg.byte_end], seg.text);
        b = seg.byte_end;
        u = seg.utf16_end;
    }
    assert_eq!(b, mixed.len());
    assert_eq!(u, mixed.encode_utf16().count());

    // Word segmentation with `is_word_like`
    let word = Segmenter::new("en-US", Granularity::Word).unwrap();
    let word_segs = word.segment("Hello, world! 42").unwrap();
    let word_like: Vec<&str> = word_segs
        .iter()
        .filter(|s| s.is_word_like == Some(true))
        .map(|s| s.text.as_str())
        .collect();
    let non_word: Vec<&str> = word_segs
        .iter()
        .filter(|s| s.is_word_like == Some(false))
        .map(|s| s.text.as_str())
        .collect();
    assert_eq!(word_like, vec!["Hello", "world", "42"]);
    assert!(non_word.contains(&","));
    assert!(non_word.contains(&"!"));

    // Sentence segmentation
    let sentence = Segmenter::new("en-US", Granularity::Sentence).unwrap();
    let sent_segs = sentence.segment("Hello world. How are you? Fine!").unwrap();
    assert_eq!(sent_segs.len(), 3, "expected 3 sentences: {sent_segs:?}");
    assert_eq!(sent_segs[0].text.trim(), "Hello world.");
    assert_eq!(sent_segs[1].text.trim(), "How are you?");
    assert_eq!(sent_segs[2].text.trim(), "Fine!");
}

#[test]
fn handles_are_thread_safe_under_concurrent_use() {
    if !require_icu() {
        return;
    }
    let tz = TimeZone::from_iana("America/New_York").unwrap();
    let coll = Collator::new(
        "en-US",
        &CollatorOptions {
            numeric: true,
            ..Default::default()
        },
    )
    .unwrap();
    let nf = NumberFormatter::new("en-US", &NumberFormatOptions::default()).unwrap();
    let pr = PluralRules::new("en", PluralType::Ordinal).unwrap();
    let lf = ListFormatter::new("en-US", ListType::Conjunction, ListStyle::Long).unwrap();
    let dtf =
        DateTimeFormatter::from_pattern("en-US", "America/New_York", "yyyy-MM-dd HH:mm").unwrap();
    let rtf =
        RelativeTimeFormatter::new("en-US", RelativeTimeStyle::Long, RelativeTimeNumeric::Auto)
            .unwrap();
    let seg = Segmenter::new("en-US", Granularity::Grapheme).unwrap();

    let jan = utc_ms(2024, 1, 15, 12, 0, 0);
    let jul = utc_ms(2024, 7, 15, 12, 0, 0);

    std::thread::scope(|s| {
        for tid in 0..4 {
            let tz = &tz;
            let coll = &coll;
            let nf = &nf;
            let pr = &pr;
            let lf = &lf;
            let dtf = &dtf;
            let rtf = &rtf;
            let seg = &seg;
            s.spawn(move || {
                for i in 0..50 {
                    let instant = if (i + tid) % 2 == 0 { jan } else { jul };
                    let expected_off = if (i + tid) % 2 == 0 {
                        -5.0 * MS_PER_HOUR
                    } else {
                        -4.0 * MS_PER_HOUR
                    };
                    assert_eq!(tz.offset_for_utc_ms(instant), expected_off);
                    assert_eq!(coll.compare("file2", "file10"), Ordering::Less);
                    assert_eq!(nf.format_f64(1234.5).unwrap(), "1,234.5");
                    assert_eq!(pr.select(3.0), PluralCategory::Few);
                    assert_eq!(lf.format(&["A", "B", "C"]).unwrap(), "A, B, and C");
                    let formatted = dtf.format(instant).unwrap();
                    assert!(formatted.starts_with("2024-"));
                    assert_eq!(
                        rtf.format(-1.0, RelativeTimeUnit::Day).unwrap(),
                        "yesterday"
                    );
                    assert_eq!(seg.segment("👨‍👩‍👧‍👦!").unwrap().len(), 2);
                }
            });
        }
    });
}

#[test]
fn hostile_inputs_never_panic() {
    if !require_icu() {
        return;
    }
    let huge_100k = "a".repeat(100_000);
    let huge_subtags = "en-".repeat(40_000);

    // Empty, NUL, non-ASCII, and 100 KB invalid locale tags
    for bad_locale in [
        "",
        "\0",
        "en\0US",
        "en_US",
        "en-",
        "123",
        "日本語",
        huge_100k.as_str(),
        huge_subtags.as_str(),
    ] {
        assert_eq!(
            canonicalize_locale(bad_locale).unwrap_err(),
            IcuError::InvalidLocale,
            "expected InvalidLocale for len={}",
            bad_locale.len()
        );
        assert_eq!(
            maximize_locale(bad_locale).unwrap_err(),
            IcuError::InvalidLocale
        );
        assert_eq!(
            minimize_locale(bad_locale).unwrap_err(),
            IcuError::InvalidLocale
        );
        assert!(Collator::new(bad_locale, &CollatorOptions::default()).is_err());
        assert!(NumberFormatter::new(bad_locale, &NumberFormatOptions::default()).is_err());
        assert!(PluralRules::new(bad_locale, PluralType::Cardinal).is_err());
        assert!(ListFormatter::new(bad_locale, ListType::Conjunction, ListStyle::Long).is_err());
        assert!(DateTimeFormatter::from_skeleton(bad_locale, "UTC", "yMd").is_err());
        assert!(
            RelativeTimeFormatter::new(
                bad_locale,
                RelativeTimeStyle::Long,
                RelativeTimeNumeric::Auto
            )
            .is_err()
        );
        assert!(Segmenter::new(bad_locale, Granularity::Grapheme).is_err());
        assert!(display_name(bad_locale, DisplayNameKind::Region, "US").is_err());
    }

    // Empty, NUL, and 100 KB invalid timezone IDs
    for bad_tz in ["", "\0", "UTC\0", "Not/Real", huge_100k.as_str()] {
        assert_eq!(
            TimeZone::from_iana(bad_tz).unwrap_err(),
            IcuError::InvalidTimeZone
        );
        assert_eq!(canonical_timezone_id(bad_tz), None);
        assert!(DateTimeFormatter::from_skeleton("en-US", bad_tz, "yMd").is_err());
    }

    // Invalid skeletons / currency codes / styles
    assert!(NumberFormatter::from_skeleton("en-US", "not-a-valid-skeleton-token").is_err());
    assert!(NumberFormatter::from_skeleton("en-US", "currency/US\0").is_err());
    assert!(NumberFormatter::from_skeleton("en-US", &huge_100k).is_err());
    assert!(DateTimeFormatter::from_skeleton("en-US", "UTC", "").is_err());
    assert!(DateTimeFormatter::from_skeleton("en-US", "UTC", "yMd\0").is_err());
    assert!(DateTimeFormatter::from_skeleton("en-US", "UTC", &huge_100k).is_err());
    assert!(
        DateTimeFormatter::from_styles("en-US", "UTC", DateTimeStyle::None, DateTimeStyle::None)
            .is_err()
    );
    assert!(display_name("en-US", DisplayNameKind::Region, "").is_err());
    assert!(display_name("en-US", DisplayNameKind::Region, "U\0S").is_err());
    assert!(display_name("en-US", DisplayNameKind::Currency, "US").is_err());
    assert!(display_name("en-US", DisplayNameKind::Region, &huge_100k).is_err());

    // NaN, +/-Inf, and extreme timestamps
    let ny = TimeZone::from_iana("America/New_York").unwrap();
    for bad_ts in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(ny.offset_for_utc_ms(bad_ts).is_nan());
        assert!(ny.offset_for_local_ms(bad_ts).is_nan());
        assert_eq!(ny.is_daylight_time(bad_ts), None);
        assert_eq!(ny.display_name(bad_ts, "en-US"), None);
    }
    // Extreme finite values (f64::MAX / f64::MIN / ECMA-262 bounds ±8.64e15) never panic
    let _ = ny.offset_for_utc_ms(f64::MAX);
    let _ = ny.offset_for_utc_ms(f64::MIN);
    assert!(ny.offset_for_utc_ms(8.64e15).is_finite());
    assert!(ny.offset_for_utc_ms(-8.64e15).is_finite());
    assert!(ny.offset_for_local_ms(8.64e15).is_finite());
    assert!(ny.offset_for_local_ms(-8.64e15).is_finite());

    let dtf = DateTimeFormatter::from_skeleton("en-US", "UTC", "yMd").unwrap();
    assert_eq!(dtf.format(f64::NAN).unwrap_err(), IcuError::InvalidArgument);
    assert_eq!(
        dtf.format(f64::INFINITY).unwrap_err(),
        IcuError::InvalidArgument
    );
    assert_eq!(
        dtf.format(f64::NEG_INFINITY).unwrap_err(),
        IcuError::InvalidArgument
    );

    let rtf =
        RelativeTimeFormatter::new("en-US", RelativeTimeStyle::Long, RelativeTimeNumeric::Auto)
            .unwrap();
    assert_eq!(
        rtf.format(f64::NAN, RelativeTimeUnit::Day).unwrap_err(),
        IcuError::InvalidArgument
    );
    assert_eq!(
        rtf.format(f64::INFINITY, RelativeTimeUnit::Day)
            .unwrap_err(),
        IcuError::InvalidArgument
    );

    // Embedded NUL bytes in text inputs to Collator, Segmenter, ListFormatter
    let coll = Collator::new("en-US", &CollatorOptions::default()).unwrap();
    let _ = coll.compare("a\0b", "a\0c");
    assert_eq!(coll.compare("", ""), Ordering::Equal);

    let seg = Segmenter::new("en-US", Granularity::Grapheme).unwrap();
    assert!(seg.segment("").unwrap().is_empty());
    let nul_segs = seg.segment("a\0b").unwrap();
    assert_eq!(nul_segs.len(), 3);

    let lf = ListFormatter::new("en-US", ListType::Conjunction, ListStyle::Long).unwrap();
    let _ = lf.format(&["a\0b", ""]).unwrap();
}

#[test]
fn extended_formatting_and_edge_cases() {
    if !require_icu() {
        return;
    }
    use feather_icu::{CollatorUsage, DisplayNameStyle, UnitDisplay};

    // Scientific & engineering notation + parts
    let sci = NumberFormatter::new(
        "en-US",
        &NumberFormatOptions {
            notation: Notation::Scientific,
            maximum_fraction_digits: Some(2),
            ..Default::default()
        },
    )
    .unwrap();
    let sci_parts = sci.format_f64_to_parts(12345.0).unwrap();
    let sci_joined: String = sci_parts.parts.iter().map(|p| p.value.as_str()).collect();
    assert_eq!(sci_joined, sci_parts.text);
    assert!(
        sci_parts
            .parts
            .iter()
            .any(|p| p.kind == NumberPartKind::ExponentSeparator)
    );
    assert!(
        sci_parts
            .parts
            .iter()
            .any(|p| p.kind == NumberPartKind::ExponentInteger && p.value == "4")
    );

    // Unit formatting + parts
    let km = NumberFormatter::new(
        "en-US",
        &NumberFormatOptions {
            style: NumberStyle::Unit {
                unit: "length-kilometer".to_string(),
                display: UnitDisplay::Short,
            },
            ..Default::default()
        },
    )
    .unwrap();
    let km_parts = km.format_f64_to_parts(42.5).unwrap();
    assert!(km_parts.text.contains("42.5") && km_parts.text.contains("km"));
    assert!(
        km_parts
            .parts
            .iter()
            .any(|p| p.kind == NumberPartKind::Unit)
    );

    // Currency display variants (Code, Name, NarrowSymbol) & precision-integer & significant digits
    let usd_code = NumberFormatter::new(
        "en-US",
        &NumberFormatOptions {
            style: NumberStyle::Currency {
                code: "USD".to_string(),
                display: CurrencyDisplay::Code,
                sign: CurrencySign::Standard,
            },
            ..Default::default()
        },
    )
    .unwrap();
    assert!(usd_code.format_f64(10.0).unwrap().contains("USD"));

    let sig = NumberFormatter::new(
        "en-US",
        &NumberFormatOptions {
            minimum_significant_digits: Some(3),
            maximum_significant_digits: Some(3),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(sig.format_f64(12345.0).unwrap(), "12,300");

    let int_only = NumberFormatter::new(
        "en-US",
        &NumberFormatOptions {
            minimum_fraction_digits: Some(0),
            maximum_fraction_digits: Some(0),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(int_only.format_f64(12.7).unwrap(), "13");

    // DisplayNames short style (Windows' System32 icudtl.dat omits `Countries%short`,
    // falling back to "United States", while currency short returns "$").
    let us_short = display_name_with_options(
        "en-US",
        DisplayNameKind::Region,
        "US",
        &DisplayNameOptions {
            style: DisplayNameStyle::Short,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        matches!(us_short.as_deref(), Some("U.S." | "US" | "United States")),
        "unexpected short region name: {us_short:?}"
    );

    let usd_short = display_name_with_options(
        "en-US",
        DisplayNameKind::Currency,
        "USD",
        &DisplayNameOptions {
            style: DisplayNameStyle::Short,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(usd_short.as_deref(), Some("$"));

    assert_eq!(
        display_name("en-US", DisplayNameKind::Currency, "XZZ").unwrap(),
        None
    );
    assert_eq!(
        display_name_with_options(
            "en-US",
            DisplayNameKind::Currency,
            "XZZ",
            &DisplayNameOptions {
                fallback: DisplayNameFallback::Code,
                ..Default::default()
            }
        )
        .unwrap()
        .as_deref(),
        Some("XZZ")
    );
    assert_eq!(
        display_name("en-US", DisplayNameKind::Region, "INVALID").unwrap_err(),
        IcuError::InvalidArgument
    );

    // Australia/Lord_Howe 30-min DST transitions via offset_for_local_ms:
    // Spring forward: 2024-10-06 02:00 (+10:30) -> 02:30 (+11:00)
    // Fall back:      2024-04-07 02:00 (+11:00) -> 01:30 (+10:30)
    let lh = TimeZone::from_iana("Australia/Lord_Howe").unwrap();
    assert_eq!(
        lh.offset_for_local(utc_ms(2024, 10, 6, 2, 15, 0)),
        10.0 * MS_PER_HOUR + 30.0 * MS_PER_MIN
    );
    assert_eq!(
        lh.offset_for_local(utc_ms(2024, 4, 7, 1, 45, 0)),
        11.0 * MS_PER_HOUR
    );
    assert_eq!(
        lh.offset_for_utc(utc_ms(2024, 7, 15, 0, 0, 0)),
        10.0 * MS_PER_HOUR + 30.0 * MS_PER_MIN
    );

    // CollatorUsage::Search
    let search = Collator::new(
        "en-US",
        &CollatorOptions {
            usage: CollatorUsage::Search,
            sensitivity: Sensitivity::Base,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(search.compare("cafe", "CAFÉ"), Ordering::Equal);

    // Segmenter CJK word segmentation & line breaking
    let ja_word = Segmenter::new("ja-JP", Granularity::Word).unwrap();
    let ja_segs = ja_word.segment("私は猫です").unwrap();
    assert!(
        ja_segs.len() >= 3,
        "expected Japanese dictionary word segmentation, got {ja_segs:?}"
    );
    assert!(ja_segs.iter().all(|s| s.is_word_like == Some(true)));

    let line = Segmenter::new("en-US", Granularity::Line).unwrap();
    let line_segs = line.segment("hello world-wide").unwrap();
    assert!(line_segs.len() >= 3);
}

// ---- Temporal / time-zone transitions ----
#[test]
fn timezone_offset_transitions() {
    if !require_icu() {
        return;
    }
    let ny = TimeZone::from_iana("America/New_York").expect("New York");
    // 2021: DST began 2021-03-14T07:00Z and ended 2021-11-07T06:00Z.
    let jan = utc_ms(2021, 1, 1, 0, 0, 0);
    assert_eq!(
        ny.offset_transition_ms(jan, true),
        Some(utc_ms(2021, 3, 14, 7, 0, 0))
    );
    let next = utc_ms(2021, 3, 14, 7, 0, 0);
    assert_eq!(
        ny.offset_transition_ms(next, true),
        Some(utc_ms(2021, 11, 7, 6, 0, 0))
    );
    assert_eq!(
        ny.offset_transition_ms(next, false),
        Some(utc_ms(2020, 11, 1, 6, 0, 0))
    );
    // Zones without transitions, and hostile inputs.
    let utc = TimeZone::from_iana("UTC").expect("UTC");
    assert_eq!(utc.offset_transition_ms(jan, true), None);
    assert_eq!(ny.offset_transition_ms(f64::NAN, true), None);
    assert_eq!(ny.offset_transition_ms(f64::INFINITY, false), None);
    let _ = ny.offset_transition_ms(-8.64e15, false);
    let _ = ny.offset_transition_ms(8.64e15, true);
}

/// The ECMA-402 primitives of `feather_icu::intl` that feather-js builds
/// `Intl` on: locale data, patterns, the field positions of formats,
/// ranges, plural selection, case mapping and UTF-16 segmentation.
#[test]
fn intl_module_primitives() {
    if !require_icu() {
        return;
    }
    use feather_icu::intl::{
        IntervalFormatter, KeywordKind, MATCH_HOUR_FIELD_LENGTH, NumberRangeFormatter,
        PatternFormatter, PluralSelector, available_locales, best_pattern, case_map,
        currency_digits, default_hour_cycle, default_numbering_system, keyword_values,
        styles_pattern, week_info,
    };
    let units = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    let text = |f: &feather_icu::intl::Formatted| String::from_utf16_lossy(&f.text);

    let locales = available_locales().expect("available locales");
    assert!(locales.iter().any(|l| l == "de" || l == "de-DE"));
    let numbering = keyword_values(KeywordKind::AllNumberingSystems, "und", false).expect("nu");
    assert!(numbering.iter().any(|n| n == "arab") && numbering.iter().any(|n| n == "latn"));
    assert!(keyword_values(KeywordKind::Calendar, "", false).is_err());
    assert_eq!(default_numbering_system("ar-EG").expect("nu").0, "arab");
    assert_eq!(
        default_numbering_system("en").expect("nu"),
        ("latn".to_string(), false)
    );
    assert_eq!(currency_digits("JPY").expect("JPY"), 0);
    assert_eq!(currency_digits("USD").expect("USD"), 2);
    // en-US: Sunday first (1), weekend Saturday..Sunday.
    assert_eq!(week_info("en-US").expect("week").0, 1);
    // en-US uses h12, de h23 (UDateFormatHourCycle 1 and 2).
    assert_ne!(
        default_hour_cycle("en-US").expect("hc"),
        default_hour_cycle("de").expect("hc")
    );

    let p = best_pattern("en-US", "yMMMd", MATCH_HOUR_FIELD_LENGTH).expect("pattern");
    assert_eq!(p, "MMM d, y");
    assert!(
        styles_pattern("en-US", 0, -1)
            .expect("full date")
            .contains("EEEE")
    );

    let f = PatternFormatter::new("en-US", "UTC", "MMM d, y HH:mm").expect("formatter");
    let out = f.format(utc_ms(2024, 3, 5, 13, 45, 0)).expect("format");
    assert_eq!(text(&out), "Mar 5, 2024 13:45");
    // Field 3 (day of month) covers "5".
    let day = out
        .fields
        .iter()
        .find(|x| x.category == 1 && x.field == 3)
        .expect("day field");
    assert_eq!(&out.text[day.start..day.end], &units("5")[..]);
    let f = PatternFormatter::new("en-US", "Asia/Tokyo", "HH:mm").expect("formatter");
    assert_eq!(
        text(&f.format(utc_ms(2024, 3, 5, 13, 45, 0)).expect("tokyo")),
        "22:45"
    );

    let i = IntervalFormatter::new("en-US", "UTC", "yMMMd").expect("interval");
    let r = i
        .format(utc_ms(2024, 3, 5, 0, 0, 0), utc_ms(2024, 3, 9, 0, 0, 0))
        .expect("range");
    assert_eq!(text(&r), "Mar 5\u{2009}\u{2013}\u{2009}9, 2024");
    assert!(r.fields.iter().any(|x| x.category == 0x1005));

    let n = NumberFormatter::from_skeleton("en-US", "precision-integer").expect("number");
    let out = n.format_f64_raw(1234.5).expect("format");
    assert_eq!(text(&out), "1,234");
    assert_eq!(
        text(&n.format_decimal_raw("12345678901234567890").expect("big")),
        "12,345,678,901,234,567,890"
    );
    let range = NumberRangeFormatter::new("en-US", "currency/EUR").expect("range");
    let out = range.format("3", "5").expect("range");
    assert!(text(&out).contains('3') && text(&out).contains('5'));
    assert!(out.fields.iter().any(|x| x.category == 0x1002));

    let plural = PluralSelector::new("en", true, "").expect("ordinal");
    assert_eq!(plural.select("2").expect("2"), "two");
    assert_eq!(plural.select("11").expect("11"), "other");
    assert!(
        plural
            .keywords()
            .expect("keywords")
            .iter()
            .any(|k| k == "few")
    );
    let plural = PluralSelector::new("en", false, "precision-integer").expect("cardinal");
    assert_eq!(plural.select("1").expect("1"), "one");
    let (kw, fmt) = plural
        .select_with_formatted("1.0")
        .expect("select_with_formatted");
    assert_eq!(kw, "one");
    assert_eq!(String::from_utf16_lossy(&fmt), "1");

    // CLDR pluralRanges resource bundle (used by Intl.PluralRules.prototype.selectRange).
    let pr_locales =
        feather_icu::intl::resource_pairs("pluralRanges", "locales").expect("pluralRanges/locales");
    assert!(pr_locales.as_chunks::<2>().0.iter().any(|p| p[0] == "en"));
    let pr_set = feather_icu::intl::resource_pairs("pluralRanges", "rules/set04")
        .expect("pluralRanges/rules/set04");
    assert!(!pr_set.is_empty());

    // Proleptic Gregorian formatting for extreme negative dates (-271821-04-19T12:00:00Z).
    let ext = PatternFormatter::new("en-US", "UTC", "yyyy-MM-dd G").expect("proleptic");
    let ext_out = ext
        .format(utc_ms(-271_821, 4, 19, 12, 0, 0))
        .expect("ext format");
    assert_eq!(text(&ext_out), "271822-04-19 BC");

    // ICU astronomical / observational calendar year tables.
    use feather_icu::intl::{CalendarKind, calendar_year_info};
    let cn_2023 = calendar_year_info(CalendarKind::Chinese, 2023).expect("chinese 2023");
    assert_eq!(cn_2023.month_count, 13);
    assert_eq!(cn_2023.leap_month, 2); // 2023 has leap month M02L
    let dangi_2023 = calendar_year_info(CalendarKind::Dangi, 2023).expect("dangi 2023");
    assert_eq!(dangi_2023.month_count, 13);
    assert_eq!(dangi_2023.leap_month, 2);
    let umal_1445 = calendar_year_info(CalendarKind::IslamicUmalqura, 1445).expect("umalqura 1445");
    assert_eq!(umal_1445.month_count, 12);
    assert_eq!(umal_1445.leap_month, 0);

    assert_eq!(
        case_map("tr", &units("i"), true).expect("tr"),
        units("\u{130}")
    );
    assert_eq!(case_map("en", &units("I"), false).expect("en"), units("i"));

    let s = Segmenter::new("en", Granularity::Word).expect("segmenter");
    let segments = s.segment_utf16(&units("Hi, you")).expect("segments");
    let bounds: Vec<(usize, usize)> = segments.iter().map(|&(a, b, _)| (a, b)).collect();
    assert_eq!(bounds, vec![(0, 2), (2, 3), (3, 4), (4, 7)]);
    // The rule status of words is in the letter range (200..300).
    assert!((200..300).contains(&segments[0].2));
    assert!(segments[1].2 < 100);
}
