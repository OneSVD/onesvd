//! Test web write permissions through the same HTTP routes used by browsers.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::Path,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(10);
const TOKEN: &str = "Authorization: Bearer local-test\r\n";
const LOCK: &str = "POST /api/web-lock";
const UNLOCK: &str = "POST /api/web-unlock";
const PASSWORD: &str = r#"{"password":"Café-書類-lock"}"#;
const OTHER: &str = r#"{"password":"another-password"}"#;
const UPLOAD: &str = r#"{"name":"new.txt","size":3,"key":"browser"}"#;
const SELECTION: &str = r#"{"paths":["original.txt"]}"#;

struct Server {
    child: Child,
    addr: SocketAddr,
}

enum Access {
    NoToken,
    Token,
    TokenAndUploadKey,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Reply {
    headers: String,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }

    fn cookie(&self) -> String {
        let value = self
            .headers
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, value)| {
                name.eq_ignore_ascii_case("set-cookie")
                    && value.trim().starts_with("onesvd_session=")
            })
            .expect("missing browser session")
            .1
            .trim();
        format!("Cookie: {}\r\n", value.split(';').next().unwrap())
    }
}

impl Server {
    fn start(tmp: &Path, access: Access) -> Self {
        let addr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_onesvd-rust"));
        cmd.current_dir(tmp)
            .args(["serve", "--port", &addr.port().to_string()])
            .arg(tmp.join("vault"))
            .env_remove("ONESVD_TOKEN")
            .env_remove("ONESVD_TOKEN_SHA256")
            .env_remove("ONESVD_UPLOAD_LOCK")
            .env("ONESVD_CACHE_DIR", tmp.join("cache"))
            .env("ONESVD_MIN_FREE_BYTES", "0")
            .env("ONESVD_QUOTA_BYTES", "0");
        let sign_in = !matches!(access, Access::NoToken);
        if sign_in {
            cmd.env("ONESVD_TOKEN", "local-test");
        }
        if matches!(access, Access::TokenAndUploadKey) {
            cmd.env(
                "ONESVD_UPLOAD_LOCK",
                hex::encode(Sha256::digest(b"environment-key")),
            );
        }
        let mut server = Self {
            child: cmd.spawn().unwrap(),
            addr,
        };
        let deadline = Instant::now() + TIMEOUT;
        while TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_err() {
            assert!(server.child.try_wait().unwrap().is_none());
            assert!(Instant::now() < deadline, "server startup timed out");
            thread::sleep(Duration::from_millis(25));
        }
        server.call("GET /api/tree", if sign_in { TOKEN } else { "" }, "", 200);
        server
    }

