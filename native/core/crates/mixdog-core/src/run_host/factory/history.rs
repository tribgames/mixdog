//! The stored history a turn starts from and reloads, and the rows' conversions to messages.

use super::super::deferred_manifest::name_loader;
use super::super::session_tools::offers_apply_patch;
use super::*;
use mixdog_core_domains::domains::instructions::shared_rule_body;
use mixdog_core_prompt::prompt::blocks::{BASE_KEY, STABLE_KEY};
use mixdog_tools::policy::surface::loader_unnamed;

/// A message of the turn's context as the turn keeps it: its stored row, which the message shares, or the message itself
/// when it has none.
pub(super) enum HistoryRow {
    Stored(Arc<mixdog_agent::message::StoredRow>),
    Message(Box<AgentMessage>),
}

impl HistoryRow {
    /// A message read from its stored row, kept as that row (shared with the message).
    pub(super) fn held(message: &AgentMessage) -> Self {
        match &message.stored {
            Some(stored) => HistoryRow::Stored(stored.clone()),
            None => HistoryRow::Message(Box::new(message.clone())),
        }
    }

    /// A message whose stored row is `row`, kept as that row.
    pub(super) fn of_row(row: &Value, message: &AgentMessage) -> Self {
        match row {
            Value::Object(map) => HistoryRow::Stored(Arc::new(mixdog_agent::message::StoredRow::new(map.clone()))),
            _ => HistoryRow::Message(Box::new(message.clone())),
        }
    }

    /// The message: the row read back as it was read when the turn began (the same row, the same codec).
    pub(super) fn message(&self) -> AgentMessage {
        match self {
            HistoryRow::Stored(stored) => mixdog_agent::message_row::message_of_stored(stored).expect("a row the turn read once reads again"),
            HistoryRow::Message(message) => (**message).clone(),
        }
    }
}

/// Responses projects from stamped rows, not from the current request option
/// alone. The current row must supersede an earlier turn even at saved effort.
pub(super) fn stamp_outgoing_effort(row: &mut Value, config: &RunConfig) {
    if let Some(seed) = config.effort.as_ref().and_then(|wiring| wiring.route.seed.as_ref())
        && let Some(row) = row.as_object_mut()
        && let Some(meta) = row.entry("meta").or_insert_with(|| json!({})).as_object_mut()
    {
        meta.insert("effortConfiguration".into(), seed.to_value());
    }
}

/// `promptContentText(input.prompt).trim()`: a string, or the text parts joined by a newline.
pub(super) fn prompt_text(body: &Value) -> String {
    match body.get("content") {
        Some(Value::String(text)) => text.trim().to_owned(),
        Some(Value::Array(parts)) => parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n").trim().to_owned(),
        _ => String::new(),
    }
}

/// The run's [`McpCatalog`]: the parts' refresh for this thread. A refresh that fails is logged; like Node's
/// (`catch` around the reconcile in `foldMcpSurface`), it never breaks the turn.
pub(super) struct ThreadMcp {
    pub(super) parts: Arc<dyn RunParts>,
    pub(super) thread: ThreadId,
    pub(super) surface: tokio::sync::watch::Receiver<Arc<SessionSurface>>,
}

/// The native tool-search records of a transcript, which the request boundary's tool snapshot reads its references from.
pub(crate) fn native_searches(messages: &[AgentMessage]) -> Vec<Value> {
    messages.iter().filter_map(|m| m.message.native_tool_search.clone()).collect()
}

/// `session.messages`: the system blocks the session's requests lead with, then its stored conversation rows.
pub(crate) fn session_messages(header: &mixdog_store::schema::record::Header, rows: &[Value]) -> Result<Vec<AgentMessage>, String> {
    let mut messages = system_messages(header);
    let mut leading = true;
    for row in rows {
        let message = super::super::message_row::message_of(row)?;
        if leading && is_stale_system_row(&message) {
            continue;
        }
        leading = false;
        messages.push(message);
    }
    Ok(messages)
}

/// A system row an earlier build stored at the head of the context: the header's prompt is the request's system set, so the
/// stored copy is dropped on load and the next rewrite does not change what the request leads with.
pub(super) fn is_stale_system_row(message: &AgentMessage) -> bool {
    message.role() == Role::System
}

/// The request's system messages: the header's prompt fields, in Node's order and tiers (WP-PROMPT).
pub(crate) fn system_messages(header: &mixdog_store::schema::record::Header) -> Vec<AgentMessage> {
    let mut messages: Vec<AgentMessage> = mixdog_core_prompt::prompt::blocks::request_system_messages(header)
        .into_iter()
        .map(|wire| {
            let mut message = AgentMessage::user_content(Content::Text(String::new().into()));
            message.message = wire;
            message
        })
        .collect();
    name_for_route(header, &mut messages);
    messages
}

