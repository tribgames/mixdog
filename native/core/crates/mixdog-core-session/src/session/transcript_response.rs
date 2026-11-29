use mixdog_js::js_trim;
use mixdog_js::value_to_string;
use mixdog_protocol::ItemMeta;
use mixdog_protocol::MaybeBlob;
use mixdog_protocol::ThreadItem;
use mixdog_protocol::message_class::envelope::CARD_SURFACES;
use mixdog_protocol::message_class::envelope::Parsed;
use mixdog_protocol::message_class::envelope::agent_job_ids;
use mixdog_protocol::message_class::envelope::is_terminal_error_status;
use mixdog_protocol::message_class::envelope::parse_synthetic_agent_message;
use mixdog_protocol::message_class::js::or_str;
use mixdog_protocol::message_class::js::re;
use mixdog_protocol::text_class::parse_task_notification;
use serde_json::Value;
use serde_json::json;

use super::transcript_convert::Ctx;
use super::transcript_convert::item_of;
use super::transcript_rows::Row;
use super::transcript_rows::num_value;

/// A task session's completion as `notifySessionCompletion(owner, text, meta)` emits it.
pub struct Completion<'a> {
    pub content: &'a str,
    pub meta: &'a Value,
}

/// What the transcript does with a completion.
#[derive(Debug, Clone, PartialEq)]
pub enum Delivery {
    /// A new item at the end of the transcript.
    Push(ThreadItem),
    /// The last item, extended by the response (same id).
    Patch(ThreadItem),
}

/// The transcript's item for `completion`: a new card `id`, or the `previous` (last) item
/// extended. `None` when the text is no card at all (it then shows as a user or
/// synthetic row); `now` is the arrival time in milliseconds.
pub fn agent_response(completion: &Completion<'_>, id: &str, previous: Option<&ThreadItem>, now: i64) -> Option<Delivery> {
    let (row, extends) = agent_response_row(completion, id, previous, now)?;
    Some(if extends { Delivery::Patch(item(row)) } else { Delivery::Push(item(row)) })
}

/// [`agent_response`] as the row the transcript stores: the card's row, and whether it is `previous` extended (the row
/// then keeps that item's id).
pub fn agent_response_row(completion: &Completion<'_>, id: &str, previous: Option<&ThreadItem>, now: i64) -> Option<(Row, bool)> {
    let text = js_trim(completion.content);
    let meta = completion.meta;
    let text_field = |key: &str| js_trim(&or_str(meta.get(key), "")).to_owned();
    let ids = agent_job_ids(text);
    let key = match text_field("execution_id") {
        id if !id.is_empty() => id,
        _ => ids.as_ref().map(|(task_id, _)| js_trim(task_id).to_owned()).unwrap_or_default(),
    };
    let status = match text_field("status") {
        status if !status.is_empty() => status,
        _ => ids.map(|(_, status)| status).unwrap_or_default(),
    };
    let row = response_row(text, id, &key, &text_field("execution_surface"), &status, now)?;
    if row.get("name").and_then(Value::as_str) == Some("agent")
        && let Some(previous) = previous.and_then(tool_row)
        && let Some(patch) = append_to_tail(&previous, &row, now)
    {
        let mut merged = previous;
        merged.extend(patch);
        return Some((merged, true));
    }
    Some((row, false))
}

fn item(row: Row) -> ThreadItem {
    item_of(row, &Ctx { turn: None, message: None, counts_prompt: false, source: None })
}

/// The member of a stored card body that holds the completion the card was built from (`{id, completion}`), and the only
/// member of an amend body that extends a card by one more completion (`{completion}`). A card stored so is no row: every
/// reader builds the row from it as [`agent_response_row`] built it live, so the completion's text is stored once and a
/// later completion adds its own record only. Any other body is a row as it shows (every card an earlier build stored).
const COMPLETION: &str = "completion";
/// The members of a completion's meta that its card is built from.
const CARD_META: [&str; 3] = ["execution_id", "execution_surface", "status"];

fn stored_completion(completion: &Completion<'_>, now: i64) -> Value {
    let meta: serde_json::Map<String, Value> =
        CARD_META.iter().filter_map(|key| completion.meta.get(*key).map(|value| ((*key).to_owned(), value.clone()))).collect();
    json!({ "content": completion.content, "meta": meta, "at": now })
}

/// The stored body of the new card `id` that `completion` shows at `now`.
pub fn stored_card(completion: &Completion<'_>, id: &str, now: i64) -> Value {
    json!({ "id": id, COMPLETION: stored_completion(completion, now) })
}

