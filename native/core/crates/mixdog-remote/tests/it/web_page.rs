//! The PC's part of docs/remote-web-page.md against a stand-in phone: a real `TransportSession`, the phone's real channel, and real
//! HTTP and WebSocket servers on loopback.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use futures::SinkExt;
use futures::StreamExt;
use futures::future::BoxFuture;
use mixdog_remote::clients::challenge_flags;
use mixdog_remote::clients::table::Revocation;
use mixdog_remote::e2ee::{
    Challenge, Channel, ClientHandshakeOptions, ControlLane, Sealed, ServerIdentity, Wire, accept_client_hello, create_client_handshake,
};
use mixdog_remote::media::{ByteSource, MediaSources, SourceFailure};
use mixdog_remote::transport::attach::ATTACHED_TAG;
use mixdog_remote::transport::control::ack_json;
use mixdog_remote::transport::coordinator::EndReason;
use mixdog_remote::transport::frame::{Message, decode_message, encode_control, encode_record};
use mixdog_remote::transport::receiver::Receiver;
use mixdog_remote::transport::session::{SessionEnv, TransportSession};
use mixdog_remote::transport::split::{PAGE_TAG, PART_TAG};
use mixdog_remote::web_page::{PageGuard, WebPages};
use mixdog_remote::webrtc::config::IceServer;
use mixdog_rt::time::timeout;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite;

const RECORD: usize = 65_421;
const DOWN: usize = 1_048_576;
const UP: usize = 262_144;
const MIB: usize = 1024 * 1024;
const LONG: Duration = Duration::from_secs(20);

struct NoSources;

#[async_trait]
impl MediaSources for NoSources {
    async fn gallery(&self, _: &str, _: &str) -> Result<Option<Box<dyn ByteSource>>, SourceFailure> {
        Ok(None)
    }

    async fn download(&self, _: &str, _: &str) -> Option<Box<dyn ByteSource>> {
        None
    }
}

struct Env {
    relay: mpsc::UnboundedSender<Vec<u8>>,
    delivered: Arc<Mutex<Vec<String>>>,
    ended: mpsc::UnboundedSender<String>,
    pages: Arc<WebPages>,
}

impl SessionEnv for Env {
    fn relay_write(&self, _: &str, message: Vec<u8>) -> BoxFuture<'static, bool> {
        let _ = self.relay.send(message);
        Box::pin(async { true })
    }

    fn deliver(&self, _: &str, text: String) -> BoxFuture<'static, ()> {
        self.delivered.lock().unwrap().push(text);
        Box::pin(async {})
    }

    fn ended(&self, _: &str, reason: &str) {
        let _ = self.ended.send(reason.to_owned());
    }

    fn resolve_ice(&self) -> BoxFuture<'static, Vec<IceServer>> {
        Box::pin(async { Vec::new() })
    }

    fn ice_in_hand(&self) -> Option<Vec<IceServer>> {
        Some(Vec::new())
    }

    fn live(&self, _: &str) {}

    fn background(&self, _: &str) {}

    fn media_sources(&self) -> Arc<dyn MediaSources> {
        Arc::new(NoSources)
    }

    fn pack_lane(&self) -> mixdog_rt::CpuBulk {
        mixdog_rt::testing::tokens().cpu_bulk
    }

    fn web_pages(&self) -> Option<Arc<WebPages>> {
        Some(self.pages.clone())
    }
}

/// Admits every listener while the flag says so. It answers nobody while a test holds the lock: an opening stays without its answer.
struct Guard(AtomicBool, tokio::sync::Mutex<()>);

impl Guard {
    fn admitting() -> Arc<Self> {
        Arc::new(Self(AtomicBool::new(true), tokio::sync::Mutex::default()))
    }
}

#[async_trait]
impl PageGuard for Guard {
    async fn admits(&self, theirs: SocketAddr, ours: SocketAddr) -> bool {
        assert!(theirs.ip().is_loopback() && ours.ip().is_loopback());
        let _answers = self.1.lock().await;
        self.0.load(Ordering::SeqCst)
    }
}

/// One application record of the PC as the phone reads it.
#[derive(Debug)]
enum Got {
    /// A message and the bytes attached to it.
    Said(Value, Vec<u8>),
    Data {
        id: String,
        flags: u8,
        bytes: Vec<u8>,
    },
}

struct Phone {
    session: Arc<TransportSession>,
    channel: Channel,
    relay: mpsc::UnboundedReceiver<Vec<u8>>,
    receiver: Receiver,
    records: std::collections::VecDeque<Vec<u8>>,
    delivered: Arc<Mutex<Vec<String>>>,
    ended: mpsc::UnboundedReceiver<String>,
    pages: Arc<WebPages>,
    guard: Arc<Guard>,
    revocation: Revocation,
    confirmed: bool,
}

impl Phone {
    async fn new() -> Self {
        let guard = Guard::admitting();
        let pages = Arc::new(WebPages::default());
        pages.set_guard(guard.clone());
        Self::with(pages, guard, true).await
    }

    async fn with(pages: Arc<WebPages>, guard: Arc<Guard>, binary_records: bool) -> Self {
        let identity = ServerIdentity::generate();
        let challenge = Challenge::create(&challenge_flags(true, true, true));
        let options = ClientHandshakeOptions { transport: true, binary_records, ..Default::default() };
        let (hello, channel) = create_client_handshake(&identity.pairing(), &challenge, options).unwrap();
        let pc = accept_client_hello(&identity, &challenge, &hello).unwrap();
        let ready = json!({ "type": "e2ee-ready", "version": 1, "transcript": pc.handshake_confirmation() });
        mixdog_rt::testing::tokens();
        let (relay_tx, relay) = mpsc::unbounded_channel();
        let (ended_tx, ended) = mpsc::unbounded_channel();
        let delivered = Arc::<Mutex<Vec<String>>>::default();
        let env = Env { relay: relay_tx, delivered: delivered.clone(), ended: ended_tx, pages: pages.clone() };
        let revocation = Revocation::default();
        let session = TransportSession::open_under(Arc::new(env), "client-1", "cred-1".to_owned(), challenge.challenge(), pc, revocation.clone());
        session.send(&ready.to_string(), false).await.unwrap();
        let mut phone = Self {
            session,
            channel,
            relay,
            receiver: Receiver::new(),
            records: Default::default(),
            delivered,
            ended,
            pages,
            guard,
            revocation,
            confirmed: false,
        };
        assert_eq!(serde_json::from_slice::<Value>(&phone.record().await).unwrap(), ready);
        phone.channel.confirm_handshake(&ready).unwrap();
        phone.confirmed = true;
        phone
    }

    /// The next application record, acknowledged.
    async fn record(&mut self) -> Vec<u8> {
        while self.records.is_empty() {
            let raw = timeout(LONG, self.relay.recv()).await.expect("a record comes").expect("the session writes");
            let Message::Record(record) = decode_message(&raw).unwrap() else { continue };
            self.receiver.accept(&record, 0);
            let mut through = None;
            while let Some((sequence, sealed)) = self.receiver.next().map(|(sequence, sealed)| (sequence, sealed.to_vec())) {
                self.records.push_back(self.channel.open(Wire::Binary(&sealed)).unwrap());
                self.receiver.commit(sequence, 0).unwrap();
                through = Some(sequence);
            }
            if let Some(through) = through.filter(|_| self.confirmed) {
                let ack = self.channel.seal_control(ack_json(through, &[]).as_bytes(), &ControlLane::Relay).unwrap();
                self.session.receive_relay(&encode_control(&ack).unwrap());
            }
        }
        self.records.pop_front().unwrap()
    }

