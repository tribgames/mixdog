//! The helper's reply lines read into results and failures, and the errors the tool reports.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

use base64::Engine;
use mixdog_core_api::domain::computer::ComputerError;
use mixdog_core_api::domain::tool::ImageData;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_js::js_trim_start;
use mixdog_js::utf16_len;
use serde_json::Map;
use serde_json::Value;

use crate::desktop::computer_recovery::lead_code as error_code;
use crate::desktop::computer_reply;

pub(crate) const RESPONSE_MARKER: &str = "@@MIXCU@@";
/// The code of a failure whose message is the host's own reply text (`{"ok":false,…}`), which Node returns as an error result as it
/// is, with no `Error:` line and no recovery.
pub(crate) const REPORTED_CODE: &str = "computer_reported";

const MAX_TEXT_CHARS: usize = 1_000_000;
const MAX_IMAGE_CHARS: usize = 24 * 1024 * 1024;
/// `client.mjs` `BRIDGE_UNAVAILABLE_MESSAGE`.
const BRIDGE_UNAVAILABLE_MESSAGE: &str = "computer use is unavailable; open the Mixdog desktop app and enable Computer Use in settings";

/// A helper's `{"ok":false}` reply: its error text, and the `result` it carried (a capture's `capture_cleanup`, the codes of a
/// refusal), which the reply's readers keep.
#[derive(Clone, Debug, PartialEq)]
pub struct HelperFailure {
    pub text: String,
    pub result: Option<Map<String, Value>>,
}

impl HelperFailure {
    /// The tool's error: the code the text leads with, and the text.
    pub(in crate::desktop) fn into_error(self) -> ComputerError {
        host_error(&self.text)
    }
}

/// One request's reply: the helper's result, or its failure.
pub(in crate::desktop) type Reply = Result<Map<String, Value>, HelperFailure>;
pub(super) type Waiter = Box<dyn FnOnce(Reply) + Send>;
/// The requests in flight, by id.
pub(in crate::desktop) type Pending = Arc<Mutex<HashMap<i64, Waiter>>>;

/// Splits the helper's stdout into lines the way `BufRead::lines` does.
#[derive(Default)]
pub(super) struct LineSplitter {
    partial: Vec<u8>,
}

impl LineSplitter {
    /// The lines `bytes` completes, and whether one of them was not UTF-8 (`lines()` fails
    /// there, which ends the host's output).
    pub(super) fn push(&mut self, bytes: &[u8]) -> (Vec<String>, bool) {
        let mut lines = Vec::new();
        let mut rest = bytes;
        while let Some(at) = rest.iter().position(|byte| *byte == b'\n') {
            self.partial.extend_from_slice(&rest[..at]);
            rest = &rest[at + 1..];
            if self.partial.last() == Some(&b'\r') {
                self.partial.pop();
            }
            match String::from_utf8(std::mem::take(&mut self.partial)) {
                Ok(line) => lines.push(line),
                Err(_) => return (lines, true),
            }
        }
        self.partial.extend_from_slice(rest);
        (lines, false)
    }

    /// The unterminated last line, at the end of the output.
    pub(super) fn finish(&mut self) -> Option<String> {
        if self.partial.is_empty() {
            return None;
        }
        String::from_utf8(std::mem::take(&mut self.partial)).ok()
    }
}

/// The failure the requests waiting on a helper that exited get.
pub(super) const HOST_EXITED_TEXT: &str = "computer_host_exited: the computer host stopped";

