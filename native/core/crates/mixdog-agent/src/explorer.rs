//! One explorer: the run loop driven with one fixed system prompt and the
//! read-only filesystem tools: no session record, rules, skills, profile
//! context, steering or persistence (Node `explore/explorer.mjs`).
//!
//! The `explore` tool owns the fan-out and the merge; this is the
//! [`ExploreRunner`] it calls once per query. The deadline it passes is armed on
//! the core ticker, the one timing mechanism, and cancels the loop's token; the
//! runner then answers with the text the loop had already written (marked late),
//! as Node does for an abort that opts into salvage.

use std::collections::BTreeSet;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::Role;
use mixdog_protocol::JsonValue;
use mixdog_tools::orch::explore::ExploreAnswer;
use mixdog_tools::orch::explore::ExploreFailure;
use mixdog_tools::orch::explore::ExploreRun;
use mixdog_tools::orch::explore::ExploreRunner;
use mixdog_tools::orch::explore::ExploreUsage;
use regex::Regex;

use crate::env::Retracted;
use crate::env::RouteFallback;
use crate::env::RunEnv;
use crate::env::RunEvent;
use crate::env::RunObserver;
use crate::env::TextRetraction;
use crate::limits::TurnLimits;
use crate::message::AgentMessage;
use crate::message::ToolKind;
use crate::message::content_text;
use crate::one_shot::isolated_env;
use crate::run::Run;
use crate::run::RunCarry;
use crate::run::RunConfig;
use crate::run::RunFailure;
use crate::run::RunOutput;
use crate::tools::ToolEnv;
use crate::tools::ToolSet;

/// Tool-calling responses before the explorer must answer from what it has.
pub const EXPLORER_MAX_TOOL_ROUNDS: u64 = 10;

/// Time left before the hard deadline when the explorer is told to stop calling tools and answer.
pub const EXPLORER_WRAP_UP_HEADROOM: Duration = Duration::from_secs(20);

/// What the usage ledger names an explorer's requests.
const SOURCE_TYPE: &str = "explore";

/// The explorer's messages before its own: the system prompt and the query.
const SEEDED_MESSAGES: usize = 2;

const DEFAULT_SYSTEM_PROMPT_TEMPLATE: &str = include_str!("../../../../../src/rules/agent/EXPLORER.md");

/// Renders an `EXPLORER.md` template by substituting `{{max_rounds}}`.
pub fn render_system_prompt(template: &str, max_rounds: u64) -> String {
    template.replace("\r\n", "\n").trim_end_matches('\n').replace("{{max_rounds}}", &max_rounds.to_string())
}

pub fn system_prompt() -> String {
    render_system_prompt(DEFAULT_SYSTEM_PROMPT_TEMPLATE, EXPLORER_MAX_TOOL_ROUNDS)
}

/// The Explore route: Node's `route` argument to `runExplorer`.
#[derive(Clone)]
pub struct ExplorerRoute {
    pub model: String,
    pub provider: Arc<dyn ProviderAdapter>,
    pub effort: Option<String>,
    pub fast: bool,
    pub model_parameters: Option<JsonValue>,
    /// The account Explore's route is pinned to, while it runs on its pinned primary.
    pub account_pin: Option<String>,
    /// The session the explorer's requests are owned by; `None`: the thread that called it.
    pub owner_session_id: Option<String>,
    /// Optional fallback chain reused from the agent routes' `RouteFallback` machinery.
    pub fallback: Option<Arc<dyn RouteFallback>>,
}

/// What the explorer borrows from the host.
#[async_trait]
pub trait ExplorerHost: Send + Sync {
    /// The route, or the user-facing reason Explore has no model or its
    /// provider is not ready.
    async fn route(&self) -> Result<ExplorerRoute, String>;
    /// The read-only filesystem tools, one list for every explorer: the
    /// schema allowlist is also the execution allowlist.
    fn tools(&self) -> ToolSet;
    /// Optional resolved `EXPLORER.md` template overriding the compiled-in default.
    async fn system_prompt_template(&self) -> Option<String> {
        None
    }
}

pub struct AgentExplorer {
    host: Arc<dyn ExplorerHost>,
    env: RunEnv,
    tool_env: ToolEnv,
}

pub(crate) struct QuestionTransport {
    scope: String,
    providers: Vec<Arc<dyn ProviderAdapter>>,
    pub(crate) sibling_steps: u32,
}

