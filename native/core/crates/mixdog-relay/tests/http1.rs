//! The HTTP/1.1 layer over raw sockets: framing of requests and responses, keep-alive, refusals, hand-off of upgrades,
//! panics, drops, backpressure, TLS, closing. [`EchoHandler`] is a small fixed handler the framing tests talk to.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mixdog_relay::http1::{Handler, HandlerFuture, HeaderValue, Headers, Limits, Request, ResponseWriter, UpgradeRequest, fail_request};
use mixdog_relay::net::{Server, tls};
use mixdog_rt::time::{sleep, timeout};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

mod support;
use support::nothing_listens_on;

// ---- the handler of node-http-echo.mjs ----

#[derive(Default)]
struct EchoHandler {
    events: Arc<Mutex<Vec<String>>>,
    upgrades: Arc<Mutex<Vec<(bool, String)>>>,
}

impl Handler for EchoHandler {
    fn request(&self, request: Request, response: ResponseWriter) -> HandlerFuture {
        Box::pin(route(self.events.clone(), request, response))
    }

    fn upgrade(&self, upgrade: UpgradeRequest) {
        let seen = self.upgrades.clone();
        tokio::spawn(async move {
            let UpgradeRequest { method, url, headers, leftover, encrypted, mut io, .. } = upgrade;
            let text = format!("UPGRADE {method} {url} {} head={}", headers_json(&headers), hex(&leftover));
            seen.lock().unwrap().push((encrypted, text.clone()));
            let _ = io.write_all(text.as_bytes()).await;
            let _ = io.shutdown().await;
        });
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn quote(text: &str) -> String {
    let mut out = String::new();
    mixdog_js::json_quote(text, &mut out);
    out
}

/// `JSON.stringify(request.headers)`.
fn headers_json(headers: &Headers) -> String {
    let entries: Vec<String> = headers
        .iter()
        .map(|(name, value)| {
            let value = match value {
                HeaderValue::One(text) => quote(text),
                HeaderValue::Many(items) => format!("[{}]", items.iter().map(|item| quote(item)).collect::<Vec<_>>().join(",")),
            };
            format!("{}:{value}", quote(name))
        })
        .collect();
    format!("{{{}}}", entries.join(","))
}

async fn route(events: Arc<Mutex<Vec<String>>>, mut request: Request, mut response: ResponseWriter) {
    let pathname = request.url.split('?').next().unwrap_or("").to_owned();
    match pathname.as_str() {
        "/hello" => {
            response.set_header("X-Second", "2").unwrap();
            response.set_header("x-first", "1").unwrap();
            response.set_header("Content-Type", "text/plain; charset=utf-8").unwrap();
            response.set_header("x-second", "3").unwrap();
            response.end(Some(b"hello"));
        }
        "/json" => {
            response.write_head(200, &[("Content-Type", "application/json"), ("Cache-Control", "no-store")]).unwrap();
            response.end(Some(b"{\"ok\":true}"));
        }
        "/json-cl" => {
            response.write_head(200, &[("Content-Type", "application/json"), ("Content-Length", "11")]).unwrap();
            response.end(Some(b"{\"ok\":true}"));
        }
        "/stream" => {
            response.write_head(200, &[("Content-Type", "text/plain")]).unwrap();
            response.write(b"one");
            sleep(Duration::from_millis(30)).await;
            response.write(b"two");
            sleep(Duration::from_millis(30)).await;
            response.end(Some(b"three"));
        }
        "/cookies" => {
            response.set_header_values("Set-Cookie", &["a=1; Path=/", "b=2"]).unwrap();
            response.set_header("Content-Type", "text/plain").unwrap();
            response.end(Some(b"c"));
        }
        "/close" => {
            response.set_header("Connection", "close").unwrap();
            response.end(Some(b"bye"));
        }
        "/keepalive-own" => {
            response.set_header("Keep-Alive", "timeout=9").unwrap();
            response.end(Some(b"k"));
        }
        "/nocontent" => {
            response.write_head(204, &[]).unwrap();
            response.end(None);
        }
        "/notmod" => {
            response.write_head(304, &[("ETag", "\"x\"")]).unwrap();
            response.end(None);
        }
        "/echo" => {
            let json = format!(
                "{{\"method\":{},\"url\":{},\"httpVersion\":{},\"headers\":{}}}",
                quote(&request.method),
                quote(&request.url),
                quote(&request.http_version),
                headers_json(&request.headers)
            );
            response.end(Some(json.as_bytes()));
        }
        "/body" => {
            let mut body = Vec::new();
            loop {
                match request.body.next().await {
                    Some(Ok(chunk)) => body.extend_from_slice(&chunk),
                    Some(Err(_)) => {
                        let mut events = events.lock().unwrap();
                        events.push("body-error".to_owned());
                        events.push("body-aborted".to_owned());
                        return;
                    }
                    None => break,
                }
            }
            let text = format!("len={} body={}", body.len(), String::from_utf8_lossy(&body));
            response.end(Some(text.as_bytes()));
        }
        "/big-destroy" => {
            let mut size = 0;
            while let Some(Ok(chunk)) = request.body.next().await {
                size += chunk.len();
                if size > 10 {
                    response.write_head(413, &[("Content-Type", "text/plain; charset=utf-8")]).unwrap();
                    response.end(Some(b"Payload too large."));
                    response.finished().await;
                    request.destroy();
                    return;
                }
            }
        }
        "/drain-400" => {
            let mut size = 0;
            while let Some(Ok(chunk)) = request.body.next().await {
                size += chunk.len();
            }
            let (status, text) = if size > 10 { (400, "Bad request.") } else { (200, "ok") };
            response.write_head(status, &[("Content-Type", "text/plain; charset=utf-8")]).unwrap();
            response.end(Some(text.as_bytes()));
        }
        "/slow" => {
            sleep(Duration::from_millis(200)).await;
            response.end(Some(b"slow"));
        }
        "/events" => {
            let json = format!("[{}]", events.lock().unwrap().iter().map(|e| quote(e)).collect::<Vec<_>>().join(","));
            response.end(Some(json.as_bytes()));
        }
        _ => {
            response.set_status(404).unwrap();
            response.end(Some(b"nf"));
        }
    }
}

// ---- the byte comparison ----

fn latin1_text(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// One response off a persistent connection, framed by its `Content-Length` or chunks: (head, body). TCP keeps no write
/// boundaries, so the head and body may arrive in any number of reads.
async fn read_framed_response(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let mut received = Vec::new();
    let mut chunk = [0u8; 1024];
    let mut fill = async |received: &mut Vec<u8>| {
        let read = stream.read(&mut chunk).await.unwrap();
        assert!(read > 0, "the connection ended inside a response: {:?}", latin1_text(received));
        received.extend_from_slice(&chunk[..read]);
    };
    let head_end = loop {
        if let Some(at) = received.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        fill(&mut received).await;
    };
    let head = latin1_text(&received[..head_end]);
    let header = |name: &str| {
        head.lines().find_map(|line| line.split_once(':').filter(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim().to_owned()))
    };
    let mut body = Vec::new();
    let mut at = head_end;
    if let Some(length) = header("content-length") {
        let length: usize = length.parse().unwrap();
        while received.len() < head_end + length {
            fill(&mut received).await;
        }
        body.extend_from_slice(&received[head_end..head_end + length]);
    } else if header("transfer-encoding").is_some_and(|coding| coding.eq_ignore_ascii_case("chunked")) {
        loop {
            let line_end = loop {
                if let Some(end) = received[at..].windows(2).position(|w| w == b"\r\n") {
                    break at + end;
                }
                fill(&mut received).await;
            };
            let size = usize::from_str_radix(latin1_text(&received[at..line_end]).split(';').next().unwrap().trim(), 16).unwrap();
            at = line_end + 2;
            while received.len() < at + size + 2 {
                fill(&mut received).await;
            }
            if size == 0 {
                break;
            }
            body.extend_from_slice(&received[at..at + size]);
            at += size + 2;
        }
    }
    (head, body)
}

/// The text with the value of every `Date` header replaced.
fn mask_date(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("\r\nDate: ") {
        let value_start = at + "\r\nDate: ".len();
        out.push_str(&rest[..value_start]);
        out.push_str("<date>");
        let value_end = rest[value_start..].find("\r\n").map_or(rest.len(), |end| value_start + end);
        rest = &rest[value_end..];
    }
    out.push_str(rest);
    out
}

// ---- what a recording cannot show ----

struct Custom<F>(F);

impl<F> Handler for Custom<F>
where
    F: Fn(Request, ResponseWriter) -> HandlerFuture + Send + Sync + 'static,
{
    fn request(&self, request: Request, response: ResponseWriter) -> HandlerFuture {
        (self.0)(request, response)
    }

    fn upgrade(&self, _upgrade: UpgradeRequest) {}
}

async fn serve_with<F>(handler: F) -> (Server, SocketAddr)
where
    F: Fn(Request, ResponseWriter) -> HandlerFuture + Send + Sync + 'static,
{
    let server = Server::start(0, None, Arc::new(Custom(handler)), Limits::default()).await.unwrap();
    let addr = ([127, 0, 0, 1], server.port()).into();
    (server, addr)
}

/// Sends `request` and reads until the server closes the connection.
async fn exchange(addr: SocketAddr, request: &[u8]) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut out = Vec::new();
    let _ = stream.read_to_end(&mut out).await;
    mask_date(&latin1_text(&out))
}

/// Sends `request` and reads `responses` whole responses, whether or not the server keeps the connection open after them.
async fn exchange_open(addr: SocketAddr, request: &[u8], responses: usize) -> String {
    let head_only = request.starts_with(b"HEAD ");
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let (mut at, mut whole) = (0, 0);
        while let Some(end) = response_end(&out[at..], head_only) {
            at += end;
            whole += 1;
        }
        if whole >= responses {
            break;
        }
        let read = stream.read(&mut chunk).await.unwrap_or(0);
        if read == 0 {
            // A response framed by neither a length nor chunks ends with the connection.
            let unframed = out[at..].windows(4).any(|w| w == b"\r\n\r\n");
            assert!(whole + usize::from(unframed) >= responses, "the connection ended after {whole} of {responses} responses: {:?}", latin1_text(&out));
            break;
        }
        out.extend_from_slice(&chunk[..read]);
    }
    mask_date(&latin1_text(&out))
}

/// The length of the first whole response in `bytes`, framed by its status, its `Content-Length` or its chunks; `None` while it
/// is incomplete or framed only by the close. The answer to a `HEAD` request is its head.
pub(crate) fn response_end(bytes: &[u8], head_only: bool) -> Option<usize> {
    let head_end = bytes.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let head = latin1_text(&bytes[..head_end]);
    if head_only || matches!(head.split(' ').nth(1), Some("204" | "304")) {
        return Some(head_end);
    }
    let header = |name: &str| {
        head.lines().find_map(|line| line.split_once(':').filter(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim().to_owned()))
    };
    if let Some(length) = header("content-length") {
        let end = head_end + length.parse::<usize>().ok()?;
        return (bytes.len() >= end).then_some(end);
    }
    if !header("transfer-encoding").is_some_and(|coding| coding.eq_ignore_ascii_case("chunked")) {
        return None;
    }
    let mut at = head_end;
    loop {
        let line_end = at + bytes[at..].windows(2).position(|w| w == b"\r\n")?;
        let size = usize::from_str_radix(latin1_text(&bytes[at..line_end]).split(';').next()?.trim(), 16).ok()?;
        at = line_end + 2 + size + 2;
        if bytes.len() < at {
            return None;
        }
        if size == 0 {
            return Some(at);
        }
    }
}

const GET: &[u8] = b"GET /x HTTP/1.1\r\nHost: h\r\n\r\n";

#[tokio::test]
async fn a_panic_in_a_handler_answers_500_and_the_server_keeps_serving() {
    let (server, addr) = serve_with(|request: Request, mut response: ResponseWriter| -> HandlerFuture {
        Box::pin(async move {
            if request.url == "/boom" {
                panic!("boom");
            }
            response.end(Some(b"fine"));
        })
    })
    .await;
    let text = exchange_open(addr, b"GET /boom HTTP/1.1\r\nHost: h\r\n\r\nGET /ok HTTP/1.1\r\nHost: h\r\n\r\n", 2).await;
    let expected_500 = "HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/plain; charset=utf-8\r\nDate: <date>\r\nConnection: keep-alive\r\nKeep-Alive: timeout=60\r\nTransfer-Encoding: chunked\r\n\r\nf\r\nInternal error.\r\n0\r\n\r\n";
    assert!(text.starts_with(expected_500), "{text:?}");
    assert!(text.ends_with("\r\n\r\nfine"), "{text:?}");
    server.terminate_connections();
}

#[tokio::test]
async fn a_panic_after_the_head_has_gone_closes_the_connection() {
    let (server, addr) = serve_with(|_request: Request, mut response: ResponseWriter| -> HandlerFuture {
        Box::pin(async move {
            response.write_head(200, &[("Content-Type", "text/plain")]).unwrap();
            response.write(b"x");
            panic!("late");
        })
    })
    .await;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(GET).await.unwrap();
    let mut out = Vec::new();
    let read = timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
    assert!(matches!(read, Ok(Ok(_))), "the server closed the connection");
    assert!(latin1_text(&out).starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(!latin1_text(&out).ends_with("0\r\n\r\n"), "the response was cut, not ended");
    server.terminate_connections();
}

#[tokio::test]
async fn a_response_dropped_without_end_closes_the_connection() {
    let (server, addr) = serve_with(|_request: Request, response: ResponseWriter| -> HandlerFuture {
        Box::pin(async move {
            drop(response);
        })
    })
    .await;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(GET).await.unwrap();
    let mut out = Vec::new();
    assert!(matches!(timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await, Ok(Ok(0) | Err(_))));
    assert!(out.is_empty());
    server.terminate_connections();
}

#[tokio::test]
async fn fail_request_answers_500_and_ends_a_response_whose_head_has_gone() {
    let (server, addr) = serve_with(|request: Request, mut response: ResponseWriter| -> HandlerFuture {
        Box::pin(async move {
            if request.url == "/late" {
                response.write_head(200, &[("Content-Type", "text/plain")]).unwrap();
                response.write(b"x");
            }
            fail_request("probe", "it failed", &mut response);
        })
    })
    .await;
    let early = exchange(addr, b"GET /early HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n").await;
    assert!(early.starts_with("HTTP/1.1 500 Internal Server Error\r\n") && early.ends_with("f\r\nInternal error.\r\n0\r\n\r\n"), "{early:?}");
    let late = exchange(addr, b"GET /late HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n").await;
    assert!(late.starts_with("HTTP/1.1 200 OK\r\n") && late.ends_with("1\r\nx\r\n0\r\n\r\n"), "{late:?}");
    server.terminate_connections();
}

#[tokio::test]
async fn a_body_the_handler_never_reads_is_discarded_and_the_connection_serves_on() {
    let (server, addr) = serve_with(|_request: Request, mut response: ResponseWriter| -> HandlerFuture {
        Box::pin(async move {
            response.end(Some(b"ok"));
        })
    })
    .await;
    let mut request = b"POST /skip HTTP/1.1\r\nHost: h\r\nContent-Length: 300000\r\n\r\n".to_vec();
    request.extend(std::iter::repeat_n(b'x', 300_000));
    request.extend_from_slice(b"GET /next HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n");
    let text = exchange(addr, &request).await;
    assert_eq!(text.matches("HTTP/1.1 200 OK").count(), 2, "{text:?}");
    server.terminate_connections();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_reader_is_told_to_wait_and_the_buffer_drains_when_it_reads() {
    let saw_false = Arc::new(AtomicBool::new(false));
    let drained_empty = Arc::new(AtomicBool::new(false));
    let (flag, empty) = (saw_false.clone(), drained_empty.clone());
    let (server, addr) = serve_with(move |_request: Request, mut response: ResponseWriter| -> HandlerFuture {
        let (flag, empty) = (flag.clone(), empty.clone());
        Box::pin(async move {
            response.write_head(200, &[("Content-Type", "application/octet-stream")]).unwrap();
            let chunk = vec![7u8; 64 * 1024];
            for _ in 0..32 {
                if !response.write(&chunk) {
                    flag.store(true, Ordering::SeqCst);
                    response.drain().await;
                    empty.store(response.writable_length() == 0, Ordering::SeqCst);
                }
            }
            response.end(None);
        })
    })
    .await;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(b"GET /flood HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n").await.unwrap();
    sleep(Duration::from_millis(300)).await;
    let mut out = Vec::new();
    assert!(matches!(timeout(Duration::from_secs(20), stream.read_to_end(&mut out)).await, Ok(Ok(_))));
    assert!(out.len() > 32 * 64 * 1024 && out.ends_with(b"0\r\n\r\n"));
    assert!(saw_false.load(Ordering::SeqCst), "write said the buffer was full");
    assert!(drained_empty.load(Ordering::SeqCst), "drain resolved with the buffer empty");
    server.terminate_connections();
}

#[tokio::test]
async fn the_peer_address_is_the_socket_address_in_ipv4_form() {
    let (server, addr) = serve_with(|request: Request, mut response: ResponseWriter| -> HandlerFuture {
        Box::pin(async move {
            let text = format!("{:?} {}", request.remote_address, request.encrypted);
            response.end(Some(text.as_bytes()));
        })
    })
    .await;
    let text = exchange(addr, b"GET / HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n").await;
    assert!(text.ends_with("Some(\"127.0.0.1\") false"), "{text:?}");
    server.terminate_connections();
}

#[tokio::test]
async fn closing_the_server_closes_idle_connections_and_stops_listening() {
    let (server, addr) = serve_with(|_request: Request, mut response: ResponseWriter| -> HandlerFuture {
        Box::pin(async move {
            response.end(Some(b"ok"));
        })
    })
    .await;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(GET).await.unwrap();
    let mut chunk = [0u8; 1024];
    let (head, body) = timeout(Duration::from_secs(5), read_framed_response(&mut stream)).await.expect("one whole response within 5 s");
    assert_eq!(latin1_text(&body), "ok", "{head}");
    assert!(timeout(Duration::from_secs(5), server.close()).await.is_ok(), "close() resolved");
    assert_eq!(stream.read(&mut chunk).await.unwrap_or(0), 0, "the idle connection was closed");
    assert!(nothing_listens_on(addr.port()).await, "nothing listens any more");
}

#[test]
fn an_idle_connection_lives_65_s_and_the_client_is_told_to_close_it_first() {
    let limits = Limits::default();
    assert_eq!(limits.keep_alive_timeout + limits.keep_alive_buffer, Duration::from_secs(65));
    assert!(limits.keep_alive_buffer >= Duration::from_secs(1), "a request sent at the client's own limit still arrives in time");
}

/// A server whose idle connections end after `told` and `buffer`, and a client that has had one answer from it.
async fn idle_client(told: Duration, buffer: Duration) -> (Server, TcpStream) {
    let limits = Limits { keep_alive_timeout: told, keep_alive_buffer: buffer, ..Limits::default() };
    let server = Server::start(0, None, Arc::new(EchoHandler::default()), limits).await.unwrap();
    let mut stream = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, server.port())).await.unwrap();
    stream.write_all(GET).await.unwrap();
    read_framed_response(&mut stream).await;
    (server, stream)
}

#[tokio::test]
async fn a_request_sent_when_the_time_the_client_was_told_is_over_is_still_answered() {
    let told = Duration::from_millis(50);
    let (server, mut stream) = idle_client(told, Duration::from_secs(30)).await;
    sleep(told * 2).await;
    stream.write_all(GET).await.unwrap();
    let (head, _) = timeout(Duration::from_secs(5), read_framed_response(&mut stream)).await.expect("an answer");
    assert!(head.starts_with("HTTP/1.1 404 "), "{head}");
    server.terminate_connections();
}

#[tokio::test]
async fn a_request_that_crosses_the_idle_close_meets_an_end_and_not_a_reset() {
    let (server, mut stream) = idle_client(Duration::from_millis(50), Duration::ZERO).await;
    let mut chunk = [0u8; 64];
    assert_eq!(timeout(Duration::from_secs(5), stream.read(&mut chunk)).await.expect("the idle close").unwrap(), 0);
    // The request was on its way when the relay closed.
    stream.write_all(GET).await.unwrap();
    assert_eq!(timeout(Duration::from_secs(5), stream.read(&mut chunk)).await.expect("no answer comes").unwrap(), 0);
    // The connection does not outlive the moment it lingers for.
    drop(stream);
    assert!(timeout(Duration::from_secs(5), server.close()).await.is_ok(), "close() resolved");
}

#[test]
fn from_4096_connections_on_an_idle_one_lives_6_s() {
    let limits = Limits::default();
    assert_eq!(limits.crowd, 4096);
    assert_eq!(limits.crowded_keep_alive_timeout + limits.crowded_keep_alive_buffer, Duration::from_secs(6));
}

#[tokio::test]
async fn a_connection_already_idle_when_the_server_fills_is_closed_after_the_short_time() {
    let short = Duration::from_millis(50);
    let limits = Limits {
        keep_alive_timeout: Duration::from_secs(30),
        crowd: 3,
        crowded_keep_alive_timeout: short,
        crowded_keep_alive_buffer: Duration::ZERO,
        ..Limits::default()
    };
    let server = Server::start(0, None, Arc::new(EchoHandler::default()), limits).await.unwrap();
    let connect = || TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, server.port()));
    let mut idle = connect().await.unwrap();
    idle.write_all(GET).await.unwrap();
    let (head, _) = read_framed_response(&mut idle).await;
    assert!(head.contains("Keep-Alive: timeout=30\r\n"), "{head}");
    let mut chunk = [0u8; 64];
    assert!(timeout(short * 4, idle.read(&mut chunk)).await.is_err(), "with few connections it stays open");

    // The one that asks comes last, so the server holds all three of these by then, whether or not the idle one has gone.
    let _waiting = [connect().await.unwrap(), connect().await.unwrap()];
    let mut asking = connect().await.unwrap();
    asking.write_all(GET).await.unwrap();
    let (head, _) = read_framed_response(&mut asking).await;
    assert!(!head.contains("timeout=30"), "{head}");
    assert_eq!(timeout(Duration::from_secs(5), idle.read(&mut chunk)).await.expect("the idle close").unwrap(), 0);
    server.terminate_connections();
}

