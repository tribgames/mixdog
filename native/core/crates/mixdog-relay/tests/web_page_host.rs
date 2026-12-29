//! The page host (`docs/remote-web-page.md` §6): the assembled relay behind TLS with and without `PAGE_HOST`, and what its two names answer.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_relay::config::Config;
use mixdog_relay::server::{RunningRelay, spawn};
use mixdog_relay::store::sha256_hex;
use mixdog_relay::tools::verify_release::{Options, verify_release};
use mixdog_relay::web::readiness::inspect_renderer;
use mixdog_rt::time::timeout;
use mixdog_testkit as testkit;
use rustls::pki_types::{CertificateDer, ServerName};
use serde_json::json;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const MAIN: &str = "relay.test";
const PAGE: &str = "page.relay.test";
const DEVICE: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const SECRET: &str = "0123456789abcdef";
const TOKEN: &str = "fedcba9876543210";
/// The PC of a neighbour, with a phone of its own.
const OTHER: &str = "11111111-2222-3333-4444-555555555555";
const OTHER_TOKEN: &str = "00112233445566778899";
const FRAMED: &str = "Sec-Fetch-Site: same-site\r\nSec-Fetch-Dest: iframe\r\n";

struct Relay {
    dir: TempDir,
    running: RunningRelay,
    certificate: Vec<u8>,
    /// A name its certificate is for.
    name: String,
}

/// A relay behind a certificate for `names`, with two PCs that have one paired phone each.
async fn relay(page_host: &str, names: &[&str]) -> Relay {
    let dir = TempDir::new().unwrap();
    let issued = rcgen::generate_simple_self_signed(names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>()).unwrap();
    let path = |name: &str| dir.path().join(name);
    testkit::write(path("cert.pem"), issued.cert.pem());
    testkit::write(path("key.pem"), issued.signing_key.serialize_pem());
    testkit::create_dir_all(path("data"));
    let pc = |client: &str, token: &str| json!({ "secretHash": sha256_hex(SECRET), "clients": { client: { "tokenHash": sha256_hex(token), "createdAt": 1, "lastSeenAt": 1 } } });
    let devices = json!({ DEVICE: pc("bbbbbbbb", TOKEN), OTHER: pc("cccccccc", OTHER_TOKEN) });
    testkit::write(path("data").join("devices.json"), devices.to_string());
    renderer(&path("renderer"));
    let text = |name: &str| path(name).to_string_lossy().into_owned();
    let config = Config {
        port: 0.0,
        data_dir: text("data"),
        renderer_dir: text("renderer"),
        renderer_releases_dir: String::new(),
        tls_cert: text("cert.pem"),
        tls_key: text("key.pem"),
        page_host: page_host.to_owned(),
        env: BTreeMap::new(),
        install_dir: dir.path().to_path_buf(),
    };
    let running = spawn(&config, mixdog_rt::testing::tokens()).await.expect("the relay starts");
    Relay { dir, running, certificate: issued.cert.der().to_vec(), name: names[0].to_owned() }
}

fn renderer(root: &Path) {
    testkit::create_dir_all(root);
    let version = "a".repeat(64);
    let head = format!("<meta name=\"mixdog-shell-version\" content=\"{version}\"><meta name=\"mixdog-shell-assets\" content=\"boot.js\">");
    testkit::write(root.join("index.html"), format!("<!doctype html><html><head>{head}</head></html>"));
    testkit::write(root.join("boot.js"), "void 0;");
    testkit::write(root.join("manifest.webmanifest"), r#"{"start_url":"/"}"#);
    testkit::write(root.join("sw.js"), "void 0;");
}

struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    fn all(&self, name: &str) -> Vec<&str> {
        self.head.lines().filter_map(|line| line.split_once(": ")).filter(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value).collect()
    }

    fn one(&self, name: &str) -> &str {
        self.all(name).first().copied().unwrap_or_default()
    }

    /// The `name=value` of each cookie it sets.
    fn cookies(&self) -> Vec<&str> {
        self.all("set-cookie").iter().map(|cookie| cookie.split(';').next().unwrap()).collect()
    }
}

