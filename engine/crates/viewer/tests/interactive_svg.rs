//! Tests for SVG rendering (external `image/svg+xml`, `data:image/svg+xml`,
//! sniffed `<svg`, CSS background SVG, and inline `<svg>`), link hit-testing
//! (`find_link_at`), and stateful `BrowserSession` navigation (Back/Forward
//! history, HTTP cache reuse, and cookie persistence across navigations).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

use feather_layout::Images;
use feather_viewer::{BrowserSession, RenderOptions, find_link_at, load, render, title};

fn pixel_at(surface: &feather_gfx::Surface, x: u32, y: u32) -> [u8; 3] {
    let pixels = surface.read_pixels().unwrap();
    let i = ((y * surface.width() + x) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2]]
}

fn near(actual: [u8; 3], expected: [u8; 3], tol: u8) -> bool {
    actual[0].abs_diff(expected[0]) <= tol
        && actual[1].abs_diff(expected[1]) <= tol
        && actual[2].abs_diff(expected[2]) <= tol
}

const RED_BADGE_SVG: &[u8] =
    br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20" viewBox="0 0 20 20">
  <rect x="0" y="0" width="20" height="20" fill="rgb(220, 30, 40)"/>
</svg>"#;

const GREEN_SNIFFED_SVG: &[u8] = br#"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="30" height="30">
  <rect x="0" y="0" width="30" height="30" fill="rgb(20, 180, 60)"/>
</svg>"#;

