//! Incremental `response.create` frames (`openai-ws-delta.mjs`): whether a warm
//! socket can send only the input tail with `previous_response_id`, and the
//! canonical frame builder. Pure functions over request bodies and the
//! snapshot of the previous exchange on the socket ([`Chain`]); the default
//! `refs` policy of `openai-transport-policy.mjs` (delta on, no turn-state
//! requirement) with every structural guard kept.

use serde_json::Map;
use serde_json::Value;
use sha2::Digest as _;
use sha2::Sha256;

/// Fields a socket carries implicitly; never in a frame.
const TRANSPORT_ONLY: [&str; 2] = ["stream", "background"];
const NULL: Value = Value::Null;

/// JS truthiness of a string field: set and non-empty.
fn text<'a>(item: &'a Value, key: &str) -> &'a str {
    item.get(key).and_then(Value::as_str).unwrap_or("")
}

/// `_stableStringify`: arrays keep the key order of what is inside them, so a tool's `type`
/// stays before its `name`.
pub use mixdog_js::json_stringify_sorted_outside_arrays as stable_stringify;

/// `_sansInput`: the request without its input and chain anchor; `generate`
/// moves last.
pub fn sans_input(body: &Map<String, Value>) -> Map<String, Value> {
    let mut rest: Map<String, Value> =
        body.iter().filter(|(k, _)| !matches!(k.as_str(), "input" | "previous_response_id" | "generate")).map(|(k, v)| (k.clone(), v.clone())).collect();
    if let Some(generate) = body.get("generate") {
        rest.insert("generate".into(), generate.clone());
    }
    rest
}

fn digest(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

/// Writes `text` as a JSON string literal directly into `hasher` (`mixdog_js::json_quote` bytes).
fn hash_quoted(text: &str, hasher: &mut Sha256) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    hasher.update(b"\"");
    let mut start = 0;
    for (at, c) in text.char_indices() {
        let escaped: Option<&[u8]> = match c {
            '"' => Some(b"\\\""),
            '\\' => Some(b"\\\\"),
            '\u{8}' => Some(b"\\b"),
            '\u{c}' => Some(b"\\f"),
            '\n' => Some(b"\\n"),
            '\r' => Some(b"\\r"),
            '\t' => Some(b"\\t"),
            c if c < ' ' => None,
            _ => continue,
        };
        if start < at {
            hasher.update(&text.as_bytes()[start..at]);
        }
        if let Some(esc) = escaped {
            hasher.update(esc);
        } else {
            let code = c as u8;
            let buf = [b'\\', b'u', b'0', b'0', HEX[(code >> 4) as usize], HEX[(code & 0x0f) as usize]];
            hasher.update(buf);
        }
        start = at + c.len_utf8();
    }
    if start < text.len() {
        hasher.update(&text.as_bytes()[start..]);
    }
    hasher.update(b"\"");
}

/// Stream-hashes `map` using the exact byte sequence of [`stable_stringify`] (`sorted_objects = true`)
/// or JS object order inside arrays (`sorted_objects = false`), omitting keys in `exclude`.
fn hash_stable_object(map: &Map<String, Value>, sorted_objects: bool, exclude: &[&str], hasher: &mut Sha256) {
    let listed: Vec<&String> = if sorted_objects {
        let mut sorted: Vec<&String> = if exclude.is_empty() { map.keys().collect() } else { map.keys().filter(|k| !exclude.contains(&k.as_str())).collect() };
        if sorted.is_empty() {
            hasher.update(b"{}");
            return;
        }
        sorted.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        sorted
    } else {
        let keys = mixdog_js::js_object_keys(map);
        let filtered: Vec<&String> = if exclude.is_empty() { keys } else { keys.into_iter().filter(|k| !exclude.contains(&k.as_str())).collect() };
        if filtered.is_empty() {
            hasher.update(b"{}");
            return;
        }
        filtered
    };
    hasher.update(b"{");
    for (at, key) in listed.into_iter().enumerate() {
        if at > 0 {
            hasher.update(b",");
        }
        hash_quoted(key, hasher);
        hasher.update(b":");
        hash_stable_value(&map[key], sorted_objects, hasher);
    }
    hasher.update(b"}");
}

fn hash_stable_value(value: &Value, sorted_objects: bool, hasher: &mut Sha256) {
    match value {
        Value::Null => hasher.update(b"null"),
        Value::Bool(flag) => hasher.update(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            let double = number.as_f64().unwrap_or(f64::NAN);
            if double.is_finite() {
                hasher.update(mixdog_js::number_to_string(double).as_bytes());
            } else {
                hasher.update(b"null");
            }
        }
        Value::String(text) => hash_quoted(text, hasher),
        Value::Array(items) => {
            if items.is_empty() {
                hasher.update(b"[]");
                return;
            }
            hasher.update(b"[");
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    hasher.update(b",");
                }
                hash_stable_value(item, false, hasher);
            }
            hasher.update(b"]");
        }
        Value::Object(map) => hash_stable_object(map, sorted_objects, &[], hasher),
    }
}

fn stable_value_digest(value: &Value) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hash_stable_value(value, true, &mut hasher);
    hasher.finalize().into()
}

fn sans_input_digest(body: &Map<String, Value>) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hash_stable_object(body, true, &["input", "previous_response_id"], &mut hasher);
    hasher.finalize().into()
}

/// `_normalizeArguments`: a call's arguments as comparable text.
fn normalize_arguments(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            let source = if trimmed.is_empty() { "{}" } else { trimmed };
            serde_json::from_str::<Value>(source).map_or_else(|_| trimmed.to_owned(), |parsed| stable_stringify(&parsed))
        }
        Some(other) => stable_stringify(other),
    }
}

fn normalize_arguments_digest(value: Option<&Value>) -> [u8; 32] {
    match value {
        None | Some(Value::Null) => Sha256::digest(b"").into(),
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            let source = if trimmed.is_empty() { "{}" } else { trimmed };
            serde_json::from_str::<Value>(source).map_or_else(|_| digest(trimmed), |parsed| stable_value_digest(&parsed))
        }
        Some(other) => stable_value_digest(other),
    }
}

fn hash_normalized_parts(side: Option<&Value>, hasher: &mut Sha256) {
    let Some(Value::Array(parts)) = side else {
        hasher.update(b"[]");
        return;
    };
    if parts.is_empty() {
        hasher.update(b"[]");
        return;
    }
    hasher.update(b"[");
    for (at, part) in parts.iter().enumerate() {
        if at > 0 {
            hasher.update(b",");
        }
        if part.is_object() && matches!(text(part, "type"), "input_text" | "output_text") {
            hasher.update(br#"{"type":"output_text","text":"#);
            hash_quoted(text(part, "text"), hasher);
            hasher.update(b"}");
        } else {
            hash_stable_value(part, false, hasher);
        }
    }
    hasher.update(b"]");
}

fn normalized_parts_digest(side: Option<&Value>) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hash_normalized_parts(side, &mut hasher);
    hasher.finalize().into()
}

