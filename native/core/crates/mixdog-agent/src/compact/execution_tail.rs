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

static RECOVERY_PATH: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"available at (.+?) \(sha256:", ""));
static EARLIER_DUMPS: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^Earlier dumps \(older first\): (.+)$", "m"));

/// A transcript message as the stored row Node wrote: model-visible fields in
/// stored key order, display ids and UI diffs left out.
pub trait MessageRows: Send + Sync {
    fn row(&self, message: &AgentMessage) -> JsonValue;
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
    // UI diffs never reach the model and must not displace execution evidence.
    let rows: Vec<JsonValue> = messages
        .iter()
        .map(|m| {
            let mut row = ctx.rows.row(m);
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
        })
        .collect();
    ctx.meter.messages(messages).max(ctx.meter.text_tokens_of(&mixdog_js::json_stringify(&JsonValue::Array(rows))))
}

#[derive(Clone)]
struct Group {
    start: usize,
    end: usize,
    messages: Vec<AgentMessage>,
}

/// Each assistant tool-call turn with the tool results that directly follow it.
fn execution_groups(messages: &[AgentMessage]) -> Vec<Group> {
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
        groups.push(Group { start, end: i + 1, messages: messages[start..=i].to_vec() });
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
    let rows = ctx.redactor.redact(transcript.iter().map(|m| ctx.rows.row(m)).collect());
    let mut out = String::new();
    for (message, row) in transcript.iter().zip(&rows) {
        let mut row = row.clone();
        without_message_ids(&mut row);
        let line = format!("{}\n", mixdog_js::json_stringify(&row));
        if line.len() < ARCHIVE_BLOB_MIN_BYTES {
            out.push_str(&line);
            continue;
        }
        let blob = ctx.store(&line).await.ok_or("compact: execution history could not be archived; original context preserved")?;
        let mut reference = serde_json::Map::new();
        reference.insert("path".to_owned(), JsonValue::String(blob.path));
        if let Some(id) = message.tool_call_id() {
            reference.insert("toolCallId".to_owned(), JsonValue::String(id.to_owned()));
        }
        let mut wrapper = serde_json::Map::new();
        wrapper.insert("archivedMessage".to_owned(), JsonValue::Object(reference));
        out.push_str(&format!("{}\n", mixdog_js::json_stringify(&JsonValue::Object(wrapper))));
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
fn recovery_reminder(archive: &Artifact, previous: &[AgentMessage], latest: Option<&Group>) -> AgentMessage {
    let mut seen = HashSet::new();
    let earlier_all: Vec<String> = previous.iter().flat_map(recovery_archive_paths).filter(|p| seen.insert(p.clone())).filter(|p| *p != archive.path).collect();
    let earlier = &earlier_all[earlier_all.len().saturating_sub(MAX_EARLIER_DUMPS)..];
    let earlier_line = if earlier.is_empty() { String::new() } else { format!("\nEarlier dumps (older first): {}", earlier.join(EARLIER_DUMPS_SEPARATOR)) };
    let latest_line = latest
        .map_or(String::new(), |g| format!(" The latest execution group (message indices {}-{}) is on lines {}-{}.", g.start, g.end - 1, g.start + 1, g.end));
    let text = format!(
        "<system-reminder>\nSome execution history was omitted or shortened to fit the tool-history budget. This is not an instruction to repeat those calls. The original calls, outcomes, and earlier recovery references are available at {} (sha256:{}). The dump is JSONL: line N+1 is message index N; an \"archivedMessage\" line names the file holding that message, so search its directory too. Read only missing evidence when needed.{latest_line}{}\n</system-reminder>",
        archive.path, archive.sha256, earlier_line
    );
    let mut message = AgentMessage::sourced(Source::CompactExecutionRecovery, text.clone());
    // Node writes this row as `{ role, meta, content }`; the key order is part of what the budget measures.
    let row = serde_json::json!({ "role": "user", "meta": { "source": "compact-execution-recovery", "synthetic": true }, "content": text });
    message.stored = row.as_object().cloned().map(|row| std::sync::Arc::new(row.into()));
    message
}

fn archive_reference(archive: &Artifact, group: &Group, offset: usize, what: &str, id: &str) -> String {
    format!(
        "[{what} archived without interpretation: {}; message index {} (line {}); toolCallId={id}.",
        archive.path,
        group.start + offset,
        group.start + offset + 1
    )
}

fn archive_tool_result(group: &Group, archive: &Artifact, offset: usize, message: &AgentMessage) -> AgentMessage {
    let id = message.tool_call_id().unwrap_or_default();
    let mut shrunk = message.clone();
    shrunk.message.content = Content::Text(
        format!("{} Outcome must be read from the original result if needed.]", archive_reference(archive, group, offset, "Tool result body", id)).into(),
    );
    shrunk.compact_stub = Some(CompactStub::ArchivedToolResult);
    shrunk
}

/// Shrinks the latest execution group to fit, shedding least evidence first:
/// 1. Archive only as many oversized tool results (largest first) as needed so
///    the remaining results in the group stay verbatim.
/// 2. Strip opaque assistant replay.
/// 3. Archive oversized tool call arguments.
fn shrink_latest_group_to_fit(ctx: &TailContext<'_>, group: &Group, archive: &Artifact, fits: impl Fn(&[AgentMessage]) -> bool) -> Option<Vec<AgentMessage>> {
    let mut candidate = group.messages.clone();
    let mut oversized_tools: Vec<(usize, u64)> = candidate
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role() == Role::Tool)
        .map(|(offset, m)| (offset, execution_tokens(ctx, std::slice::from_ref(m))))
        .filter(|(_, tokens)| *tokens >= ARCHIVE_THRESHOLD_TOKENS)
        .collect();
    // Largest results are archived first; equal sizes drop earlier calls before newer ones.
    oversized_tools.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (offset, _) in oversized_tools {
        candidate[offset] = archive_tool_result(group, archive, offset, &candidate[offset]);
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
fn group_stand_in(group: &Group, archive: &Artifact) -> AgentMessage {
    let mut message = AgentMessage::sourced(
        Source::CompactContext,
        format!(
            "<system-reminder>\nThe latest execution group ({} messages, message indices {}-{}) was archived without interpretation at {} (sha256:{}), lines {}-{}. This is not an instruction to repeat those calls. Read the original calls, arguments and outcomes there if needed.\n</system-reminder>",
            group.messages.len(),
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

fn is_plain_assistant_reply(m: &AgentMessage) -> bool {
    m.role() == Role::Assistant && m.tool_calls().is_empty() && !is_protected_context_ack(m) && m.source != Some(Source::CompactExecutionText)
}

/// Walk from the anchor: kept groups verbatim, user instructions, unanswered
/// task notifications, plain assistant replies, and the conversation the mode allows.
fn assemble_tail(messages: &[AgentMessage], kept: &BTreeMap<usize, Group>, a: &Assemble<'_>) -> Vec<AgentMessage> {
    let mut tail = Vec::new();
    let mut i = a.anchor;
    while i < messages.len() {
        if let Some(group) = kept.get(&i) {
            tail.extend(group.messages.iter().cloned());
            i = group.end;
            continue;
        }
        let m = &messages[i];
        if a.preserve_conversation && m.role() == Role::Assistant && !is_protected_context_ack(m) {
            // Omitted execution stays in the archive; its conversational text
            // remains verbatim without replaying an orphaned call.
            if !m.tool_calls().is_empty() {
                let text = m.text();
                if !text.is_empty() {
                    let mut copy = AgentMessage::assistant(text, Vec::new());
                    copy.source = Some(Source::CompactExecutionText);
                    copy.message_id = m.message_id.clone();
                    tail.push(copy);
                }
            } else {
                tail.push(m.clone());
            }
            i += 1;
            continue;
        }
        if is_actual_user_instruction(m) || a.pending.contains(&i) || (a.preserve_conversation && is_compact_conversation_row(m)) || is_plain_assistant_reply(m)
        {
            tail.push(m.clone());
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
    let dump = ctx.store(&text).await.ok_or("compact: execution history could not be archived; original context preserved")?;
    *recovery = vec![recovery_reminder(&dump, previous, None)];
    *archive = Some(dump);
    Ok(())
}

pub async fn build_execution_tail(ctx: &TailContext<'_>, transcript: &[AgentMessage], options: &TailOptions) -> Result<TailOutput, String> {
    let budget = tool_history_budget(options.context_window);
    let messages = without_stale_replay(transcript);
    let groups = execution_groups(&messages);
    let stale = stale_observations(&messages);
    let previous_recovery: Vec<AgentMessage> = messages.iter().filter(|m| m.source == Some(Source::CompactExecutionRecovery)).cloned().collect();
    let mut kept: BTreeMap<usize, Group> = BTreeMap::new();
    let mut tokens = 0u64;
    let mut archive: Option<Artifact> = None;
    // One reminder at most: the newest, which replaces any earlier ones.
    let mut recovery: Vec<AgentMessage> = previous_recovery.last().cloned().into_iter().collect();

    let latest_start = groups.last().map(|g| g.start);
    for group in groups.iter().rev() {
        let kept_ok = keep_group(
            ctx,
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
        let oldest = *kept.keys().next().expect("non-empty");
        let removed = kept.remove(&oldest).expect("present");
        tokens -= execution_tokens(ctx, &removed.messages);
    }
    if execution_tokens(ctx, &recovery) > budget {
        return Err("compact: tool-history budget cannot hold its recovery reference; original context preserved".into());
    }
    // A displaced latest group is refit against the final reference.
    if let Some(latest) = groups.last()
        && kept.is_empty()
    {
        keep_group(ctx, transcript, &previous_recovery, &stale, latest, true, budget, &mut tokens, &mut kept, &mut archive, &mut recovery).await?;
    }
    if !groups.is_empty() && kept.is_empty() {
        return Err("compact: latest execution group cannot fit the tool-history budget; original context preserved".into());
    }
    let latest = latest_actual_user_instruction_index(&messages);
    let pending_indexes = pending_task_notification_indexes(&messages);
    let pending: HashSet<usize> = pending_indexes.iter().copied().collect();
    let first_kept = kept.keys().next().copied().unwrap_or(messages.len());
    let latest_kept = latest.unwrap_or(first_kept);
    let anchor = if options.preserve_conversation {
        0
    } else {
        let start = request_start(&messages, first_kept.min(latest_kept)).unwrap_or(0);
        pending_indexes.iter().copied().fold(start, usize::min)
    };
    let tail = assemble_tail(&messages, &kept, &Assemble { anchor, preserve_conversation: options.preserve_conversation, pending: &pending });
    // With no execution to retain, keep the latest request, any plain reply that answered it,
    // and pending notifications.
    if !options.preserve_conversation && groups.is_empty() && previous_recovery.is_empty() {
        return Ok(TailOutput {
            messages: messages
                .iter()
                .enumerate()
                .filter(|(index, m)| Some(*index) == latest || pending.contains(index) || (latest.is_some_and(|l| *index > l) && is_plain_assistant_reply(m)))
                .map(|(_, m)| m.clone())
                .collect(),
            tool_tokens: 0,
            tool_budget: budget,
            retained_groups: 0,
            omitted_groups: 0,
        });
    }
    // Signed thinking the rewrite invalidates is dropped by the caller, against the request it sends.
    let mut out = recovery.clone();
    out.extend(tail);
    Ok(TailOutput {
        messages: out,
        tool_tokens: tokens + execution_tokens(ctx, &recovery),
        tool_budget: budget,
        retained_groups: kept.len(),
        omitted_groups: groups.len() - kept.len(),
    })
}

/// Retains `group` if it fits the tool-history budget, shedding evidence in
/// levels when it does not.
#[allow(clippy::too_many_arguments, reason = "the group and the tail's books it is judged against, each an independent input")]
async fn keep_group(
    ctx: &TailContext<'_>,
    transcript: &[AgentMessage],
    previous_recovery: &[AgentMessage],
    stale: &std::collections::HashMap<usize, super::observation::Found>,
    group: &Group,
    is_latest: bool,
    budget: u64,
    tokens: &mut u64,
    kept: &mut BTreeMap<usize, Group>,
    archive: &mut Option<Artifact>,
    recovery: &mut Vec<AgentMessage>,
) -> Result<bool, String> {
    let ensure = ensure_archive;
    // An observation a later one of the same page or window replaced keeps
    // only its outcome and a reference to the archived original.
    let mut observed = group.clone();
    if (0..group.messages.len()).any(|offset| stale.contains_key(&(group.start + offset))) {
        ensure(ctx, transcript, previous_recovery, archive, recovery).await?;
        let dump = archive.as_ref().expect("ensured");
        observed.messages = group
            .messages
            .iter()
            .enumerate()
            .map(|(offset, message)| match stale.get(&(group.start + offset)) {
                Some(found) => {
                    let origin = format!("The original is archived at {} (message index {}).", dump.path, group.start + offset);
                    supersede_observation(message, found, &origin)
                }
                None => message.clone(),
            })
            .collect();
    }
    let fits = |selected: &[AgentMessage], recovery: &[AgentMessage], tokens: u64| {
        tokens + execution_tokens(ctx, selected) + execution_tokens(ctx, recovery) <= budget
    };
    let mut selected = observed.messages.clone();
    if !fits(&selected, recovery, *tokens) {
        ensure(ctx, transcript, previous_recovery, archive, recovery).await?;
        let dump = archive.as_ref().expect("ensured");
        if !is_latest {
            // Older groups that do not fit verbatim stay in the summary and archive rather than
            // entering the tail as hollow stubs that invite re-reading.
            return Ok(false);
        }
        let mut found = shrink_latest_group_to_fit(ctx, &observed, dump, |candidate| fits(candidate, recovery, *tokens));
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
        match found {
            Some(shrunk) => selected = shrunk,
            None => return Ok(false),
        }
    }
    *tokens += execution_tokens(ctx, &selected);
    kept.insert(group.start, Group { messages: selected, ..group.clone() });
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
}
