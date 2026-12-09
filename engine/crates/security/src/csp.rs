//! W3C Content Security Policy Level 3 (CSP3) parser and evaluator.
//!
//! Implements CSP3 header and `<meta>` parsing, multi-policy intersection,
//! exact fetch-directive fallback chains (§6.1), source-expression matching
//! (§6.7.2), inline script/style/eval/navigation checks, sandbox flags,
//! `upgrade-insecure-requests`, and `block-all-mixed-content`.

use std::fmt;
use std::ops::{BitAnd, BitOr};

use feather_url::Url;

use crate::hash::{Digest, HashAlgorithm, try_compute_digest};
use crate::sri::IntegrityMetadata;

/// Resource caps protecting against adversarial/pathological CSP headers.
const MAX_HEADER_BYTES: usize = 1_048_576;
const MAX_POLICY_SEGMENTS: usize = 1024;
const MAX_POLICIES_PER_SET: usize = 64;
const MAX_DIRECTIVES_PER_POLICY: usize = 128;
const MAX_SOURCES_PER_DIRECTIVE: usize = 512;
const MAX_REPORT_URIS_PER_POLICY: usize = 32;
const MAX_HOST_LEN: usize = 512;
const MAX_NONCE_LEN: usize = 4096;
const MAX_PATH_LEN: usize = 4096;

/// Enforcement mode of a CSP policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CspDisposition {
    /// Violations block the action and produce violation records.
    Enforce,
    /// Violations are recorded for reporting without blocking the action.
    ReportOnly,
}

/// Delivery source of a CSP policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CspSource {
    /// Delivered via `Content-Security-Policy` or
    /// `Content-Security-Policy-Report-Only` HTTP response header.
    HttpHeader,
    /// Delivered via `<meta http-equiv="Content-Security-Policy">`.
    /// Per CSP3 §2.2.1 / §3.1, `frame-ancestors`, `report-uri`, and `sandbox`
    /// directives are ignored inside `<meta>` policies.
    MetaElement,
}

/// Supported CSP3 directives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Directive {
    DefaultSrc,
    ScriptSrc,
    ScriptSrcElem,
    ScriptSrcAttr,
    StyleSrc,
    StyleSrcElem,
    StyleSrcAttr,
    ImgSrc,
    ConnectSrc,
    FontSrc,
    FrameSrc,
    ChildSrc,
    ObjectSrc,
    MediaSrc,
    WorkerSrc,
    ManifestSrc,
    BaseUri,
    FormAction,
    FrameAncestors,
    Sandbox,
    UpgradeInsecureRequests,
    BlockAllMixedContent,
    ReportUri,
    ReportTo,
}

impl Directive {
    /// Parses a CSP directive name (ASCII case-insensitive).
    pub fn from_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("default-src") {
            Some(Self::DefaultSrc)
        } else if name.eq_ignore_ascii_case("script-src") {
            Some(Self::ScriptSrc)
        } else if name.eq_ignore_ascii_case("script-src-elem") {
            Some(Self::ScriptSrcElem)
        } else if name.eq_ignore_ascii_case("script-src-attr") {
            Some(Self::ScriptSrcAttr)
        } else if name.eq_ignore_ascii_case("style-src") {
            Some(Self::StyleSrc)
        } else if name.eq_ignore_ascii_case("style-src-elem") {
            Some(Self::StyleSrcElem)
        } else if name.eq_ignore_ascii_case("style-src-attr") {
            Some(Self::StyleSrcAttr)
        } else if name.eq_ignore_ascii_case("img-src") {
            Some(Self::ImgSrc)
        } else if name.eq_ignore_ascii_case("connect-src") {
            Some(Self::ConnectSrc)
        } else if name.eq_ignore_ascii_case("font-src") {
            Some(Self::FontSrc)
        } else if name.eq_ignore_ascii_case("frame-src") {
            Some(Self::FrameSrc)
        } else if name.eq_ignore_ascii_case("child-src") {
            Some(Self::ChildSrc)
        } else if name.eq_ignore_ascii_case("object-src") {
            Some(Self::ObjectSrc)
        } else if name.eq_ignore_ascii_case("media-src") {
            Some(Self::MediaSrc)
        } else if name.eq_ignore_ascii_case("worker-src") {
            Some(Self::WorkerSrc)
        } else if name.eq_ignore_ascii_case("manifest-src") {
            Some(Self::ManifestSrc)
        } else if name.eq_ignore_ascii_case("base-uri") {
            Some(Self::BaseUri)
        } else if name.eq_ignore_ascii_case("form-action") {
            Some(Self::FormAction)
        } else if name.eq_ignore_ascii_case("frame-ancestors") {
            Some(Self::FrameAncestors)
        } else if name.eq_ignore_ascii_case("sandbox") {
            Some(Self::Sandbox)
        } else if name.eq_ignore_ascii_case("upgrade-insecure-requests") {
            Some(Self::UpgradeInsecureRequests)
        } else if name.eq_ignore_ascii_case("block-all-mixed-content") {
            Some(Self::BlockAllMixedContent)
        } else if name.eq_ignore_ascii_case("report-uri") {
            Some(Self::ReportUri)
        } else if name.eq_ignore_ascii_case("report-to") {
            Some(Self::ReportTo)
        } else {
            None
        }
    }

    /// Canonical lowercase directive name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DefaultSrc => "default-src",
            Self::ScriptSrc => "script-src",
            Self::ScriptSrcElem => "script-src-elem",
            Self::ScriptSrcAttr => "script-src-attr",
            Self::StyleSrc => "style-src",
            Self::StyleSrcElem => "style-src-elem",
            Self::StyleSrcAttr => "style-src-attr",
            Self::ImgSrc => "img-src",
            Self::ConnectSrc => "connect-src",
            Self::FontSrc => "font-src",
            Self::FrameSrc => "frame-src",
            Self::ChildSrc => "child-src",
            Self::ObjectSrc => "object-src",
            Self::MediaSrc => "media-src",
            Self::WorkerSrc => "worker-src",
            Self::ManifestSrc => "manifest-src",
            Self::BaseUri => "base-uri",
            Self::FormAction => "form-action",
            Self::FrameAncestors => "frame-ancestors",
            Self::Sandbox => "sandbox",
            Self::UpgradeInsecureRequests => "upgrade-insecure-requests",
            Self::BlockAllMixedContent => "block-all-mixed-content",
            Self::ReportUri => "report-uri",
            Self::ReportTo => "report-to",
        }
    }

    /// Returns `true` if this directive must be ignored in `<meta>` policies
    /// per CSP3 §2.2.1 / §3.1.
    pub const fn is_forbidden_in_meta(self) -> bool {
        matches!(self, Self::FrameAncestors | Self::ReportUri | Self::Sandbox)
    }
}

