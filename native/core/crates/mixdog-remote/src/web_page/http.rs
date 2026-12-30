//! The address of a page, the connection to its server, and one request over it (docs/remote-web-page.md §4). Every request has a
//! connection of its own, polled by the request's task alone, so ending the task closes it.

use std::convert::Infallible;
use std::future::Future;
use std::net::IpAddr;
use std::net::Ipv4Addr;
use std::net::Ipv6Addr;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Context;
use std::task::Poll;

use bytes::Bytes;
use http::HeaderMap;
use http::HeaderName;
use http::HeaderValue;
use http::StatusCode;
use http::header;
use hyper::body::Body;
use hyper::body::Frame;
use hyper::body::Incoming;
use hyper::body::SizeHint;
use hyper_util::rt::TokioIo;
use tokio::net::TcpSocket;
use tokio::net::TcpStream;

use super::Credit;
use super::Out;
use super::Part;
use super::Site;
use super::Upload;
use super::wire;
use crate::transport::consts::PAGE_RECORD_BYTES;

/// The words of a stream's `error`, and of an opening's `refused`.
const OWN: &str = "own";
const OFF: &str = "off";
const FAILED: &str = "failed";
const LIMIT: &str = "limit";

/// Header lines read of an answer: the ones passed on, its cookies, and the connection's own.
const MAX_RAW_HEADERS: usize = wire::MAX_HEADERS + wire::MAX_COOKIES + 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Host {
    Localhost,
    V4,
    V6,
}

/// `http://<host>:<port>`, nothing else.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Address {
    host: Host,
    port: u16,
}

impl Address {
    pub fn parse(text: &str) -> Option<Self> {
        let rest = text.strip_prefix("http://")?;
        let (host, port) = [("localhost", Host::Localhost), ("127.0.0.1", Host::V4), ("[::1]", Host::V6)]
            .into_iter()
            .find_map(|(name, host)| rest.strip_prefix(name).map(|port| (host, port)))?;
        let port = match port.strip_prefix(':') {
            None if port.is_empty() => 80,
            Some(digits) if !digits.starts_with('0') && digits.bytes().all(|b| b.is_ascii_digit()) => digits.parse().ok()?,
            _ => return None,
        };
        Some(Self { host, port })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// What a browser names it: port 80 goes unsaid.
    fn authority(&self) -> String {
        let host = match self.host {
            Host::Localhost => "localhost",
            Host::V4 => "127.0.0.1",
            Host::V6 => "[::1]",
        };
        if self.port == 80 { host.to_owned() } else { format!("{host}:{}", self.port) }
    }

    fn origin(&self) -> String {
        format!("http://{}", self.authority())
    }

    /// Where it is dialled, in this order. `localhost` is never asked of a resolver.
    fn dialled(&self) -> &'static [IpAddr] {
        const V4: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
        const V6: IpAddr = IpAddr::V6(Ipv6Addr::LOCALHOST);
        match self.host {
            Host::Localhost => &[V4, V6],
            Host::V4 => &[V4],
            Host::V6 => &[V6],
        }
    }
}

/// Windows sends a refused SYN twice again, half a second apart; on loopback the first refusal is the answer (as libuv does).
#[cfg(windows)]
fn refuse_at_once(socket: &TcpSocket) -> std::io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock;
    let once = WinSock::TCP_INITIAL_RTO_PARAMETERS {
        Rtt: WinSock::TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS,
        MaxSynRetransmissions: WinSock::TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS as u8,
    };
    let mut returned = 0;
    // SAFETY: a socket this call borrows, an in-buffer of the size given and an out-pointer for the byte count.
    let answer = unsafe {
        WinSock::WSAIoctl(
            socket.as_raw_socket() as WinSock::SOCKET,
            WinSock::SIO_TCP_INITIAL_RTO,
            (&raw const once).cast(),
            size_of_val(&once) as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
            None,
        )
    };
    // SAFETY: reads the error of this thread's last socket call.
    if answer == 0 { Ok(()) } else { Err(std::io::Error::from_raw_os_error(unsafe { WinSock::WSAGetLastError() })) }
}

async fn connect(to: SocketAddr) -> std::io::Result<TcpStream> {
    let socket = if to.is_ipv4() { TcpSocket::new_v4() } else { TcpSocket::new_v6() }?;
    // A failure leaves the system's own timing.
    #[cfg(windows)]
    let _ = refuse_at_once(&socket);
    let stream = socket.connect(to).await?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

/// A connection to the page's server, whose owner may be shown: nothing has been sent on it. Or the word that refuses it.
pub async fn dial(site: &Site) -> Result<TcpStream, &'static str> {
    for ip in site.address.dialled() {
        let Ok(stream) = connect(SocketAddr::new(*ip, site.address.port)).await else { continue };
        let (Ok(theirs), Ok(ours)) = (stream.peer_addr(), stream.local_addr()) else { return Err(OFF) };
        return if site.pages.admits(theirs, ours).await { Ok(stream) } else { Err(OWN) };
    }
    Err(OFF)
}

