use super::*;
use std::{
    net::{Ipv4Addr, SocketAddr},
    process::Command,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

async fn request(addr: SocketAddr, host: SocketAddr, route: &str, headers: &str) -> String {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request = format!("{route} HTTP/1.1\r\nHost: {host}\r\n{headers}Connection: close\r\nContent-Length: 0\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        reply
    }).await.unwrap()
}

#[tokio::test]
async fn two_listeners_share_a_vault_but_check_their_own_host() {
    // Isolate the token from parallel tests. Use two ephemeral loopback ports
    // to exercise the actual service router without publishing a test vault.
    if std::env::var_os("ONESVD_TEST_LISTENERS").is_none() {
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "web::listener_tests::two_listeners_share_a_vault_but_check_their_own_host",
            ])
            .env("ONESVD_TEST_LISTENERS", "1")
            .env("ONESVD_TOKEN", "test-access")
            .env_remove("ONESVD_TOKEN_SHA256")
            .env_remove("ONESVD_UPLOAD_LOCK")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let shared = Shared::start(root.clone(), 1).unwrap();
    let router = server_router(root, shared).unwrap();
    let bind = || async {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let net = network::Network::new(Ipv4Addr::LOCALHOST, addr.port(), None, true).unwrap();
        let task = tokio::spawn(serve_listener(listener, listener_app(&router, net)));
        (addr, task)
    };
    let (a, first) = bind().await;
    let (b, second) = bind().await;
    for addr in [a, b] {
        assert!(request(addr, addr, "GET /api/tree", "")
            .await
            .starts_with("HTTP/1.1 401"));
    }
    assert!(request(b, a, "GET /health", "")
        .await
        .starts_with("HTTP/1.1 403"));
    let reply = request(
        a,
        a,
        "POST /session",
        "Authorization: Bearer test-access\r\n",
    )
    .await;
    let cookie = reply
        .lines()
        .find_map(|l| l.strip_prefix("set-cookie: "))
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let auth = format!("Cookie: {cookie}\r\n");
    assert!(request(b, b, "GET /api/tree", &auth)
        .await
        .starts_with("HTTP/1.1 200"));
    assert!(request(b, b, "POST /logout", &auth)
        .await
        .starts_with("HTTP/1.1 200"));
    second.abort();
    assert!(request(a, a, "GET /api/tree", &auth)
        .await
        .starts_with("HTTP/1.1 401"));
    first.abort();
}
