//! Document security policy extraction and enforcement powered by
//! [`feather_security`]: CSP Level 3, Subresource Integrity (SRI),
//! Referrer-Policy, Mixed Content Level 2, and `upgrade-insecure-requests`.

use feather_dom::{Document, atom};
use feather_security::{
    CspDisposition, CspSource, CspViolation, IntegrityMetadata, MixedContentDecision,
    MixedContentKind, PolicySet, ReferrerPolicy, ResourceKind, check_mixed_content_with_policy,
    compute_referrer, upgrade_if_needed,
};
use feather_url::Url;

use crate::elements;

/// Document security state extracted from HTTP response headers and `<meta>`
/// elements, together with CSP violations observed while loading the page.
#[derive(Debug, Clone, Default)]
pub struct PageSecurity {
    /// Combined CSP Level 3 policies from `Content-Security-Policy`,
    /// `Content-Security-Policy-Report-Only`, and
    /// `<meta http-equiv="Content-Security-Policy">`.
    pub csp: PolicySet,
    /// Effective W3C Referrer Policy from `Referrer-Policy` headers and/or
    /// `<meta name="referrer">`. Defaults to
    /// [`ReferrerPolicy::StrictOriginWhenCrossOrigin`].
    pub referrer_policy: ReferrerPolicy,
    /// CSP violations (both enforced and report-only) observed during page load.
    pub csp_violations: Vec<CspViolation>,
}

/// Outcome of checking a subresource URL against `upgrade-insecure-requests`,
/// Mixed Content Level 2, and CSP Level 3.
#[derive(Debug, Clone)]
pub(crate) struct SubresourceCheck {
    /// Final URL to fetch after any `upgrade-insecure-requests` or passive
    /// mixed-content auto-upgrade rewrite.
    pub url: Url,
    /// `true` iff the load is permitted to proceed (report-only violations
    /// still yield `allowed = true`).
    pub allowed: bool,
    /// Human-readable reason when `allowed == false`.
    pub block_reason: Option<&'static str>,
    /// All CSP violations (enforced and report-only) triggered by this check.
    pub violations: Vec<CspViolation>,
}

/// Extracts CSP and Referrer-Policy state from a document's HTTP response
/// headers and parsed DOM `<meta>` elements.
pub(crate) fn extract_page_security(
    headers: &[(String, String)],
    document: &Document,
) -> PageSecurity {
    let mut csp = PolicySet::new();
    let mut referrer_policy = ReferrerPolicy::default();

    for (name, value) in headers {
        if name.eq_ignore_ascii_case("content-security-policy") {
            csp.add_header(value, CspDisposition::Enforce, CspSource::HttpHeader);
        } else if name.eq_ignore_ascii_case("content-security-policy-report-only") {
            csp.add_header(value, CspDisposition::ReportOnly, CspSource::HttpHeader);
        } else if name.eq_ignore_ascii_case("referrer-policy")
            && let Some(parsed) = ReferrerPolicy::parse_header(value)
        {
            referrer_policy = parsed;
        }
    }

    for node in elements(document) {
        if !document.is_html_element(node, atom::META) {
            continue;
        }
        let Some(content) = document.attribute(node, atom::CONTENT) else {
            continue;
        };
        if let Some(http_equiv) = document.attribute(node, atom::HTTP_EQUIV)
            && http_equiv
                .trim()
                .eq_ignore_ascii_case("content-security-policy")
        {
            // Per CSP3 §3.1, `<meta>` CSP is always enforced (report-only is not
            // supported via `<meta>`) and `PolicySet::add_header` ignores
            // meta-forbidden directives (`frame-ancestors`, `report-uri`, `sandbox`).
            csp.add_header(content, CspDisposition::Enforce, CspSource::MetaElement);
        }
        if let Some(name) = document.attribute(node, atom::NAME)
            && name.trim().eq_ignore_ascii_case("referrer")
            && let Some(parsed) = ReferrerPolicy::parse_header(content)
        {
            referrer_policy = parsed;
        }
    }

    PageSecurity {
        csp,
        referrer_policy,
        csp_violations: Vec::new(),
    }
}

/// Evaluates `upgrade-insecure-requests`, Mixed Content Level 2, and CSP3 for a
/// subresource URL before any network request is made.
pub(crate) fn evaluate_subresource_url(
    security: &PageSecurity,
    page_url: &Url,
    raw_url: &Url,
    resource_kind: ResourceKind,
    mixed_kind: MixedContentKind,
    nonce: Option<&str>,
    integrity: Option<&str>,
) -> SubresourceCheck {
    // 1. W3C Upgrade Insecure Requests §4.1 runs prior to mixed-content and CSP checks.
    let mut effective_url = upgrade_if_needed(raw_url, security.csp.should_upgrade_insecure_requests());

    // 2. W3C Mixed Content Level 2.
    match check_mixed_content_with_policy(
        page_url,
        &effective_url,
        mixed_kind,
        security.csp.should_block_all_mixed_content(),
    ) {
        MixedContentDecision::Allow => {}
        MixedContentDecision::AutoUpgrade => {
            effective_url = upgrade_if_needed(&effective_url, true);
        }
        MixedContentDecision::Block => {
            return SubresourceCheck {
                url: effective_url,
                allowed: false,
                block_reason: Some("blocked as mixed content"),
                violations: Vec::new(),
            };
        }
    }

    // 3. W3C Content Security Policy Level 3.
    let decision = security.csp.check_request(
        resource_kind,
        &effective_url,
        page_url,
        nonce,
        integrity,
    );
    let allowed = decision.is_allowed();
    SubresourceCheck {
        url: effective_url,
        allowed,
        block_reason: (!allowed).then_some("blocked by Content-Security-Policy"),
        violations: decision.violations,
    }
}