pub(super) fn leading_id(body: &str) -> Option<i64> {
    let rest = body.split("\"id\":").nth(1)?;
    js_trim_start(rest).split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// A reply envelope: its `result` object, or its `error` text with the `result` an `ok:false` reply carried.
pub(super) fn envelope(value: Value) -> Reply {
    let Value::Object(mut object) = value else { return Ok(Map::new()) };
    let result = match object.shift_remove("result") {
        Some(Value::Object(result)) => Some(result),
        _ => None,
    };
    if object.get("ok").and_then(Value::as_bool) == Some(false) {
        let text = object.get("error").and_then(Value::as_str).unwrap_or("computer host request failed").to_string();
        return Err(HelperFailure { text, result });
    }
    Ok(result.unwrap_or_default())
}

/// The reply of a semantic action the core runs itself (a saved-login fill), shaped from the helper-style result as the host shapes
/// an action's reply (`semanticActionReply`: `ok`, `message`, `effect`, `verified`, `goal_verified`, `delivery`, `verdict`, ...).
pub fn semantic_payload(action: &str, result: &Map<String, Value>) -> Map<String, Value> {
    computer_reply::payload(action, result)
}

/// What Node's client answers when no desktop publishes the bridge: an error result of its own, with no recovery.
pub fn bridge_unavailable() -> ComputerError {
    ComputerError::Failed { code: REPORTED_CODE.into(), message: format!("Error: {BRIDGE_UNAVAILABLE_MESSAGE}") }
}

pub(super) fn host_exited() -> ComputerError {
    ComputerError::Failed { code: "computer_host_exited".into(), message: "the computer host stopped".into() }
}

/// The words of an error as the model reads them.
pub(in crate::desktop) fn error_text(error: &ComputerError) -> String {
    match error {
        ComputerError::Failed { message, .. } => message.clone(),
        ComputerError::Unavailable { reason } | ComputerError::InvalidInput { reason } => reason.clone(),
        ComputerError::Denied => "denied".to_owned(),
        ComputerError::Cancelled => "cancelled".to_owned(),
    }
}

pub(in crate::desktop) fn unsupported(reason: &str) -> ComputerError {
    ComputerError::Unavailable { reason: reason.into() }
}

pub(super) fn host_error(message: &str) -> ComputerError {
    let code = error_code(message);
    ComputerError::Failed { code: if code.is_empty() { "computer_failed".into() } else { code }, message: message.to_string() }
}

pub(in crate::desktop) fn text_of(result: &Map<String, Value>) -> String {
    match result.get("text") {
        Some(Value::String(text)) => text.clone(),
        _ => "OK".into(),
    }
}

/// Tool parts of one helper result: its text, and its image when it carries one
/// (`validateComputerReply` bounds both).
pub(in crate::desktop) fn parts_of(result: &Map<String, Value>) -> Result<Vec<ToolPart>, ComputerError> {
    let invalid = |reason: &str| ComputerError::Failed { code: "computer_invalid_reply".into(), message: reason.into() };
    let text = text_of(result);
    if utf16_len(&text) > MAX_TEXT_CHARS {
        return Err(invalid("computer bridge returned invalid or oversized text"));
    }
    let mut parts = vec![ToolPart::Text(text)];
    let image = match (result.get("image_base64"), result.get("image")) {
        (Some(Value::String(data)), _) => Some(("image/png", data.as_str())),
        (_, Some(Value::Object(image))) => match (image.get("mimeType").and_then(Value::as_str), image.get("data").and_then(Value::as_str)) {
            (Some(mime @ ("image/png" | "image/jpeg")), Some(data)) => Some((mime, data)),
            _ => return Err(invalid("computer bridge returned an invalid or oversized image")),
        },
        _ => None,
    };
    if let Some((mime, data)) = image {
        if data.len() > MAX_IMAGE_CHARS {
            return Err(invalid("computer bridge returned an invalid or oversized image"));
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| invalid("computer bridge returned an invalid or oversized image"))?;
        parts.push(ToolPart::Image { mime: mime.into(), data: ImageData::Bytes(bytes), width: None, height: None });
    }
    Ok(parts)
}

/// The name a reply text gives its image: the frame it issued (`frame_id`), or, for pixels issued as no frame (a covered window),
/// its `image_id`; as a field or as `<key>=<id>` in its description.
pub(super) fn image_name_of(text: &str) -> Option<String> {
    let payload = serde_json::from_str::<Value>(text).ok().filter(Value::is_object);
    ["frame_id", "image_id"].into_iter().find_map(|key| match &payload {
        Some(payload) => payload.get(key).and_then(Value::as_str).map(str::to_owned),
        None => {
            let rest = text.split(&format!("{key}=")).nth(1)?;
            rest.split(|c: char| c.is_whitespace() || c == ';').next().filter(|id| !id.is_empty()).map(str::to_owned)
        }
    })
}
