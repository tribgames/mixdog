//! The SMTP client against a scripted server: implicit TLS, STARTTLS, authentication mechanisms, pipelining, dot-stuffing, attachments, timeouts and the failure code of each step.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use mixdog_relay::mail::{self, MailCode, MailConfig, MailError, Message};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio_rustls::TlsAcceptor;

mod support;
use support::{eventually, hold_clock};

// ---- the scripted server ----

trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}

#[derive(Clone)]
enum Step {
    /// Answers with this text, lines separated by `\n`.
    Reply(String),
    /// Reads the command and never answers.
    Silent,
}

#[derive(Clone, Copy, PartialEq)]
enum TlsMode {
    /// Encrypted from the first byte.
    Implicit,
    /// Plain text until STARTTLS.
    StartTls,
}

#[derive(Clone)]
struct Script {
    tls: TlsMode,
    advertise_starttls: bool,
    /// EHLO lines after the greeting line (`PIPELINING`, `AUTH PLAIN LOGIN`, ...).
    ehlo: Vec<String>,
    /// Replies by phase: `greeting`, `ehlo`, `ehlo2` (after STARTTLS), `starttls`, `tls` (the handshake), `helo`,
    /// `auth`, `auth_user`, `auth_pass`, `mail`, `rcpt`, `data`, `body`.
    steps: HashMap<&'static str, Step>,
    /// Reads MAIL FROM, RCPT TO and DATA before answering any of them, as a pipelining client sends them.
    batch: bool,
    /// Told once the server has reached the phase it stays silent at.
    silent: Arc<Notify>,
}

impl Script {
    fn new(tls: TlsMode) -> Self {
        Self { tls, advertise_starttls: true, ehlo: Vec::new(), steps: HashMap::new(), batch: false, silent: Arc::default() }
    }

    fn ehlo(mut self, lines: &[&str]) -> Self {
        self.ehlo = lines.iter().map(|line| (*line).to_owned()).collect();
        self
    }

    fn step(mut self, phase: &'static str, step: Step) -> Self {
        self.steps.insert(phase, step);
        self
    }

    async fn fall_silent<T>(&self) -> T {
        self.silent.notify_one();
        std::future::pending().await
    }

    fn reply(self, phase: &'static str, text: &str) -> Self {
        self.step(phase, Step::Reply(text.to_owned()))
    }
}

#[derive(Default)]
struct Seen {
    log: Mutex<Vec<String>>,
    /// The messages as received on the wire (dot-stuffed, terminator removed) and as a server stores them.
    raw: Mutex<Vec<Vec<u8>>>,
    bodies: Mutex<Vec<Vec<u8>>>,
}

struct Conn {
    io: Box<dyn Duplex>,
    buf: Vec<u8>,
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|window| window == needle)
}

impl Conn {
    fn new(io: Box<dyn Duplex>) -> Self {
        Self { io, buf: Vec::new() }
    }

    async fn fill(&mut self) -> bool {
        let mut chunk = [0u8; 4096];
        match self.io.read(&mut chunk).await {
            Ok(0) | Err(_) => false,
            Ok(read) => {
                self.buf.extend_from_slice(&chunk[..read]);
                true
            }
        }
    }

    async fn line(&mut self) -> Option<String> {
        loop {
            if let Some(at) = find(&self.buf, b"\r\n") {
                let raw: Vec<u8> = self.buf.drain(..at + 2).collect();
                return Some(String::from_utf8_lossy(&raw[..at]).into_owned());
            }
            if !self.fill().await {
                return None;
            }
        }
    }

    /// The lines of text separated by `\n` as one write, each ended with CRLF.
    async fn say(&mut self, text: &str) {
        let wire = text.split('\n').map(|line| format!("{line}\r\n")).collect::<String>();
        let _ = self.io.write_all(wire.as_bytes()).await;
        let _ = self.io.flush().await;
    }

