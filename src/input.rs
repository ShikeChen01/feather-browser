//! Turns what was typed into the address bar into a URL to load.

/// Returns the URL to navigate to, or `None` for empty input.
pub fn resolve(input: &str, search_url: &str) -> Option<String> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    if has_web_scheme(text) {
        return Some(text.to_string());
    }
    if looks_like_host(text) {
        let scheme = if is_local(text) { "http" } else { "https" };
        return Some(format!("{scheme}://{text}"));
    }
    Some(search_url.replace("{}", &encode_query(text)))
}

/// Schemes that are passed through untouched. `javascript:` is deliberately
/// absent: pasted script must never run against the current page.
fn has_web_scheme(text: &str) -> bool {
    const SCHEMES: [&str; 7] = [
        "http://",
        "https://",
        "file://",
        "about:",
        "data:",
        "view-source:",
        "edge://",
    ];
    let lower = text.to_ascii_lowercase();
    SCHEMES.iter().any(|scheme| lower.starts_with(scheme))
}

fn host_part(text: &str) -> &str {
    let end = text.find(['/', '?', '#']).unwrap_or(text.len());
    &text[..end]
}

fn is_local(text: &str) -> bool {
    let host = host_part(text);
    let name = host.rsplit_once(':').map_or(host, |(name, port)| {
        if port.chars().all(|c| c.is_ascii_digit()) {
            name
        } else {
            host
        }
    });
    name.eq_ignore_ascii_case("localhost")
        || name.parse::<std::net::Ipv4Addr>().is_ok()
        || name.starts_with('[')
}

fn looks_like_host(text: &str) -> bool {
    if text.contains(char::is_whitespace) {
        return false;
    }
    let host = host_part(text);
    if host.is_empty() {
        return false;
    }
    if is_local(text) {
        return true;
    }
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    if let Some(port) = port
        && (port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()))
    {
        return false;
    }
    // A domain: labels of letters/digits/hyphens, and a final label that
    // is not all digits ("3.14" is a search, "example.com" is a site).
    let labels: Vec<&str> = name.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let label_ok =
        |label: &&str| !label.is_empty() && label.chars().all(|c| c.is_alphanumeric() || c == '-');
    let last = labels[labels.len() - 1];
    labels.iter().all(label_ok) && last.len() >= 2 && last.chars().any(|c| c.is_alphabetic())
}

fn encode_query(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::resolve;

    const SEARCH: &str = "https://s.test/?q={}";

    fn go(input: &str) -> String {
        resolve(input, SEARCH).unwrap()
    }

    #[test]
    fn urls_pass_through() {
        assert_eq!(go(" https://example.com/a b "), "https://example.com/a b");
        assert_eq!(go("about:blank"), "about:blank");
        assert_eq!(go("FILE:///C:/x.html"), "FILE:///C:/x.html");
    }

    #[test]
    fn hosts_get_a_scheme() {
        assert_eq!(go("example.com"), "https://example.com");
        assert_eq!(
            go("sub.example.co.uk/path?q=1"),
            "https://sub.example.co.uk/path?q=1"
        );
        assert_eq!(go("example.com:8080/x"), "https://example.com:8080/x");
        assert_eq!(go("localhost:3000"), "http://localhost:3000");
        assert_eq!(go("localhost"), "http://localhost");
        assert_eq!(go("192.168.1.1/admin"), "http://192.168.1.1/admin");
    }

    #[test]
    fn everything_else_is_a_search() {
        assert_eq!(
            go("rust borrow checker"),
            "https://s.test/?q=rust+borrow+checker"
        );
        assert_eq!(go("3.14"), "https://s.test/?q=3.14");
        assert_eq!(go("what is c++?"), "https://s.test/?q=what+is+c%2B%2B%3F");
        assert_eq!(
            go("javascript:alert(1)"),
            "https://s.test/?q=javascript%3Aalert%281%29"
        );
        assert_eq!(go("hello"), "https://s.test/?q=hello");
        assert_eq!(go("a..b"), "https://s.test/?q=a..b");
        assert_eq!(go("caf\u{e9}"), "https://s.test/?q=caf%C3%A9");
    }

    #[test]
    fn empty_input_does_nothing() {
        assert_eq!(resolve("   ", SEARCH), None);
    }
}
