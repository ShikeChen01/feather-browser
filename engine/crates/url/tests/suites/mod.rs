//! Runs the web-platform-tests URL data files against `feather_url`.
//!
//! Shared by `tests/conformance.rs` (which asserts the scores),
//! `tests/robustness.rs` (which reuses the inputs) and
//! `examples/conformance.rs` (which prints the scores). Each function
//! mirrors the wpt driver named in its comment, at the commit pinned in
//! `conformance/suites.json`.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use feather_url::{Url, form_urlencoded};
use serde_json::Value;

pub fn resources() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/wpt-url/url/resources")
}

/// One suite's outcome.
pub struct Report {
    pub name: String,
    pub passed: usize,
    pub total: usize,
    pub failures: Vec<String>,
}

impl Report {
    fn new(name: &str) -> Report {
        Report {
            name: name.to_owned(),
            passed: 0,
            total: 0,
            failures: Vec::new(),
        }
    }

    fn record(&mut self, outcome: Result<(), String>) {
        self.total += 1;
        match outcome {
            Ok(()) => self.passed += 1,
            Err(why) => self.failures.push(why),
        }
    }

    pub fn percent(&self) -> f64 {
        if self.total == 0 {
            100.0
        } else {
            self.passed as f64 * 100.0 / self.total as f64
        }
    }

    pub fn summary(&self) -> String {
        format!(
            "{:<44} {:>5}/{:<5} {:6.2}%",
            self.name,
            self.passed,
            self.total,
            self.percent()
        )
    }
}

/// What a JavaScript engine does to a string before the URL parser sees it
/// (conversion to a USVString): a `\uXXXX` escape that is half of a
/// surrogate pair without its other half becomes U+FFFD. Rust strings and
/// serde_json cannot hold such a half, and two of the data files have some.
fn scalar_values_only(json: &str) -> String {
    fn unit(text: &str, at: usize) -> Option<u32> {
        let escape = text.get(at..at + 6)?;
        let hex = escape.strip_prefix("\\u")?;
        u32::from_str_radix(hex, 16).ok()
    }
    let bytes = json.as_bytes();
    let mut out = String::with_capacity(json.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            i += 1;
            continue;
        }
        match unit(json, i) {
            Some(0xD800..=0xDBFF) if matches!(unit(json, i + 6), Some(0xDC00..=0xDFFF)) => i += 12,
            Some(0xD800..=0xDFFF) => {
                out.push_str(&json[copied..i]);
                out.push_str("\\uFFFD");
                i += 6;
                copied = i;
            }
            Some(_) => i += 6,
            None => i += 2, // any other escape, `\\` included
        }
    }
    out.push_str(&json[copied..]);
    out
}

/// The test objects of a data file; the strings between them are comments.
fn load(name: &str) -> Value {
    let path = resources().join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "{}: {error} (run `node conformance/fetch.mjs`)",
            path.display()
        )
    });
    serde_json::from_str(&scalar_values_only(&text))
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn cases(name: &str) -> Vec<Value> {
    match load(name) {
        Value::Array(items) => items.into_iter().filter(Value::is_object).collect(),
        _ => panic!("{name}: expected an array"),
    }
}

fn text<'a>(case: &'a Value, key: &str) -> Option<&'a str> {
    case.get(key).and_then(Value::as_str)
}

fn getter(url: &Url, property: &str) -> String {
    match property {
        "href" => url.href().to_owned(),
        "origin" => url.origin(),
        "protocol" => url.protocol().to_owned(),
        "username" => url.username().to_owned(),
        "password" => url.password().to_owned(),
        "host" => url.host().to_owned(),
        "hostname" => url.hostname().to_owned(),
        "port" => url.port().to_owned(),
        "pathname" => url.pathname().to_owned(),
        "search" => url.search().to_owned(),
        "hash" => url.hash().to_owned(),
        "searchParams" => {
            let pairs = url.query_pairs();
            form_urlencoded::serialize(pairs.iter().map(|(n, v)| (n.as_str(), v.as_str())))
        }
        other => panic!("unknown property {other}"),
    }
}

fn setter(url: &mut Url, property: &str, value: &str) {
    match property {
        "href" => {
            let _ = url.set_href(value);
        }
        "protocol" => url.set_protocol(value),
        "username" => url.set_username(value),
        "password" => url.set_password(value),
        "host" => url.set_host(value),
        "hostname" => url.set_hostname(value),
        "port" => url.set_port(value),
        "pathname" => url.set_pathname(value),
        "search" => url.set_search(value),
        "hash" => url.set_hash(value),
        other => panic!("unknown property {other}"),
    }
}

fn expect(what: &str, got: &str, want: &str) -> Result<(), String> {
    if got == want {
        Ok(())
    } else {
        Err(format!("{what}: got {got:?}, want {want:?}"))
    }
}

