//! The messages a compaction keeps, and a recovery reminder naming the archive of everything that was dropped. Where nothing is
//! written for the rest, the conversation's text and the newest tool steps within a small budget. Beside a written history,
//! the newest turns' text word for word and the recent tool results as quotes, each where it stood in time, with the
//! request in progress and unanswered notifications.

mod quote;

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::LazyLock;

use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::Role;
use mixdog_js::JsRegex;
use serde_json::Value as JsonValue;

use super::conversation::asks_user;
use super::dropped::Redactor;
use super::estimate::MessageMeter;
use super::messages::is_compact_conversation_row;
use super::messages::is_protected_context_ack;
use super::messages::latest_actual_user_instruction_index;
use super::messages::pending_task_notification_indexes;
use super::messages::request_start;
use super::observation::stale_observations;
use super::observation::supersede_observation;
use super::sizes::{WITHOUT_SUMMARY_MAX_TOKENS, in_window};
use crate::message::AgentMessage;
use crate::message::CompactStub;
use crate::message::Source;
use crate::offload::Artifact;
use crate::offload::ArtifactStore;
use crate::project::is_actual_user_instruction;
use crate::project::is_injected_skill_body;
use quote::Quoter;

const ARCHIVE_THRESHOLD_TOKENS: u64 = 512;
/// Below this a reference line saves little and every blob is one more file.
const ARCHIVE_BLOB_MIN_BYTES: usize = 16_384;
const ARCHIVE_FAILED: &str = "compact: execution history could not be archived; original context preserved";

static RECOVERY_PATH: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"(?:available at|missing details from) (.+?) \((?:sha256:|JSONL, line N\+1)", ""));

/// A transcript message as the stored row Node wrote: model-visible fields in
/// stored key order, display ids and UI diffs left out.
pub trait MessageRows: Send + Sync {
    fn row(&self, message: &AgentMessage) -> JsonValue;

    /// [`Self::row`] without what only a card shows: what an archive, a budget or a hash of the history may hold.
    fn model_row(&self, message: &AgentMessage) -> JsonValue {
        let mut row = self.row(message);
        mixdog_protocol::message_class::without_display_facts(&mut row);
        row
    }
}

pub struct TailContext<'a> {
    pub meter: &'a MessageMeter<'a>,
    pub rows: &'a dyn MessageRows,
    pub archive: &'a dyn ArtifactStore,
    /// The session's sensitive-value redaction: the dump is a file like the session log.
    pub redactor: &'a dyn Redactor,
    /// Compute archive references without writing (a preview keeps the transcript).
    pub preview: bool,
}

impl TailContext<'_> {
    async fn store(&self, content: &str) -> Option<Artifact> {
        if self.preview { self.archive.preview(content).await } else { self.archive.persist(content).await }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TailOptions<'a> {
    pub context_window: u64,
    pub preserve_conversation: bool,
    /// The provider's tokens to one estimated token; 0 reads as 1.
    pub token_calibration: f64,
    /// Beside a written history: the message from which on every text is kept word for word ([`verbatim_from`]).
    pub verbatim_from: usize,
    /// The recent tool results kept beside it.
    pub results: usize,
    /// The first message the work note has not seen the results of: those from there on are all kept.
    pub unseen_from: Option<usize>,
    /// What is kept whatever its place is quoted as well, but for the request in progress.
    pub tight: bool,
    /// The dump the previous summary names, which no message of the transcript does.
    pub previous_dump: Option<&'a str>,
}

#[derive(Debug)]
pub struct TailOutput {
    pub messages: Vec<AgentMessage>,
    pub tool_tokens: u64,
    pub tool_budget: u64,
    pub omitted_groups: usize,
}

fn execution_tokens(ctx: &TailContext<'_>, messages: &[AgentMessage]) -> u64 {
    if messages.is_empty() {
        return 0;
    }
    let rows: Vec<JsonValue> = messages.iter().map(|m| budget_row(ctx, m)).collect();
    ctx.meter.messages(messages).max(ctx.meter.text_tokens_of(&mixdog_js::json_stringify(&JsonValue::Array(rows))))
}

/// The stored fields a model reads.
const MODEL_FIELDS: [&str; 9] =
    ["role", "content", "toolCalls", "toolCallId", "nativeToolSearch", "providerReplay", "thinkingBlocks", "assistantBlocks", "reasoningItems"];

/// The stored row without what never reaches the model: UI diffs, timings and ids must not displace execution evidence.
fn budget_row(ctx: &TailContext<'_>, m: &AgentMessage) -> JsonValue {
    let mut row = ctx.rows.model_row(m);
    if let Some(fields) = row.as_object_mut() {
        fields.retain(|name, _| MODEL_FIELDS.contains(&name.as_str()));
    }
    row
}

#[derive(Clone, Copy)]
struct GroupSpan {
    start: usize,
    end: usize,
}

impl GroupSpan {
    fn len(self) -> usize {
        self.end - self.start
    }

    fn slice(self, messages: &[AgentMessage]) -> &[AgentMessage] {
        &messages[self.start..self.end]
    }
}

#[derive(Clone)]
enum KeptGroup {
    /// Unmodified range in the prepared `messages`, moved into the output without intermediate clones.
    Original(GroupSpan),
    /// Rewritten replacement for `start..end` (superseded observations, shrunk latest group, stand-in, or empty).
    Rewritten { end: usize, messages: Vec<AgentMessage> },
}

impl KeptGroup {
    fn slice<'a>(&'a self, messages: &'a [AgentMessage]) -> &'a [AgentMessage] {
        match self {
            Self::Original(span) => span.slice(messages),
            Self::Rewritten { messages, .. } => messages,
        }
    }
}

/// Each assistant tool-call turn with the tool results that directly follow it.
fn execution_groups(messages: &[AgentMessage]) -> Vec<GroupSpan> {
    let mut groups = Vec::new();
    let mut i = 0;
    while i < messages.len() {
        let m = &messages[i];
        if m.role() != Role::Assistant || m.tool_calls().is_empty() {
            i += 1;
            continue;
        }
        let start = i;
        while messages.get(i + 1).is_some_and(|n| n.role() == Role::Tool) {
            i += 1;
        }
        groups.push(GroupSpan { start, end: i + 1 });
        i += 1;
    }
    groups
}