impl fmt::Display for Directive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Kind of subresource request being checked by [`PolicySet::check_request`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    Script,
    Style,
    Image,
    Connect,
    Font,
    Frame,
    Object,
    Media,
    Worker,
    Manifest,
    Other,
}

impl ResourceKind {
    /// Exact CSP3 §6.1 fallback chain for this resource kind.
    pub const fn fallback_chain(self) -> &'static [Directive] {
        match self {
            Self::Script => &[
                Directive::ScriptSrcElem,
                Directive::ScriptSrc,
                Directive::DefaultSrc,
            ],
            Self::Style => &[
                Directive::StyleSrcElem,
                Directive::StyleSrc,
                Directive::DefaultSrc,
            ],
            Self::Image => &[Directive::ImgSrc, Directive::DefaultSrc],
            Self::Connect => &[Directive::ConnectSrc, Directive::DefaultSrc],
            Self::Font => &[Directive::FontSrc, Directive::DefaultSrc],
            Self::Frame => &[
                Directive::FrameSrc,
                Directive::ChildSrc,
                Directive::DefaultSrc,
            ],
            Self::Object => &[Directive::ObjectSrc, Directive::DefaultSrc],
            Self::Media => &[Directive::MediaSrc, Directive::DefaultSrc],
            Self::Worker => &[
                Directive::WorkerSrc,
                Directive::ChildSrc,
                Directive::ScriptSrc,
                Directive::DefaultSrc,
            ],
            Self::Manifest => &[Directive::ManifestSrc, Directive::DefaultSrc],
            Self::Other => &[Directive::DefaultSrc],
        }
    }

    /// Most-specific directive governing this resource kind.
    pub const fn effective_directive(self) -> Directive {
        match self {
            Self::Script => Directive::ScriptSrcElem,
            Self::Style => Directive::StyleSrcElem,
            Self::Image => Directive::ImgSrc,
            Self::Connect => Directive::ConnectSrc,
            Self::Font => Directive::FontSrc,
            Self::Frame => Directive::FrameSrc,
            Self::Object => Directive::ObjectSrc,
            Self::Media => Directive::MediaSrc,
            Self::Worker => Directive::WorkerSrc,
            Self::Manifest => Directive::ManifestSrc,
            Self::Other => Directive::DefaultSrc,
        }
    }
}

/// Navigation / document directives checked by [`PolicySet::check_navigation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NavigationDirective {
    BaseUri,
    FormAction,
    FrameAncestors,
}

impl NavigationDirective {
    /// Corresponding CSP3 [`Directive`].
    pub const fn to_directive(self) -> Directive {
        match self {
            Self::BaseUri => Directive::BaseUri,
            Self::FormAction => Directive::FormAction,
            Self::FrameAncestors => Directive::FrameAncestors,
        }
    }
}

/// Bitmask of `allow-*` exceptions granted by a CSP `sandbox` directive.
///
/// An empty `SandboxFlags::NONE` means full sandboxing with no exceptions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SandboxFlags(u32);

impl SandboxFlags {
    pub const NONE: Self = Self(0);
    pub const ALLOW_FORMS: Self = Self(1 << 0);
    pub const ALLOW_MODALS: Self = Self(1 << 1);
    pub const ALLOW_ORIENTATION_LOCK: Self = Self(1 << 2);
    pub const ALLOW_POINTER_LOCK: Self = Self(1 << 3);
    pub const ALLOW_POPUPS: Self = Self(1 << 4);
    pub const ALLOW_POPUPS_TO_ESCAPE_SANDBOX: Self = Self(1 << 5);
    pub const ALLOW_PRESENTATION: Self = Self(1 << 6);
    pub const ALLOW_SAME_ORIGIN: Self = Self(1 << 7);
    pub const ALLOW_SCRIPTS: Self = Self(1 << 8);
    pub const ALLOW_TOP_NAVIGATION: Self = Self(1 << 9);
    pub const ALLOW_TOP_NAVIGATION_BY_USER_ACTIVATION: Self = Self(1 << 10);
    pub const ALLOW_TOP_NAVIGATION_TO_CUSTOM_PROTOCOLS: Self = Self(1 << 11);
    pub const ALLOW_DOWNLOADS: Self = Self(1 << 12);

    /// Parses a single `allow-*` sandbox token (ASCII case-insensitive).
    pub fn from_token(token: &str) -> Option<Self> {
        if token.eq_ignore_ascii_case("allow-forms") {
            Some(Self::ALLOW_FORMS)
        } else if token.eq_ignore_ascii_case("allow-modals") {
            Some(Self::ALLOW_MODALS)
        } else if token.eq_ignore_ascii_case("allow-orientation-lock") {
            Some(Self::ALLOW_ORIENTATION_LOCK)
        } else if token.eq_ignore_ascii_case("allow-pointer-lock") {
            Some(Self::ALLOW_POINTER_LOCK)
        } else if token.eq_ignore_ascii_case("allow-popups") {
            Some(Self::ALLOW_POPUPS)
        } else if token.eq_ignore_ascii_case("allow-popups-to-escape-sandbox") {
            Some(Self::ALLOW_POPUPS_TO_ESCAPE_SANDBOX)
        } else if token.eq_ignore_ascii_case("allow-presentation") {
            Some(Self::ALLOW_PRESENTATION)
        } else if token.eq_ignore_ascii_case("allow-same-origin") {
            Some(Self::ALLOW_SAME_ORIGIN)
        } else if token.eq_ignore_ascii_case("allow-scripts") {
            Some(Self::ALLOW_SCRIPTS)
        } else if token.eq_ignore_ascii_case("allow-top-navigation") {
            Some(Self::ALLOW_TOP_NAVIGATION)
        } else if token.eq_ignore_ascii_case("allow-top-navigation-by-user-activation") {
            Some(Self::ALLOW_TOP_NAVIGATION_BY_USER_ACTIVATION)
        } else if token.eq_ignore_ascii_case("allow-top-navigation-to-custom-protocols") {
            Some(Self::ALLOW_TOP_NAVIGATION_TO_CUSTOM_PROTOCOLS)
        } else if token.eq_ignore_ascii_case("allow-downloads") {
            Some(Self::ALLOW_DOWNLOADS)
        } else {
            None
        }
    }

    /// Raw bitmask representation.
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Returns `true` if no `allow-*` exceptions are set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if all bits in `other` are set in `self`.
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Inserts `other`'s bits into `self`.
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// Bitwise union of two flag sets.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Bitwise intersection of two flag sets (used across multiple CSP policies).
    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}

