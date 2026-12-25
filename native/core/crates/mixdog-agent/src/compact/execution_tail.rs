//! The execution history a compaction keeps: recent tool-call groups within a
//! small budget, the user's instructions, unanswered notifications, and a
//! recovery reminder naming the archive of everything that was dropped.

use std::collections::BTreeMap;
use std::collections::HashSet;
use std::sync::LazyLock;

use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::Role;
use mixdog_js::JsRegex;
use serde_json::Value as JsonValue;

use super::dropped::Redactor;
use super::estimate::MessageMeter;
use super::messages::is_compact_conversation_row;
use super::messages::is_plain_assistant_reply;
use super::messages::is_protected_context_ack;
use super::messages::latest_actual_user_instruction_index;
use super::messages::pending_task_notification_indexes;
use super::messages::request_start;
use super::observation::stale_observations;
use super::observation::supersede_observation;
use crate::message::AgentMessage;
use crate::message::CompactStub;
use crate::message::Source;
use crate::offload::Artifact;
use crate::offload::ArtifactStore;
use crate::project::is_actual_user_instruction;

const TOOL_HISTORY_CONTEXT_RATIO: f64 = 0.05;
/// The working set of recent execution evidence does not grow with the window.
const TOOL_HISTORY_MAX_TOKENS: u64 = 40_000;
const ARCHIVE_THRESHOLD_TOKENS: u64 = 512;
/// Only the newest reminder survives a compaction; it names the dumps it
/// replaced (each dump holds the reminder that preceded it).
const MAX_EARLIER_DUMPS: usize = 4;
const EARLIER_DUMPS_SEPARATOR: &str = " | ";
/// Below this a reference line saves little and every blob is one more file.
const ARCHIVE_BLOB_MIN_BYTES: usize = 16_384;
const ARCHIVE_FAILED: &str = "compact: execution history could not be archived; original context preserved";

static RECOVERY_PATH: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"available at (.+?) \(sha256:", ""));
static EARLIER_DUMPS: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^Earlier dumps \(older first\): (.+)$", "m"));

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

pub struct TailOptions {
    pub context_window: u64,
    pub preserve_conversation: bool,
}

#[derive(Debug)]
pub struct TailOutput {
    pub messages: Vec<AgentMessage>,
    pub tool_tokens: u64,
    pub tool_budget: u64,
    pub retained_groups: usize,
    pub omitted_groups: usize,
}

pub fn tool_history_budget(context_window: u64) -> u64 {
    if context_window == 0 {
        return 0;
    }
    ((context_window as f64 * TOOL_HISTORY_CONTEXT_RATIO).floor() as u64).min(TOOL_HISTORY_MAX_TOKENS)
}

fn execution_tokens(ctx: &TailContext<'_>, messages: &[AgentMessage]) -> u64 {
    if messages.is_empty() {
        return 0;
    }
    let rows: Vec<JsonValue> = messages.iter().map(|m| budget_row(ctx, m)).collect();
    ctx.meter.messages(messages).max(ctx.meter.text_tokens_of(&mixdog_js::json_stringify(&JsonValue::Array(rows))))
}

