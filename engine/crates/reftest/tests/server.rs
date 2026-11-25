//! The test server as the engine's own loader sees it.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;

use feather_reftest::Server;
use feather_viewer::{SheetSource, Syntax, load};

/// A small suite on disk, made new for each test.
fn suite(name: &str) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&root);
    let write = |path: &str, bytes: &[u8]| {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    };
    write(
        "css/box/test.xht",
        b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><head>\
          <link rel=\"stylesheet\" href=\"/support/shared.css\"/>\
          <link rel=\"stylesheet\" href=\"local.css\"/>\
          <link rel=\"stylesheet\" href=\"../missing.css\"/></head><body><p/></body></html>",
    );
    write("css/box/local.css", b"p { color: green }");
    write("support/shared.css", b"a {} b {}");
    write(
        "css/box/as-xml.html",
        b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><p/><p/></body></html>",
    );
    write(
        "css/box/as-xml.html.headers",
        b"Content-Type: application/xhtml+xml\nContent-Length: 1\nX-Test: yes\n",
    );
    write(
        "css/latin/__dir__.headers",
        b"Content-Type: text/html; charset=iso-8859-2\n",
    );
    write("css/latin/page.html", b"<title>\xB1</title>");
    write("outside.txt", b"served: it is inside the root");
    root
}

#[test]
fn pages_load_through_the_server() {
    let root = suite("server-pages");
    let server = Server::start(&root).unwrap();
    let client = feather_net::Client::new("FeatherReftestTest/1.0").unwrap();
    let origin = server.origin();

    // An XHTML test with a stylesheet from the server's root, one beside
    // it, and one that does not exist.
    let page = load(&client, &format!("{origin}/css/box/test.xht")).unwrap();
    assert_eq!(page.syntax, Syntax::Xml);
    assert_eq!(page.xml_error, None);
    let sources: Vec<&SheetSource> = page.sheets.iter().map(|sheet| &sheet.source).collect();
    assert_eq!(
        sources,
        [
            &SheetSource::Linked(format!("{origin}/support/shared.css")),
            &SheetSource::Linked(format!("{origin}/css/box/local.css")),
        ]
    );
    assert_eq!(page.sheets[0].sheet.rules.len(), 2);
    assert_eq!(page.failed.len(), 1);
    assert!(page.failed[0].1.contains("404"), "{:?}", page.failed);

    // A headers file changes the media type, and with it the parser.
    let page = load(&client, &format!("{origin}/css/box/as-xml.html")).unwrap();
    assert_eq!(page.syntax, Syntax::Xml);
    let paragraphs = feather_viewer::elements(&page.document)
        .filter(|&node| page.document.is_html_element(node, feather_dom::atom::P))
        .count();
    assert_eq!(paragraphs, 2);

    // A folder's headers file applies to the files in it.
    let page = load(&client, &format!("{origin}/css/latin/page.html")).unwrap();
    assert_eq!(page.encoding.encoding.name(), "ISO-8859-2");
    assert_eq!(
        feather_viewer::title(&page.document).as_deref(),
        Some("\u{105}")
    );

    // Many requests in a row, as a run makes them.
    for _ in 0..200 {
        let page = load(&client, &format!("{origin}/css/box/test.xht")).unwrap();
        assert_eq!(page.sheets.len(), 2);
    }
}

/// Sends raw requests on one connection and returns everything answered.
fn raw(origin: &str, requests: &str) -> String {
    let mut stream = TcpStream::connect(origin.strip_prefix("http://").unwrap()).unwrap();
    // The server may hang up on a request it will not read to the end;
    // whatever it answered before that is what the test looks at.
    let _ = stream.write_all(requests.as_bytes());
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer);
    String::from_utf8_lossy(&answer).into_owned()
}

#[test]
fn only_files_under_the_root_are_served() {
    let root = suite("server-root");
    // A file beside the root that must never be served.
    std::fs::write(root.parent().unwrap().join("server-secret.txt"), b"secret").unwrap();
    let server = Server::start(&root).unwrap();
    let origin = server.origin();

    let inside = raw(origin, "GET /outside.txt HTTP/1.1\r\nHost: x\r\n\r\n");
    assert!(inside.starts_with("HTTP/1.1 200 OK\r\n"), "{inside}");
    assert!(
        inside.ends_with("served: it is inside the root"),
        "{inside}"
    );

    for target in [
        "/../server-secret.txt",
        "/css/../../server-secret.txt",
        "/%2e%2e/server-secret.txt",
        "/..%2fserver-secret.txt",
        "/..%5cserver-secret.txt",
        "/css\\..\\..\\server-secret.txt",
        "server-secret.txt",
        "//server-secret.txt",
    ] {
        let answer = raw(origin, &format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n"));
        assert!(
            answer.starts_with("HTTP/1.1 400 ") || answer.starts_with("HTTP/1.1 404 "),
            "{target}: {answer}"
        );
        assert!(!answer.contains("secret"), "{target}: {answer}");
    }

    // Folders are not listed, other methods are refused, HEAD has no body.
    let folder = raw(origin, "GET /css/box HTTP/1.1\r\n\r\n");
    assert!(folder.starts_with("HTTP/1.1 404 "), "{folder}");
    let post = raw(
        origin,
        "POST /outside.txt HTTP/1.1\r\nContent-Length: 0\r\n\r\n",
    );
    assert!(post.starts_with("HTTP/1.1 405 "), "{post}");
    let head = raw(origin, "HEAD /outside.txt HTTP/1.1\r\n\r\n");
    assert!(
        head.starts_with("HTTP/1.1 200 OK\r\n") && head.ends_with("\r\n\r\n"),
        "{head}"
    );

    // Two requests on one connection get two answers; a headers file
    // cannot break the framing.
    let two = raw(
        origin,
        "GET /css/box/as-xml.html HTTP/1.1\r\n\r\nGET /outside.txt HTTP/1.1\r\n\r\n",
    );
    assert_eq!(two.matches("HTTP/1.1 200 OK").count(), 2, "{two}");
    assert!(two.contains("X-Test: yes\r\n"), "{two}");
    assert_eq!(two.matches("Content-Length: 1\r\n").count(), 0, "{two}");
    assert!(two.ends_with("served: it is inside the root"), "{two}");

    // Rubbish does not stop the server.
    let _ = raw(origin, "\r\n\r\n");
    let _ = raw(origin, &"x".repeat(100_000));
    let again = raw(origin, "GET /outside.txt HTTP/1.1\r\n\r\n");
    assert!(again.starts_with("HTTP/1.1 200 OK\r\n"), "{again}");
}