impl QuestionTransport {
    pub(crate) fn note_tool_step(&mut self, metadata: Option<&JsonValue>) -> bool {
        let sibling = metadata.and_then(|m| m.pointer("/antigravity/continuedToolRound")).and_then(JsonValue::as_bool) == Some(true);
        self.sibling_steps += u32::from(sibling);
        sibling
    }

    pub(crate) fn scope_for(&mut self, provider: &Arc<dyn ProviderAdapter>) -> Option<String> {
        if provider.id().as_str() != mixdog_ai::providers::antigravity_cli::PROVIDER_ID {
            return None;
        }
        // A fallback can seat a different adapter after the question has started.
        if !self.providers.iter().any(|seen| Arc::ptr_eq(seen, provider)) {
            self.providers.push(Arc::clone(provider));
        }
        Some(self.scope.clone())
    }
}

impl Drop for QuestionTransport {
    fn drop(&mut self) {
        for provider in &self.providers {
            provider.release_transport_scope(&self.scope);
        }
    }
}

/// An explorer's run as one task of the shared statistics, under an id nobody else has: a call id can come twice. However the
/// run is left, the task is over; only one that `finished` tells its time.
struct Exploration {
    id: String,
    /// Epoch ms.
    finished: Option<i64>,
}

impl Exploration {
    fn begin() -> Self {
        let id = mixdog_ai::registry::accounting::random_uuid();
        mixdog_rt::uses::task_started(&id, None, "");
        Self { id, finished: None }
    }
}

impl Drop for Exploration {
    fn drop(&mut self) {
        mixdog_rt::uses::task_ended(&self.id, self.finished.unwrap_or_default(), self.finished.is_some(), true);
    }
}

impl AgentExplorer {
    /// `env` supplies the clock, jitter, retry wait and decider; `tool_env` the
    /// shared tool plumbing (its thread and cwd are replaced per query).
    pub fn new(host: Arc<dyn ExplorerHost>, env: &RunEnv, tool_env: ToolEnv) -> Self {
        Self { host, env: isolated_env(env), tool_env }
    }

    /// The explorer of a host with no run around it: the process's clock, jitter, retry wait and
    /// decider.
    pub fn standalone(
        host: Arc<dyn ExplorerHost>,
        clock: Arc<dyn crate::env::Clock>,
        jitter: Arc<dyn crate::env::JitterSource>,
        waiter: Arc<dyn crate::env::RetryWait>,
        decider: Arc<dyn mixdog_core_api::domain::retry::RetryDecider>,
        tool_env: ToolEnv,
    ) -> Self {
        Self { host, env: crate::one_shot::isolated(clock, jitter, waiter, decider), tool_env }
    }
}

/// The answer text of the request in flight (for salvage when the deadline cuts it) and the
/// running token and tool-call totals across every send of the explorer.
#[derive(Default)]
struct Streamed {
    text: Mutex<String>,
    usage: Mutex<ExploreUsage>,
}

impl Streamed {
    fn text(&self) -> String {
        self.text.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn usage(&self, duration_ms: u64) -> ExploreUsage {
        let mut usage = *self.usage.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        usage.duration_ms = duration_ms;
        usage
    }
}

impl RunObserver for Streamed {
    fn event(&self, event: RunEvent) {
        match event {
            RunEvent::TextDelta(chunk) => {
                self.text.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push_str(&chunk);
            }
            // The text of a committed turn is in the transcript from here on.
            RunEvent::ToolCalls { .. } | RunEvent::AssistantText { committed: true, .. } => {
                self.text.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
            }
            RunEvent::Usage { usage, delta, .. } => {
                let mut totals = self.usage.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                totals.total_tokens = totals.total_tokens.saturating_add(delta.delta_prompt).saturating_add(usage.output_tokens);
                totals.tool_uses = totals.tool_uses.saturating_add(delta.delta_tool_calls);
            }
            _ => {}
        }
    }

    fn can_retract(&self) -> bool {
        true
    }