/// The newest message the model wrote: a notification after it has been read by nothing yet.
fn last_written(messages: &[AgentMessage]) -> Option<usize> {
    messages.iter().rposition(|m| m.role() == Role::Assistant && !is_protected_context_ack(m))
}

fn is_unread_notification(m: &AgentMessage, index: usize, written: Option<usize>) -> bool {
    m.source == Some(Source::TaskNotification) && m.role() == Role::User && written.is_none_or(|written| index > written)
}

/// The request in progress and the message that began it: they stay whatever their place.
pub(super) fn standing(messages: &[AgentMessage]) -> Vec<usize> {
    let latest = latest_actual_user_instruction_index(messages);
    let mut standing: Vec<usize> = latest.and_then(|at| request_start(messages, at)).into_iter().chain(latest).collect();
    standing.dedup();
    standing
}

/// Where the newest `most` turns start whose text fits `room`; of a newest turn that does not fit, where its newest
/// part starts. The request in progress and what nothing has read yet stand outside the room.
pub(super) fn verbatim_from(ctx: &TailContext<'_>, messages: &[AgentMessage], room: u64, most: usize) -> usize {
    let standing = standing(messages);
    let written = last_written(messages);
    let quoter = Quoter::new("00000000");
    let opens = |at: usize| is_actual_user_instruction(&messages[at]) && messages[at].source != Some(Source::Steering);
    let asked: HashSet<&str> = messages.iter().flat_map(|m| m.tool_calls()).filter(|call| asks_user(call)).map(|call| call.id.as_str()).collect();
    let (mut turns, mut used, mut from) = (0, 0, messages.len());
    for (at, m) in messages.iter().enumerate().rev() {
        let outside = standing.contains(&at) || is_unread_notification(m, at, written);
        let text = match m.role() {
            _ if outside => None,
            Role::Assistant if is_protected_context_ack(m) => None,
            Role::Assistant => spoken(m),
            Role::User if is_actual_user_instruction(m) => Some(m.clone()),
            Role::User if is_compact_conversation_row(m) => Some(quoter.notice(m, at)),
            Role::Tool if m.tool_call_id().is_some_and(|id| asked.contains(id)) => Some(m.clone()),
            _ => None,
        };
        used += text.map_or(0, |text| ctx.meter.message(&text));
        if used > room {
            return if turns == 0 { at + 1 } else { from };
        }
        if opens(at) {
            turns += 1;
            from = at;
            if turns == most {
                return from;
            }
        }
    }
    0
}

/// What an assistant message says, without the calls it made; `None` where it says nothing.
fn spoken(m: &AgentMessage) -> Option<AgentMessage> {
    if m.tool_calls().is_empty() {
        return Some(m.clone());
    }
    let text = m.text();
    (!text.is_empty()).then(|| {
        let mut copy = AgentMessage::assistant(text, Vec::new());
        copy.source = Some(Source::CompactExecutionText);
        copy.message_id = m.message_id.clone();
        copy
    })
}

/// A step's message without what it says beside its calls.
fn without_text(m: AgentMessage) -> AgentMessage {
    if m.role() != Role::Assistant || m.text().is_empty() {
        return m;
    }
    let mut out = without_replay(&m);
    out.message.content = Content::Text(String::new().into());
    // The provider's own record of the step would bring it back.
    out.message.clear_recorded_form();
    out
}

/// How many tool results `messages` hold.
pub(super) fn results_in(messages: &[AgentMessage]) -> usize {
    messages.iter().filter(|m| m.role() == Role::Tool).count()
}

/// The assistant message without its provider replay (opaque reasoning and a
/// duplicate of its calls) or its stored row's legacy encrypted `reasoningItems`;
/// every provider lowers content/calls without them.
fn without_replay(m: &AgentMessage) -> AgentMessage {
    let stored = m.stored.as_ref().map(|row| {
        if !row.contains_key("providerReplay") && !row.contains_key("reasoningItems") {
            return row.clone();
        }
        let mut row = row.to_map();
        row.shift_remove("providerReplay");
        row.shift_remove("reasoningItems");
        std::sync::Arc::new(row.into())
    });
    let source = &m.message;
    let mut message = Message::new(source.role, source.content.clone());
    message.cache_tier = source.cache_tier;
    message.tool_calls = source.tool_calls.clone();
    message.tool_call_id = source.tool_call_id.clone();
    message.is_error = source.is_error;
    message.phase = source.phase;
    message.thinking_blocks = source.thinking_blocks.clone();
    message.assistant_blocks = source.assistant_blocks.clone();
    message.native_tool_search = source.native_tool_search.clone();
    message.source = source.source;
    AgentMessage { message, stored, ..m.clone() }
}

/// Only the newest assistant message can still need its replay: an
/// in-progress tool loop continues from it. The earlier steps of that loop keep
/// their signed thinking too: the loop's request must start with it. Beside a new summary no request starts as it did, and
/// what was signed for the old one is unbound.
fn without_stale_replay(messages: &[AgentMessage], prefix_kept: bool) -> Vec<AgentMessage> {
    let newest = messages.iter().rposition(|m| m.role() == Role::Assistant);
    let mut round_start = newest.unwrap_or(0);
    while round_start > 0 && matches!(messages[round_start - 1].role(), Role::Assistant | Role::Tool) {
        round_start -= 1;
    }
    messages
        .iter()
        .enumerate()
        .map(|(index, m)| {
            let open_round_thinking = prefix_kept && index >= round_start && crate::recovery::has_signed_thinking(m);
            if m.role() == Role::Assistant && newest.is_some_and(|n| index < n) && !open_round_thinking { without_replay(m) } else { m.clone() }
        })
        .collect()
}
/// One message per line (JSONL): line N + 1 holds message index N. A line that
/// reaches `ARCHIVE_BLOB_MIN_BYTES` is stored once per session as its own
/// content-addressed file and the dump repeats only a reference to it. The session's sensitive
/// values are redacted in both (Node `redactSensitiveMessages`). References to the earlier dumps close it.
async fn serialize_archive(ctx: &TailContext<'_>, transcript: &[AgentMessage], previous_dump: Option<&str>) -> Result<String, String> {
    let rows = ctx.redactor.redact(transcript.iter().map(|m| ctx.rows.model_row(m)).collect());
    // Conservative capacity so oversized rows externalized to blobs do not pre-allocate their full size.
    let mut out = String::with_capacity(transcript.len().saturating_mul(256).min(64 * 1024));
    for (message, mut row) in transcript.iter().zip(rows) {
        without_message_ids(&mut row);
        let mut line = mixdog_js::json_stringify(&row);
        line.push('\n');
        if line.len() < ARCHIVE_BLOB_MIN_BYTES {
            out.push_str(&line);
            continue;
        }
        let blob = ctx.store(&line).await.ok_or(ARCHIVE_FAILED)?;
        let mut reference = serde_json::Map::new();
        reference.insert("path".to_owned(), JsonValue::String(blob.path));
        if let Some(id) = message.tool_call_id() {
            reference.insert("toolCallId".to_owned(), JsonValue::String(id.to_owned()));
        }
        push_reference(&mut out, reference);
    }
    // After the last message, whose numbers they leave alone: the way to what earlier compactions dropped.
    for path in earlier_dumps(transcript, previous_dump) {
        push_reference(&mut out, serde_json::Map::from_iter([("path".to_owned(), JsonValue::String(path))]));
    }
    Ok(out)
}

