//! W3C Secure Contexts (potentially trustworthy URLs), Mixed Content Level 2,
//! and Upgrade-Insecure-Requests.

use feather_url::{HostKind, Url};

/// Classification of a subresource fetch for W3C Mixed Content Level 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MixedContentKind {
    /// Upgradeable (passive) image resource (`<img>`, CSS background, etc.).
    Image,
    /// Upgradeable (passive) audio resource.
    Audio,
    /// Upgradeable (passive) video resource.
    Video,
    /// Blockable (active) script resource.
    Script,
    /// Blockable (active) stylesheet resource.
    Style,
    /// Blockable (active) XHR / `fetch()` / WebSocket / EventSource / Beacon.
    Fetch,
    /// Blockable (active) nested browsing context (`<iframe>`, `<object>`, `<embed>`).
    Frame,
    /// Blockable (active) web font resource.
    Font,
    /// Blockable (active) dedicated/shared/service worker.
    Worker,
    /// Blockable (active) web app manifest.
    Manifest,
    /// Blockable (active) form submission target.
    FormAction,
    /// Any other active/blockable resource.
    Other,
}

impl MixedContentKind {
    /// Returns `true` for upgradeable (passive) media resources (`Image`, `Audio`, `Video`).
    pub const fn is_upgradeable(self) -> bool {
        matches!(self, Self::Image | Self::Audio | Self::Video)
    }

    /// Returns `true` for blockable (active) resources.
    pub const fn is_blockable(self) -> bool {
        !self.is_upgradeable()
    }
}

/// Decision returned by [`check_mixed_content`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MixedContentDecision {
    /// The request is not mixed content (or the page is not HTTPS).
    Allow,
    /// Upgradeable passive mixed content (`http:` image/audio/video on an
    /// `https:` page): auto-upgrade to `https:` per Mixed Content Level 2.
    AutoUpgrade,
    /// Blockable active mixed content (or un-upgradeable / blocked by
    /// `block-all-mixed-content`).
    Block,
}

/// Determines whether `url` is a potentially trustworthy URL per W3C Secure
/// Contexts §3.2.
///
/// Returns `true` for:
/// - `about:blank` and `about:srcdoc`
/// - `data:` URLs
/// - `https:` and `wss:` URLs
/// - `file:` URLs
/// - `blob:` and `filesystem:` URLs whose inner URL is potentially trustworthy
/// - Loopback hosts: `localhost`, `*.localhost`, `127.0.0.0/8`, and `[::1]`
pub fn is_potentially_trustworthy(url: &Url) -> bool {
    is_potentially_trustworthy_inner(url, 0)
}

fn is_potentially_trustworthy_inner(url: &Url, depth: u8) -> bool {
    let href = url.href();
    if href == "about:blank" || href == "about:srcdoc" {
        return true;
    }

    match url.scheme() {
        "https" | "wss" | "data" | "file" => true,
        "blob" | "filesystem" => {
            if depth >= 1 {
                return false;
            }
            match Url::parse(url.pathname(), None) {
                Ok(inner) => is_potentially_trustworthy_inner(&inner, depth + 1),
                Err(_) => false,
            }
        }
        _ => is_loopback_host(url),
    }
}

/// Returns `true` if `url` has a loopback host (`localhost`, `*.localhost`,
/// `127.0.0.0/8`, or `[::1]`).
fn is_loopback_host(url: &Url) -> bool {
    match url.host_kind() {
        HostKind::Ipv4 => is_ipv4_loopback(url.hostname()),
        HostKind::Ipv6 => url.hostname() == "[::1]",
        HostKind::Domain => {
            let host = url.hostname();
            let trimmed = host.strip_suffix('.').unwrap_or(host);
            trimmed.eq_ignore_ascii_case("localhost")
                || trimmed
                    .len()
                    .checked_sub(".localhost".len())
                    .is_some_and(|idx| {
                        trimmed
                            .get(idx..)
                            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".localhost"))
                    })
        }
        HostKind::None | HostKind::Empty | HostKind::Opaque => false,
    }
}

fn is_ipv4_loopback(hostname: &str) -> bool {
    // feather-url canonicalizes IPv4 hosts as dotted quads `a.b.c.d`.
    let mut parts = hostname.split('.');
    matches!(parts.next(), Some("127"))
        && parts.next().is_some()
        && parts.next().is_some()
        && parts.next().is_some()
        && parts.next().is_none()
}

/// Upgrades `http:` -> `https:` and `ws:` -> `wss:` when `upgrade_insecure` is
/// `true`, per W3C Upgrade Insecure Requests §4.1.
///
/// Default port 80 is transparently upgraded to default port 443; explicit
/// non-default ports are preserved.
pub fn upgrade_if_needed(url: &Url, upgrade_insecure: bool) -> Url {
    if !upgrade_insecure {
        return url.clone();
    }

    let target_scheme = match url.scheme() {
        "http" => "https",
        "ws" => "wss",
        _ => return url.clone(),
    };

    let mut upgraded = url.clone();
    upgraded.set_protocol(target_scheme);
    upgraded
}

/// Returns `true` if `page_url` is an HTTPS origin subject to mixed-content
/// restrictions.
fn is_https_page(page_url: &Url) -> bool {
    page_url.scheme() == "https" || page_url.origin().starts_with("https://")
}

/// Evaluates W3C Mixed Content Level 2 for a subresource request from
/// `page_url` to `subresource_url`.
///
/// - On non-HTTPS pages, returns [`MixedContentDecision::Allow`].
/// - Potentially trustworthy subresources (`https:`, `wss:`, `data:`,
///   `localhost`, `127.0.0.0/8`, `[::1]`, etc.) return
///   [`MixedContentDecision::Allow`].
/// - Active/blockable mixed content (`Script`, `Style`, `Fetch`, `Frame`,
///   `Font`, `Worker`, `Manifest`, `FormAction`, `Other`) returns
///   [`MixedContentDecision::Block`].
/// - Passive/upgradeable `http:` media (`Image`, `Audio`, `Video`) returns
///   [`MixedContentDecision::AutoUpgrade`]; non-upgradeable passive schemes
///   (e.g. `ftp:`) return [`MixedContentDecision::Block`].
pub fn check_mixed_content(
    page_url: &Url,
    subresource_url: &Url,
    kind: MixedContentKind,
) -> MixedContentDecision {
    check_mixed_content_with_policy(page_url, subresource_url, kind, false)
}

/// Evaluates W3C Mixed Content Level 2 with an optional CSP
/// `block-all-mixed-content` flag.
///
/// When `block_all_mixed_content` is `true`, even passive/upgradeable mixed
/// content is blocked instead of auto-upgraded.
pub fn check_mixed_content_with_policy(
    page_url: &Url,
    subresource_url: &Url,
    kind: MixedContentKind,
    block_all_mixed_content: bool,
) -> MixedContentDecision {
    if !is_https_page(page_url) {
        return MixedContentDecision::Allow;
    }

    if is_potentially_trustworthy(subresource_url) {
        return MixedContentDecision::Allow;
    }

    if kind.is_upgradeable() && !block_all_mixed_content && subresource_url.scheme() == "http" {
        MixedContentDecision::AutoUpgrade
    } else {
        MixedContentDecision::Block
    }
}
