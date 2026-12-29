//! The assembled relay started in this process on port 0: serving, stopping, start failures, TLS with no ALPN list, the router's order, and the authentication of the desktop and hook legs.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_relay::config::Config;
use mixdog_relay::logline;
use mixdog_relay::server::{RunningRelay, spawn};
use mixdog_rt::LaneTokens;
use mixdog_rt::time::timeout;
use mixdog_testkit as testkit;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

mod support;
use support::nothing_listens_on;

const SECRET: &str = "0123456789abcdef";
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

fn tokens() -> LaneTokens {
    mixdog_rt::testing::tokens()
}

fn config(dir: &Path) -> Config {
    Config {
        port: 0.0,
        data_dir: dir.join("data").to_string_lossy().into_owned(),
        renderer_dir: String::new(),
        renderer_releases_dir: String::new(),
        tls_cert: String::new(),
        tls_key: String::new(),
        page_host: String::new(),
        env: BTreeMap::new(),
        install_dir: dir.to_path_buf(),
    }
}

async fn started(dir: &TempDir) -> RunningRelay {
    testkit::create_dir_all(dir.path().join("data"));
    spawn(&config(dir.path()), tokens()).await.expect("the relay starts")
}

/// What the relay wrote back to `request` until it closed the connection (or said nothing for five seconds).
async fn exchange(port: u16, request: &str) -> String {
    let mut stream = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).into_owned()
}

fn status_of(answer: &str) -> &str {
    answer.lines().next().unwrap_or("")
}

fn get(path: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: relay.test\r\nConnection: close\r\n\r\n")
}

fn upgrade(path: &str, authorization: Option<String>) -> String {
    let authorization = authorization.map(|value| format!("Authorization: {value}\r\n")).unwrap_or_default();
    format!(
        "GET {path} HTTP/1.1\r\nHost: relay.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {KEY}\r\n{authorization}\r\n"
    )
}

fn basic(device_id: &str, secret: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{device_id}:{secret}")))
}

fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[tokio::test]
async fn the_relay_starts_on_port_zero_serves_and_stops() {
    let dir = TempDir::new().unwrap();
    let relay = started(&dir).await;
    assert_ne!(relay.port, 0, "the port the system chose is reported");
    let line = logline::listening(config(dir.path()).scheme(), relay.port, "");
    assert_eq!(line.text, format!("[relay] http listening on :{} (renderer: none)", relay.port));
    assert_eq!(status_of(&exchange(relay.port, &get("/healthz")).await), "HTTP/1.1 200 OK");
    relay.close().await;
    // Closing twice does nothing the second time, and nothing listens any more.
    relay.close().await;
    assert!(nothing_listens_on(relay.port).await);
}

#[tokio::test]
async fn a_malformed_devices_file_refuses_the_start() {
    let dir = TempDir::new().unwrap();
    testkit::create_dir_all(dir.path().join("data"));
    testkit::write(dir.path().join("data").join("devices.json"), "{ not json");
    let message = spawn(&config(dir.path()), tokens()).await.err().expect("the store refuses the file");
    assert!(!message.is_empty());
}

#[tokio::test]
async fn an_unknown_upgrade_path_is_a_destroyed_socket_and_a_leg_without_credentials_is_refused() {
    let dir = TempDir::new().unwrap();
    let relay = started(&dir).await;
    let port = relay.port;
    assert_eq!(exchange(port, &upgrade("/nope", None)).await, "", "nothing is written before the socket is destroyed");
    // An absolute-form target upgrades by its path.
    assert_eq!(exchange(port, &upgrade("http://relay.test/elsewhere", None)).await, "");
    let refusal = "HTTP/1.1 401 Unauthorized\r\nConnection: close\r\n\r\n";
    assert_eq!(exchange(port, &upgrade("/desktop", None)).await, refusal);
    assert_eq!(exchange(port, &upgrade("/hookleg", None)).await, refusal);
    // A secret shorter than sixteen characters is refused before any limiter is charged.
    assert_eq!(exchange(port, &upgrade("/desktop", Some(basic(&uuid(), "short")))).await, refusal);
    relay.close().await;
}

