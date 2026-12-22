//! Attached messages on a binary-record session (`shared/remote-transport.ts`, "attached message"): a message whose one field
//! holds file bytes carries them raw after its JSON instead of as base64 inside it.
//!
//! `ATTACHED_TAG | u8 path length | path | u32 head length | head | bytes`. `path` names the field as `member.field`, a field of one
//! of the message's top-level members (`result.data`, `params.bytesB64`): 3 to 64 bytes of `A-Za-z0-9_` with one dot between two
//! non-empty names. `head` is the message's JSON text, an object whose member holds the field as the empty string. `bytes` is the
//! rest, at least one byte. The JSON text the message stands for is the head with the standard base64 of the bytes in that empty
//! string, which is exactly what a session without binary records carries. Such a message travels in one record or in parts like
//! any other, deflated only when its bytes shrink (`split::attachment_shrinks`).
//!
//! The PC lifts the bytes of the replies named in [`REPLY_FIELDS`]; the phone attaches what its client hands over as a
//! `Uint8Array`. Whatever the PC receives attached is handed to the core as the JSON text it stands for, so the core and the local
//! desktop window see the methods exactly as before.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::de::{DeserializeSeed, Deserializer, Error as _, IgnoredAny, MapAccess, Visitor};

use super::TransportError;
use super::bulk::{Call, OpenCalls, reply_id};
use super::consts::MAX_APPLICATION_MESSAGE_BYTES;

/// First byte of an attached message.
pub const ATTACHED_TAG: u8 = 0x04;
/// Longest field path.
const MAX_PATH_BYTES: usize = 64;

/// The replies whose bytes go raw on a binary-record session, by the call they answer (a `visualize/command` named with its
/// action, as `bulk` names it), and the field of their `result` that holds those bytes as standard base64. Listing a call here
/// also declares that its reply settles nothing but that call, so later messages may overtake it (`split::Prepared::overtakable`):
/// each is a read of file bytes (one range, a page's text, a page's files) that the phone hands to the call's own waiter.
const REPLY_FIELDS: [(&str, &str); 7] = [
    ("transfer/readRange", "data"),
    ("projectFs/previewRange", "data"),
    ("projectFs/previewFile", "data"),
    ("visualize/command:paneRange", "data"),
    ("visualize/command:paneFile", "data"),
    ("visualize/command:paneAssets", "data"),
    ("blob/read", "bytesB64"),
];

/// The calls of the phone whose replies carry bytes, until they are answered.
#[derive(Default)]
pub struct ByteReplies {
    /// The `result` field that holds the bytes.
    open: OpenCalls<&'static str>,
}

impl ByteReplies {
    /// A call of the phone ([`Call::read`]).
    pub fn request(&mut self, call: &Call) {
        match REPLY_FIELDS.iter().find(|(named, _)| *named == call.named()) {
            Some(&(_, field)) => {
                self.open.insert(call.id(), field);
            }
            None => {
                self.open.remove(call.id());
            }
        }
    }

    /// A message for the phone: the `result` field of a reply whose call carries bytes ([`lift`] it), `None` for anything else.
    pub fn take(&mut self, text: &str) -> Option<&'static str> {
        if self.open.is_empty() {
            return None;
        }
        self.open.remove(&reply_id(text)?)
    }
}

/// The attached message of `text` whose `member.field` is a non-empty string of standard base64: the head is the text with that
/// string emptied, the bytes are what it decodes to. `None` when the field is anything else, or the text is over the relay's frame
/// ceiling (it is then refused as text, as it always was).
pub fn lift(text: &str, member: &str, field: &str) -> Option<Vec<u8>> {
    if text.len() > MAX_APPLICATION_MESSAGE_BYTES {
        return None;
    }
    let path = format!("{member}.{field}");
    split_path(&path)?;
    let (start, end) = locate(text, member, field)?;
    if start == end {
        return None;
    }
    let head = text.len() - (end - start);
    let mut message = Vec::with_capacity(1 + 1 + path.len() + 4 + head + (end - start) / 4 * 3);
    message.push(ATTACHED_TAG);
    message.push(path.len() as u8);
    message.extend_from_slice(path.as_bytes());
    message.extend_from_slice(&(head as u32).to_be_bytes());
    message.extend_from_slice(&text.as_bytes()[..start]);
    message.extend_from_slice(&text.as_bytes()[end..]);
    STANDARD.decode_vec(&text[start..end], &mut message).ok()?;
    Some(message)
}

/// The head of an attached message, its JSON text with the field emptied.
pub fn head(message: &[u8]) -> Result<&str, TransportError> {
    read(message).map(|parts| parts.head)
}