// ---- TLS ----

#[tokio::test]
async fn tls_is_served_with_no_alpn_and_an_upgrade_hands_over_the_decrypted_stream() {
    let issued = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let cert_pem = issued.cert.pem();
    let key_pem = pem::encode(&pem::Pem::new("PRIVATE KEY", issued.signing_key.serialize_der()));
    let config = tls::from_pem(cert_pem.as_bytes(), key_pem.as_bytes()).unwrap();
    let handler = Arc::new(EchoHandler::default());
    let upgrades = handler.upgrades.clone();
    let server = Server::start(0, Some(config), handler, Limits::default()).await.unwrap();

    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    roots.add(issued.cert.der().clone()).unwrap();
    let mut client = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    // The client offers h2; the server has no ALPN list and so picks nothing.
    client.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let connector = tokio_rustls::TlsConnector::from(Arc::new(client));
    let name = rustls::pki_types::ServerName::try_from("localhost".to_owned()).unwrap();

    let tcp = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, server.port())).await.unwrap();
    let mut stream = connector.connect(name.clone(), tcp).await.unwrap();
    assert_eq!(stream.get_ref().1.alpn_protocol(), None, "h2 is never offered");
    stream.write_all(b"GET /hello HTTP/1.1\r\nHost: relay.test\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut out = Vec::new();
    let _ = timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
    let text = latin1_text(&out);
    assert!(text.starts_with("HTTP/1.1 200 OK\r\n") && text.ends_with("hello"), "{text:?}");

    let tcp = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, server.port())).await.unwrap();
    let mut stream = connector.connect(name, tcp).await.unwrap();
    stream.write_all(b"GET /ws HTTP/1.1\r\nHost: relay.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n\x81\x80abcd").await.unwrap();
    let mut out = Vec::new();
    let _ = timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
    assert!(latin1_text(&out).ends_with("head=818061626364"), "the leftover is the decrypted bytes: {:?}", latin1_text(&out));
    let seen = upgrades.lock().unwrap().clone();
    assert!(matches!(seen.as_slice(), [(true, _)]), "the request knew it was encrypted");
    server.terminate_connections();
}

