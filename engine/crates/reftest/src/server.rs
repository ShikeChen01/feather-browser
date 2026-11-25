//! A small web server for a folder of tests. Tests refer to shared files by
//! paths from the server's root (`/fonts/ahem.css`), and the media type the
//! server sends decides which parser reads a page, so tests are loaded over
//! HTTP as they are in the browsers' own runs.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Serves the files under one folder on a free port of this machine only.
/// The server runs until the program ends.
pub struct Server {
    origin: String,
}

impl Server {
    pub fn start(root: &Path) -> io::Result<Server> {
        let root = Arc::new(root.canonicalize()?);
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let origin = format!("http://{}", listener.local_addr()?);
        std::thread::Builder::new()
            .name("reftest-server".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let root = Arc::clone(&root);
                    // If a thread cannot be had, the connection is dropped.
                    let _ = std::thread::Builder::new()
                        .name("reftest-connection".into())
                        .spawn(move || serve(stream, &root));
                }
            })?;
        Ok(Server { origin })
    }

    /// `http://127.0.0.1:port`, without a slash at the end.
    pub fn origin(&self) -> &str {
        &self.origin
    }
}

/// Answers requests on one connection until the client closes it.
fn serve(stream: TcpStream, root: &Path) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_nodelay(true);
    let Ok(mut output) = stream.try_clone() else {
        return;
    };
    let mut input = BufReader::new(stream);
    loop {
        let mut request_line = String::new();
        match input.by_ref().take(16 * 1024).read_line(&mut request_line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        // The rest of the head is not needed, only its end.
        let mut head_bytes = 0;
        loop {
            let mut line = String::new();
            match input.by_ref().take(16 * 1024).read_line(&mut line) {
                Ok(0) | Err(_) => return,
                Ok(read) => head_bytes += read,
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
            if head_bytes > 64 * 1024 {
                return;
            }
        }

        let mut words = request_line.split_ascii_whitespace();
        let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        let answer = match method {
            "GET" | "HEAD" => answer(root, target),
            _ => Answer::plain("405 Method Not Allowed", "only GET"),
        };
        let mut head = format!("HTTP/1.1 {}\r\n", answer.status);
        for (name, value) in &answer.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str(&format!("Content-Length: {}\r\n\r\n", answer.body.len()));
        if output.write_all(head.as_bytes()).is_err() {
            return;
        }
        if method != "HEAD" && output.write_all(&answer.body).is_err() {
            return;
        }
    }
}

struct Answer {
    status: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Answer {
    fn plain(status: &'static str, text: &str) -> Answer {
        Answer {
            status,
            headers: vec![("Content-Type".into(), "text/plain".into())],
            body: text.as_bytes().to_vec(),
        }
    }
}

fn answer(root: &Path, target: &str) -> Answer {
    let Some(file) = file_for(root, target) else {
        return Answer::plain("400 Bad Request", "not a path this server serves");
    };
    if !file.is_file() {
        return Answer::plain("404 Not Found", "no such file");
    }
    let Ok(body) = std::fs::read(&file) else {
        return Answer::plain("500 Internal Server Error", "the file could not be read");
    };
    let mut headers = vec![
        ("Content-Type".to_string(), media_type(&file).to_string()),
        ("Cache-Control".to_string(), "no-store".to_string()),
    ];
    // web-platform-tests: `__dir__.headers` holds headers for every file of
    // a folder and `name.ext.headers` those of one file. A header named
    // there replaces the server's own.
    let mut extra = Vec::new();
    if let Some(folder) = file.parent() {
        extra.push(folder.join("__dir__.headers"));
    }
    let mut own = file.clone().into_os_string();
    own.push(".headers");
    extra.push(PathBuf::from(own));
    for path in extra {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let (name, value) = (name.trim(), value.trim());
            // Nothing that would change how the answer is framed.
            let framing = ["content-length", "transfer-encoding", "connection"];
            if name.is_empty()
                || framing.iter().any(|known| name.eq_ignore_ascii_case(known))
                || !name.bytes().all(|byte| byte.is_ascii_graphic())
                || value.bytes().any(|byte| byte < 0x20 && byte != b'\t')
            {
                continue;
            }
            headers.retain(|(known, _)| !known.eq_ignore_ascii_case(name));
            headers.push((name.to_string(), value.to_string()));
        }
    }
    Answer {
        status: "200 OK",
        headers,
        body,
    }
}

/// The file a request target names, or `None` if the target could lead
/// outside the root.
fn file_for(root: &Path, target: &str) -> Option<PathBuf> {
    let path = target.split(['?', '#']).next()?.strip_prefix('/')?;
    let path = percent_decode(path)?;
    let mut file = root.to_path_buf();
    for part in path.split('/') {
        // No way up, no drive letters or streams, no other separators.
        if part.is_empty() || part == "." || part == ".." || part.contains(['\\', ':', '\0']) {
            return None;
        }
        file.push(part);
    }
    Some(file)
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = std::str::from_utf8(bytes.get(at + 1..at + 3)?).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            decoded.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// The media types the web-platform-tests server sends, by extension.
fn media_type(file: &Path) -> &'static str {
    let extension = file
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "html" | "htm" => "text/html",
        "xht" | "xhtm" | "xhtml" => "application/xhtml+xml",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "txt" | "md" => "text/plain",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "webp" => "image/webp",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_stay_inside_the_root() {
        let root = Path::new("root");
        let file = |target| file_for(root, target);
        assert_eq!(file("/a/b.html?x=1#y"), Some(root.join("a").join("b.html")));
        assert_eq!(file("/a%20b.css"), Some(root.join("a b.css")));
        for target in [
            "",
            "a.html",
            "/",
            "/a//b",
            "/../secret",
            "/a/../../secret",
            "/a/%2e%2e/secret",
            "/a%5Cb",
            "/a\\..\\b",
            "/C:/Windows/win.ini",
            "/a.html:stream",
            "/a%00b",
            "/%zz",
            "/%2",
            "/%ff",
        ] {
            assert_eq!(file(target), None, "{target:?}");
        }
    }

    #[test]
    fn media_types_by_extension() {
        assert_eq!(
            media_type(Path::new("a/float-001.XHT")),
            "application/xhtml+xml"
        );
        assert_eq!(media_type(Path::new("index.html")), "text/html");
        assert_eq!(media_type(Path::new("Ahem.ttf")), "font/ttf");
        assert_eq!(media_type(Path::new("README")), "application/octet-stream");
    }
}