/// What the PC says itself, or what belongs to one connection: not taken from the phone.
fn said_here(name: &str) -> bool {
    matches!(name, "host" | "cookie" | "origin" | "referer" | "expect" | "content-length" | "user-agent" | "accept-language" | "accept-encoding")
        || of_connection(name)
        || name.starts_with("sec-")
}

fn of_connection(name: &str) -> bool {
    matches!(name, "connection" | "upgrade" | "te" | "trailer" | "transfer-encoding" | "keep-alive") || name.starts_with("proxy-")
}

/// The headers the PC says for the page in every request.
pub fn headers_of(site: &Site, path: &str, readable: &str, origin: bool) -> Result<HeaderMap, &'static str> {
    let mut headers = HeaderMap::new();
    let mut say = |name: HeaderName, value: String| -> Result<(), &'static str> {
        if !value.is_empty() {
            headers.insert(name, HeaderValue::from_maybe_shared(Bytes::from(value)).map_err(|_| FAILED)?);
        }
        Ok(())
    };
    say(header::HOST, site.address.authority())?;
    say(header::USER_AGENT, site.user_agent.clone())?;
    say(header::ACCEPT_LANGUAGE, site.language.clone())?;
    say(HeaderName::from_static("sec-fetch-site"), "same-origin".to_owned())?;
    if origin {
        say(header::ORIGIN, site.address.origin())?;
    }
    say(header::COOKIE, site.jar.header(readable, path, mixdog_rt::time::now_ms()))?;
    Ok(headers)
}

/// The request line's target. Browsers write every character a URI of the `http` crate takes; one of the few others the contract
/// lets through goes escaped.
pub fn target(path: &str) -> Result<http::Uri, &'static str> {
    let plain = path.parse::<http::uri::PathAndQuery>().or_else(|_| {
        let escaped: String = path
            .chars()
            .map(|c| if matches!(c, '"' | '<' | '>' | '\\' | '^' | '`' | '{' | '|' | '}') { format!("%{:02X}", c as u32) } else { c.to_string() })
            .collect();
        escaped.parse()
    });
    Ok(http::Uri::from(plain.map_err(|_: http::uri::InvalidUri| FAILED)?))
}

/// The connection's own future: the server side of one exchange. It moves only while something of the exchange is polled.
pub struct Server(Option<Pin<Box<dyn Future<Output = ()> + Send>>>);

impl Server {
    pub fn new(connection: impl Future<Output = ()> + Send + 'static) -> Self {
        Self(Some(Box::pin(connection)))
    }

    fn poll(&mut self, cx: &mut Context<'_>) {
        if self.0.as_mut().is_some_and(|connection| connection.as_mut().poll(cx).is_ready()) {
            self.0 = None;
        }
    }

    /// Awaits `work` with the connection moving.
    pub async fn during<F: Future>(&mut self, work: F) -> F::Output {
        let mut work = std::pin::pin!(work);
        std::future::poll_fn(|cx| {
            self.poll(cx);
            work.as_mut().poll(cx)
        })
        .await
    }
}

pub fn client() -> hyper::client::conn::http1::Builder {
    let mut builder = hyper::client::conn::http1::Builder::new();
    // An answer's head over a record is over the bound anyway, and no read holds more than one.
    builder.max_buf_size(PAGE_RECORD_BYTES).max_headers(MAX_RAW_HEADERS);
    builder
}

pub fn word_of(error: &hyper::Error) -> &'static str {
    if error.is_parse_too_large() { LIMIT } else { FAILED }
}

/// The phone's upload as the request's body.
struct Sending {
    upload: Arc<Upload>,
    left: u64,
}

impl Body for Sending {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        match self.upload.poll(cx) {
            Poll::Ready(Part::Data { bytes, .. }) => {
                self.left -= bytes.len() as u64;
                Poll::Ready(Some(Ok(Frame::data(bytes.into()))))
            }
            Poll::Ready(Part::Close { .. }) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.left)
    }
}

/// The body of an answer as it comes off the connection.
struct Answer {
    server: Server,
    body: Incoming,
    /// Read and over what the last [`fill`](Self::fill) took.
    rest: Bytes,
    done: bool,
    broken: bool,
}