impl BitOr for SandboxFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

impl BitAnd for SandboxFlags {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self {
        self.intersection(rhs)
    }
}

/// Host matching specification inside a CSP host source.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum HostSpec {
    /// Wildcard host `*` (e.g., `https://*`, `*:8080`).
    Any,
    /// Exact canonicalized host (e.g., `example.com`, `127.0.0.1`, `[::1]`).
    Exact(String),
    /// Subdomain wildcard `*.example.com` (stores `"example.com"`).
    /// Matches `a.example.com` and `a.b.example.com`, but NOT `example.com`.
    WildcardSubdomain(String),
}

/// Port matching specification inside a CSP host source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PortSpec {
    /// No explicit port in expression: matches only the target scheme's default port.
    Default,
    /// Explicit wildcard `:*`: matches any port.
    Any,
    /// Explicit numeric port `:8080`.
    Exact(u16),
}

/// Parsed CSP host source `[scheme://]host[:port][/path]`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HostSource {
    pub scheme: Option<String>,
    pub host: HostSpec,
    pub port: PortSpec,
    pub path: Option<String>,
}

/// Parsed CSP3 source expression.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SourceExpression {
    None,
    SelfKeyword,
    UnsafeInline,
    UnsafeEval,
    WasmUnsafeEval,
    UnsafeHashes,
    StrictDynamic,
    ReportSample,
    Wildcard,
    Nonce(String),
    Hash(Digest),
    Scheme(String),
    Host(HostSource),
}

/// Source list belonging to a single CSP directive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceList {
    expressions: Vec<SourceExpression>,
}

impl SourceList {
    /// Returns the parsed source expressions in this directive.
    pub fn expressions(&self) -> &[SourceExpression] {
        &self.expressions
    }

    fn contains_nonce(&self, nonce: &str) -> bool {
        if nonce.is_empty() {
            return false;
        }
        self.expressions
            .iter()
            .any(|expr| matches!(expr, SourceExpression::Nonce(n) if n == nonce))
    }

    fn has_any_nonce(&self) -> bool {
        self.expressions
            .iter()
            .any(|expr| matches!(expr, SourceExpression::Nonce(_)))
    }

    fn has_any_hash(&self) -> bool {
        self.expressions
            .iter()
            .any(|expr| matches!(expr, SourceExpression::Hash(_)))
    }

    fn has_unsafe_inline(&self) -> bool {
        self.expressions
            .iter()
            .any(|expr| matches!(expr, SourceExpression::UnsafeInline))
    }

    fn has_unsafe_eval(&self) -> bool {
        self.expressions
            .iter()
            .any(|expr| matches!(expr, SourceExpression::UnsafeEval))
    }

    fn has_wasm_unsafe_eval(&self) -> bool {
        self.expressions
            .iter()
            .any(|expr| matches!(expr, SourceExpression::WasmUnsafeEval))
    }

    fn has_unsafe_hashes(&self) -> bool {
        self.expressions
            .iter()
            .any(|expr| matches!(expr, SourceExpression::UnsafeHashes))
    }

    fn has_strict_dynamic(&self) -> bool {
        self.expressions
            .iter()
            .any(|expr| matches!(expr, SourceExpression::StrictDynamic))
    }

    fn matches_digest(&self, digest: &Digest) -> bool {
        self.expressions
            .iter()
            .any(|expr| matches!(expr, SourceExpression::Hash(d) if d.constant_time_eq(digest)))
    }

    fn matches_inline_bytes(&self, bytes: &[u8]) -> bool {
        // Each digest is computed at most once; `Some(None)` records a CNG
        // failure, which matches nothing (fail closed).
        let mut computed_256: Option<Option<Digest>> = None;
        let mut computed_384: Option<Option<Digest>> = None;
        let mut computed_512: Option<Option<Digest>> = None;

        for expr in &self.expressions {
            if let SourceExpression::Hash(expected) = expr {
                let algorithm = expected.algorithm();
                let slot = match algorithm {
                    HashAlgorithm::Sha256 => &mut computed_256,
                    HashAlgorithm::Sha384 => &mut computed_384,
                    HashAlgorithm::Sha512 => &mut computed_512,
                };
                let actual = *slot.get_or_insert_with(|| try_compute_digest(algorithm, bytes));
                if let Some(actual) = actual
                    && expected.constant_time_eq(&actual)
                {
                    return true;
                }
            }
        }
        false
    }

    fn matches_integrity(&self, integrity_attr: &str) -> bool {
        if !self.has_any_hash() {
            return false;
        }
        let metadata = IntegrityMetadata::parse(integrity_attr);
        if metadata.is_empty() {
            return false;
        }
        // Per CSP3 §6.7.2.1: every parsed integrity hash must match a hash
        // source present in this directive.
        metadata
            .hashes()
            .iter()
            .all(|item| matches!(item.digest, Some(ref d) if self.matches_digest(d)))
    }

    fn matches_url(&self, target_url: &Url, page_url: &Url) -> bool {
        self.expressions
            .iter()
            .any(|expr| match_url_to_expression(target_url, page_url, expr))
    }
}

/// A single parsed CSP3 policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    disposition: CspDisposition,
    source: CspSource,
    source_directives: Vec<(Directive, SourceList)>,
    sandbox: Option<SandboxFlags>,
    upgrade_insecure_requests: bool,
    block_all_mixed_content: bool,
    report_uris: Vec<String>,
    report_to: Option<String>,
}

impl Policy {
    /// Disposition (`Enforce` or `ReportOnly`).
    pub const fn disposition(&self) -> CspDisposition {
        self.disposition
    }

    /// Delivery source (`HttpHeader` or `MetaElement`).
    pub const fn source(&self) -> CspSource {
        self.source
    }

    /// Looks up an explicit source-list directive (without fallback).
    pub fn directive(&self, directive: Directive) -> Option<&SourceList> {
        self.source_directives
            .iter()
            .find(|(d, _)| *d == directive)
            .map(|(_, list)| list)
    }

    /// Resolves the first present directive along `chain`.
    fn resolve_fallback(&self, chain: &[Directive]) -> Option<(Directive, &SourceList)> {
        for &dir in chain {
            if let Some(list) = self.directive(dir) {
                return Some((dir, list));
            }
        }
        None
    }

    /// Sandbox flags if the `sandbox` directive was present in this policy.
    pub const fn sandbox(&self) -> Option<SandboxFlags> {
        self.sandbox
    }