    async fn next(&mut self) -> Got {
        let record = self.record().await;
        assert!(record.len() <= RECORD, "a record of {}", record.len());
        match record[0] {
            PAGE_TAG => {
                let id = 3 + record[2] as usize;
                Got::Data { id: String::from_utf8(record[3..id].to_vec()).unwrap(), flags: record[1], bytes: record[id..].to_vec() }
            }
            ATTACHED_TAG => {
                assert_eq!(&record[1..12], b"\x0abody.bytes");
                let head = 16 + u32::from_be_bytes(record[12..16].try_into().unwrap()) as usize;
                Got::Said(serde_json::from_slice(&record[16..head]).unwrap(), record[head..].to_vec())
            }
            _ => Got::Said(serde_json::from_slice(&record).unwrap(), Vec::new()),
        }
    }

    /// The next message that is no credit.
    async fn said(&mut self) -> Value {
        loop {
            match self.next().await {
                Got::Said(message, _) if message["op"] == "credit" => {}
                Got::Said(message, _) => return message,
                other => panic!("a message was expected: {other:?}"),
            }
        }
    }

    fn sends(&mut self, plaintext: &[u8]) {
        let Sealed::Binary(sealed) = self.channel.seal_packed(plaintext, true).unwrap() else { panic!("a binary box") };
        for message in encode_record(&sealed).unwrap() {
            self.session.receive_relay(&message);
        }
    }

    fn says(&mut self, mut message: Value) {
        message["type"] = "web-page".into();
        self.sends(message.to_string().as_bytes());
    }

    fn data(&mut self, id: &str, flags: u8, bytes: &[u8]) {
        let mut record = vec![PAGE_TAG, flags, id.len() as u8];
        record.extend_from_slice(id.as_bytes());
        record.extend_from_slice(bytes);
        self.sends(&record);
    }

    fn opens(&mut self, page: &str, address: &str) {
        self.says(json!({ "op": "open", "v": 1, "page": page, "address": address, "userAgent": "Phone/1", "language": "ko-KR,ko" }));
    }

    async fn open(&mut self, page: &str, port: u16) {
        self.opens(page, &format!("http://localhost:{port}"));
        assert_eq!(self.said().await, json!({ "type": "web-page", "op": "opened", "page": page }));
    }

    /// Asks with GET for `path`.
    fn gets(&mut self, id: &str, path: &str) {
        self.says(request(id, "GET", path));
    }

    /// The whole answer to `id`, its credit given back as it comes.
    async fn answer(&mut self, id: &str) -> (Value, Vec<u8>, Result<(), String>) {
        let mut head = Value::Null;
        let mut body = Vec::new();
        loop {
            let (bytes, end) = match self.next().await {
                Got::Data { id: of, flags, bytes } => {
                    assert_eq!((of.as_str(), flags), (id, 0));
                    (bytes, false)
                }
                Got::Said(message, bytes) => match message["op"].as_str().unwrap() {
                    "credit" => continue,
                    "head" => {
                        let end = message["end"] == true;
                        head = message;
                        (bytes, end)
                    }
                    "end" => (Vec::new(), true),
                    "error" => return (head, body, Err(message["word"].as_str().unwrap().to_owned())),
                    other => panic!("{other}: {message}"),
                },
            };
            body.extend_from_slice(&bytes);
            if end {
                return (head, body, Ok(()));
            }
            if !bytes.is_empty() {
                self.says(json!({ "op": "credit", "id": id, "bytes": bytes.len() }));
            }
        }
    }

    async fn socket(&mut self, id: &str, path: &str, protocols: Value) -> Value {
        self.says(json!({ "op": "socket", "page": "p", "id": id, "path": path, "protocols": protocols, "cookie": "" }));
        self.said().await
    }

    /// One whole message of the socket `id`: whether it is text, its bytes, and the parts it came in.
    async fn message(&mut self, id: &str) -> (bool, Vec<u8>, usize) {
        let mut whole = Vec::new();
        let mut parts = 0;
        loop {
            match self.next().await {
                Got::Data { id: of, flags, bytes } => {
                    assert_eq!(of, id);
                    whole.extend_from_slice(&bytes);
                    parts += 1;
                    if !bytes.is_empty() {
                        self.says(json!({ "op": "credit", "id": id, "bytes": bytes.len() }));
                    }
                    if flags & 2 == 0 {
                        return (flags & 1 != 0, whole, parts);
                    }
                }
                Got::Said(message, _) => assert_eq!(message["op"], "credit", "{message}"),
            }
        }
    }

    /// Sends `bytes` as one socket message or as a request's body, on the PC's credit; what else the PC says meanwhile is
    /// returned.
    async fn uploads(&mut self, id: &str, flags: u8, bytes: &[u8]) -> Vec<Value> {
        let (mut left, mut others) = (UP, Vec::new());
        let mut parts = bytes.chunks(RECORD - 3 - id.len()).peekable();
        while let Some(part) = parts.next() {
            while left < part.len() {
                match self.next().await {
                    Got::Said(message, _) if message["op"] == "credit" => left += message["bytes"].as_u64().unwrap() as usize,
                    Got::Said(message, _) => others.push(message),
                    other => panic!("{other:?}"),
                }
            }
            left -= part.len();
            let more = if flags & 8 == 0 && parts.peek().is_some() { 2 } else { 0 };
            self.data(id, (flags & 1) | more, part);
        }
        others
    }

    /// Nothing went wrong and nothing is under way: a fresh request is answered next.
    async fn still_serves(&mut self, id: &str) {
        self.gets(id, "/ok");
        assert_eq!(self.answer(id).await.1, b"ok");
    }
}

/// The flag of [`Phone::uploads`] for a request's body, whose records have none.
const BODY: u8 = 8;

fn request(id: &str, method: &str, path: &str) -> Value {
    json!({ "op": "request", "page": "p", "id": id, "method": method, "path": path, "headers": [], "dest": "", "mode": "cors", "referer": "", "cookie": "",
        "length": 0, "end": true })
}

/// A request as the server read it.
struct Asked {
    line: String,
    headers: Vec<(String, String)>,
    /// What came with the head of its body.
    early: Vec<u8>,
}

impl Asked {
    fn path(&self) -> &str {
        self.line.split(' ').nth(1).unwrap()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, value)| value.as_str())
    }

    async fn body(&mut self, stream: &mut TcpStream) -> Vec<u8> {
        let length = self.header("content-length").map_or(0, |length| length.parse().unwrap());
        let mut body = std::mem::take(&mut self.early);
        while body.len() < length {
            assert_ne!(stream.read_buf(&mut body).await.unwrap(), 0, "the body is cut short");
        }
        body
    }
}

async fn asked(stream: &mut TcpStream) -> Option<Asked> {
    let mut read = Vec::new();
    let end = loop {
        if let Some(end) = read.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
            break end;
        }
        if stream.read_buf(&mut read).await.ok()? == 0 {
            return None;
        }
    };
    let head = String::from_utf8(read[..end].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let line = lines.next().unwrap().to_owned();
    let headers = lines.map(|line| line.split_once(": ").unwrap()).map(|(name, value)| (name.to_owned(), value.to_owned())).collect();
    Some(Asked { line, headers, early: read[end + 4..].to_vec() })
}

