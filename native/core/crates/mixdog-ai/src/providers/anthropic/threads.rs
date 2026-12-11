//! Anthropic message threads (delta sending), `anthropic-message-threads.mjs` of Node. The request the codec
//! builds goes on the wire as one of:
//! - create: the full request plus `thread: {type: "create"}`;
//! - continue: only the messages after the server-held conversation, plus
//!   `thread: {type: "continue", previous_message_id}`, with `system` and `tools` left out (the thread keeps
//!   the create-time values);
//! - none: the unchanged full request.
//!
//! Per conversation (the session id, per provider) the store keeps only ids and digests: the latest stored
//! response id, a fingerprint of the create-only and fixed fields, the account, the digest of the exact wire
//! message prefix the server holds and the digest of the stored response's complete content. A send continues
//! only when its own full wire messages are that prefix followed by a message whose content is exactly the
//! stored response, nothing fixed changed and the thread is younger than [`CONTINUE_MAX_AGE_MS`]; everything
//! else creates. Compaction, rewind, edits, model/account/system/tool/cache-strategy changes therefore fall
//! back to a create by construction.
//!
//! A send that threads owns its conversation until the next send takes it: the stored state is consumed when
//! the send begins and written back only by that owner, only while the conversation was not torn down since
//! ([`Threads::forget`]), and only for a response that reached `message_stop` with a normal stop. Anything
//! else leaves "unknown" and the next turn creates. A second send on a conversation whose owner is still in
//! flight goes unthreaded.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;
use std::time::Instant;

use futures::future::Either;
use futures::future::select;
use mixdog_protocol::ProviderId;
use mixdog_rt::TaskClass;
use regex::Regex;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use super::decoder::AnthropicDecoder;
use super::decoder::ReceiptSnapshot;
use super::decoder::Shared as SharedDecoder;
use crate::transport::http::BodyStream;

pub const MESSAGE_THREADS_BETA: &str = "message-threads-2026-08-12";

/// The API expires a thread 5 minutes after its latest stored response; a continue older than this margin is
/// skipped for a direct create.
pub const CONTINUE_MAX_AGE_MS: u64 = 270_000;

/// How long a threaded stream that ended on an early terminal frame (a `tool_use` `message_delta`) is read on
/// in the background for the `message_stop` that confirms storage. The turn itself is not held for it.
pub const MESSAGE_STOP_WAIT_MS: u64 = 5_000;

/// The request-wide limit on `cache_control` breakpoints with `thread` set.
const MAX_BREAKPOINTS: usize = 4;

const NORMAL_STOPS: [&str; 5] = ["end_turn", "tool_use", "stop_sequence", "pause_turn", "max_tokens"];
const REPLAY_CODES: [&str; 4] = ["thread_not_found", "thread_already_continued", "thread_continue_in_flight", "thread_fingerprint_mismatch"];
/// `thread_unsupported_request` values that are organization settings: no request of this account can be threaded.
const ACCOUNT_UNSUPPORTED: [&str; 2] = ["hipaa", "inference_hooks"];

/// An uncoded refusal that names the `thread` parameter or the beta itself.
static EXPLICIT_THREAD_REJECTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r#"(?i){MESSAGE_THREADS_BETA}|(?:^|[^\w-])thread(?:[`'"]|\s*:|\.(?:type|previous_message_id)\b|\s+(?:parameter|field)\b)"#))
        .expect("a valid pattern")
});

