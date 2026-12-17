//! Exercise the actual HTTP API with fresh processes sharing one staging directory.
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
const TOKEN: &str = "Authorization: Bearer test\r\n";
const WRITE: &str = "Authorization: Bearer test\r\nX-Upload-Key: lock\r\n";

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
    fn start(tmp: &Path) -> Self {
        Self::limits(tmp, 0, 0, 0)
    }

    fn limits(tmp: &Path, quota: u64, headroom: u64, ttl: u64) -> Self {
        let addr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_onesvd-rust"))
            .current_dir(tmp)
            .args(["serve", "--port", &addr.port().to_string()])
            .arg(tmp.join("vault"))
            .env("ONESVD_TOKEN", "test")
            .env("ONESVD_UPLOAD_LOCK", hex::encode(Sha256::digest(b"lock")))
            .env("ONESVD_QUOTA_BYTES", quota.to_string())
            .env("ONESVD_MIN_FREE_BYTES", headroom.to_string())
            .env("ONESVD_UPLOAD_TTL_SECS", ttl.to_string())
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
        server
    }

    fn call(&self, path: &str, headers: &str, data: &str, expected: u16) -> Value {
        let method = if path.starts_with("status") || path.starts_with("/api/") {
            "GET"
        } else {
            "POST"
        };
        let mut socket = TcpStream::connect_timeout(&self.addr, TIMEOUT).unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(TIMEOUT)).unwrap();
        let content = if path == "/upload" {
            "multipart/form-data; boundary=boundary"
        } else {
            "application/json"
        };
        let route = if path.starts_with('/') {
            path.to_owned()
        } else {
            format!("/upload/{path}")
        };
        write!(
            socket,
            "{method} {route} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
             {headers}Content-Type: {content}\r\nContent-Length: {}\r\n\r\n{data}",
            self.addr,
            data.len()
        )
        .unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        let status = response
            .split_ascii_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();
        assert!(
            status == expected || (expected == 0 && matches!(status, 200 | 507)),
            "{path}: {response}"
        );
        let (_, body) = response.split_once("\r\n\r\n").unwrap();
        if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(body).unwrap()
        }
    }

    fn post(&self, path: &str, data: &str, expected: u16) -> Value {
        self.call(path, WRITE, data, expected)
    }

    fn disk(&self) -> Value {
        let status = self.call("/api/status", TOKEN, "", 200);
        status
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["kind"] == "disk")
            .unwrap()["disk"]
            .clone()
    }
}

#[test]
fn committed_offsets_and_finish_survive_restarts() {
    let temp = tempfile::tempdir().unwrap();
    let tmp = temp.path();
    let server = Server::start(tmp);
    let meta = r#"{"key":"test","dir":"nested","name":"sample.txt","size":6}"#;
    server.call("init", "", meta, 401);
    server.call("init", TOKEN, meta, 403);
    let initial = server.post("init", meta, 200);
    let id = initial["id"].as_str().unwrap();
    let chunk = |n: u64| format!("chunk?id={id}&offset={n}");
    let status = format!("status?id={id}");
    let finish = format!("finish?id={id}");
    assert_eq!(initial["received"], 0);
    server.call(&status, "", "", 401);
    server.call(&chunk(0), TOKEN, "abc", 403);
    let corrupt = format!("{WRITE}X-Chunk-Sha256: wrong\r\n");
    server.call(&chunk(0), &corrupt, "abc", 422);
    assert_eq!(server.post(&chunk(1), "abc", 409)["received"], 0);
    assert_eq!(server.post(&chunk(0), "abc", 200)["received"], 3);
    assert_eq!(server.post(&chunk(0), "abc", 409)["received"], 3);
    server.post(&chunk(3), "", 400);
    server.post(&chunk(3), "defg", 400);
    server.post(&finish, "{}", 422);
    let target = tmp.join("vault/nested/sample.txt");
    assert!(!target.exists());
    drop(server);

    // Simulate a process that wrote the bytes but exited before checkpointing.
    let staging = fs::read_dir(tmp)
        .unwrap()
        .flatten()
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".onesvd-uploads-")
        })
        .unwrap()
        .path();
    let part = staging.join(format!("{id}.part"));
    fs::OpenOptions::new()
        .append(true)
        .open(&part)
        .unwrap()
        .write_all(b"xx")
        .unwrap();
    let server = Server::start(tmp);
    assert_eq!(server.call(&status, TOKEN, "", 200)["received"], 3);
    let disk = server.disk();
    assert_eq!(disk["partial"], 3);
    assert_eq!(disk["reserved"], 3);
    assert_eq!(server.post("init", meta, 200)["received"], 3);
    let valid = format!(
        "{WRITE}X-Chunk-Sha256: {}\r\n",
        hex::encode(Sha256::digest(b"def"))
    );
    server.call(&chunk(3), &valid, "def", 200);
    server.post(&finish, r#"{"expectedSha":"bad"}"#, 422);
    assert!(!target.exists());
    let digest = hex::encode(Sha256::digest(b"abcdef"));
    let done = server.post(&finish, &json!({"expectedSha":digest}).to_string(), 200);
    assert_eq!(done["sha256"], digest);
    assert_eq!(done["complete"], true);
    let disk = server.disk();
    assert_eq!(disk["upload_hashed_bytes"], 3);
    assert_eq!(disk["resume_hashed_bytes"], 3);
    assert_eq!(disk["reserved"], 0);
    assert_eq!(disk["partial"], 0);
    assert_eq!(fs::read(&target).unwrap(), b"abcdef");
    assert!(!part.exists());
    drop(server);

    // A retry of a lost finish response must not overwrite a newer local edit.
    fs::write(&target, "later").unwrap();
    let server = Server::start(tmp);
    assert_eq!(server.post(&finish, "{}", 200), done);
    assert_eq!(server.post("init", meta, 200), done);
    assert_eq!(server.call(&status, TOKEN, "", 200), done);
    assert_eq!(fs::read(&target).unwrap(), b"later");
}