    /// The message up to the line with the single dot (also an empty message), as received and as stored.
    async fn body(&mut self) -> Option<(Vec<u8>, Vec<u8>)> {
        loop {
            if self.buf.starts_with(b".\r\n") {
                let raw: Vec<u8> = self.buf.drain(..3).collect();
                return Some((raw, Vec::new()));
            }
            if let Some(at) = find(&self.buf, b"\r\n.\r\n") {
                let raw: Vec<u8> = self.buf.drain(..at + 5).collect();
                let text = String::from_utf8_lossy(&raw[..at + 2]).into_owned();
                let stored =
                    text.split("\r\n").map(|line| line.strip_prefix('.').filter(|rest| rest.starts_with('.')).unwrap_or(line)).collect::<Vec<_>>().join("\r\n");
                return Some((raw[..at + 2].to_vec(), stored.into_bytes()));
            }
            if !self.fill().await {
                return None;
            }
        }
    }

    async fn upgrade(self, acceptor: &TlsAcceptor) -> Option<Conn> {
        acceptor.accept(self.io).await.ok().map(|stream| Conn::new(Box::new(stream)))
    }
}

/// Sends the scripted reply of a phase or the default; `None` when the script closes the connection.
async fn answer(conn: &mut Conn, script: &Script, phase: &str, default: &str) -> Option<String> {
    match script.steps.get(phase) {
        Some(Step::Silent) => script.fall_silent().await,
        Some(Step::Reply(text)) => {
            conn.say(text).await;
            Some(text.clone())
        }
        None => {
            conn.say(default).await;
            Some(default.to_owned())
        }
    }
}

async fn data_phase(conn: &mut Conn, script: &Script, seen: &Seen) -> bool {
    let Some(sent) = answer(conn, script, "data", "354 End data with <CR><LF>.<CR><LF>").await else { return false };
    if !sent.starts_with('3') {
        return true;
    }
    let Some((raw, stored)) = conn.body().await else { return false };
    seen.raw.lock().unwrap().push(raw);
    seen.bodies.lock().unwrap().push(stored);
    answer(conn, script, "body", "250 2.0.0 Ok: queued as 4D1F").await.is_some()
}