/// A server on `address` that answers each connection's one request with `answer`, `/ok` by itself. It counts the connections and
/// reports the request line each one sent, `None` for one that closed without a request.
async fn serve_on<F, Fut>(address: &str, answer: F) -> (u16, Arc<AtomicUsize>, mpsc::UnboundedReceiver<Option<String>>)
where
    F: Fn(Asked, TcpStream) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind(address).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (connections, answer) = (Arc::new(AtomicUsize::new(0)), Arc::new(answer));
    let counted = connections.clone();
    let (report, requests) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            let (answer, report) = (answer.clone(), report.clone());
            tokio::spawn(async move {
                let asked = asked(&mut stream).await;
                let _ = report.send(asked.as_ref().map(|asked| asked.line.clone()));
                let Some(asked) = asked else { return };
                if asked.path() == "/ok" {
                    stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok").await.unwrap();
                } else {
                    answer(asked, stream).await;
                }
            });
        }
    });
    (port, connections, requests)
}

async fn serve<F, Fut>(answer: F) -> u16
where
    F: Fn(Asked, TcpStream) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    serve_on("127.0.0.1:0", answer).await.0
}

async fn nothing(_: Asked, _: TcpStream) {}

/// Resolves once the other side has closed.
async fn hung_up(stream: &mut TcpStream) {
    let mut sink = [0; 4096];
    while matches!(stream.read(&mut sink).await, Ok(read) if read > 0) {}
}

fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|at| (at / 251 + at) as u8).collect()
}

/// What the server is asked and what the phone gets of its answer: the PC's own headers in place of the phone's, the answer's in
/// their order without the connection's, a small one in one record.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_and_its_answer_cross_with_the_headers_of_the_contract() {
    let (tell, mut told) = mpsc::unbounded_channel();
    let port = serve(move |asked, mut stream| {
        let _ = tell.send(asked);
        async move {
            let head = "HTTP/1.1 103 Early Hints\r\nlink: </a>\r\n\r\nHTTP/1.1 201 Made It\r\nX-B: 1\r\ncontent-length: 5\r\nx-a: caf\u{e9}\r\nX-B: 2\r\nx-hop: 1\r\nconnection: close, X-Hop\r\nkeep-alive: timeout=5\r\n\r\nhello";
            let bytes: Vec<u8> = head.chars().map(|c| c as u8).collect();
            stream.write_all(&bytes).await.unwrap();
        }
    })
    .await;
    let mut phone = Phone::new().await;
    phone.open("p", port).await;
    let mut ask = request("w1", "POST", "/a/b?c={d}");
    ask["headers"] = json!([
        ["accept", "a/b"],
        ["x-two", "1"],
        ["x-two", "2"],
        ["host", "evil"],
        ["cookie", "evil=1"],
        ["origin", "http://evil"],
        ["referer", "http://evil/"],
        ["connection", "x-two"],
        ["transfer-encoding", "chunked"],
        ["content-length", "9"],
        ["sec-fetch-site", "none"],
        ["proxy-authorization", "x"],
        ["te", "trailers"],
        ["user-agent", "evil"],
        ["accept-encoding", "br"],
        ["expect", "100-continue"]
    ]);
    ask["referer"] = json!("/from?x");
    ask["cookie"] = json!("a=1; b=한");
    ask["dest"] = json!("style");
    phone.says(ask);
    let Got::Said(head, bytes) = phone.next().await else { panic!() };
    assert_eq!(
        head,
        json!({ "type": "web-page", "op": "head", "id": "w1", "status": 201, "statusText": "Made It",
            "headers": [["x-b", "1"], ["x-b", "2"], ["content-length", "5"], ["x-a", "café"]], "end": true, "body": { "bytes": "" } })
    );
    assert_eq!(bytes, b"hello");
    let asked = told.recv().await.unwrap();
    assert_eq!(asked.line, "POST /a/b?c={d} HTTP/1.1");
    let (mut headers, origin) = (asked.headers, format!("http://localhost:{port}"));
    headers.sort();
    let mut expected: Vec<(String, String)> = [
        ("host", format!("localhost:{port}").as_str()),
        ("origin", &origin),
        ("referer", &format!("{origin}/from?x")),
        ("user-agent", "Phone/1"),
        ("accept-language", "ko-KR,ko"),
        ("accept-encoding", "identity"),
        ("accept", "a/b"),
        ("connection", "close"),
        ("content-length", "0"),
        ("cookie", "a=1; b=한"),
        ("sec-fetch-site", "same-origin"),
        ("sec-fetch-dest", "style"),
        ("sec-fetch-mode", "cors"),
        ("x-two", "1"),
        ("x-two", "2"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .to_vec();
    expected.sort();
    assert_eq!(headers, expected);

    phone.gets("w2", "/");
    phone.answer("w2").await.2.unwrap();
    let asked = told.recv().await.unwrap();
    assert!(asked.header("origin").is_none() && asked.header("content-length").is_none() && asked.header("cookie").is_none());
    assert_eq!(asked.header("sec-fetch-dest"), Some("empty"));
}

/// An upload larger than its credit reaches the server whole, a range and a redirect are the server's to answer, and an answer
/// without a body has none.
#[tokio::test(flavor = "multi_thread")]
async fn uploads_ranges_redirects_and_answers_without_a_body() {
    let port = serve(|mut asked, mut stream| async move {
        let body = asked.body(&mut stream).await;
        let answer = match asked.path() {
            "/up" => [format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len()).into_bytes(), body].concat(),
            "/range" => format!(
                "HTTP/1.1 206 Partial Content\r\ncontent-range: {}\r\ntransfer-encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
                asked.header("range").unwrap()
            )
            .into_bytes(),
            "/moved" => b"HTTP/1.1 302 Found\r\nlocation: http://elsewhere.example/x\r\ncontent-length: 0\r\n\r\n".to_vec(),
            "/until-closed" => b"HTTP/1.0 200 \r\n\r\nall of it".to_vec(),
            "/none" => b"HTTP/1.1 204 No Content\r\n\r\n".to_vec(),
            _ => b"HTTP/1.1 200 OK\r\ncontent-length: 99\r\n\r\n".to_vec(),
        };
        stream.write_all(&answer).await.unwrap();
    })
    .await;
    let mut phone = Phone::new().await;
    phone.open("p", port).await;
    let bytes = pattern(3 * MIB + 17);
    let mut ask = request("w1", "PUT", "/up");
    (ask["length"], ask["end"]) = (json!(bytes.len()), json!(false));
    phone.says(ask);
    assert!(phone.uploads("w1", BODY, &bytes).await.is_empty());
    phone.says(json!({ "op": "end", "id": "w1" }));
    let (head, body, end) = phone.answer("w1").await;
    assert_eq!((head["status"].as_u64(), end), (Some(200), Ok(())));
    assert!(body == bytes, "the server's echo of the upload");

    // A small body in the request's own record.
    let head = json!({ "type": "web-page", "op": "request", "page": "p", "id": "w2", "method": "POST", "path": "/up", "headers": [], "dest": "", "mode": "", "referer": "",
        "cookie": "", "length": 3, "end": true, "body": { "bytes": "" } })
    .to_string();
    let mut attached = b"\x04\x0abody.bytes".to_vec();
    attached.extend_from_slice(&(head.len() as u32).to_be_bytes());
    attached.extend_from_slice(head.as_bytes());
    attached.extend_from_slice(b"abc");
    phone.sends(&attached);
    assert_eq!(phone.answer("w2").await.1, b"abc");

    let mut ask = request("w3", "GET", "/range");
    ask["headers"] = json!([["range", "bytes=1-3"]]);
    phone.says(ask);
    let (head, body, _) = phone.answer("w3").await;
    assert_eq!((head["status"].as_u64(), &head["headers"], body.as_slice()), (Some(206), &json!([["content-range", "bytes=1-3"]]), &b"abc"[..]));

    phone.gets("w4", "/moved");
    let head = phone.said().await;
    assert_eq!((&head["status"], &head["headers"][0], &head["end"]), (&json!(302), &json!(["location", "http://elsewhere.example/x"]), &json!(true)));

    phone.gets("w5", "/until-closed");
    let (head, body, end) = phone.answer("w5").await;
    assert_eq!((head["statusText"].as_str(), body.as_slice(), end), (Some(""), &b"all of it"[..], Ok(())));
    phone.gets("w6", "/none");
    assert_eq!(phone.said().await["end"], true);
    phone.says(request("w7", "HEAD", "/"));
    let head = phone.said().await;
    assert_eq!((&head["end"], &head["headers"]), (&json!(true), &json!([["content-length", "99"]])));
    assert_eq!(phone.delivered.lock().unwrap().len(), 0, "nothing of a page reaches the core");
}

