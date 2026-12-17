//! Exercise the live watcher and its persisted per-vault verification schedule.
use serde_json::{json, Value};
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
const READ: &str = "Authorization: Bearer test\r\n";
const WRITE: &str = "Authorization: Bearer test\r\nX-Upload-Key: lock\r\n";
const SCHEDULE: &str = "POST /api/integrity/schedule";

struct Server {
    child: Child,
    addr: SocketAddr,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start(tmp: &Path, vault: &str, default_interval: u64) -> Self {
        let addr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_onesvd-rust"))
            .current_dir(tmp)
            .args(["serve", "--port", &addr.port().to_string()])
            .arg(tmp.join(vault))
            .env("ONESVD_TOKEN", "test")
            .env_remove("ONESVD_TOKEN_SHA256")
            .env("ONESVD_UPLOAD_LOCK", hex::encode(Sha256::digest(b"lock")))
            .env("ONESVD_VERIFY_INTERVAL_SECS", default_interval.to_string())
            .env("ONESVD_CACHE_DIR", tmp.join("cache"))
            .spawn()
            .unwrap();
        let mut server = Self { child, addr };
        let deadline = Instant::now() + TIMEOUT;
        while TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_err() {
            assert!(server.child.try_wait().unwrap().is_none());
            assert!(Instant::now() < deadline, "server startup timed out");
            thread::sleep(Duration::from_millis(25));
        }
        server.request("GET /api/tree", READ, "", &[200]); // Wait for the initial scan.
        server
    }

    fn request(&self, route: &str, headers: &str, data: &str, expected: &[u16]) -> Value {
        let mut socket = TcpStream::connect_timeout(&self.addr, TIMEOUT).unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(TIMEOUT)).unwrap();
        write!(
            socket,
            "{route} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
             {headers}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{data}",
            self.addr,
            data.len()
        )
        .unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        let code: u16 = head
            .split_ascii_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        assert!(expected.contains(&code), "{route} {data}: {response}");
        if code == 200 {
            serde_json::from_str(body).unwrap()
        } else {
            Value::Null
        }
    }

    fn summary(&self) -> Value {
        self.request("GET /api/integrity", READ, "", &[200])["summary"].take()
    }

    fn schedule(&self, interval: Value) -> Value {
        let body = json!({"interval": interval}).to_string();
        self.request(SCHEDULE, WRITE, &body, &[200])
    }
}

#[test]
fn schedule_is_protected_vault_specific_persistent_and_live() {
    let temp = tempfile::tempdir().unwrap();
    let tmp = temp.path();
    fs::create_dir(tmp.join("vault")).unwrap();
    fs::write(tmp.join("vault/example.txt"), b"contents").unwrap();
    let server = Server::start(tmp, "vault", 3600);
    let original = server.summary();
    assert_eq!(original["interval"], 3600);
    assert_eq!(original["default_interval"], 3600);
    assert_eq!(original["customized"], false);
    server.request(SCHEDULE, "", r#"{"interval":0}"#, &[401]);
    server.request(SCHEDULE, READ, r#"{"interval":0}"#, &[403]);
    for data in [
        "{}",
        r#"{"interval":-1}"#,
        r#"{"interval":1.5}"#,
        r#"{"interval":31536001}"#,
    ] {
        server.request(SCHEDULE, WRITE, data, &[400, 422]);
    }
    assert_eq!(server.summary()["customized"], false);
    assert_eq!(server.schedule(json!(0))["next"], 0);
    drop(server);

    // A second vault under the same cache directory must keep its own defaults.
    let other = Server::start(tmp, "other", 3600);
    assert_eq!(other.summary()["interval"], 3600);
    drop(other);

    let server = Server::start(tmp, "vault", 7200);
    let off = server.summary();
    assert_eq!(off["default_interval"], 7200);
    assert_eq!(off["customized"], true);
    assert_eq!(off["interval"], 0);
    assert_eq!(off["next"], 0);

    // Changing the interval must wake the idle watcher without any file writes.
    let before = off["verified"].as_u64().unwrap();
    let active = server.schedule(json!(1));
    assert_eq!(active["interval"], 1);
    assert!(active["next"].as_u64().unwrap() > 0);
    let deadline = Instant::now() + TIMEOUT;
    while server.summary()["verified"].as_u64().unwrap() <= before {
        assert!(Instant::now() < deadline, "scheduled check did not run");
        thread::sleep(Duration::from_millis(100));
    }
    let reset = server.schedule(Value::Null);
    assert_eq!(reset["interval"], 7200);
    assert_eq!(reset["customized"], false);
    drop(server);

    let server = Server::start(tmp, "vault", 1234);
    assert_eq!(server.summary()["interval"], 1234);
}