async fn session(tcp: TcpStream, acceptor: TlsAcceptor, script: Script, seen: Arc<Seen>) {
    let mut secured = false;
    let mut conn = if script.tls == TlsMode::Implicit {
        if matches!(script.steps.get("tls"), Some(Step::Silent)) {
            tcp.readable().await.expect("the client begins its handshake");
            script.fall_silent::<()>().await;
        }
        match acceptor.accept(tcp).await {
            Ok(stream) => {
                secured = true;
                Conn::new(Box::new(stream))
            }
            Err(_) => return,
        }
    } else {
        Conn::new(Box::new(tcp))
    };
    if answer(&mut conn, &script, "greeting", "220 mail.test ESMTP ready").await.is_none() {
        return;
    }
    loop {
        let Some(line) = conn.line().await else { return };
        seen.log.lock().unwrap().push(line.clone());
        let upper = line.to_ascii_uppercase();
        let verb = upper.split(' ').next().unwrap_or("").to_owned();
        match verb.as_str() {
            "EHLO" => {
                let mut lines = vec!["mail.test greets you".to_owned()];
                if script.tls == TlsMode::StartTls && !secured && script.advertise_starttls {
                    lines.push("STARTTLS".to_owned());
                }
                lines.extend(script.ehlo.iter().cloned());
                let last = lines.len() - 1;
                let text = lines.iter().enumerate().map(|(i, l)| format!("250{}{l}", if i == last { ' ' } else { '-' })).collect::<Vec<_>>().join("\n");
                let phase = if secured && script.tls == TlsMode::StartTls { "ehlo2" } else { "ehlo" };
                if answer(&mut conn, &script, phase, &text).await.is_none() {
                    return;
                }
            }
            "HELO" => {
                if answer(&mut conn, &script, "helo", "250 mail.test").await.is_none() {
                    return;
                }
            }
            "STARTTLS" => {
                let Some(sent) = answer(&mut conn, &script, "starttls", "220 2.0.0 Ready to start TLS").await else { return };
                if !sent.starts_with('2') {
                    continue;
                }
                if matches!(script.steps.get("tls"), Some(Step::Silent)) {
                    conn.fill().await;
                    script.fall_silent::<()>().await;
                }
                conn = match conn.upgrade(&acceptor).await {
                    Some(upgraded) => upgraded,
                    None => return,
                };
                secured = true;
            }
            "AUTH" => {
                match upper.split(' ').nth(1).unwrap_or("") {
                    "LOGIN" => {
                        if answer(&mut conn, &script, "auth_user", "334 VXNlcm5hbWU6").await.is_none() {
                            return;
                        }
                        let Some(user) = conn.line().await else { return };
                        seen.log.lock().unwrap().push(user);
                        if answer(&mut conn, &script, "auth_pass", "334 UGFzc3dvcmQ6").await.is_none() {
                            return;
                        }
                        let Some(pass) = conn.line().await else { return };
                        seen.log.lock().unwrap().push(pass);
                    }
                    "CRAM-MD5" => {
                        // The challenge of RFC 2195.
                        if answer(&mut conn, &script, "auth_user", "334 PDE4OTYuNjk3MTcwOTUyQHBvc3RvZmZpY2UucmVzdG9uLm1jaS5uZXQ+").await.is_none() {
                            return;
                        }
                        let Some(response) = conn.line().await else { return };
                        seen.log.lock().unwrap().push(response);
                    }
                    _ => {}
                }
                if answer(&mut conn, &script, "auth", "235 2.7.0 Authentication successful").await.is_none() {
                    return;
                }
            }
            "MAIL" if script.batch => {
                let mut recipients = 0;
                loop {
                    let Some(next) = conn.line().await else { return };
                    seen.log.lock().unwrap().push(next.clone());
                    if next.to_ascii_uppercase().starts_with("DATA") {
                        break;
                    }
                    recipients += 1;
                }
                if answer(&mut conn, &script, "mail", "250 2.1.0 Ok").await.is_none() {
                    return;
                }
                for _ in 0..recipients {
                    if answer(&mut conn, &script, "rcpt", "250 2.1.5 Ok").await.is_none() {
                        return;
                    }
                }
                if !data_phase(&mut conn, &script, &seen).await {
                    return;
                }
            }
            "MAIL" => {
                if answer(&mut conn, &script, "mail", "250 2.1.0 Ok").await.is_none() {
                    return;
                }
            }
            "RCPT" => {
                if answer(&mut conn, &script, "rcpt", "250 2.1.5 Ok").await.is_none() {
                    return;
                }
            }
            "DATA" => {
                if !data_phase(&mut conn, &script, &seen).await {
                    return;
                }
            }
            "RSET" => conn.say("250 2.0.0 Ok").await,
            "QUIT" => {
                conn.say("221 2.0.0 Bye").await;
                return;
            }
            _ => conn.say("500 5.5.2 Error: command not recognized").await,
        }
    }
}

// ---- the fixture ----

struct Pki {
    acceptor: TlsAcceptor,
    root: Vec<u8>,
}

fn pki() -> Pki {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let issued = rcgen::generate_simple_self_signed(vec!["localhost".to_owned(), "127.0.0.1".to_owned()]).unwrap();
    let certificate = issued.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(issued.signing_key.serialize_der()));
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.clone()], key)
        .unwrap();
    Pki { acceptor: TlsAcceptor::from(Arc::new(config)), root: certificate.to_vec() }
}

struct Fixture {
    addr: SocketAddr,
    seen: Arc<Seen>,
    root: Vec<u8>,
    secure: bool,
}

async fn start(script: Script) -> Fixture {
    let Pki { acceptor, root } = pki();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Seen::default());
    let secure = script.tls == TlsMode::Implicit;
    let shared = seen.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            tokio::spawn(session(tcp, acceptor.clone(), script.clone(), shared.clone()));
        }
    });
    Fixture { addr, seen, root, secure }
}

fn sample() -> Message {
    Message {
        from: "bot@example.com".to_owned(),
        to: "support@mixdog.ai".to_owned(),
        reply_to: Some("user@example.org".to_owned()),
        subject: "[Mixdog feedback] bug 0f1e2d3c".to_owned(),
        text: "hello world\nsecond line".to_owned(),
        attachments: Vec::new(),
        message_id: Some("<0f1e2d3c@feedback.mixdog>".to_owned()),
    }
}

fn plain_credentials() -> String {
    format!("AUTH PLAIN {}", STANDARD.encode("\0bot@example.com\0s3cret"))
}

fn is_hello(line: &str) -> bool {
    line.strip_prefix("EHLO ").is_some_and(|name| name == "[127.0.0.1]" || name.contains('.'))
}

