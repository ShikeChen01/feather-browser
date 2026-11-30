# `feather-security`

Safe Rust (`#![forbid(unsafe_code)]`) implementation of core web-platform security policy engines for the Feather browser engine. No third-party crates; it depends on `feather-url` and `feather-wincrypto`. Cryptography is never written here: the SHA-2 digests come from Windows CNG through `feather-wincrypto`.

## Modules

- **`hash`**: SHA-256, SHA-384, and SHA-512 streaming (`Sha256`/`Sha384`/`Sha512`) and one-shot digests, computed by Windows CNG (`BCryptHash`, `BCryptCreateHash`; cloning a streaming hasher duplicates the CNG hash object), plus RFC 4648 standard and URL-safe Base64 encoding/decoding (an encoding, so implemented here). For W3C SRI and CSP3 hash-source verification. The public functions are infallible; if CNG ever failed they would return an all-zero digest, but SRI `verify` and CSP hash-source matching use an internal fallible path and treat a failure as no match (fail closed).
- **`sri`**: W3C Subresource Integrity `integrity` attribute parsing (§3.2, ignoring unknown algorithms and `?options` suffixes) and strongest-algorithm verification (§3.3.5: `sha512 > sha384 > sha256`).
- **`csp`**: W3C Content Security Policy Level 3 header and `<meta>` parsing (§2.2.1, comma-separated multi-policy headers, duplicate-directive first-wins, `<meta>` filtering of `frame-ancestors`/`report-uri`/`sandbox`), exact fetch-directive fallback chains (§6.1), source-expression matching (§6.7.2), inline script/style/eval/navigation checks, multi-policy AND intersection, `ReportOnly` vs `Enforce` structured violation reporting, sandbox flags, `upgrade-insecure-requests`, and `block-all-mixed-content`.
- **`referrer`**: W3C Referrer Policy parsing (all 8 standard policies, comma-separated last-valid-token-wins §8.1, legacy `<meta name="referrer">` aliases) and `Referer` computation (§8.3–§8.4) with credential/fragment stripping, non-HTTP(S) suppression, and the 4,096-byte cap.
- **`mixed`**: W3C Secure Contexts `is_potentially_trustworthy`, Upgrade-Insecure-Requests `upgrade_if_needed`, and Mixed Content Level 2 `check_mixed_content`.

## Verification

```sh
bash target/cargo-locked.sh clippy -p feather-security --all-targets --target-dir target/security -j 2 -- -D warnings
bash target/cargo-locked.sh test -p feather-security --target-dir target/security -j 2 -- --test-threads=4
```

Observed (2026-11-29): clippy 0 warnings; `tests/security_suite.rs` 20 / 20 passed, including the FIPS 180-4 SHA-256/384/512 vectors (empty, `abc`, two-block messages, one million `a`) now computed by CNG, streaming against one-shot across block boundaries, and cloning a hasher mid-stream.

## Not done / Scope notes

- CSP violation JSON report serialization and network delivery (`Reporting-Endpoints` / `report-uri` POST dispatch) belong in the fetch/loader layer.
- CSP redirect-count path-stripping and Trusted Types (`require-trusted-types-for` / `trusted-types`) are not yet modeled.
- Cross-Origin Opener/Embedder/Resource Policy (COOP/COEP/CORP) headers are outside this crate's current scope.
