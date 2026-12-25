//! The thread reducer: `thread/snapshot` and the thread feed notifications folded into the session state (the fold of
//! `packages/protocol-client/src/session-state.ts`, protocol.md §2.5 and §5.1).
//!
//! The fold keeps the transcript rows, the fields the section notifications own and the live assistant text of one thread feed.
//! Its state is one JSON record the client library carries from notification to notification (`ThreadFold::state`); the
//! projection the UI reads is [`crate::state::desktop_session_state`]:
//!
//! | member | what |
//! | --- | --- |
//! | `sessionId` | the thread |
//! | `items` | one row per item, in feed order |
//! | `liveRows`, `stoppedRows` | the positions in `items` of the rows a live turn built, and of those whose card the Stop ended |
//! | `transcript` | `items` merged into aggregate cards (what the TypeScript memoizes on the identity of the row array) |
//! | `fields` | the fields owned by section notifications and by `thread/snapshot.state`; an absent field is absent here |
//! | `live` | the assistant text being streamed: `{ id, identity, text }` or `null` |
//! | `structureRevision` | how many times the rows changed structure (an item entered, was replaced, or the log was cut back) |
//! | `partialShown` | a live row has shown an unfinished line since the fold began: from then on `streamingPartial` is held |
//! | `frames`, `framedRevision` | the core's `thread/frame` announcements since the fold began, and `structureRevision` as Node's frames commit it |

use mixdog_app_protocol::JsonRpcNotification;
use mixdog_app_server_client::Json;
use mixdog_app_server_client::ThreadReducer;
use mixdog_js::js_trim;
use mixdog_js::js_words;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::rows::ITEMS_PER_STEP;
use crate::rows::Opt;
use crate::rows::Row;
use crate::rows::RowRef;
use crate::rows::StartedTasks;
use crate::rows::coalesce;
use crate::rows::fld;
use crate::rows::item_rows;
use crate::rows::js_string;
use crate::rows::merge_tool_rows_steps;
use crate::rows::row_of;
use crate::rows::rows_of;
use crate::rows::text;
use crate::rows::truthy;