impl Answer {
    /// Puts what the server has sent into `buffer`, up to `most` bytes; with `wait` at least one, unless the body is over.
    async fn fill(&mut self, buffer: &mut Vec<u8>, most: usize, wait: bool) {
        let mut idle = false;
        std::future::poll_fn(|cx| {
            loop {
                let taken = self.rest.split_to(self.rest.len().min(most - buffer.len()));
                buffer.extend_from_slice(&taken);
                self.done |= self.rest.is_empty() && self.body.is_end_stream();
                if buffer.len() == most || self.done || self.broken {
                    return Poll::Ready(());
                }
                self.server.poll(cx);
                match Pin::new(&mut self.body).poll_frame(cx) {
                    Poll::Ready(Some(Ok(frame))) => {
                        // Trailers have no place in the contract.
                        self.rest = frame.into_data().unwrap_or_default();
                        idle = false;
                    }
                    Poll::Ready(Some(Err(_))) => self.broken = true,
                    Poll::Ready(None) => self.done = true,
                    // Asking for a frame is what lets the connection read one: it is polled once more.
                    Poll::Pending if !std::mem::replace(&mut idle, true) => {}
                    Poll::Pending => {
                        idle = false;
                        return if buffer.is_empty() && wait { Poll::Pending } else { Poll::Ready(()) };
                    }
                }
            }
        })
        .await;
    }
}

fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|b| char::from(*b)).collect()
}

/// An answer's headers for the phone: in their order, without the connection's own and the cookies.
fn passed_on(headers: &HeaderMap) -> Vec<(String, String)> {
    let named = |name: &str| {
        let lists = headers.get_all(header::CONNECTION).iter();
        lists.filter_map(|value| value.to_str().ok()).flat_map(|list| list.split(',')).any(|token| token.trim().eq_ignore_ascii_case(name))
    };
    headers
        .iter()
        .filter(|(name, _)| *name != header::SET_COOKIE && !of_connection(name.as_str()) && !named(name.as_str()))
        .map(|(name, value)| (name.as_str().to_owned(), latin1(value.as_bytes())))
        .collect()
}

/// Serves one request and returns its last record.
pub async fn serve(request: wire::Request, upload: &Arc<Upload>, credit: &Credit, out: &Out) -> Vec<u8> {
    exchange(request, upload, credit, out).await.unwrap_or_else(|word| wire::error(&out.id, word))
}