#[tokio::test]
async fn a_new_device_is_registered_by_its_first_dial_and_the_relay_closes_with_the_leg_open() {
    let dir = TempDir::new().unwrap();
    let relay = started(&dir).await;
    let device = uuid();
    let mut stream = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, relay.port)).await.unwrap();
    stream.write_all(upgrade("/desktop", Some(basic(&device, SECRET))).as_bytes()).await.unwrap();
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        match timeout(Duration::from_secs(5), stream.read(&mut chunk)).await {
            Ok(Ok(read)) if read > 0 => head.extend_from_slice(&chunk[..read]),
            other => panic!("the upgrade was not answered: {other:?}"),
        }
    }
    assert_eq!(status_of(&String::from_utf8_lossy(&head)), "HTTP/1.1 101 Switching Protocols");
    assert!(relay.store().is_known(&device), "trust on first use bound the id");
    // The leg is still open: close() terminates it and returns.
    assert!(timeout(Duration::from_secs(10), relay.close()).await.is_ok(), "close() resolved");
}

/// systemd stops the relay of a deploy with SIGTERM. A phone that connected within the hour of its stored time is only in memory then.
#[cfg(unix)]
#[tokio::test]
async fn a_sigterm_saves_when_a_phone_was_last_seen_and_ends_the_process_in_order() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    const PHONE: &str = "bbbbbbbb";
    const PHONE_TOKEN: &str = "fedcba9876543210";
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("data");
    testkit::create_dir_all(&data);
    let devices = data.join("devices.json");
    let device = uuid();
    let stored = mixdog_relay::rate_limit::now_ms() - 60_000;
    let row = serde_json::json!({
        "secretHash": mixdog_relay::store::sha256_hex(SECRET),
        "clients": { PHONE: { "tokenHash": mixdog_relay::store::sha256_hex(PHONE_TOKEN), "createdAt": stored, "lastSeenAt": stored } },
    });
    testkit::write(&devices, serde_json::json!({ device.as_str(): row }).to_string());

    let mut relay = tokio::process::Command::new(mixdog_testkit::bin_exe!("mixdog-relay"))
        .env("PORT", "0")
        .env("DATA_DIR", &data)
        .env_remove("RENDERER_DIR")
        .env_remove("RENDERER_RELEASES_DIR")
        .env_remove("TLS_CERT")
        .env_remove("TLS_KEY")
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("the relay starts");
    let mut lines = BufReader::new(relay.stdout.take().unwrap()).lines();
    let port: u16 = loop {
        let line = timeout(Duration::from_secs(30), lines.next_line()).await.expect("the relay listens").unwrap().expect("the relay is running");
        if let Some((_, rest)) = line.split_once("listening on :") {
            break rest.split(' ').next().unwrap().parse().unwrap();
        }
    };
    let phone = upgrade(&format!("/ws?token={PHONE_TOKEN}&hold=1"), None).replacen("\r\n", "\r\nOrigin: http://relay.test\r\n", 1);
    let mut stream = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await.unwrap();
    stream.write_all(phone.as_bytes()).await.unwrap();
    let mut head = [0u8; 12];
    timeout(Duration::from_secs(5), stream.read_exact(&mut head)).await.expect("the upgrade is answered").unwrap();
    assert_eq!(&head, b"HTTP/1.1 101");

    // SAFETY: a signal to the child this test started and has not reaped.
    assert_eq!(unsafe { libc::kill(relay.id().unwrap() as libc::pid_t, libc::SIGTERM) }, 0);
    let status = timeout(Duration::from_secs(10), relay.wait()).await.expect("the relay ends with a phone attached").unwrap();
    assert!(status.success(), "{status}");
    let saved: serde_json::Value = serde_json::from_str(&testkit::read_string(&devices)).unwrap();
    let seen = saved[device.as_str()]["clients"][PHONE]["lastSeenAt"].as_i64().unwrap();
    assert!(seen > stored, "the last connection is in the file: {seen} after {stored}");
}

#[tokio::test]
async fn a_wrong_secret_for_a_known_device_id_is_charged_and_then_refused() {
    let dir = TempDir::new().unwrap();
    let relay = started(&dir).await;
    let device = uuid();
    assert!(relay.store().authenticate(&device, SECRET).await);
    let request = upgrade("/desktop", Some(basic(&device, "wrong-secret-value")));
    let (mut status, mut unauthorized) = (String::new(), 0);
    for _ in 0..80 {
        status = status_of(&exchange(relay.port, &request).await).to_owned();
        if status == "HTTP/1.1 429 Too Many Requests" {
            break;
        }
        if status == "HTTP/1.1 401 Unauthorized" {
            unauthorized += 1;
        }
    }
    // A registered id must not be a free oracle: every guess is charged like any other unauthenticated attempt, and the bucket runs out.
    assert_eq!(status, "HTTP/1.1 429 Too Many Requests");
    assert!(unauthorized > 0);
    relay.close().await;
}