async fn failure(fixture: &Fixture) -> MailError {
    fixture.send(&sample()).await.expect_err("the send fails")
}

// ---- sessions that work ----

#[tokio::test]
async fn implicit_tls_sends_the_message_after_ehlo_and_auth() {
    let fixture = start(Script::new(TlsMode::Implicit).ehlo(&["AUTH PLAIN LOGIN"])).await;
    fixture.send(&sample()).await.expect("sent");
    let log = fixture.log().await;
    assert!(is_hello(&log[0]), "{log:?}");
    assert_eq!(log[1..], [plain_credentials().as_str(), "MAIL FROM:<bot@example.com>", "RCPT TO:<support@mixdog.ai>", "DATA", "QUIT"]);
    let body = String::from_utf8(fixture.seen.bodies.lock().unwrap()[0].clone()).unwrap();
    assert!(body.contains("\r\nSubject: [Mixdog feedback] bug 0f1e2d3c\r\n"), "{body}");
    assert!(body.contains("\r\nMessage-ID: <0f1e2d3c@feedback.mixdog>\r\n"));
    assert!(body.ends_with("\r\n\r\nhello world\r\nsecond line\r\n"), "{body}");
}

#[tokio::test]
async fn starttls_upgrades_and_says_ehlo_again() {
    let fixture = start(Script::new(TlsMode::StartTls).ehlo(&["AUTH PLAIN"])).await;
    fixture.send(&sample()).await.expect("sent");
    let log = fixture.log().await;
    assert!(is_hello(&log[0]) && log[1] == "STARTTLS" && log[2] == log[0], "{log:?}");
    assert_eq!(log[3..], [plain_credentials().as_str(), "MAIL FROM:<bot@example.com>", "RCPT TO:<support@mixdog.ai>", "DATA", "QUIT"]);
}

#[tokio::test]
async fn data_is_dot_stuffed_and_ends_with_a_lone_dot() {
    let fixture = start(Script::new(TlsMode::Implicit)).await;
    let mut message = sample();
    message.text = ".starts with a dot\n..two\nlast".to_owned();
    fixture.send(&message).await.expect("sent");
    let raw = fixture.seen.raw.lock().unwrap()[0].clone();
    assert!(find(&raw, b"\r\n\r\n..starts with a dot\r\n...two\r\nlast").is_some(), "{}", String::from_utf8_lossy(&raw));
    let stored = String::from_utf8(fixture.seen.bodies.lock().unwrap()[0].clone()).unwrap();
    assert!(stored.ends_with("\r\n\r\n.starts with a dot\r\n..two\r\nlast\r\n"), "{stored}");
}

// ---- a silent server at each phase ----

#[tokio::test]
async fn a_silent_server_ends_every_phase_with_etimedout() {
    // (script, the message of the timeout)
    let cases: Vec<(&str, Script, &str)> = vec![
        ("greeting", Script::new(TlsMode::StartTls).step("greeting", Step::Silent), "Greeting never received"),
        ("ehlo", Script::new(TlsMode::StartTls).step("ehlo", Step::Silent), "Timeout"),
        ("starttls", Script::new(TlsMode::StartTls).step("starttls", Step::Silent), "Timeout"),
        ("tls handshake", Script::new(TlsMode::StartTls).step("tls", Step::Silent), "TLS handshake timed out"),
        ("ehlo2", Script::new(TlsMode::StartTls).step("ehlo2", Step::Silent), "Timeout"),
        ("auth", Script::new(TlsMode::StartTls).ehlo(&["AUTH PLAIN"]).step("auth", Step::Silent), "Timeout"),
        ("auth_user", Script::new(TlsMode::StartTls).ehlo(&["AUTH LOGIN"]).step("auth_user", Step::Silent), "Timeout"),
        ("mail", Script::new(TlsMode::StartTls).step("mail", Step::Silent), "Timeout"),
        ("rcpt", Script::new(TlsMode::StartTls).step("rcpt", Step::Silent), "Timeout"),
        ("data", Script::new(TlsMode::StartTls).step("data", Step::Silent), "Timeout"),
        ("body", Script::new(TlsMode::StartTls).step("body", Step::Silent), "Timeout"),
        ("implicit tls handshake", Script::new(TlsMode::Implicit).step("tls", Step::Silent), "Connection timeout"),
    ];
    // The clock stands while the client gets to the phase, and passes the timeout only once the server is silent there.
    let _clock = hold_clock();
    for (name, script, message) in cases {
        let silent = script.silent.clone();
        let fixture = start(script).await;
        let config = fixture.config();
        let timeout = config.timeout;
        let polls = Arc::new(AtomicUsize::new(0));
        let mut send = tokio::spawn({
            let polls = polls.clone();
            async move {
                let message = sample();
                let mut send = std::pin::pin!(fixture.send_with(&config, &message));
                std::future::poll_fn(|cx| {
                    polls.fetch_add(1, Ordering::SeqCst);
                    send.as_mut().poll(cx)
                })
                .await
            }
        });
        tokio::select! {
            sent = &mut send => panic!("{name}: ended before the server fell silent: {sent:?}"),
            () = silent.notified() => {}
        }
        // The server may accept before the client has heard that it is connected, which is what first wakes its task.
        while polls.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
        let sent = loop {
            tokio::select! {
                biased;
                sent = &mut send => break sent.expect("the client's task"),
                () = tokio::time::advance(timeout) => {}
            }
        };
        let error = sent.expect_err(name);
        assert_eq!((error.code, error.message.as_str()), (MailCode::Timeout, message), "{name}");
        assert_eq!(error.code.as_str(), "ETIMEDOUT", "{name}");
    }
}