/// The stored body of the amend by which `completion`, arriving at `now`, extends the card it joins.
pub fn stored_extension(completion: &Completion<'_>, now: i64) -> Value {
    json!({ COMPLETION: stored_completion(completion, now) })
}

/// Whether an amend body extends the card it names rather than replacing its body.
pub fn is_extension(body: &Value) -> bool {
    body.as_object().is_some_and(|body| body.len() == 1 && body.contains_key(COMPLETION))
}

/// Whether `body` is a card stored as the completion it was built from.
fn is_stored_card(body: &Value) -> bool {
    body.get(COMPLETION).is_some() && body.get("kind").is_none()
}

/// The completion a stored body holds, and when it arrived.
fn completion_of(body: &Value) -> Option<(&str, &Value, i64)> {
    let completion = body.get(COMPLETION)?;
    Some((completion.get("content")?.as_str()?, completion.get("meta")?, completion.get("at")?.as_i64()?))
}

/// The row of a card stored as its completion ([`stored_card`]); `None` for any other body, which is the row it shows.
pub fn stored_row(iid: &str, body: &Value) -> Option<Value> {
    if !is_stored_card(body) {
        return None;
    }
    let (content, meta, at) = completion_of(body)?;
    let id = body.get("id").and_then(Value::as_str).unwrap_or(iid);
    agent_response_row(&Completion { content, meta }, id, None, at).map(|(row, _)| Value::Object(row))
}

/// The body row `iid` reads as: `body` is its own body or the newest amend that replaced it whole, `extensions` the bodies of
/// the amends after that one, oldest first. Each extension is applied as the live card took its completion: onto the card as
/// it then showed.
pub fn amended_body(iid: &str, body: Value, extensions: &[Value]) -> Value {
    let mut row = stored_row(iid, &body).unwrap_or(body);
    for extension in extensions {
        row = extended(iid, row, extension);
    }
    row
}

fn extended(iid: &str, row: Value, extension: &Value) -> Value {
    let (Some((content, meta, at)), Some(fields)) = (completion_of(extension), row.as_object()) else { return row };
    let mut fields = fields.clone();
    if !fields.get("id").is_some_and(Value::is_string) {
        fields.insert("id".into(), json!(iid));
    }
    let mut shown = item(fields);
    super::super::reads::mark_history_position(&mut shown, iid, 0);
    match agent_response_row(&Completion { content, meta }, iid, Some(&shown), at) {
        Some((merged, true)) => Value::Object(merged),
        // The card no longer takes the completion as it did live: it shows as it stood.
        _ => row,
    }
}

/// `taskNotificationHasBody(text)`.
pub(in crate::session) fn has_body(text: &str) -> bool {
    match parse_task_notification(text) {
        Some(n) => !n.result.is_empty() || !n.error.is_empty(),
        None => re(r"\n\s*\n[\s\S]*\S", "").is_match(text),
    }
}

/// `buildExecutionResponseToolItem(text, { id, responseKey, executionSurface, executionStatus,
/// now })`: the card's row, `None` when the text is no card and the surface names none.
fn response_row(text: &str, id: &str, response_key: &str, surface: &str, status: &str, now: i64) -> Option<Row> {
    let surface = js_trim(surface).to_lowercase();
    let status = js_trim(status).to_lowercase();
    let explicit = CARD_SURFACES.contains(&surface.as_str()).then(|| surface.clone());
    let synthetic = match parse_synthetic_agent_message(text) {
        Some(parsed) => parsed,
        None => {
            let name = explicit.clone()?;
            let mut args = serde_json::Map::new();
            args.insert("type".into(), json!("result"));
            if !status.is_empty() {
                args.insert("status".into(), json!(status));
            }
            if !response_key.is_empty() {
                args.insert("task_id".into(), json!(response_key));
            }
            args.insert("surface".into(), json!(name));
            Parsed {
                name,
                label: if status.is_empty() { "completed".into() } else { status.clone() },
                args,
                result: js_trim(text).to_owned(),
                raw_result: None,
                is_error: None,
            }
        }
    };
    let label = if synthetic.label.is_empty() { "notification".to_owned() } else { synthetic.label.clone() };
    let name = match explicit {
        Some(name) => name,
        None if synthetic.name.is_empty() => "task".to_owned(),
        None => synthetic.name.clone(),
    };
    let is_agent = name == "agent";
    let mut args = synthetic.args.clone();
    if !surface.is_empty() {
        args.insert("surface".into(), json!(surface));
    }
    if !status.is_empty() {
        args.insert("status".into(), json!(status));
    }
    if is_agent {
        args.insert("type".into(), json!("result"));
    }
    let raw_result = synthetic.raw_result.clone().unwrap_or_else(|| text.to_owned());
    let body = has_body(text);
    let key = if response_key.is_empty() { or_str(args.get("task_id"), "") } else { response_key.to_owned() };
    let key = js_trim(&key).to_owned();
    let is_error = synthetic.is_error.clone().unwrap_or_else(|| Value::Bool(is_terminal_error_status(&label)));
    let mut row = Row::new();
    row.insert("kind".into(), json!("tool"));
    row.insert("id".into(), json!(id));
    row.insert("name".into(), json!(name));
    row.insert("args".into(), Value::Object(args));
    row.insert("result".into(), json!(synthetic.result));
    row.insert("rawResult".into(), json!(raw_result));
    row.insert("isError".into(), is_error.clone());
    row.insert("expanded".into(), json!(false));
    row.insert("count".into(), json!(1));
    row.insert("completedCount".into(), json!(1));
    row.insert("startedAt".into(), num_value(now as f64));
    row.insert("completedAt".into(), num_value(now as f64));
    if is_agent {
        let raw = js_trim(&raw_result);
        let at = raw_result.find(raw).filter(|_| !raw.is_empty()).map(|start| (start, start + raw.len()));
        let response = Response { key: key.clone(), raw: raw.to_owned(), has_body: body, is_error: is_error == Value::Bool(true) };
        row.insert("agentDirection".into(), json!("inbound"));
        row.insert("agentResponseKey".into(), json!(key));
        row.insert("agentResponseHasBody".into(), json!(body));
        row.insert("agentResponseAggregate".into(), json!(false));
        row.insert("agentResponseEntries".into(), json!([response.entry(at)]));
    }
    Some(row)
}