fn sha(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// `threadsSupportModel`: the models the feature documents, as family floors (`claude_floors::MESSAGE_THREADS`).
pub fn supports_model(model: &str) -> bool {
    crate::claude_floors::threads_support_model(model)
}

/// `threadAccountKey`: the account a thread belongs to, as an opaque hash.
pub fn account_key(provider: &str, parts: &[&str]) -> String {
    let mut all = vec![provider];
    all.extend_from_slice(parts);
    sha(&all.join("\u{0}"))
}

// What the server holds, as digests

fn without_block_marker(block: &Value) -> Value {
    match block {
        Value::Object(map) if map.contains_key("cache_control") => {
            let mut bare = map.clone();
            bare.shift_remove("cache_control");
            Value::Object(bare)
        }
        other => other.clone(),
    }
}

/// A message's content blocks without their breakpoints. A breakpoint is the `cache_control` property of a
/// content block itself, or of a block inside a `tool_result`'s content list; everything else is kept byte for
/// byte. A string content is one text block on the wire, so both compare equal.
fn blocks_without_breakpoints(content: &Value) -> Value {
    let blocks = match content {
        Value::String(text) if !text.is_empty() => json!([{ "type": "text", "text": text }]),
        other => other.clone(),
    };
    let Value::Array(items) = blocks else { return blocks };
    Value::Array(
        items
            .iter()
            .map(|block| {
                let mut bare = without_block_marker(block);
                if bare["type"] == "tool_result"
                    && let Some(Value::Array(inner)) = bare.get("content").cloned()
                {
                    bare["content"] = Value::Array(inner.iter().map(without_block_marker).collect());
                }
                bare
            })
            .collect(),
    )
}

/// One wire message as the server stores it, minus breakpoints.
fn message_key(message: &Value) -> String {
    let mut keyed = message.as_object().cloned().unwrap_or_default();
    if let Some(content) = message.get("content") {
        keyed.insert("content".into(), blocks_without_breakpoints(content));
    }
    Value::Object(keyed).to_string()
}

fn update_prefix_hash(hash: &mut Sha256, messages: &[Value]) {
    for message in messages {
        hash.update(message_key(message).as_bytes());
        hash.update(b"\n");
    }
}

fn finish_hex(hash: Sha256) -> String {
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn prefix_hash(messages: &[Value], count: usize) -> String {
    let mut hash = Sha256::new();
    update_prefix_hash(&mut hash, &messages[..count]);
    finish_hex(hash)
}

/// A streamed `tool_use` names its caller; `{type: "direct"}` is what a request block without one means, so it
/// is dropped. Any other caller stays and cannot match a transcript block.
fn request_form(block: &Value) -> Value {
    let direct = block["type"] == "tool_use" && block["caller"]["type"] == "direct" && block["caller"].as_object().is_some_and(|c| c.len() == 1);
    if !direct {
        return block.clone();
    }
    let mut rest = block.as_object().cloned().unwrap_or_default();
    rest.shift_remove("caller");
    Value::Object(rest)
}

/// Digest of an assistant message's complete content: every block with every field, minus breakpoints. The
/// streamed response and the transcript's lowered copy of it digest equal only when the next request would
/// replay exactly what the API stored.
pub fn response_digest(content: &Value) -> String {
    match blocks_without_breakpoints(content) {
        Value::Array(blocks) => sha(&mixdog_js::json_stringify_sorted(&Value::Array(blocks.iter().map(request_form).collect()))),
        _ => String::new(),
    }
}

/// Count `cache_control` markers on a block / block list (incl. `tool_result` content).
fn count_controls(value: &Value) -> usize {
    match value {
        Value::Array(items) => items.iter().map(count_controls).sum(),
        Value::Object(map) => usize::from(map.get("cache_control").is_some_and(truthy)) + map.get("content").filter(|c| c.is_array()).map_or(0, count_controls),
        _ => 0,
    }
}

fn truthy(value: &Value) -> bool {
    !matches!(value, Value::Null | Value::Bool(false)) && value.as_str() != Some("") && value.as_f64() != Some(0.0)
}

// The store

#[derive(Clone)]
struct State {
    account: String,
    fingerprint: String,
    prefix_count: usize,
    prefix_hash: String,
    response_id: String,
    response_digest: String,
    stop_reason: String,
    stored_at: u64,
    from_replay: bool,
}

struct Record {
    token: u64,
    in_flight: bool,
    state: Option<State>,
    disabled_account: Option<String>,
    /// The send (`send_group`) whose stream was cut mid-way: its next attempt is the same plan again.
    retry: Option<Retry>,
}

/// What Node's one `send` keeps across its mid-stream attempts: the plan is the same object each time. A dropped
/// continue is resent once as it was, after that it replays as a create; a replay stays a replay.
#[derive(Clone)]
struct Retry {
    group: String,
    /// The state the cut continue started from.
    prior: Option<State>,
    /// How many continues of this send were cut.
    resends: u32,
    replayed: bool,
}

/// Cut continues that are resent as they were before the next attempt replays (`attemptIndex >= 2`).
const RESENDS_BEFORE_REPLAY: u32 = 2;

#[derive(Default)]
struct Generation {
    id: u64,
    records: HashMap<String, Record>,
}

#[derive(Default)]
struct Account {
    confirmed: bool,
    disabled: bool,
    logged: bool,
}

#[derive(Default)]
struct Inner {
    next: u64,
    forget_seq: u64,
    scopes: HashMap<String, Generation>,
    accounts: HashMap<String, Account>,
}

/// Every conversation's thread state of the process. The scope map's entry is the conversation's generation:
/// tearing it down drops it, so a send planned before the teardown can no longer write into the new one.
#[derive(Default)]
pub struct Threads {
    inner: Mutex<Inner>,
}

static PROCESS: LazyLock<Arc<Threads>> = LazyLock::new(Arc::default);

/// The process-wide store (Node's module-level maps).
pub fn process() -> &'static Arc<Threads> {
    &PROCESS
}

/// The process store as a new process has it.
#[cfg(any(test, feature = "test-support"))]
pub fn reset_process() {
    *PROCESS.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Inner::default();
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    None,
    Create,
    Continue,
}

/// A resend directive after a rejected threaded request (`opts._anthropicThread`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Directive {
    pub force: Force,
    pub replay: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Force {
    Create,
    None,
}

/// What a plan needs to know about the send.
pub struct PlanInput<'a> {
    pub provider: &'a str,
    pub scope: &'a str,
    /// The full request body the codec built (a JSON object).
    pub body: &'a Value,
    /// The beta names it sends.
    pub betas: &'a [String],
    pub account: &'a str,
    /// The resolved per-layer cache TTLs, as the fingerprint takes them.
    pub cache_ttls: &'a str,
    pub now: u64,
    pub directive: Option<Directive>,
    /// The logical send this attempt belongs to (`RequestOptions.send_group`); the attempts of a send share a plan.
    pub send_group: Option<&'a str>,
}

/// Hash of every create-only and fixed field, the beta set and the per-layer cache TTLs.
fn fingerprint(body: &Value, betas: &[String], cache_ttls: &str) -> String {
    let field = |name: &str| body.get(name).cloned().unwrap_or(Value::Null);
    let mcp = match body.get("mcp_servers") {
        Some(Value::Array(servers)) => Value::Array(
            servers
                .iter()
                .map(|server| match server {
                    Value::Object(map) => {
                        let mut rest = map.clone();
                        rest.shift_remove("authorization_token");
                        Value::Object(rest)
                    }
                    other => other.clone(),
                })
                .collect(),
        ),
        Some(other) => other.clone(),
        None => Value::Null,
    };
    let mut names: Vec<&str> = betas.iter().map(String::as_str).collect();
    names.sort_unstable();
    names.dedup();
    sha(&json!({
        "model": field("model"),
        "system": field("system"),
        "tools": field("tools"),
        "tool_choice": field("tool_choice"),
        "thinking": field("thinking"),
        "mcp_servers": mcp,
        "context_management": field("context_management"),
        "output_config": field("output_config"),
        "container_skills": body.get("container").and_then(|c| c.get("skills")).cloned().unwrap_or(Value::Null),
        "cache_control": field("cache_control"),
        "fallbacks": body.get("fallbacks").is_some(),
        "betas": names,
        "cacheTtls": cache_ttls,
    })
    .to_string())
}