/// The stored row without what never reaches the model: UI diffs must not displace execution evidence.
fn budget_row(ctx: &TailContext<'_>, m: &AgentMessage) -> JsonValue {
    let mut row = ctx.rows.model_row(m);
    if let Some(fields) = row.as_object_mut() {
        fields.shift_remove("uiDiff");
        if let Some(meta) = fields.get_mut("meta").and_then(JsonValue::as_object_mut) {
            meta.shift_remove("compactStub");
            if meta.is_empty() {
                fields.shift_remove("meta");
            }
        }
    }
    without_message_ids(&mut row);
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
/// their signed thinking too: the loop's request must start with it.
fn without_stale_replay(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    let newest = messages.iter().rposition(|m| m.role() == Role::Assistant);
    let mut round_start = newest.unwrap_or(0);
    while round_start > 0 && matches!(messages[round_start - 1].role(), Role::Assistant | Role::Tool) {
        round_start -= 1;
    }
    messages
        .iter()
        .enumerate()
        .map(|(index, m)| {
            let open_round_thinking = index >= round_start && crate::recovery::has_signed_thinking(m);
            if m.role() == Role::Assistant && newest.is_some_and(|n| index < n) && !open_round_thinking { without_replay(m) } else { m.clone() }
        })
        .collect()
}
/// One message per line (JSONL): line N + 1 holds message index N. A line that
/// reaches `ARCHIVE_BLOB_MIN_BYTES` is stored once per session as its own
/// content-addressed file and the dump repeats only a reference to it. The session's sensitive
/// values are redacted in both (Node `redactSensitiveMessages`).
async fn serialize_archive(ctx: &TailContext<'_>, transcript: &[AgentMessage]) -> Result<String, String> {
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
        let mut wrapper = serde_json::Map::new();
        wrapper.insert("archivedMessage".to_owned(), JsonValue::Object(reference));
        out.push_str(&mixdog_js::json_stringify(&JsonValue::Object(wrapper)));
        out.push('\n');
    }
    Ok(out)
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

/// Dump paths a recovery reminder names, oldest first.
fn recovery_archive_paths(m: &AgentMessage) -> Vec<String> {
    let content = m.text();
    let own = RECOVERY_PATH.captures(&content).and_then(|c| c.get(1)).map(str::to_owned);
    let mut paths: Vec<String> =
        EARLIER_DUMPS.captures(&content).and_then(|c| c.get(1)).map(|c| c.split(EARLIER_DUMPS_SEPARATOR).map(str::to_owned).collect()).unwrap_or_default();
    paths.extend(own);
    paths
}

/// The reminder naming the new dump and the earlier ones it supersedes, and
/// `latest`'s lines in it when the reminder stands in for that group too.
fn recovery_reminder(archive: &Artifact, previous: &[AgentMessage], latest: Option<GroupSpan>) -> AgentMessage {
    let mut seen = HashSet::new();
    let earlier_all: Vec<String> = previous.iter().flat_map(recovery_archive_paths).filter(|p| seen.insert(p.clone())).filter(|p| *p != archive.path).collect();
    let earlier = &earlier_all[earlier_all.len().saturating_sub(MAX_EARLIER_DUMPS)..];
    let earlier_line = if earlier.is_empty() { String::new() } else { format!("\nEarlier dumps (older first): {}", earlier.join(EARLIER_DUMPS_SEPARATOR)) };
    let latest_line = latest
        .map_or(String::new(), |g| format!(" The latest execution group (message indices {}-{}) is on lines {}-{}.", g.start, g.end - 1, g.start + 1, g.end));
    let text = format!(
        "<system-reminder>\nSome execution history was omitted or shortened. Do not repeat those calls: the originals are available at {} (sha256:{}). It is JSONL: line N+1 is message index N; an \"archivedMessage\" line names the file holding that message, so search its directory too. Read there only what is missing.{latest_line}{}\n</system-reminder>",
        archive.path, archive.sha256, earlier_line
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
    // Level 2: strip opaque provider replay from assistant messages.
    for message in &mut candidate {
        if message.role() != Role::Tool {
            *message = without_replay(message);
        }
    }
    if fits(&candidate) {
        return Some(candidate);
    }
    // Level 3: archive oversized tool call arguments.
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

struct Assemble<'a> {
    anchor: usize,
    preserve_conversation: bool,
    pending: &'a HashSet<usize>,
}

/// Walk from the anchor: kept groups verbatim, user instructions, unanswered
/// task notifications, plain assistant replies, and the conversation the mode allows.
fn assemble_tail(messages: Vec<AgentMessage>, mut kept: BTreeMap<usize, KeptGroup>, a: &Assemble<'_>) -> Vec<AgentMessage> {
    let mut tail = Vec::new();
    let mut iter = messages.into_iter().enumerate().skip(a.anchor);
    let mut i = a.anchor;
    while let Some((idx, m)) = iter.next() {
        debug_assert_eq!(idx, i);
        if let Some(group) = kept.remove(&i) {
            match group {
                KeptGroup::Original(span) => {
                    tail.push(m);
                    tail.extend(iter.by_ref().take(span.len() - 1).map(|(_, next)| next));
                    i = span.end;
                }
                KeptGroup::Rewritten { end, messages: rewritten } => {
                    tail.extend(rewritten);
                    iter.by_ref().take(end - i - 1).for_each(drop);
                    i = end;
                }
            }
            continue;
        }
        if a.preserve_conversation && m.role() == Role::Assistant && !is_protected_context_ack(&m) {
            // Omitted execution stays in the archive; its conversational text
            // remains verbatim without replaying an orphaned call.
            if !m.tool_calls().is_empty() {
                let text = m.text();
                if !text.is_empty() {
                    let mut copy = AgentMessage::assistant(text, Vec::new());
                    copy.source = Some(Source::CompactExecutionText);
                    copy.message_id = m.message_id;
                    tail.push(copy);
                }
            } else {
                tail.push(m);
            }
            i += 1;
            continue;
        }
        if is_actual_user_instruction(&m)
            || a.pending.contains(&i)
            || (a.preserve_conversation && is_compact_conversation_row(&m))
            || is_plain_assistant_reply(&m)
        {
            tail.push(m);
        }
        i += 1;
    }
    tail
}

/// Writes the dump once per pass and replaces the recovery reminder with one
/// naming it.
async fn ensure_archive(
    ctx: &TailContext<'_>,
    transcript: &[AgentMessage],
    previous: &[AgentMessage],
    archive: &mut Option<Artifact>,
    recovery: &mut Vec<AgentMessage>,
) -> Result<(), String> {
    if archive.is_some() {
        return Ok(());
    }
    let text = serialize_archive(ctx, transcript).await?;
    let dump = ctx.store(&text).await.ok_or(ARCHIVE_FAILED)?;
    *recovery = vec![recovery_reminder(&dump, previous, None)];
    *archive = Some(dump);
    Ok(())
}

/// The whole of `transcript` as the dump a recovery reminder names. Artifacts are content-addressed, so the
/// execution archive a pass writes of the same transcript is this file; `None` when it could not be stored.
pub(super) async fn transcript_dump(ctx: &TailContext<'_>, transcript: &[AgentMessage]) -> Option<Artifact> {
    let text = serialize_archive(ctx, transcript).await.ok()?;
    ctx.store(&text).await
}

pub async fn build_execution_tail(ctx: &TailContext<'_>, transcript: &[AgentMessage], options: &TailOptions) -> Result<TailOutput, String> {
    build_execution_tail_fitting(ctx, transcript, options, None).await
}

type ReplayFit<'a> = (&'a (dyn Fn(&[AgentMessage]) -> usize + Sync), usize);

/// Drops the oldest retained group, giving its tokens back to the budget.
fn drop_oldest_group(ctx: &TailContext<'_>, messages: &[AgentMessage], kept: &mut BTreeMap<usize, KeptGroup>, tokens: &mut u64) {
    let oldest = *kept.keys().next().expect("non-empty");
    let removed = kept.remove(&oldest).expect("present");
    *tokens = tokens.saturating_sub(execution_tokens(ctx, removed.slice(messages)));
}

/// Where the tail starts: the whole conversation when it is preserved, else the request of the earliest kept group or
/// latest request, moved back to any pending notification.
fn tail_anchor(messages: &[AgentMessage], first_kept: usize, latest: Option<usize>, pending_indexes: &[usize], preserve_conversation: bool) -> usize {
    if preserve_conversation {
        return 0;
    }
    let latest_kept = latest.unwrap_or(first_kept);
    let start = request_start(messages, first_kept.min(latest_kept)).unwrap_or(0);
    pending_indexes.iter().copied().fold(start, usize::min)
}

pub(super) async fn build_execution_tail_fitting(
    ctx: &TailContext<'_>,
    transcript: &[AgentMessage],
    options: &TailOptions,
    replay_fit: Option<ReplayFit<'_>>,
) -> Result<TailOutput, String> {
    let budget = tool_history_budget(options.context_window);
    let messages = without_stale_replay(transcript);
    let groups = execution_groups(&messages);
    let stale = stale_observations(&messages);
    let previous_recovery: Vec<AgentMessage> = messages.iter().filter(|m| m.source == Some(Source::CompactExecutionRecovery)).cloned().collect();
    let mut kept: BTreeMap<usize, KeptGroup> = BTreeMap::new();
    let mut tokens = 0u64;
    let mut archive: Option<Artifact> = None;
    // One reminder at most: the newest, which replaces any earlier ones.
    let mut recovery: Vec<AgentMessage> = previous_recovery.last().cloned().into_iter().collect();

    let latest_start = groups.last().map(|g| g.start);
    for &group in groups.iter().rev() {
        let kept_ok = keep_group(
            ctx,
            &messages,
            transcript,
            &previous_recovery,
            &stale,
            group,
            Some(group.start) == latest_start,
            budget,
            &mut tokens,
            &mut kept,
            &mut archive,
            &mut recovery,
        )
        .await?;
        if !kept_ok {
            break;
        }
    }
    // Adding the archive reference may displace an older retained group.
    while !kept.is_empty() && tokens + execution_tokens(ctx, &recovery) > budget {
        drop_oldest_group(ctx, &messages, &mut kept, &mut tokens);
    }
    if execution_tokens(ctx, &recovery) > budget {
        return Err("compact: tool-history budget cannot hold its recovery reference; original context preserved".into());
    }
    // A displaced latest group is refit against the final reference.
    if let Some(&latest) = groups.last()
        && kept.is_empty()
    {
        keep_group(ctx, &messages, transcript, &previous_recovery, &stale, latest, true, budget, &mut tokens, &mut kept, &mut archive, &mut recovery).await?;
    }
    if !groups.is_empty() && kept.is_empty() {
        return Err("compact: latest execution group cannot fit the tool-history budget; original context preserved".into());
    }
    let latest = latest_actual_user_instruction_index(&messages);
    let pending_indexes = pending_task_notification_indexes(&messages);
    let pending: HashSet<usize> = pending_indexes.iter().copied().collect();
    // With no execution to retain, keep the latest request, any plain reply that answered it,
    // and pending notifications.
    if !options.preserve_conversation && groups.is_empty() && previous_recovery.is_empty() {
        return Ok(TailOutput {
            messages: messages
                .into_iter()
                .enumerate()
                .filter(|(index, m)| Some(*index) == latest || pending.contains(index) || (latest.is_some_and(|l| *index > l) && is_plain_assistant_reply(m)))
                .map(|(_, m)| m)
                .collect(),
            tool_tokens: 0,
            tool_budget: budget,
            retained_groups: 0,
            omitted_groups: 0,
        });
    }
    if let Some((measure_replay, limit)) = replay_fit
        && !groups.is_empty()
    {
        let build_out = |kept: &BTreeMap<usize, KeptGroup>, recovery: &[AgentMessage]| -> Vec<AgentMessage> {
            let first_kept = kept.keys().next().copied().unwrap_or(messages.len());
            let anchor = tail_anchor(&messages, first_kept, latest, &pending_indexes, options.preserve_conversation);
            let tail =
                assemble_tail(messages.clone(), kept.clone(), &Assemble { anchor, preserve_conversation: options.preserve_conversation, pending: &pending });
            let mut out = recovery.to_vec();
            out.extend(tail);
            out
        };
        let fits_replay = |out: &[AgentMessage]| measure_replay(out) <= limit;
        let initial_bytes = measure_replay(&build_out(&kept, &recovery));
        if initial_bytes > limit {
            let mut best = (initial_bytes, kept.clone(), recovery.clone(), tokens);
            ensure_archive(ctx, transcript, &previous_recovery, &mut archive, &mut recovery).await?;
            while kept.len() > 1 && tokens + execution_tokens(ctx, &recovery) > budget {
                drop_oldest_group(ctx, &messages, &mut kept, &mut tokens);
            }
            let mut cand_bytes = measure_replay(&build_out(&kept, &recovery));
            if cand_bytes < best.0 {
                best = (cand_bytes, kept.clone(), recovery.clone(), tokens);
            }
            if cand_bytes > limit && kept.len() > 1 {
                let keys: Vec<usize> = kept.keys().copied().collect();
                let drop_n = fitting_prefix(keys.len() - 1, |mid| {
                    let mut trial = kept.clone();
                    for key in &keys[..mid] {
                        trial.remove(key);
                    }
                    fits_replay(&build_out(&trial, &recovery))
                });
                for key in &keys[..drop_n] {
                    if let Some(removed) = kept.remove(key) {
                        tokens = tokens.saturating_sub(execution_tokens(ctx, removed.slice(&messages)));
                    }
                }
                cand_bytes = measure_replay(&build_out(&kept, &recovery));
                if cand_bytes < best.0 {
                    best = (cand_bytes, kept.clone(), recovery.clone(), tokens);
                }
            }
            if cand_bytes > limit
                && let Some(&latest_group) = groups.last()
            {
                let current_latest =
                    kept.remove(&latest_group.start).map_or_else(|| latest_group.slice(&messages).to_vec(), |entry| entry.slice(&messages).to_vec());
                tokens = 0;
                let dump = archive.as_ref().expect("ensured");
                let fits_latest = |cand: &[AgentMessage], rec: &[AgentMessage]| -> bool {
                    if execution_tokens(ctx, cand) + execution_tokens(ctx, rec) > budget {
                        return false;
                    }
                    let mut trial = BTreeMap::new();
                    trial.insert(latest_group.start, KeptGroup::Rewritten { end: latest_group.end, messages: cand.to_vec() });
                    fits_replay(&build_out(&trial, rec))
                };
                let mut found = shrink_latest_group_to_fit(ctx, latest_group, current_latest, dump, |cand| fits_latest(cand, &recovery));
                if found.is_none() {
                    let standin = vec![group_stand_in(latest_group, dump)];
                    if fits_latest(&standin, &recovery) {
                        found = Some(standin);
                    } else {
                        let named = vec![recovery_reminder(dump, &previous_recovery, Some(latest_group))];
                        if execution_tokens(ctx, &named) <= budget {
                            recovery = named;
                            let empty_fits = fits_latest(&[], &recovery);
                            if !empty_fits && !options.preserve_conversation && latest.is_some_and(|l| latest_group.end <= l) {
                                // Earlier completed turn's tool group is covered by the summary and archive;
                                // let anchor advance to the latest request / pending notifications.
                                found = None;
                            } else {
                                found = Some(Vec::new());
                            }
                        }
                    }
                }
                if let Some(shrunk) = found {
                    tokens = execution_tokens(ctx, &shrunk);
                    kept.insert(latest_group.start, KeptGroup::Rewritten { end: latest_group.end, messages: shrunk });
                }
                cand_bytes = measure_replay(&build_out(&kept, &recovery));
            }
            // When nothing fits the replay limit, keep the smallest-byte tail so archiving a tiny exchange into a larger recovery reminder cannot understate failed room.
            if cand_bytes > limit && best.0 < cand_bytes {
                kept = best.1;
                recovery = best.2;
                tokens = best.3;
            }
        }
    }
    let first_kept = kept.keys().next().copied().unwrap_or(messages.len());
    let anchor = tail_anchor(&messages, first_kept, latest, &pending_indexes, options.preserve_conversation);
    let retained_groups = kept.len();
    let omitted_groups = groups.len().saturating_sub(retained_groups);
    let tail = assemble_tail(messages, kept, &Assemble { anchor, preserve_conversation: options.preserve_conversation, pending: &pending });
    // Signed thinking the rewrite invalidates is dropped by the caller, against the request it sends.
    let tool_tokens = tokens + execution_tokens(ctx, &recovery);
    let mut out = recovery;
    out.extend(tail);
    Ok(TailOutput { messages: out, tool_tokens, tool_budget: budget, retained_groups, omitted_groups })
}

/// Retains `group` if it fits the tool-history budget, shedding evidence in
/// levels when it does not.
#[allow(clippy::too_many_arguments, reason = "the group and the tail's books it is judged against, each an independent input")]
async fn keep_group(
    ctx: &TailContext<'_>,
    messages: &[AgentMessage],
    transcript: &[AgentMessage],
    previous_recovery: &[AgentMessage],
    stale: &std::collections::HashMap<usize, super::observation::Found>,
    group: GroupSpan,
    is_latest: bool,
    budget: u64,
    tokens: &mut u64,
    kept: &mut BTreeMap<usize, KeptGroup>,
    archive: &mut Option<Artifact>,
    recovery: &mut Vec<AgentMessage>,
) -> Result<bool, String> {
    // An observation a later one of the same page or window replaced keeps
    // only its outcome and a reference to the archived original.
    let mut observed: Option<Vec<AgentMessage>> = None;
    if (group.start..group.end).any(|index| stale.contains_key(&index)) {
        ensure_archive(ctx, transcript, previous_recovery, archive, recovery).await?;
        let dump = archive.as_ref().expect("ensured");
        observed = Some(
            group
                .slice(messages)
                .iter()
                .enumerate()
                .map(|(offset, message)| match stale.get(&(group.start + offset)) {
                    Some(found) => {
                        let origin = format!("The original is archived at {} (message index {}).", dump.path, group.start + offset);
                        supersede_observation(message, found, &origin)
                    }
                    None => message.clone(),
                })
                .collect(),
        );
    }
    let fits = |selected: &[AgentMessage], recovery: &[AgentMessage], tokens: u64| {
        tokens + execution_tokens(ctx, selected) + execution_tokens(ctx, recovery) <= budget
    };
    let current = observed.as_deref().unwrap_or_else(|| group.slice(messages));
    if fits(current, recovery, *tokens) {
        *tokens += execution_tokens(ctx, current);
        let entry = match observed {
            Some(rewritten) => KeptGroup::Rewritten { end: group.end, messages: rewritten },
            None => KeptGroup::Original(group),
        };
        kept.insert(group.start, entry);
        return Ok(true);
    }
    ensure_archive(ctx, transcript, previous_recovery, archive, recovery).await?;
    let dump = archive.as_ref().expect("ensured");
    if !is_latest {
        // Older groups that do not fit verbatim stay in the summary and archive rather than
        // entering the tail as hollow stubs that invite re-reading.
        return Ok(false);
    }
    let candidate = observed.unwrap_or_else(|| group.slice(messages).to_vec());
    let mut found = shrink_latest_group_to_fit(ctx, group, candidate, dump, |candidate| fits(candidate, recovery, *tokens));
    // Nothing shed kept a wide newest group in budget: one reference to its archived line range
    // replaces it (the archive is already written), so a retry is not the same failure again.
    if found.is_none() {
        let standin = vec![group_stand_in(group, dump)];
        if fits(&standin, recovery, *tokens) {
            found = Some(standin);
        } else {
            // Two notices exceed the budget: the recovery reminder names the group's lines itself.
            let named = vec![recovery_reminder(dump, previous_recovery, Some(group))];
            if fits(&[], &named, *tokens) {
                *recovery = named;
                found = Some(Vec::new());
            }
        }
    }
    let Some(shrunk) = found else { return Ok(false) };
    *tokens += execution_tokens(ctx, &shrunk);
    kept.insert(group.start, KeptGroup::Rewritten { end: group.end, messages: shrunk });
    Ok(true)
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

    /// Defect caught: an `acp-antigravity` tool group of ~45 KB plain text fits
    /// `tool_history_budget(256_000)` = 12,800 under the default 4.0 floor (~11.3k est4) but
    /// overshoots 12,800 at Neon's measured 3.0 chars/tok density (~15.1k real tokens).
    /// Counting `execution_tokens` in the agent's measured density must shrink the group into the
    /// 12,800-token budget for `acp-antigravity` while leaving loop providers untouched at 4.0.
    #[tokio::test]
    async fn acp_antigravity_execution_tail_counts_tokens_at_measured_density_without_changing_loop_providers() {
        let assistant = AgentMessage::assistant(
            "",
            vec![ToolCall { id: "call-1".into(), name: "read".into(), arguments: serde_json::json!({ "file_path": "a.rs" }), native_type: None }],
        );
        // 45,000 ASCII chars: ~11,250 est4 tokens (<= 12,800) vs ~15,000 tokens at 3.0 chars/tok (> 12,800).
        let payload = "alpha beta gamma delta epsil\n".repeat(1_552);
        let tool = AgentMessage::tool_text("call-1", payload.clone(), ToolKind::Normal);
        let transcript = vec![AgentMessage::user("check a.rs"), assistant, tool];
        let options = TailOptions { context_window: 256_000, preserve_conversation: false };
        let budget = tool_history_budget(256_000);
        assert_eq!(budget, 12_800);

        // Loop provider stays on 4.0 floor: group fits verbatim.
        let loop_owner = ProviderId::from("openai");
        let loop_meter = MessageMeter { media: &NoMedia, replay_owner: &loop_owner };
        let loop_ctx = TailContext { meter: &loop_meter, rows: &RawRows, archive: &MemoryArchive, redactor: &NoRedaction, preview: false };
        let loop_out = build_execution_tail(&loop_ctx, &transcript, &options).await.expect("loop tail");
        assert!(loop_out.tool_tokens <= budget);
        assert!(loop_out.messages.iter().any(|m| m.role() == Role::Tool && m.text() == payload), "loop provider must keep the 4.0-floor payload verbatim");

        // acp-antigravity uses its measured 3.0 chars/tok density: verbatim ~45 KB exceeds 12,800 so it is archived/shrunk.
        let acp_owner = ProviderId::from("acp-antigravity");
        let acp_meter = MessageMeter { media: &NoMedia, replay_owner: &acp_owner };
        let acp_ctx = TailContext { meter: &acp_meter, rows: &RawRows, archive: &MemoryArchive, redactor: &NoRedaction, preview: false };
        let acp_out = build_execution_tail(&acp_ctx, &transcript, &options).await.expect("acp tail");
        assert!(acp_out.tool_tokens <= budget, "acp tail must fit 12,800 at 3.0 chars/tok: {}", acp_out.tool_tokens);
        assert!(
            !acp_out.messages.iter().any(|m| m.role() == Role::Tool && m.text() == payload),
            "acp-antigravity must not admit the ~15k-token verbatim payload into a 12,800-token tail budget"
        );
    }

    /// A row that still holds what its card shows beside the text archives, counts and hashes as the row without it.
    #[tokio::test]
    async fn an_archive_and_a_summary_header_know_nothing_of_a_cards_facts() {
        struct Carded(bool);
        impl MessageRows for Carded {
            fn row(&self, message: &AgentMessage) -> JsonValue {
                let mut row = RawRows.row(message);
                row["meta"] = serde_json::json!({ "source": "task-notification", "execution": { "id": "t1" } });
                row["toolMeta"] = serde_json::json!({ "code": "shell-report" });
                if self.0 {
                    let card = serde_json::json!({ "summary": "Shell task completed (exit 0): npm run everything" });
                    row["meta"]["execution"]["card"] = card.clone();
                    row["meta"]["taskCard"] = card.clone();
                    row["toolMeta"]["card"] = card;
                }
                row
            }
        }
        let owner = ProviderId::from("openai");
        let meter = MessageMeter { media: &NoMedia, replay_owner: &owner };
        let transcript = vec![AgentMessage::user("note"), AgentMessage::tool_text("call-1", "started", ToolKind::Normal)];
        let mut seen = Vec::new();
        for rows in [Carded(false), Carded(true)] {
            let ctx = TailContext { meter: &meter, rows: &rows, archive: &MemoryArchive, redactor: &NoRedaction, preview: false };
            let archived = serialize_archive(&ctx, &transcript).await.expect("archive");
            seen.push((archived, execution_tokens(&ctx, &transcript), super::super::fresh::compact_header(&rows, &transcript)));
        }
        assert_eq!(seen[1], seen[0]);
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
        let dumped = serialize_archive(&ctx, &transcript).await.expect("archive serialized");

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
        let err = serialize_archive(&fail_ctx, &transcript).await.unwrap_err();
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
        let g1_tool = AgentMessage::tool_text("c1", "old-body ".repeat(800), ToolKind::Normal);
        // Group 2 (kept verbatim via GroupSpan / KeptGroup::Original)
        let g2_tool = AgentMessage::tool_text("c2", "kept-verbatim", ToolKind::Normal);
        // Group 3 (latest, rewritten via KeptGroup::Rewritten: oversized tool result archived to stub)
        let g3_tool = AgentMessage::tool_text("c3", "huge-latest ".repeat(1_600), ToolKind::Normal);
        let transcript = vec![
            AgentMessage::user("initial request"),
            call("c1"),
            g1_tool,
            call("c2"),
            g2_tool,
            call("c3"),
            g3_tool,
            AgentMessage::assistant("final plain reply", Vec::new()),
        ];

        // Context window 40_000 -> tool budget 2_000: group 3 shrinks to a stub, group 2 stays verbatim, group 1 is omitted.
        let options = TailOptions { context_window: 40_000, preserve_conversation: false };
        let out = build_execution_tail(&ctx, &transcript, &options).await.expect("tail built");
        assert_eq!(out.retained_groups, 2);
        assert_eq!(out.omitted_groups, 1);
        assert!(out.tool_tokens <= out.tool_budget);
        assert_eq!(out.messages[0].source, Some(Source::CompactExecutionRecovery));
        assert!(out.messages.iter().any(|m| m.role() == Role::Tool && m.tool_call_id() == Some("c2") && m.text() == "kept-verbatim"));
        assert!(
            out.messages.iter().any(|m| m.role() == Role::Tool && m.tool_call_id() == Some("c3") && m.compact_stub == Some(CompactStub::ArchivedToolResult))
        );
        assert!(!out.messages.iter().any(|m| m.tool_call_id() == Some("c1")), "omitted group must not enter the tail");
        assert_eq!(out.messages.last().unwrap().text(), "final plain reply");

        // Archive failure leaves original context intact by returning Err.
        let fail_ctx = TailContext { meter: &meter, rows: &RawRows, archive: &FailingArchive, redactor: &NoRedaction, preview: false };
        let err = build_execution_tail(&fail_ctx, &transcript, &options).await.unwrap_err();
        assert_eq!(err, "compact: execution history could not be archived; original context preserved");
    }
}