// ---- framing, as raw bytes ----

async fn echo_server() -> (Server, SocketAddr) {
    let server = Server::start(0, None, Arc::new(EchoHandler::default()), Limits::default()).await.unwrap();
    let addr = ([127, 0, 0, 1], server.port()).into();
    (server, addr)
}

fn status_lines(text: &str) -> Vec<&str> {
    text.match_indices("HTTP/1.").map(|(at, _)| &text[at..text[at..].find("\r\n").map_or(text.len(), |end| at + end)]).collect()
}

#[tokio::test]
async fn a_connection_is_kept_alive_across_requests_until_a_response_says_close() {
    let (server, addr) = echo_server().await;
    let text = exchange(addr, b"GET /hello HTTP/1.1\r\nHost: h\r\n\r\nGET /close HTTP/1.1\r\nHost: h\r\n\r\nGET /hello HTTP/1.1\r\nHost: h\r\n\r\n").await;
    // The third request is never read: the second response closes the connection.
    assert_eq!(status_lines(&text), ["HTTP/1.1 200 OK", "HTTP/1.1 200 OK"], "{text}");
    assert!(text.contains("Connection: keep-alive\r\nKeep-Alive: timeout=60\r\nContent-Length: 5\r\n\r\nhello"), "{text}");
    assert!(text.contains("Connection: close\r\n"), "{text}");
    assert!(text.ends_with("bye"), "{text}");
    server.terminate_connections();
}