fn push_reference(out: &mut String, reference: serde_json::Map<String, JsonValue>) {
    let wrapper = serde_json::Map::from_iter([("archivedMessage".to_owned(), JsonValue::Object(reference))]);
    out.push_str(&mixdog_js::json_stringify(&JsonValue::Object(wrapper)));
    out.push('\n');
}

/// `withoutMessageIdsReplacer` (`message-ids.mjs`): every `meta` whose `transcript.messageId` is a string loses the id and
/// its `reactions` (display bookkeeping), an emptied `transcript` and an emptied `meta` going with them.
fn without_message_ids(value: &mut JsonValue) {
    match value {
        JsonValue::Array(items) => items.iter_mut().for_each(without_message_ids),
        JsonValue::Object(object) => {
            let strip = object.get("meta").and_then(|meta| meta.pointer("/transcript/messageId")).is_some_and(JsonValue::is_string);
            if strip && let Some(JsonValue::Object(meta)) = object.get_mut("meta") {
                if let Some(JsonValue::Object(transcript)) = meta.get_mut("transcript") {
                    transcript.shift_remove("messageId");
                    transcript.shift_remove("reactions");
                    if transcript.is_empty() {
                        meta.shift_remove("transcript");
                    }
                }
                if meta.is_empty() {
                    object.shift_remove("meta");
                }
            }
            object.values_mut().for_each(without_message_ids);
        }
        _ => {}
    }
}

/// The dumps a recovery reminder names, oldest first: its own, and those before it that one up to 1.5.10 lists.
fn noted_dumps(m: &AgentMessage) -> Vec<String> {
    let text = m.text();
    let listed = text.lines().find_map(|line| line.strip_prefix("Earlier dumps (older first): "));
    let own = RECOVERY_PATH.captures(&text).and_then(|c| c.get(1)).map(str::to_owned);
    listed.into_iter().flat_map(|paths| paths.split(" | ")).map(str::to_owned).chain(own).collect()
}

/// The dumps written before the one of `transcript`, oldest first: those its reminders name, and `previous_dump`.
fn earlier_dumps(transcript: &[AgentMessage], previous_dump: Option<&str>) -> Vec<String> {
    let reminders = transcript.iter().filter(|m| m.source == Some(Source::CompactExecutionRecovery));
    let mut seen = HashSet::new();
    // A display path has other separators.
    reminders.flat_map(noted_dumps).chain(previous_dump.map(str::to_owned)).filter(|path| seen.insert(path.replace('\\', "/"))).collect()
}

/// The reminder naming the new dump, and `latest`'s lines in it when the reminder stands in for that group too.
fn recovery_reminder(archive: &Artifact, latest: Option<GroupSpan>) -> AgentMessage {
    let latest_line = latest
        .map_or(String::new(), |g| format!(" The latest execution group (message indices {}-{}) is on lines {}-{}.", g.start, g.end - 1, g.start + 1, g.end));
    let text = format!(
        "<system-reminder>\nDo not repeat archived calls. Read only missing details from {} (JSONL, line N+1 = message N); follow `archivedMessage` paths.{latest_line}\n</system-reminder>",
        archive.path
    );
    let mut message = AgentMessage::sourced(Source::CompactExecutionRecovery, text.clone());
    // Node writes this row as `{ role, meta, content }`; the key order is part of what the budget measures.
    let row = serde_json::json!({ "role": "user", "meta": { "source": "compact-execution-recovery", "synthetic": true }, "content": text });
    message.stored = row.as_object().cloned().map(|row| std::sync::Arc::new(row.into()));
    message
}

fn archive_reference(archive: &Artifact, group: GroupSpan, offset: usize, what: &str, id: &str) -> String {
    format!(
        "[{what} archived without interpretation: {}; message index {} (line {}); toolCallId={id}.",
        archive.path,
        group.start + offset,
        group.start + offset + 1
    )
}

fn archive_tool_result(group: GroupSpan, archive: &Artifact, offset: usize, message: &AgentMessage) -> AgentMessage {
    let id = message.tool_call_id().unwrap_or_default();
    let mut shrunk = message.clone();
    shrunk.message.content = Content::Text(
        format!("{} Outcome must be read from the original result if needed.]", archive_reference(archive, group, offset, "Tool result body", id)).into(),
    );
    shrunk.compact_stub = Some(CompactStub::ArchivedToolResult);
    shrunk
}

// Each probe can serialize a whole replay, not just the result being archived.
fn fitting_prefix(len: usize, fits: impl Fn(usize) -> bool) -> usize {
    let (mut lo, mut hi) = (1, len);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if fits(mid) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    hi
}