/// A reader that stops: the PC sends `DOWN` and reads little more of the server; credit moves it on by as much. A cancel closes the
/// server's connection, and the streams beside it go on.
#[tokio::test(flavor = "multi_thread")]
async fn an_endless_answer_stops_at_its_credit_and_is_cancelled() {
    let written = Arc::new(AtomicUsize::new(0));
    let (closed, mut is_closed) = mpsc::unbounded_channel();
    let counter = written.clone();
    let port = serve(move |_, mut stream| {
        let (written, closed) = (counter.clone(), closed.clone());
        async move {
            // Little of it waits in the system's own buffers.
            let _ = socket2::SockRef::from(&stream).set_send_buffer_size(65_536);
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
            while stream.write_all(&[7; 16_384]).await.is_ok() {
                written.fetch_add(16_384, Ordering::SeqCst);
            }
            let _ = closed.send(());
        }
    })
    .await;
    let mut phone = Phone::new().await;
    phone.open("p", port).await;
    phone.gets("w1", "/endless");
    let mut got = 0;
    while got < DOWN {
        match phone.next().await {
            Got::Data { bytes, .. } | Got::Said(_, bytes) => got += bytes.len(),
        }
    }
    assert_eq!(got, DOWN);
    // The next thing the phone hears is the answer of another stream, never more of this one.
    phone.still_serves("w2").await;
    let held = written.load(Ordering::SeqCst);
    phone.still_serves("w3").await;
    assert!(written.load(Ordering::SeqCst) <= held.max(DOWN + 2 * MIB), "the server is not read on: {held}");
    phone.says(json!({ "op": "credit", "id": "w1", "bytes": 10 }));
    let Got::Data { bytes, .. } = phone.next().await else { panic!() };
    assert_eq!(bytes.len(), 10);

    phone.says(json!({ "op": "cancel", "id": "w1" }));
    timeout(LONG, is_closed.recv()).await.expect("the connection is closed");
    phone.says(json!({ "op": "credit", "id": "w1", "bytes": 10 }));
    phone.says(json!({ "op": "cancel", "id": "w1" }));
    phone.data("w1", 7, b"late");
    phone.still_serves("w4").await;
}

/// The words a stream fails with, and no `end` after an answer that broke off.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_fails_says_so() {
    let port = serve(|asked, mut stream| async move {
        let answer = match asked.path() {
            "/short" => b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\nonly this".to_vec(),
            "/none" => Vec::new(),
            "/other" => b"SSH-2.0-OpenSSH\r\n\r\n".to_vec(),
            "/switch" => b"HTTP/1.1 101 Switching Protocols\r\nupgrade: x\r\nconnection: upgrade\r\n\r\n".to_vec(),
            "/many" => format!("HTTP/1.1 200 OK\r\n{}\r\n", "a: b\r\n".repeat(201)).into_bytes(),
            "/most" => format!("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n{}\r\n", "a: b\r\n".repeat(199)).into_bytes(),
            "/cookies" => format!("HTTP/1.1 200 OK\r\n{}\r\n", "set-cookie: a=b\r\n".repeat(51)).into_bytes(),
            // Under a record on the wire, over it with its escapes.
            "/quoted" => format!("HTTP/1.1 200 OK\r\nx: {}\r\n\r\n", "\"".repeat(40_000)).into_bytes(),
            _ => format!("HTTP/1.1 200 OK\r\nx: {}\r\n\r\n", "x".repeat(70_000)).into_bytes(),
        };
        let _ = stream.write_all(&answer).await;
        let _ = stream.shutdown().await;
        hung_up(&mut stream).await;
    })
    .await;
    let mut phone = Phone::new().await;
    phone.open("p", port).await;
    phone.gets("w1", "/short");
    let (head, body, end) = phone.answer("w1").await;
    assert_eq!((head["end"].as_bool(), body.as_slice(), end), (Some(false), &b"only this"[..], Err("failed".to_owned())));
    for (at, (path, word)) in
        [("/none", "failed"), ("/other", "failed"), ("/switch", "failed"), ("/many", "limit"), ("/cookies", "limit"), ("/quoted", "limit"), ("/long", "limit")]
            .into_iter()
            .enumerate()
    {
        let id = format!("w1{at}");
        phone.gets(&id, path);
        assert_eq!(phone.said().await, json!({ "type": "web-page", "op": "error", "id": id, "word": word }), "{path}");
    }
    phone.gets("w2", "/most");
    assert_eq!(phone.answer("w2").await.0["headers"].as_array().unwrap().len(), 200);
    phone.still_serves("w3").await;
}

/// An answer may begin while the body goes on, and one that is complete before the body ends it: the connection is closed and what
/// the phone still sends is dropped.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_is_over_before_the_body_ends_the_body() {
    let (closed, mut is_closed) = mpsc::unbounded_channel();
    let port = serve(move |mut asked, mut stream| {
        let closed = closed.clone();
        async move {
            if asked.path() == "/both" {
                stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\nabc").await.unwrap();
                assert_eq!(asked.body(&mut stream).await, b"12345");
                stream.write_all(b"def").await.unwrap();
                return;
            }
            stream.write_all(b"HTTP/1.1 413 Too Large\r\ncontent-length: 2\r\n\r\nno").await.unwrap();
            hung_up(&mut stream).await;
            let _ = closed.send(());
        }
    })
    .await;
    let mut phone = Phone::new().await;
    phone.open("p", port).await;
    let mut ask = request("w1", "POST", "/no");
    (ask["length"], ask["end"]) = (json!(10 * MIB), json!(false));
    phone.says(ask);
    let (head, body, end) = phone.answer("w1").await;
    assert_eq!((head["status"].as_u64(), body.as_slice(), end), (Some(413), &b"no"[..], Ok(())));
    timeout(LONG, is_closed.recv()).await.expect("the connection is closed");
    phone.data("w1", 0, &[1; 1000]);
    phone.says(json!({ "op": "end", "id": "w1" }));
    phone.still_serves("w2").await;

    let mut ask = request("w3", "POST", "/both");
    (ask["length"], ask["end"]) = (json!(5), json!(false));
    phone.says(ask);
    let Got::Said(head, bytes) = phone.next().await else { panic!() };
    assert_eq!((head["op"].as_str(), head["end"].as_bool(), bytes.as_slice()), (Some("head"), Some(false), &b"abc"[..]));
    phone.data("w3", 0, b"12345");
    phone.says(json!({ "op": "end", "id": "w3" }));
    let mut rest = Vec::new();
    loop {
        match phone.next().await {
            Got::Data { bytes, .. } => rest.extend(bytes),
            Got::Said(message, _) if message["op"] == "credit" => {}
            Got::Said(message, _) => break assert_eq!(message["op"], "end"),
        }
    }
    assert_eq!(rest, b"def");
}