#[tokio::test]
async fn a_body_of_known_length_is_sent_with_its_length_and_a_streamed_one_in_chunks() {
    let (server, addr) = echo_server().await;
    let known = exchange_open(addr, b"GET /json-cl HTTP/1.1\r\nHost: h\r\n\r\n", 1).await;
    assert!(known.contains("Content-Length: 11\r\n") && !known.contains("Transfer-Encoding"), "{known}");
    assert!(known.ends_with("\r\n\r\n{\"ok\":true}"), "{known}");
    let streamed = exchange_open(addr, b"GET /stream HTTP/1.1\r\nHost: h\r\n\r\n", 1).await;
    assert!(streamed.contains("Transfer-Encoding: chunked\r\n") && !streamed.contains("Content-Length"), "{streamed}");
    assert!(streamed.ends_with("\r\n\r\n3\r\none\r\n3\r\ntwo\r\n5\r\nthree\r\n0\r\n\r\n"), "{streamed}");
    server.terminate_connections();
}

#[tokio::test]
async fn head_204_and_304_answers_carry_no_body() {
    let (server, addr) = echo_server().await;
    let head = exchange_open(addr, b"HEAD /hello HTTP/1.1\r\nHost: h\r\n\r\n", 1).await;
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(head.ends_with("\r\n\r\n"), "a HEAD answer has no body: {head}");
    for (path, status) in [("/nocontent", "HTTP/1.1 204 No Content\r\n"), ("/notmod", "HTTP/1.1 304 Not Modified\r\n")] {
        let text = exchange_open(addr, format!("GET {path} HTTP/1.1\r\nHost: h\r\n\r\n").as_bytes(), 1).await;
        assert!(text.starts_with(status), "{text}");
        assert!(!text.contains("Content-Length") && !text.contains("Transfer-Encoding"), "{text}");
        assert!(text.ends_with("\r\n\r\n"), "{text}");
    }
    server.terminate_connections();
}