    /// Whether `upgrade-insecure-requests` was present in this policy.
    pub const fn upgrade_insecure_requests(&self) -> bool {
        self.upgrade_insecure_requests
    }

    /// Whether `block-all-mixed-content` was present in this policy.
    pub const fn block_all_mixed_content(&self) -> bool {
        self.block_all_mixed_content
    }

    /// Reporting endpoints declared by `report-uri` (empty in `<meta>` policies).
    pub fn report_uris(&self) -> &[String] {
        &self.report_uris
    }

    /// Reporting group declared by `report-to`, if any.
    pub fn report_to(&self) -> Option<&str> {
        self.report_to.as_deref()
    }

    fn is_empty(&self) -> bool {
        self.source_directives.is_empty()
            && self.sandbox.is_none()
            && !self.upgrade_insecure_requests
            && !self.block_all_mixed_content
            && self.report_uris.is_empty()
            && self.report_to.is_none()
    }
}

/// Structured detail for a single CSP violation (enforced or report-only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CspViolation {
    pub disposition: CspDisposition,
    /// The directive actually present in the policy that triggered the block.
    pub violated_directive: Directive,
    /// The specific directive for the attempted operation (e.g. `script-src-elem`).
    pub effective_directive: Directive,
    /// Blocked target URI, `"inline"`, or `"eval"`.
    pub blocked_uri: String,
    /// Document URL (without fragment) where the violation occurred.
    pub document_uri: String,
    /// Zero-based index of the violating policy within the [`PolicySet`].
    pub policy_index: usize,
}

/// Result of evaluating a [`PolicySet`] against a single operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CspDecision {
    /// `true` iff every **enforced** policy allowed the operation.
    pub allowed: bool,
    /// All violations recorded across both `Enforce` and `ReportOnly` policies.
    pub violations: Vec<CspViolation>,
}

impl CspDecision {
    /// Returns `true` if no enforced policy blocked the operation.
    pub const fn is_allowed(&self) -> bool {
        self.allowed
    }

    /// Returns `true` if at least one enforced policy blocked the operation.
    pub const fn is_blocked(&self) -> bool {
        !self.allowed
    }

    /// Returns `true` if any violation (enforced or report-only) was recorded.
    pub fn has_violations(&self) -> bool {
        !self.violations.is_empty()
    }

    /// Iterator over violations from `Enforce` policies.
    pub fn enforced_violations(&self) -> impl Iterator<Item = &CspViolation> {
        self.violations
            .iter()
            .filter(|v| v.disposition == CspDisposition::Enforce)
    }

    /// Iterator over violations from `ReportOnly` policies.
    pub fn report_only_violations(&self) -> impl Iterator<Item = &CspViolation> {
        self.violations
            .iter()
            .filter(|v| v.disposition == CspDisposition::ReportOnly)
    }
}

/// A collection of CSP3 policies evaluated together with AND intersection
/// semantics for enforced policies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicySet {
    policies: Vec<Policy>,
}

impl PolicySet {
    /// Creates an empty `PolicySet` (allows everything).
    pub const fn new() -> Self {
        Self {
            policies: Vec::new(),
        }
    }

    /// Parses one or more comma-separated policies from `header_value` per
    /// CSP3 §2.2.1.
    pub fn parse_header(
        header_value: &str,
        disposition: CspDisposition,
        source: CspSource,
    ) -> Self {
        let mut set = Self::new();
        set.add_header(header_value, disposition, source);
        set
    }

    /// Parses and appends policies from an additional header or `<meta>` element.
    pub fn add_header(
        &mut self,
        header_value: &str,
        disposition: CspDisposition,
        source: CspSource,
    ) {
        let bounded = truncate_utf8(header_value, MAX_HEADER_BYTES);
        for segment in bounded.split(',').take(MAX_POLICY_SEGMENTS) {
            if self.policies.len() >= MAX_POLICIES_PER_SET {
                break;
            }
            if let Some(policy) = parse_single_policy(segment, disposition, source) {
                self.policies.push(policy);
            }
        }
    }

    /// Merges all policies from `other` into `self` (up to [`MAX_POLICIES_PER_SET`]).
    pub fn extend_from(&mut self, other: PolicySet) {
        for policy in other.policies {
            if self.policies.len() >= MAX_POLICIES_PER_SET {
                break;
            }
            self.policies.push(policy);
        }
    }

    /// Returns `true` if no policies are registered.
    pub fn is_empty(&self) -> bool {
        self.policies.is_empty()
    }

    /// All parsed policies in this set.
    pub fn policies(&self) -> &[Policy] {
        &self.policies
    }

    /// Returns `true` iff any **enforced** policy declares
    /// `upgrade-insecure-requests` (W3C Upgrade Insecure Requests §3.1:
    /// report-only policies do not activate upgrading).
    pub fn should_upgrade_insecure_requests(&self) -> bool {
        self.policies.iter().any(|p| {
            p.disposition == CspDisposition::Enforce && p.upgrade_insecure_requests
        })
    }

    /// Returns `true` iff any **enforced** policy declares
    /// `block-all-mixed-content`.
    pub fn should_block_all_mixed_content(&self) -> bool {
        self.policies.iter().any(|p| {
            p.disposition == CspDisposition::Enforce && p.block_all_mixed_content
        })
    }

    /// Computes the effective sandbox flags across all **enforced** policies.
    ///
    /// Returns `None` if no enforced policy contains a `sandbox` directive;
    /// otherwise returns the bitwise intersection of all enforced policies'
    /// `sandbox` allow-flags.
    pub fn effective_sandbox(&self) -> Option<SandboxFlags> {
        let mut combined: Option<SandboxFlags> = None;
        for policy in &self.policies {
            if policy.disposition != CspDisposition::Enforce {
                continue;
            }
            if let Some(flags) = policy.sandbox {
                combined = Some(match combined {
                    Some(prev) => prev.intersection(flags),
                    None => flags,
                });
            }
        }
        combined
    }

    /// Checks a subresource request against every policy in this set.
    pub fn check_request(
        &self,
        resource_kind: ResourceKind,
        target_url: &Url,
        page_url: &Url,
        nonce: Option<&str>,
        integrity: Option<&str>,
    ) -> CspDecision {
        self.check_request_inner(resource_kind, target_url, page_url, nonce, integrity, true)
    }

    /// Checks a script request created dynamically by an already-trusted script
    /// (`parser_inserted = false`). Under `'strict-dynamic'`, non-parser-inserted
    /// scripts are allowed by propagation per CSP3 §6.6.1.1.
    pub fn check_dynamic_script_request(
        &self,
        target_url: &Url,
        page_url: &Url,
        nonce: Option<&str>,
        integrity: Option<&str>,
    ) -> CspDecision {
        self.check_request_inner(ResourceKind::Script, target_url, page_url, nonce, integrity, false)
    }