#[test]
fn independent_transfers_conflicts_empty_files_and_cancel() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::start(temp.path());
    let vault = temp.path().join("vault");
    let target = vault.join("original");
    fs::write(&target, "keep").unwrap();
    let init = |key| {
        let meta = json!({"key":key,"dir":".","name":"original","size":0});
        server.post("init", &meta.to_string(), 200)["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = init("first");
    let second = init("second");
    assert_ne!(first, second);
    let finish = format!("finish?id={first}");
    let conflict = server.post(&finish, "{}", 409);
    assert_eq!(fs::read(&target).unwrap(), b"keep");
    server.post(&finish, r#"{"name":"../outside"}"#, 400);
    let renamed = server.post(&finish, r#"{"name":"copy"}"#, 200);
    assert_eq!(renamed["name"], "copy");
    assert_eq!(renamed["sha256"], hex::encode(Sha256::digest(b"")));
    assert_eq!(server.post(&finish, "{}", 200), renamed);
    assert!(fs::read(vault.join("copy")).unwrap().is_empty());

    let finish = format!("finish?id={second}");
    let replace = |response: &Value| json!({"replace":response["revision"]}).to_string();
    let stale = server.post(&finish, &replace(&conflict), 409);
    fs::rename(&target, vault.join("old")).unwrap();
    fs::write(&target, "newer").unwrap();
    let current = server.post(&finish, &replace(&stale), 409);
    assert_eq!(fs::read(&target).unwrap(), b"newer");
    if current["revision"].is_string() {
        server.post(&finish, &replace(&current), 200);
        assert!(fs::read(&target).unwrap().is_empty());
    }
    let third = init("third");
    let cancel = format!("cancel?id={third}");
    let status = format!("status?id={third}");
    server.call(&cancel, TOKEN, "", 403);
    server.call(&status, TOKEN, "", 200);
    server.post(&cancel, "", 200);
    server.post(&cancel, "", 200);
    server.call(&status, TOKEN, "", 404);
    server.post(&format!("finish?id={third}"), "{}", 404);
    server.post("cancel?id=../vault", "", 400);
    assert_eq!(fs::read(vault.join("old")).unwrap(), b"keep");
}

#[test]
fn quota_reservations_are_atomic_persistent_and_released_on_cancel() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::limits(temp.path(), 8, 0, 0);
    let race = |name: &str| {
        let data = json!({"key":name,"name":name,"size":6}).to_string();
        server.post("init", &data, 0)
    };
    let (a, b) = thread::scope(|scope| {
        let first = scope.spawn(|| race("a"));
        let second = race("b");
        (first.join().unwrap(), second)
    });
    assert_ne!(a["id"].is_string(), b["id"].is_string());
    let winner = if a["id"].is_string() { a } else { b };
    let id = winner["id"].as_str().unwrap();
    server.post(&format!("chunk?id={id}&offset=0"), "abc", 200);
    let disk = server.disk();
    assert_eq!(disk["uploads"], 1);
    assert_eq!(disk["partial"], 3);
    assert_eq!(disk["reserved"], 3);
    assert_eq!(disk["used"], 3);
    assert_eq!(disk["free"], 2);
    drop(server);
    let server = Server::limits(temp.path(), 8, 0, 0);
    let another = r#"{"key":"other","name":"other","size":3}"#;
    server.post("init", another, 507);
    server.post(&format!("cancel?id={id}"), "", 200);
    assert_eq!(server.disk()["free"], 8);
    server.post("init", another, 200);
    assert_eq!(server.disk()["reserved"], 3);
}

#[test]
fn duplicate_contents_in_two_folders_consume_two_claims_and_hash_once_each() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::limits(temp.path(), 12, 0, 0);
    let init = |dir: &str| json!({"key":"same","dir":dir,"name":"same","size":6}).to_string();
    for dir in ["a", "b"] {
        let meta = init(dir);
        let started = server.post("init", &meta, 200);
        let id = started["id"].as_str().unwrap();
        let chunk = |offset| format!("chunk?id={id}&offset={offset}");
        server.post(&chunk(0), "abc", 200);
        server.post(&chunk(0), "abc", 409);
        assert_eq!(server.post("init", &meta, 200)["received"], 3);
        server.post(&chunk(3), "def", 200);
        let finish = format!("finish?id={id}");
        let done = server.post(&finish, "{}", 200);
        assert_eq!(done["sha256"], hex::encode(Sha256::digest(b"abcdef")));
        assert_eq!(server.post(&finish, "{}", 200), done);
        assert_eq!(
            fs::read(temp.path().join("vault").join(dir).join("same")).unwrap(),
            b"abcdef"
        );
    }
    // The watcher may still be in its debounce window.
    server.post("init", &init("c"), 507);
    let disk = server.disk();
    assert_eq!(disk["upload_hashed_bytes"], 12);
    assert_eq!(disk["resume_hashed_bytes"], 0);
    assert_eq!(disk["vault"], 12);
    assert_eq!(disk["uploads"], 0);
    assert_eq!(disk["free"], 0);
}

#[test]
fn disk_floor_and_multipart_quota_are_enforced() {
    let temp = tempfile::tempdir().unwrap();
    let meta = r#"{"key":"one","name":"one","size":1}"#;
    let form = concat!(
        "--boundary\r\n",
        "Content-Disposition: form-data; name=\"files\"; filename=\"file\"\r\n",
        "Content-Type: text/plain\r\n\r\nhello\r\n--boundary--\r\n"
    );
    let server = Server::limits(temp.path(), 0, u64::MAX, 0);
    server.post("init", meta, 507);
    server.post("/upload", form, 507);
    assert_eq!(server.disk()["uploads"], 0);
    drop(server);
    let server = Server::limits(temp.path(), 4, 0, 0);
    server.post("/upload", form, 507);
    assert!(!temp.path().join("vault/file").exists());
    assert_eq!(server.disk()["reserved"], 0);
    drop(server);
    let server = Server::limits(temp.path(), 5, 0, 0);
    server.post("/upload", form, 200);
    server.post("init", meta, 507);
    assert_eq!(server.disk()["upload_hashed_bytes"], 5);
}

#[test]
fn restart_discards_only_expired_managed_partials_and_rejects_stale_prefixes() {
    let temp = tempfile::tempdir().unwrap();
    let tmp = temp.path();
    let server = Server::start(tmp);
    let start = |name: &str| {
        let meta = json!({"key":name,"name":name,"size":6}).to_string();
        let id = server.post("init", &meta, 200)["id"]
            .as_str()
            .unwrap()
            .to_owned();
        server.post(&format!("chunk?id={id}&offset=0"), "abc", 200);
        id
    };
    let managed = start("expire");
    let keep = start("keep");
    let renewed = start("renewed");
    let damaged = start("damaged");
    drop(server);
    let stage = fs::read_dir(tmp)
        .unwrap()
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".onesvd-uploads-")
        })
        .unwrap()
        .path();
    let legacy = stage.join(format!("{keep}.json"));
    let mut info: Value = serde_json::from_slice(&fs::read(&legacy).unwrap()).unwrap();
    info.as_object_mut().unwrap().remove("managed");
    fs::write(&legacy, info.to_string()).unwrap();
    let unrelated = stage.join("other.txt");
    fs::write(&unrelated, "keep").unwrap();
    for id in [&managed, &keep, &renewed] {
        for ext in ["part", "json"] {
            fs::OpenOptions::new()
                .write(true)
                .open(stage.join(format!("{id}.{ext}")))
                .unwrap()
                .set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 86400))
                .unwrap();
        }
    }
    fs::write(stage.join(format!("{damaged}.part")), "xyz").unwrap();
    let server = Server::start(tmp);
    assert_eq!(server.disk()["uploads"], 4);
    drop(server);
    let server = Server::limits(tmp, 0, 0, 3 * 86400);
    server.call(&format!("status?id={renewed}"), TOKEN, "", 200);
    drop(server);
    let server = Server::limits(tmp, 0, 0, 86400);
    server.call(&format!("status?id={managed}"), TOKEN, "", 404);
    server.call(&format!("status?id={keep}"), TOKEN, "", 200);
    server.call(&format!("status?id={renewed}"), TOKEN, "", 200);
    server.post(&format!("chunk?id={damaged}&offset=3"), "def", 422);
    assert_eq!(server.disk()["uploads"], 3);
    assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
}