/// Why a continue is not possible for `messages` (`None` when it is), along with the in-progress SHA-256
/// state over `messages[..n]` when computed so the caller can extend it instead of rehashing the prefix.
fn continue_blocker(state: Option<&State>, account: &str, fingerprint: &str, messages: &[Value], now: u64) -> (Option<&'static str>, Option<(usize, Sha256)>) {
    let Some(state) = state.filter(|s| !s.response_id.is_empty()) else { return (Some("no-thread"), None) };
    if state.account != account {
        return (Some("account"), None);
    }
    if state.fingerprint != fingerprint {
        return (Some("fingerprint"), None);
    }
    if now.saturating_sub(state.stored_at) > CONTINUE_MAX_AGE_MS {
        return (Some("expired"), None);
    }
    let n = state.prefix_count;
    if messages.len() <= n {
        return (Some("prefix"), None);
    }
    let mut hash = Sha256::new();
    update_prefix_hash(&mut hash, &messages[..n]);
    if finish_hex(hash.clone()) != state.prefix_hash {
        return (Some("prefix"), Some((n, hash)));
    }
    let stored = &messages[n];
    if stored["role"] != "assistant" || response_digest(&stored["content"]) != state.response_digest {
        return (Some("response"), Some((n, hash)));
    }
    let delta = messages.len() - n - 1;
    // A paused turn resumes with no messages and takes no new user turn; any other stop needs new messages.
    let bad = if state.stop_reason == "pause_turn" { delta != 0 } else { delta == 0 };
    (bad.then_some("delta"), Some((n, hash)))
}

fn object(body: &Value) -> Map<String, Value> {
    body.as_object().cloned().unwrap_or_default()
}

fn create_body(body: &Value) -> Value {
    let mut wire = object(body);
    wire.insert("thread".into(), json!({ "type": "create" }));
    Value::Object(wire)
}

/// A cut continue replayed in place (`toCreate`): the wire keeps the continue's key order, `messages` and `thread`
/// are overwritten where they stand and `system` and `tools` come back after them.
fn replay_body(body: &Value) -> Value {
    let mut wire = Map::new();
    if let Some(full) = body.as_object() {
        for (key, value) in full {
            if !matches!(key.as_str(), "messages" | "system" | "tools") {
                wire.insert(key.clone(), value.clone());
            }
        }
        wire.insert("messages".into(), full.get("messages").cloned().unwrap_or_else(|| Value::Array(Vec::new())));
        wire.insert("thread".into(), json!({ "type": "create" }));
        for key in ["system", "tools"] {
            if let Some(value) = full.get(key) {
                wire.insert(key.into(), value.clone());
            }
        }
    } else {
        wire.insert("messages".into(), Value::Array(Vec::new()));
        wire.insert("thread".into(), json!({ "type": "create" }));
    }
    Value::Object(wire)
}

fn continue_body(body: &Value, state: &State) -> Value {
    let mut wire = Map::new();
    let mut delta = Vec::new();
    if let Some(full) = body.as_object() {
        for (key, value) in full {
            if !matches!(key.as_str(), "messages" | "system" | "tools") {
                wire.insert(key.clone(), value.clone());
            }
        }
        if let Some(all) = full.get("messages").and_then(Value::as_array) {
            delta = all[state.prefix_count + 1..].to_vec();
        }
    }
    wire.insert("messages".into(), Value::Array(delta));
    wire.insert("thread".into(), json!({ "type": "continue", "previous_message_id": state.response_id }));
    Value::Object(wire)
}

/// Breakpoints a request with `thread` carries: on a continue the create-time system/tools breakpoints count
/// again; stored messages do not.
fn breakpoint_count(wire: &Value, create: &Value) -> usize {
    usize::from(wire.get("cache_control").is_some_and(truthy))
        + create.get("system").map_or(0, count_controls)
        + create.get("tools").map_or(0, count_controls)
        + wire.get("messages").map_or(0, count_controls)
}

fn map_breakpoint_count(body: &Map<String, Value>) -> usize {
    usize::from(body.get("cache_control").is_some_and(truthy))
        + body.get("system").map_or(0, count_controls)
        + body.get("tools").map_or(0, count_controls)
        + body.get("messages").map_or(0, count_controls)
}

/// Applies the create form directly to an already-built JSON body map, returning the updated beta names, or `None`
/// when the request carries more breakpoints than a thread allows (leaving `body` unchanged).
pub fn create_form_map(body: &mut Map<String, Value>, betas: &[String]) -> Option<Vec<String>> {
    if map_breakpoint_count(body) > MAX_BREAKPOINTS {
        return None;
    }
    body.insert("thread".into(), json!({ "type": "create" }));
    Some(with_beta(betas))
}

/// The create form of `body` and its beta names, or `None` when that request carries more breakpoints than a
/// thread allows (it goes unthreaded). What a first send of the conversation puts on the wire.
#[allow(dead_code)]
pub fn create_form(body: &Value, betas: &[String]) -> Option<(Value, Vec<String>)> {
    if breakpoint_count(body, body) > MAX_BREAKPOINTS {
        return None;
    }
    Some((create_body(body), with_beta(betas)))
}

fn with_beta(betas: &[String]) -> Vec<String> {
    let mut all = betas.to_vec();
    if !all.iter().any(|b| b == MESSAGE_THREADS_BETA) {
        all.push(MESSAGE_THREADS_BETA.to_owned());
    }
    all
}

fn log_once(inner: &mut Inner, account: &str, line: &str) {
    let record = inner.accounts.entry(account.to_owned()).or_default();
    if record.logged {
        return;
    }
    record.logged = true;
    if std::env::var_os("MIXDOG_QUIET_PROVIDER_LOG").is_none() {
        mixdog_rt::node_stderr!("[anthropic-threads] {line}");
    }
}

