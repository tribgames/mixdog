//! One WebSocket of a page (docs/remote-web-page.md §3). To the server each part of the phone's message goes on as a frame of its
//! own; from the server a message is read whole, at most `SOCKET_MESSAGE`, and sent in parts as the phone's credit allows.

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use bytes::Bytes;
use futures::SinkExt;
use futures::StreamExt;
use futures::stream::SplitSink;
use futures::stream::SplitStream;
use http::HeaderValue;
use http::StatusCode;
use http::header;
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Error;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::protocol::frame::Frame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::frame::coding::Data;
use tokio_tungstenite::tungstenite::protocol::frame::coding::OpCode;

use super::Credit;
use super::Out;
use super::Part;
use super::Upload;
use super::http::Server;
use super::http::client;
use super::http::dial;
use super::http::headers_of;
use super::http::target;
use super::wire;
use super::wire::{MORE, TEXT};
use crate::transport::consts::{PAGE_RECORD_BYTES, PAGE_SOCKET_MESSAGE_BYTES};

/// What a close that said no code counts as, one that never came, and a message over the bound (RFC 6455 §7.4.1).
const NO_CODE: u16 = 1005;
const LOST: u16 = 1006;
const TOO_BIG: u16 = 1009;
/// How long the server has to answer a close, as in Chrome (`kClosingHandshakeTimeout`).
const CLOSING: Duration = Duration::from_secs(2);

type Socket = WebSocketStream<TokioIo<Upgraded>>;
type Closed = (u16, String);

/// Serves one socket and returns its last record, the PC's `socket-close`.
pub async fn serve(socket: wire::Socket, upload: &Arc<Upload>, credit: &Credit, out: &Out, unsent: &AtomicUsize) -> Vec<u8> {
    let opened = tokio::select! {
        biased;
        () = std::future::poll_fn(|cx| upload.poll_closed(cx)) => None,
        opened = open(socket, out) => opened,
    };
    let (code, reason) = match opened {
        Some((server, protocol)) => match out.record(wire::socket_open(&out.id, &protocol)).await {
            Ok(()) => carry(server, upload, credit, out, unsent).await,
            Err(_) => (LOST, String::new()),
        },
        None => (LOST, String::new()),
    };
    wire::socket_close(&out.id, code, &reason)
}

/// The WebSocket to the page's server and the protocol it chose; none when it cannot be had, whatever the reason.
async fn open(socket: wire::Socket, out: &Out) -> Option<(Socket, String)> {
    let site = &*out.site;
    let key = generate_key();
    let mut message = http::Request::new(http_body_util::Empty::<Bytes>::new());
    *message.uri_mut() = target(&socket.path).ok()?;
    let headers = message.headers_mut();
    *headers = headers_of(site, &socket.path, &socket.cookie, true).ok()?;
    headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    headers.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    headers.insert(header::SEC_WEBSOCKET_VERSION, HeaderValue::from_static("13"));
    headers.insert(header::SEC_WEBSOCKET_KEY, HeaderValue::try_from(&key).ok()?);
    headers.insert("sec-fetch-dest", HeaderValue::from_static("empty"));
    headers.insert("sec-fetch-mode", HeaderValue::from_static("websocket"));
    if !socket.protocols.is_empty() {
        headers.insert(header::SEC_WEBSOCKET_PROTOCOL, HeaderValue::try_from(socket.protocols.join(", ")).ok()?);
    }
    let stream = dial(site).await.ok()?;
    let (mut sender, connection) = client().handshake(TokioIo::new(stream)).await.ok()?;
    let mut server = Server::new(async move {
        let _ = connection.with_upgrades().await;
    });
    let answer = server.during(sender.send_request(message)).await.ok()?;
    let headers = answer.headers();
    let cookies = headers.get_all(header::SET_COOKIE).iter().map(HeaderValue::as_bytes);
    let _ = site.jar.take(cookies, &socket.path, mixdog_rt::time::now_ms());
    let says = |name: header::HeaderName| headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or_default();
    let agreed = answer.status() == StatusCode::SWITCHING_PROTOCOLS
        && says(header::UPGRADE).eq_ignore_ascii_case("websocket")
        && says(header::SEC_WEBSOCKET_ACCEPT) == derive_accept_key(key.as_bytes());
    let protocol = says(header::SEC_WEBSOCKET_PROTOCOL).to_owned();
    // The server chooses one of those offered, and none only where none was (WHATWG WebSockets, "establish a WebSocket connection").
    let chosen = if socket.protocols.is_empty() { protocol.is_empty() } else { socket.protocols.contains(&protocol) };
    if !agreed || !chosen {
        return None;
    }
    let upgraded = server.during(hyper::upgrade::on(answer)).await.ok()?;
    let config = WebSocketConfig::default()
        .read_buffer_size(PAGE_RECORD_BYTES)
        .write_buffer_size(0)
        .max_message_size(Some(PAGE_SOCKET_MESSAGE_BYTES))
        .max_frame_size(Some(PAGE_SOCKET_MESSAGE_BYTES));
    Some((WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Client, Some(config)).await, protocol))
}