/// The JSON text an attached message stands for: its head with the standard base64 of its bytes in the emptied field. Refuses a
/// message that is not one: a header cut short, a path that is not `member.field`, a head that is not UTF-8 JSON whose member holds
/// the field as the one empty string, no bytes, or a text over the relay's frame ceiling.
pub fn splice(message: &[u8]) -> Result<Vec<u8>, TransportError> {
    let Parts { member, field, head, bytes } = read(message)?;
    let (start, _) = locate(head, member, field).filter(|(start, end)| start == end).ok_or_else(refused)?;
    let encoded = bytes.len().div_ceil(3) * 4;
    if head.len() + encoded > MAX_APPLICATION_MESSAGE_BYTES {
        return Err(TransportError::invalid("message size"));
    }
    let mut text = String::with_capacity(head.len() + encoded);
    text.push_str(&head[..start]);
    STANDARD.encode_string(bytes, &mut text);
    text.push_str(&head[start..]);
    Ok(text.into_bytes())
}

struct Parts<'a> {
    member: &'a str,
    field: &'a str,
    head: &'a str,
    bytes: &'a [u8],
}

fn refused() -> TransportError {
    TransportError::invalid("attachment")
}

fn read(message: &[u8]) -> Result<Parts<'_>, TransportError> {
    let Some((&ATTACHED_TAG, rest)) = message.split_first() else { return Err(refused()) };
    let (&path_length, rest) = rest.split_first().ok_or_else(refused)?;
    let (path, rest) = rest.split_at_checked(path_length as usize).ok_or_else(refused)?;
    let (member, field) = std::str::from_utf8(path).ok().and_then(split_path).ok_or_else(refused)?;
    let (length, rest) = rest.split_first_chunk::<4>().ok_or_else(refused)?;
    let (head, bytes) = rest.split_at_checked(u32::from_be_bytes(*length) as usize).ok_or_else(refused)?;
    if bytes.is_empty() {
        return Err(refused());
    }
    Ok(Parts { member, field, head: std::str::from_utf8(head).map_err(|_| refused())?, bytes })
}

fn split_path(path: &str) -> Option<(&str, &str)> {
    let name = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    path.split_once('.').filter(|(member, field)| path.len() <= MAX_PATH_BYTES && name(member) && name(field))
}

/// Where the string `member.field` of the JSON object `text` lies in it, quotes excluded; `None` when `text` is not a JSON object,
/// the member is not an object, either name appears twice, or the field is not a string written without escapes.
fn locate(text: &str, member: &str, field: &str) -> Option<(usize, usize)> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let found = Member { member, field }.deserialize(&mut deserializer).ok()??;
    deserializer.end().ok()?;
    let start = (found.as_ptr() as usize).checked_sub(text.as_ptr() as usize)?;
    let end = start + found.len();
    let bytes = text.as_bytes();
    (start > 0 && end < bytes.len() && bytes[start - 1] == b'"' && bytes[end] == b'"').then_some((start, end))
}

struct Member<'n> {
    member: &'n str,
    field: &'n str,
}

impl<'de> DeserializeSeed<'de> for Member<'_> {
    type Value = Option<&'de str>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Member<'_> {
    type Value = Option<&'de str>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut found = None;
        let mut seen = false;
        while let Some(key) = map.next_key::<String>()? {
            if key != self.member {
                map.next_value::<IgnoredAny>()?;
                continue;
            }
            if std::mem::replace(&mut seen, true) {
                return Err(A::Error::custom("a member named twice"));
            }
            found = map.next_value_seed(Field(self.field))?;
        }
        Ok(found)
    }
}

struct Field<'n>(&'n str);

impl<'de> DeserializeSeed<'de> for Field<'_> {
    type Value = Option<&'de str>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Field<'_> {
    type Value = Option<&'de str>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut found = None;
        while let Some(key) = map.next_key::<String>()? {
            if key != self.0 {
                map.next_value::<IgnoredAny>()?;
            } else if found.replace(map.next_value::<&'de str>()?).is_some() {
                return Err(A::Error::custom("a field named twice"));
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::super::bulk::MAX_OPEN_CALLS;
    use super::*;

    /// At most `MAX_OPEN_CALLS` byte-range calls wait for their reply; past it the oldest one's reply goes as text. A message the
    /// core never answers is no call and takes no place.
    #[test]
    fn byte_replies_keep_a_bounded_number_of_calls_the_core_answers() {
        let call = |id: &str| Call::read(&format!(r#"{{"id":{id},"method":"transfer/readRange","params":{{}}}}"#));
        assert!((0..MAX_OPEN_CALLS).all(|n| call(&format!("{n}.5")).is_none() && call(&format!("[{n}]")).is_none()));
        let mut replies = ByteReplies::default();
        for id in 0..=2 * MAX_OPEN_CALLS {
            replies.request(&call(&id.to_string()).expect("a call"));
        }
        assert_eq!(replies.open.len(), MAX_OPEN_CALLS);
        assert_eq!(replies.take(r#"{"id":0,"result":{"data":"AQID"}}"#), None, "the oldest was forgotten");
        assert_eq!(replies.take(&format!(r#"{{"id":{},"result":{{"data":"AQID"}}}}"#, 2 * MAX_OPEN_CALLS)), Some("data"));
    }
}
