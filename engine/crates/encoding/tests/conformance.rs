//! Scores against public data: html5lib's encoding sniffing cases, the label
//! list in web-platform-tests, and the single-byte tables in both the
//! Encoding Standard's index files and web-platform-tests.
//!
//!     cargo test -p feather-encoding --target-dir target/encoding -- --nocapture

use std::path::{Path, PathBuf};

use feather_encoding::{Encoding, sniff_html};

fn conformance() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance")
}

fn read(relative: &str) -> Vec<u8> {
    let path = conformance().join(relative);
    std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "{}: {error}. Run `node conformance/fetch.mjs` first.",
            path.display()
        )
    })
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// `#data`, the page, `#encoding`, the expected label; repeated.
fn sniffing_cases(file: &[u8]) -> Vec<(&[u8], String)> {
    let mut cases = Vec::new();
    let mut rest = file;
    while let Some(start) = find(rest, b"#data\n") {
        rest = &rest[start + 6..];
        let Some(end) = find(rest, b"\n#encoding\n") else {
            break;
        };
        let data = &rest[..end];
        rest = &rest[end + 11..];
        let line = rest.split(|&byte| byte == b'\n').next().unwrap_or_default();
        cases.push((data, String::from_utf8_lossy(line).trim().to_string()));
    }
    cases
}

#[test]
fn html5lib_encoding_sniffing() {
    let (mut passed, mut total) = (0, 0);
    for name in ["tests1.dat", "tests2.dat", "test-yahoo-jp.dat"] {
        let file = read(&format!("html5lib-tests/encoding/{name}"));
        let cases = sniffing_cases(&file);
        let mut file_passed = 0;
        for (data, label) in &cases {
            let expected = Encoding::for_label(label)
                .unwrap_or_else(|| panic!("unknown label {label:?} in {name}"));
            let found = sniff_html(data, None);
            if found.encoding == expected {
                file_passed += 1;
            } else {
                println!(
                    "FAIL {name}: expected {}, found {} ({:?}) for {:?}",
                    expected.name(),
                    found.encoding.name(),
                    found.source,
                    String::from_utf8_lossy(&data[..data.len().min(160)])
                );
            }
        }
        println!("{name}: {file_passed}/{}", cases.len());
        passed += file_passed;
        total += cases.len();
    }
    println!("html5lib encoding sniffing: {passed}/{total}");
    assert!(total >= 82, "only {total} cases were found");
    assert_eq!(passed, total);
}

/// The label list as web-platform-tests carries it (`encodings.js`), which
/// is a JSON array behind a one-line JavaScript prefix.
#[test]
fn every_label_of_the_standard_resolves() {
    let file = String::from_utf8(read("wpt-encoding/encoding/resources/encodings.js")).unwrap();
    let start = file.find("[\n").expect("the array");
    let end = file.rfind(']').expect("the end of the array");
    let groups: serde_json::Value = serde_json::from_str(&file[start..=end]).unwrap();

    let (mut labels, mut names) = (0, 0);
    for group in groups.as_array().unwrap() {
        for encoding in group["encodings"].as_array().unwrap() {
            let name = encoding["name"].as_str().unwrap();
            names += 1;
            for label in encoding["labels"].as_array().unwrap() {
                let label = label.as_str().unwrap();
                for form in [
                    label.to_string(),
                    label.to_ascii_uppercase(),
                    format!(" \t\n\x0C\r{label} \t\n\x0C\r"),
                ] {
                    let found = Encoding::for_label(&form).map(Encoding::name);
                    assert_eq!(found, Some(name), "label {form:?}");
                }
                // Other white space and other bytes are not ignored.
                assert_eq!(Encoding::for_label(&format!("\u{b}{label}")), None);
                assert_eq!(Encoding::for_label(&format!("{label}\0")), None);
                labels += 1;
            }
        }
    }
    println!("labels: {labels}/{labels} resolve, for {names} encodings");
    assert_eq!(names, Encoding::all().len());
    assert!(labels >= 228);
}

/// Each line of interest is `  "NAME":[128 numbers or null],`.
#[test]
fn single_byte_tables_match_web_platform_tests() {
    let file = String::from_utf8(read(
        "wpt-encoding/encoding/resources/single-byte-decoder.js",
    ))
    .unwrap();
    let (mut encodings, mut bytes_checked) = (0, 0);
    for line in file.lines() {
        let line = line.trim().trim_end_matches(',');
        if !line.starts_with('"') || !line.ends_with(']') {
            continue;
        }
        let entry: serde_json::Value = serde_json::from_str(&format!("{{{line}}}")).unwrap();
        let (name, index) = entry.as_object().unwrap().iter().next().unwrap();
        let encoding = Encoding::for_label(name).unwrap_or_else(|| panic!("{name}"));
        let index = index.as_array().unwrap();
        assert_eq!(index.len(), 128, "{name}");
        for (offset, expected) in index.iter().enumerate() {
            let byte = 0x80 + offset as u8;
            let expected = expected
                .as_u64()
                .and_then(|code| char::from_u32(code as u32))
                .unwrap_or(char::REPLACEMENT_CHARACTER);
            assert_eq!(
                encoding.decode_without_mark(&[byte]),
                expected.to_string(),
                "{name} byte {byte:#04X}"
            );
            bytes_checked += 1;
        }
        let ascii: Vec<u8> = (0..0x80).collect();
        assert_eq!(
            encoding.decode_without_mark(&ascii).as_bytes(),
            ascii.as_slice(),
            "{name} ASCII"
        );
        encodings += 1;
    }
    println!("single-byte decoders: {encodings} encodings, {bytes_checked} bytes checked");
    assert_eq!(encodings, 27);
}

#[test]
fn nothing_panics_on_arbitrary_bytes() {
    // A small fixed-seed generator: the same inputs on every run.
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let pieces: [&[u8]; 14] = [
        b"<meta",
        b" charset",
        b"=",
        b"\"",
        b"'",
        b">",
        b"<!--",
        b"-->",
        b" http-equiv",
        b"content-type",
        b" content",
        b"utf-8",
        b"<",
        b"/",
    ];
    let mut inputs: Vec<Vec<u8>> = Vec::new();
    for _ in 0..3000 {
        let mut input = Vec::new();
        for _ in 0..next() % 24 {
            match next() % 3 {
                0 => input.extend_from_slice(pieces[(next() % 14) as usize]),
                1 => input.push(next() as u8),
                _ => input.extend_from_slice(b" \t\n"),
            }
        }
        inputs.push(input);
    }
    for name in ["tests1.dat", "tests2.dat"] {
        let file = read(&format!("html5lib-tests/encoding/{name}"));
        for (data, _) in sniffing_cases(&file) {
            for cut in 0..=data.len() {
                inputs.push(data[..cut].to_vec());
            }
        }
    }
    let mut decoded = 0usize;
    for input in &inputs {
        let sniffed = sniff_html(input, None);
        decoded += sniffed.encoding.decode(input).len();
    }
    // Every decoder on a sample: byte soup must come back as some text.
    for encoding in Encoding::all() {
        for input in inputs.iter().step_by(40) {
            decoded += encoding.decode(input).len();
            decoded += encoding.decode_without_mark(input).len();
        }
    }
    println!(
        "robustness: {} inputs, {} encodings, {decoded} bytes of text produced",
        inputs.len(),
        Encoding::all().len()
    );
}
