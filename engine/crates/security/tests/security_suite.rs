use feather_security::{
    CspDisposition, CspSource, Digest, Directive, HashAlgorithm, IntegrityMetadata,
    MAX_REFERRER_BYTES, MixedContentDecision, MixedContentKind, NavigationDirective, PolicySet,
    ReferrerPolicy, ResourceKind, SandboxFlags, Sha256, Sha384, Sha512, base64_decode,
    base64_encode, base64url_encode, check_mixed_content, check_mixed_content_with_policy,
    compute_digest, compute_referrer, is_potentially_trustworthy, sha256, sha384, sha512,
    upgrade_if_needed,
};
use feather_url::Url;

fn url(s: &str) -> Url {
    Url::parse(s, None).expect("valid test URL")
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 0x0f)] as char);
    }
    out
}

// =========================================================================
// 1. FIPS 180-4 SHA-256 / SHA-384 / SHA-512 & RFC 4648 Base64
// =========================================================================

#[test]
fn fips_180_4_sha256_vectors() {
    assert_eq!(
        hex(&sha256(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex(&sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        hex(&sha256(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
        )),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );

    // 1,000,000 x 'a' (streaming & one-shot)
    let million_a = vec![b'a'; 1_000_000];
    let expected = "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0";
    assert_eq!(hex(&sha256(&million_a)), expected);

    let mut hasher = Sha256::new();
    for chunk in million_a.chunks(137) {
        hasher.update(chunk);
    }
    assert_eq!(hex(&hasher.finalize()), expected);
}

#[test]
fn fips_180_4_sha384_vectors() {
    assert_eq!(
        hex(&sha384(b"")),
        "38b060a751ac96384cd9327eb1b1e36a21fdb71114be07434c0cc7bf63f6e1da\
         274edebfe76f65fbd51ad2f14898b95b"
    );
    assert_eq!(
        hex(&sha384(b"abc")),
        "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed\
         8086072ba1e7cc2358baeca134c825a7"
    );
    assert_eq!(
        hex(&sha384(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
        )),
        "3391fdddfc8dc7393707a65b1b4709397cf8b1d162af05abfe8f450de5f36bc6\
         b0455a8520bc4e6f5fe95b1fe3c8452b"
    );
    assert_eq!(
        hex(&sha384(
            b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmno\
              ijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
        )),
        "09330c33f71147e83d192fc782cd1b4753111b173b3b05d22fa08086e3b0f712\
         fcc7c71a557e2db966c3e9fa91746039"
    );

    let million_a = vec![b'a'; 1_000_000];
    let expected = "9d0e1809716474cb086e834e310a4a1ced149e9c00f248527972cec5704c2a5b\
                    07b8b3dc38ecc4ebae97ddd87f3d8985";
    assert_eq!(hex(&sha384(&million_a)), expected);

    let mut hasher = Sha384::new();
    for chunk in million_a.chunks(251) {
        hasher.update(chunk);
    }
    assert_eq!(hex(&hasher.finalize()), expected);
}

#[test]
fn fips_180_4_sha512_vectors() {
    assert_eq!(
        hex(&sha512(b"")),
        "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce\
         47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"
    );
    assert_eq!(
        hex(&sha512(b"abc")),
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
         2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
    );
    assert_eq!(
        hex(&sha512(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
        )),
        "204a8fc6dda82f0a0ced7beb8e08a41657c16ef468b228a8279be331a703c335\
         96fd15c13b1b07f9aa1d3bea57789ca031ad85c7a71dd70354ec631238ca3445"
    );
    assert_eq!(
        hex(&sha512(
            b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmno\
              ijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
        )),
        "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018\
         501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909"
    );

    let million_a = vec![b'a'; 1_000_000];
    let expected = "e718483d0ce769644e2e42c7bc15b4638e1f98b13b2044285632a803afa973eb\
                    de0ff244877ea60a4cb0432ce577c31beb009c5c2c49aa2e4eadb217ad8cc09b";
    assert_eq!(hex(&sha512(&million_a)), expected);

    let mut hasher = Sha512::new();
    for chunk in million_a.chunks(199) {
        hasher.update(chunk);
    }
    assert_eq!(hex(&hasher.finalize()), expected);
}

#[test]
fn sha_streaming_matches_oneshot_across_block_boundaries() {
    let payload: Vec<u8> = (0..260).map(|i| (i * 31 % 251) as u8).collect();
    for len in [0, 1, 55, 56, 57, 63, 64, 65, 111, 112, 113, 127, 128, 129, 256, 260] {
        let slice = &payload[..len];
        let mut h256 = Sha256::new();
        let mut h384 = Sha384::new();
        let mut h512 = Sha512::new();
        for &b in slice {
            h256.update(&[b]);
            h384.update(&[b]);
            h512.update(&[b]);
        }
        assert_eq!(h256.finalize(), sha256(slice));
        assert_eq!(h384.finalize(), sha384(slice));
        assert_eq!(h512.finalize(), sha512(slice));
    }
}

#[test]
fn sha_hashers_clone_mid_stream_and_default() {
    // The hashers hold a Windows CNG hash object; cloning duplicates it.
    let mut h = Sha256::default();
    let untouched = h.clone();
    h.update(b"ab");
    let mut copy = h.clone();
    h.update(b"c");
    copy.update(b"x");
    assert_eq!(h.finalize(), sha256(b"abc"));
    assert_eq!(copy.finalize(), sha256(b"abx"));
    assert_eq!(untouched.finalize(), sha256(b""));

    const FRESH: Sha512 = Sha512::new();
    let mut h512 = FRESH;
    h512.update(b"abc");
    let mut h384 = Sha384::new();
    h384.update(b"abc");
    assert_eq!(h512.clone().finalize(), sha512(b"abc"));
    assert_eq!(h384.finalize(), sha384(b"abc"));
}

#[test]
fn base64_standard_and_urlsafe_vectors() {
    let cases: &[(&[u8], &str)] = &[
        (b"", ""),
        (b"f", "Zg=="),
        (b"fo", "Zm8="),
        (b"foo", "Zm9v"),
        (b"foob", "Zm9vYg=="),
        (b"fooba", "Zm9vYmE="),
        (b"foobar", "Zm9vYmFy"),
        (&[0xfb, 0xff, 0xfe], "+//+" ),
    ];
    for &(raw, std_b64) in cases {
        assert_eq!(base64_encode(raw), std_b64);
        assert_eq!(base64_decode(std_b64).as_deref(), Some(raw));
        let url_b64 = base64url_encode(raw);
        assert_eq!(base64_decode(&url_b64).as_deref(), Some(raw));
    }

    // URL-safe characters `-` and `_` without padding
    assert_eq!(base64url_encode(&[0xfb, 0xff, 0xfe]), "-__-");
    assert_eq!(base64_decode("-__-").as_deref(), Some(&[0xfb, 0xff, 0xfe][..]));

    // Invalid inputs rejected
    assert_eq!(base64_decode("A"), None);
    assert_eq!(base64_decode("==="), None);
    assert_eq!(base64_decode("Zm=v"), None);
    assert_eq!(base64_decode("Zm9v="), None);
    assert_eq!(base64_decode("Zm9!"), None);
    // Non-zero trailing unused bits rejected
    assert_eq!(base64_decode("Zh=="), None); // 'h' has low 4 bits != 0
}

// =========================================================================
// 2. W3C Subresource Integrity (SRI)
// =========================================================================

#[test]
fn sri_basic_and_urlsafe_and_options() {
    let payload = b"console.log('hello sri');";
    let d256 = compute_digest(HashAlgorithm::Sha256, payload);
    let d384 = compute_digest(HashAlgorithm::Sha384, payload);
    let d512 = compute_digest(HashAlgorithm::Sha512, payload);

    assert!(IntegrityMetadata::parse(&format!("sha256-{}", d256.to_base64())).verify(payload));
    assert!(IntegrityMetadata::parse(&format!("sha384-{}", d384.to_base64())).verify(payload));
    assert!(IntegrityMetadata::parse(&format!("sha512-{}", d512.to_base64())).verify(payload));
    assert!(!IntegrityMetadata::parse(&format!("sha256-{}", d256.to_base64())).verify(b"tampered"));

    // Case-insensitive algorithm + `?options` suffix + URL-safe Base64
    let urlsafe_256 = base64url_encode(d256.as_bytes());
    let attr = format!("SHA256-{urlsafe_256}?ct=application/javascript");
    assert!(IntegrityMetadata::parse(&attr).verify(payload));

    // Verify URL-safe digest that explicitly contains both `-` and `_` inside the digest
    let mut found_dash_and_underscore = false;
    for i in 0u32..500 {
        let candidate = format!("sri-urlsafe-probe-{i}");
        let digest = compute_digest(HashAlgorithm::Sha256, candidate.as_bytes());
        let b64u = base64url_encode(digest.as_bytes());
        if b64u.contains('-') && b64u.contains('_') {
            let attr = format!("sha256-{b64u}?opt=a-b");
            assert!(IntegrityMetadata::parse(&attr).verify(candidate.as_bytes()));
            assert!(!IntegrityMetadata::parse(&attr).verify(b"wrong"));
            found_dash_and_underscore = true;
            break;
        }
    }
    assert!(found_dash_and_underscore, "expected a sha256 digest with - and _ in base64url");
}

#[test]
fn sri_strongest_algorithm_precedence() {
    let payload = b"alert('trusted');";
    let good_256 = compute_digest(HashAlgorithm::Sha256, payload).to_base64();
    let good_384 = compute_digest(HashAlgorithm::Sha384, payload).to_base64();
    let good_512 = compute_digest(HashAlgorithm::Sha512, payload).to_base64();
    let bad_256 = compute_digest(HashAlgorithm::Sha256, b"other").to_base64();
    let bad_384 = compute_digest(HashAlgorithm::Sha384, b"other").to_base64();
    let bad_512 = compute_digest(HashAlgorithm::Sha512, b"other").to_base64();

    // sha512 overrides valid sha256 when sha512 mismatches!
    let meta = IntegrityMetadata::parse(&format!("sha256-{good_256} sha512-{bad_512}"));
    assert_eq!(meta.strongest_algorithm(), Some(HashAlgorithm::Sha512));
    assert!(!meta.verify(payload));

    // sha384 overrides valid sha256 when sha384 mismatches!
    let meta = IntegrityMetadata::parse(&format!("sha256-{good_256} sha384-{bad_384}"));
    assert_eq!(meta.strongest_algorithm(), Some(HashAlgorithm::Sha384));
    assert!(!meta.verify(payload));

    // Valid sha512 overrides mismatched sha256 & sha384!
    let meta = IntegrityMetadata::parse(&format!(
        "sha256-{bad_256} sha384-{bad_384} sha512-{good_512}"
    ));
    assert!(meta.verify(payload));

    // Multiple digests of strongest algorithm: succeeds if ANY strongest matches
    let meta = IntegrityMetadata::parse(&format!(
        "sha256-{good_256} sha512-{bad_512} sha512-{good_512}"
    ));
    assert!(meta.verify(payload));

    // Multiple digests of same algorithm where none match -> fails
    let meta = IntegrityMetadata::parse(&format!("sha256-{bad_256} sha256-{bad_256}"));
    assert!(!meta.verify(payload));

    // Valid sha256 + valid sha384 + bad sha512 -> fails
    let meta = IntegrityMetadata::parse(&format!(
        "sha256-{good_256} sha384-{good_384} sha512-{bad_512}"
    ));
    assert!(!meta.verify(payload));
}

#[test]
fn sri_unknown_and_malformed_tokens() {
    let payload = b"body";
    let good_256 = compute_digest(HashAlgorithm::Sha256, payload).to_base64();

    // Empty / whitespace-only -> passes per W3C SRI §3.3.5
    assert!(IntegrityMetadata::parse("").verify(payload));
    assert!(IntegrityMetadata::parse("   \t\r\n  ").verify(payload));

    // Unknown algorithms only -> empty metadata -> passes per W3C SRI §3.3.5
    let unknown = IntegrityMetadata::parse("md5-AAAA sha1-BBBB blake2b-CCCC");
    assert!(unknown.is_empty());
    assert!(unknown.verify(payload));

    // Syntactically invalid sha512 ignored, falls back to valid sha256
    let meta = IntegrityMetadata::parse(&format!("sha512-not!valid!base64 sha256-{good_256}"));
    assert_eq!(meta.strongest_algorithm(), Some(HashAlgorithm::Sha256));
    assert!(meta.verify(payload));

    // Valid Base64 syntax with truncated length for known algorithm MUST fail verification
    let truncated = IntegrityMetadata::parse("sha256-AAAA");
    assert!(!truncated.is_empty());
    assert!(!truncated.verify(payload));
}

// =========================================================================
// 3. W3C Content Security Policy Level 3 (CSP3)
// =========================================================================

#[test]
fn csp_parsing_first_wins_and_meta_restrictions() {
    let page = url("https://example.com/app/index.html");
    let same = url("https://example.com/app.js");
    let other = url("https://cdn.other.test/app.js");

    // Duplicate directive first-wins (case-insensitive)
    let ps = PolicySet::parse_header(
        "DEFAULT-SRC 'self'; default-src *; Script-Src 'none'; SCRIPT-SRC 'unsafe-inline'",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(ps.check_request(ResourceKind::Image, &same, &page, None, None).is_allowed());
    assert!(ps.check_request(ResourceKind::Image, &other, &page, None, None).is_blocked());
    assert!(ps.check_request(ResourceKind::Script, &same, &page, None, None).is_blocked());
    assert!(ps.check_inline_script(&page, b"1+1", None, false).is_blocked());

    // `<meta>` ignores `frame-ancestors`, `report-uri`, and `sandbox`
    let meta_ps = PolicySet::parse_header(
        "frame-ancestors 'none'; sandbox allow-scripts; report-uri /csp-report; default-src 'self'",
        CspDisposition::Enforce,
        CspSource::MetaElement,
    );
    assert_eq!(meta_ps.policies().len(), 1);
    assert_eq!(meta_ps.effective_sandbox(), None);
    assert!(meta_ps.policies()[0].report_uris().is_empty());
    assert!(
        meta_ps
            .check_navigation(NavigationDirective::FrameAncestors, &other, &page)
            .is_allowed()
    );
    assert!(
        meta_ps
            .check_request(ResourceKind::Image, &other, &page, None, None)
            .is_blocked()
    );

    // Same header via HTTP honors all three
    let http_ps = PolicySet::parse_header(
        "frame-ancestors 'none'; sandbox allow-scripts; report-uri /csp-report; default-src 'self'",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert_eq!(http_ps.effective_sandbox(), Some(SandboxFlags::ALLOW_SCRIPTS));
    assert_eq!(http_ps.policies()[0].report_uris(), &["/csp-report"]);
    assert!(
        http_ps
            .check_navigation(NavigationDirective::FrameAncestors, &other, &page)
            .is_blocked()
    );
}

#[test]
fn csp_multi_policy_intersection_and_report_only() {
    let page = url("https://example.com/");
    let a = url("https://a.test/x.js");
    let b = url("https://b.test/x.js");
    let c = url("https://c.test/x.js");

    // Comma-separated policies in one header: intersection is only https://b.test
    let mut ps = PolicySet::parse_header(
        "script-src https://a.test https://b.test, script-src https://b.test https://c.test",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert_eq!(ps.policies().len(), 2);

    let dec_a = ps.check_request(ResourceKind::Script, &a, &page, None, None);
    assert!(dec_a.is_blocked());
    assert_eq!(dec_a.violations.len(), 1);
    assert_eq!(dec_a.violations[0].policy_index, 1);

    let dec_b = ps.check_request(ResourceKind::Script, &b, &page, None, None);
    assert!(dec_b.is_allowed());
    assert!(!dec_b.has_violations());

    let dec_c = ps.check_request(ResourceKind::Script, &c, &page, None, None);
    assert!(dec_c.is_blocked());
    assert_eq!(dec_c.violations.len(), 1);
    assert_eq!(dec_c.violations[0].policy_index, 0);

    // Add a stricter Report-Only policy: `b` stays allowed, but emits a report-only violation!
    ps.add_header(
        "script-src 'none'",
        CspDisposition::ReportOnly,
        CspSource::HttpHeader,
    );
    let dec_b_ro = ps.check_request(ResourceKind::Script, &b, &page, None, None);
    assert!(dec_b_ro.is_allowed());
    assert_eq!(dec_b_ro.enforced_violations().count(), 0);
    assert_eq!(dec_b_ro.report_only_violations().count(), 1);
    assert_eq!(dec_b_ro.violations[0].disposition, CspDisposition::ReportOnly);
    assert_eq!(dec_b_ro.violations[0].violated_directive, Directive::ScriptSrc);
    assert_eq!(dec_b_ro.violations[0].effective_directive, Directive::ScriptSrcElem);
}

#[test]
fn csp_exact_fallback_chains() {
    let page = url("https://example.com/");
    let target = url("https://allowed.test/res");
    let denied = url("https://denied.test/res");

    // worker-src -> child-src -> script-src -> default-src
    let ps_default = PolicySet::parse_header(
        "default-src https://allowed.test",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(ps_default.check_request(ResourceKind::Worker, &target, &page, None, None).is_allowed());
    let dec = ps_default.check_request(ResourceKind::Worker, &denied, &page, None, None);
    assert!(dec.is_blocked());
    assert_eq!(dec.violations[0].violated_directive, Directive::DefaultSrc);
    assert_eq!(dec.violations[0].effective_directive, Directive::WorkerSrc);

    let ps_script = PolicySet::parse_header(
        "default-src *; script-src https://allowed.test",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(ps_script.check_request(ResourceKind::Worker, &denied, &page, None, None).is_blocked());
    assert!(ps_script.check_request(ResourceKind::Worker, &target, &page, None, None).is_allowed());

    let ps_child = PolicySet::parse_header(
        "default-src *; script-src *; child-src https://allowed.test",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(ps_child.check_request(ResourceKind::Worker, &denied, &page, None, None).is_blocked());
    assert!(ps_child.check_request(ResourceKind::Frame, &denied, &page, None, None).is_blocked());
    assert!(ps_child.check_request(ResourceKind::Frame, &target, &page, None, None).is_allowed());

    let ps_worker = PolicySet::parse_header(
        "child-src 'none'; worker-src https://allowed.test",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(ps_worker.check_request(ResourceKind::Worker, &target, &page, None, None).is_allowed());
    assert!(ps_worker.check_request(ResourceKind::Frame, &target, &page, None, None).is_blocked());

    // script-src-elem overrides script-src for <script> but NOT for onclick (script-src-attr)
    let ps_split = PolicySet::parse_header(
        "script-src 'unsafe-inline'; script-src-elem 'none'",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(ps_split.check_inline_script(&page, b"1", None, false).is_blocked());
    assert!(ps_split.check_inline_script(&page, b"1", None, true).is_allowed());

    // Empty directive does NOT fall back to default-src
    let ps_empty_img = PolicySet::parse_header(
        "default-src *; img-src",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(ps_empty_img.check_request(ResourceKind::Image, &target, &page, None, None).is_blocked());
    assert!(ps_empty_img.check_request(ResourceKind::Media, &target, &page, None, None).is_allowed());
}

#[test]
fn csp_wildcard_scheme_self_and_host_matching() {
    let https_page = url("https://example.com/dir/page.html");
    let http_page = url("http://example.com/dir/page.html");

    // `*` rejects data:, blob:, filesystem:
    let star = PolicySet::parse_header("default-src *", CspDisposition::Enforce, CspSource::HttpHeader);
    assert!(star.check_request(ResourceKind::Image, &url("https://any.test/i.png"), &https_page, None, None).is_allowed());
    assert!(star.check_request(ResourceKind::Image, &url("http://any.test/i.png"), &https_page, None, None).is_allowed());
    assert!(star.check_request(ResourceKind::Image, &url("data:image/png;base64,AA=="), &https_page, None, None).is_blocked());
    assert!(star.check_request(ResourceKind::Script, &url("blob:https://example.com/1234"), &https_page, None, None).is_blocked());
    assert!(star.check_request(ResourceKind::Script, &url("filesystem:https://example.com/temp/a.js"), &https_page, None, None).is_blocked());

    // Explicit scheme sources + http->https / ws->wss upgrade
    let schemes = PolicySet::parse_header(
        "img-src data: blob:; connect-src http: ws:",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(schemes.check_request(ResourceKind::Image, &url("data:image/svg+xml,hi"), &https_page, None, None).is_allowed());
    assert!(schemes.check_request(ResourceKind::Image, &url("blob:https://example.com/id"), &https_page, None, None).is_allowed());
    assert!(schemes.check_request(ResourceKind::Connect, &url("https://api.test/v1"), &https_page, None, None).is_allowed());
    assert!(schemes.check_request(ResourceKind::Connect, &url("wss://ws.test/live"), &https_page, None, None).is_allowed());

    // `'self'` rules including secure upgrades & port matching
    let self_ps = PolicySet::parse_header("default-src 'self'", CspDisposition::Enforce, CspSource::HttpHeader);
    assert!(self_ps.check_request(ResourceKind::Script, &url("https://example.com/a.js"), &https_page, None, None).is_allowed());
    assert!(self_ps.check_request(ResourceKind::Connect, &url("wss://example.com/ws"), &https_page, None, None).is_allowed());
    assert!(self_ps.check_request(ResourceKind::Script, &url("http://example.com/a.js"), &https_page, None, None).is_blocked());
    assert!(self_ps.check_request(ResourceKind::Script, &url("https://example.com:8443/a.js"), &https_page, None, None).is_blocked());
    assert!(self_ps.check_request(ResourceKind::Script, &url("blob:https://example.com/id"), &https_page, None, None).is_blocked());
    // http page 'self' allows https upgrade on default port
    assert!(self_ps.check_request(ResourceKind::Script, &url("https://example.com/a.js"), &http_page, None, None).is_allowed());

    // Host wildcards: `*.example.com` matches `a.b.example.com`, NOT `example.com`
    let wild = PolicySet::parse_header(
        "script-src *.example.com http://cdn.test:80 https://api.test:*/v1/ https://exact.test/app/main.js",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(wild.check_request(ResourceKind::Script, &url("https://a.example.com/x.js"), &https_page, None, None).is_allowed());
    assert!(wild.check_request(ResourceKind::Script, &url("https://a.b.example.com/x.js"), &https_page, None, None).is_allowed());
    assert!(wild.check_request(ResourceKind::Script, &url("https://example.com/x.js"), &https_page, None, None).is_blocked());
    assert!(wild.check_request(ResourceKind::Script, &url("https://notexample.com/x.js"), &https_page, None, None).is_blocked());
    assert!(wild.check_request(ResourceKind::Script, &url("http://a.example.com/x.js"), &https_page, None, None).is_blocked());

    // `http://cdn.test:80` upgrades to `https://cdn.test/` (default 443), not `:8443`
    assert!(wild.check_request(ResourceKind::Script, &url("http://cdn.test/a.js"), &https_page, None, None).is_allowed());
    assert!(wild.check_request(ResourceKind::Script, &url("https://cdn.test/a.js"), &https_page, None, None).is_allowed());
    assert!(wild.check_request(ResourceKind::Script, &url("https://cdn.test:8443/a.js"), &https_page, None, None).is_blocked());

    // `:*` wildcard port + directory path `/v1/`
    assert!(wild.check_request(ResourceKind::Script, &url("https://api.test:9000/v1/"), &https_page, None, None).is_allowed());
    assert!(wild.check_request(ResourceKind::Script, &url("https://api.test:9000/v1/lib.js"), &https_page, None, None).is_allowed());
    assert!(wild.check_request(ResourceKind::Script, &url("https://api.test:9000/v1"), &https_page, None, None).is_blocked());
    assert!(wild.check_request(ResourceKind::Script, &url("https://api.test:9000/v10/lib.js"), &https_page, None, None).is_blocked());

    // Exact path `/app/main.js` (ignores query/fragment, decodes percent-encoding, blocks traversal)
    assert!(wild.check_request(ResourceKind::Script, &url("https://exact.test/app/main.js?v=2#top"), &https_page, None, None).is_allowed());
    assert!(wild.check_request(ResourceKind::Script, &url("https://exact.test/app/main%2Ejs"), &https_page, None, None).is_allowed());
    assert!(wild.check_request(ResourceKind::Script, &url("https://exact.test/app/main.js/extra"), &https_page, None, None).is_blocked());
    assert!(wild.check_request(ResourceKind::Script, &url("https://exact.test/app%2Fmain.js"), &https_page, None, None).is_blocked());

    // IPv6, IPv4, schemeless host inheritance, and non-default `'self'` ports
    let net_ps = PolicySet::parse_header(
        "connect-src http://[0:0::1]:8080/api/ http://127.0.0.1:9000 cdn.example.com",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(net_ps.check_request(ResourceKind::Connect, &url("http://[::1]:8080/api/v1"), &https_page, None, None).is_allowed());
    assert!(net_ps.check_request(ResourceKind::Connect, &url("https://[::1]:8080/api/v1"), &https_page, None, None).is_allowed());
    assert!(net_ps.check_request(ResourceKind::Connect, &url("http://[::1]:8081/api/v1"), &https_page, None, None).is_blocked());
    assert!(net_ps.check_request(ResourceKind::Connect, &url("http://127.0.0.1:9000/x"), &https_page, None, None).is_allowed());
    // Schemeless `cdn.example.com` inherits page scheme with http->https upgrade
    assert!(net_ps.check_request(ResourceKind::Connect, &url("https://cdn.example.com/x"), &https_page, None, None).is_allowed());
    assert!(net_ps.check_request(ResourceKind::Connect, &url("http://cdn.example.com/x"), &https_page, None, None).is_blocked());
    assert!(net_ps.check_request(ResourceKind::Connect, &url("http://cdn.example.com/x"), &http_page, None, None).is_allowed());
    assert!(net_ps.check_request(ResourceKind::Connect, &url("https://cdn.example.com/x"), &http_page, None, None).is_allowed());

    // `'self'` with non-default port and opaque document origins
    let port_page = url("http://example.com:8080/index.html");
    assert!(self_ps.check_request(ResourceKind::Script, &url("http://example.com:8080/a.js"), &port_page, None, None).is_allowed());
    assert!(self_ps.check_request(ResourceKind::Script, &url("https://example.com:8080/a.js"), &port_page, None, None).is_allowed());
    assert!(self_ps.check_request(ResourceKind::Script, &url("https://example.com/a.js"), &port_page, None, None).is_blocked());
    assert!(self_ps.check_request(ResourceKind::Script, &url("http://example.com/a.js"), &port_page, None, None).is_blocked());
    let file_page = url("file:///C:/app/index.html");
    assert!(self_ps.check_request(ResourceKind::Script, &url("file:///C:/app/a.js"), &file_page, None, None).is_blocked());
}

#[test]
fn csp_inline_unsafe_inline_nonce_hash_strict_dynamic_and_sri() {
    let page = url("https://example.com/");
    let snippet = b"console.log(42);";
    let h256 = compute_digest(HashAlgorithm::Sha256, snippet).to_base64();
    let style_snippet = b"body { color: navy; }";
    let style_h384 = compute_digest(HashAlgorithm::Sha384, style_snippet).to_base64();

    // Plain 'unsafe-inline' allows inline script & attribute
    let ui = PolicySet::parse_header("script-src 'unsafe-inline'", CspDisposition::Enforce, CspSource::HttpHeader);
    assert!(ui.check_inline_script(&page, snippet, None, false).is_allowed());
    assert!(ui.check_inline_script(&page, snippet, None, true).is_allowed());

    // 'unsafe-inline' is IGNORED when a nonce is present
    let ui_nonce = PolicySet::parse_header(
        "script-src 'unsafe-inline' 'nonce-Secret123'",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(ui_nonce.check_inline_script(&page, snippet, None, false).is_blocked());
    assert!(ui_nonce.check_inline_script(&page, snippet, Some("secret123"), false).is_blocked()); // case-sensitive
    assert!(ui_nonce.check_inline_script(&page, snippet, Some(""), false).is_blocked());
    assert!(ui_nonce.check_inline_script(&page, snippet, Some("Secret123"), false).is_allowed());
    // Attributes cannot use nonces
    assert!(ui_nonce.check_inline_script(&page, snippet, Some("Secret123"), true).is_blocked());

    // 'unsafe-inline' is IGNORED when a hash is present
    let ui_hash = PolicySet::parse_header(
        &format!("script-src 'unsafe-inline' 'sha256-{h256}'"),
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(ui_hash.check_inline_script(&page, b"alert(1)", None, false).is_blocked());
    assert!(ui_hash.check_inline_script(&page, snippet, None, false).is_allowed());
    // Inline event attribute needs 'unsafe-hashes'
    assert!(ui_hash.check_inline_script(&page, snippet, None, true).is_blocked());

    let with_unsafe_hashes = PolicySet::parse_header(
        &format!("script-src 'unsafe-hashes' 'sha256-{h256}'"),
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(with_unsafe_hashes.check_inline_script(&page, snippet, None, true).is_allowed());

    // External script with matching SRI integrity allowed by CSP hash!
    let ext_url = url("https://untrusted.cdn/lib.js");
    let sri_good = format!("sha256-{h256}");
    assert!(
        ui_hash
            .check_request(ResourceKind::Script, &ext_url, &page, None, Some(&sri_good))
            .is_allowed()
    );
    let other_hash = compute_digest(HashAlgorithm::Sha256, b"other").to_base64();
    let sri_mixed = format!("sha256-{h256} sha256-{other_hash}");
    assert!(
        ui_hash
            .check_request(ResourceKind::Script, &ext_url, &page, None, Some(&sri_mixed))
            .is_blocked()
    );

    // 'unsafe-inline' is IGNORED for scripts when 'strict-dynamic' is present,
    // and host/scheme/'self'/* are ignored for parser-inserted scripts!
    let strict_dyn = PolicySet::parse_header(
        "script-src 'unsafe-inline' 'strict-dynamic' 'nonce-ok' https://cdn.example.com",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(strict_dyn.check_inline_script(&page, snippet, None, false).is_blocked());
    assert!(strict_dyn.check_inline_script(&page, snippet, Some("ok"), false).is_allowed());
    assert!(
        strict_dyn
            .check_request(ResourceKind::Script, &url("https://cdn.example.com/a.js"), &page, None, None)
            .is_blocked()
    );
    assert!(
        strict_dyn
            .check_request(ResourceKind::Script, &url("https://cdn.example.com/a.js"), &page, Some("ok"), None)
            .is_allowed()
    );
    assert!(
        strict_dyn
            .check_dynamic_script_request(&url("https://anywhere.test/dyn.js"), &page, None, None)
            .is_allowed()
    );

    // Inline styles with hash, nonce, style-src-attr + 'unsafe-hashes', and
    // verifying 'strict-dynamic' does NOT disable 'unsafe-inline' for styles!
    let style_ps = PolicySet::parse_header(
        &format!("style-src 'unsafe-inline' 'sha384-{style_h384}'"),
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(style_ps.check_inline_style(&page, style_snippet, None, false).is_allowed());
    assert!(style_ps.check_inline_style(&page, b"body { color: red; }", None, false).is_blocked());
    assert!(style_ps.check_inline_style(&page, style_snippet, None, true).is_blocked());

    let style_attr_hashes = PolicySet::parse_header(
        &format!("style-src-attr 'unsafe-hashes' 'sha384-{style_h384}'"),
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(style_attr_hashes.check_inline_style(&page, style_snippet, None, true).is_allowed());

    let strict_default = PolicySet::parse_header(
        "default-src 'unsafe-inline' 'strict-dynamic'",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(strict_default.check_inline_script(&page, snippet, None, false).is_blocked());
    assert!(strict_default.check_inline_style(&page, style_snippet, None, false).is_allowed());

    // Nonces work on external stylesheets, NOT on images
    let nonce_default = PolicySet::parse_header(
        "default-src 'nonce-N1'",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(
        nonce_default
            .check_request(ResourceKind::Style, &url("https://cdn.test/a.css"), &page, Some("N1"), None)
            .is_allowed()
    );
    assert!(
        nonce_default
            .check_request(ResourceKind::Image, &url("https://cdn.test/a.png"), &page, Some("N1"), None)
            .is_blocked()
    );
}

#[test]
fn csp_eval_navigation_sandbox_and_upgrade_directives() {
    let page = url("https://example.com/");
    let same_target = url("https://example.com/submit");
    let evil_target = url("https://evil.test/steal");

    // eval()
    let no_eval = PolicySet::parse_header("default-src 'self'", CspDisposition::Enforce, CspSource::HttpHeader);
    let dec = no_eval.check_eval(&page);
    assert!(dec.is_blocked());
    assert_eq!(dec.violations[0].blocked_uri, "eval");
    assert_eq!(dec.violations[0].violated_directive, Directive::DefaultSrc);
    assert_eq!(dec.violations[0].effective_directive, Directive::ScriptSrc);

    let yes_eval = PolicySet::parse_header("script-src 'unsafe-eval'", CspDisposition::Enforce, CspSource::HttpHeader);
    assert!(yes_eval.check_eval(&page).is_allowed());

    let wasm_only = PolicySet::parse_header("script-src 'wasm-unsafe-eval'", CspDisposition::Enforce, CspSource::HttpHeader);
    assert!(wasm_only.check_eval(&page).is_blocked());
    assert!(wasm_only.check_wasm_eval(&page).is_allowed());

    // script-src-elem 'unsafe-eval' must NOT unlock eval() when default-src blocks it
    let elem_eval = PolicySet::parse_header(
        "default-src 'self'; script-src-elem 'unsafe-eval'",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(elem_eval.check_eval(&page).is_blocked());

    // frame-ancestors ignores non-URL expressions like 'nonce-...' and 'unsafe-inline'
    let fa_keywords = PolicySet::parse_header(
        "frame-ancestors 'unsafe-inline' 'nonce-abc'",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(fa_keywords.check_navigation(NavigationDirective::FrameAncestors, &page, &page).is_blocked());

    // base-uri, form-action, frame-ancestors do NOT fall back to default-src 'none'
    let default_none = PolicySet::parse_header("default-src 'none'", CspDisposition::Enforce, CspSource::HttpHeader);
    assert!(default_none.check_navigation(NavigationDirective::BaseUri, &evil_target, &page).is_allowed());
    assert!(default_none.check_navigation(NavigationDirective::FormAction, &evil_target, &page).is_allowed());
    assert!(default_none.check_navigation(NavigationDirective::FrameAncestors, &evil_target, &page).is_allowed());

    let nav_ps = PolicySet::parse_header(
        "base-uri 'self'; form-action 'self' https://pay.test; frame-ancestors https://parent.test",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(nav_ps.check_navigation(NavigationDirective::BaseUri, &same_target, &page).is_allowed());
    assert!(nav_ps.check_navigation(NavigationDirective::BaseUri, &evil_target, &page).is_blocked());
    assert!(nav_ps.check_navigation(NavigationDirective::FormAction, &url("https://pay.test/go"), &page).is_allowed());
    assert!(nav_ps.check_navigation(NavigationDirective::FormAction, &evil_target, &page).is_blocked());
    assert!(nav_ps.check_navigation(NavigationDirective::FrameAncestors, &url("https://parent.test/"), &page).is_allowed());
    assert!(nav_ps.check_navigation(NavigationDirective::FrameAncestors, &page, &page).is_blocked());

    // Sandbox intersection + upgrade-insecure-requests + block-all-mixed-content
    let mut sb = PolicySet::parse_header(
        "sandbox allow-scripts allow-forms allow-same-origin, sandbox allow-forms allow-popups",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert_eq!(sb.effective_sandbox(), Some(SandboxFlags::ALLOW_FORMS));
    assert!(!sb.should_upgrade_insecure_requests());

    // Report-only upgrade-insecure-requests must NOT activate upgrading
    sb.add_header(
        "upgrade-insecure-requests; block-all-mixed-content",
        CspDisposition::ReportOnly,
        CspSource::HttpHeader,
    );
    assert!(!sb.should_upgrade_insecure_requests());
    assert!(!sb.should_block_all_mixed_content());

    sb.add_header(
        "upgrade-insecure-requests; block-all-mixed-content",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(sb.should_upgrade_insecure_requests());
    assert!(sb.should_block_all_mixed_content());
}

// =========================================================================
// 4. W3C Referrer Policy
// =========================================================================

#[test]
fn referrer_policy_parsing_and_legacy_aliases() {
    assert_eq!(
        ReferrerPolicy::default(),
        ReferrerPolicy::StrictOriginWhenCrossOrigin
    );

    // Last valid token wins per W3C Referrer Policy §8.1
    assert_eq!(
        ReferrerPolicy::parse_header("no-referrer, strict-origin"),
        Some(ReferrerPolicy::StrictOrigin)
    );
    assert_eq!(
        ReferrerPolicy::parse_header("origin, unknown-future-token, "),
        Some(ReferrerPolicy::Origin)
    );
    assert_eq!(ReferrerPolicy::parse_header("bogus, ???"), None);
    assert_eq!(
        ReferrerPolicy::parse_header_or_default("bogus"),
        ReferrerPolicy::StrictOriginWhenCrossOrigin
    );

    // Legacy <meta name="referrer"> aliases
    assert_eq!(ReferrerPolicy::parse_header("never"), Some(ReferrerPolicy::NoReferrer));
    assert_eq!(
        ReferrerPolicy::parse_header("default"),
        Some(ReferrerPolicy::NoReferrerWhenDowngrade)
    );
    assert_eq!(ReferrerPolicy::parse_header("always"), Some(ReferrerPolicy::UnsafeUrl));
    assert_eq!(
        ReferrerPolicy::parse_header("ORIGIN-WHEN-CROSSORIGIN"),
        Some(ReferrerPolicy::OriginWhenCrossOrigin)
    );
}

#[test]
fn referrer_all_eight_policies_matrix() {
    let https_doc = url("https://user:secret@site.example:8443/a/b?k=v#frag");
    let https_same = url("https://site.example:8443/other");
    let https_cross = url("https://other.example/path");
    let http_down = url("http://other.example/path");
    let http_doc = url("http://site.example/a/b?k=v#frag");
    let http_same = url("http://site.example/other");
    let http_cross = url("http://other.example/path");
    let https_up = url("https://other.example/path");

    let full_https = Some("https://site.example:8443/a/b?k=v".to_owned());
    let orig_https = Some("https://site.example:8443/".to_owned());
    let full_http = Some("http://site.example/a/b?k=v".to_owned());
    let orig_http = Some("http://site.example/".to_owned());

    // 1. no-referrer
    for (d, r) in [
        (&https_doc, &https_same),
        (&https_doc, &https_cross),
        (&https_doc, &http_down),
        (&http_doc, &https_up),
    ] {
        assert_eq!(compute_referrer(ReferrerPolicy::NoReferrer, d, r), None);
    }

    // 2. no-referrer-when-downgrade
    assert_eq!(compute_referrer(ReferrerPolicy::NoReferrerWhenDowngrade, &https_doc, &https_same), full_https);
    assert_eq!(compute_referrer(ReferrerPolicy::NoReferrerWhenDowngrade, &https_doc, &https_cross), full_https);
    assert_eq!(compute_referrer(ReferrerPolicy::NoReferrerWhenDowngrade, &https_doc, &http_down), None);
    assert_eq!(compute_referrer(ReferrerPolicy::NoReferrerWhenDowngrade, &http_doc, &https_up), full_http);

    // 3. origin
    assert_eq!(compute_referrer(ReferrerPolicy::Origin, &https_doc, &https_same), orig_https);
    assert_eq!(compute_referrer(ReferrerPolicy::Origin, &https_doc, &https_cross), orig_https);
    assert_eq!(compute_referrer(ReferrerPolicy::Origin, &https_doc, &http_down), orig_https);
    assert_eq!(compute_referrer(ReferrerPolicy::Origin, &http_doc, &https_up), orig_http);

    // 4. origin-when-cross-origin
    assert_eq!(compute_referrer(ReferrerPolicy::OriginWhenCrossOrigin, &https_doc, &https_same), full_https);
    assert_eq!(compute_referrer(ReferrerPolicy::OriginWhenCrossOrigin, &https_doc, &https_cross), orig_https);
    assert_eq!(compute_referrer(ReferrerPolicy::OriginWhenCrossOrigin, &https_doc, &http_down), orig_https);
    assert_eq!(compute_referrer(ReferrerPolicy::OriginWhenCrossOrigin, &http_doc, &http_same), full_http);
    assert_eq!(compute_referrer(ReferrerPolicy::OriginWhenCrossOrigin, &http_doc, &https_up), orig_http);

    // 5. same-origin
    assert_eq!(compute_referrer(ReferrerPolicy::SameOrigin, &https_doc, &https_same), full_https);
    assert_eq!(compute_referrer(ReferrerPolicy::SameOrigin, &https_doc, &https_cross), None);
    assert_eq!(compute_referrer(ReferrerPolicy::SameOrigin, &https_doc, &http_down), None);
    assert_eq!(compute_referrer(ReferrerPolicy::SameOrigin, &http_doc, &http_same), full_http);
    assert_eq!(compute_referrer(ReferrerPolicy::SameOrigin, &http_doc, &http_cross), None);

    // 6. strict-origin
    assert_eq!(compute_referrer(ReferrerPolicy::StrictOrigin, &https_doc, &https_same), orig_https);
    assert_eq!(compute_referrer(ReferrerPolicy::StrictOrigin, &https_doc, &https_cross), orig_https);
    assert_eq!(compute_referrer(ReferrerPolicy::StrictOrigin, &https_doc, &http_down), None);
    assert_eq!(compute_referrer(ReferrerPolicy::StrictOrigin, &http_doc, &https_up), orig_http);
    assert_eq!(compute_referrer(ReferrerPolicy::StrictOrigin, &http_doc, &http_cross), orig_http);

    // 7. strict-origin-when-cross-origin (default)
    assert_eq!(compute_referrer(ReferrerPolicy::StrictOriginWhenCrossOrigin, &https_doc, &https_same), full_https);
    assert_eq!(compute_referrer(ReferrerPolicy::StrictOriginWhenCrossOrigin, &https_doc, &https_cross), orig_https);
    assert_eq!(compute_referrer(ReferrerPolicy::StrictOriginWhenCrossOrigin, &https_doc, &http_down), None);
    assert_eq!(compute_referrer(ReferrerPolicy::StrictOriginWhenCrossOrigin, &http_doc, &https_up), orig_http);
    assert_eq!(compute_referrer(ReferrerPolicy::StrictOriginWhenCrossOrigin, &http_doc, &http_same), full_http);
    assert_eq!(compute_referrer(ReferrerPolicy::StrictOriginWhenCrossOrigin, &http_doc, &http_cross), orig_http);

    // 8. unsafe-url (still strips userinfo and fragment!)
    assert_eq!(compute_referrer(ReferrerPolicy::UnsafeUrl, &https_doc, &http_down), full_https);
    assert_eq!(compute_referrer(ReferrerPolicy::UnsafeUrl, &https_doc, &https_cross), full_https);
}

#[test]
fn referrer_non_http_suppression_and_4096_byte_cap() {
    let dest = url("https://example.com/api");

    for non_http in [
        "file:///C:/Users/test/index.html",
        "data:text/html,<h1>hi</h1>",
        "about:blank",
        "blob:https://example.com/uuid-1",
        "ftp://files.example.com/readme.txt",
    ] {
        assert_eq!(
            compute_referrer(ReferrerPolicy::UnsafeUrl, &url(non_http), &dest),
            None
        );
    }

    // Exact 4096-byte full URL is kept; 4097-byte full URL falls back to origin
    let prefix = "https://example.com/";
    let exact_path = "a".repeat(MAX_REFERRER_BYTES - prefix.len());
    let doc_4096 = url(&format!("{prefix}{exact_path}"));
    let ref_4096 = compute_referrer(ReferrerPolicy::UnsafeUrl, &doc_4096, &dest).expect("referrer");
    assert_eq!(ref_4096.len(), MAX_REFERRER_BYTES);

    let over_path = "a".repeat(MAX_REFERRER_BYTES - prefix.len() + 1);
    let doc_4097 = url(&format!("{prefix}{over_path}"));
    let ref_4097 = compute_referrer(ReferrerPolicy::UnsafeUrl, &doc_4097, &dest).expect("origin fallback");
    assert_eq!(ref_4097, "https://example.com/");

    // HTTPS -> http://localhost is NOT a downgrade (loopback is potentially trustworthy)
    let https_doc = url("https://example.com/secret?x=1#frag");
    assert_eq!(
        compute_referrer(
            ReferrerPolicy::StrictOriginWhenCrossOrigin,
            &https_doc,
            &url("http://localhost:8080/cb")
        ),
        Some("https://example.com/".to_owned())
    );

    // Empty query `?` preserved and default port + username stripped
    assert_eq!(
        compute_referrer(
            ReferrerPolicy::UnsafeUrl,
            &url("http://alice@example.com:80/a?#frag"),
            &dest
        ),
        Some("http://example.com/a?".to_owned())
    );
}

// =========================================================================
// 5. Mixed Content & Upgrade-Insecure-Requests
// =========================================================================

#[test]
fn mixed_content_trustworthy_and_upgrade_and_decisions() {
    for trustworthy in [
        "https://example.com/",
        "wss://example.com/socket",
        "http://localhost/",
        "http://localhost:8080/api",
        "http://sub.localhost/",
        "http://localhost./",
        "http://127.0.0.1/",
        "http://127.42.99.1:3000/",
        "http://[::1]:8000/",
        "http://[0:0:0:0:0:0:0:1]/",
        "ws://localhost:9000/",
        "file:///C:/index.html",
        "data:text/plain,hello",
        "about:blank",
        "about:srcdoc",
        "blob:https://example.com/abc",
        "blob:http://localhost/abc",
    ] {
        assert!(
            is_potentially_trustworthy(&url(trustworthy)),
            "expected trustworthy: {trustworthy}"
        );
    }

    for untrustworthy in [
        "http://example.com/",
        "ws://example.com/socket",
        "http://notlocalhost/",
        "http://localhost.example.com/",
        "http://128.0.0.1/",
        "http://[::2]/",
        "ftp://example.com/file",
        "blob:http://example.com/abc",
    ] {
        assert!(
            !is_potentially_trustworthy(&url(untrustworthy)),
            "expected untrustworthy: {untrustworthy}"
        );
    }

    // upgrade_if_needed
    assert_eq!(
        upgrade_if_needed(&url("http://example.com/a?b=1#c"), true).href(),
        "https://example.com/a?b=1#c"
    );
    assert_eq!(
        upgrade_if_needed(&url("http://example.com:80/a"), true).href(),
        "https://example.com/a"
    );
    assert_eq!(
        upgrade_if_needed(&url("http://example.com:8080/a"), true).href(),
        "https://example.com:8080/a"
    );
    assert_eq!(
        upgrade_if_needed(&url("ws://example.com/chat"), true).href(),
        "wss://example.com/chat"
    );
    assert_eq!(
        upgrade_if_needed(&url("http://example.com/a"), false).href(),
        "http://example.com/a"
    );
    assert_eq!(
        upgrade_if_needed(&url("data:text/plain,hi"), true).href(),
        "data:text/plain,hi"
    );

    // check_mixed_content
    let https_page = url("https://example.com/");
    let http_page = url("http://example.com/");
    let insecure_http = url("http://cdn.example.com/res");
    let insecure_ws = url("ws://ws.example.com/live");
    let secure_https = url("https://cdn.example.com/res");
    let loopback = url("http://127.0.0.1:8080/res");

    // Non-HTTPS page allows everything
    assert_eq!(
        check_mixed_content(&http_page, &insecure_http, MixedContentKind::Script),
        MixedContentDecision::Allow
    );

    // HTTPS page allows trustworthy subresources
    assert_eq!(
        check_mixed_content(&https_page, &secure_https, MixedContentKind::Script),
        MixedContentDecision::Allow
    );
    assert_eq!(
        check_mixed_content(&https_page, &loopback, MixedContentKind::Fetch),
        MixedContentDecision::Allow
    );

    // Active mixed content is blocked
    for active in [
        MixedContentKind::Script,
        MixedContentKind::Style,
        MixedContentKind::Fetch,
        MixedContentKind::Frame,
        MixedContentKind::Font,
        MixedContentKind::Worker,
        MixedContentKind::Manifest,
        MixedContentKind::FormAction,
        MixedContentKind::Other,
    ] {
        assert_eq!(
            check_mixed_content(&https_page, &insecure_http, active),
            MixedContentDecision::Block
        );
    }
    assert_eq!(
        check_mixed_content(&https_page, &insecure_ws, MixedContentKind::Fetch),
        MixedContentDecision::Block
    );

    // Passive http: media is AutoUpgrade; block-all-mixed-content escalates to Block
    for passive in [
        MixedContentKind::Image,
        MixedContentKind::Audio,
        MixedContentKind::Video,
    ] {
        assert_eq!(
            check_mixed_content(&https_page, &insecure_http, passive),
            MixedContentDecision::AutoUpgrade
        );
        assert_eq!(
            check_mixed_content_with_policy(&https_page, &insecure_http, passive, true),
            MixedContentDecision::Block
        );
    }

    // Non-upgradeable ftp: image on HTTPS page is blocked
    assert_eq!(
        check_mixed_content(&https_page, &url("ftp://example.com/a.png"), MixedContentKind::Image),
        MixedContentDecision::Block
    );

    // `blob:https://...` page restricts mixed content, while `http://localhost` page does not;
    // `blob:http://example.com/...` subresource on HTTPS page is blocked!
    assert_eq!(
        check_mixed_content(
            &url("blob:https://example.com/uuid"),
            &insecure_http,
            MixedContentKind::Script
        ),
        MixedContentDecision::Block
    );
    assert_eq!(
        check_mixed_content(
            &url("http://localhost:3000/"),
            &insecure_http,
            MixedContentKind::Script
        ),
        MixedContentDecision::Allow
    );
    assert_eq!(
        check_mixed_content(
            &https_page,
            &url("blob:http://example.com/uuid"),
            MixedContentKind::Script
        ),
        MixedContentDecision::Block
    );
    assert_eq!(
        check_mixed_content(
            &https_page,
            &url("blob:https://example.com/uuid"),
            MixedContentKind::Script
        ),
        MixedContentDecision::Allow
    );
}

// =========================================================================
// 6. Hostile / Malformed / Stress Inputs (Panic-Freedom & Bounds)
// =========================================================================

#[test]
fn hostile_inputs_never_panic_or_hang() {
    let page = url("https://example.com/");
    let target = url("https://other.test/a/b/c");

    // Huge malformed CSP header (> 1 MiB) with many commas, semicolons, quotes, Unicode
    let mut giant_csp = String::new();
    for _ in 0..50_000 {
        giant_csp.push_str(",; '' 'nonce-' 'sha256-!!!' http://[::invalid https://a.*.b:99999/é ");
    }
    let ps = PolicySet::parse_header(&giant_csp, CspDisposition::Enforce, CspSource::HttpHeader);
    let _ = ps.check_request(ResourceKind::Script, &target, &page, Some(""), Some("sha256-!!!"));
    let _ = ps.check_inline_script(&page, b"alert(1)", Some("'quoted'"), false);
    let _ = ps.check_eval(&page);

    // Hostile deeply-nested path URL
    let deep_url = url(&format!("https://other.test{}", "/a".repeat(2000)));
    let path_ps = PolicySet::parse_header(
        "script-src https://other.test/a/b/",
        CspDisposition::Enforce,
        CspSource::HttpHeader,
    );
    assert!(path_ps.check_request(ResourceKind::Script, &deep_url, &page, None, None).is_blocked());

    // Huge SRI attribute with absurd Base64 lengths and thousands of tokens
    let huge_b64 = format!("sha256-{} {}", "A".repeat(200_000), "sha512-!@# ".repeat(5000));
    let meta = IntegrityMetadata::parse(&huge_b64);
    assert!(!meta.verify(b"payload"));

    // Invalid Base64 edge cases
    for bad in ["=", "==", "===", "A=", "AB=", "ABC==", "ABCD=", "\0\x7f", "🔥🔥🔥"] {
        assert_eq!(base64_decode(bad), None);
        assert_eq!(Digest::from_base64(HashAlgorithm::Sha256, bad), None);
    }

    // Huge Referrer-Policy header & weird URLs
    let giant_ref_header = format!("{}, origin", "invalid,".repeat(5000));
    let _ = ReferrerPolicy::parse_header(&giant_ref_header);

    for weird in [
        "about:blank",
        "javascript:void(0)",
        "mailto:user@example.com",
        "data:text/plain;base64,SGVsbG8=",
        "blob:blob:https://example.com/nested",
        "file:///",
    ] {
        let u = url(weird);
        let _ = is_potentially_trustworthy(&u);
        let _ = upgrade_if_needed(&u, true);
        let _ = compute_referrer(ReferrerPolicy::StrictOriginWhenCrossOrigin, &u, &target);
        let _ = check_mixed_content(&u, &target, MixedContentKind::Script);
        let _ = check_mixed_content(&page, &u, MixedContentKind::Script);
    }
}
