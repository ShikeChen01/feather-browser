//! A file server for the tests: the pages of the conformance suite name
//! their fonts and pictures by paths from the server's root.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Serves the files under a folder on a free port of this machine until
/// the program ends. Returns the origin: `http://127.0.0.1:port`.
pub fn start(root: &Path) -> String {
    let root = Arc::new(root.canonicalize().expect("the folder to serve"));
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("a port");
    let origin = format!("http://{}", listener.local_addr().expect("an address"));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let root = Arc::clone(&root);
            std::thread::spawn(move || serve(stream, &root));
        }
    });
    origin
}

fn serve(stream: TcpStream, root: &Path) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_nodelay(true);
    let Ok(mut output) = stream.try_clone() else {
        return;
    };
    let mut input = BufReader::new(stream);
    loop {
        let mut request = String::new();
        match input.by_ref().take(16 * 1024).read_line(&mut request) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        loop {
            let mut line = String::new();
            match input.by_ref().take(16 * 1024).read_line(&mut line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
        }
        let target = request.split_ascii_whitespace().nth(1).unwrap_or("");
        let (status, kind, body) = match file_for(root, target).filter(|file| file.is_file()) {
            Some(file) => match std::fs::read(&file) {
                Ok(body) => ("200 OK", media_type(&file), body),
                Err(_) => ("500 Internal Server Error", "text/plain", Vec::new()),
            },
            None => ("404 Not Found", "text/plain", Vec::new()),
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nCache-Control: no-store\r\n\
             Content-Length: {}\r\n\r\n",
            body.len()
        );
        if output.write_all(head.as_bytes()).is_err() || output.write_all(&body).is_err() {
            return;
        }
    }
}

fn file_for(root: &Path, target: &str) -> Option<PathBuf> {
    let path = target.split(['?', '#']).next()?.strip_prefix('/')?;
    let mut file = root.to_path_buf();
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(['\\', ':', '%', '\0']) {
            return None;
        }
        file.push(part);
    }
    Some(file)
}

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
        "txt" => "text/plain",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}