async fn carry(socket: Socket, upload: &Upload, credit: &Credit, out: &Out, unsent: &AtomicUsize) -> Closed {
    let (mut write, mut read) = socket.split();
    let server_ended = {
        let (to_phone, to_server) = (to_phone(&mut read, credit, out, unsent), to_server(&mut write, upload));
        tokio::pin!(to_phone, to_server);
        tokio::select! {
            closed = &mut to_phone => Some(closed),
            () = &mut to_server => None,
            () = std::future::poll_fn(|cx| upload.poll_full(cx)) => return (LOST, String::new()),
        }
    };
    unsent.store(0, Ordering::Relaxed);
    let Some(closed) = server_ended else {
        return mixdog_rt::time::timeout(CLOSING, server_close(&mut read)).await.unwrap_or((LOST, String::new()));
    };
    // The answer to its close, or this end's own. The server may be gone already.
    let farewell = async { if closed.0 == TOO_BIG { write.send(close_message(TOO_BIG, "")).await } else { write.flush().await } };
    let _ = mixdog_rt::time::timeout(CLOSING, farewell).await;
    closed
}

/// Sends the server's messages on until it closes: the code and the reason it closed with.
async fn to_phone(read: &mut SplitStream<Socket>, credit: &Credit, out: &Out, unsent: &AtomicUsize) -> Closed {
    loop {
        credit.some().await;
        let (text, mut rest) = match read.next().await {
            Some(Ok(Message::Text(text))) => (TEXT, Bytes::from(text)),
            Some(Ok(Message::Binary(bytes))) => (0, bytes),
            Some(Ok(Message::Close(frame))) => return closed_by(frame),
            Some(Ok(_)) => continue,
            Some(Err(Error::Capacity(_))) => return (TOO_BIG, String::new()),
            _ => return (LOST, String::new()),
        };
        loop {
            let room = if rest.is_empty() { 0 } else { credit.some().await.min(wire::data_room(&out.id)) };
            let part = rest.split_to(rest.len().min(room));
            unsent.store(rest.len(), Ordering::Relaxed);
            credit.spend(part.len());
            if out.data(text | if rest.is_empty() { 0 } else { MORE }, &part).await.is_err() {
                return (LOST, String::new());
            }
            if rest.is_empty() {
                break;
            }
        }
    }
}

/// Writes the phone's parts on, each as one frame, until the phone closes or the server takes no more.
async fn to_server(write: &mut SplitSink<Socket, Message>, upload: &Upload) {
    let mut within = false;
    loop {
        match std::future::poll_fn(|cx| upload.poll(cx)).await {
            Part::Data { flags, bytes } => {
                let more = flags & MORE != 0;
                let kind = match (within, flags & TEXT != 0) {
                    (true, _) => Data::Continue,
                    (false, true) => Data::Text,
                    (false, false) => Data::Binary,
                };
                within = more;
                if write.send(Message::Frame(Frame::message(bytes, OpCode::Data(kind), !more))).await.is_err() {
                    return;
                }
            }
            Part::Close { code, reason } => {
                let _ = write.send(close_message(code, &reason)).await;
                return;
            }
        }
    }
}

/// The close the server answers with; what it still sends before that has no reader.
async fn server_close(read: &mut SplitStream<Socket>) -> Closed {
    while let Some(Ok(message)) = read.next().await {
        if let Message::Close(frame) = message {
            return closed_by(frame);
        }
    }
    (LOST, String::new())
}

fn closed_by(frame: Option<CloseFrame>) -> Closed {
    frame.map_or((NO_CODE, String::new()), |frame| (frame.code.into(), frame.reason.to_string()))
}

/// 1005, 1006 and 1015 are never sent: they stand for a close without a code.
fn close_message(code: u16, reason: &str) -> Message {
    Message::Close((!matches!(code, NO_CODE | LOST | 1015)).then(|| CloseFrame { code: CloseCode::from(code), reason: reason.into() }))
}
