# `feather-wincrypto`

SHA digests and secure random bytes for the Feather engine, from Windows CNG
(`bcrypt.dll`). Feather never writes cryptography itself; this crate is the
one place the engine reaches it, through a small C++ layer like the other
platform crates (`net`, `gfx`).

## What it provides

- `sha1`, `sha256`, `sha384`, `sha512`, `digest`, `digest_into`: one-shot
  digests via `BCryptHash` (inputs over 4 GiB go through
  `BCryptCreateHash`/`BCryptHashData` in chunks).
- `Hasher`: a streaming hash over a CNG hash object (`new`, `update`,
  `try_clone` via `BCryptDuplicateHash`, `finish`, `finish_into`). `Send` and
  `Sync`; the object sits behind a mutex that only `try_clone` takes.
- `random_bytes`: `BCryptGenRandom` with the system-preferred generator.
- `Error`: the failing NTSTATUS; converts into `std::io::Error`.

SHA-1 is there only for protocols that require it (the RFC 6455
`Sec-WebSocket-Accept` token in `feather-cdp`). Users: `feather-security`
(SRI and CSP hash sources), `feather-cdp` (WebSocket handshake, random browser
id).

## Layout

- `native/feather_crypto.h`: the C ABI and each function's contract.
- `native/cng.cpp`: the CNG calls. Algorithm providers are opened once per
  process with `BCryptOpenAlgorithmProvider` and kept.
- `src/ffi.rs`: the only unsafe code (`#[allow(unsafe_code)]` on this module,
  `#![deny(unsafe_code)]` for the rest), each block with a `SAFETY` comment.
- `build.rs`: compiles `native/` with `cc` and links `bcrypt`. Windows only.

## Checks

From `engine/`:

```sh
bash target/cargo-locked.sh clippy -p feather-wincrypto --all-targets --target-dir target/wincrypto -j 2 -- -D warnings
bash target/cargo-locked.sh test -p feather-wincrypto --target-dir target/wincrypto -j 2 -- --test-threads=4
```

Observed (2026-11-29): clippy 0 warnings; `tests/vectors.rs` 9 / 9 passed
(FIPS 180-4 example vectors for SHA-1/256/384/512, one million `a` streamed in
997-byte chunks against one-shot, `try_clone` mid-stream, wrong output length
refused, random bytes filled and differing, `Hasher: Send + Sync`); 1 / 1
doc-test.

## Not done

- No HMAC, key derivation, ciphers or certificate work; nothing needs them yet
  (TLS is WinHTTP's, in `feather-net`).
- The over-4 GiB chunked path is not exercised by a test.