/// The page's address: `localhost` on both families, a literal only as itself, no proxy and nothing else asked; the words of what
/// is refused.
#[tokio::test(flavor = "multi_thread")]
async fn an_opening_reaches_the_named_port_or_says_why_not() {
    let (proxy, proxied, _) = serve_on("127.0.0.1:0", nothing).await;
    for name in ["http_proxy", "HTTP_PROXY", "https_proxy", "all_proxy", "ALL_PROXY"] {
        // SAFETY: nextest runs each test in a process of its own, and nothing reads the environment yet.
        unsafe { std::env::set_var(name, format!("http://127.0.0.1:{proxy}")) };
    }
    let (v6, on_v6, mut v6_requests) = serve_on("[::1]:0", nothing).await;
    let mut phone = Phone::new().await;
    phone.opens("p", &format!("http://localhost:{v6}"));
    assert_eq!(phone.said().await["op"], "opened", "a server on ::1 alone");
    // `opened` can be told before the server has accepted the connection.
    assert_eq!(timeout(LONG, v6_requests.recv()).await.expect("the connection is accepted"), Some(None), "no request");
    assert_eq!(on_v6.load(Ordering::SeqCst), 1, "one connection");
    phone.still_serves("w1").await;
    assert_eq!(on_v6.load(Ordering::SeqCst), 2);

    let refused = |page: &str, word: &str| json!({ "type": "web-page", "op": "refused", "page": page, "word": word });
    let closed = |page: &str, word: &str| json!({ "type": "web-page", "op": "closed", "page": page, "word": word });
    phone.opens("p2", &format!("http://127.0.0.1:{v6}"));
    assert_eq!(phone.said().await, closed("p", "replaced"));
    assert_eq!(phone.said().await, refused("p2", "off"), "a literal is dialled as itself");
    let gone = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    phone.opens("p3", &format!("http://localhost:{gone}"));
    assert_eq!(phone.said().await, refused("p3", "off"));

    for address in ["https://localhost", "http://localhost.evil", "http://user@localhost", "http://localhost/path", "http://192.168.0.1", "http://0.0.0.0:80"] {
        phone.opens("p4", address);
        assert_eq!(phone.said().await, refused("p4", "address"), "{address}");
    }
    phone.says(json!({ "op": "open", "v": 2, "page": "p5", "address": format!("http://[::1]:{v6}"), "userAgent": "", "language": "" }));
    assert_eq!(phone.said().await, refused("p5", "version"));
    phone.guard.0.store(false, Ordering::SeqCst);
    phone.opens("p6", &format!("http://[::1]:{v6}"));
    assert_eq!(phone.said().await, refused("p6", "own"));
    assert_eq!(proxied.load(Ordering::SeqCst), 0, "no proxy is used");
}

/// The owner is asked before each connection's first byte, and a server that stopped is `off` for a stream too.
#[tokio::test(flavor = "multi_thread")]
async fn every_connection_is_checked() {
    let (tell, mut told) = mpsc::unbounded_channel();
    let port = serve(move |asked, _| {
        let _ = tell.send(asked.line);
        async {}
    })
    .await;
    let mut phone = Phone::new().await;
    phone.open("p", port).await;
    phone.guard.0.store(false, Ordering::SeqCst);
    phone.gets("w1", "/secret");
    assert_eq!(phone.said().await["word"], "own");
    assert_eq!(phone.socket("w2", "/secret", json!([])).await, json!({ "type": "web-page", "op": "socket-close", "id": "w2", "code": 1006, "reason": "" }));
    phone.guard.0.store(true, Ordering::SeqCst);
    phone.still_serves("w3").await;
    assert!(told.try_recv().is_err(), "the server saw no request");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    phone.opens("p2", &format!("http://localhost:{}", listener.local_addr().unwrap().port()));
    assert_eq!(phone.said().await["word"], "replaced");
    assert_eq!(phone.said().await["op"], "opened");
    drop(listener);
    let mut ask = request("w4", "GET", "/");
    ask["page"] = json!("p2");
    phone.says(ask);
    assert_eq!(phone.said().await["word"], "off");
}

/// The order of openings and closings: a second `open` ends the first page, a `close` before the answer comes back as `closed`, and
/// what crossed on the way is dropped.
#[tokio::test(flavor = "multi_thread")]
async fn one_page_at_a_time_and_every_order_of_opening_and_closing() {
    let (closed, mut is_closed) = mpsc::unbounded_channel();
    let port = serve(move |_, mut stream| {
        let closed = closed.clone();
        async move {
            stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\ndata: 1\n\n").await.unwrap();
            hung_up(&mut stream).await;
            let _ = closed.send(());
        }
    })
    .await;
    let address = format!("http://localhost:{port}");
    let mut phone = Phone::new().await;
    let guard = phone.guard.clone();
    let unanswered = guard.1.lock().await;
    phone.opens("p", &address);
    phone.says(json!({ "op": "close", "page": "p" }));
    assert_eq!(phone.said().await, json!({ "type": "web-page", "op": "closed", "page": "p" }), "no opened, and no word");
    phone.gets("w0", "/");
    phone.says(json!({ "op": "close", "page": "p" }));

    phone.opens("p1", &address);
    phone.opens("p", &address);
    assert_eq!(phone.said().await, json!({ "type": "web-page", "op": "closed", "page": "p1", "word": "replaced" }), "never opened");
    drop(unanswered);
    assert_eq!(phone.said().await, json!({ "type": "web-page", "op": "opened", "page": "p" }));
    for (page, before) in [("p1", "p"), ("p", "p1")] {
        phone.opens(page, &address);
        assert_eq!(phone.said().await, json!({ "type": "web-page", "op": "closed", "page": before, "word": "replaced" }), "opened before");
        assert_eq!(phone.said().await, json!({ "type": "web-page", "op": "opened", "page": page }));
    }
    phone.gets("w1", "/events");
    let Got::Said(head, bytes) = phone.next().await else { panic!() };
    assert_eq!((head["end"].as_bool(), bytes.as_slice()), (Some(false), &b"data: 1\n\n"[..]), "an event goes at once");
    let mut ask = request("w2", "GET", "/");
    ask["page"] = json!("p1");
    phone.says(ask);
    phone.says(json!({ "op": "close", "page": "p1", "reason": "protocol" }));
    phone.still_serves("w3").await;

    phone.says(json!({ "op": "close", "page": "p" }));
    assert_eq!(phone.said().await, json!({ "type": "web-page", "op": "closed", "page": "p" }));
    timeout(LONG, is_closed.recv()).await.expect("its streams end with it");
    phone.gets("w4", "/");
    phone.says(json!({ "op": "credit", "id": "w1", "bytes": 1 }));
    phone.open("p", port).await;
    phone.still_serves("w5").await;
    assert!(phone.ended.try_recv().is_err());
}