#[tokio::test]
async fn a_set_cookie_array_is_one_header_line_per_value() {
    let (server, addr) = echo_server().await;
    let text = exchange_open(addr, b"GET /cookies HTTP/1.1\r\nHost: h\r\n\r\n", 1).await;
    assert!(text.contains("Set-Cookie: a=1; Path=/\r\nSet-Cookie: b=2\r\n"), "{text}");
    server.terminate_connections();
}

#[tokio::test]
async fn an_http_1_0_request_is_answered_and_the_connection_closed() {
    let (server, addr) = echo_server().await;
    let text = exchange(addr, b"GET /hello HTTP/1.0\r\n\r\nGET /hello HTTP/1.0\r\n\r\n").await;
    assert_eq!(status_lines(&text).len(), 1, "{text}");
    assert!(text.ends_with("hello"), "{text}");
    assert!(!text.contains("Keep-Alive"), "{text}");
    server.terminate_connections();
}

#[tokio::test]
async fn request_bodies_are_read_by_length_or_in_chunks() {
    let (server, addr) = echo_server().await;
    let sized = exchange_open(addr, b"POST /body HTTP/1.1\r\nHost: h\r\nContent-Length: 5\r\n\r\nhello", 1).await;
    assert!(sized.ends_with("len=5 body=hello"), "{sized}");
    let chunked = exchange_open(addr, b"POST /body HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n4\r\ndefg\r\n0\r\n\r\n", 1).await;
    assert!(chunked.ends_with("len=7 body=abcdefg"), "{chunked}");
    server.terminate_connections();
}