/// The thread error fields of an Anthropic error body.
fn error_details(error_body: &str) -> (String, Vec<String>, String) {
    let parsed: Value = serde_json::from_str(error_body).unwrap_or(Value::Null);
    let error = if parsed.get("error").is_some_and(Value::is_object) { parsed["error"].clone() } else { parsed.clone() };
    let details = error.get("details").cloned().unwrap_or(Value::Null);
    let code = details["error_code"].as_str().unwrap_or_default().to_owned();
    let unsupported =
        details["unsupported"].as_array().map(|all| all.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)).collect()).unwrap_or_default();
    let message = error["message"].as_str().filter(|m| !m.is_empty()).map_or_else(|| error_body.to_owned(), str::to_owned);
    (code, unsupported, message)
}

impl Threads {
    /// The wire plan for one send.
    pub fn plan(self: &Arc<Self>, input: PlanInput<'_>) -> Plan {
        self.plan_impl(input, || {})
    }

    /// Lock-minimal two-phase planning: Phase 1 snapshots small state under the mutex, hashing and wire body
    /// construction run lock-free so concurrent sessions never serialize, and Phase 2 re-validates single-flight
    /// and generation invariants before claiming the conversation.
    fn plan_impl(self: &Arc<Self>, input: PlanInput<'_>, between_phases: impl FnOnce()) -> Plan {
        if input.directive.is_some_and(|d| d.force == Force::None) {
            return Plan::unthreaded(input.body, input.betas);
        }

        // Phase 1: short lock to inspect disabled/in-flight flags and snapshot the small Retry/State handles.
        let snapshot = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if inner.accounts.get(input.account).is_some_and(|a| a.disabled) {
                None
            } else {
                let generation = inner.scopes.get(input.scope);
                let record = generation.and_then(|g| g.records.get(input.provider));
                if record.is_some_and(|r| r.disabled_account.as_deref() == Some(input.account) || r.in_flight) {
                    None
                } else {
                    // The attempt after a cut stream of the same send continues that send's plan; any other send
                    // starts afresh (the previous id was consumed by the cut one).
                    let retry = record.and_then(|r| r.retry.clone()).filter(|r| input.send_group == Some(r.group.as_str()));
                    let prior = match &retry {
                        Some(retry) => retry.prior.clone(),
                        None => record.and_then(|r| r.state.clone()),
                    };
                    Some((generation.map(|g| g.id), record.map(|r| r.token), inner.forget_seq, retry, prior))
                }
            }
        };
        let Some((prior_generation, prior_token, prior_forget_seq, retry, prior)) = snapshot else {
            return Plan::unthreaded(input.body, input.betas);
        };

        // Lock-free phase: compute fingerprint, continue check, delta/create wire body, and full prefix hash.
        let betas = with_beta(input.betas);
        let fingerprint = fingerprint(input.body, &betas, input.cache_ttls);
        let messages: &[Value] = input.body.get("messages").and_then(Value::as_array).map_or(&[], Vec::as_slice);
        let mut mode = Mode::Create;
        let mut replayed = retry.as_ref().is_some_and(|r| r.replayed);
        let resends = retry.as_ref().map_or(0, |r| r.resends);
        let (blocker, prefix_state) = if input.directive.is_some_and(|d| d.force == Force::Create) {
            (Some("forced"), None)
        } else {
            // The attempt after a cut stream is checked like any send: its messages may have been rebuilt (a
            // compaction between the attempts) and no longer extend what the stored response followed.
            continue_blocker(prior.as_ref(), input.account, &fingerprint, messages, input.now)
        };
        let mut wire = None;
        if let (None, Some(state)) = (blocker, prior.as_ref()) {
            if resends >= RESENDS_BEFORE_REPLAY {
                replayed = true;
                wire = Some(replay_body(input.body));
            } else {
                let candidate = continue_body(input.body, state);
                if breakpoint_count(&candidate, input.body) <= MAX_BREAKPOINTS {
                    mode = Mode::Continue;
                    wire = Some(candidate);
                }
            }
        }
        let wire = match wire {
            Some(wire) => {
                if mode == Mode::Create && breakpoint_count(&wire, input.body) > MAX_BREAKPOINTS {
                    return Plan::unthreaded(input.body, input.betas);
                }
                wire
            }
            None => {
                if breakpoint_count(input.body, input.body) > MAX_BREAKPOINTS {
                    return Plan::unthreaded(input.body, input.betas);
                }
                create_body(input.body)
            }
        };
        let prefix_count = messages.len();
        let full_prefix_hash = match prefix_state {
            Some((hashed, mut hash)) => {
                update_prefix_hash(&mut hash, &messages[hashed..]);
                finish_hex(hash)
            }
            None => prefix_hash(messages, prefix_count),
        };

        between_phases();