/// Whose fault: a message that breaks the page's protocol ends the page and leaves the session; a broken record ends the session.
#[tokio::test(flavor = "multi_thread")]
async fn a_fault_ends_the_page_or_the_session() {
    let port = serve(|_, mut stream| async move { hung_up(&mut stream).await }).await;
    let mut phone = Phone::new().await;
    let upload = |length: usize| {
        let mut ask = request("w1", "POST", "/");
        (ask["length"], ask["end"]) = (json!(length), json!(false));
        ask
    };
    type Fault = (&'static str, Box<dyn Fn(&mut Phone)>);
    let faults: Vec<Fault> = vec![
        ("an unknown op", Box::new(|phone| phone.says(json!({ "op": "opened", "page": "p" })))),
        ("no op", Box::new(|phone| phone.says(json!({})))),
        ("a wrong type", Box::new(|phone| phone.says(json!({ "op": "cancel", "id": 1 })))),
        ("a value over its bound", Box::new(|phone| phone.gets("w1", &format!("/{}", "p".repeat(8192))))),
        ("an id that is not the page's to use", Box::new(|phone| phone.gets("m1", "/"))),
        (
            "a request without its page",
            Box::new(|phone| {
                phone.gets("w1", "/");
                let mut ask = request("w1", "GET", "/");
                ask.as_object_mut().unwrap().shift_remove("page");
                phone.says(ask);
            }),
        ),
        (
            "an id in use",
            Box::new(|phone| {
                phone.gets("w1", "/");
                phone.gets("w1", "/");
            }),
        ),
        (
            "more credit than the window",
            Box::new(|phone| {
                phone.gets("w1", "/");
                phone.says(json!({ "op": "credit", "id": "w1", "bytes": 1 }));
            }),
        ),
        (
            "a body over its length",
            Box::new(move |phone| {
                phone.says(upload(3));
                phone.data("w1", 0, b"abcd");
            }),
        ),
        (
            "a body that ends short",
            Box::new(move |phone| {
                phone.says(upload(3));
                phone.data("w1", 0, b"ab");
                phone.says(json!({ "op": "end", "id": "w1" }));
            }),
        ),
        (
            "a body complete in a record it does not fit",
            Box::new(move |phone| {
                let mut ask = upload(3);
                ask["end"] = json!(true);
                phone.says(ask);
            }),
        ),
        (
            "flags of a request's data",
            Box::new(move |phone| {
                phone.says(upload(3));
                phone.data("w1", 1, b"abc");
            }),
        ),
        (
            "unknown flags of a socket's data",
            Box::new(|phone| {
                phone.says(json!({ "op": "socket", "page": "p", "id": "w1", "path": "/", "protocols": [], "cookie": "" }));
                phone.data("w1", 4, b"abc");
            }),
        ),
        (
            "parts of one message of two kinds",
            Box::new(|phone| {
                phone.says(json!({ "op": "socket", "page": "p", "id": "w1", "path": "/", "protocols": [], "cookie": "" }));
                phone.data("w1", 3, b"abc");
                phone.data("w1", 0, b"abc");
            }),
        ),
        (
            "data over credit",
            Box::new(|phone| {
                phone.says(json!({ "op": "socket", "page": "p", "id": "w1", "path": "/", "protocols": [], "cookie": "" }));
                for _ in 0..5 {
                    phone.data("w1", 0, &[0; 60_000]);
                }
            }),
        ),
        (
            "a close code out of range",
            Box::new(|phone| {
                phone.says(json!({ "op": "socket", "page": "p", "id": "w1", "path": "/", "protocols": [], "cookie": "" }));
                phone.says(json!({ "op": "socket-close", "id": "w1", "code": 5000, "reason": "" }));
            }),
        ),
        (
            "the end of a body for a socket",
            Box::new(|phone| {
                phone.says(json!({ "op": "socket", "page": "p", "id": "w1", "path": "/", "protocols": [], "cookie": "" }));
                phone.says(json!({ "op": "end", "id": "w1" }));
            }),
        ),
        (
            "more requests than their number",
            Box::new(|phone| {
                for at in 0..121 {
                    phone.gets(&format!("w{at}"), "/");
                }
            }),
        ),
        (
            "more sockets than their number",
            Box::new(|phone| {
                for at in 0..9 {
                    phone.says(json!({ "op": "socket", "page": "p", "id": format!("w{at}"), "path": "/", "protocols": [], "cookie": "" }));
                }
            }),
        ),
    ];
    for (what, fault) in &faults {
        phone.open("p", port).await;
        fault(&mut phone);
        assert_eq!(phone.said().await, json!({ "type": "web-page", "op": "closed", "page": "p", "word": "protocol" }), "{what}");
        phone.gets("w1", "/");
    }
    // A close that names no page is the fault of the open one.
    for message in [json!({ "op": "close" }), json!({ "op": "close", "page": 1 }), json!({ "op": "close", "page": "" })] {
        phone.open("p", port).await;
        phone.says(message.clone());
        assert_eq!(phone.said().await, json!({ "type": "web-page", "op": "closed", "page": "p", "word": "protocol" }), "{message}");
    }
    // An opening that is no opening ends the page before it, as any `open` does.
    phone.open("p", port).await;
    phone.says(json!({ "op": "open", "v": 1, "page": "p2", "address": "http://localhost", "userAgent": "a".repeat(513), "language": "" }));
    assert_eq!(phone.said().await["word"], "replaced");
    assert_eq!(phone.said().await, json!({ "type": "web-page", "op": "closed", "page": "p2", "word": "protocol" }));
    phone.open("p", port).await;
    phone.still_serves("w1").await;
    assert!(phone.ended.try_recv().is_err(), "the session goes on");

    // All that `STREAMS` allows at once is no fault.
    for at in 0..120 {
        phone.gets(&format!("wr{at}"), "/");
    }
    for at in 0..8 {
        phone.says(json!({ "op": "socket", "page": "p", "id": format!("ws{at}"), "path": "/", "protocols": [], "cookie": "" }));
    }
    phone.says(json!({ "op": "cancel", "id": "wr7" }));
    phone.still_serves("w2").await;

    let part = [&[PART_TAG][..], &0u32.to_be_bytes(), &2u32.to_be_bytes(), &[b'x'; 256 * 1024]].concat();
    let broken: [(&str, &[u8]); 5] = [
        ("a header cut short", &[PAGE_TAG, 0]),
        ("an id cut short", &[PAGE_TAG, 0, 3, b'w']),
        ("a bad id", &[PAGE_TAG, 0, 1, b'.']),
        ("a broken attached envelope", b"\x04\x0abody.bytes\0\0\0\x09{\"a\":1}"),
        ("a message in parts", &part),
    ];
    for (what, record) in broken {
        let mut phone = Phone::new().await;
        phone.open("p", port).await;
        phone.sends(record);
        assert_eq!(timeout(LONG, phone.ended.recv()).await.unwrap().unwrap(), "protocol-error", "{what}");
    }
}

/// A WebSocket server: it takes `chat` of the protocols offered and echoes, and some texts are orders.
async fn socket_server() -> u16 {
    use tungstenite::handshake::server::{Request, Response};
    use tungstenite::protocol::CloseFrame;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                #[allow(clippy::result_large_err, reason = "the shape tungstenite asks for")]
                let agree = |request: &Request, mut response: Response| {
                    let header =
                        |name: &str| request.headers().get(name).map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned()).unwrap_or_default();
                    if header("sec-websocket-protocol").split(", ").any(|name| name == "chat") {
                        response.headers_mut().insert("sec-websocket-protocol", "chat".parse().unwrap());
                    }
                    response.headers_mut().append("set-cookie", "ws=1; HttpOnly".parse().unwrap());
                    assert_eq!(header("origin"), format!("http://{}", header("host")));
                    assert_eq!((header("sec-fetch-site").as_str(), header("user-agent").as_str()), ("same-origin", "Phone/1"));
                    Ok(response)
                };
                let Ok(mut socket) = tokio_tungstenite::accept_hdr_async(stream, agree).await else { return };
                while let Some(Ok(message)) = socket.next().await {
                    let close = |code: u16, reason: &str| tungstenite::Message::Close(Some(CloseFrame { code: code.into(), reason: reason.into() }));
                    let answer = match &message {
                        tungstenite::Message::Text(text) if text.as_str() == "close" => close(4001, "bye"),
                        tungstenite::Message::Text(text) if text.as_str() == "bare" => tungstenite::Message::Close(None),
                        tungstenite::Message::Text(text) if text.as_str() == "drop" => return,
                        tungstenite::Message::Text(text) if text.as_str() == "huge" => tungstenite::Message::Binary(vec![0; 4 * MIB + 1].into()),
                        tungstenite::Message::Text(_) | tungstenite::Message::Binary(_) => message,
                        _ => continue,
                    };
                    let _ = socket.send(answer).await;
                }
            });
        }
    });
    port
}