/// url-constructor.any.js and url-origin.any.js on one test object.
fn url_case(case: &Value) -> Result<(), String> {
    let input = text(case, "input").ok_or("no input")?;
    let base = text(case, "base");
    let label = match base {
        Some(base) => format!(
            "<{}> against <{}>",
            input.escape_debug(),
            base.escape_debug()
        ),
        None => format!("<{}>", input.escape_debug()),
    };
    let failure = case.get("failure") == Some(&Value::Bool(true));
    let base = match base.map(|base| Url::parse(base, None)) {
        None => None,
        Some(Ok(base)) => Some(base),
        // `new URL(input, base)` throws when the base does not parse.
        Some(Err(_)) if failure => return Ok(()),
        Some(Err(error)) => return Err(format!("{label}: base failed: {error}")),
    };
    let url = match (Url::parse(input, base.as_ref()), failure) {
        (Err(_), true) => return Ok(()),
        (Ok(url), true) => return Err(format!("{label}: must fail, got <{}>", url.href())),
        (Err(error), false) => return Err(format!("{label}: failed: {error}")),
        (Ok(url), false) => url,
    };
    const FIELDS: [&str; 12] = [
        "href",
        "protocol",
        "username",
        "password",
        "host",
        "hostname",
        "port",
        "pathname",
        "search",
        "searchParams",
        "hash",
        "origin",
    ];
    for field in FIELDS {
        if let Some(want) = text(case, field) {
            expect(field, &getter(&url, field), want).map_err(|why| format!("{label}: {why}"))?;
        }
    }
    Ok(())
}

fn url_file(name: &str) -> Report {
    let mut report = Report::new(name);
    for case in cases(name) {
        report.record(url_case(&case));
    }
    report
}

/// urltestdata.json through url-constructor.any.js and url-origin.any.js.
pub fn urltestdata() -> Report {
    url_file("urltestdata.json")
}

/// urltestdata-javascript-only.json: the two cases with lone surrogates,
/// after the conversion every JavaScript caller applies.
pub fn urltestdata_javascript_only() -> Report {
    url_file("urltestdata-javascript-only.json")
}

/// `new URL("https://" + input + "/x")` against the expected host.
fn host_case(input: &str, output: Option<&str>) -> Result<(), String> {
    let label = input.escape_debug();
    let parsed = Url::parse(&format!("https://{input}/x"), None);
    match (parsed, output) {
        (Err(_), None) => Ok(()),
        (Ok(url), None) => Err(format!("{label}: must fail, got host {:?}", url.host())),
        (Err(error), Some(want)) => Err(format!("{label}: failed ({error}), want {want:?}")),
        (Ok(url), Some(want)) => expect("host", url.host(), want)
            .and_then(|()| expect("hostname", url.hostname(), want))
            .and_then(|()| expect("pathname", url.pathname(), "/x"))
            .and_then(|()| expect("href", url.href(), &format!("https://{want}/x")))
            .map_err(|why| format!("{label}: {why}")),
    }
}

fn host_file(name: &str, skip_empty: bool) -> Report {
    let mut report = Report::new(name);
    for case in cases(name) {
        let input = text(&case, "input").unwrap_or_default();
        if skip_empty && input.is_empty() {
            continue; // "cannot test empty string input through new URL()"
        }
        report.record(host_case(input, text(&case, "output")));
    }
    report
}

/// toascii.json through the URL constructor (toascii.window.js, "url").
pub fn toascii() -> Report {
    host_file("toascii.json", false)
}

/// toascii.json through the host and hostname setters (toascii.window.js).
pub fn toascii_setters() -> Report {
    let mut report = Report::new("toascii.json (host and hostname setters)");
    for case in cases("toascii.json") {
        let input = text(&case, "input").unwrap_or_default();
        let want = text(&case, "output").unwrap_or("x");
        for property in ["host", "hostname"] {
            let mut url = Url::parse("https://x/x", None).expect("https://x/x");
            setter(&mut url, property, input);
            report.record(
                expect(property, &getter(&url, property), want)
                    .map_err(|why| format!("{}: {why}", input.escape_debug())),
            );
        }
    }
    report
}

/// IdnaTestV2.json through IdnaTestV2.any.js.
pub fn idna_test_v2() -> Report {
    host_file("IdnaTestV2.json", true)
}

/// IdnaTestV2-removed.json through IdnaTestV2-removed.any.js.
pub fn idna_test_v2_removed() -> Report {
    host_file("IdnaTestV2-removed.json", false)
}