/// An object section that owns several fields, replaced as a whole (a field the value omits is removed), or a section that owns
/// one field (JSON `null` removes it).
enum Section {
    Fields { key: &'static str, fields: &'static [&'static str] },
    Field { key: &'static str, field: &'static str },
}

const SECTIONS: &[(&str, Section)] = &[
    (
        "thread/runtime/updated",
        Section::Fields {
            key: "runtime",
            fields: &[
                "busy",
                "commandBusy",
                "thinking",
                "spinner",
                "commandStatus",
                "progressHint",
                "activeTools",
                "clientHostPid",
                "toasts",
                "activeToolSummary",
                "toolMode",
                "setupChanged",
            ],
        },
    ),
    (
        "thread/route/updated",
        Section::Fields {
            key: "route",
            fields: &[
                "sessionProvider",
                "sessionModel",
                "fast",
                "fastCapable",
                "autoEffort",
                "effortAuto",
                "modelParameters",
                "selectedContextWindow",
                "effort",
                "provider",
                "model",
                "accountPin",
                "turnEffort",
                "effortOptions",
                "cwd",
                "sessionForkedFrom",
                "systemShell",
                "webSearchRoute",
                "autoClear",
            ],
        },
    ),
    (
        "thread/context/updated",
        Section::Fields {
            key: "context",
            fields: &[
                "contextPercent",
                "contextTokens",
                "contextDefaultPercent",
                "contextWindow",
                "displayContextWindow",
                "autoCompactTokenLimit",
                "stats",
                "rawContextWindow",
                "effectiveContextWindowPercent",
                "compactBoundaryTokens",
            ],
        },
    ),
    ("thread/agents/updated", Section::Fields { key: "agents", fields: &["agentWorkers", "agentJobs", "agentScope"] }),
    (
        "thread/workflow/updated",
        Section::Fields { key: "workflow", fields: &["workflow", "orchestrationMode", "pendingWorkflowSwitch", "pendingOrchestrationModeSwitch"] },
    ),
    ("thread/approvals/updated", Section::Fields { key: "approvals", fields: &["toolApprovalResult", "handoffQuestions"] }),
    ("thread/todo/updated", Section::Field { key: "todo", field: "todo" }),
    ("thread/goal/updated", Section::Field { key: "goal", field: "goal" }),
    ("thread/quotaResume/updated", Section::Field { key: "quotaResume", field: "quotaResume" }),
    ("thread/shellJobs/updated", Section::Field { key: "shellJobs", field: "shellJobs" }),
    ("thread/workspace/updated", Section::Field { key: "workspace", field: "workspace" }),
    ("thread/promptRestore", Section::Field { key: "promptRestore", field: "promptRestore" }),
    ("thread/pendingUndo/updated", Section::Field { key: "pendingUndo", field: "pendingUndo" }),
    ("thread/providerAccount/changed", Section::Field { key: "providerAccountChange", field: "providerAccountChange" }),
    ("thread/remote/updated", Section::Field { key: "remoteEnabled", field: "remoteEnabled" }),
    // The setup tool's desktop request (`{ id, at }`, Node's session store `setupUiRequest`), held by the thread until a window
    // claims it or its claim window ends; a snapshot carries it as a replay does.
    ("thread/setupUiRequest/updated", Section::Field { key: "setupUiRequest", field: "setupUiRequest" }),
    // A group room log's view while the room runs (`{ busy, toolApproval?, typing?, handoffQuestions? }`, Node's
    // `decorateRoomSnapshot`): not a field of its own, laid over the log's fields by the projection.
    ("thread/roomView/updated", Section::Field { key: "roomView", field: "roomView" }),
];

/// Up-arrow recall holds at most this many prompts (`PROMPT_HISTORY_LIMIT`).
const PROMPT_HISTORY_LIMIT: usize = 50;

/// `text.replace(/\s+/g, ' ').trim()`.
fn collapse(prompt: &str) -> String {
    js_words(prompt).collect::<Vec<_>>().join(" ")
}

/// `thread/promptHistory/updated`: `added` puts the prompt first, replacing an entry of the same whitespace-collapsed text, and
/// keeps the newest 50; `replaced` is the whole list. The list is the core's, over the whole transcript, never derived from the
/// resumed rows (a window shorter than the transcript).
fn prompt_history_of(held: Opt, change: Opt) -> Vec<Value> {
    let held_list = || match held {
        Some(Value::Array(list)) => list.clone(),
        _ => Vec::new(),
    };
    let kind = text(fld(change, "kind"));
    if kind == "replaced" {
        return match fld(change, "prompts") {
            Some(Value::Array(prompts)) => prompts.clone(),
            _ => Vec::new(),
        };
    }
    let Some(Value::String(prompt)) = fld(change, "prompt") else { return held_list() };
    if kind != "added" {
        return held_list();
    }
    let key = collapse(prompt);
    let mut list = vec![Value::String(prompt.clone())];
    list.extend(held_list().into_iter().filter(|entry| entry.as_str().is_none_or(|entry| collapse(entry) != key)));
    list.truncate(PROMPT_HISTORY_LIMIT);
    list
}

/// Applies one section value to the field record.
fn with_section(fields: &mut Map<String, Value>, section: &Section, value: Opt) {
    match section {
        Section::Field { field, .. } => match value {
            None | Some(Value::Null) => {
                fields.shift_remove(*field);
            }
            Some(value) => {
                fields.insert((*field).to_owned(), value.clone());
            }
        },
        Section::Fields { fields: names, .. } => {
            for name in *names {
                match fld(value, name) {
                    None => {
                        fields.shift_remove(*name);
                    }
                    Some(member) => {
                        fields.insert((*name).to_owned(), member.clone());
                    }
                }
            }
        }
    }
}

fn section_key(section: &Section) -> &'static str {
    match section {
        Section::Fields { key, .. } | Section::Field { key, .. } => key,
    }
}

/// The queue as clients hold it, Node's projection of a queue entry (`session-state-projection.mjs:33-49`): `id`, `submittedAt`,
/// `text` and `displayText` (the same shown text), `mode`, `priority`, the sender's source fields and the images. A queued entry is
/// named by the submission it answers (Node's `makeQueueEntry` id), which the core carries as `clientSubmissionId` beside its own
/// queue id; its `submittedAt` is the core's `enqueuedAt`.
fn queue_of(queued: Opt) -> Vec<Value> {
    let Some(Value::Array(rows)) = queued else { return Vec::new() };
    rows.iter()
        .map(|row| {
            // Only the core's queue rows (they carry `enqueuedAt`) are projected; a row already in the projected shape stays as it is.
            let Some(entry) = row.as_object().filter(|entry| entry.contains_key("enqueuedAt")) else { return row.clone() };
            let mut source = entry.clone();
            let submission = source.shift_remove("clientSubmissionId");
            let enqueued_at = source.shift_remove("enqueuedAt");
            let id = source.shift_remove("id");
            let shown = match source.shift_remove("text") {
                Some(Value::String(own)) => own,
                _ => String::new(),
            };
            let mode = source.shift_remove("mode");
            let priority = source.shift_remove("priority");
            let images = source.shift_remove("images");
            let mut out = Map::new();
            let named = match submission {
                Some(Value::String(own)) if !own.is_empty() => Some(Value::String(own)),
                _ => id,
            };
            if let Some(named) = named {
                out.insert("id".to_owned(), named);
            }
            if let Some(at) = enqueued_at {
                out.insert("submittedAt".to_owned(), at);
            }
            out.insert("text".to_owned(), json!(shown));
            out.insert("displayText".to_owned(), json!(shown));
            out.insert("mode".to_owned(), mode.filter(|mode| truthy(Some(mode))).unwrap_or_else(|| json!("prompt")));
            out.insert("priority".to_owned(), priority.filter(|priority| truthy(Some(priority))).unwrap_or_else(|| json!("next")));
            out.extend(source);
            if let Some(images) = images
                && images.as_array().is_some_and(|list| !list.is_empty())
            {
                out.insert("images".to_owned(), images);
            }
            Value::Object(out)
        })
        .collect()
}

fn fields_of_state(state: Opt, has_older: bool) -> Map<String, Value> {
    let mut fields = Map::new();
    for (_, section) in SECTIONS {
        with_section(&mut fields, section, fld(state, section_key(section)));
    }
    if let Some(title @ Value::String(_)) = fld(state, "title") {
        fields.insert("desktopSessionTitle".to_owned(), title.clone());
    }
    if has_older {
        fields.insert("transcriptHasOlder".to_owned(), json!(true));
    }
    if let Some(list @ Value::Array(_)) = fld(state, "promptHistoryList") {
        fields.insert("promptHistoryList".to_owned(), list.clone());
    }
    fields.insert("queued".to_owned(), Value::Array(queue_of(fld(state, "queued"))));
    fields
}

/// The live row as `streamingTail` (what the terminal shows, gated to completed lines) and `streamingPartial` (the unfinished
/// line beyond it), as the engine publishes them today (turn-stream.mjs `partialNow`). `live` is the fold's `{ id, identity, text }`;
/// `from` is a position in UTF-16 units, as JavaScript counts.
pub(crate) fn live_fields(live: &Value) -> Map<String, Value> {
    let live = Some(live);
    let body = text(fld(live, "text"));
    let id = fld(live, "id").cloned().unwrap_or(Value::Null);
    let identity = fld(live, "identity").cloned().unwrap_or_else(|| json!({}));
    let cut_at = body.rfind('\n').map_or(0, |at| at + 1);
    let (head, rest) = body.split_at(cut_at);
    let cut = head.encode_utf16().count();
    let mut out = Map::new();
    if cut > 0 {
        let mut tail = identity.as_object().cloned().unwrap_or_default();
        tail.insert("text".to_owned(), json!(head));
        out.insert("streamingTail".to_owned(), Value::Object(tail));
        if !rest.is_empty() {
            out.insert("streamingPartial".to_owned(), json!({ "id": id, "from": cut, "text": rest }));
        }
    } else if !js_trim(body).is_empty() {
        out.insert("streamingPartial".to_owned(), json!({ "id": id, "from": 0, "text": body, "tail": identity }));
    }
    out
}

/// Equivalent to `live_fields(live).contains_key("streamingPartial")` without cloning `identity`
/// or scanning the accumulated text in UTF-16.
fn has_streaming_partial(body: &str) -> bool {
    match body.rfind('\n') {
        Some(at) => at + 1 < body.len(),
        None => !js_trim(body).is_empty(),
    }
}

/// The assistant text being streamed.
struct Live {
    id: String,
    identity: Map<String, Value>,
    text: String,
}

impl Live {
    fn to_value(&self) -> Value {
        json!({ "id": self.id, "identity": self.identity, "text": self.text })
    }

    fn of(value: Opt) -> Option<Self> {
        let value = value.filter(|value| value.is_object())?;
        Some(Self {
            id: text(fld(Some(value), "id")).to_owned(),
            identity: fld(Some(value), "identity").and_then(Value::as_object).cloned().unwrap_or_default(),
            text: text(fld(Some(value), "text")).to_owned(),
        })
    }
}

/// The reducer state of one thread feed, as the members of the record in the module's table.
struct Fold {
    session_id: String,
    items: Vec<Value>,
    live_rows: Vec<bool>,
    stopped_rows: Vec<bool>,
    /// The tasks its rows started, kept with it so that a merge does not look for them again.
    started_tasks: StartedTasks,
    transcript: Vec<Value>,
    fields: Map<String, Value>,
    live: Option<Live>,
    structure_revision: u64,
    partial_shown: bool,
    frames: u64,
    framed_revision: u64,
}

fn count(value: Opt) -> u64 {
    value.and_then(Value::as_u64).unwrap_or(0)
}

fn positions(flags: &[bool]) -> Value {
    Value::Array(flags.iter().enumerate().filter(|(_, flag)| **flag).map(|(at, _)| json!(at)).collect())
}

fn flags_of_array(list: Opt, len: usize) -> Vec<bool> {
    let mut flags = vec![false; len];
    if let Some(Value::Array(list)) = list {
        for at in list.iter().filter_map(Value::as_u64) {
            if let Some(flag) = usize::try_from(at).ok().and_then(|at| flags.get_mut(at)) {
                *flag = true;
            }
        }
    }
    flags
}

/// `row` in the place of the row of its id, or else at `place` (`None`: after them all).
fn upsert_row(items: &mut Vec<Value>, live_rows: &mut Vec<bool>, stopped_rows: &mut Vec<bool>, row: Row, place: Option<usize>) {
    let id = fld(Some(&row.value), "id");
    let at = items.iter().rposition(|held| strict_eq(fld(Some(held), "id"), id));
    match (at, place) {
        (Some(at), _) => {
            live_rows[at] = row.live;
            stopped_rows[at] = row.stopped;
            items[at] = row.value;
        }
        (None, Some(place)) => {
            live_rows.insert(place, row.live);
            stopped_rows.insert(place, row.stopped);
            items.insert(place, row.value);
        }
        (None, None) => {
            live_rows.push(row.live);
            stopped_rows.push(row.stopped);
            items.push(row.value);
        }
    }
}

/// The id of the row a live text begun now follows: the newest row shown (null: none). The text's row stands after it.
fn row_before<'a>(mut ids: impl Iterator<Item = Option<&'a Value>>) -> Value {
    ids.next().flatten().cloned().unwrap_or(Value::Null)
}