// ---- 4xx and 5xx at each step ----

// ---- the connection itself ----

#[tokio::test]
async fn a_certificate_the_roots_do_not_vouch_for_is_esocket() {
    let fixture = start(Script::new(TlsMode::Implicit)).await;
    // `send` trusts the webpki roots only: the scripted server's own certificate is not among them.
    let error = mail::send(&fixture.config(), &sample()).await.expect_err("untrusted");
    assert_eq!(error.code.as_str(), "ESOCKET", "{error}");
    assert!(fixture.seen.log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_password_is_not_in_the_debug_text_of_the_config_or_of_an_error() {
    let fixture = start(Script::new(TlsMode::StartTls).ehlo(&["AUTH PLAIN"]).reply("auth", "535 5.7.8 bad credentials")).await;
    let error = failure(&fixture).await;
    assert!(!format!("{:?} {error:?} {error}", fixture.config()).contains("s3cret"));
}

impl Fixture {
    fn config(&self) -> MailConfig {
        // The address, not `localhost`: on Windows that name resolves to ::1 first, where nothing listens.
        let mut config = MailConfig::new("127.0.0.1", self.addr.port(), "bot@example.com", "s3cret");
        config.secure = self.secure;
        config.timeout = Duration::from_secs(10);
        config
    }

    async fn send(&self, message: &Message) -> Result<(), MailError> {
        mail::send_trusting(&self.config(), message, &[self.root.clone()]).await
    }

    async fn send_with(&self, config: &MailConfig, message: &Message) -> Result<(), MailError> {
        mail::send_trusting(config, message, &[self.root.clone()]).await
    }

    /// The commands the server received, once the client's QUIT has arrived.
    async fn log(&self) -> Vec<String> {
        eventually("the QUIT", || self.seen.log.lock().unwrap().last().is_some_and(|last| last == "QUIT")).await;
        self.seen.log.lock().unwrap().clone()
    }
}

/// Whether or not the server names STARTTLS, one that refuses it gets neither the credentials nor the mail in clear text.
#[tokio::test]
async fn a_server_without_starttls_or_refusing_it_is_asked_for_it_and_sent_nothing_more() {
    for advertised in [false, true] {
        let mut script = Script::new(TlsMode::StartTls).reply("starttls", "502 5.5.1 STARTTLS not supported");
        script.advertise_starttls = advertised;
        let fixture = start(script).await;
        let error = failure(&fixture).await;
        assert_eq!(error.code, MailCode::Tls);
        assert_eq!(error.code.as_str(), "ETLS");
        assert_eq!(error.response_code, Some(502));
        let log = fixture.seen.log.lock().unwrap().clone();
        assert_eq!(log.len(), 2, "{log:?}");
        assert_eq!(log[1], "STARTTLS");
    }
}