/// percent-encoding.json through percent-encoding.window.js, for the one
/// encoding this crate has: the "utf-8" rows.
pub fn percent_encoding() -> Report {
    let mut report = Report::new("percent-encoding.json (utf-8 rows)");
    for case in cases("percent-encoding.json") {
        let input = text(&case, "input").unwrap_or_default();
        let Some(want) = case.get("output").and_then(|output| text(output, "utf-8")) else {
            continue;
        };
        let href = format!("https://doesnotmatter.invalid/?{input}#{input}");
        let outcome = match Url::parse(&href, None) {
            Err(error) => Err(format!("failed: {error}")),
            Ok(url) => expect("fragment", url.hash(), &format!("#{want}"))
                .and_then(|()| expect("query", url.search(), &format!("?{want}"))),
        };
        report.record(outcome.map_err(|why| format!("{}: {why}", input.escape_debug())));
    }
    report
}

/// setters_tests.json through url-setters.any.js.
pub fn setters() -> Report {
    setters_file("setters_tests.json")
}

fn setters_file(name: &str) -> Report {
    let mut report = Report::new(name);
    let Value::Object(sections) = load(name) else {
        panic!("{name}: expected an object");
    };
    for (property, tests) in &sections {
        if property == "comment" {
            continue;
        }
        for case in tests.as_array().into_iter().flatten() {
            let href = text(case, "href").unwrap_or_default();
            let value = text(case, "new_value").unwrap_or_default();
            let label = format!("<{}>.{property} = {:?}", href.escape_debug(), value);
            let outcome = match Url::parse(href, None) {
                Err(error) => Err(format!("href failed: {error}")),
                Ok(mut url) => {
                    setter(&mut url, property, value);
                    let expected = case.get("expected").and_then(Value::as_object);
                    expected.into_iter().flatten().try_for_each(|(key, want)| {
                        expect(key, &getter(&url, key), want.as_str().unwrap_or_default())
                    })
                }
            };
            report.record(outcome.map_err(|why| format!("{label}: {why}")));
        }
    }
    report
}

/// url-setters-stripping.any.js, which has no data file: what the setters
/// do with C0 controls at the start, in the middle and at the end.
pub fn setters_stripping() -> Report {
    #[derive(Clone)]
    struct Parts {
        scheme: String,
        username: String,
        password: String,
        host: String,
        port: String,
        pathname: String,
        search: String,
        hash: String,
    }
    impl Parts {
        fn new(scheme: &str) -> Parts {
            Parts {
                scheme: scheme.to_owned(),
                username: "username".to_owned(),
                password: "password".to_owned(),
                host: "host".to_owned(),
                port: "8000".to_owned(),
                pathname: "path".to_owned(),
                search: "query".to_owned(),
                hash: "fragment".to_owned(),
            }
        }
        fn with(&self, property: &str, value: &str) -> Parts {
            let mut parts = self.clone();
            let slot = match property {
                "scheme" => &mut parts.scheme,
                "username" => &mut parts.username,
                "password" => &mut parts.password,
                "host" => &mut parts.host,
                "port" => &mut parts.port,
                "pathname" => &mut parts.pathname,
                "search" => &mut parts.search,
                "hash" => &mut parts.hash,
                other => panic!("unknown part {other}"),
            };
            *slot = value.to_owned();
            parts
        }
        fn href(&self) -> String {
            format!(
                "{}://{}:{}@{}:{}/{}?{}#{}",
                self.scheme,
                self.username,
                self.password,
                self.host,
                self.port,
                self.pathname,
                self.search,
                self.hash
            )
        }
    }

    let mut report = Report::new("url-setters-stripping.any.js");
    for scheme in ["https", "wpt++"] {
        let https = scheme == "https";
        let parts = Parts::new(scheme);
        for i in [0x00u8, 0x09, 0x0A, 0x0D, 0x1F] {
            let stripped = matches!(i, 0x09 | 0x0A | 0x0D);
            let cp = (i as char).to_string();
            let encoded = format!("%{i:02X}");
            let reference = format!("U+{i:04X} ({scheme}:)");
            let mut check = |name: &str,
                             property: &str,
                             input: &str,
                             want_property: &str,
                             want_href: String| {
                let mut url = Url::parse(&parts.href(), None).expect("the fixture parses");
                setter(&mut url, property, input);
                report.record(
                    expect("property", &getter(&url, property), want_property)
                        .and_then(|()| expect("href", url.href(), &want_href))
                        .map_err(|why| format!("Setting {name} {reference}: {why}")),
                );
            };

            let other = if https { "http" } else { "wpt--" };
            let scheme_after = if stripped { other } else { scheme };
            for (name, input) in [
                ("protocol with leading", format!("{cp}{other}")),
                ("protocol before inserted colon", format!("{other}{cp}")),
            ] {
                let want = parts.with("scheme", scheme_after).href();
                check(name, "protocol", &input, &format!("{scheme_after}:"), want);
            }

            let around = |piece: &str| {
                [
                    ("leading", format!("{piece}test"), format!("{cp}test")),
                    ("middle", format!("te{piece}st"), format!("te{cp}st")),
                    ("trailing", format!("test{piece}"), format!("test{cp}")),
                ]
            };
            for property in ["username", "password"] {
                for (place, want, input) in around(&encoded) {
                    let name = format!("{property} with {place}");
                    check(
                        &name,
                        property,
                        &input,
                        &want,
                        parts.with(property, &want).href(),
                    );
                }
            }

            for (place, part, input) in around(if https { &cp } else { &encoded }) {
                let want = if i == 0 || (https && i == 0x1F) {
                    "host"
                } else if stripped {
                    "test"
                } else {
                    part.as_str()
                };
                let href = parts.with("host", want).href();
                let name = format!("host with {place}");
                check(&name, "host", &input, &format!("{want}:8000"), href.clone());
                let name = format!("hostname with {place}");
                check(&name, "hostname", &input, want, href);
            }

            for (place, input, want) in [
                (
                    "leading",
                    format!("{cp}9000"),
                    if stripped { "9000" } else { "8000" },
                ),
                (
                    "middle",
                    format!("90{cp}00"),
                    if stripped { "9000" } else { "90" },
                ),
                ("trailing", format!("9000{cp}"), "9000"),
            ] {
                let name = format!("port with {place}");
                check(&name, "port", &input, want, parts.with("port", want).href());
            }

            for (property, separator) in [("pathname", "/"), ("search", "?"), ("hash", "#")] {
                for (place, part, input) in around(&encoded) {
                    let want = if stripped { "test" } else { part.as_str() };
                    let name = format!("{property} with {place}");
                    let href = parts.with(property, want).href();
                    check(&name, property, &input, &format!("{separator}{want}"), href);
                }
            }

            // "searchParams has to reflect the resulting query."
            for (place, _, input) in around(&cp) {
                let want = if stripped {
                    "test".to_owned()
                } else {
                    input.clone()
                };
                let mut url = Url::parse(&parts.href(), None).expect("the fixture parses");
                url.set_search(&input);
                let outcome = if url.query_pairs() == [(want.clone(), String::new())] {
                    Ok(())
                } else {
                    Err(format!(
                        "Setting search with {place} {reference}: searchParams {:?}, want {want:?}",
                        url.query_pairs()
                    ))
                };
                report.record(outcome);
            }
        }
    }
    report
}