        // Phase 2: short lock to re-verify account/scope invariants and atomically claim the conversation.
        let claimed = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let disabled = inner.accounts.get(input.account).is_some_and(|a| a.disabled);
            let current_generation = inner.scopes.get(input.scope).map(|g| g.id);
            let current_record = inner.scopes.get(input.scope).and_then(|g| g.records.get(input.provider));
            let raced = disabled
                || current_record.is_some_and(|r| r.disabled_account.as_deref() == Some(input.account) || r.in_flight)
                || current_record.map(|r| r.token) != prior_token
                || match prior_generation {
                    Some(gen_id) => current_generation != Some(gen_id),
                    None => inner.forget_seq != prior_forget_seq,
                };
            if raced {
                None
            } else {
                // Take the conversation: the previous id is consumed (or abandoned) by this send either way, and only
                // this send may store the next one.
                inner.next += 1;
                let token = inner.next;
                let generation_id = inner.next;
                let generation = inner.scopes.entry(input.scope.to_owned()).or_insert_with(|| Generation { id: generation_id, records: HashMap::new() });
                let generation_id = generation.id;
                let displaced =
                    generation.records.insert(input.provider.to_owned(), Record { token, in_flight: true, state: None, disabled_account: None, retry: None });
                Some((generation_id, token, displaced))
            }
        };
        let Some((generation_id, token, displaced)) = claimed else {
            return Plan::unthreaded(input.body, input.betas);
        };

        let replay = replayed || input.directive.is_some_and(|d| d.replay);
        let carried = if mode == Mode::Continue || retry.is_some() { prior.clone() } else { None };
        let after_replay = mode == Mode::Continue && prior.as_ref().is_some_and(|s| s.from_replay);
        let claim = Claim {
            threads: Arc::clone(self),
            scope: input.scope.to_owned(),
            provider: input.provider.to_owned(),
            model: input.body["model"].as_str().unwrap_or_default().to_owned(),
            generation: generation_id,
            token,
            account: input.account.to_owned(),
            fingerprint,
            prefix_count,
            prefix_hash: full_prefix_hash,
            replay,
            mode,
            carried,
            resends,
            group: input.send_group.map(str::to_owned),
        };
        Plan { mode, body: wire, betas, blocker, after_replay, directive: input.directive, session: Some(ThreadSession::new(claim)), displaced }
    }

    /// Drops every thread record of a conversation scope (a new generation): the session closed, was deleted,
    /// or its transport scope was disposed of.
    pub fn forget(&self, scope: &str) {
        if scope.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.forget_seq = inner.forget_seq.wrapping_add(1);
        inner.scopes.remove(scope);
    }

    #[cfg(test)]
    pub(super) fn has_scope(&self, scope: &str) -> bool {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).scopes.contains_key(scope)
    }
}

/// One send's hold on its conversation.
#[derive(Clone)]
struct Claim {
    threads: Arc<Threads>,
    scope: String,
    provider: String,
    /// The request body's model, which a rejection may switch threads off for (`disableModel`).
    model: String,
    generation: u64,
    token: u64,
    account: String,
    fingerprint: String,
    prefix_count: usize,
    prefix_hash: String,
    replay: bool,
    mode: Mode,
    /// The state a cut attempt hands to the next one of the send (see [`Retry`]).
    carried: Option<State>,
    resends: u32,
    group: Option<String>,
}

impl Claim {
    /// The stream was cut after it began: the send's next attempt is this plan again.
    fn abandon(&self) {
        let mut inner = self.threads.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(group) = self.group.clone() else { return };
        let Some(record) = self.owned(&mut inner) else { return };
        if self.mode == Mode::Continue || self.replay {
            let resends = self.resends + u32::from(self.mode == Mode::Continue);
            record.retry = Some(Retry { group, prior: self.carried.clone(), resends, replayed: self.replay });
        }
    }

    /// The conversation's record while this send still owns it.
    fn owned<'a>(&self, inner: &'a mut Inner) -> Option<&'a mut Record> {
        let generation = inner.scopes.get_mut(&self.scope).filter(|g| g.id == self.generation)?;
        generation.records.get_mut(&self.provider).filter(|r| r.token == self.token)
    }

    fn settle(&self) {
        let mut inner = self.threads.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(record) = self.owned(&mut inner) {
            record.in_flight = false;
        }
    }

    /// Records the streamed response the API confirmed storing.
    fn commit(&self, receipt: &ReceiptSnapshot) {
        let Some(stop) = stored_stop(receipt) else { return };
        let mut inner = self.threads.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if self.owned(&mut inner).is_none() {
            return;
        }
        inner.accounts.entry(self.account.clone()).or_default().confirmed = true;
        let state = State {
            account: self.account.clone(),
            fingerprint: self.fingerprint.clone(),
            prefix_count: self.prefix_count,
            prefix_hash: self.prefix_hash.clone(),
            response_id: receipt.id.clone(),
            response_digest: response_digest(&Value::Array(receipt.blocks.clone())),
            stop_reason: stop.to_owned(),
            stored_at: receipt.stopped_at,
            from_replay: self.replay,
        };
        if let Some(record) = self.owned(&mut inner) {
            record.state = Some(state);
        }
    }
}

/// The wire plan of one send: what goes out, the beta names it sends, and the hold on the conversation.
pub struct Plan {
    pub mode: Mode,
    pub body: Value,
    pub betas: Vec<String>,
    /// Why a continue was not possible (`None` for a continue and for an unthreaded send).
    pub blocker: Option<&'static str>,
    after_replay: bool,
    directive: Option<Directive>,
    session: Option<ThreadSession>,
    /// The conversation's record this plan took the place of.
    displaced: Option<Record>,
}

impl Plan {
    fn unthreaded(body: &Value, betas: &[String]) -> Self {
        Self {
            mode: Mode::None,
            body: body.clone(),
            betas: betas.to_vec(),
            blocker: None,
            after_replay: false,
            directive: None,
            session: None,
            displaced: None,
        }
    }

    /// The planned write was refused before any byte left: the conversation is as it was before this plan, so the write
    /// that follows continues the stored response this one would have.
    pub fn unsent(mut self) {
        let Some(session) = self.session.take() else { return };
        let claim = &session.claim;
        let mut inner = claim.threads.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if claim.owned(&mut inner).is_none() {
            return;
        }
        let Some(generation) = inner.scopes.get_mut(&claim.scope) else { return };
        match self.displaced.take() {
            Some(record) => {
                generation.records.insert(claim.provider.clone(), record);
            }
            None => {
                generation.records.remove(&claim.provider);
                if generation.records.is_empty() {
                    inner.scopes.remove(&claim.scope);
                }
            }
        }
    }

