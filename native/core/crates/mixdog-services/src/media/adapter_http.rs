//! The request every provider adapter makes: a JSON POST that never follows a redirect
//! (`redirect: 'error'`: a credential is not sent on to another host) and gives up after a
//! timeout. The production implementation rides the daemon's single `RoutedClients`, like
//! [`super::catalog_http::RoutedCatalogHttp`].

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_ai::netproxy::ProxyConfigError;
use mixdog_ai::netproxy::RouteError;
use mixdog_ai::netproxy::RoutedClients;
use mixdog_ai::netproxy::clients::ClientError;
use mixdog_ai::transport::ABORTED;
use mixdog_ai::transport::fault::{ReqwestDiagnosis, ReqwestErrorKind, diagnose_reqwest_error};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::catalog_fetch::HttpFailure;
use super::download::AdapterError;
use super::lanes::LaneError;
use super::upstream::{Headers, retry_after_ms};
use super::xai::Pacer;

/// The answer to a POST: its status and body text.
pub struct PostReply {
    pub status: u16,
    /// Response headers, names as the server sent them.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// The answer to a POST whose body is a file (speech): its status, headers and bytes as they came.
pub struct BytesReply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[async_trait]
pub trait JsonPost: Send + Sync {
    /// `fetch(url, { method: 'POST', headers, body: JSON.stringify(body), redirect: 'error', signal })`.
    /// `headers` are sent in the order given; `body` is serialised as the value holds it. A
    /// timeout is `HttpFailure { timed_out: true, code: Some("MEDIA_TIMEOUT"), .. }`, a cancelled
    /// request the abort message with `MEDIA_CANCELED`, and a route, redirect, or transport
    /// failure carries a secret-free diagnostic message and code.
    async fn post(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &Value,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<PostReply, HttpFailure>;

    /// The same for a GET (a job's status poll).
    async fn get(&self, url: &str, headers: &[(String, String)], timeout: Duration, cancel: &CancellationToken) -> Result<PostReply, HttpFailure>;

    /// [`post`](Self::post) answered with a file: the body is kept as bytes, never read as text.
    async fn post_for_bytes(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &Value,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<BytesReply, HttpFailure>;
}

pub struct RoutedJsonPost {
    clients: Arc<RoutedClients>,
}

impl RoutedJsonPost {
    pub fn new(clients: Arc<RoutedClients>) -> Self {
        Self { clients }
    }
}

fn media_code(kind: ReqwestErrorKind) -> &'static str {
    match kind {
        ReqwestErrorKind::Timeout => "MEDIA_TIMEOUT",
        ReqwestErrorKind::Redirect => "MEDIA_REDIRECT_REFUSED",
        ReqwestErrorKind::Dns => "MEDIA_DNS_ERROR",
        ReqwestErrorKind::Tls => "MEDIA_TLS_ERROR",
        ReqwestErrorKind::Connect => "MEDIA_CONNECT_ERROR",
        ReqwestErrorKind::H2GoAway => "MEDIA_H2_GOAWAY",
        ReqwestErrorKind::H2Reset => "MEDIA_H2_RESET",
        ReqwestErrorKind::ConnectionReset => "MEDIA_CONNECTION_RESET",
        ReqwestErrorKind::ConnectionClosed => "MEDIA_CONNECTION_CLOSED",
        ReqwestErrorKind::BodyDecode => "MEDIA_DECODE_ERROR",
        ReqwestErrorKind::Body => "MEDIA_BODY_ERROR",
        ReqwestErrorKind::InvalidRequest => "MEDIA_REQUEST_INVALID",
        ReqwestErrorKind::Network => "MEDIA_NETWORK_ERROR",
    }
}

pub(super) fn http_failure_from_diagnosis(diagnosis: ReqwestDiagnosis) -> HttpFailure {
    HttpFailure::with_code(diagnosis.message, media_code(diagnosis.kind), diagnosis.timed_out)
}

pub(super) fn http_failure_from_reqwest(error: &reqwest::Error) -> HttpFailure {
    http_failure_from_diagnosis(diagnose_reqwest_error(error))
}

pub(super) fn http_failure_from_client(error: &ClientError) -> HttpFailure {
    match error {
        ClientError::Route(RouteError::Config(config)) => HttpFailure::with_code(&config.message, ProxyConfigError::CODE, false),
        ClientError::Route(RouteError::InvalidTarget(_)) => HttpFailure::with_code("Invalid URL", "ERR_INVALID_URL", false),
        ClientError::Build(_) => HttpFailure::with_code("Could not build HTTP client", "MEDIA_CLIENT_ERROR", false),
    }
}

pub(super) fn redirect_refused(status: Option<u16>) -> HttpFailure {
    let message = match status {
        Some(code) => format!("Redirect refused (HTTP {code}): redirects are not followed for authenticated requests"),
        None => "Redirect refused: redirects are not followed for authenticated requests".to_owned(),
    };
    HttpFailure::with_code(message, "MEDIA_REDIRECT_REFUSED", false)
}

/// Each status read needs its own ceiling: one hung request would otherwise keep its follower from the deadline.
const STATUS_TIMEOUT_MS: i64 = 60_000;
/// The longest wait this side chooses between two status reads: the providers count their limits by the minute.
const LONGEST_WAIT_MS: u64 = 60_000;

/// The next status answer of `job`, submitted before and read every `interval_ms`. A read that may succeed another time (408,
/// 429, 500, 502, 503, 504, a broken connection) is made again until `deadline`, after what its `Retry-After` names or else
/// after twice the last wait. Everything else ends the wait, the job named: the provider may still make it.
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
pub(super) async fn read_status(
    http: &dyn JsonPost,
    pacer: &dyn Pacer,
    (url, headers): (&str, &[(String, String)]),
    (interval_ms, deadline): (u64, i64),
    (label, job): (&str, &str),
    cancel: &CancellationToken,
) -> Result<PostReply, AdapterError> {
    let ended = |message: String, code, status| AdapterError::from(LaneError { message, code, status });
    let mut wait = interval_ms;
    loop {
        if pacer.now().saturating_add_unsigned(wait) > deadline && !cancel.is_cancelled() {
            return Err(with_job(ended(format!("{label} poll budget exceeded"), "MEDIA_TIMEOUT", 504), job));
        }
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(ended("canceled".to_owned(), "MEDIA_CANCELED", 499)),
            () = pacer.sleep(wait) => {}
        }
        let timeout = Duration::from_millis((deadline - pacer.now()).clamp(1, STATUS_TIMEOUT_MS) as u64);
        let asked = match http.get(url, headers, timeout, cancel).await {
            Ok(reply) if matches!(reply.status, 408 | 429 | 500 | 502 | 503 | 504) => {
                tracing::warn!(status = reply.status, "a video status read failed; it is read again");
                retry_after_ms(&Headers(&reply.headers))
            }
            Ok(reply) => return Ok(reply),
            Err(failure) if cancel.is_cancelled() => return Err(AdapterError::from_http(failure)),
            Err(failure) if connection_broke(&failure) => {
                tracing::warn!(error = %failure.message, "a video status read failed; it is read again");
                None
            }
            Err(failure) => return Err(with_job(AdapterError::from_http(failure), job)),
        };
        wait = asked.unwrap_or_else(|| (wait * 2).min(LONGEST_WAIT_MS));
    }
}

/// Whether no answer came because no connection was made, or it broke or went silent.
fn connection_broke(failure: &HttpFailure) -> bool {
    failure.timed_out
        || matches!(
            failure.code.as_deref(),
            Some(
                "MEDIA_DNS_ERROR"
                    | "MEDIA_CONNECT_ERROR"
                    | "MEDIA_H2_GOAWAY"
                    | "MEDIA_H2_RESET"
                    | "MEDIA_CONNECTION_RESET"
                    | "MEDIA_CONNECTION_CLOSED"
                    | "MEDIA_BODY_ERROR"
            )
        )
}

/// `error` naming the provider's job, which may still be made and is paid for.
pub(super) fn with_job(mut error: AdapterError, job: &str) -> AdapterError {
    error.message = format!("{} (job {job})", error.message);
    error
}

impl RoutedJsonPost {
    async fn send(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: Option<&Value>,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<PostReply, HttpFailure> {
        let reply = self.exchange(url, headers, body, timeout, cancel).await?;
        Ok(PostReply { status: reply.status, headers: reply.headers, body: String::from_utf8_lossy(&reply.body).into_owned() })
    }

    async fn exchange(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: Option<&Value>,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<BytesReply, HttpFailure> {
        let client = self.clients.client_for(url).await.map_err(|error| http_failure_from_client(&error))?;
        let mut request = match body {
            Some(body) => client.post(url).body(mixdog_js::json_stringify(body)),
            None => client.get(url),
        }
        .timeout(timeout);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let aborted = || HttpFailure::with_code(ABORTED, "MEDIA_CANCELED", false);
        let response = tokio::select! {
            () = cancel.cancelled() => return Err(aborted()),
            sent = request.send() => sent.map_err(|error| http_failure_from_reqwest(&error))?,
        };
        // `redirect: 'error'`
        if response.status().is_redirection() {
            return Err(redirect_refused(Some(response.status().as_u16())));
        }
        let status = response.status().as_u16();
        let headers = response.headers().iter().map(|(name, value)| (name.to_string(), String::from_utf8_lossy(value.as_bytes()).into_owned())).collect();
        let bytes = tokio::select! {
            () = cancel.cancelled() => return Err(aborted()),
            bytes = response.bytes() => bytes.map_err(|error| http_failure_from_reqwest(&error))?,
        };
        Ok(BytesReply { status, headers, body: bytes.to_vec() })
    }
}

#[async_trait]
impl JsonPost for RoutedJsonPost {
    async fn post(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &Value,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<PostReply, HttpFailure> {
        self.send(url, headers, Some(body), timeout, cancel).await
    }

    async fn get(&self, url: &str, headers: &[(String, String)], timeout: Duration, cancel: &CancellationToken) -> Result<PostReply, HttpFailure> {
        self.send(url, headers, None, timeout, cancel).await
    }

    async fn post_for_bytes(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &Value,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<BytesReply, HttpFailure> {
        self.exchange(url, headers, Some(body), timeout, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use mixdog_ai::netproxy::{EnvLookup, NetworkProxy, RoutedClients, SystemProxy};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_util::sync::CancellationToken;

    use super::*;

    struct EmptyEnv;
    impl EnvLookup for EmptyEnv {
        fn get(&self, _: &str) -> Option<String> {
            None
        }
    }

    fn no_redirect_clients() -> Arc<RoutedClients> {
        let policy = NetworkProxy::new(Arc::new(EmptyEnv), SystemProxy::default());
        policy.adopt(&json!({ "mode": "off" }));
        Arc::new(RoutedClients::new(policy, |_| reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).no_proxy().build()))
    }

    fn h2c_clients() -> Arc<RoutedClients> {
        let policy = NetworkProxy::new(Arc::new(EmptyEnv), SystemProxy::default());
        policy.adopt(&json!({ "mode": "off" }));
        Arc::new(RoutedClients::new(policy, |_| {
            reqwest::Client::builder().http2_prior_knowledge().redirect(reqwest::redirect::Policy::none()).no_proxy().build()
        }))
    }

    fn h2_frame(frame_type: u8, flags: u8, stream_id: u32, payload: &[u8]) -> Vec<u8> {
        let len = payload.len();
        let mut out = Vec::with_capacity(9 + len);
        out.push(((len >> 16) & 0xff) as u8);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
        out.push(frame_type);
        out.push(flags);
        out.extend_from_slice(&(stream_id & 0x7fff_ffff).to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    /// Reads the HTTP/2 client preface and frames until stream 1 signals `END_STREAM`, answering
    /// the client's `SETTINGS` with server `SETTINGS` + `SETTINGS ACK`.
    async fn accept_h2_request(socket: &mut TcpStream) {
        let mut preface = [0u8; 24];
        socket.read_exact(&mut preface).await.expect("h2 client preface");
        assert_eq!(&preface, b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n");
        socket.write_all(&h2_frame(0x04, 0x00, 0, &[])).await.expect("server SETTINGS");
        socket.flush().await.expect("flush server SETTINGS");
        loop {
            let mut hdr = [0u8; 9];
            socket.read_exact(&mut hdr).await.expect("client frame header");
            let len = ((hdr[0] as usize) << 16) | ((hdr[1] as usize) << 8) | (hdr[2] as usize);
            let frame_type = hdr[3];
            let flags = hdr[4];
            let stream_id = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) & 0x7fff_ffff;
            let mut payload = vec![0u8; len];
            if len > 0 {
                socket.read_exact(&mut payload).await.expect("client frame payload");
            }
            if frame_type == 0x04 && (flags & 0x01) == 0 {
                socket.write_all(&h2_frame(0x04, 0x01, 0, &[])).await.expect("SETTINGS ACK");
                socket.flush().await.expect("flush SETTINGS ACK");
            }
            if stream_id == 1 && matches!(frame_type, 0x00 | 0x01) && (flags & 0x01) != 0 {
                break;
            }
        }
    }

    /// Regression test for Gemini HTTP/2 responses (`scaffolding on HTTPServer2`): Google
    /// interleaves 0-payload padded DATA frames after large DATA frames. `h2` 0.4.20 capped
    /// empty DATA frames at 100 per connection and aborted with `GOAWAY(ENHANCE_YOUR_CALM,
    /// too_many_data_frames)`. With `h2` >= 0.4.21 (#1014), >100 interleaved padded empty DATA
    /// frames succeed cleanly.
    #[tokio::test]
    async fn h2_interleaved_padded_empty_data_frames_past_100_succeed() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            accept_h2_request(&mut socket).await;
            // HEADERS: `:status: 200` (static table index 8 = 0x88), END_HEADERS (0x04).
            socket.write_all(&h2_frame(0x01, 0x04, 1, &[0x88])).await.unwrap();
            // 150 interleaved pairs of (300-byte non-empty DATA, 0-payload 32-byte padded DATA),
            // staying within the 65,535-byte default flow-control window (150 * 333 = 49,950 B).
            let mut padded_empty = vec![0u8; 33];
            padded_empty[0] = 32;
            let open = b"{\"chunks\":\"";
            let chunk = vec![b'a'; 300];
            socket.write_all(&h2_frame(0x00, 0x00, 1, open)).await.unwrap();
            for _ in 0..150 {
                socket.write_all(&h2_frame(0x00, 0x00, 1, &chunk)).await.unwrap();
                socket.write_all(&h2_frame(0x00, 0x08, 1, &padded_empty)).await.unwrap();
            }
            socket.write_all(&h2_frame(0x00, 0x01, 1, b"\"}")).await.unwrap();
            socket.flush().await.unwrap();
            let _ = socket.shutdown().await;
            let mut drain = [0u8; 64];
            while matches!(socket.read(&mut drain).await, Ok(n) if n > 0) {}
        });

        let post = RoutedJsonPost::new(h2c_clients());
        let url = format!("http://{addr}/v1beta/models/gemini-3-pro-image:generateContent");
        let reply = post.post(&url, &[], &json!({"ok": true}), Duration::from_secs(10), &CancellationToken::new()).await.unwrap();
        assert_eq!(reply.status, 200);
        let parsed: Value = serde_json::from_str(&reply.body).unwrap();
        assert_eq!(parsed["chunks"].as_str().map(str::len), Some(150 * 300));
        server.await.unwrap();
    }

    /// When HTTP/2 actually aborts a connection with local GOAWAY (e.g. >100 consecutive empty
    /// DATA frames with no intervening payload), `RoutedJsonPost` reports `MEDIA_H2_GOAWAY` with
    /// the HTTP/2 reason instead of bare `fetch failed`, and never leaks query secrets.
    #[tokio::test]
    async fn h2_goaway_and_rst_stream_report_codes_without_leaking_url_keys() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let goaway_server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            accept_h2_request(&mut socket).await;
            socket.write_all(&h2_frame(0x01, 0x04, 1, &[0x88])).await.unwrap();
            // 105 consecutive empty padded DATA frames exceed MAX_RECV_EMPTY_DATA_FRAMES (100).
            for _ in 0..105 {
                if socket.write_all(&h2_frame(0x00, 0x08, 1, &[0u8])).await.is_err() {
                    break;
                }
            }
            let _ = socket.flush().await;
            let mut drain = [0u8; 64];
            while matches!(socket.read(&mut drain).await, Ok(n) if n > 0) {}
        });

        let post = RoutedJsonPost::new(h2c_clients());
        let secret_url = format!("http://{addr}/v1beta/models/gemini-3-pro-image:generateContent?key=SECRET_API_KEY_999");
        let err = post.post(&secret_url, &[], &json!({}), Duration::from_secs(10), &CancellationToken::new()).await.err().unwrap();
        assert_eq!(err.code.as_deref(), Some("MEDIA_H2_GOAWAY"), "{}", err.message);
        assert!(err.message.contains("ENHANCE_YOUR_CALM") && err.message.contains("code 11"), "{}", err.message);
        assert!(!err.message.contains("SECRET_API_KEY_999") && !err.message.contains("127.0.0.1"), "{}", err.message);
        drop(post);
        goaway_server.await.unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let reset_server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            accept_h2_request(&mut socket).await;
            // RST_STREAM (0x03) with INTERNAL_ERROR (2) on stream 1 (REFUSED_STREAM is auto-retried by reqwest).
            socket.write_all(&h2_frame(0x03, 0x00, 1, &2u32.to_be_bytes())).await.unwrap();
            let _ = socket.flush().await;
            let mut drain = [0u8; 64];
            while matches!(socket.read(&mut drain).await, Ok(n) if n > 0) {}
        });