/// Shrinks the latest execution group to fit, shedding least evidence first:
/// 1. Archive only as many oversized tool results (largest first) as needed so
///    the remaining results in the group stay verbatim.
/// 2. Strip opaque assistant replay.
/// 3. Archive oversized tool call arguments.
fn shrink_latest_group_to_fit(
    ctx: &TailContext<'_>,
    group: GroupSpan,
    mut candidate: Vec<AgentMessage>,
    archive: &Artifact,
    fits: impl Fn(&[AgentMessage]) -> bool,
) -> Option<Vec<AgentMessage>> {
    let mut oversized_tools: Vec<(usize, u64)> = candidate
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role() == Role::Tool)
        .map(|(offset, m)| (offset, execution_tokens(ctx, std::slice::from_ref(m))))
        .filter(|(_, tokens)| *tokens >= ARCHIVE_THRESHOLD_TOKENS)
        .collect();
    // Largest results are archived first; equal sizes drop earlier calls before newer ones.
    oversized_tools.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    if !oversized_tools.is_empty() {
        let archive_prefix = |rows: &mut [AgentMessage], count: usize| {
            for &(offset, _) in &oversized_tools[..count] {
                rows[offset] = archive_tool_result(group, archive, offset, &rows[offset]);
            }
        };
        let count = fitting_prefix(oversized_tools.len(), |count| {
            let mut trial = candidate.clone();
            archive_prefix(&mut trial, count);
            fits(&trial)
        });
        archive_prefix(&mut candidate, count);
        if fits(&candidate) {
            return Some(candidate);
        }
    }
    for message in &mut candidate {
        if message.role() != Role::Tool {
            *message = without_replay(message);
        }
    }
    if fits(&candidate) {
        return Some(candidate);
    }
    for (offset, message) in candidate.iter_mut().enumerate() {
        if message.role() == Role::Tool {
            continue;
        }
        let mut archived_call_ids = Vec::new();
        for call in &mut message.message.tool_calls {
            if ctx.meter.text_tokens_of(&mixdog_js::json_stringify(&call.arguments)) >= ARCHIVE_THRESHOLD_TOKENS {
                let note = format!("{}]", archive_reference(archive, group, offset, "Tool call arguments", &call.id));
                call.arguments = serde_json::json!({ "archived": note });
                archived_call_ids.push(call.id.clone());
            }
        }
        if !archived_call_ids.is_empty() {
            message.compact_stub = Some(CompactStub::ArchivedToolArgs(archived_call_ids));
        }
    }
    fits(&candidate).then_some(candidate)
}

/// [`shrink_latest_group_to_fit`], else one reference to the group's archived lines, or, where two notices do not fit, no
/// row of it and a recovery reminder that names the lines itself: a retry is then not the same failure again.
fn shed_latest_group(
    ctx: &TailContext<'_>,
    group: GroupSpan,
    candidate: Vec<AgentMessage>,
    archive: &Artifact,
    recovery: &mut Vec<AgentMessage>,
    fits: impl Fn(&[AgentMessage], &[AgentMessage]) -> bool,
    named_fits: impl Fn(&[AgentMessage]) -> bool,
) -> Option<Vec<AgentMessage>> {
    if let Some(shrunk) = shrink_latest_group_to_fit(ctx, group, candidate, archive, |rows| fits(rows, recovery)) {
        return Some(shrunk);
    }
    let standin = vec![group_stand_in(group, archive)];
    if fits(&standin, recovery) {
        return Some(standin);
    }
    let named = vec![recovery_reminder(archive, Some(group))];
    named_fits(&named).then(|| {
        *recovery = named;
        Vec::new()
    })
}

/// A user-role reference for a whole group: its calls, arguments, outcomes and the assistant's
/// own text sit on the archive's lines for these messages. A plain note, never a recovery reminder
/// (the next compaction must not carry it as one).
fn group_stand_in(group: GroupSpan, archive: &Artifact) -> AgentMessage {
    let mut message = AgentMessage::sourced(
        Source::CompactContext,
        format!(
            "<system-reminder>\nThe latest execution group ({} messages, message indices {}-{}) was archived without interpretation at {} (sha256:{}), lines {}-{}. Do not repeat those calls: read the originals there if needed.\n</system-reminder>",
            group.len(),
            group.start,
            group.end - 1,
            archive.path,
            archive.sha256,
            group.start + 1,
            group.end
        ),
    );
    message.compact_stub = Some(CompactStub::ArchivedGroup);
    message
}

/// The rows outside a tool-call group that are kept whatever their place in time.
#[derive(Default)]
struct KeptRows {
    always: HashSet<usize>,
    /// What stands in place of a row that is not kept as it is.
    rewritten: HashMap<usize, AgentMessage>,
}

/// Kept groups, the rows kept whatever they are, and from `text_from` on the user's instructions, the notices and what the
/// assistant said, an omitted call's text without the call.
fn assemble_tail(messages: Vec<AgentMessage>, mut kept: BTreeMap<usize, KeptGroup>, text_from: usize, rows: &KeptRows) -> Vec<AgentMessage> {
    let mut tail = Vec::new();
    let mut iter = messages.into_iter().enumerate();
    while let Some((i, m)) = iter.next() {
        if let Some(group) = kept.remove(&i) {
            match group {
                KeptGroup::Original(span) => {
                    tail.push(m);
                    tail.extend(iter.by_ref().take(span.len() - 1).map(|(_, next)| next));
                }
                KeptGroup::Rewritten { end, messages: rewritten } => {
                    tail.extend(rewritten);
                    iter.by_ref().take(end - i - 1).for_each(drop);
                }
            }
            continue;
        }
        let in_text = i >= text_from;
        if m.role() == Role::Assistant && !is_protected_context_ack(&m) {
            tail.extend(in_text.then(|| spoken(&m)).flatten());
        } else if rows.always.contains(&i) || (in_text && (is_actual_user_instruction(&m) || is_compact_conversation_row(&m))) {
            tail.push(rows.rewritten.get(&i).cloned().unwrap_or(m));
        }
    }
    tail
}

/// Writes the dump once per pass and replaces the recovery reminder with one
/// naming it.
async fn ensure_archive(
    ctx: &TailContext<'_>,
    transcript: &[AgentMessage],
    previous_dump: Option<&str>,
    archive: &mut Option<Artifact>,
    recovery: &mut Vec<AgentMessage>,
) -> Result<(), String> {
    if archive.is_none() {
        let text = serialize_archive(ctx, transcript, previous_dump).await?;
        *archive = Some(ctx.store(&text).await.ok_or(ARCHIVE_FAILED)?);
        *recovery = vec![recovery_reminder(archive.as_ref().expect("just stored"), None)];
    }
    Ok(())
}