impl Relay {
    /// What the relay wrote back to `line` (`GET /path`) with `headers` and ended by itself; `None` for a socket closed without a word.
    async fn ask(&self, host: &str, line: &str, headers: &str) -> Option<Answer> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from(self.certificate.clone())).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let client = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().unwrap();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(client.with_root_certificates(roots).with_no_client_auth()));
        let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, self.running.port)).await.unwrap();
        let mut stream = connector.connect(ServerName::try_from(self.name.clone()).unwrap(), tcp).await.unwrap();
        // 1.0 closes the connection behind the answer and has no chunks.
        let version = if headers.contains("Upgrade") { "1.1" } else { "1.0" };
        stream.write_all(format!("{line} HTTP/{version}\r\nHost: {host}:8443\r\n{headers}\r\n").as_bytes()).await.unwrap();
        let mut out = Vec::new();
        let _ = timeout(Duration::from_secs(10), stream.read_to_end(&mut out)).await.unwrap_or_else(|_| panic!("{line} is not answered to its end"));
        let text = String::from_utf8_lossy(&out).into_owned();
        let (head, body) = text.split_once("\r\n\r\n")?;
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        Some(Answer { status, head: head.to_owned(), body: body.to_owned() })
    }

    async fn get(&self, host: &str, path: &str, headers: &str) -> Answer {
        self.ask(host, &format!("GET {path}"), headers).await.unwrap_or_else(|| panic!("{path} is answered"))
    }
}

/// Every route of the main host.
const ROUTES: [&str; 14] = [
    "/",
    "/healthz",
    "/readyz",
    "/web-page",
    "/feedback",
    "/hook/x",
    "/pair-code/123456",
    "/app",
    "/connect",
    "/web-push/key",
    "/client/register",
    "/claim",
    "/media/x",
    "/index.html",
];
const UPGRADES: [&str; 3] = ["/ws", "/desktop", "/hookleg"];

fn upgrade(origin: &str) -> String {
    let credential = STANDARD.encode(format!("{DEVICE}:{SECRET}"));
    format!(
        "Origin: {origin}\r\nAuthorization: Basic {credential}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"
    )
}

#[tokio::test]
async fn the_page_host_serves_its_files_to_the_frames_they_are_for_and_nothing_else() {
    let relay = relay(PAGE, &[MAIN, PAGE]).await;
    for path in ROUTES {
        let answer = relay.get("Page.Relay.Test", path, "").await;
        assert_eq!((answer.status, answer.body.as_str()), (404, ""), "{path}");
        assert!(answer.all("set-cookie").is_empty());
    }
    for path in UPGRADES {
        assert!(relay.ask(PAGE, &format!("GET {path}"), &upgrade("https://page.relay.test:8443")).await.is_none(), "{path}");
    }

    let same_origin = "Sec-Fetch-Site: same-origin\r\nSec-Fetch-Dest: iframe\r\n";
    let worker = "Sec-Fetch-Site: same-origin\r\nSec-Fetch-Dest: serviceworker\r\n";
    for (path, headers, status, holds) in [
        ("/__mx/boot.html", FRAMED, 200, "'prepared'"),
        ("/__mx/boot.html", same_origin, 403, ""),
        ("/__mx/boot.html", "", 403, ""),
        ("/__mx/boot.html?x", FRAMED, 403, ""),
        ("/", worker, 200, "addEventListener('fetch'"),
        ("/?x", worker, 404, ""),
        ("/__mx/other", FRAMED, 403, ""),
        ("/__mx/enter/ticket", FRAMED, 200, "'unserved'"),
        ("/page?secret", same_origin, 200, "'unserved'"),
        ("/page?secret", "Sec-Fetch-Dest: document\r\n", 404, ""),
    ] {
        let answer = relay.get(PAGE, path, headers).await;
        assert_eq!(answer.status, status, "{path} {headers}");
        assert!(if holds.is_empty() { answer.body.is_empty() } else { answer.body.contains(holds) }, "{path}: {}", answer.body);
        assert!(!answer.body.contains("__MAIN__") && !answer.body.contains("secret"), "{path}");
        for (name, value) in
            [("cache-control", "no-store"), ("x-content-type-options", "nosniff"), ("referrer-policy", "no-referrer"), ("origin-agent-cluster", "?1")]
        {
            assert_eq!(answer.one(name), value, "{path}");
        }
        let policy = answer.one("content-security-policy");
        let ancestors = match holds {
            "'prepared'" => "frame-ancestors https://relay.test:8443",
            "'unserved'" => "frame-ancestors https://relay.test:8443 https://page.relay.test:8443",
            _ => "frame-ancestors 'none'",
        };
        assert!(policy.ends_with(ancestors), "{path}: {policy}");
    }

    // Answered and closed although the body it announced never came.
    let form = "Content-Type: application/x-www-form-urlencoded\r\nContent-Length: 10000000\r\n";
    assert_eq!(relay.ask(PAGE, "POST /submit", &format!("{same_origin}{form}")).await.unwrap().status, 200);
    relay.running.close().await;
}