fn parts_equal(a: Option<&Value>, b: Option<&Value>) -> bool {
    normalized_parts_digest(a) == normalized_parts_digest(b)
}

fn stripped_object_digest(item: &Value) -> [u8; 32] {
    let mut hasher = Sha256::new();
    match item.as_object() {
        Some(map) => hash_stable_object(map, true, &["id", "status"], &mut hasher),
        None => hasher.update(b"{}"),
    }
    hasher.finalize().into()
}

fn input_type(item: &Value) -> &str {
    match text(item, "type") {
        "" if text(item, "role") == "assistant" => "message",
        other => other,
    }
}

/// `_logicalResponseItemMatch`: whether a request-input item is the response
/// item the previous response produced.
pub fn logical_item_match(input: &Value, response: &Value) -> bool {
    if !input.is_object() || !response.is_object() {
        return false;
    }
    let in_type = input_type(input);
    let out_type = text(response, "type");
    let (in_call, out_call) = (text(input, "call_id"), text(response, "call_id"));
    let (in_name, out_name) = (text(input, "name"), text(response, "name"));
    match out_type {
        "function_call" => {
            if in_type != "function_call" {
                return false;
            }
            if !in_call.is_empty() && !out_call.is_empty() {
                return in_call == out_call && in_name == out_name;
            }
            in_name == out_name && normalize_arguments_digest(input.get("arguments")) == normalize_arguments_digest(response.get("arguments"))
        }
        "tool_search_call" => {
            if in_type != "tool_search_call" {
                return false;
            }
            if !in_call.is_empty() && !out_call.is_empty() {
                return in_call == out_call;
            }
            normalize_arguments_digest(input.get("arguments")) == normalize_arguments_digest(response.get("arguments"))
        }
        "custom_tool_call" => {
            if in_type != "custom_tool_call" {
                return false;
            }
            if !in_call.is_empty() && !out_call.is_empty() {
                return in_call == out_call && in_name == out_name;
            }
            in_name == out_name && text(input, "input") == text(response, "input")
        }
        "message" => {
            let in_role = match text(input, "role") {
                "" if in_type == "message" => "assistant",
                role => role,
            };
            let out_role = match text(response, "role") {
                "" => "assistant",
                role => role,
            };
            in_type == "message" && in_role == out_role && parts_equal(input.get("content"), response.get("content"))
        }
        "reasoning" => {
            in_type == "reasoning"
                && (text(response, "id").is_empty() || text(input, "id") == text(response, "id"))
                && (text(response, "encrypted_content").is_empty() || text(input, "encrypted_content") == text(response, "encrypted_content"))
        }
        "web_search_call" => {
            let action = |item: &Value| stable_value_digest(item.get("action").unwrap_or(&NULL));
            in_type == "web_search_call" && (text(response, "id").is_empty() || text(input, "id") == text(response, "id")) && action(input) == action(response)
        }
        _ => {
            if in_type != out_type {
                return false;
            }
            stripped_object_digest(input) == stripped_object_digest(response)
        }
    }
}

/// One item of the request a socket last sent, as the next request is compared with it: what it hashes to, never its content.
/// A parked socket would otherwise hold a second copy of the whole conversation for as long as it stays open.
#[derive(Clone, Debug)]
struct Sent {
    /// SHA-256 of the item's canonical text: the next request extends this one when its items hash to the same, in order.
    exact: [u8; 32],
    /// The item's type and the hash of its compared shape, as a mismatch's diagnostics name the expected item.
    kind: String,
    shape: String,
}

impl Sent {
    fn of(item: &Value) -> Self {
        Self { exact: stable_value_digest(item), kind: diagnostic_type(Some(item)), shape: diagnostic_hash(Some(item)) }
    }

    fn is(&self, item: &Value) -> bool {
        stable_value_digest(item) == self.exact
    }
}

/// Compact matcher for one item the previous response produced: hashes and identifying keys, never raw content.
#[derive(Clone, Debug)]
pub(crate) struct ResponseItem {
    kind: String,
    shape: String,
    matcher: ResponseMatcher,
}

#[derive(Clone, Debug)]
enum ResponseMatcher {
    NonObject,
    FunctionCall { call_id: String, name: String, args_hash: [u8; 32] },
    ToolSearchCall { call_id: String, args_hash: [u8; 32] },
    CustomToolCall { call_id: String, name: String, input_hash: [u8; 32] },
    Message { role: String, content_hash: [u8; 32] },
    Reasoning { id: String, encrypted_content_hash: Option<[u8; 32]> },
    WebSearchCall { id: String, action_hash: [u8; 32] },
    Other { out_type: String, stripped_hash: [u8; 32] },
}

impl ResponseItem {
    fn of(response: &Value) -> Self {
        let kind = Some(text(response, "type")).filter(|t| !t.is_empty()).unwrap_or("unknown").to_owned();
        let shape = diagnostic_hash(Some(response));
        let matcher = if !response.is_object() {
            ResponseMatcher::NonObject
        } else {
            let out_type = text(response, "type");
            match out_type {
                "function_call" => ResponseMatcher::FunctionCall {
                    call_id: text(response, "call_id").to_owned(),
                    name: text(response, "name").to_owned(),
                    args_hash: normalize_arguments_digest(response.get("arguments")),
                },
                "tool_search_call" => ResponseMatcher::ToolSearchCall {
                    call_id: text(response, "call_id").to_owned(),
                    args_hash: normalize_arguments_digest(response.get("arguments")),
                },
                "custom_tool_call" => ResponseMatcher::CustomToolCall {
                    call_id: text(response, "call_id").to_owned(),
                    name: text(response, "name").to_owned(),
                    input_hash: digest(text(response, "input")),
                },
                "message" => {
                    let role = match text(response, "role") {
                        "" => "assistant",
                        r => r,
                    };
                    ResponseMatcher::Message { role: role.to_owned(), content_hash: normalized_parts_digest(response.get("content")) }
                }
                "reasoning" => {
                    let enc = text(response, "encrypted_content");
                    ResponseMatcher::Reasoning { id: text(response, "id").to_owned(), encrypted_content_hash: (!enc.is_empty()).then(|| digest(enc)) }
                }
                "web_search_call" => ResponseMatcher::WebSearchCall {
                    id: text(response, "id").to_owned(),
                    action_hash: stable_value_digest(response.get("action").unwrap_or(&NULL)),
                },
                other => ResponseMatcher::Other { out_type: other.to_owned(), stripped_hash: stripped_object_digest(response) },
            }
        };
        Self { kind, shape, matcher }
    }

