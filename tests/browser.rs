use std::{
    fs,
    io::{Read, Write},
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

fn header<'a>(response: &'a str, name: &str) -> &'a str {
    response
        .lines()
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("missing {name} header"))
        .1
        .trim()
}

#[test]
fn browser_login_files_and_sign_out_without_javascript() {
    let tmp = tempfile::tempdir().unwrap();
    let vault = tmp.path().join("Vault & 資料");
    fs::create_dir(&vault).unwrap();
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let mut server = Server(
        Command::new(env!("CARGO_BIN_EXE_onesvd-rust"))
            .current_dir(tmp.path())
            .args(["serve", "--port", &addr.port().to_string()])
            .arg(&vault)
            .env("ONESVD_TOKEN", "browser-test")
            .env("ONESVD_CACHE_DIR", tmp.path().join("cache"))
            .env_remove("ONESVD_UPLOAD_LOCK")
            .spawn()
            .unwrap(),
    );
    let timeout = Duration::from_secs(10);
    let start = Instant::now();
    while TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_err() {
        assert!(server.0.try_wait().unwrap().is_none(), "server exited");
        assert!(start.elapsed() < timeout, "server startup timed out");
        thread::sleep(Duration::from_millis(25));
    }

    let request = |route: &str, cookie: &str, body: &str, expected: u16| {
        let mut conn = TcpStream::connect_timeout(&addr, timeout).unwrap();
        conn.set_read_timeout(Some(timeout)).unwrap();
        conn.set_write_timeout(Some(timeout)).unwrap();
        let content_type = if route.starts_with("POST /ui/upload") {
            "multipart/form-data; boundary=boundary"
        } else {
            "application/x-www-form-urlencoded"
        };
        write!(
            conn,
            "{route} HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\n\
             Connection: close\r\nCookie: {cookie}\r\nContent-Type: {content_type}\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        conn.read_to_string(&mut response).unwrap();
        assert!(
            response.starts_with(&format!("HTTP/1.1 {expected} ")),
            "{route} expected {expected}, got {:?}",
            response.lines().next()
        );
        response
    };

    let login = request("GET /", "", "", 200);
    assert!(!login.contains("watched-path") && !login.contains("資料"));
    assert_eq!(header(&login, "referrer-policy"), "same-origin");
    assert!(login.contains("OneSVD") && login.contains("<form") && login.contains("/login"));
    assert!(!login.to_lowercase().contains("<script") && !login.contains("/_next/"));
    for route in [
        "GET /api/cache",
        "GET /api/integrity",
        "GET /api/events",
        "GET /api/status",
        "GET /api/export?path=.",
    ] {
        request(route, "", "", 401);
    }
    request("POST /login", "", "token=wrong", 401);
    let signed_in = request("POST /login", "", "token=browser-test", 303);
    assert_eq!(header(&signed_in, "location"), "/");
    let session = header(&signed_in, "set-cookie");
    assert!(session.to_lowercase().contains("httponly"));
    let cookie = session.split(';').next().unwrap();

    // The tree is published only after the initial cache transaction finishes.
    request("GET /api/tree", cookie, "", 200);
    let cache = request("GET /api/cache", cookie, "", 200);
    assert!(cache.contains(r#""persistent":true"#), "{cache}");
    assert!(cache.contains(r#""hashed_files":0"#), "{cache}");
    let home = request("GET /", cookie, "", 200);
    assert!(!home.contains("watched-path") && !home.contains("資料"));
    let commit = env!("ONESVD_COMMIT");
    if commit.is_empty() {
        assert!(home.contains("OneSVD · Rust · local build"));
        assert!(!home.contains("github.com/OneSVD/onesvd/commit/"));
    } else {
        assert!(home.contains(&format!(">OneSVD · Rust · {}</span>", &commit[..7])));
        assert!(home.contains(&format!("title=\"{commit}\"")));
        assert!(home.contains(&format!("https://github.com/OneSVD/onesvd/commit/{commit}")));
    }
    let report = request("GET /api/integrity", cookie, "", 200);
    let report: serde_json::Value =
        serde_json::from_str(report.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert!(report["watched_path"]
        .as_str()
        .unwrap()
        .ends_with("Vault & 資料"));
    let home = home.to_lowercase();
    assert!(home.contains("onesvd") && home.contains("sha-256"));
    assert!(home.contains("0 reused") && home.contains("0 hashed"));
    assert!(!home.contains("/_next/") && home.contains("class=\"fallback\""));
    assert!(home.contains("id=\"disk-free\"") && home.contains("id=\"transfers\""));
    assert!(header(&home, "content-security-policy").contains("script-src 'nonce-"));
    for asset in ["ui.js", "transfers.js", "graph.js", "ui.css", "graph.css"] {
        let path = format!("/assets/{asset}");
        assert!(home.contains(&path));
        let result = request(&format!("GET {path}"), cookie, "", 200);
        assert!(header(&result, "content-type").starts_with("text/"));
    }
    let status = request("GET /api/status", cookie, "", 200);
    assert!(status.contains("\"free\"") && status.contains("\"revision\""));
    request("POST /ui/mkdir?dir=.", cookie, "name=release", 303);
    assert!(vault.join("release").is_dir());
    let nested = request("GET /?dir=release", cookie, "", 200);
    assert!(!nested.contains("watched-path") && !nested.contains("資料"));
    assert!(nested.contains(r#"data-dir="release""#));
    let upload = concat!(
        "--boundary\r\n",
        "Content-Disposition: form-data; name=\"files\"; filename=\"note.txt\"\r\n",
        "Content-Type: text/plain\r\n\r\nhello\r\n--boundary--\r\n"
    );
    request("POST /ui/upload?dir=.", cookie, upload, 303);
    let file = vault.join("note.txt");
    assert_eq!(fs::read_to_string(&file).unwrap(), "hello");
    let started = Instant::now();
    while !request("GET /api/tree", cookie, "", 200).contains("note.txt") {
        assert!(started.elapsed() < timeout, "upload missing from tree");
        thread::sleep(Duration::from_millis(25));
    }
    // A separate process must see the saved digest while the server is alive.
    let check = Command::new(env!("CARGO_BIN_EXE_onesvd-rust"))
        .args(["hash", "--cached", "--json"])
        .arg(&vault)
        .env("ONESVD_CACHE_DIR", tmp.path().join("cache"))
        .output()
        .unwrap();
    assert!(check.status.success());
    let stats: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(stats["reused_files"], 1);
    assert_eq!(stats["hashed_bytes"], 0);
    let json = request("GET /api/export?path=.&format=json", cookie, "", 200);
    assert!(json.contains("\"path\":\"note.txt\""));
    let csv = request("GET /api/export?path=note.txt&format=csv", cookie, "", 200);
    assert!(csv.contains("size_bytes,sha256") && csv.contains("file,5,"));
    request("GET /?graph=1", cookie, "", 200);
    request("POST /ui/delete?path=note.txt", cookie, "confirm=yes", 303);
    assert!(!file.exists());
    request("POST /sign-out", cookie, "", 303);
    request("GET /api/tree", cookie, "", 401);
    assert!(request("GET /", cookie, "", 200).contains("/login"));
}
