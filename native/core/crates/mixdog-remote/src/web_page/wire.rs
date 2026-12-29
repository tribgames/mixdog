//! The messages and the data record of docs/remote-web-page.md §3, with every bound a phone's value is held to.

use serde_json::Value;
use serde_json::json;

use crate::transport::TransportError;
use crate::transport::attach::ATTACHED_TAG;
use crate::transport::consts::{PAGE_DOWN_BYTES, PAGE_RECORD_BYTES};
use crate::transport::split::PAGE_TAG;

const MAX_ID_BYTES: usize = 64;
const MAX_PATH_BYTES: usize = 8192;
const MAX_AGENT_BYTES: usize = 512;
const MAX_LANGUAGE_BYTES: usize = 128;
const MAX_METHOD_BYTES: usize = 16;
pub const MAX_HEADERS: usize = 200;
pub const MAX_COOKIES: usize = 50;
pub const MAX_STATUS_TEXT_BYTES: usize = 128;
pub const MAX_REASON_BYTES: usize = 123;
const MAX_PROTOCOLS: usize = 16;
const MAX_PROTOCOL_BYTES: usize = 128;
/// The largest integer a page's number holds.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// Data record flags of a socket.
pub const TEXT: u8 = 1;
pub const MORE: u8 = 2;

/// A protocol fault of the page: it is closed, the session goes on.
#[derive(Debug, PartialEq, Eq)]
pub struct Fault;

#[derive(Debug, PartialEq, Eq)]
pub struct Open {
    pub version: u64,
    pub address: String,
    pub user_agent: String,
    pub language: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, Vec<u8>)>,
    pub dest: String,
    pub mode: String,
    pub referer: String,
    pub cookie: String,
    pub length: u64,
    pub body: Vec<u8>,
    pub end: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Socket {
    pub path: String,
    pub protocols: Vec<String>,
    pub cookie: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Op {
    Open(Open),
    Close,
    Request(Request),
    Socket(Socket),
    End,
    Cancel,
    Credit(usize),
    SocketClose { code: u16, reason: String },
}

/// What a message names: the member is absent, no string that can name one, or the name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Named {
    Absent,
    Broken,
    Name(String),
}

pub struct Inbound {
    pub page: Named,
    pub id: Named,
    pub op: Result<Op, Fault>,
}

pub fn is_id(id: &str) -> bool {
    (1..=MAX_ID_BYTES).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn named(value: &Value, member: &str) -> Named {
    match value.get(member) {
        None => Named::Absent,
        Some(Value::String(name)) if is_id(name) => Named::Name(name.clone()),
        Some(_) => Named::Broken,
    }
}

/// A `web-page` message of the phone; `None` for any other message.
pub fn read(value: &Value) -> Option<Inbound> {
    (value.get("type")? == "web-page").then(|| Inbound { page: named(value, "page"), id: named(value, "id"), op: read_op(value) })
}

fn read_op(value: &Value) -> Result<Op, Fault> {
    let text = |member: &str| value.get(member).and_then(Value::as_str).ok_or(Fault);
    let number = |member: &str| value.get(member).and_then(Value::as_u64).filter(|n| *n <= MAX_SAFE_INTEGER).ok_or(Fault);
    let bounded =
        |member: &str, most: usize| text(member).and_then(|text| if text.len() <= most && header_text(text) { Ok(text.to_owned()) } else { Err(Fault) });
    Ok(match text("op")? {
        "open" => Op::Open(Open {
            version: number("v")?,
            address: text("address")?.to_owned(),
            user_agent: bounded("userAgent", MAX_AGENT_BYTES)?,
            language: bounded("language", MAX_LANGUAGE_BYTES)?,
        }),
        "close" => Op::Close,
        "request" => Op::Request(Request {
            method: text("method").and_then(|method| if is_method(method) { Ok(method.to_owned()) } else { Err(Fault) })?,
            path: path(text("path")?)?,
            headers: headers(value.get("headers").and_then(Value::as_array).ok_or(Fault)?)?,
            dest: token(text("dest")?)?,
            mode: token(text("mode")?)?,
            referer: match text("referer")? {
                "" => String::new(),
                referer => path(referer)?,
            },
            cookie: bounded("cookie", PAGE_RECORD_BYTES)?,
            length: number("length")?,
            body: body(value.get("body"))?,
            end: value.get("end").and_then(Value::as_bool).ok_or(Fault)?,
        }),
        "socket" => Op::Socket(Socket {
            path: path(text("path")?)?,
            protocols: protocols(value.get("protocols").and_then(Value::as_array).ok_or(Fault)?)?,
            cookie: bounded("cookie", PAGE_RECORD_BYTES)?,
        }),
        "end" => Op::End,
        "cancel" => Op::Cancel,
        "credit" => {
            Op::Credit(number("bytes").ok().and_then(|bytes| usize::try_from(bytes).ok()).filter(|bytes| (1..=PAGE_DOWN_BYTES).contains(bytes)).ok_or(Fault)?)
        }
        "socket-close" => {
            let code = number("code").ok().and_then(|code| u16::try_from(code).ok()).filter(|code| (1000..=4999).contains(code)).ok_or(Fault)?;
            let reason = text("reason")?;
            if reason.len() > MAX_REASON_BYTES {
                return Err(Fault);
            }
            Op::SocketClose { code, reason: reason.to_owned() }
        }
        _ => return Err(Fault),
    })
}

/// Text that can stand in a header line.
fn header_text(text: &str) -> bool {
    !text.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f)
}