#[tokio::test]
async fn the_main_host_refuses_the_page_host_and_lets_only_its_own_frame_it() {
    let relay = relay(PAGE, &[MAIN, PAGE]).await;
    for origin in ["https://page.relay.test:8443", "https://page.relay.test"] {
        for path in ROUTES {
            assert_eq!(relay.get(MAIN, path, &format!("Origin: {origin}\r\n")).await.status, 403, "{path}");
        }
        for path in UPGRADES {
            assert_eq!(relay.get(MAIN, path, &upgrade(origin)).await.status, 403, "{path}");
        }
    }
    let shell = relay.get(MAIN, &format!("/d/{DEVICE}/"), "").await;
    assert_eq!(shell.one("origin-agent-cluster"), "?1");
    assert!(shell.one("content-security-policy").contains("frame-src 'self' https://page.relay.test:8443"), "{}", shell.head);
    let device = format!("mixdog_device={DEVICE}");
    assert_eq!(shell.cookies(), [device.clone(), format!("__Host-{device}")]);
    let twin = shell.all("set-cookie")[1];
    assert!(twin.contains("; Path=/") && twin.contains("; Secure") && !twin.contains("Domain"), "{twin}");
    relay.running.close().await;
}

#[tokio::test]
async fn no_order_of_pages_and_relays_loses_the_cookie_of_a_paired_phone_and_no_neighbour_plants_one() {
    let relay = relay(PAGE, &[MAIN, PAGE]).await;
    // Only a request read as the phone `bbbbbbbb` of DEVICE is answered 200.
    let paired = async |cookies: &str| {
        let body = r#"{"clientId":"bbbbbbbb"}"#;
        let head =
            format!("Origin: https://{MAIN}:8443\r\nCookie: {cookies}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        relay.ask(MAIN, "POST /client/register", &head).await.unwrap().status == 200
    };
    let plain = format!("mixdog_token={TOKEN}; mixdog_device={DEVICE}");
    let twin = format!("__Host-mixdog_device={DEVICE}");
    let shell = relay.get(MAIN, &format!("/d/{DEVICE}/"), "").await;
    assert!(shell.cookies().contains(&twin.as_str()), "an old page too gets the twin, and no other new name");
    let gone = "__Host-mixdog_device=99999999-2222-3333-4444-555555555555";
    for cookies in [
        plain.clone(),
        format!("{plain}; {twin}"),
        format!("{plain}; {gone}"),
        format!("mixdog_token={OTHER_TOKEN}; mixdog_device={OTHER}; {plain}; {twin}"),
        format!("mixdog_token={TOKEN}; mixdog_device={OTHER}; {twin}"),
    ] {
        assert!(paired(&cookies).await, "{cookies}");
    }
    assert!(!paired(&format!("mixdog_token={TOKEN}; __Host-mixdog_device={OTHER}")).await);
    let health = async |cookies: &str| relay.get(MAIN, "/media/healthz", &format!("Cookie: {cookies}\r\n")).await.status;
    assert_eq!((health(&format!("{plain}; {twin}")).await, health(&format!("mixdog_token={OTHER_TOKEN}; {twin}")).await), (503, 401));

    let offer = format!("/web-page?device={DEVICE}");
    let answer = relay.get(MAIN, &offer, "Sec-Fetch-Site: same-origin\r\n").await;
    assert_eq!((answer.status, answer.body.as_str(), answer.one("cache-control")), (200, r#"{"v":1,"host":"page.relay.test"}"#, "no-store"));
    assert!(answer.cookies().contains(&twin.as_str()));
    let planted = format!("Cookie: {plain}\r\n");
    for (path, headers) in [
        (offer.as_str(), format!("Sec-Fetch-Site: same-site\r\nSec-Fetch-Mode: no-cors\r\n{planted}")),
        ("/web-page", format!("Sec-Fetch-Site: same-origin\r\n{planted}")),
        (&format!("/d/{DEVICE}/"), format!("Sec-Fetch-Site: same-site\r\nSec-Fetch-Mode: no-cors\r\n{planted}")),
        ("/boot.js", format!("Sec-Fetch-Site: same-origin\r\n{planted}")),
    ] {
        let answer = relay.get(MAIN, path, &headers).await;
        assert!(answer.status == 200 && !answer.head.contains("__Host-"), "{path}: {}", answer.head);
    }
    relay.running.close().await;
}

#[tokio::test]
async fn without_a_page_host_the_relay_can_serve_nothing_changes() {
    let before = relay("", &[MAIN, PAGE]).await;
    let main_only = relay(PAGE, &[MAIN]).await;
    let page_only = relay(PAGE, &[PAGE, "localhost"]).await;
    let shell = format!("/d/{DEVICE}/");
    let asked = [(MAIN, "/web-page", ""), (MAIN, shell.as_str(), ""), (PAGE, "/healthz", ""), (MAIN, "/healthz", "Origin: https://page.relay.test\r\n")];
    for (host, path, headers) in asked {
        let expected = before.get(host, path, headers).await;
        assert!(expected.all("origin-agent-cluster").is_empty() && !expected.head.contains("__Host-") && !expected.head.contains(PAGE), "{path}");
        assert_ne!(expected.status, 403, "{path}");
        let relays: &[&Relay] = if host == PAGE { &[&page_only, &main_only] } else { &[&main_only] };
        for relay in relays {
            let answer = relay.get(host, path, headers).await;
            assert_eq!((answer.status, answer.cookies()), (expected.status, expected.cookies()), "{path}");
            assert_eq!(answer.one("content-security-policy"), expected.one("content-security-policy"), "{path}");
        }
    }
    for relay in [before, main_only, page_only] {
        relay.running.close().await;
    }
}

#[tokio::test]
async fn a_deployment_with_a_page_host_verifies_as_one() {
    let relay = relay(PAGE, &[MAIN, PAGE]).await;
    let index = inspect_renderer(&relay.dir.path().join("renderer")).unwrap().index_sha256;
    let mut options = Options::new(&format!("https://{MAIN}:{}", relay.running.port), &index);
    options.address = "127.0.0.1".to_owned();
    options.extra_roots = vec![relay.certificate.clone()];
    let verified = verify_release(&options).await.unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(verified.page_host.as_deref(), Some(PAGE));
    assert!(verified.to_line().ends_with(r#""websocket":"gated","pageHost":"page.relay.test"}"#));
    relay.running.close().await;
}
