//! The Fetch standard's HTTP-redirect fetch, end to end: `Fetcher` follows
//! redirects itself against local HTTP servers, and every hop gets its own
//! cookies, CORS check, referrer and mixed-content decision.
//!
//! Two servers stand for two sites: `a` is reached as `127.0.0.1`, `b` as
//! `localhost` (another host, so another origin and another site).
//! `localhost` listens on `[::1]` and `127.0.0.1` alike, so connecting never
//! waits for a refused address.
//!
//! Paths the servers answer:
//! - `/r/<status>/<flags>?<target>`: that status with `Location: <target>`.
//!   Flags, comma-separated: `acao` (`Access-Control-Allow-Origin` echoing
//!   the request's `Origin`), `cookie` (`Set-Cookie: hop<status>=1; Path=/`),
//!   `noref` (`Referrer-Policy: no-referrer`), `none`.
//! - `/chain/<n>`: 302 to `/chain/<n-1>`, and 200 at 0.
//! - `/echo/<flags>`: 200 with the request's method, interesting headers and
//!   body, one `name: value` line each; flag `acao` as above.
//! - `/set/<cookie>`: 200 with `Set-Cookie: <cookie>`.
//! - `/loop`: 302 to itself.
//! - `/nolocation`: 302 without `Location`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use feather_fetch::{
    CorsError, CredentialsMode, FetchError, FetchRequest, Fetcher, MAX_REDIRECTS, MixedContentKind,
    Origin, RedirectError, RedirectMode, ReferrerPolicy, RequestMode,
};

/// Answers connections on `listener` until the test process ends.
fn serve_listener(listener: TcpListener) {
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || answer(stream));
        }
    });
}

/// Serves on `address`; returns the port.
fn serve_on(address: &str) -> u16 {
    let listener = TcpListener::bind(address).unwrap();
    let port = listener.local_addr().unwrap().port();
    serve_listener(listener);
    port
}

/// Two servers for two sites: `http://127.0.0.1:<port>`, and
/// `http://localhost:<port>` listening on both loopback addresses (so the
/// name connects at once whichever address Windows tries first).
fn two_sites() -> (String, String) {
    let a = format!("http://127.0.0.1:{}", serve_on("127.0.0.1:0"));
    let b_port = loop {
        let port = serve_on("[::1]:0");
        if let Ok(v4) = TcpListener::bind(("127.0.0.1", port)) {
            serve_listener(v4);
            break port;
        }
    };
    (a, format!("http://localhost:{b_port}"))
}

struct Received {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Received {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Received> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return None,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
    };
    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("GET").to_owned();
    let path = first.next().unwrap_or("/").to_owned();
    let mut headers = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let (k, v) = (k.trim().to_owned(), v.trim().to_owned());
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.parse().unwrap_or(0);
            }
            headers.push((k, v));
        }
    }
    let mut body = raw[header_end..].to_vec();
    while body.len() < content_length {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return None,
            Ok(n) => body.extend_from_slice(&buf[..n]),
        }
    }
    body.truncate(content_length);
    Some(Received {
        method,
        path,
        headers,
        body,
    })
}