/// Where the row of the live text that ends now goes when no row of it is held: before the first call shown since the text
/// began (the row it `follows`), where its record stands, as the text is told ended after calls that began after it. `None`,
/// after them all, when none came or the row it followed is gone.
fn settled_place(items: &[Value], follows: Option<&Value>) -> Option<usize> {
    let begin = match follows? {
        Value::Null => 0,
        follows => items.iter().rposition(|row| row.get("id") == Some(follows))? + 1,
    };
    items[begin..].iter().position(|row| text(row.get("kind")) == "tool").map(|at| begin + at)
}

fn is_fold_object(state: &Value) -> bool {
    let Some(map) = state.as_object() else { return false };
    matches!(map.get("sessionId"), Some(Value::String(_)))
        && matches!(map.get("fields"), Some(Value::Object(_)))
        && matches!(map.get("items"), Some(Value::Array(_)))
        && matches!(map.get("transcript"), Some(Value::Array(_)))
        && matches!(map.get("liveRows"), Some(Value::Array(_)))
        && matches!(map.get("stoppedRows"), Some(Value::Array(_)))
        && matches!(map.get("startedTasks"), Some(Value::Object(_)))
        && matches!(map.get("live"), Some(Value::Null | Value::Object(_)))
        && matches!(map.get("partialShown"), Some(Value::Bool(_)))
        && map.contains_key("frames")
        && map.contains_key("framedRevision")
        && map.contains_key("structureRevision")
}

fn ensure_fold_map(state: &mut Json) -> &mut Map<String, Value> {
    if !is_fold_object(state) {
        *state = Fold::from_state(state).into_state();
    }
    state.as_object_mut().expect("fold state is an object")
}

fn fields_mut(state: &mut Json) -> Option<&mut Map<String, Value>> {
    match ensure_fold_map(state).get_mut("fields") {
        Some(Value::Object(fields)) => Some(fields),
        _ => None,
    }
}

fn row_refs<'a>(items: &'a [Value], live_rows: &[bool], stopped_rows: &[bool]) -> Vec<RowRef<'a>> {
    items.iter().zip(live_rows.iter().zip(stopped_rows)).map(|(value, (live, stopped))| RowRef { value, live: *live, stopped: *stopped }).collect()
}

/// The fold's rows and their live and stopped flags, taken out of `map` to be changed and put back with [`put_rows`].
fn take_rows(map: &mut Map<String, Value>) -> (Vec<Value>, Vec<bool>, Vec<bool>) {
    let items = match map.get_mut("items") {
        Some(Value::Array(items)) => std::mem::take(items),
        _ => Vec::new(),
    };
    let live_rows = flags_of_array(map.get("liveRows"), items.len());
    let stopped_rows = flags_of_array(map.get("stoppedRows"), items.len());
    (items, live_rows, stopped_rows)
}

/// Puts changed rows back with their merged transcript, as one structure change.
fn put_rows(map: &mut Map<String, Value>, items: Vec<Value>, live_rows: &[bool], stopped_rows: &[bool]) {
    let starts = StartedTasks::from_value(map.get_mut("startedTasks").map(Value::take).unwrap_or_default());
    let transcript = merge_tool_rows_steps(&row_refs(&items, live_rows, stopped_rows), &starts, || {});
    if let Some(slot) = map.get_mut("startedTasks") {
        *slot = starts.into_value();
    }
    let rev = map.get("structureRevision").and_then(Value::as_u64).unwrap_or(0) + 1;
    if let Some(slot) = map.get_mut("items") {
        *slot = Value::Array(items);
    }
    if let Some(slot) = map.get_mut("liveRows") {
        *slot = positions(live_rows);
    }
    if let Some(slot) = map.get_mut("stoppedRows") {
        *slot = positions(stopped_rows);
    }
    if let Some(slot) = map.get_mut("transcript") {
        *slot = Value::Array(transcript);
    }
    if let Some(slot) = map.get_mut("structureRevision") {
        *slot = json!(rev);
    }
}

fn starts_of(items: &[Value]) -> StartedTasks {
    let mut starts = StartedTasks::default();
    items.iter().for_each(|row| starts.add(row));
    starts
}