    /// The send's session: it feeds on the response stream, settles the conversation when dropped and records
    /// the stored response. `None` for an unthreaded send.
    pub fn take_session(&mut self) -> Option<ThreadSession> {
        self.session.take()
    }

    /// The resend directive for a rejected threaded request, or `None` when the rejection is not about threads.
    pub fn classify(&self, status: u16, error_body: &str) -> Option<Directive> {
        if self.mode == Mode::None {
            return None;
        }
        let claim = self.session.as_ref().map(|s| s.claim.clone())?;
        let (code, unsupported, message) = error_details(error_body);
        let force_none = Some(Directive { force: Force::None, replay: false });
        let mut inner = claim.threads.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let disable_conversation = |inner: &mut Inner| {
            if let Some(record) = claim.owned(inner) {
                record.disabled_account = Some(claim.account.clone());
            }
        };
        // `disableModel`: no later request of this model on this route is threaded in this process.
        let disable_model = || crate::claude_floors::mark_unsupported(crate::claude_floors::Feature::MessageThreads, &claim.provider, &claim.model);
        if code == "thread_unsupported_request" {
            if unsupported.iter().any(|value| ACCOUNT_UNSUPPORTED.contains(&value.as_str())) {
                inner.accounts.entry(claim.account.clone()).or_default().disabled = true;
                log_once(&mut inner, &claim.account, &format!("threads unavailable for this account ({}); sending unthreaded", unsupported.join(",")));
            } else if unsupported.is_empty() || unsupported.iter().any(|value| value == "model") {
                // Nothing of the request named (or the model itself): the model does not take threads.
                disable_model();
            } else {
                disable_conversation(&mut inner);
            }
            return force_none;
        }
        if REPLAY_CODES.contains(&code.as_str()) {
            // A continue that still cannot be served right after a replay: the API may be unable to store this
            // conversation.
            if code == "thread_not_found" && self.after_replay {
                disable_conversation(&mut inner);
                return force_none;
            }
            if self.mode != Mode::Continue || self.directive.is_some_and(|d| d.replay) {
                return force_none;
            }
            return Some(Directive { force: Force::Create, replay: true });
        }
        if code.starts_with("thread_") {
            return force_none;
        }
        // An uncoded refusal that names the thread parameter or the beta itself (a route that does not take
        // threads). The first one for an account turns threads off for it in this process. Any other error is
        // not about threads.
        if matches!(status, 400 | 403 | 422) && EXPLICIT_THREAD_REJECTION.is_match(&message) {
            if !inner.accounts.entry(claim.account.clone()).or_default().confirmed {
                inner.accounts.entry(claim.account.clone()).or_default().disabled = true;
                log_once(&mut inner, &claim.account, &format!("threads rejected for this account (HTTP {status}); sending unthreaded from now on"));
            } else {
                // Once the account has threaded, it is this model that does not take them.
                disable_model();
            }
            return force_none;
        }
        None
    }
}

// The streamed response as the API stores it

/// The stop reason when the API stored this response: `message_stop` arrived, the stop was a normal one, no
/// tool call was cut by `max_tokens`, no fallback model wrote it, and every block was recorded completely.
fn stored_stop(receipt: &ReceiptSnapshot) -> Option<&str> {
    if receipt.id.is_empty() || receipt.stopped_at == 0 || receipt.opaque {
        return None;
    }
    let stop = receipt.stop.as_deref().filter(|s| NORMAL_STOPS.contains(s))?;
    let tool_call = receipt.blocks.iter().any(|b| b["type"] == "tool_use" || b["type"] == "server_tool_use");
    if stop == "max_tokens" && tool_call {
        return None;
    }
    if receipt.blocks.iter().any(|b| b["type"] == "fallback") || receipt.fallback_iteration {
        return None;
    }
    Some(stop)
}

/// A threaded send, seen from its stream: shares the stream's single decoder, records the stored response, and gives
/// the conversation back when it is dropped (the send is over; a later send may take it).
pub struct ThreadSession {
    claim: Claim,
    decoder: SharedDecoder,
    /// The response began (a chunk arrived) and its end was never decoded: a cut stream.
    cut: bool,
}

impl ThreadSession {
    fn new(claim: Claim) -> Self {
        Self { claim, decoder: SharedDecoder::new(AnthropicDecoder::for_model(ProviderId::from(""), "")), cut: false }
    }

    /// Shares the stream's single decoder so blocks are kept once instead of duplicated into a separate receipt map.
    pub(super) fn with_decoder(mut self, decoder: SharedDecoder) -> Self {
        self.decoder = decoder;
        self
    }

    pub(super) fn mark_started(&mut self) {
        self.cut = true;
    }

    pub fn feed(&mut self, chunk: &[u8]) {
        self.cut = true;
        self.decoder.feed_receipt(chunk);
    }

    /// The response ended (its terminal event was decoded). A confirmed `message_stop` is recorded now; when
    /// only an early terminal frame arrived, the rest of the body is read on in the background, for at most
    /// [`MESSAGE_STOP_WAIT_MS`], for the frame that confirms storage; the turn is not held for it.
    pub fn complete(mut self, body: Option<Box<dyn BodyStream>>) {
        self.cut = false;
        if self.decoder.receipt_stopped() {
            let snapshot = self.decoder.receipt_snapshot();
            self.claim.commit(&snapshot);
            return;
        }
        let Some(mut body) = body else { return };
        // The send is over now; only the confirmation of storage is still awaited, so a send that starts before
        // it arrives finds no thread to continue and creates.
        self.claim.settle();
        let deadline = mixdog_rt::ticker().wait_until(Instant::now() + Duration::from_millis(MESSAGE_STOP_WAIT_MS));
        drop(mixdog_rt::spawn("anthropic.thread-message-stop", TaskClass::Work, async move {
            let mut deadline = Box::pin(deadline);
            while !self.decoder.receipt_stopped() {
                let read = Box::pin(body.next());
                match select(read, deadline).await {
                    Either::Left((Some(Ok(chunk)), pending)) => {
                        deadline = pending;
                        self.feed(&chunk);
                    }
                    _ => break,
                }
            }
            let snapshot = self.decoder.receipt_snapshot();
            self.claim.commit(&snapshot);
        }));
    }
}