/// One response of an agent card (`responseEntry(response)`): its key, raw text and flags.
struct Response {
    key: String,
    raw: String,
    has_body: bool,
    is_error: bool,
}

impl Response {
    /// The response a card row or a stored entry states; its raw text is the first of `raw` that is set.
    fn of(response: &Value, key: &Value, raw: &[&str]) -> Self {
        let raw = raw.iter().find_map(|name| response.get(*name).filter(|v| !v.is_null())).map(|v| js_trim(&value_to_string(v)).to_owned());
        Self::flagged(response, key, raw.unwrap_or_default())
    }

    /// An entry of `card`'s `agentResponseEntries`: its raw text is its own (`raw`, as an earlier build stored it), else the
    /// span `rawAt` names of the card's `rawResult`.
    fn listed(entry: &Value, card: &Row) -> Self {
        const OWN: [&str; 2] = ["rawResult", "raw"];
        if OWN.iter().any(|name| entry.get(*name).is_some_and(|raw| !raw.is_null())) {
            return Self::of(entry, entry.get("key").unwrap_or(&Value::Null), &OWN);
        }
        let text = card.get("rawResult").and_then(Value::as_str).unwrap_or_default();
        let span = entry.get("rawAt").and_then(Value::as_array).and_then(|at| Some((at.first()?.as_u64()? as usize, at.get(1)?.as_u64()? as usize)));
        let raw = span.and_then(|(start, end)| text.get(start..end)).unwrap_or_default().to_owned();
        Self::flagged(entry, entry.get("key").unwrap_or(&Value::Null), raw)
    }

    fn flagged(response: &Value, key: &Value, raw: String) -> Self {
        Self {
            key: or_str(Some(key), ""),
            raw,
            has_body: response.get("hasBody") == Some(&Value::Bool(true)),
            is_error: response.get("isError") == Some(&Value::Bool(true)),
        }
    }

    /// Its entry: the raw text is the card's `rawResult` at the byte span `at`, never a copy of it.
    fn entry(&self, at: Option<(usize, usize)>) -> Value {
        let mut entry = json!({ "key": self.key, "hasBody": self.has_body, "isError": self.is_error });
        if let Some((start, end)) = at {
            entry["rawAt"] = json!([start, end]);
        }
        entry
    }
}