static EDIT_RULE: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| shared_rule_body(include_str!("../../../../../../../src/rules/shared/62-edit-authoring.md")));
static PATCH_RULE: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| shared_rule_body(include_str!("../../../../../../../src/rules/shared/64-patch-authoring.md")));
// The skills rule's sentence in prompts stored by earlier builds; today's names both loaders.
const SKILL_LOAD: &str = "schema is missing, load it with `load_tool` instead of reloading the skill.";
const SKILL_LOAD_UNNAMED: &str = "schema is missing, load it instead of reloading the skill.";

/// Names the shipped text of a stored prompt as the header's route declares the tools: a hop inside a turn, or a thread
/// whose prompt is never composed again, sends the stored one. Nothing is stored, so the route it was composed for reads
/// its own bytes.
fn name_for_route(header: &mixdog_store::schema::record::Header, messages: &mut [AgentMessage]) {
    let text = |key: &str| header.get(key).and_then(Value::as_str).unwrap_or_default();
    let (model, provider, base) = (text("model"), text("provider"), text(BASE_KEY));
    let (own, other) = if offers_apply_patch(model) { (&*PATCH_RULE, &*EDIT_RULE) } else { (&*EDIT_RULE, &*PATCH_RULE) };
    let (from, to) = if loader_unnamed(provider) { (SKILL_LOAD, SKILL_LOAD_UNNAMED) } else { (SKILL_LOAD_UNNAMED, SKILL_LOAD) };
    let mut named = base.replacen(from, to, 1);
    // A base that holds both quotes one of them in the user's own rules.
    if !model.is_empty() && base.contains(other) && !base.contains(own) {
        named = named.replacen(other, own, 1);
    }
    let stable = header.get(STABLE_KEY).and_then(Value::as_str);
    for message in messages {
        let sent = message.text();
        if sent == base && named != base {
            message.message.content = Content::Text(named.as_str().into());
        } else if Some(sent.as_str()) == stable {
            message.message.content = Content::Text(name_loader(provider, &sent).into());
        }
    }
}

#[async_trait]
impl mixdog_agent::env::McpCatalog for ThreadMcp {
    async fn refresh(&self) {
        if let Err(error) = self.parts.refresh_mcp(&self.thread).await {
            tracing::warn!("[mcp] catalog refresh failed: {error:?}");
        }
    }

    async fn tools(&self) -> Result<Option<ToolSet>, String> {
        let surface = self.surface.borrow().clone();
        self.parts.request_tools(&self.thread, &surface).await.map_err(|error| error.message)
    }

    async fn snapshot(
        &self,
        tools: Vec<mixdog_core_api::domain::provider::ToolDefinition>,
        messages: &[AgentMessage],
    ) -> Result<Vec<mixdog_core_api::domain::provider::ToolDefinition>, String> {
        self.parts.request_snapshot(&self.thread, tools, native_searches(messages)).await.map_err(|error| error.message)
    }

    async fn fold_compacted(&self) -> Result<Option<Vec<AgentMessage>>, String> {
        self.parts.fold_compacted(&self.thread).await.map_err(|error| error.message)
    }

    async fn migrate(&self, messages: &[AgentMessage]) -> Result<Option<Vec<AgentMessage>>, String> {
        let pending_tools = super::super::tool_migration::has_unanswered_tool_calls_messages(messages);
        self.parts.migrate_exposure_with_pending(&self.thread, pending_tools).await.map_err(|error| error.message)
    }
}

/// The session's history read back from its store for a run whose transcript a rewrite it did not make retired: once every
/// row the run queued has landed, the stored rows as the turn's start reads them (each registered with the run's sink, so a
/// later rewrite names its item), with the generation of the history they are.
pub(super) struct ReloadedHistory {
    pub(super) sink: Arc<PortSink>,
    pub(super) context: mixdog_core_session::session::run::ModelContext,
    /// The run's gate: its session's book is open, and its generation is the history's.
    pub(super) gate: mixdog_core_api::domain::cache_tail::TailGateHandle,
}

#[async_trait]
impl mixdog_agent::env::StoredHistory for ReloadedHistory {
    async fn reload(&self) -> Result<(Vec<AgentMessage>, u64), String> {
        TranscriptSink::drafted(&*self.sink).await;
        let generation = self.gate.0.generation();
        let stored = self.context.read().await.map_err(|error| format!("model context unreadable: {error:?}"))?;
        let mut messages = Vec::new();
        let mut base = Vec::new();
        for (iid, body) in stored {
            let message = mixdog_agent::message_row::message_of_owned(body)
                .map_err(|(error, _)| format!("the model context holds a row this build cannot read: {error}"))?;
            if messages.is_empty() && is_stale_system_row(&message) {
                continue;
            }
            let row = self.sink.hold(&iid, &message);
            base.push((iid, row));
            messages.push(message);
        }
        // The store holds every row the run queued (they landed before the read): the context restarts here.
        self.sink.restart(base);
        Ok((messages, generation))
    }
}