#[test]
fn external_data_uri_sniffed_and_background_svg_render_crisply_at_scaled_size() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut stream = stream;
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let head_str = String::from_utf8_lossy(&request);
                let path = head_str.split_whitespace().nth(1).unwrap_or("/");
                let (status, kind, body): (&str, &str, &[u8]) = match path {
                    "/svg-page" => (
                        "200 OK",
                        "text/html; charset=utf-8",
                        br#"<!doctype html><style>
                            body { margin: 0; }
                            #ext { display: block; width: 60px; height: 60px; }
                            #sniff { display: block; width: 30px; height: 30px; }
                            #data { display: block; width: 40px; height: 40px; }
                            #bg {
                                width: 40px; height: 40px;
                                background: url(/assets/badge.svg) no-repeat;
                                background-size: 40px 40px;
                            }
                        </style>
                        <img id="ext" src="/assets/badge.svg">
                        <img id="sniff" src="/raw-vector">
                        <img id="data" src="data:image/svg+xml;utf8,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%2216%22%20height%3D%2216%22%3E%3Crect%20width%3D%2216%22%20height%3D%2216%22%20fill%3D%22rgb(30,90,230)%22%2F%3E%3C%2Fsvg%3E">
                        <div id="bg"></div>"#,
                    ),
                    "/assets/badge.svg" => ("200 OK", "image/svg+xml", RED_BADGE_SVG),
                    // Served without SVG content-type or .svg extension -> sniffed via `<svg` bytes.
                    "/raw-vector" => ("200 OK", "application/octet-stream", GREEN_SNIFFED_SVG),
                    _ => ("404 Not Found", "text/plain", b"not found"),
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(body);
            });
        }
    });

    let client = feather_net::Client::new("FeatherViewerSvgTest/1.0").unwrap();
    let page = load(&client, &format!("{origin}/svg-page")).unwrap();

    // Scale 1.0: 20x20 badge.svg drawn at 60x60 rasterizes crisply at 60x60!
    let drawn = render(
        &page,
        &client,
        &RenderOptions {
            width: 100,
            height: 200,
            scale: 1.0,
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert!(
        drawn.images.failed.is_empty(),
        "no SVG images should fail: {:?}",
        drawn.images.failed
    );
    assert_eq!(drawn.images.image_size("/assets/badge.svg"), Some((20, 20)));
    assert_eq!(
        drawn.images.decoded_dimensions("/assets/badge.svg"),
        Some((60, 60)),
        "vector SVG should rasterize at full target size (60x60), not clamp to 20x20"
    );

    // #ext (y=0..60): red
    assert!(
        near(pixel_at(&drawn.surface, 30, 30), [220, 30, 40], 4),
        "external SVG should paint red, got {:?}",
        pixel_at(&drawn.surface, 30, 30)
    );
    // #sniff (y=60..90): green
    assert!(
        near(pixel_at(&drawn.surface, 15, 75), [20, 180, 60], 4),
        "sniffed SVG should paint green, got {:?}",
        pixel_at(&drawn.surface, 15, 75)
    );
    // #data (y=90..130): blue
    assert!(
        near(pixel_at(&drawn.surface, 20, 110), [30, 90, 230], 4),
        "data:image/svg+xml should paint blue, got {:?}",
        pixel_at(&drawn.surface, 20, 110)
    );
    // #bg (y=130..170): CSS background SVG red
    assert!(
        near(pixel_at(&drawn.surface, 20, 150), [220, 30, 40], 4),
        "CSS background SVG should paint red, got {:?}",
        pixel_at(&drawn.surface, 20, 150)
    );
    // Outside content stays white.
    assert_eq!(pixel_at(&drawn.surface, 90, 190), [255, 255, 255]);

    // Scale 2.0 (HiDPI): 60x60 CSS px badge.svg rasterizes at 120x120 device pixels!
    let drawn_2x = render(
        &page,
        &client,
        &RenderOptions {
            width: 100,
            height: 200,
            scale: 2.0,
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        drawn_2x.images.decoded_dimensions("/assets/badge.svg"),
        Some((120, 120))
    );
}

#[test]
fn inline_svg_elements_size_and_render_in_html() {
    let html = "data:text/html;charset=utf-8,\
        <!doctype html><style>body { margin: 0; } svg { display: block; }</style>\
        <svg id='s1' width='50' height='30'>\
            <rect x='0' y='0' width='50' height='30' fill='rgb(240, 120, 10)'/>\
        </svg>\
        <svg id='s2' viewBox='0 0 100 50' style='width: 80px'>\
            <circle cx='50' cy='25' r='24' fill='rgb(10, 160, 220)'/>\
        </svg>";
    let client = feather_net::Client::new("FeatherViewerInlineSvg/1.0").unwrap();
    let page = load(&client, html).unwrap();
    let drawn = render(
        &page,
        &client,
        &RenderOptions {
            width: 120,
            height: 120,
            scale: 1.0,
            ..RenderOptions::default()
        },
    )
    .unwrap();

    assert_eq!(drawn.images.inline_svg_count(), 2);

    let find_id = |target: &str| {
        feather_viewer::elements(&page.document)
            .find(|&n| page.document.attribute(n, feather_dom::atom::ID) == Some(target))
            .unwrap()
    };
    let s1 = find_id("s1");
    let s2 = find_id("s2");

    let r1 = drawn.layout.border_box(s1).unwrap();
    assert_eq!((r1.width, r1.height), (50.0, 30.0));
    // viewBox 100x50 (2:1) with CSS width 80px -> 80x40!
    let r2 = drawn.layout.border_box(s2).unwrap();
    assert_eq!((r2.width, r2.height), (80.0, 40.0));

    // Orange rectangle in s1 (0..50, 0..30).
    assert!(
        near(pixel_at(&drawn.surface, 25, 15), [240, 120, 10], 4),
        "inline <svg> #s1 should paint orange, got {:?}",
        pixel_at(&drawn.surface, 25, 15)
    );
    // Cyan circle center in s2 (0..80, 30..70) -> center (40, 50).
    assert!(
        near(pixel_at(&drawn.surface, 40, 50), [10, 160, 220], 4),
        "inline <svg> #s2 circle should paint cyan, got {:?}",
        pixel_at(&drawn.surface, 40, 50)
    );
    // Unpainted area to the right stays white.
    assert_eq!(pixel_at(&drawn.surface, 100, 50), [255, 255, 255]);
}

#[test]
fn find_link_at_resolves_nested_links_base_and_container_scroll() {
    let html = "data:text/html;charset=utf-8,\
        <!doctype html><base href='https://example.org/docs/'>\
        <style>\
            body { margin: 0; }\
            .card { width: 200px; height: 60px; }\
            .block-link { display: block; width: 120px; height: 40px; }\
            .scroller { width: 200px; height: 60px; overflow: auto; }\
            .spacer { height: 100px; }\
        </style>\
        <div class='card'><a class='block-link' href='guide/start.html'><span style='display:block;width:120px;height:40px'></span></a></div>\
        <div id='scroller' class='scroller'>\
            <div class='spacer'></div>\
            <a class='block-link' href='/abs?x=1'><span style='display:block;width:120px;height:40px'></span></a>\
        </div>";
    let client = feather_net::Client::new("FeatherViewerLinkTest/1.0").unwrap();
    let page = load(&client, html).unwrap();
    let drawn = render(
        &page,
        &client,
        &RenderOptions {
            width: 300,
            height: 200,
            scale: 1.0,
            ..RenderOptions::default()
        },
    )
    .unwrap();

    // Clicking nested <span> inside first <a> resolves relative href against <base>.
    let link1 = find_link_at(&page, &drawn.layout, 50.0, 20.0, (0.0, 0.0), &[]).unwrap();
    assert_eq!(link1.href(), "https://example.org/docs/guide/start.html");

    // Clicking non-link area in .card returns None.
    assert_eq!(
        find_link_at(&page, &drawn.layout, 180.0, 20.0, (0.0, 0.0), &[]),
        None
    );

    // Second link inside #scroller is scrolled out of view at container scroll 0.
    let scroller = feather_viewer::elements(&page.document)
        .find(|&n| page.document.attribute(n, feather_dom::atom::ID) == Some("scroller"))
        .unwrap();
    assert_eq!(
        find_link_at(&page, &drawn.layout, 50.0, 80.0, (0.0, 0.0), &[]),
        None
    );

    // After scrolling #scroller down by 80px (max scroll = 140 - 60 = 80), the link sits at y = 80..120!
    let link2 = find_link_at(
        &page,
        &drawn.layout,
        50.0,
        100.0,
        (0.0, 0.0),
        &[(scroller, (0.0, 80.0))],
    )
    .unwrap();
    assert_eq!(link2.href(), "https://example.org/abs?x=1");
}

#[test]
fn browser_session_history_http_cache_reuse_and_cookies_across_navigations() {
    let counts: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
    let seen_cookies: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());

    let server_counts = Arc::clone(&counts);
    let server_cookies = Arc::clone(&seen_cookies);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let counts = Arc::clone(&server_counts);
            let cookies = Arc::clone(&server_cookies);
            thread::spawn(move || {
                let mut stream = stream;
                let mut raw = Vec::new();
                let mut buf = [0u8; 2048];
                while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&raw).into_owned();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                let cookie = head
                    .split("\r\n")
                    .skip(1)
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("cookie")
                            .then(|| v.trim().to_string())
                    })
                    .unwrap_or_default();
                *counts.lock().unwrap().entry(path.clone()).or_default() += 1;
                cookies.lock().unwrap().push((path.clone(), cookie));

                let (extra, kind, body): (&str, &str, &[u8]) = match path.as_str() {
                    "/a" => (
                        "Cache-Control: max-age=120\r\nSet-Cookie: session=abc; Path=/\r\n",
                        "text/html; charset=utf-8",
                        b"<!doctype html><title>Page A</title><link rel=stylesheet href='/shared.css'><a href='/b'>Go B</a><img src='/logo.svg'>",
                    ),
                    "/b" => (
                        "Cache-Control: max-age=120\r\n",
                        "text/html; charset=utf-8",
                        b"<!doctype html><title>Page B</title><link rel=stylesheet href='/shared.css'><a href='/c'>Go C</a><img src='/logo.svg'>",
                    ),
                    "/c" => (
                        "Cache-Control: max-age=120\r\n",
                        "text/html; charset=utf-8",
                        b"<!doctype html><title>Page C</title><link rel=stylesheet href='/shared.css'><p>Final</p>",
                    ),
                    "/shared.css" => (
                        "Cache-Control: max-age=120\r\n",
                        "text/css",
                        b"body { margin: 0; } a { display: block; width: 100px; height: 30px; }",
                    ),
                    "/logo.svg" => (
                        "Cache-Control: max-age=120\r\n",
                        "image/svg+xml",
                        RED_BADGE_SVG,
                    ),
                    _ => ("", "text/plain", b"not found"),
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(body);
            });
        }
    });

    let mut session = BrowserSession::new("FeatherSessionTest/1.0").unwrap();
    let opts = RenderOptions {
        width: 200,
        height: 100,
        scale: 1.0,
        ..RenderOptions::default()
    };

    // 1. Navigate to /a -> sets cookie, caches /a, /shared.css, and /logo.svg.
    let page_a = session.navigate(&format!("{origin}/a")).unwrap();
    assert_eq!(title(&page_a.document).as_deref(), Some("Page A"));
    assert!(!session.can_go_back());
    assert!(!session.can_go_forward());
    let drawn_a = session.render(&page_a, &opts).unwrap();
    let next_url = find_link_at(&page_a, &drawn_a.layout, 20.0, 10.0, (0.0, 0.0), &[]).unwrap();
    assert_eq!(next_url.href(), format!("{origin}/b"));

    // 2. Navigate to /b -> sends `Cookie: session=abc` AND reuses cached /shared.css & /logo.svg!
    let page_b = session.navigate(next_url.href()).unwrap();
    assert_eq!(title(&page_b.document).as_deref(), Some("Page B"));
    assert!(session.can_go_back());
    assert!(!session.can_go_forward());
    let _drawn_b = session.render(&page_b, &opts).unwrap();

    {
        let c = counts.lock().unwrap();
        assert_eq!(c.get("/a"), Some(&1));
        assert_eq!(c.get("/b"), Some(&1));
        assert_eq!(
            c.get("/shared.css"),
            Some(&1),
            "/shared.css must be served from HTTP cache on /b"
        );
        assert_eq!(
            c.get("/logo.svg"),
            Some(&1),
            "/logo.svg must be served from HTTP cache on /b"
        );
    }
    {
        let sc = seen_cookies.lock().unwrap();
        let b_cookie = sc.iter().find(|(p, _)| p == "/b").map(|(_, c)| c.as_str());
        assert_eq!(
            b_cookie,
            Some("session=abc"),
            "Set-Cookie from /a must persist to /b"
        );
    }

    // 3. Go Back to /a -> served from HTTP cache (0 new network hits!).
    let back_a = session.go_back().unwrap().unwrap();
    assert_eq!(title(&back_a.document).as_deref(), Some("Page A"));
    assert!(!session.can_go_back());
    assert!(session.can_go_forward());
    assert_eq!(session.history_index(), Some(0));
    {
        let c = counts.lock().unwrap();
        assert_eq!(c.get("/a"), Some(&1), "Back to /a must hit HTTP cache");
    }

    // 4. Go Forward to /b -> also served from HTTP cache (0 new network hits!).
    let fwd_b = session.go_forward().unwrap().unwrap();
    assert_eq!(title(&fwd_b.document).as_deref(), Some("Page B"));
    assert!(session.can_go_back());
    assert!(!session.can_go_forward());
    assert_eq!(session.history_index(), Some(1));
    {
        let c = counts.lock().unwrap();
        assert_eq!(c.get("/b"), Some(&1), "Forward to /b must hit HTTP cache");
    }

    // 5. Go Back to /a, then navigate to /c -> truncates /b from forward stack!
    let _ = session.go_back().unwrap().unwrap();
    let page_c = session.navigate(&format!("{origin}/c")).unwrap();
    assert_eq!(title(&page_c.document).as_deref(), Some("Page C"));
    assert!(session.can_go_back());
    assert!(!session.can_go_forward());
    assert_eq!(
        session.history(),
        &[format!("{origin}/a"), format!("{origin}/c")]
    );

    // 6. Reload bypasses cache lookup (increments /c network hit count to 2).
    let reloaded = session.reload().unwrap().unwrap();
    assert_eq!(title(&reloaded.document).as_deref(), Some("Page C"));
    {
        let c = counts.lock().unwrap();
        assert_eq!(c.get("/c"), Some(&2), "Reload must bypass HTTP cache");
    }
}