/// Text and binary both ways, the largest message in parts, and every way a socket ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_socket_carries_messages_in_parts_and_its_close_codes() {
    let port = socket_server().await;
    let mut phone = Phone::new().await;
    phone.open("p", port).await;
    let opened = |id: &str, protocol: &str| json!({ "type": "web-page", "op": "socket-open", "id": id, "protocol": protocol });
    let closed = |id: &str, code: u16, reason: &str| json!({ "type": "web-page", "op": "socket-close", "id": id, "code": code, "reason": reason });
    assert_eq!(phone.socket("w1", "/ws?a=b", json!(["other", "chat"])).await, opened("w1", "chat"));
    phone.data("w1", 1, "글".as_bytes());
    assert_eq!(phone.message("w1").await, (true, "글".as_bytes().to_vec(), 1));
    phone.data("w1", 0, b"");
    assert_eq!(phone.message("w1").await, (false, Vec::new(), 1), "an empty message");
    phone.data("w1", 3, b"in ");
    phone.data("w1", 3, b"three ");
    phone.data("w1", 1, b"parts");
    assert_eq!(phone.message("w1").await, (true, b"in three parts".to_vec(), 1));

    let largest = pattern(4 * MIB);
    phone.uploads("w1", 0, &largest).await;
    let (text, bytes, parts) = phone.message("w1").await;
    assert!(!text && bytes == largest && parts > 60, "4 MiB there and back in {parts} parts");

    phone.says(json!({ "op": "socket-close", "id": "w1", "code": 3000, "reason": "done" }));
    phone.data("w1", 0, b"after its close");
    assert_eq!(phone.said().await, closed("w1", 3000, "done"), "the server's answer to the page's close");
    phone.says(json!({ "op": "socket-close", "id": "w1", "code": 3000, "reason": "again" }));

    for (at, (order, code, reason)) in [("close", 4001, "bye"), ("bare", 1005, ""), ("drop", 1006, ""), ("huge", 1009, "")].into_iter().enumerate() {
        let id = format!("wc{at}");
        assert_eq!(phone.socket(&id, "/", json!([])).await, opened(&id, ""));
        phone.data(&id, 1, order.as_bytes());
        assert_eq!(phone.said().await, closed(&id, code, reason), "{order}");
    }
    assert_eq!(phone.socket("w2", "/", json!([])).await, opened("w2", ""));
    phone.says(json!({ "op": "socket-close", "id": "w2", "code": 1005, "reason": "" }));
    assert_eq!(phone.said().await, closed("w2", 1005, ""), "a close without a code");
    assert_eq!(phone.socket("w3", "/", json!(["nothing"])).await, closed("w3", 1006, ""), "no protocol of the ones offered");

    // A page's close while the server has not agreed yet.
    let silent = serve(|_, mut stream| async move { hung_up(&mut stream).await }).await;
    phone.opens("p", &format!("http://localhost:{silent}"));
    assert_eq!(phone.said().await["word"], "replaced");
    assert_eq!(phone.said().await["op"], "opened");
    phone.says(json!({ "op": "socket", "page": "p", "id": "w4", "path": "/", "protocols": [], "cookie": "" }));
    phone.says(json!({ "op": "socket-close", "id": "w4", "code": 1000, "reason": "" }));
    assert_eq!(phone.said().await, closed("w4", 1006, ""));
}

/// `HttpOnly` cookies stay on the PC and go with the next requests, on a later session of the same phone too; another address and
/// an unpair forget them.
#[tokio::test(flavor = "multi_thread")]
async fn cookies_of_both_kinds() {
    let port = serve(|asked, mut stream| async move {
        let cookie = asked.header("cookie").unwrap_or("none").to_owned();
        let set = if asked.path() == "/login" { "set-cookie: s=secret; HttpOnly; Path=/\r\nset-cookie: r=1; Path=/; SameSite=Strict; Secure\r\n" } else { "" };
        stream.write_all(format!("HTTP/1.1 200 OK\r\n{set}content-length: {}\r\n\r\n{cookie}", cookie.len()).as_bytes()).await.unwrap();
    })
    .await;
    let mut phone = Phone::new().await;
    phone.open("p", port).await;
    phone.gets("w1", "/login");
    let (head, body, _) = phone.answer("w1").await;
    assert_eq!(body, b"none");
    assert_eq!(
        head["cookies"],
        json!([{ "name": "s", "value": "", "path": "/", "expires": 0, "sameSite": "lax" }, { "name": "r", "value": "1", "path": "/", "expires": null, "sameSite": "strict" }])
    );
    assert_eq!(head["headers"], json!([["content-length", "4"]]), "no set-cookie line crosses");
    let mut ask = request("w2", "GET", "/");
    ask["cookie"] = json!("r=1");
    phone.says(ask);
    assert_eq!(phone.answer("w2").await.1, b"s=secret; r=1");

    let mut later = Phone::with(phone.pages.clone(), phone.guard.clone(), true).await;
    later.open("p", port).await;
    later.gets("w1", "/");
    assert_eq!(later.answer("w1").await.1, b"s=secret", "a new session of the same phone");
    let other = serve(nothing).await;
    later.opens("p", &format!("http://localhost:{other}"));
    assert_eq!(later.said().await["word"], "replaced");
    assert_eq!(later.said().await["op"], "opened");
    later.opens("p", &format!("http://localhost:{port}"));
    assert_eq!(later.said().await["word"], "replaced");
    assert_eq!(later.said().await["op"], "opened");
    later.gets("w2", "/login");
    assert_eq!(later.answer("w2").await.1, b"none", "another address forgot them");

    later.pages.forget("cred-1");
    let mut anew = Phone::with(phone.pages.clone(), phone.guard.clone(), true).await;
    anew.open("p", port).await;
    anew.gets("w1", "/");
    assert_eq!(anew.answer("w1").await.1, b"none", "an unpair did");
}