fn answer(mut stream: TcpStream) {
    let Some(req) = read_request(&mut stream) else {
        return;
    };
    let mut status = "200 OK".to_owned();
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut body = Vec::new();
    let allow_origin = |headers: &mut Vec<(String, String)>| {
        let origin = req.header("origin").unwrap_or("*").to_owned();
        headers.push(("Access-Control-Allow-Origin".into(), origin));
        headers.push(("Access-Control-Allow-Credentials".into(), "true".into()));
    };

    if let Some(rest) = req.path.strip_prefix("/r/") {
        let (route, target) = rest.split_once('?').unwrap_or((rest, "/"));
        let (code, flags) = route.split_once('/').unwrap_or((route, ""));
        status = format!("{code} Redirect");
        headers.push(("Location".into(), target.to_owned()));
        for flag in flags.split(',') {
            match flag {
                "acao" => allow_origin(&mut headers),
                "cookie" => headers.push(("Set-Cookie".into(), format!("hop{code}=1; Path=/"))),
                "noref" => headers.push(("Referrer-Policy".into(), "no-referrer".into())),
                _ => {}
            }
        }
        body.extend_from_slice(b"redirecting");
    } else if let Some(n) = req.path.strip_prefix("/chain/") {
        let n: usize = n.parse().unwrap_or(0);
        if n > 0 {
            status = "302 Found".into();
            headers.push(("Location".into(), format!("/chain/{}", n - 1)));
        } else {
            body.extend_from_slice(b"end of chain");
        }
    } else if let Some(flags) = req.path.strip_prefix("/echo") {
        if flags.contains("acao") {
            allow_origin(&mut headers);
        }
        let mut text = format!("method: {}\n", req.method);
        for name in [
            "cookie",
            "authorization",
            "content-type",
            "origin",
            "referer",
            "x-custom",
        ] {
            if let Some(value) = req.header(name) {
                text.push_str(&format!("{name}: {value}\n"));
            }
        }
        text.push_str(&format!("body: {}\n", String::from_utf8_lossy(&req.body)));
        body = text.into_bytes();
    } else if let Some(cookie) = req.path.strip_prefix("/set/") {
        headers.push(("Set-Cookie".into(), cookie.to_owned()));
        body.extend_from_slice(b"set");
    } else if req.path == "/loop" {
        status = "302 Found".into();
        headers.push(("Location".into(), "/loop".into()));
    } else if req.path == "/nolocation" {
        status = "302 Found".into();
        body.extend_from_slice(b"no location");
    } else {
        status = "404 Not Found".into();
    }

    let mut out = format!("HTTP/1.1 {status}\r\n");
    for (k, v) in &headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    let mut bytes = out.into_bytes();
    if req.method != "HEAD" {
        bytes.extend_from_slice(&body);
    }
    let _ = stream.write_all(&bytes);
}

/// The value of `name: value` in an `/echo` body.
fn field(body: &str, name: &str) -> Option<String> {
    body.lines()
        .find_map(|line| line.strip_prefix(&format!("{name}: ")).map(str::to_owned))
}

const T0: u64 = 1_700_000_000;

fn fetcher() -> Fetcher {
    Fetcher::new("FeatherFetchRedirects/1.0").unwrap()
}

#[test]
fn every_redirect_status_is_followed_with_the_right_method() {
    let (a, _) = two_sites();
    let mut fetcher = fetcher();
    for code in [301, 302, 303, 307, 308] {
        let start = format!("{a}/r/{code}/none?/echo");
        let got = fetcher.fetch_at(&FetchRequest::get(&start), T0).unwrap();
        assert_eq!(got.status, 200, "{code}");
        assert_eq!(got.url, format!("{a}/echo"));
        assert_eq!(got.url_list, vec![start.clone(), format!("{a}/echo")]);
        assert!(got.redirected());
        assert_eq!(field(&got.text_lossy(), "method").as_deref(), Some("GET"));

        // POST: 301, 302 and 303 become GET without body or body headers;
        // 307 and 308 repeat the POST with its body.
        let post = FetchRequest::post(&start)
            .header("Content-Type", "text/plain")
            .header("X-Custom", "kept")
            .body(b"payload".to_vec());
        let got = fetcher.fetch_at(&post, T0).unwrap().text_lossy();
        let keeps_post = matches!(code, 307 | 308);
        let expect_method = if keeps_post { "POST" } else { "GET" };
        assert_eq!(
            field(&got, "method").as_deref(),
            Some(expect_method),
            "{code}"
        );
        assert_eq!(
            field(&got, "body").as_deref(),
            Some(if keeps_post { "payload" } else { "" }),
            "{code}"
        );
        assert_eq!(
            field(&got, "content-type").is_some(),
            keeps_post,
            "{code}: {got}"
        );
        assert_eq!(field(&got, "x-custom").as_deref(), Some("kept"), "{code}");

        // PUT: only 303 turns it into a GET.
        let put = FetchRequest::put(&start).body(b"put-body".to_vec());
        let got = fetcher.fetch_at(&put, T0).unwrap().text_lossy();
        let expect_method = if code == 303 { "GET" } else { "PUT" };
        assert_eq!(
            field(&got, "method").as_deref(),
            Some(expect_method),
            "{code}"
        );

        // HEAD stays HEAD, even on 303.
        let head = fetcher.fetch_at(&FetchRequest::head(&start), T0).unwrap();
        assert_eq!(head.status, 200);
        assert!(head.body.is_empty());
    }

    // A redirect status without Location is an ordinary response.
    let got = fetcher
        .fetch_at(&FetchRequest::get(format!("{a}/nolocation")), T0)
        .unwrap();
    assert_eq!(got.status, 302);
    assert_eq!(got.text_lossy(), "no location");
    assert!(!got.redirected());

    // Fragments carry over to a Location without one; never on the wire.
    let got = fetcher
        .fetch_at(&FetchRequest::get(format!("{a}/r/302/none?/echo#frag")), T0)
        .unwrap();
    assert_eq!(got.url, format!("{a}/echo"));
}