/// Serves `routes` (path to media type and body) on a local port until the
/// test ends, recording every path asked for.
fn serve_routes(
    routes: HashMap<&'static str, (&'static str, Vec<u8>)>,
) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let routes = Arc::new(routes);
    let log = Arc::clone(&asked);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let routes = Arc::clone(&routes);
            let log = Arc::clone(&log);
            thread::spawn(move || {
                let mut stream = stream;
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&request);
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                log.lock().unwrap().push(path.clone());
                let (status, kind, body) = match routes.get(path.as_str()) {
                    Some((kind, body)) => ("200 OK", *kind, body.clone()),
                    None => ("404 Not Found", "text/plain", b"not found".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            });
        }
    });
    (origin, asked)
}

/// A real 4x4 PNG of one colour, made with `feather_gfx::Surface`.
fn solid_png(name: &str, color: feather_gfx::Color) -> Vec<u8> {
    let mut surface = feather_gfx::Surface::new(4, 4, 1.0).unwrap();
    surface.clear(color).unwrap();
    let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    surface.save_png(&file).unwrap();
    let bytes = std::fs::read(&file).unwrap();
    let _ = std::fs::remove_file(&file);
    bytes
}

#[test]
fn inline_svg_is_styled_by_the_page_css_and_inherits_from_its_parent() {
    let html = "data:text/html;charset=utf-8,\
        <!doctype html><style>\
            body { margin: 0; color: rgb(0, 0, 200); }\
            svg { display: block; }\
            .wrap rect { fill: rgb(0, 128, 0); }\
            :root > g rect { fill: rgb(255, 0, 255); }\
            @media (min-width: 5000px) { rect { fill: rgb(255, 0, 0) !important; } }\
            svg.two .late { fill: rgb(250, 200, 0); }\
        </style>\
        <div class='wrap'><svg width='40' height='20'>\
            <style>rect { fill: rgb(255, 0, 0); }</style>\
            <rect width='20' height='20'/>\
            <rect x='20' width='20' height='20' style='fill: rgb(0, 200, 200)'/>\
        </svg></div>\
        <svg class='two' width='60' height='20'>\
            <rect width='20' height='20' style='fill: currentColor'/>\
            <g><rect x='20' width='20' height='20'/></g>\
            <rect class='late' x='40' width='20' height='20' fill='red'/>\
        </svg>";
    let client = feather_net::Client::new("FeatherViewerSvgHostCss/1.0").unwrap();
    let page = load(&client, html).unwrap();
    let drawn = render(
        &page,
        &client,
        &RenderOptions {
            width: 100,
            height: 60,
            scale: 1.0,
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(drawn.images.inline_svg_count(), 2);
    let at = |x, y| pixel_at(&drawn.surface, x, y);
    // `.wrap rect` reaches into the `<svg>` from the `<div>` around it and
    // beats the `<svg>`'s own `rect` rule by specificity.
    assert!(near(at(10, 10), [0, 128, 0], 4), "got {:?}", at(10, 10));
    // A `style` attribute beats both.
    assert!(near(at(30, 10), [0, 200, 200], 4), "got {:?}", at(30, 10));
    // `color` inherited from `<body>`, through `currentColor`.
    assert!(near(at(10, 30), [0, 0, 200], 4), "got {:?}", at(10, 30));
    // `:root` is the page's `<html>`, not the `<svg>` (`:root > g rect`
    // matches nothing), and the `@media` block that does not hold is left
    // out: the plain rect stays black.
    assert!(near(at(30, 30), [0, 0, 0], 4), "got {:?}", at(30, 30));
    // A page rule beats a presentation attribute.
    assert!(near(at(50, 30), [250, 200, 0], 4), "got {:?}", at(50, 30));
}

const GREEN_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><rect width="20" height="20" fill="rgb(0, 160, 0)"/></svg>"#;

#[test]
fn inline_svg_image_is_fetched_through_the_page_and_obeys_csp_img_src() {
    let blue_png = solid_png("svg-host-blue-4x4.png", feather_gfx::Color::rgb(0, 0, 220));
    let body = "<style>body { margin: 0; } svg, img { display: block; }</style>\
        <svg width='40' height='20'>\
            <image href='/pic.svg' width='20' height='20'/>\
            <image href='pic.png' x='20' width='20' height='20'/>\
        </svg>\
        <img src='/outer.svg' width='20' height='20'>";
    let mut routes = HashMap::new();
    routes.insert(
        "/page",
        (
            "text/html; charset=utf-8",
            format!("<!doctype html>{body}").into_bytes(),
        ),
    );
    routes.insert(
        "/strict",
        (
            "text/html; charset=utf-8",
            format!(
                "<!doctype html><meta http-equiv=\"Content-Security-Policy\" \
                 content=\"img-src 'none'\">{body}"
            )
            .into_bytes(),
        ),
    );
    routes.insert("/pic.svg", ("image/svg+xml", GREEN_SVG.to_vec()));
    routes.insert("/pic.png", ("image/png", blue_png));
    // An SVG used as a picture loads nothing by URL.
    routes.insert(
        "/outer.svg",
        (
            "image/svg+xml",
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><image href="/secret.svg" width="20" height="20"/></svg>"#.to_vec(),
        ),
    );
    routes.insert("/secret.svg", ("image/svg+xml", GREEN_SVG.to_vec()));
    let (origin, asked) = serve_routes(routes);
    let client = feather_net::Client::new("FeatherViewerSvgHostImages/1.0").unwrap();
    let options = RenderOptions {
        width: 60,
        height: 60,
        scale: 1.0,
        ..RenderOptions::default()
    };

    let page = load(&client, &format!("{origin}/page")).unwrap();
    let drawn = render(&page, &client, &options).unwrap();
    assert!(drawn.images.failed.is_empty(), "{:?}", drawn.images.failed);
    let at = |x, y| pixel_at(&drawn.surface, x, y);
    assert!(
        near(at(10, 10), [0, 160, 0], 4),
        "SVG <image>: {:?}",
        at(10, 10)
    );
    assert!(
        near(at(30, 10), [0, 0, 220], 4),
        "PNG <image>: {:?}",
        at(30, 10)
    );
    assert_eq!(at(10, 30), [255, 255, 255], "an SVG picture's own <image>");
    {
        let asked = asked.lock().unwrap();
        assert!(asked.iter().any(|path| path == "/pic.svg"), "{asked:?}");
        assert!(asked.iter().any(|path| path == "/pic.png"), "{asked:?}");
        assert!(!asked.iter().any(|path| path == "/secret.svg"), "{asked:?}");
    }

    // `img-src 'none'`: neither picture is fetched or drawn, and each
    // refusal is reported.
    asked.lock().unwrap().clear();
    let page = load(&client, &format!("{origin}/strict")).unwrap();
    let drawn = render(&page, &client, &options).unwrap();
    let at = |x, y| pixel_at(&drawn.surface, x, y);
    assert_eq!(at(10, 10), [255, 255, 255]);
    assert_eq!(at(30, 10), [255, 255, 255]);
    let blocked: Vec<&str> = drawn
        .images
        .failed
        .iter()
        .filter(|(_, reason)| reason.contains("Content-Security-Policy"))
        .map(|(address, _)| address.as_str())
        .collect();
    assert!(blocked.contains(&"/pic.svg"), "{:?}", drawn.images.failed);
    assert!(blocked.contains(&"pic.png"), "{:?}", drawn.images.failed);
    assert!(
        drawn.images.csp_violations.len() >= 2,
        "{:?}",
        drawn.images.csp_violations
    );
    let asked = asked.lock().unwrap();
    assert!(
        !asked
            .iter()
            .any(|path| path == "/pic.svg" || path == "/pic.png"),
        "{asked:?}"
    );
}