async fn exchange(request: wire::Request, upload: &Arc<Upload>, credit: &Credit, out: &Out) -> Result<Vec<u8>, &'static str> {
    let site = &*out.site;
    let safe = matches!(request.method.as_str(), "GET" | "HEAD");
    let mut headers = headers_of(site, &request.path, &request.cookie, !safe)?;
    let fixed = |value: String| HeaderValue::try_from(value).map_err(|_| FAILED);
    headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    // One request a connection.
    headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
    headers.insert("sec-fetch-dest", fixed(if request.dest.is_empty() { "empty".to_owned() } else { request.dest })?);
    if !safe {
        // Left to hyper, a body of no bytes would go unsaid, which some servers answer with 411.
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(request.length));
    }
    if !request.mode.is_empty() {
        headers.insert("sec-fetch-mode", fixed(request.mode)?);
    }
    if !request.referer.is_empty() {
        headers.insert(header::REFERER, fixed(site.address.origin() + &request.referer)?);
    }
    for (name, value) in request.headers.into_iter().filter(|(name, _)| !said_here(name)) {
        let name = HeaderName::try_from(name).map_err(|_| FAILED)?;
        headers.append(name, HeaderValue::from_maybe_shared(Bytes::from(value)).map_err(|_| FAILED)?);
    }
    let mut message = http::Request::new(Sending { upload: upload.clone(), left: request.length });
    *message.method_mut() = http::Method::from_bytes(request.method.as_bytes()).map_err(|_| FAILED)?;
    *message.uri_mut() = target(&request.path)?;
    *message.headers_mut() = headers;

    let stream = dial(site).await?;
    let (mut sender, connection) = client().handshake(TokioIo::new(stream)).await.map_err(|error| word_of(&error))?;
    let mut server = Server::new(async move {
        let _ = connection.await;
    });
    let answer = server.during(sender.send_request(message)).await.map_err(|error| word_of(&error))?;
    let (parts, body) = answer.into_parts();
    if parts.status == StatusCode::SWITCHING_PROTOCOLS {
        return Err(FAILED);
    }
    let status_text = match parts.extensions.get::<hyper::ext::ReasonPhrase>() {
        Some(reason) => latin1(reason.as_bytes()),
        None => parts.status.canonical_reason().unwrap_or_default().to_owned(),
    };
    let cookies = site.jar.take(parts.headers.get_all(header::SET_COOKIE).iter().map(HeaderValue::as_bytes), &request.path, mixdog_rt::time::now_ms());
    let head = wire::Head { status: parts.status.as_u16(), status_text, headers: passed_on(&parts.headers), cookies };
    let head = wire::HeadRecord::new(&out.id, head).ok_or(LIMIT)?;

    let mut answer = Answer { server, body, rest: Bytes::new(), done: false, broken: false };
    let mut bytes = Vec::new();
    answer.fill(&mut bytes, head.room, false).await;
    credit.spend(bytes.len());
    site.down.fetch_add(bytes.len() as u64, std::sync::atomic::Ordering::Relaxed);
    let head = head.record(&bytes, answer.done);
    if answer.done {
        return Ok(head);
    }
    answer.server.during(out.record(head)).await.map_err(|_| FAILED)?;
    loop {
        if answer.broken {
            return Err(FAILED);
        }
        let left = answer.server.during(credit.some()).await;
        bytes.clear();
        answer.fill(&mut bytes, left.min(wire::data_room(&out.id)), true).await;
        if !bytes.is_empty() {
            credit.spend(bytes.len());
            answer.server.during(out.data(0, &bytes)).await.map_err(|_| FAILED)?;
        }
        if answer.done {
            return Ok(wire::end(&out.id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[tokio::test]
    async fn the_system_takes_the_first_refusal_as_the_answer_on_both_families() {
        for socket in [TcpSocket::new_v4(), TcpSocket::new_v6()] {
            refuse_at_once(&socket.unwrap()).expect("the socket takes it");
        }
    }

    #[test]
    fn only_the_three_names_of_loopback_over_http_are_an_address() {
        let address = |host, port| Some(Address { host, port });
        for (text, expected) in [
            ("http://localhost", address(Host::Localhost, 80)),
            ("http://localhost:5173", address(Host::Localhost, 5173)),
            ("http://127.0.0.1:1", address(Host::V4, 1)),
            ("http://[::1]:65535", address(Host::V6, 65535)),
            ("http://[::1]", address(Host::V6, 80)),
            ("https://localhost", None),
            ("ws://localhost", None),
            ("HTTP://localhost", None),
            ("http://LOCALHOST", None),
            ("http://localhost.evil", None),
            ("http://localhost.", None),
            ("http://localhost.evil:80", None),
            ("http://a.localhost", None),
            ("http://localhost@evil", None),
            ("http://localhost:80@evil", None),
            ("http://user@localhost", None),
            ("http://user:pass@127.0.0.1", None),
            ("http://127.0.0.1.evil", None),
            ("http://127.0.0.10", None),
            ("http://127.1", None),
            ("http://127.0.0.2", None),
            ("http://0.0.0.0", None),
            ("http://0", None),
            ("http://::1", None),
            ("http://[::1%25lo]", None),
            ("http://[::]", None),
            ("http://[::ffff:127.0.0.1]", None),
            ("http://localhost/", None),
            ("http://localhost:80/", None),
            ("http://localhost:80?a", None),
            ("http://localhost#", None),
            ("http://localhost:", None),
            ("http://localhost:0", None),
            ("http://localhost:080", None),
            ("http://localhost:65536", None),
            ("http://localhost:+80", None),
            ("http://localhost: 80", None),
            (" http://localhost", None),
            ("http://localhost ", None),
            ("", None),
        ] {
            assert_eq!(Address::parse(text), expected, "{text}");
        }
        assert_eq!(Address::parse("http://localhost:80").unwrap().authority(), "localhost");
        assert_eq!(Address::parse("http://[::1]:81").unwrap().origin(), "http://[::1]:81");
    }

    /// Every path the contract lets through makes a request line, and stays a path: host and port are the page's alone.
    #[test]
    fn every_printable_character_goes_into_a_request_line() {
        let all: String = (0x21..=0x7eu8).filter(|b| *b != b'#').map(char::from).collect();
        for path in [format!("/{all}"), format!("/?{all}"), "//evil.example/a".to_owned(), "/%zz".to_owned()] {
            let target = target(&path).expect("a target");
            assert!(target.scheme().is_none() && target.authority().is_none(), "{path}");
        }
        assert_eq!(target("/a/{b}|c?d=[e]").unwrap().to_string(), "/a/{b}|c?d=[e]");
    }
}
