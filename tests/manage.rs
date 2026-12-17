//! Authenticated explorer operations against a disposable loopback vault.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Cursor, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn explorer_permissions_previews_archives_and_reversible_deletion() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("vault");
    fs::create_dir_all(root.join("sub/empty")).unwrap();
    fs::write(root.join("sub/copy.txt"), b"same").unwrap();
    fs::write(root.join("original.txt"), b"same").unwrap();
    fs::create_dir(root.join("My docs")).unwrap();
    fs::write(root.join("My docs/BENCHMARKS.md"), b"# Results").unwrap();
    fs::write(root.join("My docs/été + 50% #1.md"), b"# Test").unwrap();
    fs::write(root.join("clip.mp4"), b"0123456789").unwrap();
    fs::write(root.join("doc.pdf"), b"%PDF-1.7\n%%EOF").unwrap();
    fs::write(root.join("bad.pdf"), b"<html>").unwrap();
    fs::write(root.join("bad.svg"), b"<svg/>").unwrap();

    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_onesvd-rust"))
            .current_dir(tmp.path())
            .args(["serve", "--port", &addr.port().to_string()])
            .arg(&root)
            .env("ONESVD_TOKEN", "explorer")
            .env("ONESVD_UPLOAD_LOCK", hex::encode(Sha256::digest(b"write")))
            .env("ONESVD_CACHE_DIR", tmp.path().join("cache"))
            .env("ONESVD_QUOTA_BYTES", "0")
            .env("ONESVD_MIN_FREE_BYTES", "0")
            .spawn()
            .unwrap(),
    );
    let timeout = Duration::from_secs(12);
    let start = Instant::now();
    while TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_err() {
        assert!(server.0.try_wait().unwrap().is_none());
        assert!(start.elapsed() < timeout);
        thread::sleep(Duration::from_millis(30));
    }
    let read = "Authorization: Bearer explorer\r\n";
    let write = "Authorization: Bearer explorer\r\nX-Upload-Key: write\r\n";
    let request = |route: &str, headers: &str, body: &str, expected: u16| {
        let mut conn = TcpStream::connect_timeout(&addr, timeout).unwrap();
        conn.set_read_timeout(Some(timeout)).unwrap();
        conn.set_write_timeout(Some(timeout)).unwrap();
        write!(conn, "{route} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        let mut res = Vec::new();
        conn.read_to_end(&mut res).unwrap();
        let end = res.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let header = String::from_utf8_lossy(&res[..end]).into_owned();
        assert!(
            header.starts_with(&format!("HTTP/1.1 {expected} ")),
            "{route} got {header}"
        );
        (header, res[end + 4..].to_vec())
    };
    let get = |route: &str| -> Value {
        serde_json::from_slice(&request(route, read, "", 200).1).unwrap()
    };
    let post = |route: &str, body: Value, status: u16| -> Value {
        serde_json::from_slice(&request(route, write, &body.to_string(), status).1).unwrap()
    };

    request("GET /api/trash", "", "", 401);
    request("GET /preview?path=clip.mp4", "", "", 401);
    request("GET /file/My%20docs/BENCHMARKS.md", "", "", 401);
    request("GET /api/tree", read, "", 200); // wait for the startup scan
    for route in [
        "GET /file/My%20docs/BENCHMARKS.md",
        "GET /file?path=My%20docs%2FBENCHMARKS.md",
        "GET /file/My%20docs/BENCHMARKS.md?path=original.txt",
        "GET /download?path=My%20docs%2FBENCHMARKS.md",
    ] {
        let (headers, bytes) = request(route, read, "", 200);
        let kind = if route.starts_with("GET /download") {
            "attachment"
        } else {
            "inline"
        };
        assert!(headers.contains(&format!(
            "content-disposition: {kind}; filename=\"BENCHMARKS.md\"; filename*=UTF-8''BENCHMARKS.md"
        )), "{headers}");
        assert_eq!(bytes, b"# Results");
    }
    let (headers, bytes) = request(
        "GET /file/My%20docs/%C3%A9t%C3%A9%20%2B%2050%25%20%231.md",
        read,
        "",
        200,
    );
    assert!(headers.contains("filename*=UTF-8''%C3%A9t%C3%A9%20%2B%2050%25%20%231.md"));
    assert_eq!(bytes, b"# Test");
    request("GET /file/..%2Foriginal.txt", read, "", 400);
    assert_eq!(
        get("GET /api/search?q=COPY")["items"][0]["path"],
        "sub/copy.txt"
    );
    let duplicates = get("GET /api/duplicates");
    assert_eq!(duplicates["items"][0]["count"], 2);
    let digest = &duplicates["items"][0]["sha256"];
    post(
        "POST /api/trash",
        json!({"paths":["original.txt","sub/copy.txt"],"duplicate_sha":digest}),
        409,
    );
    post(
        "POST /api/trash",
        json!({"paths":["original.txt"],"duplicate_sha":"stale"}),
        409,
    );
    let recycled = post(
        "POST /api/trash",
        json!({"paths":["sub/copy.txt"],"duplicate_sha":digest}),
        200,
    );
    assert!(root.join("original.txt").is_file());
    post("POST /api/restore", json!({"id":recycled["ids"][0]}), 200);
    assert_eq!(get("GET /api/trash")["total"], 0);
    let (headers, part) = request(
        "GET /preview?path=clip.mp4",
        &format!("{read}Range: bytes=2-4\r\n"),
        "",
        206,
    );
    assert!(headers.contains("content-range: bytes 2-4/10"));
    assert!(headers.contains("content-disposition: inline; filename=\"clip.mp4\""));
    assert_eq!(part, b"234");
    request(
        "GET /preview?path=clip.mp4",
        &format!("{read}Range: bytes=10-\r\n"),
        "",
        416,
    );
    let (headers, _) = request("GET /preview?path=doc.pdf", read, "", 200);
    assert!(headers.contains("x-frame-options: SAMEORIGIN"));
    let (headers, _) = request("GET /preview/doc.pdf", read, "", 200);
    assert!(headers.contains("content-disposition: inline; filename=\"doc.pdf\""));
    request("GET /preview/bad.pdf", read, "", 400);
    request("GET /preview?path=bad.pdf", read, "", 400);
    request("GET /preview?path=bad.svg", read, "", 415);

    let paths = json!({"paths":["sub","sub/copy.txt","original.txt"]});
    let (_, content) = request("POST /api/zip", read, &paths.to_string(), 200);
    let mut archive = zip::ZipArchive::new(Cursor::new(content)).unwrap();
    assert_eq!(archive.len(), 4);
    assert!(archive.by_name("sub/empty/").unwrap().is_dir());
    assert!(archive.by_name("original.txt").unwrap().is_file());
    request("POST /api/trash", read, &paths.to_string(), 403);
    post(
        "POST /api/trash",
        json!({"paths":["sub","../outside"]}),
        400,
    );
    post(
        "POST /api/move",
        json!({"path":"original.txt","to":"sub/copy.txt"}),
        409,
    );
    post(
        "POST /api/move",
        json!({"path":"original.txt","to":"sub/other.txt"}),
        200,
    );
    assert_eq!(fs::read(root.join("sub/other.txt")).unwrap(), b"same");
    let id = post("POST /delete?path=sub", json!({}), 200)["id"].clone();
    assert!(!root.join("sub").exists());
    assert_eq!(get("GET /api/trash")["items"][0]["id"], id);
    post("POST /api/restore", json!({"id":id,"to":"../outside"}), 400);
    post("POST /api/restore", json!({"id":id}), 200);
    assert_eq!(fs::read(root.join("sub/copy.txt")).unwrap(), b"same");
    assert!(root.join("sub/empty").is_dir());
    let ids = post("POST /api/trash", json!({"paths":["sub","clip.mp4"]}), 200);
    assert_eq!(ids["ids"].as_array().unwrap().len(), 2);
    let id = &ids["ids"][0];
    post("POST /api/purge", json!({"id":id,"confirm":"no"}), 400);
    assert_eq!(get("GET /api/trash")["total"], 2);
    post(
        "POST /api/purge",
        json!({"id":id,"confirm":"delete permanently"}),
        200,
    );
    assert_eq!(get("GET /api/trash")["total"], 1);
}