    fn check_request_inner(
        &self,
        resource_kind: ResourceKind,
        target_url: &Url,
        page_url: &Url,
        nonce: Option<&str>,
        integrity: Option<&str>,
        parser_inserted: bool,
    ) -> CspDecision {
        let chain = resource_kind.fallback_chain();
        let effective_directive = resource_kind.effective_directive();
        let nonceable = matches!(resource_kind, ResourceKind::Script | ResourceKind::Style);
        let integrity_eligible = matches!(resource_kind, ResourceKind::Script | ResourceKind::Style);

        let mut allowed = true;
        let mut violations = Vec::new();

        for (policy_index, policy) in self.policies.iter().enumerate() {
            let Some((violated_directive, sources)) = policy.resolve_fallback(chain) else {
                continue;
            };

            let mut matched = false;

            if nonceable && let Some(n) = nonce && sources.contains_nonce(n) {
                matched = true;
            }

            if !matched
                && integrity_eligible
                && let Some(attr) = integrity
                && sources.matches_integrity(attr)
            {
                matched = true;
            }

            if !matched {
                if resource_kind == ResourceKind::Script && sources.has_strict_dynamic() {
                    // Under 'strict-dynamic', host/scheme/'self'/* expressions are
                    // ignored; only non-parser-inserted scripts propagate trust.
                    if !parser_inserted {
                        matched = true;
                    }
                } else if sources.matches_url(target_url, page_url) {
                    matched = true;
                }
            }

            if !matched {
                if policy.disposition == CspDisposition::Enforce {
                    allowed = false;
                }
                violations.push(CspViolation {
                    disposition: policy.disposition,
                    violated_directive,
                    effective_directive,
                    blocked_uri: target_url.href_without_fragment().to_owned(),
                    document_uri: page_url.href_without_fragment().to_owned(),
                    policy_index,
                });
            }
        }

        CspDecision {
            allowed,
            violations,
        }
    }

    /// Checks an inline `<script>` element (`is_attr = false`) or inline event
    /// handler attribute (`is_attr = true`) per CSP3 §6.6.1.1 & §6.7.2.7.
    ///
    /// `'unsafe-inline'` is ignored whenever the effective directive contains a
    /// nonce source, a hash source, or `'strict-dynamic'`.
    pub fn check_inline_script(
        &self,
        page_url: &Url,
        inline_bytes: &[u8],
        nonce: Option<&str>,
        is_attr: bool,
    ) -> CspDecision {
        let (chain, effective_directive): (&[Directive], Directive) = if is_attr {
            (
                &[
                    Directive::ScriptSrcAttr,
                    Directive::ScriptSrc,
                    Directive::DefaultSrc,
                ],
                Directive::ScriptSrcAttr,
            )
        } else {
            (
                &[
                    Directive::ScriptSrcElem,
                    Directive::ScriptSrc,
                    Directive::DefaultSrc,
                ],
                Directive::ScriptSrcElem,
            )
        };

        self.check_inline_inner(
            chain,
            effective_directive,
            page_url,
            inline_bytes,
            nonce,
            is_attr,
            true,
        )
    }