/// `appendAgentResponseTail(previous, response, now)`: the patch that adds `response` (a card
/// row) to `previous`, `None` when `previous` is no inbound agent card or the presentation
/// phase differs (a bodyless failure stays a separate row from a later full body).
fn append_to_tail(previous: &Row, response: &Row, now: i64) -> Option<Row> {
    if previous.get("kind").and_then(Value::as_str) != Some("tool") || previous.get("agentDirection").and_then(Value::as_str) != Some("inbound") {
        return None;
    }
    let fields = |name: &str| response.get(name).cloned().unwrap_or(Value::Null);
    let next = {
        let view = json!({
            "result": response.get("result"),
            "rawResult": response.get("rawResult"),
            "hasBody": response.get("agentResponseHasBody"),
            "isError": response.get("isError"),
        });
        Response::of(&view, &fields("agentResponseKey"), &["rawResult", "raw"])
    };
    let mut entries: Vec<Response> = match previous.get("agentResponseEntries") {
        Some(Value::Array(list)) if !list.is_empty() => list.iter().map(|entry| Response::listed(entry, previous)).collect(),
        _ => {
            let view = json!({
                "result": previous.get("result"),
                "rawResult": previous.get("rawResult").filter(|v| !v.is_null()).or_else(|| previous.get("result")),
                "hasBody": previous.get("agentResponseHasBody"),
                "isError": previous.get("isError"),
            });
            vec![Response::of(&view, &previous.get("agentResponseKey").cloned().unwrap_or(Value::Null), &["rawResult", "raw"])]
        }
    };
    let existing = (!next.key.is_empty()).then(|| entries.iter().position(|e| e.key == next.key)).flatten();
    match existing {
        // A preview, final or retry of one execution is one response.
        Some(index) => entries[index] = next,
        None => {
            if previous.get("agentResponseHasBody") != Some(&Value::Bool(next.has_body)) {
                return None;
            }
            entries.push(next);
        }
    }
    // Each response's text once, numbered, in the card's `rawResult`; its entry names its span there.
    let mut raw = String::new();
    let mut listed = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        if entry.raw.is_empty() {
            listed.push(entry.entry(None));
            continue;
        }
        if !raw.is_empty() {
            raw.push_str("\n\n");
        }
        raw.push_str(&format!("{}. agent\n", index + 1));
        let start = raw.len();
        raw.push_str(&entry.raw);
        listed.push(entry.entry(Some((start, raw.len()))));
    }
    let mut patch = Row::new();
    patch.insert("args".into(), fields("args"));
    if let Some(result) = response.get("result") {
        patch.insert("result".into(), result.clone());
    }
    patch.insert("rawResult".into(), if raw.is_empty() { Value::Null } else { json!(raw) });
    patch.insert("isError".into(), json!(entries.iter().any(|e| e.is_error)));
    patch.insert("count".into(), json!(entries.len()));
    patch.insert("completedCount".into(), json!(entries.len()));
    patch.insert("completedAt".into(), num_value(now as f64));
    patch.insert("agentResponseKeys".into(), json!(entries.iter().map(|e| e.key.as_str()).filter(|k| !k.is_empty()).collect::<Vec<_>>()));
    patch.insert("agentResponseHasBody".into(), json!(entries.iter().all(|e| e.has_body)));
    patch.insert("agentResponseAggregate".into(), json!(entries.len() > 1));
    patch.insert("agentResponseEntries".into(), Value::Array(listed));
    Some(patch)
}

/// The row a live tool card item came from: its typed fields and the rest of its attributes.
/// `None` for another item, or a card whose text lives out of line (a live card is inline).
fn tool_row(item: &ThreadItem) -> Option<Row> {
    let ThreadItem::ToolCall { id, name, input, run, meta, .. } = item else { return None };
    let inline = |text: &Option<MaybeBlob<mixdog_protocol::SharedText>>| match text {
        Some(MaybeBlob::Inline(text)) => Some(Some(text.as_str().to_owned())),
        Some(MaybeBlob::Blob(_)) => None,
        None => Some(None),
    };
    let ItemMeta { at, message_id, posted, ext, .. } = meta;
    let mut row = Row::new();
    row.insert("kind".into(), json!("tool"));
    row.insert("id".into(), json!(id.as_str()));
    row.insert("name".into(), json!(name));
    row.insert("args".into(), input.clone());
    if let Some(result) = inline(&run.result)? {
        row.insert("result".into(), json!(result));
    }
    if let Some(raw) = inline(&run.raw_result)? {
        row.insert("rawResult".into(), json!(raw));
    }
    if let Some(is_error) = run.is_error {
        row.insert("isError".into(), json!(is_error));
    }
    for (key, value) in [("startedAt", run.started_at), ("completedAt", run.completed_at), ("at", *at)] {
        if let Some(value) = value {
            row.insert(key.into(), Value::from(value));
        }
    }
    for (key, value) in [("count", run.count), ("completedCount", run.completed_count)] {
        if let Some(value) = value {
            row.insert(key.into(), json!(value));
        }
    }
    if let Some(message_id) = message_id {
        row.insert("messageId".into(), json!(message_id));
    }
    if let Some(posted) = posted {
        row.insert("posted".into(), json!(posted));
    }
    for (key, value) in ext {
        row.insert(key.clone(), value.clone());
    }
    Some(row)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::disallowed_methods, reason = "test setup: reads the recorded fixture")]
}