/// The whole of `transcript` as the dump a recovery reminder names. Artifacts are content-addressed, so the
/// execution archive a pass writes of the same transcript is this file; `None` when it could not be stored.
pub(super) async fn transcript_dump(ctx: &TailContext<'_>, transcript: &[AgentMessage], previous_dump: Option<&str>) -> Option<Artifact> {
    let text = serialize_archive(ctx, transcript, previous_dump).await.ok()?;
    ctx.store(&text).await
}

pub async fn build_execution_tail(ctx: &TailContext<'_>, transcript: &[AgentMessage], options: &TailOptions<'_>) -> Result<TailOutput, String> {
    build_execution_tail_fitting(ctx, transcript, options, None).await
}

type ReplayFit<'a> = (&'a (dyn Fn(&[AgentMessage]) -> usize + Sync), usize);

/// Drops the oldest retained group, giving its tokens back to the budget.
fn drop_oldest_group(ctx: &TailContext<'_>, messages: &[AgentMessage], kept: &mut BTreeMap<usize, KeptGroup>, tokens: &mut u64) {
    let oldest = *kept.keys().next().expect("non-empty");
    let removed = kept.remove(&oldest).expect("present");
    *tokens = tokens.saturating_sub(execution_tokens(ctx, removed.slice(messages)));
}

pub(super) async fn build_execution_tail_fitting(
    ctx: &TailContext<'_>,
    transcript: &[AgentMessage],
    options: &TailOptions<'_>,
    replay_fit: Option<ReplayFit<'_>>,
) -> Result<TailOutput, String> {
    let room = |tokens| in_window(tokens, options.context_window, options.token_calibration);
    let messages = without_stale_replay(transcript, options.preserve_conversation);
    let text_from = if options.preserve_conversation { 0 } else { options.verbatim_from };
    let groups = execution_groups(&messages);
    let stale = stale_observations(&messages);
    let mut books = Books {
        // One reminder at most: the newest, whose dump leads to the ones before it.
        recovery: messages.iter().rfind(|m| m.source == Some(Source::CompactExecutionRecovery)).cloned().into_iter().collect(),
        ..Books::default()
    };
    let source = TailSource { ctx, messages: &messages, transcript, previous_dump: options.previous_dump, groups: &groups, stale: &stale };
    let budget = if options.preserve_conversation {
        let budget = room(WITHOUT_SUMMARY_MAX_TOKENS);
        source.keep_whole_steps(budget, &mut books).await?;
        if replay_fit.is_none() {
            books.rows.always.extend((0..messages.len()).filter(|index| source.loaded_by_newest_step(*index)));
        }
        budget
    } else {
        source.keep_recent(options, &mut books).await?;
        // The results are counted, not weighed; only a replay of limited length sheds more.
        u64::MAX / 4
    };
    if execution_tokens(ctx, &books.recovery) > budget {
        return Err("compact: tool-history budget cannot hold its recovery reference; original context preserved".into());
    }
    if options.preserve_conversation && !groups.is_empty() && books.kept.is_empty() {
        return Err("compact: latest execution group cannot fit the tool-history budget; original context preserved".into());
    }
    if let Some(replay_fit) = replay_fit {
        source.fit_replay(replay_fit, text_from, budget, &mut books).await?;
    }
    let Books { kept, tokens, recovery, rows, .. } = books;
    let omitted_groups = groups.len().saturating_sub(kept.len());
    let tail = assemble_tail(messages, kept, text_from, &rows);
    // Signed thinking the rewrite invalidates is dropped by the caller, against the request it sends.
    let tool_tokens = tokens + execution_tokens(ctx, &recovery);
    let mut out = recovery;
    out.extend(tail);
    Ok(TailOutput { messages: out, tool_tokens, tool_budget: budget, omitted_groups })
}

/// What a pass keeps so far.
#[derive(Default)]
struct Books {
    kept: BTreeMap<usize, KeptGroup>,
    /// What the kept groups take.
    tokens: u64,
    archive: Option<Artifact>,
    recovery: Vec<AgentMessage>,
    rows: KeptRows,
}

struct TailSource<'a> {
    ctx: &'a TailContext<'a>,
    messages: &'a [AgentMessage],
    transcript: &'a [AgentMessage],
    previous_dump: Option<&'a str>,
    groups: &'a [GroupSpan],
    stale: &'a HashMap<usize, super::observation::Found>,
}