impl Drop for ThreadSession {
    fn drop(&mut self) {
        if self.cut {
            self.claim.abandon();
        }
        self.claim.settle();
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::provider::WireDecoder;

    use super::*;

    #[test]
    fn dated_ids_and_aliases_are_supported() {
        assert!(supports_model("claude-opus-5-5"));
        assert!(supports_model("claude-opus-5-5-20260101"));
        assert!(supports_model("claude-sonnet-4-5"));
        assert!(supports_model("claude-haiku-4-5-20251001"));
        assert!(!supports_model("claude-3-7-sonnet-20250219"));
        assert!(!supports_model(""));
    }

    #[test]
    fn thread_session_reads_single_decoder_copy_without_separate_feed() {
        let threads = Arc::new(Threads::default());
        let body = json!({
            "model": "claude-sonnet-4-5",
            "messages": [{"role": "user", "content": [{"type": "text", "text": "hello"}]}]
        });
        let mut first = threads.plan(PlanInput {
            scope: "sess-1",
            provider: "anthropic",
            account: "acct-1",
            body: &body,
            betas: &[],
            cache_ttls: "",
            now: 1_000,
            directive: None,
            send_group: None,
        });
        assert_eq!(first.mode, Mode::Create);
        let mut decoder = SharedDecoder::new(AnthropicDecoder::for_model(ProviderId::from("anthropic"), "claude-sonnet-4-5"));
        let mut session = first.take_session().expect("session").with_decoder(decoder.clone());
        let sse = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_shared_1\",\"model\":\"claude-sonnet-4-5\"}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"world\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        session.mark_started();
        decoder.feed(sse.as_bytes()).expect("decoded");
        session.complete(None);

        let next_body = json!({
            "model": "claude-sonnet-4-5",
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "hello"}]},
                {"role": "assistant", "content": [{"type": "text", "text": "world"}]},
                {"role": "user", "content": [{"type": "text", "text": "again"}]}
            ]
        });
        let second = threads.plan(PlanInput {
            scope: "sess-1",
            provider: "anthropic",
            account: "acct-1",
            body: &next_body,
            betas: &[],
            cache_ttls: "",
            now: 2_000,
            directive: None,
            send_group: None,
        });
        assert_eq!(second.mode, Mode::Continue, "committed from shared decoder alone without calling session.feed");
    }

    #[test]
    fn plan_runs_lock_free_across_distinct_scopes() {
        let threads = Arc::new(Threads::default());
        let body_a = json!({
            "model": "claude-sonnet-4-5",
            "messages": [{"role": "user", "content": [{"type": "text", "text": "session a"}]}]
        });
        let body_b = json!({
            "model": "claude-sonnet-4-5",
            "messages": [{"role": "user", "content": [{"type": "text", "text": "session b"}]}]
        });
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let threads_a = Arc::clone(&threads);
        let worker = std::thread::spawn(move || {
            threads_a.plan_impl(
                PlanInput {
                    scope: "scope-a",
                    provider: "anthropic",
                    account: "acct-1",
                    body: &body_a,
                    betas: &[],
                    cache_ttls: "",
                    now: 1_000,
                    directive: None,
                    send_group: None,
                },
                || {
                    entered_tx.send(()).expect("notify entered");
                    release_rx.recv_timeout(Duration::from_secs(5)).expect("released");
                },
            )
        });

        entered_rx.recv_timeout(Duration::from_secs(5)).expect("scope-a reached lock-free phase");
        // If `Threads.inner` were still locked across hashing/planning, this second scope would deadlock.
        let plan_b = threads.plan(PlanInput {
            scope: "scope-b",
            provider: "anthropic",
            account: "acct-1",
            body: &body_b,
            betas: &[],
            cache_ttls: "",
            now: 1_000,
            directive: None,
            send_group: None,
        });
        assert_eq!(plan_b.mode, Mode::Create);

        release_tx.send(()).expect("release scope-a");
        let plan_a = worker.join().expect("scope-a finished");
        assert_eq!(plan_a.mode, Mode::Create);
    }

    #[test]
    fn plan_preserves_single_flight_and_generation_invariants_on_same_scope() {
        let threads = Arc::new(Threads::default());
        let body = json!({
            "model": "claude-sonnet-4-5",
            "messages": [{"role": "user", "content": [{"type": "text", "text": "hello"}]}]
        });

        // 1. Same-scope concurrent race: only one caller claims the scope; the loser falls back to unthreaded.
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let threads_racer = Arc::clone(&threads);
        let body_racer = body.clone();
        let racer = std::thread::spawn(move || {
            threads_racer.plan_impl(
                PlanInput {
                    scope: "scope-same",
                    provider: "anthropic",
                    account: "acct-1",
                    body: &body_racer,
                    betas: &[],
                    cache_ttls: "",
                    now: 1_000,
                    directive: None,
                    send_group: None,
                },
                || {
                    entered_tx.send(()).expect("notify entered");
                    release_rx.recv_timeout(Duration::from_secs(5)).expect("released");
                },
            )
        });

        entered_rx.recv_timeout(Duration::from_secs(5)).expect("racer reached lock-free phase");
        let mut winner = threads.plan(PlanInput {
            scope: "scope-same",
            provider: "anthropic",
            account: "acct-1",
            body: &body,
            betas: &[],
            cache_ttls: "",
            now: 1_000,
            directive: None,
            send_group: None,
        });
        assert_eq!(winner.mode, Mode::Create);

        release_tx.send(()).expect("release racer");
        let loser = racer.join().expect("racer finished");
        assert_eq!(loser.mode, Mode::None, "concurrent same-scope racer must fall back to unthreaded");
        assert!(loser.session.is_none());

        // Commit the winner's response so the scope has an active generation + stored state.
        let mut decoder = SharedDecoder::new(AnthropicDecoder::for_model(ProviderId::from("anthropic"), "claude-sonnet-4-5"));
        let mut session = winner.take_session().expect("winner session").with_decoder(decoder.clone());
        let sse = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_gen_1\",\"model\":\"claude-sonnet-4-5\"}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"world\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        session.mark_started();
        decoder.feed(sse.as_bytes()).expect("decoded");
        session.complete(None);

        // 2. Generation race: forgetting the scope between Phase 1 and Phase 2 prevents resurrecting stale state.
        let follow_up = json!({
            "model": "claude-sonnet-4-5",
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "hello"}]},
                {"role": "assistant", "content": [{"type": "text", "text": "world"}]},
                {"role": "user", "content": [{"type": "text", "text": "next"}]}
            ]
        });
        let (gen_entered_tx, gen_entered_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (gen_release_tx, gen_release_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let threads_gen = Arc::clone(&threads);
        let gen_worker = std::thread::spawn(move || {
            threads_gen.plan_impl(
                PlanInput {
                    scope: "scope-same",
                    provider: "anthropic",
                    account: "acct-1",
                    body: &follow_up,
                    betas: &[],
                    cache_ttls: "",
                    now: 2_000,
                    directive: None,
                    send_group: None,
                },
                || {
                    gen_entered_tx.send(()).expect("notify gen entered");
                    gen_release_rx.recv_timeout(Duration::from_secs(5)).expect("gen released");
                },
            )
        });

        gen_entered_rx.recv_timeout(Duration::from_secs(5)).expect("gen worker reached lock-free phase");
        threads.forget("scope-same");
        gen_release_tx.send(()).expect("release gen worker");
        let forgotten = gen_worker.join().expect("gen worker finished");
        assert_eq!(forgotten.mode, Mode::None, "forgetting a scope between phases must abort the stale plan");
        assert!(!threads.has_scope("scope-same"));
    }

    /// A continue cut mid-stream is sent again by the same send; when that attempt's messages were compacted to
    /// fewer than the stored response followed, it goes out as a create. (Crash of 2026-12-10: the retry sliced the
    /// shorter list at the old length and the panic ended the daemon with every running agent.)
    #[test]
    fn a_retry_whose_messages_were_compacted_below_the_stored_prefix_is_sent_as_a_create() {
        let threads = Arc::new(Threads::default());
        let input = |body: &Value, now: u64, group: Option<&'static str>| {
            threads.plan(PlanInput {
                scope: "scope-retry",
                provider: "anthropic",
                account: "acct-1",
                body,
                betas: &[],
                cache_ttls: "",
                now,
                directive: None,
                send_group: group,
            })
        };
        let text = |role: &str, text: &str| json!({ "role": role, "content": [{ "type": "text", "text": text }] });
        let first = json!({ "model": "claude-sonnet-4-5", "messages": [text("user", "one"), text("assistant", "two"), text("user", "hello")] });
        let mut created = input(&first, 1_000, None);
        assert_eq!(created.mode, Mode::Create);
        let mut decoder = SharedDecoder::new(AnthropicDecoder::for_model(ProviderId::from("anthropic"), "claude-sonnet-4-5"));
        let mut session = created.take_session().expect("session").with_decoder(decoder.clone());
        let sse = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_retry_1\",\"model\":\"claude-sonnet-4-5\"}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"world\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );
        session.mark_started();
        decoder.feed(sse.as_bytes()).expect("decoded");
        session.complete(None);

        let mut longer = first["messages"].as_array().expect("messages").clone();
        longer.extend([text("assistant", "world"), text("user", "next")]);
        let follow_up = json!({ "model": "claude-sonnet-4-5", "messages": longer });
        let mut continued = input(&follow_up, 2_000, Some("send-1"));
        assert_eq!(continued.mode, Mode::Continue);
        let mut cut = continued.take_session().expect("session");
        cut.mark_started();
        drop(cut);

        let compacted = json!({ "model": "claude-sonnet-4-5", "messages": [text("user", "summary")] });
        let retried = input(&compacted, 2_100, Some("send-1"));
        assert_eq!(retried.mode, Mode::Create);
        assert_eq!(retried.body["messages"], compacted["messages"]);
    }

    #[test]
    fn first_use_plan_does_not_resurrect_scope_forgotten_between_phases() {
        let threads = Arc::new(Threads::default());
        let body = json!({
            "model": "claude-sonnet-4-5",
            "messages": [{"role": "user", "content": [{"type": "text", "text": "hello"}]}]
        });
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let threads_worker = Arc::clone(&threads);
        let worker = std::thread::spawn(move || {
            threads_worker.plan_impl(
                PlanInput {
                    scope: "scope-first-use",
                    provider: "anthropic",
                    account: "acct-1",
                    body: &body,
                    betas: &[],
                    cache_ttls: "",
                    now: 1_000,
                    directive: None,
                    send_group: None,
                },
                || {
                    entered_tx.send(()).expect("notify entered");
                    release_rx.recv_timeout(Duration::from_secs(5)).expect("released");
                },
            )
        });

        entered_rx.recv_timeout(Duration::from_secs(5)).expect("first-use plan reached lock-free phase");
        threads.forget("scope-first-use");
        release_tx.send(()).expect("release worker");

        let plan = worker.join().expect("worker finished");
        assert_eq!(plan.mode, Mode::None, "first-use plan racing with forget must fall back to unthreaded");
        assert!(plan.session.is_none());
        assert!(!threads.has_scope("scope-first-use"), "forgotten scope must not be resurrected in Threads");
    }
}