    fn matches(&self, input: &Value) -> bool {
        if !input.is_object() {
            return false;
        }
        let in_type = input_type(input);
        match &self.matcher {
            ResponseMatcher::NonObject => false,
            ResponseMatcher::FunctionCall { call_id, name, args_hash } => {
                if in_type != "function_call" {
                    return false;
                }
                let in_call = text(input, "call_id");
                let in_name = text(input, "name");
                if !in_call.is_empty() && !call_id.is_empty() {
                    return in_call == call_id && in_name == name;
                }
                in_name == name && normalize_arguments_digest(input.get("arguments")) == *args_hash
            }
            ResponseMatcher::ToolSearchCall { call_id, args_hash } => {
                if in_type != "tool_search_call" {
                    return false;
                }
                let in_call = text(input, "call_id");
                if !in_call.is_empty() && !call_id.is_empty() {
                    return in_call == call_id;
                }
                normalize_arguments_digest(input.get("arguments")) == *args_hash
            }
            ResponseMatcher::CustomToolCall { call_id, name, input_hash } => {
                if in_type != "custom_tool_call" {
                    return false;
                }
                let in_call = text(input, "call_id");
                let in_name = text(input, "name");
                if !in_call.is_empty() && !call_id.is_empty() {
                    return in_call == call_id && in_name == name;
                }
                in_name == name && digest(text(input, "input")) == *input_hash
            }
            ResponseMatcher::Message { role, content_hash } => {
                let in_role = match text(input, "role") {
                    "" if in_type == "message" => "assistant",
                    r => r,
                };
                in_type == "message" && in_role == role && normalized_parts_digest(input.get("content")) == *content_hash
            }
            ResponseMatcher::Reasoning { id, encrypted_content_hash } => {
                in_type == "reasoning"
                    && (id.is_empty() || text(input, "id") == id)
                    && encrypted_content_hash.is_none_or(|hash| digest(text(input, "encrypted_content")) == hash)
            }
            ResponseMatcher::WebSearchCall { id, action_hash } => {
                in_type == "web_search_call"
                    && (id.is_empty() || text(input, "id") == id)
                    && stable_value_digest(input.get("action").unwrap_or(&NULL)) == *action_hash
            }
            ResponseMatcher::Other { out_type, stripped_hash } => in_type == out_type && stripped_object_digest(input) == *stripped_hash,
        }
    }
}

pub(crate) fn snapshot_response_items(items: &[Value]) -> Vec<ResponseItem> {
    items.iter().map(ResponseItem::of).collect()
}

/// Compact pre-hashed request snapshot for anchoring a pooled socket on completion
/// without holding the lowered JSON body across the response stream.
#[derive(Clone, Debug)]
pub(crate) struct RequestAnchor {
    sans_input: [u8; 32],
    input: Vec<Sent>,
}

impl RequestAnchor {
    pub(crate) fn of(request: &Map<String, Value>) -> Self {
        let input = request.get("input").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        Self { sans_input: sans_input_digest(request), input: super::persistent_subscription::replay_prefix(input).iter().map(Sent::of).collect() }
    }

    pub(super) fn from_plan(body: &Map<String, Value>, sans_hash: Option<[u8; 32]>, matched_prefix: usize, previous: &mut Chain) -> Self {
        let sans_input = sans_hash.unwrap_or_else(|| sans_input_digest(body));
        let input = body.get("input").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        let prefix = super::persistent_subscription::replay_prefix(input);
        let sent = match previous.input.take() {
            Some(mut reused) if matched_prefix > 0 => {
                let prev_len = reused.len();
                let keep = matched_prefix.min(prefix.len()).min(prev_len);
                reused.truncate(keep);
                if prefix.len() < prev_len {
                    reused.shrink_to(prefix.len());
                } else {
                    reused.reserve(prefix.len() - keep);
                }
                reused.extend(prefix[keep..].iter().map(Sent::of));
                reused
            }
            _ => prefix.iter().map(Sent::of).collect(),
        };
        Self { sans_input, input: sent }
    }
}

/// What the socket last exchanged: the anchor of the next request.
#[derive(Default, Clone, Debug)]
pub struct Chain {
    response_id: Option<String>,
    /// SHA-256 of the canonical text of the request without its input.
    sans_input: Option<[u8; 32]>,
    input: Option<Vec<Sent>>,
    response_items: Option<Vec<ResponseItem>>,
}

impl Chain {
    pub fn response_id(&self) -> Option<&str> {
        self.response_id.as_deref()
    }

    /// The socket's response is no longer a usable anchor.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// A pool entry's chain fields as Node holds them (`lastResponseId`,
    /// `lastRequestSansInput`, `lastRequestInput`, `lastResponseItems`), for
    /// a replay that hands `compute` a recorded entry.
    #[cfg(feature = "test-support")]
    pub fn from_entry(response_id: Option<String>, sans_input: Option<String>, input: Option<Vec<Value>>, response_items: Option<Vec<Value>>) -> Self {
        Self {
            response_id,
            sans_input: sans_input.filter(|text| !text.is_empty()).map(|text| digest(&text)),
            input: input.map(|items| items.iter().map(Sent::of).collect()),
            response_items: response_items.map(|items| items.iter().map(ResponseItem::of).collect()),
        }
    }

    /// `_anchorResponseChain`: the request just sent and the response items it
    /// produced become the anchor of the next request.
    pub fn anchor(&mut self, response_id: &str, request: &Map<String, Value>, response_items: &[Value]) {
        self.anchor_snapshots(response_id.to_owned(), RequestAnchor::of(request), snapshot_response_items(response_items));
    }

    pub(crate) fn anchor_snapshots(&mut self, response_id: String, request: RequestAnchor, response_items: Vec<ResponseItem>) {
        self.response_id = Some(response_id);
        self.sans_input = Some(request.sans_input);
        self.input = Some(request.input);
        self.response_items = Some(response_items);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Full,
    Delta,
}

pub struct Framed {
    pub mode: Mode,
    /// Why the frame is full (`full_default`, `no_anchor`,
    /// `no_input_snapshot`, `request_properties_changed`,
    /// `input_prefix_mismatch`, `response_output_mismatch:<type>`).
    pub reason: Option<String>,
    pub frame: Map<String, Value>,
    /// Response items left out of a delta's tail.
    pub stripped: usize,
    /// Where the request stopped extending the previous one
    /// (`requestInputMismatch`), for `input_prefix_mismatch`.
    pub input_mismatch: Option<InputMismatch>,
    /// The response item the request did not replay
    /// (`responseOutputMismatch`), for `response_output_mismatch:<type>`.
    pub output_mismatch: Option<OutputMismatch>,
}

/// `_requestInputMismatchDiagnostics`: types and content hashes, never content.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct InputMismatch {
    pub index: usize,
    pub previous_count: usize,
    pub current_count: usize,
    pub expected_type: String,
    pub expected_hash: String,
    pub actual_type: String,
    pub actual_hash: String,
}

/// `_responseOutputMismatchDiagnostics`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OutputMismatch {
    pub expected_type: String,
    pub expected_hash: String,
    pub expected_response_item_count: usize,
    pub actual_type: String,
    pub actual_hash: String,
    pub actual_replayed_input_item_count: usize,
}

/// JS `String(v || '')` of a field, written as a JSON string literal into `hasher`.
fn hash_js_string(item: &Value, key: &str, hasher: &mut Sha256) {
    match item.get(key) {
        None | Some(Value::Null | Value::Bool(false)) => hasher.update(b"\"\""),
        Some(Value::String(s)) => hash_quoted(s, hasher),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => hasher.update(b"\"\""),
        Some(Value::Number(n)) => hash_quoted(&n.to_string(), hasher),
        Some(other) => hash_quoted(&stable_stringify(other), hasher),
    }
}