impl TailSource<'_> {
    async fn ensure_archive(&self, books: &mut Books) -> Result<(), String> {
        ensure_archive(self.ctx, self.transcript, self.previous_dump, &mut books.archive, &mut books.recovery).await
    }

    /// Whether message `index` holds the instructions of a skill the newest step loaded.
    fn loaded_by_newest_step(&self, index: usize) -> bool {
        self.groups.last().is_some_and(|newest| index >= newest.end) && is_injected_skill_body(&self.messages[index])
    }

    /// Where no summary stands in for older work: whole steps, newest first, while they fit.
    async fn keep_whole_steps(&self, budget: u64, books: &mut Books) -> Result<(), String> {
        for (rank, group) in self.groups.iter().rev().enumerate() {
            if !self.keep_whole(*group, rank == 0, budget, books).await? {
                break;
            }
        }
        // Adding the archive reference may displace an older retained group.
        while !books.kept.is_empty() && books.tokens + execution_tokens(self.ctx, &books.recovery) > budget {
            drop_oldest_group(self.ctx, self.messages, &mut books.kept, &mut books.tokens);
        }
        // A displaced latest group is refit against the final reference.
        if let Some(latest) = self.groups.last()
            && books.kept.is_empty()
        {
            self.keep_whole(*latest, true, budget, books).await?;
        }
        Ok(())
    }

    /// Beside a written history: the newest `results` tool results with their calls, and all of those from `unseen_from` on,
    /// each cut to a quote; the user's answers among the verbatim turns; the request in progress, the notifications no reply
    /// has answered yet, and the skills the newest step loaded.
    async fn keep_recent(&self, options: &TailOptions<'_>, books: &mut Books) -> Result<(), String> {
        let (ctx, messages) = (self.ctx, self.messages);
        // Named in every quote; the reminder names it only once something is cut or left out.
        let dump = transcript_dump(ctx, self.transcript, self.previous_dump).await;
        let quoter = Quoter::new(dump.as_ref().map_or("", |dump| &dump.sha256));
        let mut room = options.results;
        let mut shortened = options.verbatim_from > 0;
        for (rank, group) in self.groups.iter().rev().enumerate() {
            let rows = self.with_superseded(*group, books).await?.unwrap_or_else(|| group.slice(messages).to_vec());
            let unseen = options.unseen_from.is_some_and(|from| group.start >= from);
            let answered: HashSet<&str> =
                group.slice(messages).iter().flat_map(|m| m.tool_calls()).filter(|call| asks_user(call)).map(|call| call.id.as_str()).collect();
            let results: Vec<&str> = rows.iter().filter_map(AgentMessage::tool_call_id).collect();
            let recent = if unseen { results.len() } else { room.min(results.len()) };
            room = room.saturating_sub(results.len());
            let left_out = results.len() - recent;
            let mut ids: HashSet<String> = results[left_out..].iter().map(|id| (*id).to_owned()).collect();
            if group.start >= options.verbatim_from {
                ids.extend(answered.iter().map(|id| (*id).to_owned()));
            }
            let whole = ids.len() == results.len();
            shortened |= !whole;
            if ids.is_empty() {
                continue;
            }
            let picked = with_calls(rows, group.start, &ids);
            let quoted = quoter.step(&picked, rank == 0 && whole);
            // No result is cut whose whole no archive holds.
            let quoted = if dump.is_some() { quoted } else { picked.into_iter().map(|(_, m)| m).collect() };
            // What its messages say is among the recaps.
            let quoted: Vec<_> = if group.start < options.verbatim_from { quoted.into_iter().map(without_text).collect() } else { quoted };
            shortened |= quoted != group.slice(messages);
            books.tokens += execution_tokens(ctx, &quoted);
            books.kept.insert(group.start, KeptGroup::Rewritten { end: group.end, messages: quoted });
        }
        let written = last_written(messages);
        books.rows.always.extend(standing(messages));
        books.rows.always.extend(pending_task_notification_indexes(messages));
        let latest = latest_actual_user_instruction_index(messages);
        for (index, message) in messages.iter().enumerate() {
            if self.loaded_by_newest_step(index) || is_unread_notification(message, index, written) {
                books.rows.always.insert(index);
            }
            let always = books.rows.always.contains(&index);
            if dump.is_some() && Some(index) != latest && if always { options.tight } else { is_compact_conversation_row(message) } {
                let quoted = quoter.notice(message, index);
                if quoted != *message {
                    shortened = true;
                    books.rows.rewritten.insert(index, quoted);
                }
            }
        }
        if shortened {
            self.ensure_archive(books).await?;
        }
        Ok(())
    }

    /// Sheds the oldest groups, then parts of the newest, until a replay measured in bytes takes the tail.
    async fn fit_replay(&self, (measure_replay, limit): ReplayFit<'_>, text_from: usize, budget: u64, books: &mut Books) -> Result<(), String> {
        let (ctx, messages) = (self.ctx, self.messages);
        let Some(&latest_group) = self.groups.last() else { return Ok(()) };
        let Books { kept, tokens, archive, recovery, rows } = books;
        let measured = |kept: &BTreeMap<usize, KeptGroup>, recovery: &[AgentMessage]| {
            let mut out = recovery.to_vec();
            out.extend(assemble_tail(messages.to_vec(), kept.clone(), text_from, rows));
            measure_replay(&out)
        };
        let initial_bytes = measured(kept, recovery);
        if initial_bytes <= limit {
            return Ok(());
        }
        let mut best = (initial_bytes, kept.clone(), recovery.clone(), *tokens);
        ensure_archive(ctx, self.transcript, self.previous_dump, archive, recovery).await?;
        while kept.len() > 1 && *tokens + execution_tokens(ctx, recovery) > budget {
            drop_oldest_group(ctx, messages, kept, tokens);
        }
        let mut bytes = measured(kept, recovery);
        if bytes < best.0 {
            best = (bytes, kept.clone(), recovery.clone(), *tokens);
        }
        if bytes > limit && kept.len() > 1 {
            let keys: Vec<usize> = kept.keys().copied().collect();
            let drop_n = fitting_prefix(keys.len() - 1, |mid| {
                let mut trial = kept.clone();
                for key in &keys[..mid] {
                    trial.remove(key);
                }
                measured(&trial, recovery) <= limit
            });
            for _ in 0..drop_n {
                drop_oldest_group(ctx, messages, kept, tokens);
            }
            bytes = measured(kept, recovery);
            if bytes < best.0 {
                best = (bytes, kept.clone(), recovery.clone(), *tokens);
            }
        }
        if bytes > limit {
            let latest = kept.remove(&latest_group.start).map_or_else(|| latest_group.slice(messages).to_vec(), |entry| entry.slice(messages).to_vec());
            *tokens = 0;
            let dump = archive.as_ref().expect("ensured");
            let fits = |rows: &[AgentMessage], recovery: &[AgentMessage]| {
                if execution_tokens(ctx, rows) + execution_tokens(ctx, recovery) > budget {
                    return false;
                }
                let alone = BTreeMap::from([(latest_group.start, KeptGroup::Rewritten { end: latest_group.end, messages: rows.to_vec() })]);
                measured(&alone, recovery) <= limit
            };
            let named_fits = |named: &[AgentMessage]| execution_tokens(ctx, named) <= budget;
            if let Some(shrunk) = shed_latest_group(ctx, latest_group, latest, dump, recovery, fits, named_fits) {
                *tokens = execution_tokens(ctx, &shrunk);
                kept.insert(latest_group.start, KeptGroup::Rewritten { end: latest_group.end, messages: shrunk });
            }
            bytes = measured(kept, recovery);
        }
        // When nothing fits the replay limit, keep the smallest-byte tail so archiving a tiny exchange into a larger recovery reminder cannot understate failed room.
        if bytes > limit && best.0 < bytes {
            (_, *kept, *recovery, *tokens) = best;
        }
        Ok(())
    }

    /// `group` with each observation a later one of the same page or window replaced reduced to its outcome and a reference
    /// to the archived original; `None` where it holds none.
    async fn with_superseded(&self, group: GroupSpan, books: &mut Books) -> Result<Option<Vec<AgentMessage>>, String> {
        if !(group.start..group.end).any(|index| self.stale.contains_key(&index)) {
            return Ok(None);
        }
        self.ensure_archive(books).await?;
        let dump = books.archive.as_ref().expect("ensured");
        let rows = group.slice(self.messages).iter().enumerate().map(|(offset, message)| match self.stale.get(&(group.start + offset)) {
            Some(found) => {
                let origin = format!("The original is archived at {} (message index {}).", dump.path, group.start + offset);
                supersede_observation(message, found, &origin)
            }
            None => message.clone(),
        });
        Ok(Some(rows.collect()))
    }

    /// Retains `group` whole if it fits `budget`; the newest one sheds evidence in levels where it does not.
    async fn keep_whole(&self, group: GroupSpan, newest: bool, budget: u64, books: &mut Books) -> Result<bool, String> {
        let ctx = self.ctx;
        let observed = self.with_superseded(group, books).await?;
        let fits = |selected: &[AgentMessage], recovery: &[AgentMessage], tokens: u64| {
            tokens + execution_tokens(ctx, selected) + execution_tokens(ctx, recovery) <= budget
        };
        let current = observed.as_deref().unwrap_or_else(|| group.slice(self.messages));
        if fits(current, &books.recovery, books.tokens) {
            books.tokens += execution_tokens(ctx, current);
            let entry = match observed {
                Some(rewritten) => KeptGroup::Rewritten { end: group.end, messages: rewritten },
                None => KeptGroup::Original(group),
            };
            books.kept.insert(group.start, entry);
            return Ok(true);
        }
        self.ensure_archive(books).await?;
        let dump = books.archive.as_ref().expect("ensured");
        if !newest {
            // Older groups that do not fit verbatim stay in the summary and archive rather than
            // entering the tail as hollow stubs that invite re-reading.
            return Ok(false);
        }
        let candidate = observed.unwrap_or_else(|| group.slice(self.messages).to_vec());
        let tokens = books.tokens;
        let fits = |rows: &[AgentMessage], recovery: &[AgentMessage]| fits(rows, recovery, tokens);
        let shed = shed_latest_group(ctx, group, candidate, dump, &mut books.recovery, fits, |named| fits(&[], named));
        let Some(shrunk) = shed else { return Ok(false) };
        books.tokens += execution_tokens(ctx, &shrunk);
        books.kept.insert(group.start, KeptGroup::Rewritten { end: group.end, messages: shrunk });
        Ok(true)
    }
}