#[tokio::test]
async fn pipelined_requests_are_answered_in_the_order_they_arrived() {
    let (server, addr) = echo_server().await;
    let text = exchange_open(addr, b"GET /slow HTTP/1.1\r\nHost: h\r\n\r\nGET /hello HTTP/1.1\r\nHost: h\r\n\r\n", 2).await;
    let slow = text.find("slow").expect("the slow answer");
    let hello = text.find("hello").expect("the hello answer");
    assert!(slow < hello, "{text}");
    server.terminate_connections();
}

#[tokio::test]
async fn a_head_that_cannot_be_served_is_refused_with_a_bare_status_line_and_closed() {
    let (server, addr) = echo_server().await;
    let big = format!("GET / HTTP/1.1\r\nHost: h\r\nX-Big: {}\r\n\r\n", "a".repeat(20 * 1024));
    assert!(exchange(addr, big.as_bytes()).await.starts_with("HTTP/1.1 431 Request Header Fields Too Large\r\n"));
    for malformed in ["GARBAGE\r\n\r\n", "GET / HTTP/1.1\r\nBad Header\r\n\r\n", "GET / HTTP/2.5\r\nHost: h\r\n\r\n"] {
        let text = exchange(addr, malformed.as_bytes()).await;
        assert!(text.starts_with("HTTP/1.1 400 Bad Request\r\n") && text.contains("Connection: close"), "{malformed:?}: {text}");
    }
    let no_host = exchange(addr, b"GET /hello HTTP/1.1\r\n\r\n").await;
    assert!(no_host.starts_with("HTTP/1.1 400 Bad Request\r\n"), "{no_host}");
    server.terminate_connections();
}