    /// Checks an inline `<style>` element (`is_attr = false`) or inline `style`
    /// attribute (`is_attr = true`) per CSP3 §6.6.1.2 & §6.7.2.7.
    ///
    /// `'unsafe-inline'` is ignored whenever the effective directive contains a
    /// nonce source or a hash source.
    pub fn check_inline_style(
        &self,
        page_url: &Url,
        inline_bytes: &[u8],
        nonce: Option<&str>,
        is_attr: bool,
    ) -> CspDecision {
        let (chain, effective_directive): (&[Directive], Directive) = if is_attr {
            (
                &[
                    Directive::StyleSrcAttr,
                    Directive::StyleSrc,
                    Directive::DefaultSrc,
                ],
                Directive::StyleSrcAttr,
            )
        } else {
            (
                &[
                    Directive::StyleSrcElem,
                    Directive::StyleSrc,
                    Directive::DefaultSrc,
                ],
                Directive::StyleSrcElem,
            )
        };

        self.check_inline_inner(
            chain,
            effective_directive,
            page_url,
            inline_bytes,
            nonce,
            is_attr,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn check_inline_inner(
        &self,
        chain: &[Directive],
        effective_directive: Directive,
        page_url: &Url,
        inline_bytes: &[u8],
        nonce: Option<&str>,
        is_attr: bool,
        is_script: bool,
    ) -> CspDecision {
        let mut allowed = true;
        let mut violations = Vec::new();

        for (policy_index, policy) in self.policies.iter().enumerate() {
            let Some((violated_directive, sources)) = policy.resolve_fallback(chain) else {
                continue;
            };

            let mut matched = false;

            // 1. Nonce (elements only; inline attributes cannot carry nonces).
            if !is_attr && let Some(n) = nonce && sources.contains_nonce(n) {
                matched = true;
            }

            // 2. Hash (elements directly; attributes require `'unsafe-hashes'`).
            if !matched && (!is_attr || sources.has_unsafe_hashes()) && sources.matches_inline_bytes(inline_bytes) {
                matched = true;
            }

            // 3. `'unsafe-inline'` — ignored if any nonce, hash, or (for
            //    scripts) `'strict-dynamic'` is present in this directive.
            if !matched && sources.has_unsafe_inline() {
                let disabled = sources.has_any_nonce()
                    || sources.has_any_hash()
                    || (is_script && sources.has_strict_dynamic());
                if !disabled {
                    matched = true;
                }
            }

            if !matched {
                if policy.disposition == CspDisposition::Enforce {
                    allowed = false;
                }
                violations.push(CspViolation {
                    disposition: policy.disposition,
                    violated_directive,
                    effective_directive,
                    blocked_uri: "inline".to_owned(),
                    document_uri: page_url.href_without_fragment().to_owned(),
                    policy_index,
                });
            }
        }

        CspDecision {
            allowed,
            violations,
        }
    }

    /// Checks whether string-to-code evaluation (`eval()`, `new Function()`,
    /// string `setTimeout()`) is allowed per CSP3 §6.6.1.1 (`script-src -> default-src`).
    pub fn check_eval(&self, page_url: &Url) -> CspDecision {
        self.check_eval_inner(page_url, false)
    }

    /// Checks whether WebAssembly compilation (`WebAssembly.compile` /
    /// `instantiate`) is allowed (`'unsafe-eval'` or `'wasm-unsafe-eval'`).
    pub fn check_wasm_eval(&self, page_url: &Url) -> CspDecision {
        self.check_eval_inner(page_url, true)
    }

    fn check_eval_inner(&self, page_url: &Url, allow_wasm_keyword: bool) -> CspDecision {
        let chain = &[Directive::ScriptSrc, Directive::DefaultSrc];
        let mut allowed = true;
        let mut violations = Vec::new();

        for (policy_index, policy) in self.policies.iter().enumerate() {
            let Some((violated_directive, sources)) = policy.resolve_fallback(chain) else {
                continue;
            };

            let matched = sources.has_unsafe_eval()
                || (allow_wasm_keyword && sources.has_wasm_unsafe_eval());

            if !matched {
                if policy.disposition == CspDisposition::Enforce {
                    allowed = false;
                }
                violations.push(CspViolation {
                    disposition: policy.disposition,
                    violated_directive,
                    effective_directive: Directive::ScriptSrc,
                    blocked_uri: "eval".to_owned(),
                    document_uri: page_url.href_without_fragment().to_owned(),
                    policy_index,
                });
            }
        }

        CspDecision {
            allowed,
            violations,
        }
    }

    /// Checks a navigation or document directive (`base-uri`, `form-action`, or
    /// `frame-ancestors`). These directives never fall back to `default-src`.
    pub fn check_navigation(
        &self,
        directive: NavigationDirective,
        target_url: &Url,
        page_url: &Url,
    ) -> CspDecision {
        let dir = directive.to_directive();
        let mut allowed = true;
        let mut violations = Vec::new();

        for (policy_index, policy) in self.policies.iter().enumerate() {
            let Some(sources) = policy.directive(dir) else {
                continue;
            };

            if !sources.matches_url(target_url, page_url) {
                if policy.disposition == CspDisposition::Enforce {
                    allowed = false;
                }
                violations.push(CspViolation {
                    disposition: policy.disposition,
                    violated_directive: dir,
                    effective_directive: dir,
                    blocked_uri: target_url.href_without_fragment().to_owned(),
                    document_uri: page_url.href_without_fragment().to_owned(),
                    policy_index,
                });
            }
        }

        CspDecision {
            allowed,
            violations,
        }
    }
}

// =========================================================================
// Parsing (CSP3 §2.2.1 – §2.2.2)
// =========================================================================

fn parse_single_policy(
    raw: &str,
    disposition: CspDisposition,
    source: CspSource,
) -> Option<Policy> {
    let mut seen_directives: Vec<Directive> = Vec::new();
    let mut source_directives: Vec<(Directive, SourceList)> = Vec::new();
    let mut sandbox: Option<SandboxFlags> = None;
    let mut upgrade_insecure_requests = false;
    let mut block_all_mixed_content = false;
    let mut report_uris: Vec<String> = Vec::new();
    let mut report_to: Option<String> = None;

    for token in raw.split(';') {
        if seen_directives.len() >= MAX_DIRECTIVES_PER_POLICY {
            break;
        }
        let trimmed = trim_ascii_whitespace(token);
        if trimmed.is_empty() {
            continue;
        }

        let (name, value) = split_first_ascii_whitespace(trimmed);
        let Some(directive) = Directive::from_name(name) else {
            continue;
        };

        // Ignore forbidden directives inside `<meta>` policies per CSP3 §2.2.1.
        if source == CspSource::MetaElement && directive.is_forbidden_in_meta() {
            continue;
        }

        // Duplicate-directive first-wins rule per CSP3 §2.2.1.
        if seen_directives.contains(&directive) {
            continue;
        }
        seen_directives.push(directive);

        match directive {
            Directive::Sandbox => {
                let mut flags = SandboxFlags::NONE;
                for tok in value.split_ascii_whitespace().take(MAX_SOURCES_PER_DIRECTIVE) {
                    if let Some(flag) = SandboxFlags::from_token(tok) {
                        flags.insert(flag);
                    }
                }
                sandbox = Some(flags);
            }
            Directive::UpgradeInsecureRequests => {
                upgrade_insecure_requests = true;
            }
            Directive::BlockAllMixedContent => {
                block_all_mixed_content = true;
            }
            Directive::ReportUri => {
                for tok in value
                    .split_ascii_whitespace()
                    .take(MAX_REPORT_URIS_PER_POLICY)
                {
                    if tok.len() <= MAX_PATH_LEN {
                        report_uris.push(tok.to_owned());
                    }
                }
            }
            Directive::ReportTo => {
                if let Some(tok) = value.split_ascii_whitespace().next()
                    && tok.len() <= MAX_HOST_LEN
                {
                    report_to = Some(tok.to_owned());
                }
            }
            _ => {
                let list = parse_source_list(value, directive == Directive::FrameAncestors);
                source_directives.push((directive, list));
            }
        }
    }

    let policy = Policy {
        disposition,
        source,
        source_directives,
        sandbox,
        upgrade_insecure_requests,
        block_all_mixed_content,
        report_uris,
        report_to,
    };

    if policy.is_empty() {
        None
    } else {
        Some(policy)
    }
}

fn parse_source_list(value: &str, frame_ancestors_only: bool) -> SourceList {
    let mut expressions = Vec::new();
    for token in value.split_ascii_whitespace().take(MAX_SOURCES_PER_DIRECTIVE) {
        if let Some(expr) = parse_source_expression(token) {
            if frame_ancestors_only
                && !matches!(
                    expr,
                    SourceExpression::None
                        | SourceExpression::SelfKeyword
                        | SourceExpression::Wildcard
                        | SourceExpression::Scheme(_)
                        | SourceExpression::Host(_)
                )
            {
                continue;
            }
            expressions.push(expr);
        }
    }
    SourceList { expressions }
}

fn parse_source_expression(token: &str) -> Option<SourceExpression> {
    if token.is_empty() {
        return None;
    }

    if token == "*" {
        return Some(SourceExpression::Wildcard);
    }

    // Quoted keywords, nonces, and hashes.
    if token.starts_with('\'') {
        return parse_quoted_expression(token);
    }

    // Scheme source `<scheme>:` (no `://`).
    if !token.contains("://")
        && let Some(scheme) = token.strip_suffix(':')
    {
        if is_valid_scheme(scheme) {
            return Some(SourceExpression::Scheme(scheme.to_ascii_lowercase()));
        }
        return None;
    }

    // Host source `[scheme://]host[:port][/path]`.
    parse_host_source(token).map(SourceExpression::Host)
}

fn parse_quoted_expression(token: &str) -> Option<SourceExpression> {
    let inner = token.strip_prefix('\'')?.strip_suffix('\'')?;
    if inner.is_empty() {
        return None;
    }

    if inner.eq_ignore_ascii_case("none") {
        return Some(SourceExpression::None);
    }
    if inner.eq_ignore_ascii_case("self") {
        return Some(SourceExpression::SelfKeyword);
    }
    if inner.eq_ignore_ascii_case("unsafe-inline") {
        return Some(SourceExpression::UnsafeInline);
    }
    if inner.eq_ignore_ascii_case("unsafe-eval") {
        return Some(SourceExpression::UnsafeEval);
    }
    if inner.eq_ignore_ascii_case("wasm-unsafe-eval") {
        return Some(SourceExpression::WasmUnsafeEval);
    }
    if inner.eq_ignore_ascii_case("unsafe-hashes") {
        return Some(SourceExpression::UnsafeHashes);
    }
    if inner.eq_ignore_ascii_case("strict-dynamic") {
        return Some(SourceExpression::StrictDynamic);
    }
    if inner.eq_ignore_ascii_case("report-sample") {
        return Some(SourceExpression::ReportSample);
    }

    let (prefix, val) = inner.split_once('-')?;
    if val.is_empty() {
        return None;
    }

    if prefix.eq_ignore_ascii_case("nonce") {
        if val.len() <= MAX_NONCE_LEN && !val.contains('\'') {
            return Some(SourceExpression::Nonce(val.to_owned()));
        }
        return None;
    }

    if let Some(alg) = HashAlgorithm::from_name(prefix) {
        return Digest::from_base64(alg, val).map(SourceExpression::Hash);
    }

    None
}

fn parse_host_source(token: &str) -> Option<HostSource> {
    let (scheme, rest) = if let Some((s, after)) = token.split_once("://") {
        if !is_valid_scheme(s) {
            return None;
        }
        (Some(s.to_ascii_lowercase()), after)
    } else {
        (None, token)
    };

    if rest.is_empty() {
        return None;
    }

    let (authority, path) = if let Some(slash) = rest.find('/') {
        let auth = &rest[..slash];
        let raw_path = &rest[slash..];
        let clean_path = raw_path
            .find(['?', '#'])
            .map_or(raw_path, |idx| &raw_path[..idx]);
        if clean_path.len() > MAX_PATH_LEN {
            return None;
        }
        (auth, Some(clean_path.to_owned()))
    } else {
        (rest, None)
    };

    if authority.is_empty() || authority.len() > MAX_HOST_LEN {
        return None;
    }

    // Reject userinfo, query, fragment, backslash, quotes, or whitespace in authority.
    if authority
        .bytes()
        .any(|b| matches!(b, b'@' | b'?' | b'#' | b'\\' | b'\'' | b'"' | b' ' | b'\t' | b'\r' | b'\n' | b'\x0c'))
    {
        return None;
    }

    let (host, port) = if authority.starts_with('[') {
        let close = authority.find(']')?;
        let ipv6_lit = &authority[..=close];
        let port_rest = &authority[close + 1..];
        let normalized = normalize_host_via_url(ipv6_lit)?;
        let port = parse_port_spec(port_rest)?;
        (HostSpec::Exact(normalized), port)
    } else {
        let (host_str, port_rest) = match authority.find(':') {
            Some(colon) => (&authority[..colon], &authority[colon..]),
            None => (authority, ""),
        };
        if host_str.is_empty() {
            return None;
        }
        let port = parse_port_spec(port_rest)?;
        let host = parse_host_spec(host_str)?;
        (host, port)
    };

    Some(HostSource {
        scheme,
        host,
        port,
        path,
    })
}

fn parse_port_spec(port_rest: &str) -> Option<PortSpec> {
    if port_rest.is_empty() {
        return Some(PortSpec::Default);
    }
    let digits = port_rest.strip_prefix(':')?;
    if digits == "*" {
        return Some(PortSpec::Any);
    }
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u16>().ok().map(PortSpec::Exact)
}

fn parse_host_spec(host_str: &str) -> Option<HostSpec> {
    if host_str == "*" {
        return Some(HostSpec::Any);
    }
    if let Some(sub) = host_str.strip_prefix("*.") {
        if sub.is_empty() || sub.starts_with('.') || sub.contains('*') {
            return None;
        }
        let normalized = normalize_host_via_url(sub)?;
        return Some(HostSpec::WildcardSubdomain(normalized));
    }
    if host_str.contains('*') {
        return None;
    }
    let normalized = normalize_host_via_url(host_str)?;
    Some(HostSpec::Exact(normalized))
}

fn normalize_host_via_url(raw_host: &str) -> Option<String> {
    if raw_host.is_empty() || raw_host.len() > MAX_HOST_LEN {
        return None;
    }
    if raw_host.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    let mut probe = String::new();
    probe.try_reserve_exact(8 + raw_host.len()).ok()?;
    probe.push_str("http://");
    probe.push_str(raw_host);
    probe.push('/');
    let parsed = Url::parse(&probe, None).ok()?;
    if !parsed.has_host() || parsed.hostname().is_empty() {
        return None;
    }
    Some(parsed.hostname().to_owned())
}

fn is_valid_scheme(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    s.len() <= 64
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

// =========================================================================
// Source-Expression Matching (CSP3 §6.7.2)
// =========================================================================

fn match_url_to_expression(target_url: &Url, page_url: &Url, expr: &SourceExpression) -> bool {
    match expr {
        SourceExpression::None
        | SourceExpression::UnsafeInline
        | SourceExpression::UnsafeEval
        | SourceExpression::WasmUnsafeEval
        | SourceExpression::UnsafeHashes
        | SourceExpression::StrictDynamic
        | SourceExpression::ReportSample
        | SourceExpression::Nonce(_)
        | SourceExpression::Hash(_) => false,
        SourceExpression::Wildcard => match_wildcard(target_url, page_url),
        SourceExpression::SelfKeyword => match_self(target_url, page_url),
        SourceExpression::Scheme(scheme) => match_scheme(target_url.scheme(), scheme),
        SourceExpression::Host(host_source) => match_host_source(target_url, page_url, host_source),
    }
}

/// CSP3 §6.7.2.3 step 2: `*` matches network schemes (`http`, `https`, `ws`,
/// `wss`, `ftp`) or `page_url`'s scheme, and NEVER matches `data:`, `blob:`,
/// `filesystem:`, `about:`, or `javascript:`.
fn match_wildcard(target_url: &Url, page_url: &Url) -> bool {
    let scheme = target_url.scheme();
    if matches!(scheme, "data" | "blob" | "filesystem" | "about" | "javascript") {
        return false;
    }
    matches!(scheme, "http" | "https" | "ws" | "wss" | "ftp") || scheme == page_url.scheme()
}

/// CSP3 §6.7.2.4: Scheme matching with secure upgrade (`http` -> `https`, `ws` -> `wss`).
fn match_scheme(url_scheme: &str, expr_scheme: &str) -> bool {
    url_scheme == expr_scheme
        || (expr_scheme == "http" && url_scheme == "https")
        || (expr_scheme == "ws" && url_scheme == "wss")
}

/// CSP3 §6.7.2.3 step 4: `'self'` matching against `page_url`'s origin,
/// allowing secure upgrades (`http` -> `https`/`ws`/`wss`, `https` -> `wss`,
/// `ws` -> `wss`) with matching host and compatible default/explicit port.
fn match_self(target_url: &Url, page_url: &Url) -> bool {
    let page_scheme = page_url.scheme();
    if !matches!(page_scheme, "http" | "https" | "ws" | "wss" | "ftp")
        || !page_url.has_host()
        || page_url.hostname().is_empty()
    {
        return false;
    }
    if !target_url.has_host() || target_url.hostname() != page_url.hostname() {
        return false;
    }

    let url_scheme = target_url.scheme();
    let scheme_ok = match page_scheme {
        "http" => matches!(url_scheme, "http" | "https" | "ws" | "wss"),
        "https" => matches!(url_scheme, "https" | "wss"),
        "ws" => matches!(url_scheme, "ws" | "wss"),
        "wss" => url_scheme == "wss",
        _ => url_scheme == page_scheme,
    };
    if !scheme_ok {
        return false;
    }

    if target_url.port_or_default() == page_url.port_or_default() {
        return true;
    }

    // Both using their respective scheme's default port (e.g., http:80 -> https:443).
    target_url.port_number().is_none() && page_url.port_number().is_none()
}

/// CSP3 §6.7.2.3 step 5 & §6.7.2.5–§6.7.2.6: Host source matching.
fn match_host_source(target_url: &Url, page_url: &Url, src: &HostSource) -> bool {
    if !target_url.has_host() || target_url.hostname().is_empty() {
        return false;
    }

    // 1. Scheme match.
    let expected_scheme = src.scheme.as_deref().unwrap_or_else(|| page_url.scheme());
    if !match_scheme(target_url.scheme(), expected_scheme) {
        return false;
    }

    // 2. Host match.
    let target_host = target_url.hostname();
    let host_ok = match &src.host {
        HostSpec::Any => true,
        HostSpec::Exact(h) => target_host == h,
        HostSpec::WildcardSubdomain(domain) => {
            target_host.len() > domain.len() + 1
                && target_host.ends_with(domain.as_str())
                && target_host
                    .as_bytes()
                    .get(target_host.len() - domain.len() - 1)
                    == Some(&b'.')
        }
    };
    if !host_ok {
        return false;
    }

    // 3. Port match.
    let port_ok = match src.port {
        PortSpec::Any => true,
        PortSpec::Default => target_url.port_number().is_none(),
        PortSpec::Exact(p) => {
            target_url.port_or_default() == Some(p)
                || (p == 80
                    && matches!(expected_scheme, "http" | "ws")
                    && matches!(target_url.scheme(), "https" | "wss")
                    && target_url.port_number().is_none())
        }
    };
    if !port_ok {
        return false;
    }

    // 4. Path match.
    if let Some(expr_path) = src.path.as_deref() {
        return match_path(target_url.pathname(), expr_path);
    }

    true
}

/// CSP3 §6.7.2.6: Zero-allocation segment-by-segment percent-decoded path matching.
///
/// - An expression path ending with `/` matches any URL path under that
///   directory (e.g. `/a/` matches `/a/` and `/a/b`, NOT `/a` or `/ab`).
/// - An expression path NOT ending with `/` requires an exact segment match
///   (ignoring query and fragment, which are already excluded from `pathname`).
fn match_path(url_path: &str, expr_path: &str) -> bool {
    if expr_path.is_empty() {
        return true;
    }
    if !url_path.starts_with('/') || !expr_path.starts_with('/') {
        return false;
    }

    let mut url_iter = url_path[1..].split('/');

    if let Some(dir_prefix) = expr_path.strip_suffix('/') {
        if dir_prefix.is_empty() {
            // Expression path was `"/"`: matches every `/`-rooted path.
            return true;
        }
        for expr_seg in dir_prefix[1..].split('/') {
            let Some(url_seg) = url_iter.next() else {
                return false;
            };
            if !segments_equal_percent_decoded(expr_seg, url_seg) {
                return false;
            }
        }
        // URL must have at least one more segment after the directory prefix
        // (e.g. `/a/` -> `["a", ""]` has next `Some("")`, while `/a` -> `["a"]` has `None`).
        url_iter.next().is_some()
    } else {
        let mut expr_iter = expr_path[1..].split('/');
        loop {
            match (expr_iter.next(), url_iter.next()) {
                (Some(e), Some(u)) => {
                    if !segments_equal_percent_decoded(e, u) {
                        return false;
                    }
                }
                (None, None) => return true,
                _ => return false,
            }
        }
    }
}

fn segments_equal_percent_decoded(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if !ab.contains(&b'%') && !bb.contains(&b'%') {
        return ab == bb;
    }
    PercentDecodedIter::new(ab).eq(PercentDecodedIter::new(bb))
}

struct PercentDecodedIter<'a> {
    bytes: &'a [u8],
    idx: usize,
}

impl<'a> PercentDecodedIter<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, idx: 0 }
    }
}

impl Iterator for PercentDecodedIter<'_> {
    type Item = u8;

    fn next(&mut self) -> Option<u8> {
        let &b = self.bytes.get(self.idx)?;
        if b == b'%'
            && let (Some(&hi), Some(&lo)) =
                (self.bytes.get(self.idx + 1), self.bytes.get(self.idx + 2))
            && let (Some(hi), Some(lo)) = (hex_nibble(hi), hex_nibble(lo))
        {
            self.idx += 3;
            return Some((hi << 4) | lo);
        }
        self.idx += 1;
        Some(b)
    }
}

#[inline]
const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

const ASCII_WHITESPACE: [char; 5] = ['\t', '\n', '\x0c', '\r', ' '];

fn trim_ascii_whitespace(s: &str) -> &str {
    s.trim_matches(ASCII_WHITESPACE)
}

fn split_first_ascii_whitespace(s: &str) -> (&str, &str) {
    match s.find(ASCII_WHITESPACE) {
        Some(idx) => (&s[..idx], trim_ascii_whitespace(&s[idx..])),
        None => (s, ""),
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
