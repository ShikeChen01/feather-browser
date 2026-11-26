# feather-encoding

Detects a web page's character encoding from byte-order marks, HTTP headers, `<meta>` tags, or XML declarations and decodes raw bytes into UTF-8 text. In the engine pipeline ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), it sits between `crates/net` (raw response bytes) and `crates/html`, `crates/xml`, and `crates/css` (which all take decoded `&str` text), using Windows code pages for the seven CJK multi-byte encodings.

Finds out which character encoding a page is in and turns its bytes into text. `feather-net` returns bytes and `feather-html` takes `&str`; this crate sits between them.

```rust
let (text, found) = feather_encoding::decode_html(&response.body, response.charset().as_deref());
found.encoding.name();   // "UTF-8", "windows-1252", "Shift_JIS", ...
found.source;            // ByteOrderMark, Transport, Meta, LooksLikeUtf8 or Fallback
```

Also: `Encoding::for_label("latin1")`, `encoding.decode(bytes)`, `sniff_html`, `prescan`, `byte_order_mark`, `Encoding::all()`.

## What is implemented

- **Names and labels** of the WHATWG Encoding Standard: 40 encodings, 228 labels, looked up without allocating.
- **Sniffing** as the HTML standard orders it: a byte-order mark, then the `charset` of the HTTP header, then the `<meta>` prescan, then a fallback of windows-1252. The prescan always covers the first 1024 bytes and goes on beyond them while the page is still in its head section, which is how Chromium bounds it.
- **Decoders.** UTF-8, UTF-16LE/BE, the 28 single-byte encodings, `replacement` and `x-user-defined` are decoded here. The single-byte tables (27 tables of 128 entries, 6.9 KB) are generated from the standard's own index files by `tools/generate.py`.
- GBK, gb18030, Big5, EUC-JP, ISO-2022-JP, Shift_JIS and EUC-KR are decoded by Windows (`MultiByteToWideChar`), so their large tables are not carried in the engine.

Invalid bytes become U+FFFD. Nothing here returns an error or panics.

## Scores

```
cargo test -p feather-encoding --target-dir target/encoding -- --nocapture
```

| Measured against | Result |
| --- | --- |
| html5lib-tests `encoding/*.dat` (which encoding is this page in) | 82 of 82 |
| Labels in web-platform-tests `encodings.js` | 228 of 228, for 40 encodings |
| Single-byte tables in web-platform-tests `single-byte-decoder.js` | 27 of 27 encodings, 3,456 bytes |
| No panic: 49,220 inputs (random markup, every test page cut at every byte) through sniffing and all 40 decoders | passes |

The single-byte tables are generated from the Encoding Standard's index files and checked against the copy in web-platform-tests; both come from the same standard, so that check guards the generator and the decoder, not the standard's data.

## Where this departs from the standards

- **Undeclared UTF-8.** A page with no declaration at all that is valid UTF-8 and not plain ASCII is read as UTF-8 (`Source::LooksLikeUtf8`) instead of windows-1252. The HTML standard leaves this step to the browser; Chromium and Firefox run a statistical detector here, which this crate does not have.
- **Multi-byte decoders are Windows' code pages**, not the standard's indexes: 936, 54936, 950, 20932, 50220, 932 and 949. They agree on common text and differ on rare characters (Big5 lacks the Hong Kong extensions, for instance). How often they differ has not been measured.
- A `<meta>` in the body beyond the first 1024 bytes is not found; browsers find it while parsing and start over. Nothing re-decodes the page in that case yet.

## Not there yet

No encoders (forms and URLs in legacy encodings), no streaming decoder (the whole body is decoded at once), no detection of legacy encodings from content.