/// The rows of a step that starts at `start` with nothing but the calls of `ids` and their results, each with its place.
fn with_calls(rows: Vec<AgentMessage>, start: usize, ids: &HashSet<String>) -> Vec<(usize, AgentMessage)> {
    let placed = rows.into_iter().enumerate().map(|(offset, m)| (start + offset, m));
    placed
        .filter(|(_, m)| m.role() != Role::Tool || m.tool_call_id().is_some_and(|id| ids.contains(id)))
        .map(|(index, m)| {
            if m.tool_calls().iter().all(|call| ids.contains(&call.id)) {
                return (index, m);
            }
            let mut out = without_replay(&m);
            out.message.tool_calls.retain(|call| ids.contains(&call.id));
            out.message.clear_recorded_form();
            (index, out)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compact::estimate::{MediaMeter, PartMeter};
    use crate::message::ToolKind;
    use async_trait::async_trait;
    use mixdog_core_api::domain::provider::{ContentPart, ToolCall};
    use mixdog_protocol::ProviderId;

    struct NoMedia;
    impl MediaMeter for NoMedia {
        fn part(&self, _part: &ContentPart) -> PartMeter {
            PartMeter { text: String::new(), tokens: 0 }
        }
    }

    struct RawRows;
    impl MessageRows for RawRows {
        fn row(&self, message: &AgentMessage) -> JsonValue {
            serde_json::json!({
                "role": format!("{:?}", message.role()).to_lowercase(),
                "content": match &message.message.content {
                    Content::Text(text) => JsonValue::String(text.to_string()),
                    Content::Parts(_) => JsonValue::String(String::new()),
                },
                "toolCalls": message.tool_calls().iter().map(|c| serde_json::json!({"id": c.id, "name": c.name, "arguments": c.arguments})).collect::<Vec<_>>(),
                "toolCallId": message.tool_call_id(),
            })
        }
    }

    struct MemoryArchive;
    #[async_trait]
    impl ArtifactStore for MemoryArchive {
        async fn persist(&self, content: &str) -> Option<Artifact> {
            Some(Artifact {
                display_path: "C:/tmp/archive.txt".into(),
                path: "C:/tmp/archive.txt".into(),
                lines: content.lines().count().max(1),
                sha256: "0000000000000000".into(),
            })
        }
        async fn preview(&self, content: &str) -> Option<Artifact> {
            self.persist(content).await
        }
    }

    struct NoRedaction;
    impl Redactor for NoRedaction {
        fn redact(&self, rows: Vec<JsonValue>) -> Vec<JsonValue> {
            rows
        }
    }

    /// Defect caught: moving redacted rows by value in `serialize_archive` must preserve whole-batch
    /// redaction, `meta.transcript.messageId`/`reactions` stripping, exact JSONL newlines, blob
    /// externalization at `ARCHIVE_BLOB_MIN_BYTES`, and error propagation when storage fails.
    #[tokio::test]
    async fn serialize_archive_preserves_redaction_id_stripping_blob_externalization_and_failure_error() {
        use std::sync::Mutex;

        struct RedactSecret {
            batch_sizes: Mutex<Vec<usize>>,
        }
        impl Redactor for RedactSecret {
            fn redact(&self, rows: Vec<JsonValue>) -> Vec<JsonValue> {
                self.batch_sizes.lock().unwrap().push(rows.len());
                rows.into_iter()
                    .map(|mut row| {
                        if let Some(content) = row.get("content").and_then(JsonValue::as_str) {
                            row["content"] = JsonValue::String(content.replace("SECRET", "[REDACTED]"));
                        }
                        row
                    })
                    .collect()
            }
        }

        struct WithIds;
        impl MessageRows for WithIds {
            fn row(&self, message: &AgentMessage) -> JsonValue {
                serde_json::json!({
                    "role": format!("{:?}", message.role()).to_lowercase(),
                    "content": message.text(),
                    "toolCallId": message.tool_call_id(),
                    "meta": {
                        "transcript": { "messageId": "msg-1", "reactions": ["+1"] },
                        "kept": true
                    }
                })
            }
        }

        struct RecordingArchive {
            blobs: Mutex<Vec<String>>,
            fail: bool,
        }
        #[async_trait]
        impl ArtifactStore for RecordingArchive {
            async fn persist(&self, content: &str) -> Option<Artifact> {
                if self.fail {
                    return None;
                }
                let idx = {
                    let mut blobs = self.blobs.lock().unwrap();
                    blobs.push(content.to_owned());
                    blobs.len()
                };
                Some(Artifact {
                    display_path: format!("C:/tmp/blob-{idx}.jsonl"),
                    path: format!("C:/tmp/blob-{idx}.jsonl"),
                    lines: content.lines().count().max(1),
                    sha256: "deadbeef".into(),
                })
            }
            async fn preview(&self, content: &str) -> Option<Artifact> {
                self.persist(content).await
            }
        }

        let owner = ProviderId::from("openai");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let redactor = RedactSecret { batch_sizes: Mutex::new(Vec::new()) };
        let archive = RecordingArchive { blobs: Mutex::new(Vec::new()), fail: false };
        let ctx = TailContext { meter: &meter, rows: &WithIds, archive: &archive, redactor: &redactor, preview: false };

        let big = format!("SECRET {}", "x".repeat(ARCHIVE_BLOB_MIN_BYTES));
        let transcript = vec![AgentMessage::user("hello SECRET"), AgentMessage::tool_text("call-big", big, ToolKind::Normal)];
        let dumped = serialize_archive(&ctx, &transcript, None).await.expect("archive serialized");

        assert_eq!(*redactor.batch_sizes.lock().unwrap(), vec![2], "whole transcript redacted in one batch");
        assert!(dumped.ends_with('\n'));
        let lines: Vec<&str> = dumped.lines().collect();
        assert_eq!(lines.len(), 2);
        let first: JsonValue = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(first["content"], "hello [REDACTED]");
        assert!(first["meta"].get("transcript").is_none(), "messageId and reactions stripped");
        assert_eq!(first["meta"]["kept"], true, "other meta fields preserved");
        let second: JsonValue = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(second["archivedMessage"]["path"], "C:/tmp/blob-1.jsonl");
        assert_eq!(second["archivedMessage"]["toolCallId"], "call-big");
        let stored_blobs = archive.blobs.lock().unwrap();
        assert_eq!(stored_blobs.len(), 1);
        assert!(stored_blobs[0].ends_with('\n') && stored_blobs[0].contains("[REDACTED]") && !stored_blobs[0].contains("SECRET"));

        // Blob storage failure aborts with the exact preservation error.
        let failing = RecordingArchive { blobs: Mutex::new(Vec::new()), fail: true };
        let fail_ctx = TailContext { meter: &meter, rows: &WithIds, archive: &failing, redactor: &redactor, preview: false };
        let err = serialize_archive(&fail_ctx, &transcript, None).await.unwrap_err();
        assert_eq!(err, "compact: execution history could not be archived; original context preserved");
    }

    /// Defect caught: span-based `execution_groups`/`keep_group`/`assemble_tail` must preserve exact
    /// retained/rewritten/omitted groups, message order, recovery reminders, and error propagation
    /// when archiving fails.
    #[tokio::test]
    async fn build_execution_tail_preserves_exact_output_across_kept_rewritten_and_omitted_groups() {
        struct FailingArchive;
        #[async_trait]
        impl ArtifactStore for FailingArchive {
            async fn persist(&self, _: &str) -> Option<Artifact> {
                None
            }
            async fn preview(&self, _: &str) -> Option<Artifact> {
                None
            }
        }

        let owner = ProviderId::from("openai");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let ctx = TailContext { meter: &meter, rows: &RawRows, archive: &MemoryArchive, redactor: &NoRedaction, preview: false };

        let call =
            |id: &str| AgentMessage::assistant("", vec![ToolCall { id: id.into(), name: "read".into(), arguments: serde_json::json!({}), native_type: None }]);
        // Group 1 (omitted: exceeds budget once later groups are retained)
        let mut g1_call = call("c1");
        g1_call.message.content = Content::Text("old-text ".repeat(800).into());
        let g1_tool = AgentMessage::tool_text("c1", "old-body", ToolKind::Normal);
        // Group 2 (kept verbatim via GroupSpan / KeptGroup::Original)
        let g2_tool = AgentMessage::tool_text("c2", "kept-verbatim", ToolKind::Normal);
        // Group 3 (latest, rewritten: its oversized result is quoted, the whole on its line of the archive)
        let g3_tool = AgentMessage::tool_text("c3", "huge-latest ".repeat(1_600), ToolKind::Normal);
        let transcript = vec![
            AgentMessage::user("initial request"),
            g1_call,
            g1_tool,
            call("c2"),
            g2_tool,
            call("c3"),
            g3_tool,
            AgentMessage::assistant("final plain reply", Vec::new()),
        ];

        // Two results are kept: group 3 is cut to a quote, group 2 is short enough to stay as it is, group 1 is omitted.
        let options = TailOptions { context_window: 8_000, results: 2, ..Default::default() };
        let out = build_execution_tail(&ctx, &transcript, &options).await.expect("tail built");
        assert_eq!(out.omitted_groups, 1);
        assert!(out.tool_tokens <= out.tool_budget);
        assert_eq!(out.messages[0].source, Some(Source::CompactExecutionRecovery));
        assert!(out.messages.iter().any(|m| m.role() == Role::Tool && m.tool_call_id() == Some("c2") && m.text() == "kept-verbatim"));
        let quoted = out.messages.iter().find(|m| m.tool_call_id() == Some("c3")).expect("the newest result").text();
        assert!(quoted.contains(" chars omitted; whole: line 7 of archive "), "{quoted}");
        assert!(!out.messages.iter().any(|m| m.tool_call_id() == Some("c1")), "omitted group must not enter the tail");
        assert_eq!(out.messages.last().unwrap().text(), "final plain reply");

        // Archive failure leaves original context intact by returning Err.
        let fail_ctx = TailContext { meter: &meter, rows: &RawRows, archive: &FailingArchive, redactor: &NoRedaction, preview: false };
        let err = build_execution_tail(&fail_ctx, &transcript, &options).await.unwrap_err();
        assert_eq!(err, "compact: execution history could not be archived; original context preserved");
    }
}