/// A file in the format of urltestdata.json from anywhere on disk, such as
/// the output of `tools/node_reference.mjs urls`.
pub fn url_file_at(path: &Path) -> Report {
    // `load` joins the name onto the resources folder, and joining an
    // absolute path replaces the folder.
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    url_file(&path.to_string_lossy())
}

/// A file in the format of setters_tests.json from anywhere on disk, such
/// as the output of `tools/node_reference.mjs setters`.
pub fn setters_file_at(path: &Path) -> Report {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    setters_file(&path.to_string_lossy())
}

/// Every suite, in the order the README lists them.
pub fn all() -> Vec<Report> {
    vec![
        urltestdata(),
        urltestdata_javascript_only(),
        toascii(),
        toascii_setters(),
        idna_test_v2(),
        idna_test_v2_removed(),
        percent_encoding(),
        setters(),
        setters_stripping(),
    ]
}

/// Every input and base string of the data files, for the robustness test.
pub fn every_input() -> Vec<(String, Option<String>)> {
    let mut inputs = Vec::new();
    for name in ["urltestdata.json", "urltestdata-javascript-only.json"] {
        for case in cases(name) {
            let input = text(&case, "input").unwrap_or_default().to_owned();
            inputs.push((input, text(&case, "base").map(str::to_owned)));
        }
    }
    for name in ["toascii.json", "IdnaTestV2.json", "IdnaTestV2-removed.json"] {
        for case in cases(name) {
            let input = text(&case, "input").unwrap_or_default();
            inputs.push((format!("https://{input}/x"), None));
        }
    }
    if let Value::Object(sections) = load("setters_tests.json") {
        for case in sections.values().filter_map(Value::as_array).flatten() {
            if let (Some(href), Some(value)) = (text(case, "href"), text(case, "new_value")) {
                inputs.push((value.to_owned(), Some(href.to_owned())));
            }
        }
    }
    inputs
}

/// The setter cases as (property, href, new value), for the robustness test.
pub fn every_setter_case() -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    if let Value::Object(sections) = load("setters_tests.json") {
        for (property, tests) in &sections {
            for case in tests.as_array().into_iter().flatten() {
                if let (Some(href), Some(value)) = (text(case, "href"), text(case, "new_value")) {
                    out.push((property.clone(), href.to_owned(), value.to_owned()));
                }
            }
        }
    }
    out
}

/// Applies a setter by its JavaScript name.
pub fn apply_setter(url: &mut Url, property: &str, value: &str) {
    setter(url, property, value);
}