/// A session kept without a leg keeps its page, its streams and its socket, and goes on where it was once a leg carries it again. An
/// unpair ends every connection at once and opens nothing after it; so does the session's end.
#[tokio::test(flavor = "multi_thread")]
async fn a_kept_session_keeps_its_page_and_an_ended_one_closes_every_connection() {
    let go = Arc::new(tokio::sync::Notify::new());
    let (closed, mut is_closed) = mpsc::unbounded_channel();
    let going = go.clone();
    let port = serve(move |_, mut stream| {
        let (go, closed) = (going.clone(), closed.clone());
        async move {
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\nfirst").await.unwrap();
            go.notified().await;
            stream.write_all(b" second").await.unwrap();
            hung_up(&mut stream).await;
            let _ = closed.send(());
        }
    })
    .await;
    let mut phone = Phone::new().await;
    phone.open("p", port).await;
    phone.gets("w1", "/");
    let Got::Said(_, first) = phone.next().await else { panic!() };
    assert_eq!(first, b"first");
    phone.session.relay_detached();
    go.notify_one();
    assert!(timeout(Duration::from_millis(300), phone.record()).await.is_err(), "nothing is sent while it is kept");
    assert!(phone.session.held_bytes() >= " second".len(), "what the page holds counts for the session");
    phone.session.relay_attached();
    let Got::Data { bytes, .. } = phone.next().await else { panic!() };
    assert_eq!(bytes, b" second");
    phone.still_serves("w2").await;

    phone.revocation.revoke();
    timeout(LONG, is_closed.recv()).await.expect("an unpair closes the server's connection");
    phone.opens("p", &format!("http://localhost:{port}"));
    phone.says(json!({ "op": "anything" }));
    assert!(timeout(Duration::from_millis(300), phone.record()).await.is_err(), "nothing opens after it");

    let mut phone = Phone::with(phone.pages.clone(), phone.guard.clone(), true).await;
    phone.open("p", port).await;
    phone.gets("w1", "/");
    phone.next().await;
    phone.session.close(EndReason::SessionEnded);
    go.notify_one();
    timeout(LONG, is_closed.recv()).await.expect("the session's end closes it");
}

/// A socket goes on across the time its session is kept without a leg: what its server says meanwhile comes after it.
#[tokio::test(flavor = "multi_thread")]
async fn a_socket_lives_through_a_kept_session() {
    let port = socket_server().await;
    let mut phone = Phone::new().await;
    phone.open("p", port).await;
    assert_eq!(phone.socket("w1", "/", json!([])).await["op"], "socket-open");
    phone.session.relay_detached();
    phone.data("w1", 1, b"meanwhile");
    assert!(timeout(Duration::from_millis(300), phone.record()).await.is_err(), "nothing is sent while it is kept");
    phone.session.relay_attached();
    assert_eq!(phone.message("w1").await.1, b"meanwhile");
    phone.data("w1", 0, b"after");
    assert_eq!(phone.message("w1").await.1, b"after");
}

/// What credit does not count is bounded too: records without a byte for a server that takes none end their socket, and openings
/// whose answers cannot leave end the session. An opening that is none is answered, a session's first message too.
#[tokio::test(flavor = "multi_thread")]
async fn records_and_answers_that_only_pile_up_come_to_an_end() {
    let port = serve(|_, mut stream| async move { hung_up(&mut stream).await }).await;
    let mut phone = Phone::new().await;
    phone.says(json!({ "op": "open", "v": 1, "page": "p", "address": 1, "userAgent": "", "language": "" }));
    assert_eq!(phone.said().await, json!({ "type": "web-page", "op": "closed", "page": "p", "word": "protocol" }));
    phone.open("p", port).await;
    phone.says(json!({ "op": "socket", "page": "p", "id": "w1", "path": "/", "protocols": [], "cookie": "" }));
    for _ in 0..4096 {
        phone.data("w1", 0, b"");
    }
    assert!(phone.session.held_bytes() >= 4096, "they count for the session: {}", phone.session.held_bytes());
    phone.data("w1", 0, b"");
    assert_eq!(phone.said().await, json!({ "type": "web-page", "op": "socket-close", "id": "w1", "code": 1006, "reason": "" }));
    phone.still_serves("w2").await;

    phone.session.relay_detached();
    for at in 0..100 {
        phone.opens(&format!("q{at}"), "no address");
    }
    assert_eq!(timeout(LONG, phone.ended.recv()).await.unwrap().unwrap(), "protocol-error");
}

/// The offer is a member of the challenge, and a phone page of today neither answers it nor is asked anything: its hello is what
/// it was. A session without binary records takes no page: such a message goes where it went.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_phone_page_is_as_it_was() {
    let flags = challenge_flags(true, true, true);
    assert!(flags.contains(&"webPage") && !challenge_flags(true, true, false).contains(&"webPage"));
    let old: Vec<&str> = flags.iter().copied().filter(|flag| *flag != "webPage").collect();
    let members = |flags: &[&str]| {
        let challenge = Challenge::create(flags);
        let options = ClientHandshakeOptions { transport: true, binary_records: true, resume: true, ..Default::default() };
        let identity = ServerIdentity::generate();
        let (hello, _) = create_client_handshake(&identity.pairing(), &challenge, options).unwrap();
        accept_client_hello(&identity, &challenge, &hello).expect("taken");
        hello.as_object().unwrap().keys().cloned().collect::<Vec<_>>()
    };
    assert_eq!(members(&flags), members(&old));

    let guard = Guard::admitting();
    let mut phone = Phone::with(Arc::default(), guard, false).await;
    let text = json!({ "type": "web-page", "op": "close", "page": "p" }).to_string();
    let Sealed::Binary(sealed) = phone.channel.seal(text.as_bytes(), true).unwrap() else { panic!() };
    phone.session.receive_relay(&encode_record(&sealed).unwrap()[0]);
    assert_eq!(*phone.delivered.lock().unwrap(), [text]);
}

/// The streams take turns, a record each, and what is said between them goes ahead of them.
#[tokio::test(flavor = "multi_thread")]
async fn the_streams_of_a_page_take_turns() {
    let port = serve(|_, mut stream| async move {
        let body = vec![1; MIB];
        // So large a head that three of them are more than two whole records.
        stream.write_all(format!("HTTP/1.1 200 OK\r\nx: {}\r\ncontent-length: {MIB}\r\n\r\n", "x".repeat(50_000)).as_bytes()).await.unwrap();
        let _ = stream.write_all(&body).await;
        hung_up(&mut stream).await;
    })
    .await;
    let mut phone = Phone::new().await;
    phone.open("p", port).await;
    // Parked, every stream gets a record ready; then they leave in turn.
    phone.session.relay_detached();
    for id in ["w1", "w2", "w3"] {
        phone.gets(id, "/");
    }
    let ready = async {
        while phone.session.held_bytes() < 3 * 50_000 {
            mixdog_rt::time::sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(LONG, ready).await.expect("three records wait");
    phone.session.relay_attached();
    let mut order: Vec<String> = Vec::new();
    while ["w1", "w2", "w3"].iter().any(|id| order.iter().filter(|of| of == id).count() < 3) {
        match phone.next().await {
            Got::Said(message, _) if message["op"] == "head" => order.push(message["id"].as_str().unwrap().to_owned()),
            Got::Data { id, flags, .. } => {
                assert_eq!(flags & 1, 0, "no stream waits for another to finish: {id} did after {order:?}");
                order.push(id);
            }
            _ => {}
        }
    }
    let mut first = order[..3].to_vec();
    first.sort();
    assert_eq!(first, ["w1", "w2", "w3"], "{order:?}");
}
