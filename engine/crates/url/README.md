# `feather-url`

Parses, normalizes, and resolves web addresses (including internationalized domain names via UTS #46, Punycode, and IPv4/IPv6 hosts) into a compact 48-byte `Url`. In the engine pipeline ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), `crates/viewer` uses it to resolve page, stylesheet, font, and image addresses before fetching, and `crates/style` uses it to resolve CSS `url()` references against each stylesheet's base URL.

URLs for the Feather engine: the WHATWG URL Standard (<https://url.spec.whatwg.org/>) written from the specification in safe Rust (`#![forbid(unsafe_code)]`, `std` only; `serde_json` is a dev-dependency for the test files).

```rust
use feather_url::Url;

let base = Url::parse("https://example.org/a/b?x#y", None)?;
let url = base.join("../c d")?;
assert_eq!(url.href(), "https://example.org/c%20d");
assert_eq!(url.origin(), "https://example.org");
assert_eq!(url.port_or_default(), Some(443));
```

## Scores

Run from `engine/`, at the wpt commit pinned in `conformance/suites.json`:

```
cargo run -p feather-url --target-dir target/url --example conformance
```

| Suite | Passed | What is compared |
| --- | --- | --- |
| `urltestdata.json` | **904/904** | failure, or every field present: href, protocol, username, password, host, hostname, port, pathname, search, searchParams, hash, origin |
| `urltestdata-javascript-only.json` | 2/2 | the same; see "lone surrogates" below |
| `toascii.json` | **87/87** | `https://{input}/x` through `Url::parse`: host, hostname, pathname, href, or failure |
| `toascii.json` through the `host` and `hostname` setters | 174/174 | as `toascii.window.js` does |
| `IdnaTestV2.json` | **2675/2675** | as `IdnaTestV2.any.js` does (the one empty input is skipped there too) |
| `IdnaTestV2-removed.json` | 20/20 | |
| `percent-encoding.json` | 7/7 | the `utf-8` rows only; see "not implemented" |
| `setters_tests.json` | **284/284** | every expected property after the setter |
| `url-setters-stripping.any.js` | 290/290 | that driver has no data file; it is ported in `tests/suites/mod.rs` |

No case fails, so there is no list of failures by cause. `toascii.json` holds 87 test objects (93 array entries, six of them comments).

`cargo test -p feather-url --target-dir target/url` runs the same suites and fails if any score drops (`tests/conformance.rs`), plus the robustness tests and the unit tests.

Two more checks that need files outside `conformance/` and therefore only run when asked:

| Check | Result | How |
| --- | --- | --- |
| Unicode's own `IdnaTestV2.txt` 18.0.0, UTS #46 ToASCII with every flag on and with the URL Standard's flags | 6396/6396 lines | `FEATHER_IDNA_TEST=<path> cargo test -p feather-url --target-dir target/url --lib idna_test_v2` |
| Unicode's `NormalizationTest.txt` 18.0.0, NFC columns, plus every code point not listed | 20171 lines | `FEATHER_NORMALIZATION_TEST=<path> cargo test -p feather-url --target-dir target/url --lib nfc_normalization` |
| Node 24.15 (Ada 3.4.4) on 300,000 random URLs and 100,000 random setter calls | 297,988 and 99,803 agree | see "Second opinion" |

## What is implemented

- **The basic URL parser**, state by state (`src/parser.rs`): all 21 states including the state overrides the setters use. Leading and trailing C0-control-or-space stripping, tab and newline removal, special schemes and default ports, relative references, backslashes in special URLs, credentials, ports, dot segments, the Windows drive letter quirks of `file:`, opaque paths (with the 2025 rule that a space before `?` or `#` becomes `%20`), and query and fragment encoding with the right set per scheme.
- **Host parsing** (`src/host.rs`): domains, IPv4 (decimal, octal, hex, one to four parts, the overflow rules, "ends in a number"), IPv6 (compression, an IPv4 tail) with the compressing serialiser, opaque hosts, empty hosts, forbidden host and domain code points.
- **The domain parser and UTS #46** (`src/idna.rs`): `domain_to_ascii(domain, be_strict)` and `domain_to_unicode`. An all-ASCII domain takes the exact fast path the standard prescribes (lowercase, then the forbidden code point check). Anything else goes through Map, Normalize, Break, Convert/Validate with CheckBidi (RFC 5893) and CheckJoiners (RFC 5892 appendix A); `be_strict` adds CheckHyphens, UseSTD3ASCIIRules and VerifyDnsLength.
- **Punycode** (`src/punycode.rs`), **NFC** and the table readers (`src/unicode.rs`), all this crate's own.
- **Percent-encoding** (`percent`): the eight encode sets as 128-bit masks, UTF-8 percent-encode, percent-decode.
- **application/x-www-form-urlencoded** (`form_urlencoded`): parser and serialiser, and `Url::query_pairs`.
- **Setters**: `set_href`, `set_protocol`, `set_username`, `set_password`, `set_host`, `set_hostname`, `set_port`, `set_pathname`, `set_search`, `set_hash`.

### API

```rust
Url::parse(input: &str, base: Option<&Url>) -> Result<Url, ParseError>
url.join(reference: &str) -> Result<Url, ParseError>

// The fields of the tests, all `&str` slices of the one serialisation:
url.href()  url.protocol()  url.username()  url.password()  url.host()
url.hostname()  url.port()  url.pathname()  url.search()  url.hash()
url.origin() -> String            // "null" for an opaque origin

// For the engine:
url.scheme()  url.port_number() -> Option<u16>  url.port_or_default() -> Option<u16>
url.query() -> Option<&str>  url.fragment() -> Option<&str>  url.query_pairs()
url.host_kind() -> HostKind       // None, Empty, Domain, Ipv4, Ipv6, Opaque
url.is_special()  url.has_host()  url.has_opaque_path()
url.href_without_fragment()  url.as_str()  url.into_string()
// Display, Debug, Clone, Eq, Hash, Ord, FromStr, AsRef<str>, From<Url> for String

domain_to_ascii(domain: &str, be_strict: bool) -> Option<String>
domain_to_unicode(domain: &str) -> String
```

`ParseError` says which of the standard's failures happened: `RelativeUrlWithoutBase`, `EmptyHost`, `InvalidPort`, `InvalidIpv4Address`, `InvalidIpv6Address`, `InvalidHostCodePoint`, `InvalidDomain`, `TooLong`.

## Representation

`size_of::<Url>()` is **48 bytes** on a 64-bit target (and so are `Option<Url>` and `Result<Url, ParseError>`): one `Box<str>` holding the serialisation (16 bytes), seven `u32` offsets (scheme end, username end, host start, host end, path start, query start, fragment start), the port as `u16`, the host kind and the opaque-path flag. There is no string per component: every accessor slices the serialisation. The string is allocated at its exact length. A serialisation of 4 GiB or more is `ParseError::TooLong`.

While parsing, the components live in a "URL record" as the standard describes it. That record is kept per thread and its buffers are reused, so an ordinary parse allocates once, for the result (buffers above 4 KiB in total are freed rather than kept).

Speed, measured with `cargo run --release -p feather-url --target-dir target/url --example speed` on the development machine while it was busy with other work, so read them as an order of magnitude: about 290 ns for an absolute URL, 160 ns for a relative reference, 730 ns when the host needs IDNA.

## IDNA: own tables, not Windows

The task allowed either a generated table or `IdnToAscii` and `NormalizeString` from normaliz.dll. This crate has its own, for a measured reason. `tools/windows_idn_probe.py` runs `IdnToAscii` the way the domain parser would have to and scores it against the same files:

| | `toascii.json` | `IdnaTestV2.json` |
| --- | --- | --- |
| Windows `IdnToAscii` (Windows 11 build 26300), best of four settings | 63/87 | 2239/2675 |
| this crate | 87/87 | 2675/2675 |

Of the 436 `IdnaTestV2.json` cases Windows gets wrong, 236 are hosts it accepts that must be rejected and 65 are hosts it maps to a different name than browsers do. A host is the security boundary of the web (the origin), so "almost the same host as other browsers" is not acceptable, and the answer would also change with the Windows version.

The table (`src/tables.rs`, generated by `tools/gen_tables.py`) is **Unicode 18.0.0** and takes 88 KB of read-only data: the UTS #46 mapping table as 5,199 runs plus an 8 KB string pool, Bidi class, joining type and "is a mark" in one byte per run (1,132 runs), combining classes, 2,081 decompositions and 961 composites. The wpt file was generated from Unicode 18: with 17.0.0 tables the score is 2668/2675, the seven misses being Small Seal characters that 18.0 added.

To move to a newer Unicode version, download the five files named at the top of `tools/gen_tables.py` and run it; then run the two opt-in checks above against that version's test files.

## Robustness

`tests/robustness.rs` (about 6 seconds in a debug build):

- every input and base of the data files, whole and cut at every char boundary from both ends;
- every setter of `setters_tests.json` with its value cut at every char boundary, on every property;
- 150,000 pseudo-random strings built from pieces that reach every parser state, mixed with awkward Unicode (noncharacters, U+FFFD, the code points next to the surrogate range, astral planes, combining marks, joiners, right-to-left, Hangul jamo) and random scalar values, parsed with and without a base and then changed by a random setter; another 150,000 random hosts under three schemes;
- inputs of 60,000 code points in every component, thousands of `../` in several spellings, 60,000-label hosts, one 60,000-code-point label of each awkward kind.

Nothing panics, and every URL that comes out is checked: it is ASCII, its components add up to its serialisation, the accessors agree with each other, and parsing the serialisation again gives the same URL.

Nothing is quadratic in the input length. Punycode in particular is O(n log n) in both directions here (the textbook encoder rescans the label per distinct code point and the decoder inserts in the middle of an array); the unit tests check the fast versions against the RFC's on random input.

## Second opinion: Node

`tools/node_reference.mjs` writes random cases with Node's answers in the wpt formats, and the conformance example takes them with `--urls` and `--setters`. Node 24.15 agrees on 297,988 of 300,000 URLs and 99,803 of 100,000 setter calls (seed 1). All 2,209 differences were looked at and fall into five groups, none of them a bug here:

| Count | Difference | Who follows the standard |
| --- | --- | --- |
| 1,995 | a reference such as `a#x` against a base with an opaque path (`data:`, `mailto:`): Node resolves it | this crate fails, as the "no scheme state" says |
| 94 | a host setter value that amounts to the empty host, on a URL without a host: Node ignores it | this crate makes the host empty, as wpt's `non-spec:/.//p` case expects |
| 87 | a host that breaks the Bidi rule (with other seeds also the joiner rule): Node accepts it | this crate rejects it (CheckBidi and CheckJoiners are true) |
| 27 | after setting the host of a URL serialised with `/.`, Node's `host` ends in `/.` | this crate |
| 6 | code points new in Unicode 18 (Node has 17) | newer data |

## Not implemented, and other things to know

- **Encodings other than UTF-8 for the query.** HTML encodes the query of a special URL in the document's encoding. `percent-encoding.json` has 16 rows; the 7 `utf-8` rows pass and the other 9 (Big5, EUC-KR, windows-1252, ISO-2022-JP, gb18030, Shift_JIS, ISO-8859-2) are not run. It needs an encoder, which belongs with `crates/encoding`.
- **Validation errors are not reported**, only failure. The parser accepts what the standard accepts and says nothing about input that is accepted but non-conforming.
- **Lone surrogates.** A `&str` cannot hold one. A caller with UTF-16 text (the JavaScript engine) has to replace lone surrogates by U+FFFD first, which is what Web IDL's USVString conversion does before the URL parser runs. The two wpt cases about this, and the two such inputs in `IdnaTestV2.json`, are run after that replacement.
- **`blob:` URLs** get their origin from their path; there is no blob URL store. **`file:` URLs** have an opaque origin, which the standard leaves open.
- No `URLSearchParams` object (only the parser and serialiser behind it), no URLPattern, no public suffix list.
- Adding this crate made cargo add a `feather-url` entry to `engine/Cargo.lock`; nothing else outside `crates/url` was touched.

## Files

| Path | Lines | What |
| --- | --- | --- |
| `src/parser.rs` | 949 | the URL record and the state machine |
| `src/lib.rs` | 644 | `Url`, accessors, setters, origin |
| `src/host.rs` | 466 | host, IPv4 and IPv6 parsing and serialising |
| `src/idna.rs` | 436 | the domain parser and UTS #46 |
| `src/unicode.rs` | 416 | table readers and NFC |
| `src/punycode.rs` | 414 | Punycode |
| `src/percent.rs`, `src/form_urlencoded.rs` | 253 | percent-encoding and form encoding |
| `src/tables.rs` | 2,794 | generated Unicode data |
| `tests/`, `examples/` | 1,307 | the wpt harness, robustness tests, the two examples |
| `tools/` | 554 | table generator, Node reference generator, Windows probe |