/// JS `v || null` of a field, borrowed.
fn or_null_ref<'a>(item: &'a Value, key: &str) -> &'a Value {
    match item.get(key) {
        None | Some(Value::Null | Value::Bool(false)) => &NULL,
        Some(Value::String(s)) if s.is_empty() => &NULL,
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => &NULL,
        Some(v) => v,
    }
}

/// Stream-hashes `_normalizedResponseItemDiagnosticShape` in [`stable_stringify`] key order without cloning content.
fn hash_diagnostic_shape(item: Option<&Value>, hasher: &mut Sha256) {
    let Some(item) = item else {
        hasher.update(b"null");
        return;
    };
    let Some(map) = item.as_object() else {
        hash_stable_value(item, true, hasher);
        return;
    };
    let kind = input_type(item);
    match kind {
        "function_call" => {
            hasher.update(br#"{"arguments":"#);
            hash_quoted(&normalize_arguments(item.get("arguments")), hasher);
            hasher.update(br#","call_id":"#);
            hash_js_string(item, "call_id", hasher);
            hasher.update(br#","name":"#);
            hash_js_string(item, "name", hasher);
            hasher.update(br#","type":"function_call"}"#);
        }
        "tool_search_call" => {
            hasher.update(br#"{"arguments":"#);
            hash_quoted(&normalize_arguments(item.get("arguments")), hasher);
            hasher.update(br#","call_id":"#);
            hash_js_string(item, "call_id", hasher);
            hasher.update(br#","type":"tool_search_call"}"#);
        }
        "custom_tool_call" => {
            hasher.update(br#"{"call_id":"#);
            hash_js_string(item, "call_id", hasher);
            hasher.update(br#","input":"#);
            hash_js_string(item, "input", hasher);
            hasher.update(br#","name":"#);
            hash_js_string(item, "name", hasher);
            hasher.update(br#","type":"custom_tool_call"}"#);
        }
        "message" => {
            hasher.update(br#"{"content":"#);
            hash_normalized_parts(item.get("content"), hasher);
            hasher.update(br#","role":"#);
            let role = or_null_ref(item, "role");
            if role.is_null() {
                hasher.update(br#""assistant""#);
            } else {
                hash_stable_value(role, true, hasher);
            }
            hasher.update(br#","type":"message"}"#);
        }
        "reasoning" => {
            hasher.update(br#"{"encrypted_content":"#);
            hash_stable_value(or_null_ref(item, "encrypted_content"), true, hasher);
            hasher.update(br#","id":"#);
            hash_stable_value(or_null_ref(item, "id"), true, hasher);
            hasher.update(br#","type":"reasoning"}"#);
        }
        "web_search_call" => {
            hasher.update(br#"{"action":"#);
            hash_stable_value(or_null_ref(item, "action"), true, hasher);
            hasher.update(br#","id":"#);
            hash_stable_value(or_null_ref(item, "id"), true, hasher);
            hasher.update(br#","type":"web_search_call"}"#);
        }
        _ => {
            let mut entries: Vec<(&str, Option<&Value>)> =
                map.iter().filter(|(k, _)| !matches!(k.as_str(), "id" | "status")).map(|(k, v)| (k.as_str(), Some(v))).collect();
            if !map.contains_key("type") {
                entries.push(("type", None));
            }
            entries.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
            hasher.update(b"{");
            for (at, (k, v)) in entries.into_iter().enumerate() {
                if at > 0 {
                    hasher.update(b",");
                }
                hash_quoted(k, hasher);
                hasher.update(b":");
                match v {
                    Some(value) => hash_stable_value(value, true, hasher),
                    None => hash_quoted(kind, hasher),
                }
            }
            hasher.update(b"}");
        }
    }
}

fn diagnostic_hash(item: Option<&Value>) -> String {
    let mut hasher = Sha256::new();
    hash_diagnostic_shape(item, &mut hasher);
    let digest: [u8; 32] = hasher.finalize().into();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// `_diagnosticItemType`.
fn diagnostic_type(item: Option<&Value>) -> String {
    match item {
        None => "missing".into(),
        Some(item) => match text(item, "type") {
            "" if text(item, "role") == "assistant" => "message".into(),
            "" => "unknown".into(),
            kind => kind.into(),
        },
    }
}

fn input_mismatch_at(index: usize, current: &[Value], previous: &[Sent]) -> InputMismatch {
    let (expected, actual) = (previous.get(index), current.get(index));
    InputMismatch {
        index,
        previous_count: previous.len(),
        current_count: current.len(),
        expected_type: expected.map_or_else(|| diagnostic_type(None), |sent| sent.kind.clone()),
        expected_hash: expected.map_or_else(|| diagnostic_hash(None), |sent| sent.shape.clone()),
        actual_type: diagnostic_type(actual),
        actual_hash: diagnostic_hash(actual),
    }
}

/// `_buildResponseCreateFrame`: `type` first, the body's keys in place minus
/// the transport-only ones; a delta carries `previous_response_id` right
/// before the tail and drops an empty `instructions`.
pub fn response_create(body: &Map<String, Value>, previous_response_id: Option<&str>, mut input_override: Option<Vec<Value>>) -> Map<String, Value> {
    let mut frame = Map::new();
    frame.insert("type".into(), "response.create".into());
    let chained = previous_response_id.is_some() || input_override.is_some();
    for (key, value) in body {
        if TRANSPORT_ONLY.contains(&key.as_str()) {
            continue;
        }
        if !chained {
            frame.insert(key.clone(), value.clone());
            continue;
        }
        match key.as_str() {
            "instructions" => {
                if value.as_str().is_some_and(|s| !s.is_empty()) {
                    frame.insert(key.clone(), value.clone());
                }
            }
            "input" => {
                if let Some(id) = previous_response_id {
                    frame.insert("previous_response_id".into(), id.into());
                }
                let input = input_override.take().map_or_else(|| value.clone(), Value::Array);
                frame.insert("input".into(), input);
            }
            _ => {
                frame.insert(key.clone(), value.clone());
            }
        }
    }
    if !frame.contains_key("input")
        && let Some(tail) = input_override
    {
        if let Some(id) = previous_response_id {
            frame.insert("previous_response_id".into(), id.into());
        }
        frame.insert("input".into(), Value::Array(tail));
    }
    frame
}

struct ResponseCreateFrame<'a> {
    body: &'a Map<String, Value>,
    previous_response_id: Option<&'a str>,
    input_override: Option<&'a [Value]>,
    client_metadata: Option<&'a Map<String, Value>>,
}

impl serde::Serialize for ResponseCreateFrame<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;

        let chained = self.previous_response_id.is_some() || self.input_override.is_some();
        let has_input_in_body = self.body.contains_key("input");
        let inserts_prev = chained && self.previous_response_id.is_some() && (has_input_in_body || self.input_override.is_some());

        let mut map = serializer.serialize_map(None)?;
        match self.body.get("type") {
            Some(override_type) => map.serialize_entry("type", override_type)?,
            None => map.serialize_entry("type", "response.create")?,
        }

        let mut wrote_input = false;
        let mut wrote_prev = false;
        let mut wrote_client_metadata = false;

        for (key, value) in self.body {
            if key == "type" || TRANSPORT_ONLY.contains(&key.as_str()) {
                continue;
            }
            if key == "client_metadata"
                && let Some(meta) = self.client_metadata
            {
                map.serialize_entry("client_metadata", meta)?;
                wrote_client_metadata = true;
                continue;
            }
            if !chained {
                map.serialize_entry(key, value)?;
                continue;
            }
            match key.as_str() {
                "instructions" => {
                    if value.as_str().is_some_and(|s| !s.is_empty()) {
                        map.serialize_entry(key, value)?;
                    }
                }
                "previous_response_id" if inserts_prev => {
                    if !wrote_prev {
                        if let Some(id) = self.previous_response_id {
                            map.serialize_entry("previous_response_id", id)?;
                        }
                        wrote_prev = true;
                    }
                }
                "input" => {
                    if let Some(id) = self.previous_response_id
                        && !wrote_prev
                    {
                        if let Some(later_prev) = self.body.get("previous_response_id") {
                            map.serialize_entry("previous_response_id", later_prev)?;
                        } else {
                            map.serialize_entry("previous_response_id", id)?;
                        }
                        wrote_prev = true;
                    }
                    match self.input_override {
                        Some(tail) => map.serialize_entry("input", tail)?,
                        None => map.serialize_entry("input", value)?,
                    }
                    wrote_input = true;
                }
                _ => {
                    map.serialize_entry(key, value)?;
                }
            }
        }

        if !wrote_input && let Some(tail) = self.input_override {
            if let Some(id) = self.previous_response_id
                && !wrote_prev
            {
                map.serialize_entry("previous_response_id", id)?;
            }
            map.serialize_entry("input", tail)?;
        }
        if !wrote_client_metadata && let Some(meta) = self.client_metadata {
            map.serialize_entry("client_metadata", meta)?;
        }
        map.end()
    }
}

pub(super) fn serialize_response_create_string(
    body: &Map<String, Value>,
    previous_response_id: Option<&str>,
    input_override: Option<&[Value]>,
    client_metadata: Option<&Map<String, Value>>,
) -> serde_json::Result<String> {
    serde_json::to_string(&ResponseCreateFrame { body, previous_response_id, input_override, client_metadata })
}

pub(super) fn serialize_response_create_vec(
    body: &Map<String, Value>,
    previous_response_id: Option<&str>,
    input_override: Option<&[Value]>,
    client_metadata: Option<&Map<String, Value>>,
) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(&ResponseCreateFrame { body, previous_response_id, input_override, client_metadata })
}

/// Borrowed delta framing decision: carries references to the anchor id and input tail slice
/// without cloning `body`, `tools`, or `input`.
pub(super) struct FramePlan<'a> {
    pub(super) mode: Mode,
    pub(super) reason: Option<String>,
    pub(super) previous_response_id: Option<&'a str>,
    pub(super) input_override: Option<&'a [Value]>,
    pub(super) stripped: usize,
    pub(super) input_mismatch: Option<InputMismatch>,
    pub(super) output_mismatch: Option<OutputMismatch>,
    sans_hash: Option<[u8; 32]>,
    matched_prefix: usize,
}

impl<'a> FramePlan<'a> {
    fn full(reason: &str, sans_hash: Option<[u8; 32]>, matched_prefix: usize) -> Self {
        Self {
            mode: Mode::Full,
            reason: Some(reason.to_owned()),
            previous_response_id: None,
            input_override: None,
            stripped: 0,
            input_mismatch: None,
            output_mismatch: None,
            sans_hash,
            matched_prefix,
        }
    }

    pub(super) fn sent_input(&self, body: &'a Map<String, Value>) -> &'a [Value] {
        self.input_override.unwrap_or_else(|| body.get("input").and_then(Value::as_array).map_or(&[][..], Vec::as_slice))
    }

    pub(super) fn sans_hash(&self) -> Option<[u8; 32]> {
        self.sans_hash
    }

    pub(super) fn matched_prefix(&self) -> usize {
        self.matched_prefix
    }
}

/// `_stripRequestPrefix`: the request input after the previous request's
/// input when it begins with all of it, or the first diverging index.
fn strip_request_prefix<'a>(current: &'a [Value], previous: &[Sent]) -> Result<&'a [Value], usize> {
    let limit = current.len().min(previous.len());
    if let Some(index) = (0..limit).find(|&i| !previous[i].is(&current[i])) {
        return Err(index);
    }
    if current.len() < previous.len() {
        return Err(current.len());
    }
    Ok(&current[previous.len()..])
}

/// `_stripResponseItemsFromHead`: the tail after the previous response's own
/// items, which must all lead it in order; `Err` carries the mismatch reason
/// and its diagnostics.
#[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
fn strip_response_items<'a>(tail: &'a [Value], outputs: &[ResponseItem]) -> Result<&'a [Value], (String, OutputMismatch)> {
    let mut cursor = 0;
    for output in outputs {
        if cursor < tail.len() && output.matches(&tail[cursor]) {
            cursor += 1;
            continue;
        }
        let actual = tail.get(cursor);
        let actual_type = match actual.map(input_type) {
            Some(t) if !t.is_empty() => t.to_owned(),
            _ => "unknown".to_owned(),
        };
        let mismatch = OutputMismatch {
            expected_type: output.kind.clone(),
            expected_hash: output.shape.clone(),
            expected_response_item_count: outputs.len(),
            actual_type,
            actual_hash: diagnostic_hash(actual),
            actual_replayed_input_item_count: tail.len(),
        };
        return Err((format!("response_output_mismatch:{}", output.kind), mismatch));
    }
    Ok(&tail[cursor..])
}

/// The server no longer holds the response a delta frame continued (`previous_response_not_found`): the request has to go
/// again as a full frame.
pub fn chain_refused(error: &mixdog_core_api::domain::provider::ProviderError) -> bool {
    error.code.as_deref() == Some("previous_response_not_found")
}

pub(super) fn plan<'a>(delta: bool, chain: &'a Chain, body: &'a Map<String, Value>) -> FramePlan<'a> {
    plan_with(delta, true, chain, body)
}

fn plan_with<'a>(delta: bool, instructions_with_previous_response: bool, chain: &'a Chain, body: &'a Map<String, Value>) -> FramePlan<'a> {
    if !delta {
        return FramePlan::full("full_default", None, 0);
    }
    if !instructions_with_previous_response && body.get("instructions").and_then(Value::as_str).is_some_and(|text| !text.is_empty()) {
        return FramePlan::full("instructions_with_previous_response", None, 0);
    }
    let (Some(sans), Some(response_id)) = (chain.sans_input, chain.response_id.as_deref().filter(|s| !s.is_empty())) else {
        return FramePlan::full("no_anchor", None, 0);
    };
    let Some(previous_input) = chain.input.as_deref() else {
        return FramePlan::full("no_input_snapshot", None, 0);
    };
    let body_sans = sans_input_digest(body);
    if body_sans != sans {
        return FramePlan::full("request_properties_changed", Some(body_sans), 0);
    }
    let current = body.get("input").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let after_previous = match strip_request_prefix(current, previous_input) {
        Ok(after_previous) => after_previous,
        Err(index) => {
            return FramePlan {
                input_mismatch: Some(input_mismatch_at(index, current, previous_input)),
                ..FramePlan::full("input_prefix_mismatch", Some(body_sans), index)
            };
        }
    };
    let outputs = chain.response_items.as_deref().unwrap_or(&[]);
    match strip_response_items(after_previous, outputs) {
        Err((reason, mismatch)) => FramePlan { output_mismatch: Some(mismatch), ..FramePlan::full(&reason, Some(body_sans), previous_input.len()) },
        Ok(tail) => FramePlan {
            mode: Mode::Delta,
            reason: None,
            previous_response_id: Some(response_id),
            input_override: Some(tail),
            stripped: outputs.len(),
            input_mismatch: None,
            output_mismatch: None,
            sans_hash: Some(body_sans),
            matched_prefix: previous_input.len(),
        },
    }
}

/// `_computeDelta` under the resolved policy's delta switch (`delta.optIn`;
/// only `refs` exists): a delta only when the request extends the exact
/// previous request plus its response; otherwise a full frame with the
/// reason.
pub fn compute(delta: bool, chain: &Chain, body: &Map<String, Value>) -> Framed {
    compute_with(delta, true, chain, body)
}

/// [`compute`] for a provider that may refuse `instructions` beside `previous_response_id`
/// (`ResponsesProfile::instructions_with_previous_response`). The stored response does not hold them, so a request that has
/// them goes as a full frame there.
pub fn compute_with(delta: bool, instructions_with_previous_response: bool, chain: &Chain, body: &Map<String, Value>) -> Framed {
    let plan = plan_with(delta, instructions_with_previous_response, chain, body);
    let frame = response_create(body, plan.previous_response_id, plan.input_override.map(<[Value]>::to_vec));
    Framed { mode: plan.mode, reason: plan.reason, frame, stripped: plan.stripped, input_mismatch: plan.input_mismatch, output_mismatch: plan.output_mismatch }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn chain_anchors_response_items_without_retaining_raw_payloads() {
        let large_text = "x".repeat(64 * 1024);
        let req1 = json!({
            "model": "gpt-5",
            "input": [{"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]}]
        });
        let resp_items = vec![
            json!({"type": "reasoning", "id": "rs_1", "encrypted_content": large_text}),
            json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": large_text}]}),
            json!({"type": "function_call", "call_id": "call_1", "name": "read", "arguments": format!("{{\"body\":\"{large_text}\"}}")}),
        ];
        let mut chain = Chain::default();
        chain.anchor("resp_1", req1.as_object().unwrap(), &resp_items);
        let debug = format!("{chain:?}");
        assert!(!debug.contains(&"x".repeat(256)), "Chain retained raw response item content");

        let req2 = json!({
            "model": "gpt-5",
            "input": [
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]},
                {"type": "reasoning", "id": "rs_1", "encrypted_content": large_text},
                {"type": "message", "role": "assistant", "content": [{"type": "input_text", "text": large_text}]},
                {"type": "function_call", "call_id": "call_1", "name": "read", "arguments": "{}"},
                {"type": "function_call_output", "call_id": "call_1", "output": "ok"}
            ]
        });
        let framed = compute(true, &chain, req2.as_object().unwrap());
        assert_eq!(framed.mode, Mode::Delta);
        assert_eq!(framed.stripped, 3);

        let mismatch_req = json!({
            "model": "gpt-5",
            "input": [
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]},
                {"type": "reasoning", "id": "rs_1", "encrypted_content": "wrong"}
            ]
        });
        let mismatch = compute(true, &chain, mismatch_req.as_object().unwrap());
        assert_eq!(mismatch.mode, Mode::Full);
        assert_eq!(mismatch.reason.as_deref(), Some("response_output_mismatch:reasoning"));
        let diag = mismatch.output_mismatch.expect("mismatch diagnostics");
        assert_eq!(diag.expected_hash, diagnostic_hash(Some(&resp_items[0])));
    }

    #[test]
    fn borrowed_frame_serialization_matches_materialized_response_create_across_cold_warm_and_edge_cases() {
        let user = |t: &str| json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": t}]});
        let meta = json!({"session_id": "s1", "turn_id": "t1", "x-codex-ws-stream-request-start-ms": "123"}).as_object().unwrap().clone();
        let assert_same = |body: &Map<String, Value>, prev: Option<&str>, tail: Option<&[Value]>, client_meta: Option<&Map<String, Value>>| {
            let mut materialized = response_create(body, prev, tail.map(<[Value]>::to_vec));
            if let Some(m) = client_meta {
                materialized.insert("client_metadata".into(), Value::Object(m.clone()));
            }
            let expected = serde_json::to_string(&Value::Object(materialized)).unwrap();
            let actual = serialize_response_create_string(body, prev, tail, client_meta).unwrap();
            assert_eq!(actual, expected, "prev={prev:?} has_tail={} has_meta={}", tail.is_some(), client_meta.is_some());
            assert_eq!(serialize_response_create_vec(body, prev, tail, client_meta).unwrap(), expected.as_bytes());
        };

        let base = json!({
            "model": "gpt-5",
            "instructions": "be brief",
            "input": [user("a"), user("b")],
            "tools": [{"type": "function", "name": "lookup"}],
            "stream": true,
            "background": false,
            "store": false
        })
        .as_object()
        .unwrap()
        .clone();
        let tail = [user("c")];

        // Cold full frames (with and without client_metadata).
        assert_same(&base, None, None, None);
        assert_same(&base, None, None, Some(&meta));

        // Warm delta frames with non-empty and empty instructions.
        assert_same(&base, Some("resp_1"), Some(&tail), None);
        assert_same(&base, Some("resp_1"), Some(&tail), Some(&meta));
        let mut empty_inst = base.clone();
        empty_inst.insert("instructions".into(), json!(""));
        assert_same(&empty_inst, None, None, Some(&meta));
        assert_same(&empty_inst, Some("resp_1"), Some(&tail), Some(&meta));

        // Body already carrying client_metadata before tools preserves its key position.
        let with_existing_meta = json!({
            "model": "gpt-5",
            "input": [user("a")],
            "client_metadata": {"caller": "kept"},
            "tools": []
        })
        .as_object()
        .unwrap()
        .clone();
        assert_same(&with_existing_meta, None, None, Some(&meta));
        assert_same(&with_existing_meta, Some("resp_2"), Some(&tail), Some(&meta));
        assert_same(&with_existing_meta, Some("resp_2"), Some(&tail), None);

        // Missing input key with input_override appends previous_response_id + input before trailing client_metadata.
        let no_input = json!({"model": "gpt-5", "tools": []}).as_object().unwrap().clone();
        assert_same(&no_input, Some("resp_3"), Some(&tail), Some(&meta));

        // Existing previous_response_id before or after input keeps exact Map::insert overwrite semantics.
        let prev_before = json!({"model": "gpt-5", "previous_response_id": "old", "input": [user("a")]}).as_object().unwrap().clone();
        assert_same(&prev_before, Some("resp_new"), Some(&tail), Some(&meta));
        let prev_after = json!({"model": "gpt-5", "input": [user("a")], "previous_response_id": "old"}).as_object().unwrap().clone();
        assert_same(&prev_after, Some("resp_new"), Some(&tail), Some(&meta));

        // Explicit `type` key in body overwrites index 0 in place.
        let explicit_type = json!({"model": "gpt-5", "type": "custom.create", "input": [user("a")]}).as_object().unwrap().clone();
        assert_same(&explicit_type, None, None, None);
    }

    #[test]
    fn stream_hashing_matches_stable_stringify_for_sans_input_and_every_diagnostic_item_kind() {
        fn ref_js_string(item: &Value, key: &str) -> Value {
            Value::String(match item.get(key) {
                None | Some(Value::Null | Value::Bool(false)) => String::new(),
                Some(Value::String(s)) => s.clone(),
                Some(Value::Number(n)) if n.as_f64() == Some(0.0) => String::new(),
                Some(Value::Number(n)) => n.to_string(),
                Some(other) => stable_stringify(other),
            })
        }
        fn ref_or_null(item: &Value, key: &str) -> Value {
            match item.get(key) {
                None | Some(Value::Null | Value::Bool(false)) => Value::Null,
                Some(Value::String(s)) if s.is_empty() => Value::Null,
                Some(Value::Number(n)) if n.as_f64() == Some(0.0) => Value::Null,
                Some(v) => v.clone(),
            }
        }
        fn ref_normalize_part(part: &Value) -> Value {
            let Some(map) = part.as_object() else {
                return part.clone();
            };
            let kind = match text(part, "type") {
                "input_text" => "output_text",
                other => other,
            };
            if kind == "output_text" {
                let mut out = Map::new();
                out.insert("type".into(), kind.into());
                out.insert("text".into(), text(part, "text").into());
                return Value::Object(out);
            }
            Value::Object(map.clone())
        }
        fn ref_diagnostic_hash(item: Option<&Value>) -> String {
            let shape = match item {
                None => Value::Null,
                Some(item) if !item.is_object() => item.clone(),
                Some(item) => {
                    let map = item.as_object().unwrap();
                    let kind = input_type(item).to_owned();
                    let mut out = Map::new();
                    out.insert("type".into(), Value::String(kind.clone()));
                    match kind.as_str() {
                        "function_call" | "tool_search_call" => {
                            out.insert("call_id".into(), ref_js_string(item, "call_id"));
                            if kind == "function_call" {
                                out.insert("name".into(), ref_js_string(item, "name"));
                            }
                            out.insert("arguments".into(), Value::String(normalize_arguments(item.get("arguments"))));
                        }
                        "custom_tool_call" => {
                            out.insert("call_id".into(), ref_js_string(item, "call_id"));
                            out.insert("name".into(), ref_js_string(item, "name"));
                            out.insert("input".into(), ref_js_string(item, "input"));
                        }
                        "message" => {
                            let role = ref_or_null(item, "role");
                            out.insert("role".into(), if role.is_null() { "assistant".into() } else { role });
                            let content = match item.get("content") {
                                Some(Value::Array(parts)) => parts.iter().map(ref_normalize_part).collect(),
                                _ => Vec::new(),
                            };
                            out.insert("content".into(), Value::Array(content));
                        }
                        "reasoning" => {
                            out.insert("id".into(), ref_or_null(item, "id"));
                            out.insert("encrypted_content".into(), ref_or_null(item, "encrypted_content"));
                        }
                        "web_search_call" => {
                            out.insert("id".into(), ref_or_null(item, "id"));
                            out.insert("action".into(), ref_or_null(item, "action"));
                        }
                        _ => {
                            for (k, v) in map {
                                if !matches!(k.as_str(), "id" | "status") {
                                    out.insert(k.clone(), v.clone());
                                }
                            }
                        }
                    }
                    Value::Object(out)
                }
            };
            let bytes = Sha256::digest(stable_stringify(&shape).as_bytes());
            bytes.iter().map(|b| format!("{b:02x}")).collect()
        }

        let items = [
            json!(42),
            json!("plain\u{0001}\u{0008}\u{000c}\n\r\t\"\\é😀"),
            json!([{"z": 1.0, "a": -0.0, "10": 1e21, "2": 0.5}]),
            json!({"type": "reasoning", "id": "rs_1", "encrypted_content": "ENC\n\"\\1", "summary": []}),
            json!({"type": "reasoning", "id": "", "encrypted_content": ""}),
            json!({"role": "assistant", "content": [{"type": "input_text", "text": "a\tb\u{0002}"}, {"type": "input_image", "image_url": "data:image/png;base64,AAA"}]}),
            json!({"type": "message", "role": "user", "content": [{"type": "output_text", "text": "hi", "annotations": []}]}),
            json!({"type": "function_call", "call_id": "c1", "name": "read", "arguments": "{\"b\":1,\"a\":2}"}),
            json!({"type": "function_call", "name": "read", "arguments": "   "}),
            json!({"type": "function_call", "name": "read", "arguments": "not-json"}),
            json!({"type": "tool_search_call", "call_id": "ts_1", "arguments": {"z": 1, "a": 2}}),
            json!({"type": "custom_tool_call", "call_id": "p1", "name": "apply_patch", "input": "*** Begin\n+line"}),
            json!({"type": "web_search_call", "id": "ws_1", "action": {"query": "rust", "type": "search"}}),
            json!({"type": "image_generation_call", "id": "ig_1", "status": "completed", "\u{ff5e}": 1, "\u{1f600}": 2, "result": "AAAA"}),
            json!({"role": "user", "extra": [1, {"b": 2, "a": 1}]}),
            json!({"type": "", "role": "user", "id": "drop", "status": "drop"}),
        ];

        assert_eq!(diagnostic_hash(None), ref_diagnostic_hash(None));
        for item in &items {
            assert_eq!(stable_value_digest(item), digest(&stable_stringify(item)), "stable digest mismatch for {item}");
            assert_eq!(diagnostic_hash(Some(item)), ref_diagnostic_hash(Some(item)), "diagnostic hash mismatch for {item}");
        }

        let body = json!({
            "generate": false,
            "model": "gpt-5",
            "instructions": "sys",
            "previous_response_id": "old",
            "input": items,
            "tools": [{"type": "function", "name": "t", "parameters": {"b": 1, "a": 2}}],
            "\u{ff5e}": 1,
            "\u{1f600}": 2
        })
        .as_object()
        .unwrap()
        .clone();
        assert_eq!(sans_input_digest(&body), digest(&stable_stringify(&Value::Object(sans_input(&body)))));
    }

    #[test]
    fn incremental_request_anchor_matches_full_anchor_across_warm_cold_and_mismatch() {
        let clock = |ts: &str| json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": format!("<current_time>{ts}</current_time>")}]});
        let req1 = json!({
            "model": "gpt-5",
            "tools": [{"type": "function", "name": "read"}],
            "input": [
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "first"}]},
                clock("2026-01-01T00:00:01Z")
            ]
        })
        .as_object()
        .unwrap()
        .clone();
        let resp1 = vec![
            json!({"type": "reasoning", "id": "rs_1", "encrypted_content": "ENC_1"}),
            json!({"type": "function_call", "call_id": "call_1", "name": "read", "arguments": "{}"}),
        ];

        let mut chain_full = Chain::default();
        chain_full.anchor("resp_1", &req1, &resp1);

        let mut chain_inc = Chain::default();
        let (sans1, matched1) = {
            let p = plan(true, &chain_inc, &req1);
            assert_eq!(p.mode, Mode::Full);
            (p.sans_hash(), p.matched_prefix())
        };
        let anchor1 = RequestAnchor::from_plan(&req1, sans1, matched1, &mut chain_inc);
        chain_inc.anchor_snapshots("resp_1".into(), anchor1, snapshot_response_items(&resp1));

        let req2 = json!({
            "model": "gpt-5",
            "tools": [{"type": "function", "name": "read"}],
            "input": [
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "first"}]},
                {"type": "reasoning", "id": "rs_1", "encrypted_content": "ENC_1"},
                {"type": "function_call", "call_id": "call_1", "name": "read", "arguments": "{}"},
                {"type": "function_call_output", "call_id": "call_1", "output": "ok"},
                clock("2026-01-01T00:00:02Z")
            ]
        })
        .as_object()
        .unwrap()
        .clone();
        let resp2 = vec![json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "done"}]})];

        let (sans2, matched2) = {
            let p = plan(true, &chain_inc, &req2);
            assert_eq!(p.mode, Mode::Delta);
            assert_eq!(p.previous_response_id, Some("resp_1"));
            assert_eq!(p.matched_prefix(), 1);
            assert_eq!(p.input_override.unwrap().len(), 2);
            (p.sans_hash(), p.matched_prefix())
        };
        let anchor2 = RequestAnchor::from_plan(&req2, sans2, matched2, &mut chain_inc);
        chain_inc.anchor_snapshots("resp_2".into(), anchor2, snapshot_response_items(&resp2));
        chain_full.anchor("resp_2", &req2, &resp2);

        // Turn 3 warm continuation matches identically on both chains.
        let req3 = json!({
            "model": "gpt-5",
            "tools": [{"type": "function", "name": "read"}],
            "input": [
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "first"}]},
                {"type": "reasoning", "id": "rs_1", "encrypted_content": "ENC_1"},
                {"type": "function_call", "call_id": "call_1", "name": "read", "arguments": "{}"},
                {"type": "function_call_output", "call_id": "call_1", "output": "ok"},
                {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "done"}]},
                {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "next"}]}
            ]
        })
        .as_object()
        .unwrap()
        .clone();
        let f_full = compute(true, &chain_full, &req3);
        let f_inc = compute(true, &chain_inc, &req3);
        assert_eq!((f_inc.mode, f_inc.stripped, f_inc.frame), (f_full.mode, f_full.stripped, f_full.frame));
        assert_eq!(f_inc.mode, Mode::Delta);

        // Input mismatch produces identical diagnostics on both chains.
        let mut diverged = req3.clone();
        diverged["input"].as_array_mut().unwrap()[1]["encrypted_content"] = json!("TAMPERED");
        let m_full = compute(true, &chain_full, &diverged);
        let m_inc = compute(true, &chain_inc, &diverged);
        assert_eq!(m_inc.input_mismatch, m_full.input_mismatch);
        assert_eq!(m_inc.input_mismatch.as_ref().unwrap().index, 1);
    }

    #[test]
    fn incremental_request_anchor_releases_surplus_capacity_on_rewind_without_churn_on_append() {
        let make_req = |count: usize| {
            let input: Vec<Value> =
                (0..count).map(|i| json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": format!("turn-{i}")}]})).collect();
            json!({"model": "gpt-5", "input": input}).as_object().unwrap().clone()
        };

        let mut chain = Chain::default();
        let req_large = make_req(64);
        let anchor_large = RequestAnchor::from_plan(&req_large, None, 0, &mut chain);
        chain.anchor_snapshots("resp_1".into(), anchor_large, Vec::new());

        let req_grow1 = make_req(65);
        let (sans1, matched1) = {
            let p = plan(true, &chain, &req_grow1);
            assert_eq!(p.mode, Mode::Delta);
            (p.sans_hash(), p.matched_prefix())
        };
        let anchor_grow1 = RequestAnchor::from_plan(&req_grow1, sans1, matched1, &mut chain);
        let grown_cap = anchor_grow1.input.capacity();
        assert!(grown_cap > 65, "expected geometric headroom after append, got {grown_cap}");
        chain.anchor_snapshots("resp_2".into(), anchor_grow1, Vec::new());

        let req_grow2 = make_req(66);
        let (sans2, matched2) = {
            let p = plan(true, &chain, &req_grow2);
            assert_eq!(p.mode, Mode::Delta);
            (p.sans_hash(), p.matched_prefix())
        };
        let anchor_grow2 = RequestAnchor::from_plan(&req_grow2, sans2, matched2, &mut chain);
        assert_eq!(anchor_grow2.input.capacity(), grown_cap, "forward append should reuse spare capacity without churn");
        chain.anchor_snapshots("resp_3".into(), anchor_grow2, Vec::new());

        let mut req_rewind = make_req(4);
        req_rewind["input"].as_array_mut().unwrap()[3]["content"][0]["text"] = json!("branched-3");
        let (sans3, matched3) = {
            let p = plan(true, &chain, &req_rewind);
            assert_eq!(p.mode, Mode::Full);
            assert_eq!(p.matched_prefix(), 3);
            (p.sans_hash(), p.matched_prefix())
        };
        let anchor_rewind = RequestAnchor::from_plan(&req_rewind, sans3, matched3, &mut chain);
        assert_eq!(anchor_rewind.input.len(), 4);
        assert_eq!(anchor_rewind.input.capacity(), 4, "rewind shrink should release surplus capacity");
        assert!(anchor_rewind.input.capacity() < grown_cap);
        assert!(anchor_rewind.input.iter().zip(req_rewind["input"].as_array().unwrap()).all(|(sent, item)| sent.is(item)));
        chain.anchor_snapshots("resp_4".into(), anchor_rewind, Vec::new());

        let req_trunc = make_req(2);
        let (sans4, matched4) = {
            let p = plan(true, &chain, &req_trunc);
            assert_eq!(p.mode, Mode::Full);
            assert_eq!(p.matched_prefix(), 2);
            (p.sans_hash(), p.matched_prefix())
        };
        let anchor_trunc = RequestAnchor::from_plan(&req_trunc, sans4, matched4, &mut chain);
        assert_eq!(anchor_trunc.input.len(), 2);
        assert_eq!(anchor_trunc.input.capacity(), 2);
    }
}