impl Fold {
    fn from_state(state: &Value) -> Self {
        let state = Some(state);
        let items: Vec<Value> = match fld(state, "items") {
            Some(Value::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        Self {
            session_id: text(fld(state, "sessionId")).to_owned(),
            live_rows: flags_of_array(fld(state, "liveRows"), items.len()),
            stopped_rows: flags_of_array(fld(state, "stoppedRows"), items.len()),
            started_tasks: starts_of(&items),
            transcript: match fld(state, "transcript") {
                Some(Value::Array(rows)) => rows.clone(),
                _ => Vec::new(),
            },
            fields: fld(state, "fields").and_then(Value::as_object).cloned().unwrap_or_default(),
            live: Live::of(fld(state, "live")),
            structure_revision: count(fld(state, "structureRevision")),
            partial_shown: fld(state, "partialShown") == Some(&Value::Bool(true)),
            frames: count(fld(state, "frames")),
            framed_revision: count(fld(state, "framedRevision")),
            items,
        }
    }

    fn into_state(self) -> Value {
        json!({
            "sessionId": self.session_id,
            "items": self.items,
            "liveRows": positions(&self.live_rows),
            "stoppedRows": positions(&self.stopped_rows),
            "startedTasks": self.started_tasks.into_value(),
            "transcript": self.transcript,
            "fields": self.fields,
            "live": self.live.as_ref().map_or(Value::Null, Live::to_value),
            "structureRevision": self.structure_revision,
            "partialShown": self.partial_shown,
            "frames": self.frames,
            "framedRevision": self.framed_revision,
        })
    }

    /// The transcript the UI reads: the rows merged into aggregate cards.
    fn merge(&mut self, yield_point: impl FnMut()) {
        self.transcript = merge_tool_rows_steps(&row_refs(&self.items, &self.live_rows, &self.stopped_rows), &self.started_tasks, yield_point);
    }

    /// `withLive`: `partialShown` is set once a live row has shown an unfinished line.
    fn set_live(&mut self, live: Option<Live>) {
        if !self.partial_shown
            && let Some(live) = &live
            && has_streaming_partial(&live.text)
        {
            self.partial_shown = true;
        }
        self.live = live;
    }
}

/// `a === b` of two values that may be absent: objects are never equal (identity), numbers compare as numbers.
fn strict_eq(a: Opt, b: Opt) -> bool {
    match (a, b) {
        (None, None) | (Some(Value::Null), Some(Value::Null)) => true,
        (Some(Value::Bool(x)), Some(Value::Bool(y))) => x == y,
        (Some(Value::String(x)), Some(Value::String(y))) => x == y,
        (Some(Value::Number(x)), Some(Value::Number(y))) => x.as_f64() == y.as_f64(),
        _ => false,
    }
}

/// The initial state of a `thread/snapshot`, `yield_point` called every `ITEMS_PER_STEP` rows and every `ROWS_PER_STEP` rows
/// merged, so a long transcript folds in budgeted turns. The merged transcript is built before the state is returned, so the
/// first read does not pay for it.
pub fn initial_steps(snapshot: &Json, mut yield_point: impl FnMut()) -> Json {
    let snapshot = Some(snapshot);
    let source: &[Value] = match fld(snapshot, "items") {
        Some(Value::Array(items)) => items,
        _ => &[],
    };
    let mut rows: Vec<Row> = Vec::new();
    let mut live: Option<Live> = None;
    for (at, item) in source.iter().enumerate() {
        // The reply the turn is streaming (the core's in-progress item, its text so far) is the live row `item/started` and its
        // deltas made, not a settled row: the next delta extends it.
        let streaming = text(fld(Some(item), "type")) == "agentMessage" && text(fld(fld(Some(item), "meta"), "status")) == "inProgress";
        match streaming.then(|| row_of(item)).flatten() {
            Some(row) => live = Some(live_of(Some(item), &row, row_before(rows.iter().rev().map(|row| row.value.get("id"))))),
            None => rows.extend(rows_of(item)),
        }
        if at % ITEMS_PER_STEP == ITEMS_PER_STEP - 1 {
            yield_point();
        }
    }
    // Node's store begins at 0 (initial-state.mjs:18) and a snapshot's rows enter it as one structure change (transcript-store.mjs:74,
    // a restore's `replaceItems`; a new task's first row is a push, frame-batched-store.mjs:37): a snapshot with rows is revision 1.
    let revision = u64::from(!rows.is_empty());
    let items: Vec<Value> = rows.iter_mut().map(|row| row.value.take()).collect();
    let mut fold = Fold {
        session_id: js_string(coalesce(fld(fld(snapshot, "thread"), "id"), Some(&json!("")))),
        live_rows: rows.iter().map(|row| row.live).collect(),
        stopped_rows: rows.iter().map(|row| row.stopped).collect(),
        started_tasks: starts_of(&items),
        items,
        transcript: Vec::new(),
        fields: fields_of_state(fld(snapshot, "state"), fld(snapshot, "hasOlder") == Some(&Value::Bool(true))),
        live: None,
        structure_revision: revision,
        partial_shown: false,
        frames: 0,
        framed_revision: revision,
    };
    fold.set_live(live);
    fold.merge(yield_point);
    fold.into_state()
}

/// The fold of the thread feed: `initial` for a `thread/snapshot`, `apply` for each notification after it.
#[derive(Debug, Default, Clone, Copy)]
pub struct SessionReducer;

impl SessionReducer {
    /// Applies one notification to `state` in place, mutating only the affected JSON fields so
    /// streaming deltas (`item/agentMessage/delta`), frame ticks (`thread/frame`), and section updates
    /// never clone `items` or `transcript`.
    pub fn apply_in_place(&self, state: &mut Json, notification: &JsonRpcNotification) {
        let params = notification.params.as_ref();
        let method = notification.method.as_str();
        if let Some((_, section)) = SECTIONS.iter().find(|(name, _)| *name == method) {
            if let Some(fields) = fields_mut(state) {
                with_section(fields, section, fld(params, "value"));
            }
            return;
        }
        match method {
            "thread/promptHistory/updated" => {
                if let Some(fields) = fields_mut(state) {
                    let history = prompt_history_of(fields.get("promptHistoryList"), fld(params, "value"));
                    fields.insert("promptHistoryList".to_owned(), Value::Array(history));
                }
            }
            "thread/queue/changed" => {
                if let Some(fields) = fields_mut(state) {
                    fields.insert("queued".to_owned(), Value::Array(queue_of(fld(params, "queued"))));
                }
            }
            "thread/name/updated" => {
                if let Some(fields) = fields_mut(state) {
                    match fld(params, "title").filter(|title| title.is_string()).cloned() {
                        Some(title) => {
                            fields.insert("desktopSessionTitle".to_owned(), title);
                        }
                        None => {
                            fields.shift_remove("desktopSessionTitle");
                        }
                    }
                }
            }
            "thread/goal/cleared" => {
                if let Some(fields) = fields_mut(state) {
                    fields.shift_remove("goal");
                }
            }
            "thread/frame" => {
                let map = ensure_fold_map(state);
                let frames = map.get("frames").and_then(Value::as_u64).unwrap_or(0) + 1;
                if let Some(slot) = map.get_mut("frames") {
                    *slot = json!(frames);
                }
                if fld(params, "structureChanged") == Some(&Value::Bool(true)) {
                    let framed = map.get("framedRevision").and_then(Value::as_u64).unwrap_or(0) + 1;
                    if let Some(slot) = map.get_mut("framedRevision") {
                        *slot = json!(framed);
                    }
                }
            }
            "turn/started" | "turn/completed" => {
                let map = ensure_fold_map(state);
                if let Some(slot) = map.get_mut("live") {
                    *slot = Value::Null;
                }
            }
            "item/started" | "item/completed" => apply_item_in_place(state, method == "item/completed", params),
            "item/agentMessage/delta" => apply_delta_in_place(state, params),
            "thread/historyReset" => apply_history_reset_in_place(state, params),
            _ => {}
        }
    }
}

impl ThreadReducer for SessionReducer {
    fn initial(&self, snapshot: &Json) -> Json {
        initial_steps(snapshot, || {})
    }

    fn apply(&self, state: &Json, notification: &JsonRpcNotification) -> Json {
        let mut next = state.clone();
        self.apply_in_place(&mut next, notification);
        next
    }

    fn apply_in_place(&self, state: &mut Json, notification: &JsonRpcNotification) {
        SessionReducer::apply_in_place(self, state, notification);
    }
}

/// `{ id, kind: 'assistant', streaming: true, follows }`: the identity of a row whose text is being streamed.
fn identity_of(id: &str, follows: Value) -> Map<String, Value> {
    let mut identity = Map::new();
    identity.insert("id".to_owned(), json!(id));
    identity.insert("kind".to_owned(), json!("assistant"));
    identity.insert("streaming".to_owned(), json!(true));
    identity.insert("follows".to_owned(), follows);
    identity
}

/// The live text of an `agentMessage` item: the row it settles as, without its text (`item/started` and a snapshot's in-progress
/// reply make the same live row). `follows`: the row it began after.
fn live_of(item: Opt, row: &Row, follows: Value) -> Live {
    let mut identity = row.value.as_object().cloned().unwrap_or_default();
    let shown = identity.shift_remove("text");
    identity.insert("kind".to_owned(), json!("assistant"));
    identity.insert("streaming".to_owned(), json!(true));
    identity.insert("follows".to_owned(), follows);
    Live { id: js_string(fld(item, "id")), identity, text: shown.as_ref().and_then(Value::as_str).unwrap_or("").to_owned() }
}

/// The row a live text begun now in `map` follows.
fn newest_row(map: &Map<String, Value>) -> Value {
    match map.get("items") {
        Some(Value::Array(items)) => row_before(items.iter().rev().map(|row| row.get("id"))),
        _ => Value::Null,
    }
}

/// Extends the live text the delta names, or starts it when another (or none) is live.
fn apply_delta_in_place(state: &mut Json, params: Opt) {
    let map = ensure_fold_map(state);
    let id = js_string(fld(params, "itemId"));
    let delta = text(fld(params, "delta"));
    let need_partial = map.get("partialShown") != Some(&Value::Bool(true));
    let starts = !matches!(map.get("live"), Some(Value::Object(live)) if text(live.get("id")) == id.as_str());
    let follows = starts.then(|| newest_row(map));
    let became_partial = match map.get_mut("live") {
        Some(Value::Object(live)) if text(live.get("id")) == id.as_str() => {
            match live.get_mut("text") {
                Some(Value::String(buf)) => buf.push_str(delta),
                _ => {
                    live.insert("text".to_owned(), Value::String(delta.to_owned()));
                }
            }
            need_partial && has_streaming_partial(text(live.get("text")))
        }
        slot => {
            let became = need_partial && has_streaming_partial(delta);
            if let Some(slot) = slot {
                *slot = Live { identity: identity_of(&id, follows.unwrap_or(Value::Null)), id, text: delta.to_owned() }.to_value();
            }
            became
        }
    };
    if became_partial && let Some(slot) = map.get_mut("partialShown") {
        *slot = Value::Bool(true);
    }
}

fn apply_item_in_place(state: &mut Json, completed: bool, params: Opt) {
    let item = fld(params, "item");
    let mut batched = item_rows(item.unwrap_or(&Value::Null)).into_iter();
    let Some(row) = batched.next() else { return };
    // Archiving updates the held window; rows outside it are read by history,
    // never appended below the compaction boundary.
    if row.value.get("archived") == Some(&Value::Bool(true))
        && !matches!(
            fld(Some(state), "items"),
            Some(Value::Array(items)) if items.iter().any(|held| strict_eq(held.get("id"), row.value.get("id")))
        )
    {
        return;
    }
    let map = ensure_fold_map(state);
    if text(fld(item, "type")) == "agentMessage" && !completed {
        let live = live_of(item, &row, newest_row(map));
        if map.get("partialShown") != Some(&Value::Bool(true))
            && has_streaming_partial(&live.text)
            && let Some(slot) = map.get_mut("partialShown")
        {
            *slot = Value::Bool(true);
        }
        if let Some(slot) = map.get_mut("live") {
            *slot = live.to_value();
        }
        return;
    }
    let id = fld(item, "id");
    let clear_live = completed
        && matches!(
            map.get("live"),
            Some(Value::Object(live)) if id.and_then(Value::as_str) == Some(text(live.get("id")))
        );
    // The text that ends is placed where it began, among the rows that came since.
    let follows = if clear_live && text(fld(item, "type")) == "agentMessage" {
        map.get("live").and_then(|live| live.get("identity")).and_then(|identity| identity.get("follows")).cloned()
    } else {
        None
    };
    // The texts the item's record took and tells no row of go with it.
    let taken = |id: Opt| matches!(fld(params, "texts"), Some(Value::Array(texts)) if texts.iter().any(|text| strict_eq(Some(text), id)));
    if (clear_live || taken(map.get("live").and_then(|live| live.get("id"))))
        && let Some(slot) = map.get_mut("live")
    {
        *slot = Value::Null;
    }
    let (mut items, mut live_rows, mut stopped_rows) = take_rows(map);
    let place = settled_place(&items, follows.as_ref());
    if let Some(slot) = map.get_mut("startedTasks") {
        let mut starts = StartedTasks::from_value(slot.take());
        std::iter::once(&row).chain(batched.as_slice()).for_each(|row| starts.add(&row.value));
        *slot = starts.into_value();
    }
    upsert_row(&mut items, &mut live_rows, &mut stopped_rows, row, place);
    for (index, card) in batched.enumerate() {
        upsert_row(&mut items, &mut live_rows, &mut stopped_rows, card, place.map(|at| at + 1 + index));
    }
    for at in (0..items.len()).rev() {
        if taken(items[at].get("id")) {
            items.remove(at);
            live_rows.remove(at);
            stopped_rows.remove(at);
        }
    }
    put_rows(map, items, &live_rows, &stopped_rows);
    // A room log's row and the view that landed with it are one revision: the view rides on the row's notification.
    if let Some(view) = fld(params, "roomView")
        && let Some(Value::Object(fields)) = map.get_mut("fields")
    {
        with_section(fields, &Section::Field { key: "roomView", field: "roomView" }, Some(view));
    }
}

fn apply_history_reset_in_place(state: &mut Json, params: Opt) {
    // `hasOlder` is the transcript's flag after the reset; an absent flag reads false, as in a snapshot.
    if let Some(fields) = fields_mut(state) {
        if fld(params, "hasOlder") == Some(&Value::Bool(true)) {
            fields.insert("transcriptHasOlder".to_owned(), json!(true));
        } else {
            fields.shift_remove("transcriptHasOlder");
        }
    }
    let map = ensure_fold_map(state);
    let from = fld(params, "fromItemId");
    let at = from
        .and_then(|from| map.get("items").and_then(Value::as_array).and_then(|items| items.iter().position(|row| strict_eq(fld(Some(row), "id"), Some(from)))));
    if let Some(slot) = map.get_mut("live") {
        *slot = Value::Null;
    }
    if from.is_some() && at.is_none() {
        return;
    }
    let keep = at.map_or(0, |at| at + 1);
    let (mut items, mut live_rows, mut stopped_rows) = take_rows(map);
    items.truncate(keep);
    live_rows.truncate(keep);
    stopped_rows.truncate(keep);
    put_rows(map, items, &live_rows, &stopped_rows);
}

#[cfg(test)]
mod tests {
    use mixdog_app_protocol::JsonRpcNotification;

    use super::*;

    fn note(method: &str, params: Value) -> JsonRpcNotification {
        serde_json::from_value(json!({ "method": method, "params": params })).expect("a notification")
    }

    fn snapshot(state: Value, has_older: bool) -> Json {
        json!({ "thread": { "id": "t" }, "items": [], "state": state, "hasOlder": has_older })
    }

    fn fields(state: &Json) -> &Value {
        &state["fields"]
    }

    #[test]
    fn prompt_history_adds_replaces_and_keeps_the_newest_fifty() {
        let reducer = SessionReducer;
        let mut state = reducer.initial(&snapshot(json!({ "promptHistoryList": ["b  c", "a"] }), true));
        assert_eq!(fields(&state)["promptHistoryList"], json!(["b  c", "a"]));
        for prompt in ["a", "b\n c"] {
            state = reducer.apply(&state, &note("thread/promptHistory/updated", json!({ "threadId": "t", "value": { "kind": "added", "prompt": prompt } })));
        }
        assert_eq!(fields(&state)["promptHistoryList"], json!(["b\n c", "a"]));
        let full: Vec<String> = (0..50).map(|i| format!("p{i}")).collect();
        state = reducer.apply(&state, &note("thread/promptHistory/updated", json!({ "value": { "kind": "replaced", "prompts": full } })));
        state = reducer.apply(&state, &note("thread/promptHistory/updated", json!({ "value": { "kind": "added", "prompt": "new" } })));
        let list = fields(&state)["promptHistoryList"].as_array().unwrap().clone();
        assert_eq!((list.len(), list[0].clone(), list[49].clone()), (50, json!("new"), json!("p48")));
    }

    /// A stored message told as one row names the other texts it took: their rows and the live one go, and no other.
    #[test]
    fn a_message_takes_the_texts_it_names_and_no_other() {
        let reducer = SessionReducer;
        let mut state = reducer.initial(&snapshot(json!({}), false));
        let text = |id: &str, said: &str| json!({ "type": "agentMessage", "id": id, "text": said, "meta": {} });
        for id in ["a", "b", "e"] {
            state = reducer.apply(&state, &note("item/completed", json!({ "threadId": "t", "turnId": "u", "item": text(id, id) })));
        }
        state = reducer.apply(&state, &note("item/agentMessage/delta", json!({ "threadId": "t", "turnId": "u", "itemId": "d", "delta": "d" })));
        let stored = |texts: Value| note("item/completed", json!({ "threadId": "t", "turnId": "u", "item": text("a", "***"), "texts": texts }));
        let shown = |state: &Json| state["items"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let taken = reducer.apply(&state, &stored(json!(["b", "d"])));
        assert_eq!((shown(&taken), &taken["live"]), (vec!["a".to_owned(), "e".to_owned()], &Value::Null));
        let live = reducer.apply(&state, &stored(json!(["b"])));
        assert_eq!((shown(&live), &live["live"]["id"]), (vec!["a".to_owned(), "e".to_owned()], &json!("d")));
    }

    #[test]
    fn a_history_reset_cuts_the_rows_back_and_sets_the_older_flag_from_the_notification() {
        let reducer = SessionReducer;
        let snap = json!({
            "thread": { "id": "t" }, "hasOlder": true, "state": {},
            "items": [
                { "type": "agentMessage", "id": "a", "text": "one", "meta": {} },
                { "type": "agentMessage", "id": "b", "text": "two", "meta": {} }
            ]
        });
        let state = reducer.initial(&snap);
        assert_eq!((state["structureRevision"].clone(), fields(&state)["transcriptHasOlder"].clone()), (json!(1), json!(true)));
        let cut = reducer.apply(&state, &note("thread/historyReset", json!({ "reason": "rewind", "fromItemId": "a", "hasOlder": false })));
        assert_eq!((cut["items"].as_array().unwrap().len(), cut["structureRevision"].clone()), (1, json!(2)));
        assert!(fields(&cut).get("transcriptHasOlder").is_none());
        let unknown = reducer.apply(&state, &note("thread/historyReset", json!({ "fromItemId": "gone", "hasOlder": true })));
        assert_eq!((unknown["items"].as_array().unwrap().len(), unknown["structureRevision"].clone()), (2, json!(1)));
        let cleared = reducer.apply(&state, &note("thread/historyReset", json!({ "reason": "clear" })));
        assert!(cleared["items"].as_array().unwrap().is_empty());
    }

    #[test]
    fn a_section_replaces_its_fields_as_a_whole_and_null_removes_a_one_field_section() {
        let reducer = SessionReducer;
        let mut state = reducer.initial(&snapshot(json!({ "runtime": { "busy": true, "spinner": "x" }, "goal": { "o": 1 } }), false));
        assert_eq!(fields(&state)["spinner"], "x");
        state = reducer.apply(&state, &note("thread/runtime/updated", json!({ "value": { "busy": false } })));
        assert_eq!(fields(&state)["busy"], false);
        assert!(fields(&state).get("spinner").is_none());
        state = reducer.apply(&state, &note("thread/goal/updated", json!({ "value": null })));
        assert!(fields(&state).get("goal").is_none());
    }

    #[test]
    fn compaction_history_and_live_updates_keep_the_same_boundary_and_archived_cards() {
        let reducer = SessionReducer;
        let call = |id: &str, archived: bool| {
            json!({
                "type": "toolCall", "id": id, "name": "read", "input": { "path": "src" },
                "run": { "callId": id, "result": "ok" },
                "meta": { "status": "completed", "ext": { "archived": archived } }
            })
        };
        let summary = json!({ "type": "agentMessage", "id": "summary", "text": "Investigation summary", "meta": {} });
        let divider = json!({ "type": "contextCompaction", "id": "divider:c1", "meta": {} });
        let prompt = json!({ "type": "userMessage", "id": "prompt", "content": [{ "type": "text", "text": "Continue" }], "meta": {} });
        let mut archived_summary = summary.clone();
        archived_summary["meta"]["ext"] = json!({ "archived": true });
        let mut history_summary = archived_summary.clone();
        history_summary["meta"]["ext"]["dividersAfter"] = json!([divider]);
        let initial = reducer.initial(&json!({
            "thread": { "id": "t" }, "state": {},
            "items": [call("read-1", true), call("read-2", true), history_summary, prompt]
        }));
        let mut live = reducer.initial(&json!({
            "thread": { "id": "t" }, "state": {},
            "items": [call("read-1", false), call("read-2", false), summary]
        }));
        for item in [divider, call("outside-window", true), call("read-1", true), call("read-2", true), archived_summary, prompt] {
            live = reducer.apply(&live, &note("item/completed", json!({ "item": item })));
        }
        assert_eq!(live["transcript"], initial["transcript"]);
        let rows = live["transcript"].as_array().unwrap();
        assert_eq!(rows.iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(), ["read-1", "summary", "divider:c1", "prompt"]);
        assert_eq!(rows[0]["archived"], true);
        assert!(rows[2].get("archived").is_none());
        live = reducer.apply(&live, &note("item/completed", json!({ "item": call("read-2", false) })));
        assert_ne!(live["transcript"][0]["archived"], true, "a card with a retained member stays live");
    }

    /// A room log's row and the view that landed with it are folded as one step: the state after the row's notification already
    /// holds the view, so nobody is told of the row without it.
    #[test]
    fn a_row_carries_the_room_view_it_landed_with() {
        let reducer = SessionReducer;
        let mut state = reducer.initial(&snapshot(json!({ "roomView": { "busy": true, "typing": { "id": "t1" } } }), false));
        let deciding = json!({ "busy": true, "deciding": true, "typing": { "id": "room-deciding" } });
        let words = json!({ "type": "agentMessage", "id": "m1", "text": "hi", "meta": {} });
        state = reducer.apply(&state, &note("item/completed", json!({ "threadId": "t", "item": words, "roomView": deciding.clone() })));
        assert_eq!((state["items"][0]["id"].clone(), fields(&state)["roomView"].clone()), (json!("m1"), deciding.clone()));
        // A row without a view leaves the view as it stands.
        let more = json!({ "type": "agentMessage", "id": "m2", "text": "again", "meta": {} });
        state = reducer.apply(&state, &note("item/completed", json!({ "threadId": "t", "item": more })));
        assert_eq!(fields(&state)["roomView"], deciding);
        // `roomView: null` is the clear, riding with its row; an absent one (above) changed nothing.
        let last = json!({ "type": "agentMessage", "id": "m3", "text": "bye", "meta": {} });
        state = reducer.apply(&state, &note("item/completed", json!({ "threadId": "t", "item": last, "roomView": null })));
        assert!(fields(&state).get("roomView").is_none_or(Value::is_null));
        assert_eq!(state["items"][2]["id"], "m3");
    }

    #[test]
    fn live_text_takes_the_rows_identity_and_completes_into_the_row() {
        let reducer = SessionReducer;
        let mut state = reducer.initial(&snapshot(json!({}), false));
        let started = json!({ "threadId": "t", "item": { "type": "agentMessage", "id": "m", "text": "He", "meta": { "model": "x" } } });
        state = reducer.apply(&state, &note("item/started", started));
        assert_eq!(state["live"]["identity"], json!({ "id": "m", "kind": "assistant", "model": "x", "streaming": true, "follows": null }));
        state = reducer.apply(&state, &note("item/agentMessage/delta", json!({ "itemId": "m", "delta": "llo\nwor" })));
        assert_eq!(state["live"]["text"], "Hello\nwor");
        assert_eq!(state["partialShown"], true);
        let done = json!({ "threadId": "t", "item": { "type": "agentMessage", "id": "m", "text": "Hello\nworld", "meta": {} } });
        state = reducer.apply(&state, &note("item/completed", done));
        assert!(state["live"].is_null());
        assert_eq!((state["items"][0]["text"].clone(), state["structureRevision"].clone()), (json!("Hello\nworld"), json!(1)));
    }

    /// The core tells a call's start at once and a text's end once what is written before it has landed: the text stands
    /// above the call that began after it, where its record stands, and a text begun after the call below it.
    #[test]
    fn a_text_told_ended_after_its_call_stands_above_it() {
        let reducer = SessionReducer;
        let ids = |state: &Json| state["items"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let prompt = json!({ "type": "userMessage", "id": "prompt", "content": [{ "type": "text", "text": "go" }], "meta": {} });
        let call = |done: bool| json!({ "type": "toolCall", "id": "call:c1", "name": "shell", "input": {}, "run": { "live": true, "callId": "c1" }, "meta": { "status": if done { "completed" } else { "inProgress" } } });
        let said = |id: &str, status: &str| json!({ "type": "agentMessage", "id": id, "text": "Looking.\n", "meta": { "status": status } });
        let mut state = reducer.initial(&json!({ "thread": { "id": "t" }, "items": [prompt.clone()], "state": {}, "hasOlder": false }));
        state = reducer.apply(&state, &note("item/started", json!({ "threadId": "t", "item": said("say", "inProgress") })));
        assert_eq!(state["live"]["identity"]["follows"], "prompt");
        state = reducer.apply(&state, &note("item/started", json!({ "threadId": "t", "item": call(false) })));
        state = reducer.apply(&state, &note("item/completed", json!({ "threadId": "t", "item": said("say", "completed") })));
        assert_eq!(ids(&state), ["prompt", "say", "call:c1"]);
        state = reducer.apply(&state, &note("item/completed", json!({ "threadId": "t", "item": call(true) })));
        state = reducer.apply(&state, &note("item/agentMessage/delta", json!({ "itemId": "more", "delta": "One.\n" })));
        assert_eq!(state["live"]["identity"]["follows"], "call:c1");
        state = reducer.apply(&state, &note("item/completed", json!({ "threadId": "t", "item": said("more", "completed") })));
        assert_eq!(ids(&state), ["prompt", "say", "call:c1", "more"]);
        // A snapshot taken while the text streams holds it before the call that began after it.
        let items = json!([prompt, said("say", "inProgress"), call(false)]);
        let mut fresh = reducer.initial(&json!({ "thread": { "id": "t" }, "items": items, "state": {}, "hasOlder": false }));
        assert_eq!(ids(&fresh), ["prompt", "call:c1"]);
        fresh = reducer.apply(&fresh, &note("item/completed", json!({ "threadId": "t", "item": said("say", "completed") })));
        assert_eq!(ids(&fresh), ["prompt", "say", "call:c1"]);
    }

    #[test]
    fn a_live_line_is_split_at_its_last_newline_in_utf16_units() {
        let live = json!({ "id": "m", "identity": { "id": "m" }, "text": "😀\nab" });
        let out = live_fields(&live);
        assert_eq!(out["streamingTail"], json!({ "id": "m", "text": "😀\n" }));
        assert_eq!(out["streamingPartial"], json!({ "id": "m", "from": 3, "text": "ab" }));
        let first = live_fields(&json!({ "id": "m", "identity": { "id": "m" }, "text": "abc" }));
        assert_eq!(first["streamingPartial"], json!({ "id": "m", "from": 0, "text": "abc", "tail": { "id": "m" } }));
        assert!(live_fields(&json!({ "id": "m", "identity": {}, "text": " \n" })).get("streamingPartial").is_none());
    }

    #[test]
    fn a_queued_entry_is_the_projection_of_the_cores_queue_row() {
        let reducer = SessionReducer;
        let state = reducer.initial(&snapshot(
            json!({ "queued": [
                { "id": "q1", "clientSubmissionId": "sub", "enqueuedAt": 5, "text": "go", "images": [], "source": "bot" },
                { "id": "already", "text": "kept" }
            ] }),
            false,
        ));
        let queued = fields(&state)["queued"].as_array().unwrap().clone();
        assert_eq!(
            queued[0],
            json!({ "id": "sub", "submittedAt": 5, "text": "go", "displayText": "go", "mode": "prompt", "priority": "next", "source": "bot" })
        );
        assert_eq!(queued[1], json!({ "id": "already", "text": "kept" }));
    }

    #[test]
    fn frames_count_and_the_framed_revision_follows_the_cores_announcements() {
        let reducer = SessionReducer;
        let mut state = reducer.initial(&snapshot(json!({}), false));
        state = reducer.apply(&state, &note("thread/frame", json!({ "structureChanged": true })));
        state = reducer.apply(&state, &note("thread/frame", json!({})));
        assert_eq!((state["frames"].clone(), state["framedRevision"].clone()), (json!(2), json!(1)));
    }

    #[test]
    fn a_tool_rows_flags_follow_its_position_through_a_replace_and_a_cut() {
        let reducer = SessionReducer;
        let call = |status: &str| json!({ "threadId": "t", "item": { "type": "toolCall", "id": "c", "name": "read", "input": { "path": "p" }, "output": "x", "run": { "live": true, "callId": "k" }, "meta": { "status": status, "at": 1 } } });
        let mut state = reducer.initial(&snapshot(json!({}), false));
        state = reducer.apply(&state, &note("item/started", call("inProgress")));
        assert_eq!(state["liveRows"], json!([0]));
        state = reducer.apply(&state, &note("item/completed", call("completed")));
        assert_eq!((state["items"].as_array().unwrap().len(), state["liveRows"].clone()), (1, json!([0])));
        assert_eq!(state["transcript"][0]["name"], "__aggregate__");
        state = reducer.apply(&state, &note("thread/historyReset", json!({})));
        assert_eq!((state["liveRows"].clone(), state["transcript"].clone()), (json!([]), json!([])));
    }

    #[test]
    fn pending_undo_flows_through_snapshot_and_updates() {
        let reducer = SessionReducer;
        let pending = json!({
            "opId": "op-undo-1",
            "position": "42",
            "mode": "conversationAndFiles",
            "phase": "installing",
            "startedAt": 100
        });
        let mut state = reducer.initial(&snapshot(json!({ "pendingUndo": pending }), false));
        assert_eq!(fields(&state)["pendingUndo"], pending);
        let needs_attention = json!({
            "opId": "op-undo-1",
            "position": "42",
            "mode": "conversationAndFiles",
            "phase": "needsAttention",
            "receipt": { "outcome": { "kind": "needsAttention", "paths": ["a.rs"], "jobIds": [] }, "removedTurns": 1, "removedMessages": 2 }
        });
        state = reducer.apply(&state, &note("thread/pendingUndo/updated", json!({ "threadId": "t", "value": needs_attention })));
        assert_eq!(fields(&state)["pendingUndo"], needs_attention);
        state = reducer.apply(&state, &note("thread/pendingUndo/updated", json!({ "threadId": "t", "value": null })));
        assert!(fields(&state).get("pendingUndo").is_none());
    }

    /// The start is found where the fold keeps it: no row is read for it again, so its row may even be gone.
    #[test]
    fn a_new_task_card_finds_its_start_without_reading_the_rows() {
        let call = |id: &str, name: &str, input: Value, output: &str| json!({ "type": "toolCall", "id": id, "name": name, "input": input, "output": output, "meta": { "status": "completed" } });
        let completed = |item: Value| note("item/completed", json!({ "threadId": "t", "item": item }));
        let start = |id: &str, command: &str, task: &str| {
            call(id, "shell", json!({ "command": command }), &format!("background task\ntask_id: {task}\nstatus: running\nstarted in the background"))
        };
        let reducer = SessionReducer;
        let mut state = reducer.initial(&json!({ "thread": { "id": "t" }, "items": [start("s1", "npm test", "task-call_11")], "state": {} }));
        reducer.apply_in_place(&mut state, &completed(start("s2", "npm run dev", "task-same")));
        for key in ["items", "transcript"] {
            state[key] = json!([]);
        }
        for (id, task, command) in [("t1", "bf8cjx5", "npm test"), ("t2", "bpzv7sn", "npm run dev")] {
            reducer.apply_in_place(&mut state, &completed(call(id, "task", json!({ "action": "cancel", "task_id": task }), "ok")));
            reducer.apply_in_place(&mut state, &completed(json!({ "type": "agentMessage", "id": format!("{id}-said"), "text": "Now." })));
            let cards = state["transcript"].as_array().unwrap();
            assert_eq!(cards[cards.len() - 2]["startedTask"], json!({ "kind": "command", "label": command }));
        }
    }

    #[test]
    fn apply_in_place_and_has_streaming_partial_match_pure_semantics() {
        for sample in ["", "   ", "\t\u{00A0}", "\n", " \n", "a", "\n ", "😀\n", "😀\nab", "line1\nline2\n"] {
            let expected = live_fields(&json!({ "id": "m", "identity": { "id": "m" }, "text": sample })).contains_key("streamingPartial");
            assert_eq!(has_streaming_partial(sample), expected, "sample: {sample:?}");
        }

        let reducer = SessionReducer;
        let base = reducer.initial(&snapshot(json!({ "title": "Init", "goal": { "text": "g" } }), true));
        let mut pure = base.clone();
        let mut in_place = base;

        let notifications = [
            note("item/started", json!({ "threadId": "t", "item": { "type": "agentMessage", "id": "m1", "text": "   ", "meta": { "model": "gpt" } } })),
            note("item/agentMessage/delta", json!({ "itemId": "m1", "delta": "😀\n" })),
            note("item/agentMessage/delta", json!({ "itemId": "m1", "delta": "part" })),
            note("thread/frame", json!({ "structureChanged": false })),
            note("thread/frame", json!({ "structureChanged": true })),
            note("thread/runtime/updated", json!({ "value": { "busy": true } })),
            note("thread/name/updated", json!({ "title": "Renamed" })),
            note("thread/goal/cleared", json!({})),
            note("thread/promptHistory/updated", json!({ "value": { "kind": "added", "prompt": "hi" } })),
            note("thread/queue/changed", json!({ "queued": [{ "id": "q1", "text": "next" }] })),
            note("item/completed", json!({ "threadId": "t", "item": { "type": "agentMessage", "id": "m1", "text": "   😀\npart!", "meta": {} } })),
            note(
                "item/completed",
                json!({ "threadId": "t", "item": { "type": "userMessage", "id": "old-archived", "content": [{ "type": "text", "text": "skip" }], "meta": { "ext": { "archived": true } } } }),
            ),
            note(
                "item/started",
                json!({ "threadId": "t", "item": { "type": "toolCall", "id": "c1", "name": "read", "input": {}, "run": { "live": true, "callId": "k1" }, "meta": { "status": "inProgress", "at": 1 } } }),
            ),
            note("item/agentMessage/delta", json!({ "itemId": "m2", "delta": "fresh" })),
            note("thread/historyReset", json!({ "fromItemId": "missing", "hasOlder": true })),
            note("thread/historyReset", json!({ "fromItemId": "m1", "hasOlder": false })),
            note("thread/historyReset", json!({})),
        ];

        for (step, event) in notifications.iter().enumerate() {
            pure = reducer.apply(&pure, event);
            reducer.apply_in_place(&mut in_place, event);
            assert_eq!(in_place, pure, "divergence on step {step} ({})", event.method);
            match step {
                0 => assert_eq!(in_place["partialShown"], false, "whitespace-only start has no partial"),
                1 => assert_eq!(in_place["partialShown"], false, "trailing newline has no partial"),
                2 => {
                    assert_eq!(in_place["partialShown"], true, "text after newline sets partialShown");
                    let lf = live_fields(&in_place["live"]);
                    assert_eq!(lf["streamingPartial"], json!({ "id": "m1", "from": 6, "text": "part" }));
                }
                4 => assert_eq!((in_place["frames"].clone(), in_place["framedRevision"].clone()), (json!(2), json!(1))),
                11 => assert_eq!(in_place["items"].as_array().unwrap().len(), 1, "archived out-of-window row is ignored"),
                15 => assert_eq!(in_place["items"].as_array().unwrap().len(), 1, "historyReset fromItemId keeps m1"),
                16 => assert!(in_place["items"].as_array().unwrap().is_empty(), "bare historyReset clears items"),
                _ => {}
            }
        }
    }
}