    fn retract_text(&self, retraction: TextRetraction) -> Retracted {
        if !retraction.reasoning {
            let mut text = self.text.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let keep = mixdog_js::utf16_len(&text).saturating_sub(retraction.chars);
            *text = mixdog_js::slice_utf16(&text, keep).to_string();
        }
        Retracted::Withdrawn
    }
}

fn blocks_text(content: &JsonValue) -> String {
    match content {
        JsonValue::String(s) => s.clone(),
        JsonValue::Array(blocks) => blocks
            .iter()
            .filter(|b| matches!(b.get("type").and_then(JsonValue::as_str), Some("text" | "output_text")))
            .map(|b| b.get("text").and_then(JsonValue::as_str).unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Visible assistant text inside a provider replay item (Node
/// `replayItemText`): reasoning, thinking and tool items are skipped.
fn replay_item_text(item: &JsonValue) -> String {
    let Some(object) = item.as_object() else { return String::new() };
    let kind = object.get("type").and_then(JsonValue::as_str);
    match kind {
        Some("message") => object.get("content").map(blocks_text).unwrap_or_default(),
        Some("text" | "output_text") => object.get("text").and_then(JsonValue::as_str).unwrap_or("").to_owned(),
        None if object.get("thought") != Some(&JsonValue::Bool(true)) => object.get("text").and_then(JsonValue::as_str).unwrap_or("").to_owned(),
        _ => String::new(),
    }
}

fn replay_text(message: &AgentMessage) -> String {
    message
        .message
        .provider_replay()
        .iter()
        .filter_map(|replay| replay.items.as_array())
        .flatten()
        .map(replay_item_text)
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The assistant text the run wrote after its seed messages (Node
/// `partialHandoffTextFromSession`).
fn handoff_text(transcript: &[AgentMessage]) -> String {
    transcript
        .iter()
        .skip(SEEDED_MESSAGES)
        .filter(|m| m.role() == Role::Assistant)
        .filter_map(|m| {
            let content = content_text(&m.message.content);
            let content = mixdog_js::js_trim(&content);
            let text = if content.is_empty() { mixdog_js::js_trim(&replay_text(m)).to_owned() } else { content.to_owned() };
            (!text.is_empty() && !mixdog_protocol::message_class::is_context_ack_text(&text)).then_some(text)
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn salvage(transcript: &[AgentMessage], streamed: &str) -> String {
    let handoff = handoff_text(transcript);
    [handoff.as_str(), mixdog_js::js_trim(streamed)].into_iter().filter(|t| !mixdog_js::js_trim(t).is_empty()).collect::<Vec<_>>().join("\n\n")
}

fn wrap_up_at_ms(now_ms: i64, remaining: Duration) -> Option<i64> {
    let headroom = EXPLORER_WRAP_UP_HEADROOM.min(remaining / 4);
    let budget = remaining.checked_sub(headroom)?;
    let budget_ms = i64::try_from(budget.as_millis()).ok()?;
    (budget_ms > 0).then(|| now_ms.saturating_add(budget_ms))
}

#[async_trait]
impl ExploreRunner for AgentExplorer {
    async fn prepare(&self) -> Result<(), String> {
        self.host.route().await.map(|_| ())
    }

    async fn explore(&self, run: ExploreRun<'_>) -> Result<ExploreAnswer, ExploreFailure> {
        let route = self.host.route().await.map_err(ExploreFailure::Message)?;
        let prompt = match self.host.system_prompt_template().await {
            Some(template) if !template.trim().is_empty() => render_system_prompt(&template, EXPLORER_MAX_TOOL_ROUNDS),
            _ => system_prompt(),
        };
        let mut system = AgentMessage::user(prompt);
        system.message.role = Role::System;
        let messages = vec![system, AgentMessage::user(run.query)];

        let mut exploration = Exploration::begin();
        let options = request_options(&route, run.thread.as_str(), &exploration.id);
        let mut tool_env = self.tool_env.clone();
        tool_env.thread_id = run.thread.clone();
        tool_env.turn_id = run.turn_id.clone();
        tool_env.cwd = run.cwd.clone();
        let started = Instant::now();
        let remaining = run.deadline.saturating_duration_since(started);
        let mut config = RunConfig::new(tool_env.thread_id.clone(), tool_env.turn_id.clone(), route.model.clone());
        config.options = options;
        config.limits = Some(TurnLimits {
            max_tool_rounds: Some(EXPLORER_MAX_TOOL_ROUNDS),
            wrap_up_at_ms: wrap_up_at_ms(self.env.clock.now_ms(), remaining),
            ..TurnLimits::default()
        });

        let streamed = Arc::new(Streamed::default());
        let mut env = self.env.clone();
        env.observer = streamed.clone();
        env.route = route.fallback;

        // The deadline cuts every explorer of the call, not just this one.
        let token = run.cancel.child_token();
        let fired = Arc::new(AtomicBool::new(false));
        let timer = mixdog_rt::ticker().register(run.deadline, {
            let (fired, token) = (Arc::clone(&fired), token.clone());
            move || {
                fired.store(true, Ordering::SeqCst);
                token.cancel();
            }
        });
        let mut question = Run::new(env, token, route.provider, self.host.tools(), tool_env, config, messages, RunCarry::default());
        question.question_transport =
            Some(QuestionTransport { scope: mixdog_ai::registry::accounting::random_uuid(), providers: Vec::new(), sibling_steps: 0 });
        let outcome = question.run().await;
        timer.cancel();
        let late = fired.load(Ordering::SeqCst);
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        let answer = answer_of(outcome, late, &streamed.text(), streamed.usage(duration_ms), run.cwd);
        if answer.as_ref().is_ok_and(|answer| !answer.late && !answer.text.is_empty()) {
            exploration.finished = Some(self.env.clock.now_ms());
        }
        answer
    }
}

/// Model parameters with the explorer's shared-prefix cache strategy applied when `provider_id` uses explicit breakpoints.
pub fn explorer_model_parameters(provider_id: &str, mut model_parameters: Option<JsonValue>) -> Option<JsonValue> {
    if let Some(strategy) = crate::cache_scope::shared_prefix_strategy(provider_id) {
        let parameters = model_parameters.get_or_insert_with(|| JsonValue::Object(Default::default()));
        if let Some(parameters) = parameters.as_object_mut() {
            parameters.insert("cacheStrategy".to_owned(), strategy);
        }
    }
    model_parameters
}

fn request_options(route: &ExplorerRoute, caller_thread: &str, task: &str) -> mixdog_core_api::domain::provider::RequestOptions {
    let caller = route.owner_session_id.clone().unwrap_or_else(|| caller_thread.to_owned());
    mixdog_core_api::domain::provider::RequestOptions {
        effort: route.effort.clone(),
        fast: route.fast,
        model_parameters: explorer_model_parameters(route.provider.id().as_str(), route.model_parameters.clone()),
        // An agent's session of the caller's, as the ledger keeps any agent it runs.
        usage_session_id: Some(format!("{caller}:{SOURCE_TYPE}")),
        usage_owner_session_id: Some(caller.clone()),
        usage_task_id: Some(task.to_owned()),
        source_type: Some(SOURCE_TYPE.to_owned()),
        parent_session_id: Some(caller),
        prompt_cache_scope: Some(crate::cache_scope::SHARED.to_owned()),
        account_pin: route.account_pin.clone(),
        ..Default::default()
    }
}

static TOOL_PATH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:[A-Za-z]:[/\\])?[A-Za-z0-9_.\-]+(?:[/\\][A-Za-z0-9_.\-]+)+(?::\d+(?:[:-]\d+)*)?").expect("valid tool path regex"));

static CITATION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:[A-Za-z]:[/\\])?(?:[A-Za-z0-9_.\-]+(?:[/\\][A-Za-z0-9_.\-]+)*\.[A-Za-z0-9_]+(?::\d+(?:[:-]\d+)*)?|[A-Za-z0-9_.\-]+(?:[/\\][A-Za-z0-9_.\-]+)*:\d+(?:[:-]\d+)*)")
        .expect("valid citation regex")
});

fn split_line_suffix(token: &str) -> (&str, &str) {
    // Skip drive-letter colons (`C:/...`); line suffixes always start with `:` followed by a digit.
    let bytes = token.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b':' && bytes.get(idx + 1).is_some_and(u8::is_ascii_digit) {
            return (&token[..idx], &token[idx..]);
        }
    }
    (token, "")
}

fn normalize_tool_path(raw: &str, cwd_prefix: &str) -> Option<String> {
    let (path, _) = split_line_suffix(raw.trim());
    let mut norm = path.replace('\\', "/");
    if !cwd_prefix.is_empty() {
        if let Some(rest) = norm.strip_prefix(cwd_prefix) {
            norm = rest.to_owned();
        } else if cfg!(windows) && norm.len() > cwd_prefix.len() && norm.as_bytes()[..cwd_prefix.len()].eq_ignore_ascii_case(cwd_prefix.as_bytes()) {
            // Bytes equal up to ASCII case: the prefix ends on a character boundary of `norm` too.
            norm = norm[cwd_prefix.len()..].to_owned();
        }
    }
    while let Some(rest) = norm.strip_prefix("./") {
        norm = rest.to_owned();
    }
    if norm.contains('/') && !norm.starts_with("//") { Some(norm) } else { None }
}

fn collect_arg_paths(value: &JsonValue, cwd_prefix: &str, out: &mut BTreeSet<String>) {
    match value {
        JsonValue::String(s) => {
            if let Some(path) = normalize_tool_path(s, cwd_prefix) {
                out.insert(path);
            }
        }
        JsonValue::Array(items) => {
            for item in items {
                collect_arg_paths(item, cwd_prefix, out);
            }
        }
        JsonValue::Object(map) => {
            if let Some(v) = map.get("file_path") {
                collect_arg_paths(v, cwd_prefix, out);
            }
        }
        _ => {}
    }
}

fn collect_tool_paths(transcript: &[AgentMessage], cwd: &AbsPath) -> BTreeSet<String> {
    let mut cwd_prefix = cwd.as_path().to_string_lossy().replace('\\', "/");
    if !cwd_prefix.ends_with('/') {
        cwd_prefix.push('/');
    }
    let mut paths = BTreeSet::new();
    let mut ok_calls = HashSet::new();
    for msg in transcript.iter().skip(SEEDED_MESSAGES) {
        if msg.role() != Role::Tool || msg.tool_kind == Some(ToolKind::Error) {
            continue;
        }
        if let Some(id) = msg.message.tool_call_id.as_deref() {
            ok_calls.insert(id);
        }
        let body = content_text(&msg.message.content);
        for m in TOOL_PATH_RE.find_iter(&body) {
            if body[..m.start()].ends_with("://") {
                continue;
            }
            if let Some(path) = normalize_tool_path(m.as_str(), &cwd_prefix) {
                paths.insert(path);
            }
        }
    }
    for msg in transcript.iter().skip(SEEDED_MESSAGES) {
        if msg.role() != Role::Assistant {
            continue;
        }
        for call in &msg.message.tool_calls {
            if !ok_calls.contains(call.id.as_str()) {
                continue;
            }
            if let Some(args) = call.arguments.as_object() {
                for key in ["file_path", "path", "files"] {
                    if let Some(v) = args.get(key) {
                        collect_arg_paths(v, &cwd_prefix, &mut paths);
                    }
                }
            }
        }
    }
    paths
}

fn unique_suffix_match<'a>(suffix: &str, tool_paths: &'a BTreeSet<String>) -> Option<&'a str> {
    if tool_paths.contains(suffix) {
        return None;
    }
    let mut found: Option<&str> = None;
    for candidate in tool_paths {
        if candidate.len() > suffix.len() && candidate.ends_with(suffix) && candidate.as_bytes()[candidate.len() - suffix.len() - 1] == b'/' {
            if found.is_some() {
                return None;
            }
            found = Some(candidate.as_str());
        }
    }
    found
}

fn expand_suffix_paths(text: &str, tool_paths: &BTreeSet<String>) -> String {
    if tool_paths.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for m in CITATION_RE.find_iter(text) {
        if text[..m.start()].ends_with("://") {
            continue;
        }
        let (raw_path, loc) = split_line_suffix(m.as_str());
        let mut norm = raw_path.replace('\\', "/");
        while let Some(rest) = norm.strip_prefix("./") {
            norm = rest.to_owned();
        }
        if let Some(expanded) = unique_suffix_match(&norm, tool_paths) {
            out.push_str(&text[last..m.start()]);
            out.push_str(expanded);
            out.push_str(loc);
            last = m.end();
        }
    }
    out.push_str(&text[last..]);
    out
}

fn answer_of(outcome: Result<RunOutput, RunFailure>, late: bool, streamed: &str, usage: ExploreUsage, cwd: &AbsPath) -> Result<ExploreAnswer, ExploreFailure> {
    let (text, transcript) = match outcome {
        Ok(output) => {
            let content = mixdog_js::js_trim(&output.response.content);
            let text = if content.is_empty() { salvage(&output.transcript, streamed) } else { content.to_owned() };
            (text, output.transcript)
        }
        Err(failure) if late => (salvage(&failure.transcript, streamed), failure.transcript),
        Err(failure) => return Err(ExploreFailure::Message(failure.error.to_string())),
    };
    if text.is_empty() {
        return if late { Err(ExploreFailure::TimedOut) } else { Ok(ExploreAnswer { text, late, usage }) };
    }
    let text = expand_suffix_paths(&text, &collect_tool_paths(&transcript, cwd));
    Ok(ExploreAnswer { text, late, usage })
}

#[cfg(test)]
mod tests {
    use super::normalize_tool_path;

    #[test]
    fn a_path_whose_prefix_length_falls_inside_a_character_is_kept_whole() {
        // Byte 7 of "가나다/x.rs" is the middle of '다'.
        assert_eq!(normalize_tool_path("가나다/x.rs", "c:/a/b/"), Some("가나다/x.rs".to_owned()));
    }
}