    fn call(&self, route: &str, auth: &str, body: &str, expected: u16) -> Reply {
        let addr = self.addr;
        let mut conn = TcpStream::connect_timeout(&addr, TIMEOUT).unwrap();
        conn.set_read_timeout(Some(TIMEOUT)).unwrap();
        conn.set_write_timeout(Some(TIMEOUT)).unwrap();
        let mime = if route.starts_with("POST /ui/upload") {
            "multipart/form-data; boundary=test"
        } else if route.starts_with("POST /ui/") {
            "application/x-www-form-urlencoded"
        } else {
            "application/json"
        };
        write!(
            conn,
            "{route} HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\n\
            Connection: close\r\n{auth}Content-Type: {mime}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut data = Vec::new();
        conn.read_to_end(&mut data).unwrap();
        let split = data.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let headers = String::from_utf8(data[..split].to_vec()).unwrap();
        assert!(
            headers.starts_with(&format!("HTTP/1.1 {expected} ")),
            "{route} expected {expected}, got {:?}",
            headers.lines().next()
        );
        Reply {
            headers,
            body: data[split + 4..].to_vec(),
        }
    }

    fn read_only(&self, cookie: &str) {
        let state = self.call("GET /api/web-lock", cookie, "", 200).json();
        assert_eq!(state["locked"], true);
        assert_eq!(state["unlocked"], false);
        for (route, body) in [
            ("POST /mkdir?dir=blocked", ""),
            ("POST /delete?path=original.txt", ""),
            ("POST /api/trash", SELECTION),
            ("POST /upload/init", UPLOAD),
            ("POST /ui/mkdir?dir=.", "name=blocked"),
            ("POST /ui/delete?path=original.txt", "confirm=yes"),
            ("POST /ui/upload?dir=.", concat!(
                "--test\r\nContent-Disposition: form-data; name=\"files\"; filename=\"blocked.txt\"\r\n",
                "Content-Type: text/plain\r\n\r\nno\r\n--test--\r\n"
            )),
        ] {
            self.call(route, cookie, body, 403);
        }
        assert_eq!(
            self.call("GET /download?path=original.txt", cookie, "", 200)
                .body,
            b"original"
        );
        assert!(self
            .call("POST /api/zip", cookie, SELECTION, 200)
            .body
            .starts_with(b"PK"));
    }
}

#[test]
fn lock_is_persistent_but_write_access_is_per_session() {
    let tmp = tempfile::tempdir().unwrap();
    let vault = tmp.path().join("vault");
    fs::create_dir(&vault).unwrap();
    fs::write(vault.join("original.txt"), "original").unwrap();
    let server = Server::start(tmp.path(), Access::Token);
    server.call(LOCK, "", PASSWORD, 401);
    let browser = server.call("POST /session", TOKEN, "", 200).cookie();
    let reader = server.call("POST /session", TOKEN, "", 200).cookie();
    assert_ne!(browser, reader);
    assert_eq!(
        server.call("GET /api/web-lock", &browser, "", 200).json()["locked"],
        false
    );
    server.call("POST /mkdir?dir=before", &browser, "", 200);

    let state = server.call(LOCK, &browser, PASSWORD, 200).json();
    assert_eq!(state["locked"], true);
    assert_eq!(state["unlocked"], false);
    server.call(LOCK, &reader, OTHER, 409);
    server.call(UNLOCK, &browser, OTHER, 403);
    server.read_only(&browser);

    let state = server.call(UNLOCK, &browser, PASSWORD, 200).json();
    assert_eq!(state["locked"], true);
    assert_eq!(state["unlocked"], true);
    server.read_only(&reader);
    server.call("POST /mkdir?dir=allowed", &browser, "", 200);
    server.call("POST /delete?path=allowed", &browser, "", 200);
    let transfer = server
        .call("POST /upload/init", &browser, UPLOAD, 200)
        .json();
    let id = transfer["id"].as_str().unwrap();
    let chunk = format!("POST /upload/chunk?id={id}&offset=0");
    let finish = format!("POST /upload/finish?id={id}");
    server.call(&chunk, &reader, "abc", 403);
    server.call(&chunk, &browser, "abc", 200);
    server.call("POST /api/web-relock", &browser, "{}", 200);
    server.call(&finish, &browser, "{}", 403);
    assert!(!vault.join("new.txt").exists());
    server.read_only(&browser);
    drop(server);

    let server = Server::start(tmp.path(), Access::Token);
    server.call(LOCK, TOKEN, OTHER, 409);
    server.read_only(TOKEN);
    let fresh = server.call(UNLOCK, TOKEN, PASSWORD, 200).cookie();
    server.call(&finish, &fresh, "{}", 200);
    assert_eq!(fs::read(vault.join("new.txt")).unwrap(), b"abc");
    server.call("POST /api/trash", &fresh, r#"{"paths":["new.txt"]}"#, 200);
    assert!(!vault.join("new.txt").exists());
    assert!(!vault.join("blocked.txt").exists());
    assert!(!vault.join("blocked").exists());
    assert_eq!(fs::read(vault.join("original.txt")).unwrap(), b"original");
}

#[test]
fn web_lock_survives_restart_and_changes_to_optional_sign_in() {
    let tmp = tempfile::tempdir().unwrap();
    let vault = tmp.path().join("vault");
    fs::create_dir(&vault).unwrap();
    fs::write(vault.join("original.txt"), "original").unwrap();

    // Match the Windows service's pre-created sibling directory while
    // running only a foreground server on a temporary loopback port.
    let root = vault.canonicalize().unwrap();
    let id = hex::encode(&Sha256::digest(root.to_string_lossy().as_bytes())[..8]);
    let stage = tmp.path().join(format!(".onesvd-uploads-{id}"));
    fs::create_dir(&stage).unwrap();
    #[cfg(windows)]
    let verifier = stage.join("web.lock");
    #[cfg(not(windows))]
    let verifier = tmp.path().join(format!(".onesvd-lock-{id}"));

    let server = Server::start(tmp.path(), Access::NoToken);
    server.call("POST /mkdir?dir=before", "", "", 200);
    server.call(LOCK, "", PASSWORD, 200);
    let saved = fs::read_to_string(&verifier).unwrap();
    assert!(saved.starts_with("$argon2id$"));
    server.read_only("");
    server.call(UNLOCK, "", OTHER, 403);
    let browser = server.call(UNLOCK, "", PASSWORD, 200).cookie();
    let upload = server
        .call("POST /upload/init", &browser, UPLOAD, 200)
        .json();
    let id = upload["id"].as_str().unwrap();
    let chunk = format!("POST /upload/chunk?id={id}&offset=0");
    let finish = format!("POST /upload/finish?id={id}");
    server.call(&chunk, "", "abc", 403);
    server.call(&chunk, &browser, "abc", 200);
    server.call(&finish, "", "{}", 403);
    server.call(&finish, &browser, "{}", 200);
    assert_eq!(fs::read(vault.join("new.txt")).unwrap(), b"abc");
    drop(server);

    // Turning on sign-in must keep both protections independent.
    let server = Server::start(tmp.path(), Access::Token);
    server.call("GET /api/tree", "", "", 401);
    server.call(UNLOCK, "", PASSWORD, 401);
    server.read_only(TOKEN);
    drop(server);

    // Clearing the token restores anonymous reads. Neither a previous
    // writable cookie nor an attempt to replace the password grants writes.
    let server = Server::start(tmp.path(), Access::NoToken);
    server.read_only("");
    server.call("POST /delete?path=new.txt", &browser, "", 403);
    server.call(LOCK, "", OTHER, 409);
    let fresh = server.call(UNLOCK, "", PASSWORD, 200).cookie();
    server.call("POST /delete?path=new.txt", &fresh, "", 200);
    server.call("POST /api/web-relock", &fresh, "{}", 200);
    server.call("POST /mkdir?dir=blocked", &fresh, "", 403);
    assert_eq!(fs::read_to_string(verifier).unwrap(), saved);
    assert!(!vault.join("new.txt").exists());
    assert_eq!(fs::read(vault.join("original.txt")).unwrap(), b"original");
}

#[test]
fn configured_password_cannot_be_replaced_by_browser_setup() {
    let tmp = tempfile::tempdir().unwrap();
    let server = Server::start(tmp.path(), Access::TokenAndUploadKey);
    server.call(LOCK, TOKEN, PASSWORD, 409);
    server.call(UNLOCK, TOKEN, PASSWORD, 403);
    server.call("POST /mkdir?dir=denied", TOKEN, "", 403);
    let key = format!("{TOKEN}X-Upload-Key: environment-key\r\n");
    server.call("POST /mkdir?dir=legacy", &key, "", 200);
    let browser = server
        .call(UNLOCK, TOKEN, r#"{"password":"environment-key"}"#, 200)
        .cookie();
    server.call("POST /mkdir?dir=browser", &browser, "", 200);
}
