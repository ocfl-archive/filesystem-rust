// Copyright 2026 University Library Basel
// Licensed under the Apache License, Version 2.0

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpListener;
use std::thread;

use filesystem_core::ReadOnlyFileSystem;
use filesystem_web::WebFileSystem;

fn spawn_test_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            if n == 0 {
                continue;
            }
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or("");
            let mut parts = first_line.split_whitespace();
            let method = parts.next().unwrap_or("");
            let target = parts.next().unwrap_or("");

            let response = match (method, target) {
                ("HEAD", "/ok.txt") => {
                    "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\nConnection: close\r\n\r\n"
                        .to_owned()
                }
                ("GET", "/ok.txt") => {
                    "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello"
                        .to_owned()
                }
                ("HEAD", "/nohead.txt") => {
                    "HTTP/1.1 405 Method Not Allowed\r\nConnection: close\r\n\r\n".to_owned()
                }
                ("GET", "/nohead.txt") => {
                    "HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nfallback"
                        .to_owned()
                }
                (_, "/forbidden.txt") => {
                    "HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n".to_owned()
                }
                ("GET", "/ua") => {
                    let has_default = req
                        .lines()
                        .any(|l| l.eq_ignore_ascii_case("user-agent: vfs/webFS"));
                    let body = if has_default { "default-ua" } else { "custom-ua" };
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                }
                ("GET", "/sub/item.txt") => {
                    "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nnested"
                        .to_owned()
                }
                _ => "HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n".to_owned(),
            };
            let _ = stream.write_all(response.as_bytes());
        }
    });

    format!("http://{addr}")
}

#[test]
fn web_open_stat_fallback_and_errors() {
    let base = spawn_test_server();
    let web = WebFileSystem::new(&base).unwrap();

    assert_eq!(web.read_file("ok.txt").unwrap(), b"hello");

    let info = web.stat("ok.txt").unwrap();
    assert_eq!(info.name, "ok.txt");
    assert_eq!(info.size, 5);
    assert!(!info.directory);
    assert!(info.modified.is_some());

    // 405 -> GET fallback
    let fallback = web.stat("nohead.txt").unwrap();
    assert_eq!(fallback.size, 8);

    // Default User-Agent header
    assert_eq!(web.read_file("ua").unwrap(), b"default-ua");

    // Errors
    assert_eq!(web.stat("missing.txt").unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(web.stat("forbidden.txt").unwrap_err().kind(), ErrorKind::PermissionDenied);
    assert_eq!(web.read_dir("").unwrap_err().kind(), ErrorKind::Unsupported);

    // sub()
    let sub = web.sub("sub").unwrap();
    assert_eq!(sub.read_file("item.txt").unwrap(), b"nested");
}

#[test]
fn web_placeholder_and_custom_headers() {
    let mut headers = BTreeMap::new();
    headers.insert("User-Agent".to_owned(), vec!["my-agent/1.0".to_owned()]);
    let web = WebFileSystem::with_options(
        "http://example.test/api?file=%%PATH%%&raw=1",
        headers,
        false,
    )
    .unwrap();
    assert_eq!(
        web.full_path("dir/my file.txt").unwrap(),
        "http://example.test/api?file=dir/my%20file.txt&raw=1"
    );
}