        let post = RoutedJsonPost::new(h2c_clients());
        let secret_url = format!("http://{addr}/v1beta/models/gemini-3-pro-image:generateContent?key=SECRET_API_KEY_999");
        let err = post.post(&secret_url, &[], &json!({}), Duration::from_secs(10), &CancellationToken::new()).await.err().unwrap();
        assert_eq!(err.code.as_deref(), Some("MEDIA_H2_RESET"), "{}", err.message);
        assert!(err.message.contains("INTERNAL_ERROR") && err.message.contains("code 2"), "{}", err.message);
        assert!(!err.message.contains("SECRET_API_KEY_999"), "{}", err.message);
        drop(post);
        reset_server.await.unwrap();

        // Remote peer GOAWAY (0x07) with untrusted debug bytes must report MEDIA_H2_GOAWAY
        // without echoing the peer's debug bytes or URL query key.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let remote_goaway_server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            accept_h2_request(&mut socket).await;
            // Send response HEADERS (:status: 200, END_HEADERS, not END_STREAM) so reqwest does
            // not retry, then send GOAWAY(last_stream_id=0, ENHANCE_YOUR_CALM, debug_data).
            socket.write_all(&h2_frame(0x01, 0x04, 1, &[0x88])).await.unwrap();
            let mut payload = Vec::new();
            payload.extend_from_slice(&0u32.to_be_bytes());
            payload.extend_from_slice(&11u32.to_be_bytes());
            payload.extend_from_slice(b"PEER_SECRET_DEBUG_DATA");
            socket.write_all(&h2_frame(0x07, 0x00, 0, &payload)).await.unwrap();
            let _ = socket.flush().await;
            let mut drain = [0u8; 64];
            while matches!(socket.read(&mut drain).await, Ok(n) if n > 0) {}
        });

        let post = RoutedJsonPost::new(h2c_clients());
        let secret_url = format!("http://{addr}/v1beta/models/gemini-3-pro-image:generateContent?key=SECRET_API_KEY_999");
        let err = post.post(&secret_url, &[], &json!({}), Duration::from_secs(10), &CancellationToken::new()).await.err().unwrap();
        assert_eq!(err.code.as_deref(), Some("MEDIA_H2_GOAWAY"), "{}", err.message);
        assert!(err.message.contains("by server") && err.message.contains("ENHANCE_YOUR_CALM") && err.message.contains("code 11"), "{}", err.message);
        assert!(!err.message.contains("PEER_SECRET_DEBUG_DATA") && !err.message.contains("SECRET_API_KEY_999"), "{}", err.message);
        drop(post);
        remote_goaway_server.await.unwrap();
    }

    #[tokio::test]
    async fn redirect_route_invalid_url_connect_and_eof_failures_name_their_cause_without_secrets() {
        // 1. Redirect refused (HTTP 302) — never leaks Location token or request key.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let redirect_server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await;
            let resp = "HTTP/1.1 302 Found\r\nLocation: https://evil.example/?token=LEAKED_REDIRECT\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            socket.write_all(resp.as_bytes()).await.unwrap();
            let _ = socket.shutdown().await;
        });
        let post = RoutedJsonPost::new(no_redirect_clients());
        let err =
            post.post(&format!("http://{addr}/gen?key=SECRET_KEY_1"), &[], &json!({}), Duration::from_secs(5), &CancellationToken::new()).await.err().unwrap();
        assert_eq!(err.code.as_deref(), Some("MEDIA_REDIRECT_REFUSED"));
        assert!(err.message.contains("302") && err.message.contains("Redirect refused"), "{}", err.message);
        assert!(!err.message.contains("LEAKED_REDIRECT") && !err.message.contains("SECRET_KEY_1"), "{}", err.message);
        redirect_server.await.unwrap();

        // 2. Refused route (manual proxy without address) carries MIXDOG_PROXY_CONFIG.
        let policy = NetworkProxy::new(Arc::new(EmptyEnv), SystemProxy::default());
        policy.adopt(&json!({ "mode": "manual", "url": "" }));
        let proxy_post = RoutedJsonPost::new(Arc::new(RoutedClients::new(policy, |_| reqwest::Client::builder().no_proxy().build())));
        let err = proxy_post
            .post("https://generativelanguage.googleapis.com/v1beta?key=SECRET_KEY_2", &[], &json!({}), Duration::from_secs(5), &CancellationToken::new())
            .await
            .err()
            .unwrap();
        assert_eq!(err.code.as_deref(), Some(ProxyConfigError::CODE));
        assert!(err.message.contains("manual"), "{}", err.message);
        assert!(!err.message.contains("SECRET_KEY_2"), "{}", err.message);

        // 3. Invalid URL carries ERR_INVALID_URL without echoing the raw URL.
        let err = post.post("not a url?key=SECRET_KEY_3", &[], &json!({}), Duration::from_secs(5), &CancellationToken::new()).await.err().unwrap();
        assert_eq!(err.code.as_deref(), Some("ERR_INVALID_URL"));
        assert_eq!(err.message, "Invalid URL");
        assert!(!err.message.contains("SECRET_KEY_3"), "{}", err.message);

        // 4. Connection refused on an unbound loopback port carries MEDIA_CONNECT_ERROR without URL.
        let unbound = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_addr = unbound.local_addr().unwrap();
        drop(unbound);
        let err = post
            .post(&format!("http://{closed_addr}/gen?key=SECRET_KEY_4"), &[], &json!({}), Duration::from_secs(5), &CancellationToken::new())
            .await
            .err()
            .unwrap();
        assert_eq!(err.code.as_deref(), Some("MEDIA_CONNECT_ERROR"), "{}", err.message);
        assert!(err.message.contains("Could not connect"), "{}", err.message);
        assert!(!err.message.contains("SECRET_KEY_4"), "{}", err.message);

        // 5. Server closes connection before sending headers -> MEDIA_CONNECTION_CLOSED.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let eof_server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = socket.read(&mut buf).await;
            drop(socket);
        });
        let err =
            post.post(&format!("http://{addr}/gen?key=SECRET_KEY_5"), &[], &json!({}), Duration::from_secs(5), &CancellationToken::new()).await.err().unwrap();
        assert!(matches!(err.code.as_deref(), Some("MEDIA_CONNECTION_CLOSED" | "MEDIA_CONNECTION_RESET")), "{err:?}");
        assert!(!err.message.contains("SECRET_KEY_5") && err.message != "fetch failed", "{}", err.message);
        eof_server.await.unwrap();

        // 6. Canceled request carries MEDIA_CANCELED.
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = post.post("http://127.0.0.1:1/gen?key=SECRET_KEY_6", &[], &json!({}), Duration::from_secs(5), &cancel).await.err().unwrap();
        assert_eq!(err.code.as_deref(), Some("MEDIA_CANCELED"));
        assert!(!err.message.contains("SECRET_KEY_6"), "{}", err.message);
    }
}