#[tokio::test]
async fn an_expect_100_continue_is_answered_before_the_body_is_sent() {
    let (server, addr) = echo_server().await;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(b"POST /body HTTP/1.1\r\nHost: h\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\r\n").await.unwrap();
    let (interim, _) = timeout(Duration::from_secs(2), read_framed_response(&mut stream)).await.unwrap();
    assert_eq!(interim, "HTTP/1.1 100 Continue\r\n\r\n");
    stream.write_all(b"ok").await.unwrap();
    let (head, body) = timeout(Duration::from_secs(2), read_framed_response(&mut stream)).await.unwrap();
    assert!(latin1_text(&body).ends_with("len=2 body=ok"), "{head}");
    server.terminate_connections();
}

#[tokio::test]
async fn an_expectation_other_than_100_continue_is_refused_with_417() {
    let (server, addr) = echo_server().await;
    let text = exchange_open(addr, b"POST /body HTTP/1.1\r\nHost: h\r\nContent-Length: 2\r\nExpect: nonsense\r\n\r\nok", 1).await;
    assert!(text.starts_with("HTTP/1.1 417 Expectation Failed\r\n"), "{text}");
    server.terminate_connections();
}

#[tokio::test]
async fn an_upgrade_request_is_handed_over_with_the_bytes_that_followed_its_head() {
    let (server, addr) = echo_server().await;
    let text = exchange(addr, b"GET /ws HTTP/1.1\r\nHost: h\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\nab").await;
    assert!(text.starts_with("UPGRADE GET /ws "), "{text}");
    assert!(text.ends_with("head=6162"), "{text}");
    server.terminate_connections();
}

#[tokio::test]
async fn the_request_headers_are_reported_lower_cased_with_repeats_joined_or_listed() {
    let (server, addr) = echo_server().await;
    let text = exchange_open(
        addr,
        b"GET /echo?q=1 HTTP/1.1\r\nHost: h\r\nX-A: 1\r\nx-a: 2\r\nCookie: a=1\r\nCookie: b=2\r\nSet-Cookie: s\r\nSet-Cookie: t\r\n\r\n",
        1,
    )
    .await;
    assert!(text.contains("\"url\":\"/echo?q=1\"") && text.contains("\"httpVersion\":\"1.1\""), "{text}");
    assert!(text.contains("\"x-a\":\"1, 2\""), "repeated headers are joined: {text}");
    assert!(text.contains("\"cookie\":\"a=1; b=2\""), "cookies are joined with a semicolon: {text}");
    assert!(text.contains("\"set-cookie\":[\"s\",\"t\"]"), "set-cookie stays a list: {text}");
    server.terminate_connections();
}