fn is_method(method: &str) -> bool {
    (1..=MAX_METHOD_BYTES).contains(&method.len()) && method.bytes().all(|b| b.is_ascii_uppercase()) && !matches!(method, "CONNECT" | "TRACE")
}

/// `''` or a fetch destination or mode (`service-worker`, `same-origin`), which goes into a `sec-fetch-*` header.
fn token(text: &str) -> Result<String, Fault> {
    if text.len() <= MAX_ID_BYTES && text.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') { Ok(text.to_owned()) } else { Err(Fault) }
}

fn path(text: &str) -> Result<String, Fault> {
    let printable = text.bytes().all(|b| (0x21..=0x7e).contains(&b) && b != b'#');
    if text.starts_with('/') && text.len() <= MAX_PATH_BYTES && printable { Ok(text.to_owned()) } else { Err(Fault) }
}

fn is_token(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// A header's value is a byte string: one byte a character.
fn headers(rows: &[Value]) -> Result<Vec<(String, Vec<u8>)>, Fault> {
    if rows.len() > MAX_HEADERS {
        return Err(Fault);
    }
    rows.iter()
        .map(|row| {
            let [name, value] = row.as_array().map(Vec::as_slice).ok_or(Fault)? else { return Err(Fault) };
            let name = name.as_str().filter(|name| is_token(name) && !name.bytes().any(|b| b.is_ascii_uppercase())).ok_or(Fault)?;
            let value = value.as_str().filter(|value| header_text(value)).ok_or(Fault)?;
            let bytes = value.chars().map(|c| u8::try_from(u32::from(c))).collect::<Result<_, _>>().map_err(|_| Fault)?;
            Ok((name.to_owned(), bytes))
        })
        .collect()
}

fn protocols(rows: &[Value]) -> Result<Vec<String>, Fault> {
    if rows.len() > MAX_PROTOCOLS {
        return Err(Fault);
    }
    rows.iter().map(|row| row.as_str().filter(|name| name.len() <= MAX_PROTOCOL_BYTES && is_token(name)).map(str::to_owned).ok_or(Fault)).collect()
}

/// The first bytes of a body, which the session's assembler has put into the message as base64 (`transport::attach::splice`).
fn body(value: Option<&Value>) -> Result<Vec<u8>, Fault> {
    use base64::Engine;
    let Some(value) = value else { return Ok(Vec::new()) };
    let bytes = value.get("bytes").and_then(Value::as_str).ok_or(Fault)?;
    base64::engine::general_purpose::STANDARD.decode(bytes).ok().filter(|bytes| !bytes.is_empty()).ok_or(Fault)
}

/// The data record of `id`.
pub fn data_record(id: &str, flags: u8, bytes: &[u8]) -> Vec<u8> {
    let mut record = Vec::with_capacity(3 + id.len() + bytes.len());
    record.extend_from_slice(&[PAGE_TAG, flags, id.len() as u8]);
    record.extend_from_slice(id.as_bytes());
    record.extend_from_slice(bytes);
    record
}

/// The bytes a data record of `id` has room for.
pub fn data_room(id: &str) -> usize {
    PAGE_RECORD_BYTES - 3 - id.len()
}

/// The flags, the id and the bytes of a data record. Refuses one cut short in its header or whose id is none.
pub fn read_data(record: &[u8]) -> Result<(u8, &str, &[u8]), TransportError> {
    let refused = || TransportError::invalid("page record");
    let (&[PAGE_TAG, flags, length], rest) = record.split_first_chunk::<3>().ok_or_else(refused)? else { return Err(refused()) };
    let (id, bytes) = rest.split_at_checked(length as usize).ok_or_else(refused)?;
    let id = std::str::from_utf8(id).ok().filter(|id| is_id(id)).ok_or_else(refused)?;
    Ok((flags, id, bytes))
}

/// The answer's head without its body; [`HeadRecord`] makes the record.
pub struct Head {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub cookies: Vec<Value>,
}

/// A head that fits one record.
pub struct HeadRecord {
    message: serde_json::Map<String, Value>,
    /// The bytes of the body it has room for.
    pub room: usize,
}

const BODY_PATH: &str = "body.bytes";

impl HeadRecord {
    /// `None` when the head without its body is over a record or over a bound: the answer is `error` `limit`.
    pub fn new(id: &str, head: Head) -> Option<Self> {
        if head.headers.len() > MAX_HEADERS
            || head.cookies.len() > MAX_COOKIES
            || head.status_text.len() > MAX_STATUS_TEXT_BYTES
            || !(200..=599).contains(&head.status)
        {
            return None;
        }
        let mut message = json!({ "type": "web-page", "op": "head", "id": id, "status": head.status, "statusText": head.status_text, "headers": head.headers });
        let members = message.as_object_mut()?;
        if !head.cookies.is_empty() {
            members.insert("cookies".into(), head.cookies.into());
        }
        // `false` is the longer `end`, so what is measured here holds for either.
        members.insert("end".into(), false.into());
        let bare = message.to_string().len();
        if bare > PAGE_RECORD_BYTES {
            return None;
        }
        let attached = bare + r#","body":{"bytes":""}"#.len() + 2 + BODY_PATH.len() + 4;
        let Value::Object(message) = message else { return None };
        Some(Self { message, room: PAGE_RECORD_BYTES.saturating_sub(attached) })
    }

    /// The record with the first `bytes` of the body, at most [`room`](Self::room) of them; `end`: they are all of it.
    pub fn record(mut self, bytes: &[u8], end: bool) -> Vec<u8> {
        self.message.insert("end".into(), end.into());
        if bytes.is_empty() {
            return Value::Object(self.message).to_string().into_bytes();
        }
        self.message.insert("body".into(), json!({ "bytes": "" }));
        let head = Value::Object(self.message).to_string();
        let mut record = Vec::with_capacity(6 + BODY_PATH.len() + head.len() + bytes.len());
        record.extend_from_slice(&[ATTACHED_TAG, BODY_PATH.len() as u8]);
        record.extend_from_slice(BODY_PATH.as_bytes());
        record.extend_from_slice(&(head.len() as u32).to_be_bytes());
        record.extend_from_slice(head.as_bytes());
        record.extend_from_slice(bytes);
        record
    }
}

/// A message about the page.
pub fn about_page(op: &str, page: &str, word: Option<&str>) -> Value {
    let mut message = json!({ "type": "web-page", "op": op, "page": page });
    if let Some(word) = word {
        message["word"] = word.into();
    }
    message
}

pub fn credit(id: &str, bytes: usize) -> Value {
    json!({ "type": "web-page", "op": "credit", "id": id, "bytes": bytes })
}

pub fn end(id: &str) -> Vec<u8> {
    json!({ "type": "web-page", "op": "end", "id": id }).to_string().into_bytes()
}

pub fn error(id: &str, word: &str) -> Vec<u8> {
    json!({ "type": "web-page", "op": "error", "id": id, "word": word }).to_string().into_bytes()
}

pub fn socket_open(id: &str, protocol: &str) -> Vec<u8> {
    json!({ "type": "web-page", "op": "socket-open", "id": id, "protocol": protocol }).to_string().into_bytes()
}

pub fn socket_close(id: &str, code: u16, reason: &str) -> Vec<u8> {
    json!({ "type": "web-page", "op": "socket-close", "id": id, "code": code, "reason": reason }).to_string().into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(message: Value) {
        assert_eq!(read(&message).expect("a web-page message").op, Err(Fault), "{message}");
    }

    fn with(base: &Value, member: &str, value: Value) -> Value {
        let mut message = base.clone();
        message[member] = value;
        message
    }

    #[test]
    fn the_vectors_of_the_contract() {
        assert_eq!(data_record("w1", 0, &[1, 2, 3]), [5, 0, 2, 0x77, 0x31, 1, 2, 3]);
        assert_eq!(read_data(&[5, 0, 2, 0x77, 0x31, 1, 2, 3]), Ok((0, "w1", &[1, 2, 3][..])));
        let head = r#"{"type":"web-page","op":"head","id":"w1","status":200,"statusText":"OK","headers":[],"end":true,"body":{"bytes":""}}"#;
        let made =
            HeadRecord::new("w1", Head { status: 200, status_text: "OK".into(), headers: Vec::new(), cookies: Vec::new() }).unwrap().record(&[1, 2, 3], true);
        let mut expected = b"\x04\x0abody.bytes\0\0\0\x74".to_vec();
        expected.extend_from_slice(head.as_bytes());
        expected.extend_from_slice(&[1, 2, 3]);
        assert_eq!(expected.len(), 135);
        assert_eq!(made, expected);
    }

    #[test]
    fn a_data_record_cut_short_or_with_a_bad_id_is_refused() {
        let long = "w".repeat(65);
        for record in [&[5][..], &[5, 0], &[5, 0, 0], &[5, 0, 3, b'w', b'1'], &[5, 0, 2, b'w', b'.'], &data_record(&long, 0, b"")] {
            assert!(read_data(record).is_err(), "{record:?}");
        }
        assert_eq!(read_data(&data_record(&long[1..], 3, b"")), Ok((3, &long[1..], &b""[..])), "64 characters and no bytes");
    }

    #[test]
    fn every_value_of_an_opening_at_and_past_its_bound() {
        let open = json!({ "type": "web-page", "op": "open", "v": 1, "page": "p", "address": "http://localhost", "userAgent": "a".repeat(512), "language": "b".repeat(128), "more": 1 });
        assert!(read(&open).unwrap().op.is_ok(), "at the bounds, an unknown member ignored");
        for (member, value) in [
            ("userAgent", json!("a".repeat(513))),
            ("language", json!("b".repeat(129))),
            ("language", json!("한".repeat(43))),
            ("userAgent", json!("a\r\nx: y")),
            ("v", json!("1")),
            ("v", json!(1.5)),
            ("address", json!(null)),
        ] {
            refused(with(&open, member, value));
        }
        refused(json!({ "type": "web-page", "op": "opened", "page": "p" }));
        refused(json!({ "type": "web-page", "page": "p" }));
        assert!(read(&json!({ "type": "transport-media", "op": "open" })).is_none());
    }

    #[test]
    fn every_value_of_a_request_at_and_past_its_bound() {
        let request = json!({ "type": "web-page", "op": "request", "page": "p", "id": "w1", "method": "GET", "path": "/", "headers": [],
            "dest": "", "mode": "", "referer": "", "cookie": "", "length": 0, "end": true });
        let taken = |member: &str, value: Value| {
            let message = with(&request, member, value);
            match read(&message).unwrap().op {
                Ok(Op::Request(request)) => request,
                other => panic!("{member}: {other:?}"),
            }
        };
        taken("path", json!(format!("/{}", "p".repeat(8191))));
        taken("path", json!("//evil.example/a?b=c"));
        taken("method", json!("A".repeat(16)));
        taken("referer", json!("/a?b"));
        taken("cookie", json!("a=한"));
        assert_eq!(taken("headers", json!([["x-a", "é"], ["x-a", ""]])).headers, [("x-a".to_owned(), vec![0xe9]), ("x-a".to_owned(), Vec::new())]);
        taken("headers", json!(vec![["x-a", "1"]; 200]));
        assert_eq!(taken("body", json!({ "bytes": "AQID" })).body, [1, 2, 3]);
        for (member, value) in [
            ("path", json!(format!("/{}", "p".repeat(8192)))),
            ("path", json!("http://localhost/")),
            ("path", json!("/a b")),
            ("path", json!("/a#b")),
            ("path", json!("/한")),
            ("path", json!("")),
            ("method", json!("A".repeat(17))),
            ("method", json!("")),
            ("method", json!("get")),
            ("method", json!("CONNECT")),
            ("method", json!("TRACE")),
            ("referer", json!("http://a/")),
            ("cookie", json!("a=b\r\nx: y")),
            ("dest", json!("a b")),
            ("mode", json!(1)),
            ("headers", json!(vec![["x-a", "1"]; 201])),
            ("headers", json!([["X-A", "1"]])),
            ("headers", json!([["x a", "1"]])),
            ("headers", json!([["x-a", "1\n"]])),
            ("headers", json!([["x-a", "한"]])),
            ("headers", json!([["x-a"]])),
            ("headers", json!({})),
            ("length", json!(-1)),
            ("length", json!((1u64 << 53))),
            ("end", json!("true")),
            ("body", json!({ "bytes": "" })),
            ("body", json!({ "bytes": "*" })),
            ("body", json!({})),
        ] {
            refused(with(&request, member, value));
        }
    }

    #[test]
    fn every_value_of_a_socket_and_of_a_credit_at_and_past_its_bound() {
        let socket = json!({ "type": "web-page", "op": "socket", "page": "p", "id": "w1", "path": "/", "protocols": vec!["p".repeat(128); 16], "cookie": "" });
        assert!(read(&socket).unwrap().op.is_ok());
        for value in [json!(vec!["p"; 17]), json!(["p".repeat(129)]), json!([""]), json!(["a, b"]), json!("p")] {
            refused(with(&socket, "protocols", value));
        }
        let close = json!({ "type": "web-page", "op": "socket-close", "id": "w1", "code": 1000, "reason": "r".repeat(123) });
        assert!(read(&close).unwrap().op.is_ok() && read(&with(&close, "code", json!(4999))).unwrap().op.is_ok());
        for (member, value) in [("code", json!(999)), ("code", json!(5000)), ("code", json!(65536 + 1000)), ("reason", json!("r".repeat(124)))] {
            refused(with(&close, member, value));
        }
        let credit = json!({ "type": "web-page", "op": "credit", "id": "w1", "bytes": PAGE_DOWN_BYTES });
        assert!(read(&credit).unwrap().op.is_ok());
        for value in [json!(0), json!(-1), json!(1.5), json!(PAGE_DOWN_BYTES + 1), json!("1")] {
            refused(with(&credit, "bytes", value));
        }
    }

    /// The record is measured as it is written, escapes and cookies included: a head of exactly `RECORD` goes without a body, one
    /// byte more is no head, and any head with a body fills its record and no more.
    #[test]
    fn a_head_at_and_past_the_record_and_its_other_bounds() {
        let head = |filler: usize| Head {
            status: 200,
            status_text: "O\"K".into(),
            headers: vec![("x-quoted".into(), "\"\\\u{1}é".repeat(2000)), ("x-filler".into(), "f".repeat(filler))],
            cookies: vec![json!({ "name": "a", "value": "\"b\"", "path": "/", "expires": null, "sameSite": "lax" })],
        };
        let bare = HeadRecord::new("w1", head(0)).unwrap().record(b"", false).len();
        let full = PAGE_RECORD_BYTES - bare;
        let exact = HeadRecord::new("w1", head(full)).expect("a head of RECORD");
        assert_eq!(exact.room, 0);
        assert_eq!(exact.record(b"", false).len(), PAGE_RECORD_BYTES);
        assert!(HeadRecord::new("w1", head(full + 1)).is_none());
        let some = HeadRecord::new("w1", head(full - 1000)).unwrap();
        let bytes = vec![7; some.room];
        assert_eq!(some.record(&bytes, false).len(), PAGE_RECORD_BYTES);

        let plain = |headers: usize, cookies: usize, status: u16, text: usize| {
            let cookie = head(0).cookies[0].clone();
            HeadRecord::new(
                "w1",
                Head { status, status_text: "t".repeat(text), headers: vec![("a".into(), "b".into()); headers], cookies: vec![cookie; cookies] },
            )
            .is_some()
        };
        assert!(plain(200, 50, 599, 128));
        assert!(!plain(201, 0, 200, 0) && !plain(0, 51, 200, 0) && !plain(0, 0, 600, 0) && !plain(0, 0, 200, 129));
    }
}