#[test]
fn twenty_redirects_are_followed_and_the_twenty_first_is_an_error() {
    let (a, _) = two_sites();
    let mut fetcher = fetcher();
    let got = fetcher
        .fetch_at(&FetchRequest::get(format!("{a}/chain/{MAX_REDIRECTS}")), T0)
        .unwrap();
    assert_eq!(got.status, 200);
    assert_eq!(got.text_lossy(), "end of chain");
    assert_eq!(got.url_list.len(), MAX_REDIRECTS + 1);
    assert_eq!(got.url_list.last(), Some(&format!("{a}/chain/0")));

    let too_many = fetcher.fetch_at(
        &FetchRequest::get(format!("{a}/chain/{}", MAX_REDIRECTS + 1)),
        T0,
    );
    assert_eq!(too_many, Err(FetchError::Redirect(RedirectError::TooMany)));

    // A redirect loop ends the same way.
    let looped = fetcher.fetch_at(&FetchRequest::get(format!("{a}/loop")), T0);
    assert_eq!(looped, Err(FetchError::Redirect(RedirectError::TooMany)));

    // Redirects elsewhere than http(s) and unparsable Locations are errors.
    assert_eq!(
        fetcher.fetch_at(
            &FetchRequest::get(format!("{a}/r/302/none?file:///C:/x")),
            T0
        ),
        Err(FetchError::Redirect(RedirectError::UnsupportedScheme(
            "file".into()
        )))
    );
    assert!(matches!(
        fetcher.fetch_at(
            &FetchRequest::get(format!("{a}/r/302/none?http://[bad")),
            T0
        ),
        Err(FetchError::Redirect(RedirectError::InvalidLocation(_)))
    ));
}

#[test]
fn cookies_stay_with_their_origin_across_redirects() {
    let (a, b) = two_sites();
    let mut fetcher = fetcher();
    fetcher
        .fetch_at(&FetchRequest::get(format!("{a}/set/a_only=1;Path=/")), T0)
        .unwrap();
    fetcher
        .fetch_at(&FetchRequest::get(format!("{b}/set/b_only=1;Path=/")), T0)
        .unwrap();

    // A redirects to B: B gets its own cookie, never A's.
    let got = fetcher
        .fetch_at(&FetchRequest::get(format!("{a}/r/302/none?{b}/echo")), T0)
        .unwrap()
        .text_lossy();
    assert_eq!(field(&got, "cookie").as_deref(), Some("b_only=1"), "{got}");

    // And back: B to A gets A's.
    let got = fetcher
        .fetch_at(&FetchRequest::get(format!("{b}/r/307/none?{a}/echo")), T0)
        .unwrap()
        .text_lossy();
    assert_eq!(field(&got, "cookie").as_deref(), Some("a_only=1"), "{got}");

    // A caller's own Cookie and Authorization stay with the first origin
    // (the leak feather-net's own redirect following has).
    let explicit = FetchRequest::get(format!("{a}/r/302/none?{b}/echo"))
        .credentials(CredentialsMode::Omit)
        .header("Cookie", "explicit=for-a")
        .header("Authorization", "Bearer for-a");
    let got = fetcher.fetch_at(&explicit, T0).unwrap().text_lossy();
    assert_eq!(field(&got, "cookie"), None, "{got}");
    assert_eq!(field(&got, "authorization"), None, "{got}");

    // Same-origin redirects keep them.
    let same = FetchRequest::get(format!("{a}/r/302/none?/echo"))
        .credentials(CredentialsMode::Omit)
        .header("Cookie", "explicit=for-a")
        .header("Authorization", "Bearer for-a");
    let got = fetcher.fetch_at(&same, T0).unwrap().text_lossy();
    assert_eq!(field(&got, "cookie").as_deref(), Some("explicit=for-a"));
    assert_eq!(
        field(&got, "authorization").as_deref(),
        Some("Bearer for-a")
    );
}