/// Verifies fetched subresource bytes against an optional `integrity` attribute
/// per W3C Subresource Integrity §3.3.5.
pub(crate) fn verify_sri(integrity: Option<&str>, body: &[u8]) -> bool {
    match integrity {
        Some(attr) => IntegrityMetadata::parse(attr).verify(body),
        None => true,
    }
}

/// Computes the outgoing `Referer` header value for a subresource request from
/// `page_url` to `target_url`, honoring an optional per-element `referrerpolicy`
/// override before falling back to the document's `Referrer-Policy`.
pub(crate) fn compute_subresource_referrer(
    doc_policy: ReferrerPolicy,
    element_policy: Option<ReferrerPolicy>,
    page_url: &Url,
    target_url: &Url,
) -> Option<String> {
    compute_referrer(element_policy.unwrap_or(doc_policy), page_url, target_url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_headers_and_meta_security_policies() {
        let doc = feather_html::parse_document(
            "<!doctype html><head>\
             <meta http-equiv='Content-Security-Policy' content=\"img-src 'none'\">\
             <meta name='referrer' content='origin'>\
             </head><body></body>",
        );
        let headers = vec![
            (
                "Content-Security-Policy".to_string(),
                "style-src 'self'".to_string(),
            ),
            (
                "Content-Security-Policy-Report-Only".to_string(),
                "font-src 'none'".to_string(),
            ),
            ("Referrer-Policy".to_string(), "no-referrer".to_string()),
        ];

        let sec = extract_page_security(&headers, &doc);
        assert_eq!(sec.csp.policies().len(), 3);
        // `<meta name="referrer">` overrides the earlier HTTP header.
        assert_eq!(sec.referrer_policy, ReferrerPolicy::Origin);

        let page = Url::parse("https://example.com/app/index.html", None).unwrap();
        let img = Url::parse("https://example.com/pic.png", None).unwrap();
        let font = Url::parse("https://example.com/font.ttf", None).unwrap();

        let img_check = evaluate_subresource_url(
            &sec,
            &page,
            &img,
            ResourceKind::Image,
            MixedContentKind::Image,
            None,
            None,
        );
        assert!(!img_check.allowed);
        assert_eq!(img_check.violations.len(), 1);

        // Report-only font-src allows the load while recording the violation.
        let font_check = evaluate_subresource_url(
            &sec,
            &page,
            &font,
            ResourceKind::Font,
            MixedContentKind::Font,
            None,
            None,
        );
        assert!(font_check.allowed);
        assert_eq!(font_check.violations.len(), 1);
        assert_eq!(
            font_check.violations[0].disposition,
            CspDisposition::ReportOnly
        );
    }

    #[test]
    fn mixed_content_and_upgrade_insecure_requests() {
        let https_page = Url::parse("https://secure.example/page", None).unwrap();
        let http_css = Url::parse("http://cdn.example/site.css", None).unwrap();
        let http_img = Url::parse("http://cdn.example/pic.png", None).unwrap();

        // Without upgrade-insecure-requests: active http: CSS is blocked on https: page,
        // while passive http: image is auto-upgraded to https:.
        let default_sec = PageSecurity::default();
        let css_check = evaluate_subresource_url(
            &default_sec,
            &https_page,
            &http_css,
            ResourceKind::Style,
            MixedContentKind::Style,
            None,
            None,
        );
        assert!(!css_check.allowed);
        assert_eq!(css_check.block_reason, Some("blocked as mixed content"));

        let img_check = evaluate_subresource_url(
            &default_sec,
            &https_page,
            &http_img,
            ResourceKind::Image,
            MixedContentKind::Image,
            None,
            None,
        );
        assert!(img_check.allowed);
        assert_eq!(img_check.url.href(), "https://cdn.example/pic.png");

        // With `upgrade-insecure-requests`, even active http: CSS is upgraded to https: and allowed!
        let mut upgrade_sec = PageSecurity::default();
        upgrade_sec.csp.add_header(
            "upgrade-insecure-requests",
            CspDisposition::Enforce,
            CspSource::HttpHeader,
        );
        let upgraded_css = evaluate_subresource_url(
            &upgrade_sec,
            &https_page,
            &http_css,
            ResourceKind::Style,
            MixedContentKind::Style,
            None,
            None,
        );
        assert!(upgraded_css.allowed);
        assert_eq!(upgraded_css.url.href(), "https://cdn.example/site.css");

        // With `block-all-mixed-content`, passive http: images are also blocked.
        let mut block_all_sec = PageSecurity::default();
        block_all_sec.csp.add_header(
            "block-all-mixed-content",
            CspDisposition::Enforce,
            CspSource::HttpHeader,
        );
        let blocked_img = evaluate_subresource_url(
            &block_all_sec,
            &https_page,
            &http_img,
            ResourceKind::Image,
            MixedContentKind::Image,
            None,
            None,
        );
        assert!(!blocked_img.allowed);
        assert_eq!(blocked_img.block_reason, Some("blocked as mixed content"));
    }
}