#[test]
fn cookies_set_on_redirect_hops_are_stored_for_that_hop() {
    let (a, b) = two_sites();
    let mut fetcher = fetcher();

    // Same origin: the cookie from the 302 is already sent to the target.
    let got = fetcher
        .fetch_at(&FetchRequest::get(format!("{a}/r/302/cookie?/echo")), T0)
        .unwrap()
        .text_lossy();
    assert_eq!(field(&got, "cookie").as_deref(), Some("hop302=1"), "{got}");

    // Two hops each set one; the second hop is on B, so its cookie is B's.
    let start = format!("{a}/r/301/cookie?{b}/r/303/cookie?{b}/echo");
    let got = fetcher
        .fetch_at(&FetchRequest::get(&start), T0)
        .unwrap()
        .text_lossy();
    assert_eq!(field(&got, "cookie").as_deref(), Some("hop303=1"), "{got}");
    let jar = fetcher.cookies().cookies();
    let host_of = |name: &str| {
        jar.iter()
            .filter(|c| c.name == name)
            .map(|c| c.domain.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(host_of("hop301"), vec!["127.0.0.1".to_owned()]);
    assert_eq!(host_of("hop303"), vec!["localhost".to_owned()]);

    // Credentials: omit stores nothing on any hop.
    let mut clean = Fetcher::new("FeatherFetchRedirects/1.0").unwrap();
    clean
        .fetch_at(
            &FetchRequest::get(format!("{a}/r/302/cookie?/echo"))
                .credentials(CredentialsMode::Omit),
            T0,
        )
        .unwrap();
    assert!(clean.cookies().is_empty());
}

#[test]
fn cors_is_checked_on_every_hop() {
    let (a, b) = two_sites();
    let mut fetcher = fetcher();
    let app = Origin::parse("https://app.example");
    let cors = |url: String| {
        FetchRequest::get(url)
            .origin(app.clone())
            .mode(RequestMode::Cors)
    };

    // The redirect response itself must pass the CORS check.
    let got = fetcher.fetch_at(&cors(format!("{a}/r/302/none?{b}/echo/acao")), T0);
    assert_eq!(got, Err(FetchError::Cors(CorsError::MissingAllowOrigin)));

    // A redirect that passes, to a target that does not.
    let got = fetcher.fetch_at(&cors(format!("{a}/r/302/acao?{b}/echo")), T0);
    assert_eq!(got, Err(FetchError::Cors(CorsError::MissingAllowOrigin)));

    // Both pass. A is cross-origin with app.example and redirects to another
    // origin, so the origin is tainted: B sees `Origin: null`.
    let got = fetcher
        .fetch_at(&cors(format!("{a}/r/302/acao?{b}/echo/acao")), T0)
        .unwrap();
    assert_eq!(got.status, 200);
    assert_eq!(field(&got.text_lossy(), "origin").as_deref(), Some("null"));
    assert!(got.redirected());

    // Without the cross-origin second hop the origin stays as it was.
    let got = fetcher
        .fetch_at(&cors(format!("{a}/r/307/acao?/echo/acao")), T0)
        .unwrap();
    assert_eq!(
        field(&got.text_lossy(), "origin").as_deref(),
        Some("https://app.example")
    );

    // Same-origin mode fails on the hop that leaves the origin.
    let local = Origin::parse(&a);
    let same_origin = FetchRequest::get(format!("{a}/r/302/none?{b}/echo"))
        .origin(local.clone())
        .mode(RequestMode::SameOrigin);
    assert_eq!(
        fetcher.fetch_at(&same_origin, T0),
        Err(FetchError::Cors(CorsError::CrossOriginNotAllowed))
    );

    // A same-origin CORS request that is redirected away becomes a CORS
    // request there: the target must allow it.
    let leaves = FetchRequest::get(format!("{a}/r/302/none?{b}/echo"))
        .origin(local.clone())
        .mode(RequestMode::Cors);
    assert_eq!(
        fetcher.fetch_at(&leaves, T0),
        Err(FetchError::Cors(CorsError::MissingAllowOrigin))
    );
    let allowed = FetchRequest::get(format!("{a}/r/302/none?{b}/echo/acao"))
        .origin(local)
        .mode(RequestMode::Cors);
    let got = fetcher.fetch_at(&allowed, T0).unwrap();
    assert_eq!(
        field(&got.text_lossy(), "origin").as_deref(),
        Some(a.as_str())
    );

    // CORS redirects to URLs with credentials are refused.
    let with_userinfo = b.replace("http://", "http://user:pw@");
    let got = fetcher.fetch_at(
        &cors(format!("{a}/r/302/acao?{with_userinfo}/echo/acao")),
        T0,
    );
    assert_eq!(
        got,
        Err(FetchError::Redirect(RedirectError::CredentialsInUrl))
    );
}

#[test]
fn redirect_modes_manual_and_error() {
    let (a, b) = two_sites();
    let mut fetcher = fetcher();
    let start = format!("{a}/r/302/none?{b}/echo");

    let error = FetchRequest::get(&start).redirect(RedirectMode::Error);
    assert_eq!(
        fetcher.fetch_at(&error, T0),
        Err(FetchError::Redirect(RedirectError::Disallowed))
    );

    // The mode decides before Location is looked at.
    let no_location = format!("{a}/nolocation");
    assert_eq!(
        fetcher.fetch_at(
            &FetchRequest::get(&no_location).redirect(RedirectMode::Error),
            T0
        ),
        Err(FetchError::Redirect(RedirectError::Disallowed))
    );
    let got = fetcher
        .fetch_at(
            &FetchRequest::get(&no_location).redirect(RedirectMode::Manual),
            T0,
        )
        .unwrap();
    assert_eq!(got.status, 302);

    // A navigation gets the 3xx itself, Location included.
    let manual = FetchRequest::get(&start).redirect(RedirectMode::Manual);
    let got = fetcher.fetch_at(&manual, T0).unwrap();
    assert_eq!(got.status, 302);
    assert_eq!(got.header("location"), Some(format!("{b}/echo").as_str()));
    assert!(!got.opaque_redirect);
    assert_eq!(got.url_list, vec![start.clone()]);

    // Anything else gets an opaque-redirect response.
    let local = Origin::parse(&a);
    let manual_cors = FetchRequest::get(&start)
        .origin(local.clone())
        .mode(RequestMode::Cors)
        .redirect(RedirectMode::Manual);
    let got = fetcher.fetch_at(&manual_cors, T0).unwrap();
    assert!(got.opaque_redirect);
    assert_eq!(got.status, 0);
    assert!(got.headers.is_empty() && got.body.is_empty());

    // A cross-origin no-cors request must follow redirects.
    let app = Origin::parse("http://127.0.0.2");
    let no_cors = FetchRequest::get(&start)
        .origin(app)
        .mode(RequestMode::NoCors)
        .redirect(RedirectMode::Manual);
    assert_eq!(
        fetcher.fetch_at(&no_cors, T0),
        Err(FetchError::Redirect(RedirectError::NoCorsNeedsFollow))
    );

    // A no-cors request that follows ends opaque.
    let no_cors_follow = FetchRequest::get(&start)
        .origin(local)
        .mode(RequestMode::NoCors);
    let got = fetcher.fetch_at(&no_cors_follow, T0).unwrap();
    assert!(got.opaque);
    assert!(got.headers.is_empty());
}

#[test]
fn referrer_and_policy_are_recomputed_per_hop() {
    let (a, b) = two_sites();
    let mut fetcher = fetcher();
    let page = format!("{a}/page.html?q=1");

    // Same-origin hop: the full referrer; cross-origin hop: only the origin.
    let req = FetchRequest::get(format!("{a}/r/302/none?/echo")).referrer(&page);
    let got = fetcher.fetch_at(&req, T0).unwrap().text_lossy();
    assert_eq!(field(&got, "referer").as_deref(), Some(page.as_str()));
    let req = FetchRequest::get(format!("{a}/r/302/none?{b}/echo")).referrer(&page);
    let got = fetcher.fetch_at(&req, T0).unwrap().text_lossy();
    assert_eq!(field(&got, "referer"), Some(format!("{a}/")));

    // A caller-supplied Referer goes as given to the first URL, then by policy.
    let req = FetchRequest::get(format!("{a}/r/302/none?{b}/echo")).header("Referer", &page);
    let got = fetcher.fetch_at(&req, T0).unwrap().text_lossy();
    assert_eq!(field(&got, "referer"), Some(format!("{a}/")));

    // A redirect's Referrer-Policy applies to the hops after it.
    let req = FetchRequest::get(format!("{a}/r/302/noref?/echo")).referrer(&page);
    let got = fetcher.fetch_at(&req, T0).unwrap().text_lossy();
    assert_eq!(field(&got, "referer"), None, "{got}");

    // unsafe-url sends the full URL across origins.
    let req = FetchRequest::get(format!("{a}/r/302/none?{b}/echo"))
        .referrer(&page)
        .referrer_policy(ReferrerPolicy::UnsafeUrl);
    let got = fetcher.fetch_at(&req, T0).unwrap().text_lossy();
    assert_eq!(field(&got, "referer").as_deref(), Some(page.as_str()));
}

#[test]
fn mixed_content_and_same_site_are_judged_per_hop() {
    let (a, b) = two_sites();
    let mut fetcher = fetcher();

    // An https page's fetch may reach loopback (potentially trustworthy) but
    // not a plain http host it is redirected to. Blocked before any request.
    let app = Origin::parse("https://app.example");
    let req = FetchRequest::get(format!("{a}/r/302/acao?http://mixed.invalid/x"))
        .origin(app.clone())
        .mode(RequestMode::Cors);
    assert_eq!(
        fetcher.fetch_at(&req, T0),
        Err(FetchError::MixedContent("http://mixed.invalid/x".into()))
    );
    let script = FetchRequest::get(format!("{a}/r/302/none?http://mixed.invalid/x"))
        .origin(app)
        .mode(RequestMode::Navigate)
        .mixed_content(MixedContentKind::Script);
    assert!(matches!(
        fetcher.fetch_at(&script, T0),
        Err(FetchError::MixedContent(_))
    ));

    // SameSite: a Strict cookie on B is not sent once the chain went through
    // another site, even if it started and ends on B.
    fetcher
        .fetch_at(
            &FetchRequest::get(format!("{b}/set/strict=1;Path=/;SameSite=Strict")),
            T0,
        )
        .unwrap();
    let from_b = Origin::parse(&b);
    let direct = FetchRequest::get(format!("{b}/echo"))
        .origin(from_b.clone())
        .credentials(CredentialsMode::Include);
    let got = fetcher.fetch_at(&direct, T0).unwrap().text_lossy();
    assert_eq!(field(&got, "cookie").as_deref(), Some("strict=1"));
    let bounced = FetchRequest::get(format!("{b}/r/302/none?{a}/r/302/none?{b}/echo"))
        .origin(from_b)
        .credentials(CredentialsMode::Include);
    let got = fetcher.fetch_at(&bounced, T0).unwrap().text_lossy();
    assert_eq!(field(&got, "cookie"), None, "{got}");
}
